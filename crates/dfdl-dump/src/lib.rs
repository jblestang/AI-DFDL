//! Core library for the `dfdl-dump` command-line utility.
//!
//! Provides panic-free command-line argument parsing, filesystem-aware DFDL schema
//! compilation (supporting relative `xs:include` and `xs:import` directives),
//! binary payload parsing via [`ParserEngine`], and indented XML Infoset serialization.

#![deny(missing_docs)]

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use dfdl_core::error::{DFDLError, DFDLErrorKind};
use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetBuilder, InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ParserEngine;
use dfdl_core::limits::WorkBudget;
use dfdl_core::schema::ir::CompiledSchema;
use dfdl_schema::resolver::SchemaResolver;
use dfdl_schema::SchemaCompiler;

/// Help banner describing `dfdl-dump` command-line usage and options.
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

/// Parsed command-line action for `dfdl-dump`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// Display usage instructions and exit with status 0.
    ShowHelp,
    /// Execute schema compilation, binary parsing, and XML Infoset emission.
    Run(CliConfig),
}

/// Validated runtime configuration extracted from command-line arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliConfig {
    /// Filesystem path to the input DFDL XML Schema file.
    pub schema_path: PathBuf,
    /// Filesystem path to the input binary payload file.
    pub input_path: PathBuf,
    /// Optional distinguished root element local name.
    pub root_element: Option<String>,
    /// External DFDL variable bindings declared on the command line as `(name, value)`.
    pub variables: Vec<(String, String)>,
    /// Whether to allow unconsumed trailing sub-byte zero padding (< 8 bits of zeros) after root element parse.
    pub allow_leftover_data: bool,
}

/// Typed error returned by `dfdl-dump` argument parsing, file I/O, or DFDL execution.
#[derive(Debug)]
pub enum DumpError {
    /// Invalid or incomplete command-line arguments.
    Cli(String),
    /// Filesystem read failure associated with a specific path.
    Io {
        /// Path that failed to be read.
        path: PathBuf,
        /// Underlying OS I/O error.
        source: std::io::Error,
    },
    /// DFDL schema compilation or binary parsing error.
    Dfdl(DFDLError),
}

impl fmt::Display for DumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cli(msg) => write!(f, "CLI error: {msg}"),
            Self::Io { path, source } => write!(f, "I/O error reading '{}': {source}", path.display()),
            Self::Dfdl(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for DumpError {}

impl From<DFDLError> for DumpError {
    fn from(err: DFDLError) -> Self {
        Self::Dfdl(err)
    }
}

/// Splits a variable binding argument `<name>=<value>` into name and value strings.
///
/// # Errors
/// Returns [`DumpError::Cli`] if `=` is missing or the variable name is empty.
fn split_var_binding(s: &str) -> Result<(String, String), DumpError> {
    let Some((name, val)) = s.split_once('=') else {
        return Err(DumpError::Cli(format!(
            "Invalid variable definition '{s}': expected '<name>=<value>' format"
        )));
    };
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
/// (`--schema` / `-s`, `--input` / `-i`), plus an optional `--root` / `-r` selector
/// and multiple external variable bindings (`-D<VAR>=<VAL>`, `-D <VAR>=<VAL>`, `--var <VAR>=<VAL>`).
///
/// # Errors
/// Returns [`DumpError::Cli`] if required arguments are missing, duplicated, or unrecognized.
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
            "-h" | "--help" => return Ok(CliAction::ShowHelp),
            "-l" | "--allow-leftover" | "--allow-leftover-data" | "--partial" => {
                allow_leftover_data = true;
            }
            "-s" | "--schema" => {
                let val = iter.next().ok_or_else(|| {
                    DumpError::Cli(format!("Missing file path after '{arg}'"))
                })?;
                if schema_path.is_some() {
                    return Err(DumpError::Cli("Schema file specified more than once".into()));
                }
                schema_path = Some(PathBuf::from(val));
            }
            "-i" | "--input" => {
                let val = iter.next().ok_or_else(|| {
                    DumpError::Cli(format!("Missing file path after '{arg}'"))
                })?;
                if input_path.is_some() {
                    return Err(DumpError::Cli("Input file specified more than once".into()));
                }
                input_path = Some(PathBuf::from(val));
            }
            "-r" | "--root" => {
                let val = iter.next().ok_or_else(|| {
                    DumpError::Cli(format!("Missing element name after '{arg}'"))
                })?;
                if root_element.is_some() {
                    return Err(DumpError::Cli("Root element specified more than once".into()));
                }
                root_element = Some(val);
            }
            "-D" | "-V" | "--var" | "--variable" => {
                let val = iter.next().ok_or_else(|| {
                    DumpError::Cli(format!("Missing '<name>=<value>' after '{arg}'"))
                })?;
                variables.push(split_var_binding(&val)?);
            }
            flag if flag.starts_with("--var=") => {
                let rest = &flag["--var=".len()..];
                variables.push(split_var_binding(rest)?);
            }
            flag if flag.starts_with("--variable=") => {
                let rest = &flag["--variable=".len()..];
                variables.push(split_var_binding(rest)?);
            }
            flag if (flag.starts_with("-D") || flag.starts_with("-V")) && flag.len() > 2 => {
                let rest = &flag[2..];
                variables.push(split_var_binding(rest)?);
            }
            flag if flag.starts_with('-') => {
                return Err(DumpError::Cli(format!(
                    "Unknown option '{flag}'. Run with --help for usage."
                )));
            }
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

/// Built-in Apache Daffodil `DFDLGeneralFormat.dfdl.xsd` fallback for classpath-style includes.
const BUILTIN_GENERAL_FORMAT_XSD: &str =
    include_str!("../../dfdl-benchmark/assets/schemas/DFDLGeneralFormat.dfdl.xsd");

/// Built-in Apache Daffodil `DFDLGeneralFormatBase.dfdl.xsd` fallback for classpath-style includes.
const BUILTIN_GENERAL_FORMAT_BASE_XSD: &str =
    include_str!("../../dfdl-benchmark/assets/schemas/DFDLGeneralFormatBase.dfdl.xsd");

/// Filesystem-backed [`SchemaResolver`] that resolves relative and classpath-style
/// `xs:include` / `xs:import` locations against the importing document's directory,
/// the root schema directory, or built-in Apache Daffodil base format definitions.
struct FilesystemResolver {
    root_dir: Option<PathBuf>,
}

impl FilesystemResolver {
    /// Creates a resolver anchored at the parent directory of `schema_path`.
    fn for_schema_file(schema_path: &Path) -> Self {
        Self {
            root_dir: schema_path.parent().map(Path::to_path_buf),
        }
    }
}

impl SchemaResolver for FilesystemResolver {
    fn resolve_schema(&mut self, location: &str, base_uri: Option<&str>) -> Option<String> {
        let rel_loc = Path::new(location.trim_start_matches('/'));
        let file_name = rel_loc.file_name().map(Path::new);

        // 1. Resolve relative to base_uri's parent directory if base_uri is a file path.
        if let Some(base) = base_uri {
            if let Some(parent) = Path::new(base).parent() {
                if let Ok(xml) = fs::read_to_string(parent.join(rel_loc)) {
                    return Some(xml);
                }
                if let Some(fname) = file_name {
                    if let Ok(xml) = fs::read_to_string(parent.join(fname)) {
                        return Some(xml);
                    }
                }
            }
        }

        // 2. Resolve relative to the root schema's parent directory.
        if let Some(ref dir) = self.root_dir {
            if let Ok(xml) = fs::read_to_string(dir.join(rel_loc)) {
                return Some(xml);
            }
            if let Some(fname) = file_name {
                if let Ok(xml) = fs::read_to_string(dir.join(fname)) {
                    return Some(xml);
                }
            }
        }

        // 3. Direct path lookup, falling back to standard Apache Daffodil classpath formats.
        if let Ok(xml) = fs::read_to_string(Path::new(location)) {
            return Some(xml);
        }
        if location.ends_with("DFDLGeneralFormat.dfdl.xsd") {
            return Some(String::from(BUILTIN_GENERAL_FORMAT_XSD));
        }
        if location.ends_with("DFDLGeneralFormatBase.dfdl.xsd") {
            return Some(String::from(BUILTIN_GENERAL_FORMAT_BASE_XSD));
        }

        None
    }
}

/// Loads and compiles a DFDL XML Schema file from disk, resolving any relative includes.
///
/// Automatically initializes standard and extension DFDL layers before compilation.
///
/// # Errors
/// Returns [`DumpError::Io`] if the schema file cannot be read, or [`DumpError::Dfdl`]
/// if schema compilation fails.
pub fn compile_schema_file(
    schema_path: &Path,
    root_element: Option<&str>,
) -> Result<CompiledSchema, DumpError> {
    dfdl_layers::init();

    let schema_xml = fs::read_to_string(schema_path).map_err(|source| DumpError::Io {
        path: schema_path.to_path_buf(),
        source,
    })?;

    let resolver = FilesystemResolver::for_schema_file(schema_path);
    let compiler = SchemaCompiler::new();
    let compiled =
        compiler.compile_str_with_resolver_and_root(&schema_xml, resolver, root_element)?;
    Ok(compiled)
}

/// Parses `payload` bytes using `schema` with optional external variables and serializes the public infoset to XML.
///
/// Hidden DFDL groups (`dfdl:hiddenGroupRef`) are stripped from the resulting document
/// in accordance with DFDL 1.0 §14.5 before XML serialization.
///
/// External DFDL variables declared on the command line (`-D<var>=<val>`, `--var <var>=<val>`)
/// are bound into the active variable map prior to document parsing.
/// Optionally allows unconsumed trailing data after root element parse when `allow_leftover_data` is `true`.
///
/// # Errors
/// Returns [`DumpError::Dfdl`] if binary parsing, variable binding, or DFDL validation fails.
pub fn parse_bytes_to_xml_with_options(
    schema: &CompiledSchema,
    payload: &[u8],
    variables: &[(String, String)],
    allow_leftover_data: bool,
) -> Result<String, DumpError> {
    dfdl_layers::init();

    let (bit_order, byte_order) = schema.root_term().map_or(
        (BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian),
        |term| (term.properties.bit_order, term.properties.byte_order),
    );

    let source = SliceByteSource::new(payload);
    let mut reader = BitReader::new(source, bit_order, byte_order);

    // Scale work budget proportionally to input size with a 1,000,000-step floor.
    let step_limit = payload.len().saturating_mul(64).max(1_000_000);
    let mut budget = WorkBudget::new(step_limit);

    let mut parser = ParserEngine::new(schema, &mut reader, &mut budget);
    for (name, val) in variables {
        parser.set_external_variable(name, val)?;
    }

    let doc = if allow_leftover_data {
        let mut builder = InfosetBuilder::new();
        builder.push_event(InfosetEvent::StartDocument)?;
        let root_id = schema.root_element_id;
        parser.parse_term(root_id, &mut builder)?;
        builder.push_event(InfosetEvent::EndDocument)?;

        if !reader.is_eof() {
            let pos = reader.position().0;
            let rem = reader.remaining_bits();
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
                return Err(DumpError::Dfdl(DFDLError::new(DFDLErrorKind::Parse, &msg)));
            }
        }

        builder.build()?.into_stripped_hidden()
    } else {
        parser.parse_document()?.into_stripped_hidden()
    };
    Ok(infoset_to_xml(&doc))
}

/// Parses `payload` bytes using `schema` with optional external variables and serializes the public infoset to XML.
///
/// Hidden DFDL groups (`dfdl:hiddenGroupRef`) are stripped from the resulting document
/// in accordance with DFDL 1.0 §14.5 before XML serialization.
///
/// External DFDL variables declared on the command line (`-D<var>=<val>`, `--var <var>=<val>`)
/// are bound into the active variable map prior to document parsing.
///
/// # Errors
/// Returns [`DumpError::Dfdl`] if binary parsing, variable binding, or DFDL validation fails.
pub fn parse_bytes_to_xml_with_variables(
    schema: &CompiledSchema,
    payload: &[u8],
    variables: &[(String, String)],
) -> Result<String, DumpError> {
    parse_bytes_to_xml_with_options(schema, payload, variables, false)
}

/// Parses `payload` bytes using `schema` and serializes the public infoset to XML.
///
/// Convenience wrapper delegating to [`parse_bytes_to_xml_with_variables`] with empty variables.
///
/// # Errors
/// Returns [`DumpError::Dfdl`] if binary parsing or DFDL validation fails.
pub fn parse_bytes_to_xml(schema: &CompiledSchema, payload: &[u8]) -> Result<String, DumpError> {
    parse_bytes_to_xml_with_variables(schema, payload, &[])
}

/// Compiles `config.schema_path`, reads `config.input_path`, and returns the XML Infoset string.
///
/// Binds any external DFDL variables specified via `config.variables` into the parser engine.
///
/// # Errors
/// Returns [`DumpError`] if file I/O, schema compilation, variable binding, or payload parsing fails.
pub fn dump_files_to_xml(config: &CliConfig) -> Result<String, DumpError> {
    let schema = compile_schema_file(&config.schema_path, config.root_element.as_deref())?;
    let payload = fs::read(&config.input_path).map_err(|source| DumpError::Io {
        path: config.input_path.clone(),
        source,
    })?;
    parse_bytes_to_xml_with_options(
        &schema,
        &payload,
        &config.variables,
        config.allow_leftover_data,
    )
}

/// Serializes an [`InfosetDocument`] into an indented UTF-8 XML Infoset string.
///
/// Automatically binds `xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"` on the
/// root element whenever any element in the document carries `xsi:nil="true"`.
#[must_use]
pub fn infoset_to_xml(doc: &InfosetDocument) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if let Some(ref root) = doc.root {
        let emit_xsi_ns = contains_nil_element(root);
        format_element_xml(root, 0, emit_xsi_ns, &mut xml);
    }
    xml
}

/// Checks recursively whether `elem` or any of its descendants is in `ElementState::Nil`.
fn contains_nil_element(elem: &InfosetElement) -> bool {
    if elem.is_hidden {
        return false;
    }
    if matches!(elem.state, ElementState::Nil) {
        return true;
    }
    elem.children.iter().any(|child| match child {
        InfosetNode::Element(ref child_elem) => contains_nil_element(child_elem),
    })
}

/// Formats a single [`InfosetElement`] and its children recursively with 2-space indentation.
fn format_element_xml(
    elem: &InfosetElement,
    indent: usize,
    declare_xsi_ns: bool,
    out: &mut String,
) {
    if elem.state.is_absent() || elem.is_hidden {
        return;
    }

    let tag = &elem.name.local_name;
    for _ in 0..indent {
        out.push_str("  ");
    }

    let xsi_decl = if declare_xsi_ns {
        " xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\""
    } else {
        ""
    };

    if elem.children.is_empty() {
        match &elem.state {
            ElementState::Value(val) => {
                out.push('<');
                out.push_str(tag);
                out.push_str(xsi_decl);
                out.push('>');
                escape_xml_text(&val.to_string(), out);
                out.push_str("</");
                out.push_str(tag);
                out.push_str(">\n");
            }
            ElementState::Nil => {
                out.push('<');
                out.push_str(tag);
                out.push_str(xsi_decl);
                out.push_str(" xsi:nil=\"true\"/>\n");
            }
            ElementState::Empty | ElementState::NoValue | ElementState::Absent => {
                out.push('<');
                out.push_str(tag);
                out.push_str(xsi_decl);
                out.push_str("/>\n");
            }
        }
    } else {
        out.push('<');
        out.push_str(tag);
        out.push_str(xsi_decl);
        out.push_str(">\n");

        let next_indent = indent.saturating_add(1);
        for child in &elem.children {
            match child {
                InfosetNode::Element(ref child_elem) => {
                    format_element_xml(child_elem, next_indent, false, out);
                }
            }
        }

        for _ in 0..indent {
            out.push_str("  ");
        }
        out.push_str("</");
        out.push_str(tag);
        out.push_str(">\n");
    }
}

/// Escapes XML predefined entities (`&`, `<`, `>`, `"`, `'`) in element character data.
fn escape_xml_text(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_parse_cli_args_positional_and_flags() {
        // Positional invocation
        let act = parse_cli_args(["schema.dfdl.xsd", "payload.bin"]).unwrap();
        assert_eq!(
            act,
            CliAction::Run(CliConfig {
                schema_path: PathBuf::from("schema.dfdl.xsd"),
                input_path: PathBuf::from("payload.bin"),
                root_element: None,
                variables: Vec::new(),
                allow_leftover_data: false,
            })
        );

        // Explicit flags with --root
        let act_flags = parse_cli_args([
            "--schema",
            "a.dfdl.xsd",
            "--input",
            "b.bin",
            "--root",
            "Packet",
        ])
        .unwrap();
        assert_eq!(
            act_flags,
            CliAction::Run(CliConfig {
                schema_path: PathBuf::from("a.dfdl.xsd"),
                input_path: PathBuf::from("b.bin"),
                root_element: Some(String::from("Packet")),
                variables: Vec::new(),
                allow_leftover_data: false,
            })
        );

        // Help flag
        assert_eq!(parse_cli_args(["--help"]).unwrap(), CliAction::ShowHelp);
        assert_eq!(parse_cli_args(["-h"]).unwrap(), CliAction::ShowHelp);
    }

    #[test]
    fn test_parse_cli_args_rejects_invalid_combinations() {
        assert!(parse_cli_args(Vec::<String>::new()).is_err());
        assert!(parse_cli_args(["only_schema.xsd"]).is_err());
        assert!(parse_cli_args(["a.xsd", "b.bin", "extra.bin"]).is_err());
        assert!(parse_cli_args(["--unknown", "a.xsd", "b.bin"]).is_err());
        assert!(parse_cli_args(["--schema"]).is_err());
        assert!(parse_cli_args(["--schema", "a.xsd", "--schema", "b.xsd"]).is_err());
        assert!(parse_cli_args(["--schema", "a.xsd", "--input"]).is_err());
        assert!(parse_cli_args(["a.xsd", "b.bin", "--root"]).is_err());
    }

    #[test]
    fn test_parse_cli_args_variables() {
        // Test -D flag variants: attached (-Dvar=val), separate (-D var=val)
        let act1 = parse_cli_args([
            "schema.dfdl.xsd",
            "payload.bin",
            "-DbyteOrder=littleEndian",
            "-D",
            "count=42",
        ])
        .unwrap();
        assert_eq!(
            act1,
            CliAction::Run(CliConfig {
                schema_path: PathBuf::from("schema.dfdl.xsd"),
                input_path: PathBuf::from("payload.bin"),
                root_element: None,
                variables: vec![
                    ("byteOrder".to_string(), "littleEndian".to_string()),
                    ("count".to_string(), "42".to_string()),
                ],
                allow_leftover_data: false,
            })
        );

        // Test -V flag variants and --var / --variable flags with = and space
        let act2 = parse_cli_args([
            "-Vprefix:var1=val1",
            "-V",
            "{http://example.com}var2=val2",
            "--var",
            "var3=val3",
            "--var=var4=val4",
            "--variable",
            "var5=val5",
            "--variable=var6=val6=with=equals",
            "schema.dfdl.xsd",
            "payload.bin",
        ])
        .unwrap();
        assert_eq!(
            act2,
            CliAction::Run(CliConfig {
                schema_path: PathBuf::from("schema.dfdl.xsd"),
                input_path: PathBuf::from("payload.bin"),
                root_element: None,
                variables: vec![
                    ("prefix:var1".to_string(), "val1".to_string()),
                    ("{http://example.com}var2".to_string(), "val2".to_string()),
                    ("var3".to_string(), "val3".to_string()),
                    ("var4".to_string(), "val4".to_string()),
                    ("var5".to_string(), "val5".to_string()),
                    ("var6".to_string(), "val6=with=equals".to_string()),
                ],
                allow_leftover_data: false,
            })
        );

        // Invalid variable arguments
        assert!(parse_cli_args(["schema.xsd", "data.bin", "-D"]).is_err());
        assert!(parse_cli_args(["schema.xsd", "data.bin", "-Dnoequals"]).is_err());
        assert!(parse_cli_args(["schema.xsd", "data.bin", "-D=emptyname"]).is_err());
        assert!(parse_cli_args(["schema.xsd", "data.bin", "--var"]).is_err());
        assert!(parse_cli_args(["schema.xsd", "data.bin", "--var="]).is_err());
        assert!(parse_cli_args(["schema.xsd", "data.bin", "--var=noequals"]).is_err());
    }

    #[test]
    fn test_end_to_end_dump_files_with_include_and_root() {
        let dir = unique_temp_dir("dfdl_dump_e2e");
        let base_xsd = dir.join("types.dfdl.xsd");
        let main_xsd = dir.join("protocol.dfdl.xsd");
        let bin_file = dir.join("frame.bin");

        fs::write(
            &base_xsd,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:annotation>
        <xs:appinfo source="http://www.dfdl.org/7793">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bytes"
                         lengthUnits="bytes" representation="binary"/>
        </xs:appinfo>
    </xs:annotation>
</xs:schema>"#,
        )
        .unwrap();

        fs::write(
            &main_xsd,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:include schemaLocation="types.dfdl.xsd"/>
    <xs:group name="HiddenPad">
        <xs:sequence>
            <xs:element name="Pad" type="xs:unsignedByte" default="255" dfdl:lengthKind="explicit" dfdl:length="1"/>
        </xs:sequence>
    </xs:group>
    <xs:element name="UnusedRoot" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:length="2"/>
    <xs:element name="Frame">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Id" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:length="2"/>
                <xs:sequence dfdl:hiddenGroupRef="HiddenPad"/>
                <xs:element name="Label" type="xs:string" dfdl:representation="text"
                            dfdl:encoding="ASCII" dfdl:lengthKind="explicit" dfdl:length="5"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#,
        )
        .unwrap();

        // Id = 0x0102 (258), hidden Pad = 0xFF, Label = "A<B&C"
        fs::write(&bin_file, b"\x01\x02\xFFA<B&C").unwrap();

        let cfg = CliConfig {
            schema_path: main_xsd,
            input_path: bin_file,
            root_element: Some(String::from("Frame")),
            variables: Vec::new(),
            allow_leftover_data: false,
        };

        let xml = dump_files_to_xml(&cfg).unwrap();
        let expected = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<Frame>
  <Id>258</Id>
  <Label>A&lt;B&amp;C</Label>
</Frame>
";
        assert_eq!(xml, expected);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_nillable_element_emits_xsi_namespace() {
        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="ASCII"/>
    <xs:element name="NullableCode" type="xs:int" nillable="true"
                dfdl:nilKind="literalValue" dfdl:nilValue="NULL"
                dfdl:lengthKind="explicit" dfdl:length="4"/>
</xs:schema>"#;
        let schema = SchemaCompiler::new().compile_str(schema_xml).unwrap();
        let xml = parse_bytes_to_xml(&schema, b"NULL").unwrap();
        assert_eq!(
            xml,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <NullableCode xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"true\"/>\n"
        );
    }

    #[test]
    fn test_missing_file_and_malformed_payload_errors() {
        let err = compile_schema_file(Path::new("/nonexistent/schema.dfdl.xsd"), None).unwrap_err();
        assert!(err.to_string().contains("I/O error"));

        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes"/>
    <xs:element name="Word" type="xs:unsignedInt" dfdl:lengthKind="explicit" dfdl:length="4"/>
</xs:schema>"#;
        let schema = SchemaCompiler::new().compile_str(schema_xml).unwrap();
        // Truncated 2-byte input for 4-byte element must fail cleanly without panicking.
        assert!(parse_bytes_to_xml(&schema, b"\x01\x02").is_err());
    }

    #[test]
    fn test_daffodil_classpath_general_format_fallback() {
        let dir = unique_temp_dir("dfdl_dump_classpath");
        let xsd = dir.join("classpath_user.dfdl.xsd");
        let bin = dir.join("val.bin");

        fs::write(
            &xsd,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
    <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format ref="GeneralFormat" representation="binary" byteOrder="bigEndian" lengthUnits="bytes"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="Count" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:length="2"/>
</xs:schema>"#,
        )
        .unwrap();
        fs::write(&bin, b"\x00\x2A").unwrap();

        let xml = dump_files_to_xml(&CliConfig {
            schema_path: xsd,
            input_path: bin,
            root_element: None,
            variables: Vec::new(),
            allow_leftover_data: false,
        })
        .unwrap();
        assert_eq!(xml, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Count>42</Count>\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_dump_files_with_external_variable() {
        let dir = unique_temp_dir("dfdl_dump_vars");
        let xsd = dir.join("vars.dfdl.xsd");
        let bin = dir.join("empty.bin");

        // Schema with a defineVariable whose default is 10, overridden via CLI to 99
        fs::write(
            &xsd,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:ex="http://example.com/vars">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"/>
    <dfdl:defineVariable name="multiplier" type="xs:int" defaultValue="10" external="true"/>
    <xs:element name="Calculated" type="xs:int" dfdl:inputValueCalc="{ $multiplier + 1 }"/>
</xs:schema>"#,
        )
        .unwrap();
        fs::write(&bin, b"").unwrap();

        // 1. Without variable override: uses default value (10 + 1 = 11)
        let cfg_default = CliConfig {
            schema_path: xsd.clone(),
            input_path: bin.clone(),
            root_element: None,
            variables: Vec::new(),
            allow_leftover_data: false,
        };
        let xml_default = dump_files_to_xml(&cfg_default).unwrap();
        assert_eq!(
            xml_default,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Calculated>11</Calculated>\n"
        );

        // 2. With variable override via local name: 99 + 1 = 100
        let cfg_override = CliConfig {
            schema_path: xsd.clone(),
            input_path: bin.clone(),
            root_element: None,
            variables: vec![("multiplier".to_string(), "99".to_string())],
            allow_leftover_data: false,
        };
        let xml_override = dump_files_to_xml(&cfg_override).unwrap();
        assert_eq!(
            xml_override,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Calculated>100</Calculated>\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_dump_files_with_allow_leftover_data() {
        let dir = unique_temp_dir("dfdl_dump_leftover");
        let xsd = dir.join("fixed.dfdl.xsd");
        let bin_zero_pad = dir.join("data_with_zero_pad.bin");
        let bin_nonzero_pad = dir.join("data_with_nonzero_pad.bin");
        let bin_byte_leftover = dir.join("data_with_byte_leftover.bin");

        fs::write(
            &xsd,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"/>
    <xs:element name="ShortVal" type="xs:unsignedShort" dfdl:lengthKind="explicit" dfdl:lengthUnits="bits" dfdl:length="12"/>
</xs:schema>"#,
        )
        .unwrap();
        // 12 bits data (0x012 = 18), 4 trailing bits of zero: [0x01, 0x20]
        fs::write(&bin_zero_pad, b"\x01\x20").unwrap();
        // 12 bits data (0x012 = 18), 4 trailing bits with non-zero bit: [0x01, 0x21]
        fs::write(&bin_nonzero_pad, b"\x01\x21").unwrap();
        // 12 bits data, 12 trailing zero bits (>= 8 bits remaining): [0x01, 0x20, 0x00]
        fs::write(&bin_byte_leftover, b"\x01\x20\x00").unwrap();

        // 1. Without allow_leftover_data: fails even with 4 zero padding bits
        let cfg_strict = CliConfig {
            schema_path: xsd.clone(),
            input_path: bin_zero_pad.clone(),
            root_element: None,
            variables: Vec::new(),
            allow_leftover_data: false,
        };
        assert!(dump_files_to_xml(&cfg_strict).is_err());

        // 2. With allow_leftover_data: succeeds for < 8 bits of zero padding
        let cfg_lenient = CliConfig {
            schema_path: xsd.clone(),
            input_path: bin_zero_pad.clone(),
            root_element: None,
            variables: Vec::new(),
            allow_leftover_data: true,
        };
        let xml = dump_files_to_xml(&cfg_lenient).unwrap();
        assert_eq!(
            xml,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ShortVal>18</ShortVal>\n"
        );

        // 3. With allow_leftover_data: fails if remaining < 8 bits contain non-zero bit
        let cfg_nonzero = CliConfig {
            schema_path: xsd.clone(),
            input_path: bin_nonzero_pad.clone(),
            root_element: None,
            variables: Vec::new(),
            allow_leftover_data: true,
        };
        assert!(dump_files_to_xml(&cfg_nonzero).is_err());

        // 4. With allow_leftover_data: fails if remaining bits >= 8 (even if all zeros)
        let cfg_byte_leftover = CliConfig {
            schema_path: xsd.clone(),
            input_path: bin_byte_leftover.clone(),
            root_element: None,
            variables: Vec::new(),
            allow_leftover_data: true,
        };
        assert!(dump_files_to_xml(&cfg_byte_leftover).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn test_benchmark_decode_speed() {
        use std::time::Instant;

        println!("\n================================================================================");
        println!("                         dfdl-dump Decoding Speed Benchmark                      ");
        println!("================================================================================");

        // 1. Benchmark with Link 16 (if available on /Volumes/NO NAME/)
        let l16_xsd = Path::new("/Volumes/NO NAME/link16ed6-daffodil.xsd");
        let l16_bin = Path::new("/Volumes/NO NAME/link16ed6-247.bin");

        if l16_xsd.exists() && l16_bin.exists() {
            println!("\n--- [Dataset 1]: Link 16 J12.7 (52,187-line XSD, 3-Word Tactical Payload) ---");
            let raw_data = fs::read(l16_bin).unwrap();
            let payload_29b = &raw_data[..29]; // 225 bits + 7 bits sub-byte padding

            let t_compile_start = Instant::now();
            let schema = compile_schema_file(l16_xsd, Some("ms:Message_J12.7"))
                .or_else(|_| compile_schema_file(l16_xsd, Some("Message_J12.7")))
                .expect("Link16 compilation failed");
            let compile_time = t_compile_start.elapsed();
            println!("  Schema Compilation Time   : {:.2} ms", compile_time.as_secs_f64() * 1000.0);

            let vars = vec![("word-padding-bits".to_string(), "5".to_string())];

            // Warmup
            for _ in 0..50 {
                let _ = parse_bytes_to_xml_with_options(&schema, payload_29b, &vars, true).unwrap();
            }

            // Benchmark Decode + XML Serialization
            let iterations = 2_000;
            let mut latencies_us = Vec::with_capacity(iterations);
            let mut parse_us = Vec::with_capacity(iterations);
            let mut build_us = Vec::with_capacity(iterations);
            let mut strip_us = Vec::with_capacity(iterations);
            let mut xml_us = Vec::with_capacity(iterations);
            let t_bench_start = Instant::now();

            let (bit_order, byte_order) = schema.root_term().map_or(
                (BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian),
                |term| (term.properties.bit_order, term.properties.byte_order),
            );

            for _ in 0..iterations {
                let t_iter = Instant::now();

                let source = SliceByteSource::new(payload_29b);
                let mut reader = BitReader::new(source, bit_order, byte_order);
                let mut budget = WorkBudget::new(1_000_000);
                let mut parser = ParserEngine::new(&schema, &mut reader, &mut budget);
                for (name, val) in &vars {
                    parser.set_external_variable(name, val).unwrap();
                }

                let t1 = Instant::now();
                let mut builder = InfosetBuilder::new();
                builder.push_event(InfosetEvent::StartDocument).unwrap();
                parser.parse_term(schema.root_element_id, &mut builder).unwrap();
                builder.push_event(InfosetEvent::EndDocument).unwrap();
                let t2 = Instant::now();

                let doc = builder.build().unwrap();
                let t3 = Instant::now();

                let stripped = doc.into_stripped_hidden();
                let t4 = Instant::now();

                let _xml = infoset_to_xml(&stripped);
                let t5 = Instant::now();

                latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
                parse_us.push(t2.duration_since(t1).as_nanos() as f64 / 1_000.0);
                build_us.push(t3.duration_since(t2).as_nanos() as f64 / 1_000.0);
                strip_us.push(t4.duration_since(t3).as_nanos() as f64 / 1_000.0);
                xml_us.push(t5.duration_since(t4).as_nanos() as f64 / 1_000.0);
            }

            let total_bench_time = t_bench_start.elapsed();
            latencies_us.sort_by(|a, b| a.partial_cmp(b).unwrap());

            let median_us = latencies_us[iterations / 2];
            let mean_us = latencies_us.iter().sum::<f64>() / iterations as f64;
            let p90_us = latencies_us[(iterations as f64 * 0.90) as usize];
            let p99_us = latencies_us[(iterations as f64 * 0.99) as usize];
            let min_us = latencies_us[0];
            let max_us = latencies_us[iterations - 1];
            let msgs_per_sec = iterations as f64 / total_bench_time.as_secs_f64();

            let avg_parse = parse_us.iter().sum::<f64>() / iterations as f64;
            let avg_build = build_us.iter().sum::<f64>() / iterations as f64;
            let avg_strip = strip_us.iter().sum::<f64>() / iterations as f64;
            let avg_xml = xml_us.iter().sum::<f64>() / iterations as f64;
            let avg_setup = mean_us - (avg_parse + avg_build + avg_strip + avg_xml);

            println!("  Iterations Executed       : {}", iterations);
            println!("  Total Decoding Time       : {:.2} ms", total_bench_time.as_secs_f64() * 1000.0);
            println!("  Mean Latency              : {:.2} µs ({:.4} ms)", mean_us, mean_us / 1000.0);
            println!("  Median (p50) Latency      : {:.2} µs", median_us);
            println!("  p90 Latency               : {:.2} µs", p90_us);
            println!("  p99 Latency               : {:.2} µs", p99_us);
            println!("  Min / Max Latency         : {:.2} µs / {:.2} µs", min_us, max_us);
            println!("  Throughput                : {:.0} msgs/sec", msgs_per_sec);
            println!("  --- Hotpath Latency Breakdown ---");
            println!("  1. Binary Parsing & BitIO : {:>6.2} µs ({:>5.1}%)", avg_parse, avg_parse / mean_us * 100.0);
            println!("  2. Infoset Tree Build     : {:>6.2} µs ({:>5.1}%)", avg_build, avg_build / mean_us * 100.0);
            println!("  3. Strip Hidden Groups    : {:>6.2} µs ({:>5.1}%)", avg_strip, avg_strip / mean_us * 100.0);
            println!("  4. XML Serialization      : {:>6.2} µs ({:>5.1}%)", avg_xml, avg_xml / mean_us * 100.0);
            println!("  5. Engine Setup & Vars    : {:>6.2} µs ({:>5.1}%)", avg_setup, avg_setup / mean_us * 100.0);
        }

        // 2. Synthetic Multi-field Binary Protocol Benchmark (Standalone self-contained)
        println!("\n--- [Dataset 2]: High-Throughput Binary Telemetry Packet (Self-Contained) ---");
        let dir = unique_temp_dir("bench_telemetry");
        let xsd_path = dir.join("telemetry.dfdl.xsd");
        fs::write(
            &xsd_path,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TelemetryPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="sync" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="msgId" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="sequence" type="xs:unsignedInt" dfdl:length="4"/>
                <xs:element name="timestamp" type="xs:unsignedLong" dfdl:length="8"/>
                <xs:element name="latitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="longitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="altitude" type="xs:short" dfdl:length="2"/>
                <xs:element name="velocity" type="xs:short" dfdl:length="2"/>
                <xs:element name="heading" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="status" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="checksum" type="xs:unsignedShort" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#,
        ).unwrap();

        // 32-byte binary telemetry packet
        let payload: [u8; 32] = [
            0xEB, 0x90,             // sync
            0x42,                   // msgId
            0x00, 0x01, 0xE2, 0x40, // sequence (123456)
            0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp
            0x02, 0xB6, 0x7A, 0x10, // latitude
            0xFD, 0x49, 0x85, 0xF0, // longitude
            0x0B, 0xB8,             // altitude (3000)
            0x01, 0xF4,             // velocity (500)
            0x00, 0xB4,             // heading (180)
            0x01,                   // status
            0x12, 0x34,             // checksum
        ];

        let t_compile = Instant::now();
        let schema = compile_schema_file(&xsd_path, None).expect("telemetry compile failed");
        let compile_duration = t_compile.elapsed();
        println!("  Schema Compilation Time   : {:.2} ms", compile_duration.as_secs_f64() * 1000.0);

        let iterations = 10_000;
        // Warmup
        for _ in 0..100 {
            let _ = parse_bytes_to_xml_with_options(&schema, &payload, &[], false).unwrap();
        }

        let mut latencies_us = Vec::with_capacity(iterations);
        let t_bench_start = Instant::now();
        for _ in 0..iterations {
            let t_iter = Instant::now();
            let _ = parse_bytes_to_xml_with_options(&schema, &payload, &[], false).unwrap();
            latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
        }
        let total_time = t_bench_start.elapsed();

        latencies_us.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median_us = latencies_us[iterations / 2];
        let mean_us = latencies_us.iter().sum::<f64>() / iterations as f64;
        let p90_us = latencies_us[(iterations as f64 * 0.90) as usize];
        let p99_us = latencies_us[(iterations as f64 * 0.99) as usize];
        let min_us = latencies_us[0];
        let max_us = latencies_us[iterations - 1];
        let msgs_per_sec = iterations as f64 / total_time.as_secs_f64();
        let mb_per_sec = (iterations as f64 * payload.len() as f64) / (1024.0 * 1024.0 * total_time.as_secs_f64());

        println!("  Iterations Executed       : {}", iterations);
        println!("  Total Decoding Time       : {:.2} ms", total_time.as_secs_f64() * 1000.0);
        println!("  Mean Latency              : {:.2} µs ({:.4} ms)", mean_us, mean_us / 1000.0);
        println!("  Median (p50) Latency      : {:.2} µs", median_us);
        println!("  p90 Latency               : {:.2} µs", p90_us);
        println!("  p99 Latency               : {:.2} µs", p99_us);
        println!("  Min / Max Latency         : {:.2} µs / {:.2} µs", min_us, max_us);
        println!("  Throughput                : {:.0} msgs/sec ({:.2} MB/sec payload)", msgs_per_sec, mb_per_sec);
        println!("================================================================================\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn test_benchmark_pure_parse_unparse() {
        use std::time::Instant;
        use dfdl_core::io::bitstream::BitWriter;
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::kernel::UnparserEngine;

        println!("\n================================================================================");
        println!("             dfdl-dump Pure Parse & Unparse Benchmark (No XML Dumping)           ");
        println!("================================================================================");

        // 1. Link 16 J12.7 Benchmark (Exact 225 bits = 3 words * 75 bits)
        let l16_xsd = Path::new("/Volumes/NO NAME/link16ed6-daffodil.xsd");
        let l16_bin = Path::new("/Volumes/NO NAME/link16ed6-247.bin");

        if l16_xsd.exists() && l16_bin.exists() {
            println!("\n--- [Dataset 1]: Link 16 J12.7 (52,187-line XSD, Exact 225 Bits Stream) ---");
            let raw_data = fs::read(l16_bin).unwrap();
            let payload_29b = &raw_data[..29]; // contains the 225 bits

            let schema = compile_schema_file(l16_xsd, Some("ms:Message_J12.7"))
                .or_else(|_| compile_schema_file(l16_xsd, Some("Message_J12.7")))
                .expect("Link16 compilation failed");

            let vars = vec![("word-padding-bits".to_string(), "5".to_string())];
            let exact_bits = 225usize;

            let (bit_order, byte_order) = schema.root_term().map_or(
                (BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian),
                |term| (term.properties.bit_order, term.properties.byte_order),
            );

            // Warmup parse
            let mut sample_doc = None;
            for _ in 0..50 {
                let source = SliceByteSource::new(payload_29b);
                let mut reader = BitReader::new(source, bit_order, byte_order);
                reader.set_bit_limit(Some(exact_bits));
                let mut budget = WorkBudget::new(1_000_000);
                let mut parser = ParserEngine::new(&schema, &mut reader, &mut budget);
                for (name, val) in &vars {
                    parser.set_external_variable(name, val).unwrap();
                }
                let doc = parser.parse_document().unwrap();
                sample_doc = Some(doc);
            }

            let doc = sample_doc.unwrap();
            println!("    Parsed Nodes Count      : {}", doc.total_nodes);
            if let Some(ref r) = doc.root {
                println!("    Root Element            : {}", r.name.local_name);
                for c in &r.children {
                    let InfosetNode::Element(ref child) = c;
                    println!("      Word/Section: {} (children: {})", child.name.local_name, child.children.len());
                }
            }

            // Benchmark Pure Parse
            let iterations = 2_000;
            let mut parse_latencies_us = Vec::with_capacity(iterations);
            let t_parse_start = Instant::now();

            for _ in 0..iterations {
                let t_iter = Instant::now();
                let source = SliceByteSource::new(payload_29b);
                let mut reader = BitReader::new(source, bit_order, byte_order);
                reader.set_bit_limit(Some(exact_bits));
                let mut budget = WorkBudget::new(1_000_000);
                let mut parser = ParserEngine::new(&schema, &mut reader, &mut budget);
                for (name, val) in &vars {
                    parser.set_external_variable(name, val).unwrap();
                }
                let _parsed = parser.parse_document().unwrap();
                parse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
            }

            let total_parse_time = t_parse_start.elapsed();
            parse_latencies_us.sort_by(|a, b| a.partial_cmp(b).unwrap());

            let p_median_us = parse_latencies_us[iterations / 2];
            let p_mean_us = parse_latencies_us.iter().sum::<f64>() / iterations as f64;
            let p_p90_us = parse_latencies_us[(iterations as f64 * 0.90) as usize];
            let p_p99_us = parse_latencies_us[(iterations as f64 * 0.99) as usize];
            let p_min_us = parse_latencies_us[0];
            let p_max_us = parse_latencies_us[iterations - 1];
            let p_msgs_per_sec = iterations as f64 / total_parse_time.as_secs_f64();

            println!("  [Pure Parse]");
            println!("    Iterations Executed     : {}", iterations);
            println!("    Exact Input Bits        : {} bits", exact_bits);
            println!("    Total Parse Time        : {:.2} ms", total_parse_time.as_secs_f64() * 1000.0);
            println!("    Mean Latency            : {:.2} µs ({:.4} ms)", p_mean_us, p_mean_us / 1000.0);
            println!("    Median (p50) Latency    : {:.2} µs", p_median_us);
            println!("    p90 Latency             : {:.2} µs", p_p90_us);
            println!("    p99 Latency             : {:.2} µs", p_p99_us);
            println!("    Min / Max Latency       : {:.2} µs / {:.2} µs", p_min_us, p_max_us);
            println!("    Throughput              : {:.0} msgs/sec", p_msgs_per_sec);

            // Granular micro-breakdown of Link 16 parse hotpath
            let mut setup_times = Vec::with_capacity(iterations);
            let mut doc_build_times = Vec::with_capacity(iterations);
            let mut engine_parse_times = Vec::with_capacity(iterations);

            for _ in 0..iterations {
                let t_start = Instant::now();
                let source = SliceByteSource::new(payload_29b);
                let mut reader = BitReader::new(source, bit_order, byte_order);
                reader.set_bit_limit(Some(exact_bits));
                let mut budget = WorkBudget::new(1_000_000);
                let mut parser = ParserEngine::new(&schema, &mut reader, &mut budget);
                for (name, val) in &vars {
                    parser.set_external_variable(name, val).unwrap();
                }
                let t_setup = Instant::now();

                let mut builder = InfosetBuilder::new();
                builder.push_event(InfosetEvent::StartDocument).unwrap();
                parser.parse_term(schema.root_element_id, &mut builder).unwrap();
                builder.push_event(InfosetEvent::EndDocument).unwrap();
                let t_engine = Instant::now();

                let _doc = builder.build().unwrap().into_stripped_hidden();
                let t_build = Instant::now();

                setup_times.push(t_setup.duration_since(t_start).as_nanos() as f64 / 1_000.0);
                engine_parse_times.push(t_engine.duration_since(t_setup).as_nanos() as f64 / 1_000.0);
                doc_build_times.push(t_build.duration_since(t_engine).as_nanos() as f64 / 1_000.0);
            }

            let avg_setup = setup_times.iter().sum::<f64>() / iterations as f64;
            let avg_engine = engine_parse_times.iter().sum::<f64>() / iterations as f64;
            let avg_build = doc_build_times.iter().sum::<f64>() / iterations as f64;

            println!("  --- Pure Parse Hotpath Sub-Phases ---");
            println!("    1. Engine Setup & Variables   : {:>5.2} µs ({:>4.1}%)", avg_setup, avg_setup / p_mean_us * 100.0);
            println!("    2. Core Engine Term Parse     : {:>5.2} µs ({:>4.1}%)", avg_engine, avg_engine / p_mean_us * 100.0);
            println!("    3. Infoset Finalize & Strip   : {:>5.2} µs ({:>4.1}%)", avg_build, avg_build / p_mean_us * 100.0);

            // Detailed Micro-Breakdown of Core Engine Term Parse (7.71 µs)
            {
                use dfdl_core::types::QName;
                use dfdl_core::infoset::DfdlValue;

                // Measure A: Raw BitReader Bit Decoding (reading 39 bit-slices matching Link 16)
                let mut raw_bits_times = Vec::with_capacity(iterations);
                for _ in 0..iterations {
                    let t_start = Instant::now();
                    let source = SliceByteSource::new(payload_29b);
                    let mut reader = BitReader::new(source, bit_order, byte_order);
                    reader.set_bit_limit(Some(exact_bits));
                    while !reader.is_eof() {
                        let bits = 6.min(reader.remaining_bits());
                        if bits == 0 { break; }
                        let _ = reader.read_bits(bits);
                    }
                    raw_bits_times.push(t_start.elapsed().as_nanos() as f64 / 1_000.0);
                }
                let avg_raw_bits = raw_bits_times.iter().sum::<f64>() / iterations as f64;

                // Measure B: Infoset Event Pushing (43 nodes: 39 SimpleValue, 4 Start/End)
                let mut builder_event_times = Vec::with_capacity(iterations);
                let q_word = QName::local("Word");
                let q_field = QName::local("Field");
                for _ in 0..iterations {
                    let t_start = Instant::now();
                    let mut b = InfosetBuilder::new();
                    b.push_event(InfosetEvent::StartDocument).unwrap();
                    b.push_event_with_hidden(InfosetEvent::StartElement { name: q_word.clone(), is_nil: false }, false).unwrap();
                    for _ in 0..39 {
                        b.push_event_with_hidden(InfosetEvent::SimpleValue { name: q_field.clone(), value: DfdlValue::UnsignedInt(42) }, false).unwrap();
                    }
                    b.push_event_with_hidden(InfosetEvent::EndElement { name: q_word.clone() }, false).unwrap();
                    b.push_event(InfosetEvent::EndDocument).unwrap();
                    builder_event_times.push(t_start.elapsed().as_nanos() as f64 / 1_000.0);
                }
                let avg_builder_events = builder_event_times.iter().sum::<f64>() / iterations as f64;
                let remainder = (avg_engine - (avg_raw_bits + avg_builder_events)).max(0.0);

                // Measure C1: Discriminator Evaluations (evaluating the 4 Link 16 discriminators against sample doc)
                let mut disc_times = Vec::with_capacity(iterations);
                let disc_ast1 = dfdl_core::expr::parse_expr("ms:WordFormat_1550-001 eq 0 and ms:LabelJSeries_270-004 eq 12 and ms:SublabelJSeries_271-005 eq 7").unwrap();
                let disc_ast2 = dfdl_core::expr::parse_expr("ms:WordFormat_1550-001 eq 2").unwrap();
                let disc_ast3 = dfdl_core::expr::parse_expr(". eq 0").unwrap();
                let ns_map = vec![("ms".to_string(), "urn:nato:tdl:link16ed6:dfdl".to_string())];

                for _ in 0..iterations {
                    let t_start = Instant::now();
                    let mut b = InfosetBuilder::new();
                    b.push_event(InfosetEvent::StartDocument).unwrap();
                    b.push_event_with_hidden(InfosetEvent::StartElement { name: QName::local("Word_J12.7I"), is_nil: false }, false).unwrap();
                    b.push_event_with_hidden(InfosetEvent::SimpleValue { name: QName::local("WordFormat_1550-001"), value: DfdlValue::UnsignedInt(0) }, false).unwrap();
                    b.push_event_with_hidden(InfosetEvent::SimpleValue { name: QName::local("LabelJSeries_270-004"), value: DfdlValue::UnsignedInt(12) }, false).unwrap();
                    b.push_event_with_hidden(InfosetEvent::SimpleValue { name: QName::local("SublabelJSeries_271-005"), value: DfdlValue::UnsignedInt(7) }, false).unwrap();

                    // Evaluate Disc 1
                    let cur_p1 = b.current_path();
                    let mut bgt = WorkBudget::new(100_000);
                    let mut ctx1 = dfdl_core::expr::ExprContext::with_variable_map(None, &cur_p1, &[], None, &mut bgt)
                        .with_builder(&b)
                        .with_schema(&schema)
                        .with_namespaces(&ns_map);
                    let _ = dfdl_core::expr::eval_expr(&disc_ast1, &mut ctx1);

                    // Evaluate Disc 2
                    let mut bgt2 = WorkBudget::new(100_000);
                    let mut ctx2 = dfdl_core::expr::ExprContext::with_variable_map(None, &cur_p1, &[], None, &mut bgt2)
                        .with_builder(&b)
                        .with_schema(&schema)
                        .with_namespaces(&ns_map);
                    let _ = dfdl_core::expr::eval_expr(&disc_ast2, &mut ctx2);

                    // Evaluate Disc 3 (. eq 0)
                    b.push_event_with_hidden(InfosetEvent::SimpleValue { name: QName::local("ExerciseIndicator_385-003"), value: DfdlValue::UnsignedInt(0) }, false).unwrap();
                    let mut cur_p3 = b.current_path();
                    let _ = cur_p3.try_push("ExerciseIndicator_385-003");
                    let mut bgt3 = WorkBudget::new(100_000);
                    let mut ctx3 = dfdl_core::expr::ExprContext::with_variable_map(None, &cur_p3, &[], None, &mut bgt3)
                        .with_builder(&b)
                        .with_schema(&schema)
                        .with_namespaces(&ns_map);
                    let _ = dfdl_core::expr::eval_expr(&disc_ast3, &mut ctx3);

                    disc_times.push(t_start.elapsed().as_nanos() as f64 / 1_000.0);
                }
                let avg_disc = disc_times.iter().sum::<f64>() / iterations as f64;
                let avg_dispatch = (remainder - avg_disc).max(0.0);

                println!("  --- Core Term Parse Internal Hotpath (out of {:.2} µs) ---", avg_engine);
                println!("    a. Raw Bitstream Decoding (39 reads)   : {:>5.2} µs ({:>4.1}%)", avg_raw_bits, avg_raw_bits / avg_engine * 100.0);
                println!("    b. Infoset Event Pushing (43 events)   : {:>5.2} µs ({:>4.1}%)", avg_builder_events, avg_builder_events / avg_engine * 100.0);
                println!("    c. Discriminator Evaluations (4 exprs) : {:>5.2} µs ({:>4.1}%)", avg_disc, avg_disc / avg_engine * 100.0);
                println!("    d. Sequence/Term Dispatch & Iteration  : {:>5.2} µs ({:>4.1}%)", avg_dispatch, avg_dispatch / avg_engine * 100.0);
            }

            // Test unparse capability
            let mut unparse_supported = false;
            {
                let sink = VecByteSink::new();
                let mut writer = BitWriter::new(sink, bit_order, byte_order);
                let mut budget = WorkBudget::new(1_000_000);
                let mut unparser = UnparserEngine::new(&schema, &mut writer, &mut budget);
                for (name, val) in &vars {
                    let _ = unparser.set_external_variable(name, val);
                }
                match unparser.unparse_document(&doc) {
                    Ok(()) => {
                        let out = writer.into_sink().into_vec();
                        println!("    Unparse Verification    : Success (generated {} bytes)", out.len());
                        unparse_supported = true;
                    }
                    Err(e) => {
                        println!("    Unparse Verification    : Not supported for this schema ({})", e);
                    }
                }
            }

            if unparse_supported {
                let mut unparse_latencies_us = Vec::with_capacity(iterations);
                let t_unparse_start = Instant::now();

                for _ in 0..iterations {
                    let t_iter = Instant::now();
                    let sink = VecByteSink::new();
                    let mut writer = BitWriter::new(sink, bit_order, byte_order);
                    let mut budget = WorkBudget::new(1_000_000);
                    let mut unparser = UnparserEngine::new(&schema, &mut writer, &mut budget);
                    for (name, val) in &vars {
                        let _ = unparser.set_external_variable(name, val);
                    }
                    unparser.unparse_document(&doc).unwrap();
                    unparse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
                }

                let total_unparse_time = t_unparse_start.elapsed();
                unparse_latencies_us.sort_by(|a, b| a.partial_cmp(b).unwrap());

                let u_median_us = unparse_latencies_us[iterations / 2];
                let u_mean_us = unparse_latencies_us.iter().sum::<f64>() / iterations as f64;
                let u_p90_us = unparse_latencies_us[(iterations as f64 * 0.90) as usize];
                let u_p99_us = unparse_latencies_us[(iterations as f64 * 0.99) as usize];
                let u_min_us = unparse_latencies_us[0];
                let u_max_us = unparse_latencies_us[iterations - 1];
                let u_msgs_per_sec = iterations as f64 / total_unparse_time.as_secs_f64();

                println!("  [Pure Unparse]");
                println!("    Iterations Executed     : {}", iterations);
                println!("    Total Unparse Time      : {:.2} ms", total_unparse_time.as_secs_f64() * 1000.0);
                println!("    Mean Latency            : {:.2} µs ({:.4} ms)", u_mean_us, u_mean_us / 1000.0);
                println!("    Median (p50) Latency    : {:.2} µs", u_median_us);
                println!("    p90 Latency             : {:.2} µs", u_p90_us);
                println!("    p99 Latency             : {:.2} µs", u_p99_us);
                println!("    Min / Max Latency       : {:.2} µs / {:.2} µs", u_min_us, u_max_us);
                println!("    Throughput              : {:.0} msgs/sec", u_msgs_per_sec);
                println!("  [Roundtrip Parse + Unparse]");
                println!("    Combined Mean Latency   : {:.2} µs", p_mean_us + u_mean_us);
                println!("    Roundtrip Throughput    : {:.0} msgs/sec", 1_000_000.0 / (p_mean_us + u_mean_us));
            }
        }

        // 2. Synthetic Multi-field Binary Protocol Benchmark (Exact 256 bits = 32 bytes)
        println!("\n--- [Dataset 2]: High-Throughput Binary Telemetry Packet (Exact 256 Bits Stream) ---");
        let dir = unique_temp_dir("bench_telemetry_pure");
        let xsd_path = dir.join("telemetry.dfdl.xsd");
        fs::write(
            &xsd_path,
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TelemetryPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="sync" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="msgId" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="sequence" type="xs:unsignedInt" dfdl:length="4"/>
                <xs:element name="timestamp" type="xs:unsignedLong" dfdl:length="8"/>
                <xs:element name="latitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="longitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="altitude" type="xs:short" dfdl:length="2"/>
                <xs:element name="velocity" type="xs:short" dfdl:length="2"/>
                <xs:element name="heading" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="status" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="checksum" type="xs:unsignedShort" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#,
        ).unwrap();

        let payload: [u8; 32] = [
            0xEB, 0x90,             // sync
            0x42,                   // msgId
            0x00, 0x01, 0xE2, 0x40, // sequence (123456)
            0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp
            0x02, 0xB6, 0x7A, 0x10, // latitude
            0xFD, 0x49, 0x85, 0xF0, // longitude
            0x0B, 0xB8,             // altitude (3000)
            0x01, 0xF4,             // velocity (500)
            0x00, 0xB4,             // heading (180)
            0x01,                   // status
            0x12, 0x34,             // checksum
        ];

        let schema = compile_schema_file(&xsd_path, None).expect("telemetry compile failed");
        let exact_bits = 256usize;

        // Warmup parse
        let mut sample_doc = None;
        for _ in 0..100 {
            let source = SliceByteSource::new(&payload);
            let mut reader = BitReader::new(source, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            reader.set_bit_limit(Some(exact_bits));
            let mut budget = WorkBudget::new(100_000);
            let mut parser = ParserEngine::new(&schema, &mut reader, &mut budget);
            let doc = parser.parse_document().unwrap();
            sample_doc = Some(doc);
        }

        let doc = sample_doc.unwrap();

        // Warmup unparse and verify roundtrip
        {
            let sink = VecByteSink::new();
            let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut budget = WorkBudget::new(100_000);
            let mut unparser = UnparserEngine::new(&schema, &mut writer, &mut budget);
            unparser.unparse_document(&doc).expect("telemetry unparse failed");
            let out = writer.into_sink().into_vec();
            assert_eq!(out.as_slice(), &payload, "Unparsed bytes must match original payload bit-for-bit");
        }

        let iterations = 10_000;
        let mut parse_latencies_us = Vec::with_capacity(iterations);
        let t_parse_start = Instant::now();

        for _ in 0..iterations {
            let t_iter = Instant::now();
            let source = SliceByteSource::new(&payload);
            let mut reader = BitReader::new(source, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            reader.set_bit_limit(Some(exact_bits));
            let mut budget = WorkBudget::new(100_000);
            let mut parser = ParserEngine::new(&schema, &mut reader, &mut budget);
            let _parsed = parser.parse_document().unwrap();
            parse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
        }

        let total_parse_time = t_parse_start.elapsed();
        parse_latencies_us.sort_by(|a, b| a.partial_cmp(b).unwrap());

        let p_median_us = parse_latencies_us[iterations / 2];
        let p_mean_us = parse_latencies_us.iter().sum::<f64>() / iterations as f64;
        let p_p90_us = parse_latencies_us[(iterations as f64 * 0.90) as usize];
        let p_p99_us = parse_latencies_us[(iterations as f64 * 0.99) as usize];
        let p_min_us = parse_latencies_us[0];
        let p_max_us = parse_latencies_us[iterations - 1];
        let p_msgs_per_sec = iterations as f64 / total_parse_time.as_secs_f64();
        let p_mb_per_sec = (iterations as f64 * payload.len() as f64) / (1024.0 * 1024.0 * total_parse_time.as_secs_f64());

        println!("  [Pure Parse]");
        println!("    Iterations Executed     : {}", iterations);
        println!("    Exact Input Bits        : {} bits", exact_bits);
        println!("    Total Parse Time        : {:.2} ms", total_parse_time.as_secs_f64() * 1000.0);
        println!("    Mean Latency            : {:.2} µs ({:.4} ms)", p_mean_us, p_mean_us / 1000.0);
        println!("    Median (p50) Latency    : {:.2} µs", p_median_us);
        println!("    p90 Latency             : {:.2} µs", p_p90_us);
        println!("    p99 Latency             : {:.2} µs", p_p99_us);
        println!("    Min / Max Latency       : {:.2} µs / {:.2} µs", p_min_us, p_max_us);
        println!("    Throughput              : {:.0} msgs/sec ({:.2} MB/sec payload)", p_msgs_per_sec, p_mb_per_sec);

        // Benchmark Pure Unparse
        let mut unparse_latencies_us = Vec::with_capacity(iterations);
        let t_unparse_start = Instant::now();

        for _ in 0..iterations {
            let t_iter = Instant::now();
            let sink = VecByteSink::new();
            let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut budget = WorkBudget::new(100_000);
            let mut unparser = UnparserEngine::new(&schema, &mut writer, &mut budget);
            unparser.unparse_document(&doc).unwrap();
            unparse_latencies_us.push(t_iter.elapsed().as_nanos() as f64 / 1_000.0);
        }

        let total_unparse_time = t_unparse_start.elapsed();
        unparse_latencies_us.sort_by(|a, b| a.partial_cmp(b).unwrap());

        let u_median_us = unparse_latencies_us[iterations / 2];
        let u_mean_us = unparse_latencies_us.iter().sum::<f64>() / iterations as f64;
        let u_p90_us = unparse_latencies_us[(iterations as f64 * 0.90) as usize];
        let u_p99_us = unparse_latencies_us[(iterations as f64 * 0.99) as usize];
        let u_min_us = unparse_latencies_us[0];
        let u_max_us = unparse_latencies_us[iterations - 1];
        let u_msgs_per_sec = iterations as f64 / total_unparse_time.as_secs_f64();
        let u_mb_per_sec = (iterations as f64 * payload.len() as f64) / (1024.0 * 1024.0 * total_unparse_time.as_secs_f64());

        println!("  [Pure Unparse]");
        println!("    Iterations Executed     : {}", iterations);
        println!("    Roundtrip Bit-for-Bit   : Verified Identical");
        println!("    Total Unparse Time      : {:.2} ms", total_unparse_time.as_secs_f64() * 1000.0);
        println!("    Mean Latency            : {:.2} µs ({:.4} ms)", u_mean_us, u_mean_us / 1000.0);
        println!("    Median (p50) Latency    : {:.2} µs", u_median_us);
        println!("    p90 Latency             : {:.2} µs", u_p90_us);
        println!("    p99 Latency             : {:.2} µs", u_p99_us);
        println!("    Min / Max Latency       : {:.2} µs / {:.2} µs", u_min_us, u_max_us);
        println!("    Throughput              : {:.0} msgs/sec ({:.2} MB/sec payload)", u_msgs_per_sec, u_mb_per_sec);

        println!("  [Roundtrip Parse + Unparse]");
        println!("    Combined Mean Latency   : {:.2} µs ({:.4} ms)", p_mean_us + u_mean_us, (p_mean_us + u_mean_us) / 1000.0);
        println!("    Roundtrip Throughput    : {:.0} roundtrips/sec", 1_000_000.0 / (p_mean_us + u_mean_us));
        println!("================================================================================\n");

        let _ = fs::remove_dir_all(&dir);
    }
}

