//! Core library for the `dfdl-dump` command-line utility.
//!
//! Provides panic-free command-line argument parsing, filesystem-aware DFDL schema
//! compilation (supporting relative `xs:include` and `xs:import` directives),
//! binary payload parsing via [`ParserEngine`], and indented XML Infoset serialization.
//!
//! Standard reference: [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049), [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/).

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
                if let Some(rest) = flag.strip_prefix("--var=") {
                    variables.push(split_var_binding(rest)?);
                }
            }
            flag if flag.starts_with("--variable=") => {
                if let Some(rest) = flag.strip_prefix("--variable=") {
                    variables.push(split_var_binding(rest)?);
                }
            }
            flag if (flag.starts_with("-D") || flag.starts_with("-V")) && flag.len() > 2 => {
                if let Some(rest) = flag.strip_prefix("-D").or_else(|| flag.strip_prefix("-V")) {
                    variables.push(split_var_binding(rest)?);
                }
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

struct FilesystemResolver {
    root_dir: Option<PathBuf>,
    canonical_root_dir: Option<PathBuf>,
}

impl FilesystemResolver {
    /// Creates a resolver anchored at the parent directory of `schema_path`.
    fn for_schema_file(schema_path: &Path) -> Self {
        let root_dir = schema_path.parent().map(Path::to_path_buf);
        let canonical_root_dir = root_dir
            .as_ref()
            .and_then(|dir| {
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
        }
    }

    /// Reads `candidate` only if it canonicalizes to a path inside `canonical_root_dir`.
    fn read_if_contained(&self, candidate: &Path) -> Option<String> {
        let canonical_root = self.canonical_root_dir.as_ref()?;
        let canonical = fs::canonicalize(candidate).ok()?;
        if canonical.starts_with(canonical_root) {
            fs::read_to_string(canonical).ok()
        } else {
            None
        }
    }
}

impl SchemaResolver for FilesystemResolver {
    fn resolve_schema(&mut self, location: &str, base_uri: Option<&str>) -> Option<String> {
        let loc_path = Path::new(location);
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


    let mut parser = ParserEngine::new(schema, &mut reader);
    for (name, val) in variables {
        parser.set_external_variable(name, val)?;
    }

    let doc = if allow_leftover_data {
        let mut builder = InfosetBuilder::new();
        builder.push_event(InfosetEvent::StartDocument)?;
        let root_id = schema.root_element_id();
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
        format_element_xml(root, 0, emit_xsi_ns, None, &[], &mut xml);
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
    default_ns: Option<&str>,
    prefix_bindings: &[(String, String)],
    out: &mut String,
) {
    if elem.state.is_absent() || elem.is_hidden {
        return;
    }

    let mut next_default_ns = default_ns;
    let mut next_bindings_opt: Option<Vec<(String, String)>> = None;
    let mut ns_attr = String::new();
    let tag: String = match (&elem.name.namespace, &elem.name.prefix) {
        (Some(ns), Some(pfx)) => {
            let ns_str = ns.as_str();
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
        (None, _) => {
            if default_ns.is_some() {
                ns_attr.push_str(" xmlns=\"\"");
                next_default_ns = None;
            }
            elem.name.local_name.clone()
        }
    };

    for _ in 0..indent {
        out.push_str("  ");
    }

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
        out.push('<');
        out.push_str(&tag);
        out.push_str(&ns_attr);
        out.push_str(xsi_decl);
        out.push_str(">\n");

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

/// Escapes XML predefined entities (`&`, `<`, `>`, `"`, `'`, `\r`) and remaps illegal
/// XML 1.0 characters into the DFDL PUA block (`U+E000..`, `U+F0FE`, `U+F0FF`).
fn escape_xml_text(input: &str, out: &mut String) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#xD;"),
            other => {
                let cp = other as u32;
                if cp <= 0x1F && cp != 0x09 && cp != 0x0A {
                    out.push(char::from_u32(cp.saturating_add(0xE000)).unwrap_or(other));
                } else if cp == 0xFFFE {
                    out.push('\u{F0FE}');
                } else if cp == 0xFFFF {
                    out.push('\u{F0FF}');
                } else {
                    out.push(other);
                }
            }
        }
    }
}


#[cfg(test)]
mod tests;
