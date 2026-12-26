//! Core library for the `dfdl-dump` command-line utility.
//!
//! Separates CLI parsing, filesystem-aware DFDL schema compilation, binary
//! payload decoding, and XML Infoset serialization from the binary entry point
//! (`main.rs`) so every stage can be unit-tested and embedded panic-free.
//!
//! # Processing Pipeline
//!
//! ```text
//! argv ─▶ parse_cli_args ─▶ CliConfig
//!                              │
//!                              ▼
//!                    compile_schema_file (FilesystemResolver)
//!                              │
//!                              ▼
//!               parse_bytes_to_xml_with_options
//!                 ├─ BitReader + ParserEngine
//!                 ├─ optional leftover sub-byte zero check
//!                 ├─ InfosetDocument::into_stripped_hidden
//!                 └─ infoset_to_xml ─▶ UTF-8 XML String
//! ```
//!
//! # Key Invariants
//!
//! - **Panic-free operation**: CLI parsing, schema resolution, and binary
//!   decoding propagate typed [`DumpError`] values rather than panicking.
//! - **Path-contained schema includes**: `FilesystemResolver` canonicalizes
//!   relative `xs:include` / `xs:import` targets and rejects traversal outside
//!   the root schema's parent directory.
//! - **XML 1.0 Infoset compliance**: `infoset_to_xml` strips hidden groups per
//!   [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192),
//!   hoists `xmlns:xsi` onto the root when any descendant is nilled, and remaps
//!   illegal XML 1.0 characters into the DFDL Private Use Area (PUA).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Syntax and Parsing)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)

#![deny(missing_docs)]

use std::fmt;
use std::fs::{self, File};
use std::io::Read;

/// Maximum binary payload size (256 MiB) accepted by `dfdl-dump` file loading (`AUD-03`).
pub const DEFAULT_MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;

/// Reads at most `max_bytes` from `path`, failing with `ImplementationLimit` before allocating
/// unbounded memory for oversized schema or payload inputs (`AUD-03`).
fn read_file_bounded(path: &Path, max_bytes: usize, label: &str) -> Result<Vec<u8>, DumpError> {
    let file = File::open(path).map_err(|source| DumpError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let cap = (max_bytes as u64).saturating_add(1);
    let mut buf = Vec::new();
    file.take(cap)
        .read_to_end(&mut buf)
        .map_err(|source| DumpError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if buf.len() > max_bytes {
        let msg = format!(
            "Implementation Limit: {} '{}' exceeds maximum size of {} bytes",
            label,
            path.display(),
            max_bytes
        );
        return Err(DumpError::Dfdl(DFDLError::limit(
            dfdl_core::LimitKind::OutputBufferBytes,
            &msg,
        )));
    }
    Ok(buf)
}
use std::path::{Path, PathBuf};

use dfdl_core::error::DFDLError;
use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetBuilder, InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_parser::ParserEngine;
use dfdl_schema::resolver::SchemaResolver;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::SemanticSchema;

/// Help banner describing `dfdl-dump` command-line usage, positional arguments, and flags.
///
/// Returned verbatim by the binary wrapper when [`parse_cli_args`] yields
/// [`CliAction::ShowHelp`]. Documents both positional (`<SCHEMA> <INPUT>`)
/// and flag-based invocations (`--schema`, `--input`, `--root`, `-D`/`--var`,
/// and `--allow-leftover`).
pub const HELP_TEXT: &str = "\
dfdl-dump: Parse a binary payload with a DFDL schema and dump the XML Infoset

USAGE:
    dfdl-dump <SCHEMA.dfdl.xsd> <INPUT.bin> [--root <ELEMENT>] [-D<VAR>=<VAL>...]
    dfdl-dump --schema <SCHEMA.dfdl.xsd> --input <INPUT.bin> [--root <ELEMENT>] [-D<VAR>=<VAL>...]

OPTIONS:
    -s, --schema <FILE>       Path to the DFDL XML Schema (.dfdl.xsd / .xsd)
    -i, --input <FILE>        Path to the binary/raw payload file (.bin)
    -r, --root <ELEMENT>      Optional global root element name when schema has multiple roots
    -D, -V, --var <VAR>=<VAL> Define or override an external DFDL variable value (can be repeated)
    -l, --allow-leftover      Allow unconsumed trailing sub-byte zero padding (< 8 bits of zeros)
    -h, --help                Print this help message and exit
";

/// Top-level outcome returned by [`parse_cli_args`].
///
/// Distinguishes an informational help request (which exits cleanly without
/// reading files) from a validated [`CliConfig`] ready for DFDL execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// Display [`HELP_TEXT`] usage instructions and exit with status `0`.
    ShowHelp,
    /// Execute schema compilation, binary parsing, and XML Infoset emission
    /// using the validated [`CliConfig`].
    Run(CliConfig),
}

/// Validated runtime configuration extracted from `dfdl-dump` command-line arguments.
///
/// Constructed exclusively by [`parse_cli_args`], which guarantees both
/// `schema_path` and `input_path` were supplied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliConfig {
    /// Filesystem path to the root DFDL XML Schema file (`.dfdl.xsd` / `.xsd`).
    ///
    /// Its parent directory anchors relative `xs:include` and `xs:import`
    /// resolution in [`compile_schema_file`].
    pub schema_path: PathBuf,
    /// Filesystem path to the raw binary payload file to be parsed into memory.
    pub input_path: PathBuf,
    /// Optional distinguished global root element local name.
    ///
    /// When `None`, the schema compiler selects the default root element;
    /// when `Some`, disambiguates schemas defining multiple global `<xs:element>`s.
    pub root_element: Option<String>,
    /// External DFDL variable bindings declared on the command line as `(name, value)`.
    ///
    /// Applied sequentially via `ParserEngine::set_external_variable` before
    /// parsing starts ([DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)).
    /// If the same variable appears multiple times, later entries take precedence.
    pub variables: Vec<(String, String)>,
    /// Controls handling of unconsumed trailing bits after parsing the root element.
    ///
    /// When `false` (default), the entire payload must be consumed (`EOF`).
    /// When `true`, trailing sub-byte zero padding (`< 8` zero bits) is tolerated.
    pub allow_leftover_data: bool,
}

/// Typed error returned by `dfdl-dump` argument parsing, file I/O, or DFDL execution.
///
/// Keeps CLI syntax diagnostics, filesystem failures, and core DFDL schema or
/// parse errors distinguishable for callers and exit-code mapping.
#[non_exhaustive]
#[derive(Debug)]
pub enum DumpError {
    /// Invalid, missing, duplicated, or unrecognized command-line arguments.
    Cli(String),
    /// Filesystem read failure associated with a specific input or schema path.
    Io {
        /// Path whose read operation failed.
        path: PathBuf,
        /// Underlying OS [`std::io::Error`] returned by `std::fs`.
        source: std::io::Error,
    },
    /// DFDL schema compilation, variable binding, or binary parsing error.
    Dfdl(DFDLError),
}

impl fmt::Display for DumpError {
    /// Formats a human-readable diagnostic for CLI, I/O, and DFDL error variants.
    ///
    /// `Cli` and `Io` variants add context prefixes (including the failing file
    /// path), whereas `Dfdl` delegates directly to [`DFDLError`]'s own formatter.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cli(msg) => write!(f, "CLI error: {msg}"),
            Self::Io { path, source } => {
                write!(f, "I/O error reading '{}': {source}", path.display())
            }
            Self::Dfdl(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for DumpError {}

impl From<DFDLError> for DumpError {
    /// Wraps a core [`DFDLError`] into [`DumpError::Dfdl`] for `?` propagation.
    fn from(err: DFDLError) -> Self {
        Self::Dfdl(err)
    }
}

/// Splits a variable binding argument `<name>=<value>` into `(name, value)` strings.
///
/// Splits on the first `=` delimiter so values may contain `=` characters (for
/// example, base64 strings or expressions). Surrounding whitespace on the
/// variable name is trimmed, while the value is preserved verbatim (including
/// empty values after `=`).
///
/// # Arguments
/// * `s` - Raw binding token after stripping any `-D`, `-V`, `--var=`, or `--variable=` prefix.
///
/// # Returns
/// A `(name, value)` tuple ready for `ParserEngine::set_external_variable`.
///
/// # Errors
/// Returns [`DumpError::Cli`] if `=` is missing or the trimmed variable name is empty.
fn split_var_binding(s: &str) -> Result<(String, String), DumpError> {
    // Split only on the first '=' so values containing '=' remain intact.
    let Some((name, val)) = s.split_once('=') else {
        return Err(DumpError::Cli(format!(
            "Invalid variable definition '{s}': expected '<name>=<value>' format"
        )));
    };
    // Trim whitespace from the variable identifier, but keep `val` verbatim.
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err(DumpError::Cli(format!(
            "Invalid variable definition '{s}': variable name cannot be empty"
        )));
    }
    Ok((trimmed_name.to_string(), val.to_string()))
}

/// Parses an iterator of command-line arguments (excluding `argv[0]`) into a [`CliAction`].
///
/// Accepts either positional arguments (`<SCHEMA> <INPUT>`) or explicit flags
/// (`--schema` / `-s`, `--input` / `-i`), plus an optional `--root` / `-r` selector,
/// leftover-data tolerance flags (`-l`, `--allow-leftover`, `--allow-leftover-data`,
/// `--partial`), and any number of external variable bindings (`-D<VAR>=<VAL>`,
/// `-V<VAR>=<VAL>`, `-D <VAR>=<VAL>`, `--var=<VAR>=<VAL>`, `--variable=<VAR>=<VAL>`).
///
/// Encountering `-h` or `--help` at any position short-circuits immediately with
/// [`CliAction::ShowHelp`] without requiring `schema_path` or `input_path`.
///
/// # Arguments
/// * `args` - Argument iterator after the executable name (`argv[1..]`).
///
/// # Returns
/// [`CliAction::ShowHelp`] if a help flag is present, otherwise [`CliAction::Run`]
/// wrapping a complete [`CliConfig`].
///
/// # Errors
/// Returns [`DumpError::Cli`] if required paths are missing, a single-valued option
/// lacks its value or is specified more than once, a variable binding is malformed,
/// an unknown `-...` flag is passed, or more than two positional arguments appear.
pub fn parse_cli_args<I, S>(args: I) -> Result<CliAction, DumpError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut schema_path: Option<PathBuf> = None;
    let mut input_path: Option<PathBuf> = None;
    let mut root_element: Option<String> = None;
    let mut variables: Vec<(String, String)> = Vec::new();
    let mut allow_leftover_data = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            // Short-circuit immediately on help so `dfdl-dump --help` works with no paths.
            "-h" | "--help" => return Ok(CliAction::ShowHelp),
            // Enable tolerance for trailing sub-byte zero padding (< 8 zero bits).
            "-l" | "--allow-leftover" | "--allow-leftover-data" | "--partial" => {
                allow_leftover_data = true;
            }
            // Explicit schema path flag; reject missing value or duplicate specification.
            "-s" | "--schema" => {
                let val = iter
                    .next()
                    .ok_or_else(|| DumpError::Cli(format!("Missing file path after '{arg}'")))?;
                if schema_path.is_some() {
                    return Err(DumpError::Cli(
                        "Schema file specified more than once".into(),
                    ));
                }
                schema_path = Some(PathBuf::from(val));
            }
            // Explicit binary input path flag; reject missing value or duplicate specification.
            "-i" | "--input" => {
                let val = iter
                    .next()
                    .ok_or_else(|| DumpError::Cli(format!("Missing file path after '{arg}'")))?;
                if input_path.is_some() {
                    return Err(DumpError::Cli("Input file specified more than once".into()));
                }
                input_path = Some(PathBuf::from(val));
            }
            // Optional global root element disambiguator; reject missing value or duplicates.
            "-r" | "--root" => {
                let val = iter
                    .next()
                    .ok_or_else(|| DumpError::Cli(format!("Missing element name after '{arg}'")))?;
                if root_element.is_some() {
                    return Err(DumpError::Cli(
                        "Root element specified more than once".into(),
                    ));
                }
                root_element = Some(val);
            }
            // Space-separated variable binding: `-D NAME=VAL`, `-V NAME=VAL`, `--var NAME=VAL`.
            "-D" | "-V" | "--var" | "--variable" => {
                let val = iter.next().ok_or_else(|| {
                    DumpError::Cli(format!("Missing '<name>=<value>' after '{arg}'"))
                })?;
                variables.push(split_var_binding(&val)?);
            }
            // Equals-delimited long variable binding: `--var=NAME=VAL`.
            flag if flag.starts_with("--var=") => {
                if let Some(rest) = flag.strip_prefix("--var=") {
                    variables.push(split_var_binding(rest)?);
                }
            }
            // Equals-delimited long variable binding: `--variable=NAME=VAL`.
            flag if flag.starts_with("--variable=") => {
                if let Some(rest) = flag.strip_prefix("--variable=") {
                    variables.push(split_var_binding(rest)?);
                }
            }
            // Compact short variable binding with attached payload: `-DNAME=VAL` or `-VNAME=VAL`.
            flag if (flag.starts_with("-D") || flag.starts_with("-V")) && flag.len() > 2 => {
                if let Some(rest) = flag.strip_prefix("-D").or_else(|| flag.strip_prefix("-V")) {
                    variables.push(split_var_binding(rest)?);
                }
            }
            // Reject any unrecognized option starting with `-` before treating args as positional.
            flag if flag.starts_with('-') => {
                return Err(DumpError::Cli(format!(
                    "Unknown option '{flag}'. Run with --help for usage."
                )));
            }
            // Positional arguments fill schema_path first, then input_path; extra positionals error.
            positional => {
                if schema_path.is_none() {
                    schema_path = Some(PathBuf::from(positional));
                } else if input_path.is_none() {
                    input_path = Some(PathBuf::from(positional));
                } else {
                    return Err(DumpError::Cli(format!(
                        "Unexpected extra positional argument '{positional}'"
                    )));
                }
            }
        }
    }

    // Ensure both mandatory file inputs were supplied either via flags or positionally.
    let schema_path = schema_path.ok_or_else(|| {
        DumpError::Cli("Missing DFDL schema path. Run with --help for usage.".into())
    })?;
    let input_path = input_path.ok_or_else(|| {
        DumpError::Cli("Missing binary input path. Run with --help for usage.".into())
    })?;

    Ok(CliAction::Run(CliConfig {
        schema_path,
        input_path,
        root_element,
        variables,
        allow_leftover_data,
    }))
}

/// Sandboxed filesystem [`SchemaResolver`] for `xs:include` and `xs:import` directives.
///
/// Anchors relative schema lookups to the root schema's parent directory and
/// verifies via canonical paths that resolved targets (including symlinks) stay
/// inside `canonical_root_dir`, falling back to built-in Apache Daffodil format
/// schemas when no local file matches.
struct FilesystemResolver {
    /// Logical parent directory of the root schema file (`None` only if `parent()` was `None`).
    root_dir: Option<PathBuf>,
    /// Canonicalized `root_dir` used as a containment boundary against symlink escapes.
    canonical_root_dir: Option<PathBuf>,
    /// Maximum byte size allowed per included/imported schema file (`AUD-H20`).
    max_schema_bytes: usize,
}

impl FilesystemResolver {
    /// Creates a resolver anchored at the parent directory of `schema_path`.
    ///
    /// When `schema_path` is a bare filename in the current working directory
    /// (where `Path::parent()` returns `Some("")`), normalizes the lookup target
    /// to `"."` before canonicalizing. If canonicalization fails,
    /// `canonical_root_dir` stays `None` and all filesystem reads fail closed
    /// while built-in schema resolution remains available.
    ///
    /// # Arguments
    /// * `schema_path` - Path to the primary DFDL schema passed to [`compile_schema_file`].
    fn for_schema_file(schema_path: &Path) -> Self {
        let root_dir = schema_path.parent().map(Path::to_path_buf);
        let canonical_root_dir = root_dir.as_ref().and_then(|dir| {
            // `Path::new("foo.xsd").parent()` yields `Some("")`; canonicalize `"."` instead.
            let target = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir.as_path()
            };
            fs::canonicalize(target).ok()
        });
        Self {
            root_dir,
            canonical_root_dir,
            max_schema_bytes: dfdl_core::limits::ResourceLimits::default().max_schema_bytes,
        }
    }

    /// Reads `candidate` only if it canonicalizes to a path inside `canonical_root_dir`.
    ///
    /// Returns `None` if `canonical_root_dir` is unset, `candidate` does not exist,
    /// canonicalization fails, the resolved path escapes `canonical_root_dir`
    /// (for example via symlinks), the file exceeds `max_schema_bytes`, or the file
    /// is not valid UTF-8.
    fn read_if_contained(&self, candidate: &Path) -> Option<String> {
        let canonical_root = self.canonical_root_dir.as_ref()?;
        let canonical = fs::canonicalize(candidate).ok()?;
        // Enforce containment after symlink resolution and bound allocation before reading (`AUD-H20`).
        if canonical.starts_with(canonical_root) {
            let bytes =
                read_file_bounded(&canonical, self.max_schema_bytes, "Included schema file")
                    .ok()?;
            String::from_utf8(bytes).ok()
        } else {
            None
        }
    }
}

impl SchemaResolver for FilesystemResolver {
    /// Resolves an `xs:include` or `xs:import` `schemaLocation` to its XML source text.
    ///
    /// # Resolution Order
    /// 1. If `location` is relative and contains no `..` (`ParentDir`) segments:
    ///    - Try `base_uri`'s parent directory (`<parent>/<location>`, then `<parent>/<filename>`).
    ///    - Try the root schema's `root_dir` (`<root_dir>/<location>`, then `<root_dir>/<filename>`).
    /// 2. Fall back to `dfdl_schema::resolver::resolve_builtin_schema` for bundled
    ///    Apache Daffodil format definitions (`DFDLGeneralFormat.dfdl.xsd`, etc.).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:include` / `xs:import`)
    fn resolve_schema(&mut self, location: &str, base_uri: Option<&str>) -> Option<String> {
        let loc_path = Path::new(location);
        // Reject `..` traversal and absolute paths from touching arbitrary disk locations.
        let has_parent_dir = loc_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
        if !loc_path.is_absolute() && !has_parent_dir {
            // 1. Resolve relative to base_uri's parent directory if base_uri is a file path.
            if let Some(base) = base_uri {
                if let Some(parent) = Path::new(base).parent() {
                    if let Some(xml) = self.read_if_contained(&parent.join(loc_path)) {
                        return Some(xml);
                    }
                    // Fallback for classpath-style URIs where only the trailing filename lives alongside.
                    if let Some(fname) = loc_path.file_name() {
                        if let Some(xml) = self.read_if_contained(&parent.join(fname)) {
                            return Some(xml);
                        }
                    }
                }
            }

            // 2. Resolve relative to the root schema's parent directory.
            if let Some(ref dir) = self.root_dir {
                if let Some(xml) = self.read_if_contained(&dir.join(loc_path)) {
                    return Some(xml);
                }
                // Fallback to basename lookup directly inside the root schema's directory.
                if let Some(fname) = loc_path.file_name() {
                    if let Some(xml) = self.read_if_contained(&dir.join(fname)) {
                        return Some(xml);
                    }
                }
            }
        }

        // 3. Built-in Apache Daffodil classpath format fallbacks.
        if let Some(xml) = dfdl_schema::resolver::resolve_builtin_schema(location) {
            return Some(String::from(xml));
        }

        None
    }
}

/// Loads and compiles a DFDL XML Schema file from disk, resolving relative includes.
///
/// Registers built-in and extension DFDL layers via `dfdl_layers::init()`, reads
/// the UTF-8 schema document at `schema_path`, constructs a sandboxed
/// `FilesystemResolver` anchored at `schema_path`'s parent directory, and invokes
/// `SchemaCompiler` to build a [`SemanticSchema`].
///
/// # Arguments
/// * `schema_path` - Filesystem path to the root `.dfdl.xsd` / `.xsd` schema.
/// * `root_element` - Optional local name of the distinguished root `<xs:element>`
///   when the schema declares multiple global elements.
///
/// # Returns
/// The compiled [`SemanticSchema`] ready for [`parse_bytes_to_xml_with_options`].
///
/// # Errors
/// Returns [`DumpError::Io`] if `schema_path` cannot be read as UTF-8, or
/// [`DumpError::Dfdl`] if XML parsing or DFDL schema compilation fails.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
pub fn compile_schema_file(
    schema_path: &Path,
    root_element: Option<&str>,
) -> Result<SemanticSchema, DumpError> {
    // Idempotently register built-in DFDL layers before schema compilation validates layer names.
    dfdl_layers::init();

    // Read the root schema text with bounded size enforcement (`AUD-03`).
    let max_schema_bytes = dfdl_core::limits::ResourceLimits::default().max_schema_bytes;
    let schema_bytes = read_file_bounded(schema_path, max_schema_bytes, "Schema file")?;
    let schema_xml = String::from_utf8(schema_bytes).map_err(|err| DumpError::Io {
        path: schema_path.to_path_buf(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
    })?;

    // Anchor relative xs:include/xs:import lookups to the root schema's directory.
    let resolver = FilesystemResolver::for_schema_file(schema_path);
    let compiler = SchemaCompiler::new();
    let compiled =
        compiler.compile_str_with_resolver_and_root(&schema_xml, resolver, root_element)?;
    Ok(compiled)
}

/// Parses `payload` bytes using `schema`, optional external variables, and leftover-data policy,
/// then serializes the public Infoset to indented UTF-8 XML.
///
/// # Behavior
/// 1. Initializes the global DFDL layer registry (`dfdl_layers::init()`).
/// 2. Extracts root `BitOrder` and `ByteOrder` framing from `schema.root_term()`,
///    defaulting to `MostSignificantBitFirst` / `BigEndian` if absent.
/// 3. Binds each `(name, value)` pair in `variables` into [`ParserEngine`].
/// 4. Parses the root element and handles trailing unconsumed bits:
///    - When `allow_leftover_data` is `false`, `ParserEngine::parse_document`
///      requires exact consumption up to `EOF`.
///    - When `allow_leftover_data` is `true`, drives `StartDocument` ->
///      `parse_term(root_id)` -> `EndDocument` manually and accepts strictly
///      `< 8` trailing bits iff every remaining bit is `0` (sub-byte zero padding).
///      Any remaining byte (`>= 8` bits) or non-zero trailing bit fails with
///      [`dfdl_core::DFDLErrorKind::Parse`].
/// 5. Strips hidden DFDL groups (`dfdl:hiddenGroupRef`) before calling [`infoset_to_xml`].
///
/// # Arguments
/// * `schema` - Compiled [`SemanticSchema`] describing the binary wire format.
/// * `payload` - Raw binary input buffer (in bytes).
/// * `variables` - Ordered slice of `(name, value)` external DFDL variable overrides.
/// * `allow_leftover_data` - Whether to tolerate trailing sub-byte zero padding (`< 8` zero bits).
///
/// # Returns
/// A UTF-8 XML document string (starting with the XML declaration) representing
/// the public DFDL Infoset.
///
/// # Errors
/// Returns [`DumpError::Dfdl`] if external variable binding fails, binary parsing
/// fails, disallowed leftover data remains, or Infoset construction errors.
///
/// # Normative References
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (External Variables)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Syntax and Parsing)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, ByteOrder, BitOrder)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
pub fn parse_bytes_to_xml_with_options(
    schema: &SemanticSchema,
    payload: &[u8],
    variables: &[(String, String)],
    allow_leftover_data: bool,
) -> Result<String, DumpError> {
    // Ensure layer transforms referenced during parsing are registered.
    dfdl_layers::init();

    // Seed the BitReader with the root term's declared bit/byte order (or big-endian MSB default).
    let (bit_order, byte_order) = schema.root_term().map_or(
        (BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian),
        |term| (term.framing.bit_order, term.framing.byte_order),
    );

    let source = SliceByteSource::new(payload);
    let mut reader = BitReader::new(source, bit_order, byte_order);

    // Construct the parser and apply CLI external variable overrides before parsing starts.
    let mut parser = ParserEngine::new(schema, &mut reader);
    for (name, val) in variables {
        parser.set_external_variable(name, val)?;
    }

    let doc = if allow_leftover_data {
        // Drive document events manually so we can inspect unconsumed trailing bits after root parse.
        let mut builder = InfosetBuilder::new();
        builder.push_event(InfosetEvent::StartDocument)?;
        let root_id = schema.root_element_id();
        parser.parse_term(root_id, &mut builder)?;
        builder.push_event(InfosetEvent::EndDocument)?;

        // Check any trailing bits left after the root element completed.
        if !reader.is_eof() {
            let pos = reader.position().0;
            let rem = reader.remaining_bits();
            // Only sub-byte all-zero padding (< 8 bits) is permitted under `--allow-leftover`.
            let is_allowed = if rem < 8 {
                matches!(reader.read_bits(rem), Ok(0))
            } else {
                false
            };
            if !is_allowed {
                let msg = format!(
                    "Parse Error: Left over data remaining after root element parse. Consumed {} bit(s).",
                    pos
                );
                return Err(DumpError::Dfdl(DFDLError::parse(
                    dfdl_core::ParseKind::LeftoverData,
                    &msg,
                )));
            }
        }

        // Strip hidden groups (DFDL 1.0 §14.5) from the finalized Infoset document.
        builder.build()?.into_stripped_hidden()
    } else {
        // Strict mode: `parse_document` enforces complete consumption of `payload`.
        parser.parse_document()?.into_stripped_hidden()
    };
    Ok(infoset_to_xml(&doc))
}

/// Parses `payload` bytes using `schema` with external variables and strict EOF checking.
///
/// Convenience wrapper delegating to [`parse_bytes_to_xml_with_options`] with
/// `allow_leftover_data = false`. Hidden DFDL groups (`dfdl:hiddenGroupRef`) are
/// stripped per [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// prior to XML serialization.
///
/// # Arguments
/// * `schema` - Compiled [`SemanticSchema`].
/// * `payload` - Raw binary input bytes.
/// * `variables` - Ordered `(name, value)` external variable bindings.
///
/// # Errors
/// Returns [`DumpError::Dfdl`] if binary parsing, variable binding, or validation fails.
pub fn parse_bytes_to_xml_with_variables(
    schema: &SemanticSchema,
    payload: &[u8],
    variables: &[(String, String)],
) -> Result<String, DumpError> {
    parse_bytes_to_xml_with_options(schema, payload, variables, false)
}

/// Parses `payload` bytes using `schema` with no external variable overrides.
///
/// Convenience wrapper delegating to [`parse_bytes_to_xml_with_variables`] with
/// an empty variable slice (`&[]`) and strict EOF enforcement.
///
/// # Arguments
/// * `schema` - Compiled [`SemanticSchema`].
/// * `payload` - Raw binary input bytes.
///
/// # Errors
/// Returns [`DumpError::Dfdl`] if binary parsing or DFDL validation fails.
pub fn parse_bytes_to_xml(schema: &SemanticSchema, payload: &[u8]) -> Result<String, DumpError> {
    parse_bytes_to_xml_with_variables(schema, payload, &[])
}

/// End-to-end helper that compiles `config.schema_path`, reads `config.input_path`,
/// and returns the serialized XML Infoset string.
///
/// Orchestrates [`compile_schema_file`], binary payload loading from disk, and
/// [`parse_bytes_to_xml_with_options`] using the options in [`CliConfig`].
///
/// # Arguments
/// * `config` - Validated [`CliConfig`] produced by [`parse_cli_args`].
///
/// # Returns
/// Formatted UTF-8 XML Infoset string ready for stdout output.
///
/// # Errors
/// Returns [`DumpError::Io`] if reading `config.schema_path` or `config.input_path`
/// fails, or [`DumpError::Dfdl`] if compilation, variable binding, or parsing fails.
pub fn dump_files_to_xml(config: &CliConfig) -> Result<String, DumpError> {
    // Compile the DFDL schema (and resolve any local includes/imports) first.
    let schema = compile_schema_file(&config.schema_path, config.root_element.as_deref())?;
    // Read the raw binary payload with bounded size enforcement (`AUD-03`).
    let payload = read_file_bounded(&config.input_path, DEFAULT_MAX_INPUT_BYTES, "Input payload")?;
    // Execute parsing with configured external variables and leftover-data tolerance.
    parse_bytes_to_xml_with_options(
        &schema,
        &payload,
        &config.variables,
        config.allow_leftover_data,
    )
}

/// Serializes an [`InfosetDocument`] into an indented UTF-8 XML Infoset string.
///
/// Always emits the `<?xml version="1.0" encoding="UTF-8"?>` declaration on the
/// first line. If `doc.root` is `Some`, pre-scans the visible tree via
/// `contains_nil_element` so `xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"`
/// is hoisted onto the root element whenever any non-hidden descendant carries
/// `xsi:nil="true"`. If `doc.root` is `None`, returns only the XML declaration.
///
/// # Arguments
/// * `doc` - Finalized (typically hidden-stripped) [`InfosetDocument`] to format.
///
/// # Returns
/// Indented UTF-8 XML text with 2-space nesting and trailing newlines per element.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[must_use]
pub fn infoset_to_xml(doc: &InfosetDocument) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if let Some(ref root) = doc.root {
        // Pre-scan visible nodes so `xmlns:xsi` is declared once on the root if needed.
        let emit_xsi_ns = contains_nil_element(root);
        format_element_xml(root, 0, emit_xsi_ns, None, &[], &mut xml);
    }
    xml
}

/// Checks recursively whether `elem` or any visible descendant is in [`ElementState::Nil`].
///
/// Skips subtrees marked `is_hidden` so nilled elements inside hidden groups do not
/// cause a spurious `xmlns:xsi` declaration on the public root element even when
/// called on an unstripped [`InfosetDocument`].
///
/// # Arguments
/// * `elem` - Root of the Infoset element subtree to inspect.
///
/// # Returns
/// `true` if at least one non-hidden element in the subtree has `ElementState::Nil`.
fn contains_nil_element(elem: &InfosetElement) -> bool {
    // Hidden subtrees are excluded from XML output and must not trigger `xmlns:xsi`.
    if elem.is_hidden {
        return false;
    }
    if matches!(elem.state, ElementState::Nil) {
        return true;
    }
    // Recurse into child elements, short-circuiting on the first visible nilled node.
    elem.children.iter().any(|child| match child {
        InfosetNode::Element(ref child_elem) => contains_nil_element(child_elem),
    })
}

/// Formats a single [`InfosetElement`] and its visible children recursively with 2-space indentation.
///
/// Handles absent/hidden suppression, minimal XML namespace declarations
/// (`xmlns:pfx="..."`, `xmlns="..."`, and `xmlns=""` unbinding), optional root
/// `xmlns:xsi` hoisting, nilled attributes (`xsi:nil="true"`), leaf scalar text
/// escaping via `escape_xml_text`, and nested complex elements.
///
/// # Arguments
/// * `elem` - Element node to serialize.
/// * `indent` - Current nesting depth in 2-space indentation units (`0` for root).
/// * `declare_xsi_ns` - Whether to emit `xmlns:xsi` on this element (true only for root
///   when a visible descendant is nilled).
/// * `default_ns` - Currently active unprefixed default namespace URI inherited from ancestors.
/// * `prefix_bindings` - Stack of active `(prefix, namespace_uri)` bindings in lexical scope.
/// * `out` - Destination UTF-8 XML buffer appended to in place.
///
/// # Normative References
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Infoset Information Items)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn format_element_xml(
    elem: &InfosetElement,
    indent: usize,
    declare_xsi_ns: bool,
    default_ns: Option<&str>,
    prefix_bindings: &[(String, String)],
    out: &mut String,
) {
    // Absent and hidden elements are omitted completely from the serialized XML Infoset.
    if elem.state.is_absent() || elem.is_hidden {
        return;
    }

    // Track namespace context updates propagated only to this element's children.
    let mut next_default_ns = default_ns;
    let mut next_bindings_opt: Option<Vec<(String, String)>> = None;
    let mut ns_attr = String::new();
    let tag: String = match (&elem.name.namespace, &elem.name.prefix) {
        // Prefixed element in a namespace: emit `xmlns:<pfx>` unless the nearest binding matches.
        (Some(ns), Some(pfx)) => {
            let ns_str = ns.as_str();
            // Use `rfind` because inner elements may shadow an outer prefix with a new URI.
            let already_bound = prefix_bindings
                .iter()
                .rfind(|(k, _)| k == pfx)
                .is_some_and(|(_, v)| v == ns_str);
            if !already_bound {
                ns_attr.push_str(" xmlns:");
                ns_attr.push_str(pfx);
                ns_attr.push_str("=\"");
                escape_xml_text(ns_str, &mut ns_attr);
                ns_attr.push('"');
                let mut v = prefix_bindings.to_vec();
                v.push((pfx.clone(), String::from(ns_str)));
                next_bindings_opt = Some(v);
            }
            format!("{}:{}", pfx, elem.name.local_name)
        }
        // Unprefixed element in a namespace: update default `xmlns="..."` when it differs.
        (Some(ns), None) => {
            let ns_str = ns.as_str();
            if default_ns != Some(ns_str) {
                ns_attr.push_str(" xmlns=\"");
                escape_xml_text(ns_str, &mut ns_attr);
                ns_attr.push('"');
                next_default_ns = Some(ns_str);
            }
            elem.name.local_name.clone()
        }
        // Element in no namespace: explicitly unbind `xmlns=""` if an ancestor set a default NS.
        (None, _) => {
            if default_ns.is_some() {
                ns_attr.push_str(" xmlns=\"\"");
                next_default_ns = None;
            }
            elem.name.local_name.clone()
        }
    };

    // Indent opening tag by `2 * indent` spaces.
    for _ in 0..indent {
        out.push_str("  ");
    }

    // Hoist `xmlns:xsi` on the root when needed, avoiding duplicate declaration if `xsi` is bound.
    let xsi_decl = if declare_xsi_ns {
        const XSI_URI: &str = "http://www.w3.org/2001/XMLSchema-instance";
        let xsi_bound = next_bindings_opt
            .as_deref()
            .unwrap_or(prefix_bindings)
            .iter()
            .rfind(|(k, _)| k == "xsi")
            .is_some_and(|(_, v)| v == XSI_URI);
        if xsi_bound {
            ""
        } else {
            let bindings = next_bindings_opt.get_or_insert_with(|| prefix_bindings.to_vec());
            bindings.push((String::from("xsi"), String::from(XSI_URI)));
            " xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\""
        }
    } else {
        ""
    };
    let child_bindings = next_bindings_opt.as_deref().unwrap_or(prefix_bindings);

    if elem.children.is_empty() {
        // Leaf element: serialize scalar text, `xsi:nil="true"`, or self-closing empty tag.
        match &elem.state {
            ElementState::Value(val) => {
                out.push('<');
                out.push_str(&tag);
                out.push_str(&ns_attr);
                out.push_str(xsi_decl);
                out.push('>');
                escape_xml_text(&val.to_string(), out);
                out.push_str("</");
                out.push_str(&tag);
                out.push_str(">\n");
            }
            ElementState::Nil => {
                out.push('<');
                out.push_str(&tag);
                out.push_str(&ns_attr);
                out.push_str(xsi_decl);
                out.push_str(" xsi:nil=\"true\"/>\n");
            }
            ElementState::Empty | ElementState::NoValue | ElementState::Absent => {
                out.push('<');
                out.push_str(&tag);
                out.push_str(&ns_attr);
                out.push_str(xsi_decl);
                out.push_str("/>\n");
            }
        }
    } else {
        // Complex element: emit opening tag, recurse into children, then emit indented closing tag.
        out.push('<');
        out.push_str(&tag);
        out.push_str(&ns_attr);
        out.push_str(xsi_decl);
        out.push_str(">\n");

        // Saturating increment prevents theoretical overflow on pathological nesting depths.
        let next_indent = indent.saturating_add(1);
        for child in &elem.children {
            match child {
                InfosetNode::Element(ref child_elem) => {
                    format_element_xml(
                        child_elem,
                        next_indent,
                        false,
                        next_default_ns,
                        child_bindings,
                        out,
                    );
                }
            }
        }

        for _ in 0..indent {
            out.push_str("  ");
        }
        out.push_str("</");
        out.push_str(&tag);
        out.push_str(">\n");
    }
}

/// Escapes XML predefined entities and remaps illegal XML 1.0 characters into the DFDL PUA.
///
/// # Character Mapping
/// - `&`, `<`, `>`, `"`, `'` -> standard XML predefined character entities.
/// - `\r` (`U+000D`) -> `&#xD;` so XML 1.0 end-of-line normalization does not strip literal CR.
/// - Control characters `U+0000..=U+001F` (excluding `\t` `0x09` and `\n` `0x0A`) ->
///   DFDL Private Use Area `U+E000..=U+E01F` (`cp + 0xE000`).
/// - Unicode noncharacters `U+FFFE` and `U+FFFF` -> DFDL PUA `U+F0FE` and `U+F0FF`.
///
/// # Arguments
/// * `input` - Raw text value or namespace URI string to escape.
/// * `out` - Destination XML string buffer appended to in place.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (XML Illegal Characters / Element Information Item)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn escape_xml_text(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            // Standard XML 1.0 predefined entities (used in both text nodes and attribute values).
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Preserve literal CR because XML 1.0 parsers normalize raw `\r` into `\n`.
            '\r' => out.push_str("&#xD;"),
            other => {
                let cp = other as u32;
                // Remap XML 1.0 disallowed C0 control chars (keeping HT 0x09 and LF 0x0A) to PUA.
                if cp <= 0x1F && cp != 0x09 && cp != 0x0A {
                    out.push(char::from_u32(cp.saturating_add(0xE000)).unwrap_or(other));
                } else if cp == 0xFFFE {
                    // Remap BOM-swapped noncharacter U+FFFE into DFDL PUA.
                    out.push('\u{F0FE}');
                } else if cp == 0xFFFF {
                    // Remap noncharacter U+FFFF into DFDL PUA.
                    out.push('\u{F0FF}');
                } else {
                    out.push(other);
                }
            }
        }
    }
}

/// Unit test suite for CLI parsing, schema resolution, binary parsing, and XML Infoset serialization.
#[cfg(test)]
mod tests;
