//! `dfdl-example`: Reference schemas, decoding pipelines, and validation harness for aviation and tactical data protocols.
//!
//! Demonstrates end-to-end schema compilation, binary/text parsing, validation, and XML infoset
//! serialization across multiple operational standards:
//! - Eurocontrol ASTERIX Categories:
//!   - Category 001: Transmission of Monoradar Data (Plots and Tracks)
//!   - Category 002: Transmission of Monoradar Service Messages
//!   - Category 034: Transmission of Monoradar Service Messages
//!   - Category 048: Transmission of Monoradar Target Reports
//! - NATO STANAG 5602 (SIMPLE) packet framing and Control & Management messages
//! - Link 16 / STANAG 5516 (TADIL J) J-Series tactical messages
//! - EUROCONTROL ADEXP (Air Traffic Services Data Exchange Presentation) messages
//!
//! # Architecture
//! Provides a thin integration facade over the workspace crates:
//! - [`dfdl_schema::SchemaCompiler`]: Compiles embedded DFDL XML Schemas into an immutable `SemanticSchema`,
//!   resolving `<xs:include>` schema dependencies in memory where required (e.g., STANAG 5602 SIMPLE).
//! - [`dfdl_parser::ParserEngine`]: Executes compiled schema state machines over a `BitReader` backed by
//!   a `SliceByteSource`, enforcing MSB-first big-endian framing and producing an `InfosetDocument`.
//! - `infoset_to_xml`: Traverses the parsed `InfosetDocument` tree to emit escaped XML 1.0 text.
//!
//! # Invariants
//! - All binary protocol entry points (`parse_asterix_record`, `parse_simple_packet`, `parse_adexp_message`)
//!   configure `BitReader` with `BitOrder::MostSignificantBitFirst` and `ByteOrder::BigEndian`.
//! - Schema compilation and parsing are stateless and thread-safe; errors propagate via `DFDLError` or `ExampleError`.
//! - XML serialization produces well-formed UTF-8 output by escaping character data and mapping `Empty` and `Nil` states.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Syntax of DFDL Annotations)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (DFDL Processing Model)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Byte/Bit Order, and Length Properties)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Number Representation)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

/// EUROCONTROL ADEXP structured message view extraction and occurrence validation helpers.
pub mod adexp;
/// Zero-panic `libpcap`, Ethernet, IPv4, UDP, and ASTERIX block framing extractor.
pub mod pcap;

pub use adexp::*;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::SemanticSchema;

/// Unified error type for `dfdl-example` schema compilation, parsing, PCAP extraction, and CLI helpers.
///
/// Aggregates errors from the underlying DFDL engine, network capture parser, standard I/O,
/// and high-level validation checks into a single `std::error::Error` type.
#[non_exhaustive]
#[derive(Debug)]
pub enum ExampleError {
    /// DFDL schema compilation, expression evaluation, or binary/text parsing error (`DFDLError`).
    Dfdl(dfdl_core::error::DFDLError),
    /// `libpcap`, Ethernet, IPv4, UDP, or ASTERIX block framing error (`PcapError`).
    Pcap(pcap::PcapError),
    /// Standard filesystem or stream I/O error (`std::io::Error`).
    Io(std::io::Error),
    /// High-level diagnostic or domain validation failure message.
    Message(String),
}

impl core::fmt::Display for ExampleError {
    /// Formats the error with a domain-specific prefix for `Dfdl`, `Pcap`, and `Io` variants,
    /// while rendering `Message` directly.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            // Prefix subsystem errors so callers can identify which layer failed.
            Self::Dfdl(e) => write!(f, "DFDL Error: {e}"),
            Self::Pcap(e) => write!(f, "PCAP Error: {e}"),
            Self::Io(e) => write!(f, "I/O Error: {e}"),
            Self::Message(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for ExampleError {}

impl From<dfdl_core::error::DFDLError> for ExampleError {
    /// Wraps a `DFDLError` from schema compilation or parsing into `ExampleError::Dfdl`.
    fn from(err: dfdl_core::error::DFDLError) -> Self {
        Self::Dfdl(err)
    }
}

impl From<pcap::PcapError> for ExampleError {
    /// Wraps a `pcap::PcapError` from packet extraction into `ExampleError::Pcap`.
    fn from(err: pcap::PcapError) -> Self {
        Self::Pcap(err)
    }
}

impl From<std::io::Error> for ExampleError {
    /// Wraps a `std::io::Error` into `ExampleError::Io`.
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<String> for ExampleError {
    /// Wraps an owned diagnostic `String` into `ExampleError::Message`.
    fn from(msg: String) -> Self {
        Self::Message(msg)
    }
}

impl From<&str> for ExampleError {
    /// Allocates and wraps a string slice diagnostic into `ExampleError::Message`.
    fn from(msg: &str) -> Self {
        Self::Message(msg.to_string())
    }
}

/// Embedded Eurocontrol ASTERIX DFDL schema XML source string (`../schemas/asterix.dfdl.xsd`).
///
/// Declares binary framing, FSPEC presence bitmasks, numerical range facets, and custom
/// `urn:eurocontrol:asterix` `<xs:appinfo>` annotations (quantum resolution, units, item IDs)
/// for Categories 001, 002, 034, and 048.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
pub const ASTERIX_DFDL_XSD: &str = include_str!("../schemas/asterix.dfdl.xsd");

/// Embedded little-endian `libpcap` capture (`../data/cat_034_048.pcap`) used for integration tests and demos.
///
/// Contains 100 captured Ethernet/IPv4/UDP frames carrying 34 ASTERIX Category 034 blocks
/// and 86 ASTERIX Category 048 blocks.
pub const SAMPLE_CAT_034_048_PCAP: &[u8] = include_bytes!("../data/cat_034_048.pcap");

/// Compiles the embedded ASTERIX DFDL schema with an optional distinguished root element.
///
/// Selecting a specific root element allows callers to parse either full packet/datagram wrappers
/// or individual category-specific records without modifying the schema.
///
/// # Arguments
/// - `root_element`: Optional local name of a global `<xs:element>` in `ASTERIX_DFDL_XSD`.
///   When `None`, defaults to `"AsterixRecord"` (dynamic category dispatch). Other supported roots
///   include `"AsterixPacket"`, `"AsterixDatagram"`, `"Cat034Record"`, `"Cat048Record"`,
///   `"Cat001Record"`, and `"Cat002Record"`.
///
/// # Returns
/// A compiled `SemanticSchema` ready to instantiate `ParserEngine`.
///
/// # Errors
/// Returns `DFDLError` if the schema XML is malformed, `root_element` does not exist in the
/// schema, or any DFDL annotation, type, or XPath expression violates schema validation rules.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
pub fn compile_asterix_schema(root_element: Option<&str>) -> DFDLResult<SemanticSchema> {
    // Initialize a stateless schema compiler without external include resolution.
    let compiler = SchemaCompiler::new();
    // Fall back to dynamic category dispatch when no explicit root element is requested.
    let root = root_element.unwrap_or("AsterixRecord");
    compiler.compile_str_with_root(ASTERIX_DFDL_XSD, Some(root))
}

/// Parses a raw big-endian ASTERIX byte slice into a DFDL `InfosetDocument`.
///
/// Wraps `data` in a `SliceByteSource` and reads bits MSB-first in network (big-endian) byte
/// order, matching Eurocontrol ASTERIX wire encoding and the schema's binary format defaults.
///
/// # Arguments
/// - `schema`: Precompiled ASTERIX `SemanticSchema` (typically produced by `compile_asterix_schema`).
/// - `data`: Complete raw binary slice starting at byte 0, bit 0 (MSB) of the root element.
///
/// # Returns
/// The parsed `InfosetDocument` tree rooted at the schema's distinguished element.
///
/// # Errors
/// Returns `DFDLError` if the payload violates structural framing, fails a DFDL assertion or
/// discriminator, contains invalid binary values, or ends before the schema expects (EOF).
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
pub fn parse_asterix_record(schema: &SemanticSchema, data: &[u8]) -> DFDLResult<InfosetDocument> {
    // Wrap the input byte slice without copying and configure MSB-first big-endian bit reading.
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute the DFDL parser state machine from the compiled root element.
    let mut parser = ParserEngine::new(schema, &mut reader);
    parser.parse_document()
}

/// Embedded NATO STANAG 5602 (SIMPLE) DFDL schema XML source string (`../schemas/stanag5602_simple.dfdl.xsd`).
///
/// References `link16.dfdl.xsd` and `stanag5602_control.dfdl.xsd` via `<xs:include>` directives.
pub const STANAG5602_SIMPLE_DFDL_XSD: &str = include_str!("../schemas/stanag5602_simple.dfdl.xsd");

/// Embedded Link 16 / STANAG 5516 (TADIL J) J-Series DFDL schema XML source string (`../schemas/link16.dfdl.xsd`).
pub const LINK16_DFDL_XSD: &str = include_str!("../schemas/link16.dfdl.xsd");

/// Embedded NATO STANAG 5602 (SIMPLE) Control & Management DFDL schema XML source string (`../schemas/stanag5602_control.dfdl.xsd`).
pub const STANAG5602_CONTROL_DFDL_XSD: &str =
    include_str!("../schemas/stanag5602_control.dfdl.xsd");

/// Compiles the embedded STANAG 5602 (SIMPLE) DFDL schema with an optional distinguished root element.
///
/// Supplies an in-memory `<xs:include>` resolver so `link16.dfdl.xsd` and
/// `stanag5602_control.dfdl.xsd` are resolved directly from embedded static strings without
/// touching the host filesystem.
///
/// # Arguments
/// - `root_element`: Optional local name of a global `<xs:element>`. When `None`, defaults to
///   `"SimplePacket"`; `"SimpleStream"` is also available for multi-packet captures.
///
/// # Returns
/// A compiled `SemanticSchema` combining the SIMPLE envelope, Link 16, and Control definitions.
///
/// # Errors
/// Returns `DFDLError` if any schema XML is malformed, an `<xs:include>` target cannot be
/// resolved, or DFDL validation fails.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
pub fn compile_simple_schema(root_element: Option<&str>) -> DFDLResult<SemanticSchema> {
    let compiler = SchemaCompiler::new();
    let root = root_element.unwrap_or("SimplePacket");
    // Resolve `<xs:include>` schemaLocation hints against the embedded static XSD constants.
    compiler.compile_str_with_resolver_and_root(
        STANAG5602_SIMPLE_DFDL_XSD,
        |loc: &str| {
            // Match either a bare filename or a relative/nested path suffix.
            if loc == "link16.dfdl.xsd" || loc.ends_with("/link16.dfdl.xsd") {
                Some(String::from(LINK16_DFDL_XSD))
            } else if loc == "stanag5602_control.dfdl.xsd"
                || loc.ends_with("/stanag5602_control.dfdl.xsd")
            {
                Some(String::from(STANAG5602_CONTROL_DFDL_XSD))
            } else {
                // Unknown external schema locations are rejected by returning `None`.
                None
            }
        },
        Some(root),
    )
}

/// Compiles the standalone Link 16 / STANAG 5516 (TADIL J) DFDL schema with an optional root element.
///
/// # Arguments
/// - `root_element`: Optional local name of a global `<xs:element>` in `LINK16_DFDL_XSD`.
///   Defaults to `"Link16Message"` when `None`.
///
/// # Returns
/// A compiled `SemanticSchema` for standalone Link 16 J-Series messages.
///
/// # Errors
/// Returns `DFDLError` if the schema XML is malformed, `root_element` is absent, or DFDL rules
/// are violated.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
pub fn compile_link16_schema(root_element: Option<&str>) -> DFDLResult<SemanticSchema> {
    let compiler = SchemaCompiler::new();
    // Default to parsing a single J-Series message when no custom root is provided.
    let root = root_element.unwrap_or("Link16Message");
    compiler.compile_str_with_root(LINK16_DFDL_XSD, Some(root))
}

/// Compiles the standalone NATO STANAG 5602 Control & Management schema with an optional root element.
///
/// # Arguments
/// - `root_element`: Optional local name of a global `<xs:element>` in `STANAG5602_CONTROL_DFDL_XSD`.
///   Defaults to `"SimpleTerminalStatus"` when `None`. Other available roots include
///   `"SimpleTimeSync"`, `"SimpleRfEvent"`, and `"SimpleFilterConfig"`.
///
/// # Returns
/// A compiled `SemanticSchema` for STANAG 5602 control messages.
///
/// # Errors
/// Returns `DFDLError` if the schema XML is malformed, `root_element` is absent, or DFDL rules
/// are violated.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
pub fn compile_control_schema(root_element: Option<&str>) -> DFDLResult<SemanticSchema> {
    let compiler = SchemaCompiler::new();
    // Default to terminal status control messages unless another control root is specified.
    let root = root_element.unwrap_or("SimpleTerminalStatus");
    compiler.compile_str_with_root(STANAG5602_CONTROL_DFDL_XSD, Some(root))
}

/// Parses a STANAG 5602 (SIMPLE) or Link 16 binary packet into an `InfosetDocument`.
///
/// # Arguments
/// - `schema`: Compiled `SemanticSchema` (e.g., from `compile_simple_schema`, `compile_link16_schema`,
///   or `compile_control_schema`).
/// - `data`: Raw binary input slice read MSB-first in big-endian byte order.
///
/// # Returns
/// The parsed `InfosetDocument` corresponding to the schema's root element.
///
/// # Errors
/// Returns `DFDLError` if binary framing, sync/length fields, or schema constraints fail, or on
/// unexpected EOF.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
pub fn parse_simple_packet(schema: &SemanticSchema, data: &[u8]) -> DFDLResult<InfosetDocument> {
    // Construct a non-owning byte source and MSB-first big-endian bit reader over the slice.
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Run the DFDL parser engine to populate the infoset tree.
    let mut parser = ParserEngine::new(schema, &mut reader);
    parser.parse_document()
}

/// Embedded EUROCONTROL ADEXP (Air Traffic Services Data Exchange Presentation) DFDL schema XML source string (`../schemas/adexp.dfdl.xsd`).
pub const ADEXP_DFDL_XSD: &str = include_str!("../schemas/adexp.dfdl.xsd");

/// Compiles the embedded EUROCONTROL ADEXP DFDL schema with an optional distinguished root element.
///
/// # Arguments
/// - `root_element`: Optional local name of a global `<xs:element>` in `ADEXP_DFDL_XSD`.
///   Defaults to `"AdexpMessage"` when `None`; `"AdexpStream"` is also available for message streams.
///
/// # Returns
/// A compiled `SemanticSchema` for textual ADEXP messages.
///
/// # Errors
/// Returns `DFDLError` if the XML schema is malformed, `root_element` is not found, or DFDL rules
/// are violated.
///
/// # Normative References
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
pub fn compile_adexp_schema(root_element: Option<&str>) -> DFDLResult<SemanticSchema> {
    let compiler = SchemaCompiler::new();
    // Default to single-message parsing (`AdexpMessage`) unless streaming is requested.
    let root = root_element.unwrap_or("AdexpMessage");
    compiler.compile_str_with_root(ADEXP_DFDL_XSD, Some(root))
}

/// Parses a EUROCONTROL ADEXP message byte slice into an `InfosetDocument`.
///
/// Initializes the `BitReader` with MSB-first / big-endian defaults while textual ADEXP field
/// delimiters and character encoding are governed by `schema`.
///
/// # Arguments
/// - `schema`: Precompiled ADEXP `SemanticSchema` from `compile_adexp_schema`.
/// - `data`: Raw ADEXP message bytes.
///
/// # Returns
/// The parsed `InfosetDocument` containing ADEXP header and body field elements.
///
/// # Errors
/// Returns `DFDLError` if delimiters, field syntax, or occurrence rules are violated, or on EOF.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
pub fn parse_adexp_message(schema: &SemanticSchema, data: &[u8]) -> DFDLResult<InfosetDocument> {
    // Wrap the raw ADEXP byte buffer for the DFDL parser engine.
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute schema-driven parsing to build the infoset tree.
    let mut parser = ParserEngine::new(schema, &mut reader);
    parser.parse_document()
}

/// Serializes an `InfosetDocument` into an indented UTF-8 XML 1.0 string.
///
/// Always emits an XML declaration header (`<?xml version="1.0" encoding="UTF-8"?>\n`). If
/// `doc.root` is `Some`, recursively formats the element hierarchy using 2-space indentation;
/// if `doc.root` is `None`, returns only the XML declaration line.
///
/// # Arguments
/// - `doc`: Parsed `InfosetDocument` to serialize.
///
/// # Returns
/// A well-formed UTF-8 XML representation suitable for logging, diffing, and test assertions.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[must_use]
pub fn infoset_to_xml(doc: &InfosetDocument) -> String {
    // Emit the standard XML 1.0 UTF-8 prologue before any root element.
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if let Some(ref root) = doc.root {
        // Declare `xmlns:xsi` on the root only when at least one visible element is nilled.
        let needs_xsi = !root.is_hidden && has_visible_nil(root);
        // Begin recursive serialization at nesting depth 0.
        format_element_xml(root, 0, needs_xsi, &mut xml);
    }
    xml
}

/// Returns `true` when `elem` or any visible descendant has `ElementState::Nil`.
fn has_visible_nil(elem: &InfosetElement) -> bool {
    if elem.is_hidden {
        return false;
    }
    if matches!(elem.state, ElementState::Nil) {
        return true;
    }
    elem.children.iter().any(|child| match child {
        InfosetNode::Element(ref child_elem) => has_visible_nil(child_elem),
    })
}

/// Recursively formats a single `InfosetElement` as indented XML into `out`.
///
/// Hidden elements (from DFDL hidden groups) are omitted per DFDL 1.0 §4.1.
/// Leaf elements (when `elem` has no visible children) are rendered according to `elem.state`:
/// - `ElementState::Value(v)` -> `<tag>escaped_pua_value</tag>`
/// - `ElementState::Empty` -> `<tag/>`
/// - `ElementState::Nil` -> `<tag xsi:nil="true"/>`
/// - Any other state (`NoValue`, etc.) -> `<tag/>`
///
/// Complex elements (non-empty visible children) open `<tag>\n`, recurse into each
/// visible `InfosetNode::Element` child at `indent.saturating_add(1)`, and emit `</tag>\n`.
///
/// # Arguments
/// - `elem`: Infoset element node to format using its `local_name`.
/// - `indent`: 0-based element nesting depth (`indent * 2` ASCII spaces per line).
/// - `declare_xsi_ns`: When `true`, emits `xmlns:xsi="..."` on this element's opening tag.
/// - `out`: Destination string buffer appended in place.
///
/// # Normative References
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
/// - [DFDL 1.0 §4.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570055)
fn format_element_xml(
    elem: &InfosetElement,
    indent: usize,
    declare_xsi_ns: bool,
    out: &mut String,
) {
    // DFDL 1.0 §4.1: hidden-group elements never appear in the serialized infoset.
    if elem.is_hidden {
        return;
    }
    let tag = &elem.name.local_name;
    let xsi_attr = if declare_xsi_ns {
        " xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\""
    } else {
        ""
    };
    // Emit leading indentation (`2 * indent` spaces) for the opening tag.
    for _ in 0..indent {
        out.push_str("  ");
    }

    // Treat complex containers whose children are all hidden as having no visible children.
    let has_visible_child = elem.children.iter().any(|child| match child {
        InfosetNode::Element(ref c) => !c.is_hidden,
    });

    if !has_visible_child {
        // Leaf / simple element: format based on its DFDL infoset value/nil/empty state.
        match &elem.state {
            ElementState::Value(v) => {
                out.push('<');
                out.push_str(tag);
                out.push_str(xsi_attr);
                out.push('>');
                // Remap XML-1.0-illegal control characters to DFDL PUA before XML escaping.
                let val_str = format!("{}", v);
                let pua_str = dfdl_core::infoset::remap_raw_chars_to_pua(&val_str);
                escape_xml_content(&pua_str, out);
                out.push_str("</");
                out.push_str(tag);
                out.push_str(">\n");
            }
            ElementState::Empty => {
                out.push('<');
                out.push_str(tag);
                out.push_str(xsi_attr);
                out.push_str("/>\n");
            }
            ElementState::Nil => {
                // Mark explicitly nilled DFDL elements with `xsi:nil="true"` per DFDL §4.2.
                out.push('<');
                out.push_str(tag);
                out.push_str(xsi_attr);
                out.push_str(" xsi:nil=\"true\"/>\n");
            }
            _ => {
                // Fallback for `NoValue` or transient states without children.
                out.push('<');
                out.push_str(tag);
                out.push_str(xsi_attr);
                out.push_str("/>\n");
            }
        }
    } else {
        // Complex element: emit opening tag, recursively format visible children, then closing tag.
        out.push('<');
        out.push_str(tag);
        out.push_str(xsi_attr);
        out.push_str(">\n");

        for child in &elem.children {
            match child {
                InfosetNode::Element(ref child_elem) => {
                    // Use `saturating_add` to prevent integer overflow on extreme nesting depths.
                    format_element_xml(child_elem, indent.saturating_add(1), false, out);
                }
            }
        }

        // Re-emit indentation for the closing tag at the current nesting depth.
        for _ in 0..indent {
            out.push_str("  ");
        }
        out.push_str("</");
        out.push_str(tag);
        out.push_str(">\n");
    }
}

/// Escapes XML 1.0 predefined entity characters (`<`, `>`, `&`, `"`, `'`) into `out`.
///
/// Ensures arbitrary string or numeric infoset values never inject unintended markup or produce
/// malformed XML character data when serialized by `format_element_xml`.
///
/// # Arguments
/// - `input`: Unescaped character data string slice.
/// - `out`: Destination buffer receiving escaped UTF-8 text.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
fn escape_xml_content(input: &str, out: &mut String) {
    for c in input.chars() {
        // Replace the five predefined XML markup/attribute characters; pass all others unchanged.
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
}

/// Unit and integration tests verifying schema compilation, XSD facets, metadata annotations,
/// PCAP extraction, and FSPEC `dfdl:occursCount` expressions.
#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    /// Verifies that every advertised root element in `ASTERIX_DFDL_XSD` compiles cleanly
    /// and resolves to a valid non-zero root element ID.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
    #[test]
    fn test_compile_asterix_schema_all_roots() {
        // Enumerate all packet, datagram, dispatcher, and category-specific roots.
        let root_names = [
            "AsterixPacket",
            "AsterixDatagram",
            "AsterixRecord",
            "Cat034Record",
            "Cat048Record",
            "Cat001Record",
            "Cat002Record",
        ];
        for name in root_names {
            // Compile each root independently and verify a valid root element ID (> 0) is assigned.
            let schema = compile_asterix_schema(Some(name))
                .unwrap_or_else(|e| panic!("Failed to compile root '{}': {:?}", name, e));
            assert!(schema.root_element_id().0 > 0);
        }
    }

    /// Verifies that XSD `xs:minInclusive` and `xs:maxInclusive` facets on `Cat034Record`
    /// fields survive schema compilation with exact signed/unsigned bit-width bounds.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_asterix_numerical_facets() {
        // Arrange: compile the Category 034 root schema.
        let schema = compile_asterix_schema(Some("Cat034Record")).unwrap();
        let mut checked_fields = 0;
        // Act & Assert: inspect compiled validation constraints on every matching field name.
        for term in schema.terms_iter() {
            let constraints = term.validation().and_then(|v| v.constraints.as_deref());
            match term.name.local_name.as_str() {
                // Unsigned 8-bit ASTERIX category identifier [0, 255].
                "category" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("255"));
                    checked_fields += 1;
                }
                // Unsigned 16-bit block length must include the 3-byte header [3, 65535].
                "length" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("3"));
                    assert_eq!(c.max_inclusive(), Some("65535"));
                    checked_fields += 1;
                }
                // Unsigned 8-bit System Area/Identification Codes [0, 255].
                "sac" | "sic" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("255"));
                    checked_fields += 1;
                }
                // Unsigned 24-bit time-of-day counter in 1/128 s ticks [0, 16777215].
                "timeOfDay" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("16777215"));
                    checked_fields += 1;
                }
                // Unsigned 16-bit antenna rotation period [0, 65535].
                "antennaRotationPeriod" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("65535"));
                    checked_fields += 1;
                }
                // Signed 16-bit two's-complement sensor height [-32768, 32767].
                "height" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("-32768"));
                    assert_eq!(c.max_inclusive(), Some("32767"));
                    checked_fields += 1;
                }
                // Signed 24-bit WGS-84 coordinates [-8388608, 8388607].
                "latitude" | "longitude" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("-8388608"));
                    assert_eq!(c.max_inclusive(), Some("8388607"));
                    checked_fields += 1;
                }
                _ => {}
            }
        }
        // Ensure all expected Cat034 numerical fields were visited and checked.
        assert!(
            checked_fields >= 7,
            "Expected at least 7 checked numerical facet fields, got {}",
            checked_fields
        );
    }

    /// Verifies that `ASTERIX_DFDL_XSD` preserves custom `urn:eurocontrol:asterix` `<xs:appinfo>`
    /// resolution/unit metadata and compiles Category 048 simple-type range facets accurately.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_asterix_quantum_and_documentation_metadata() {
        // 1. Verify that custom ASTERIX annotations and quanta are declared in the schema
        assert!(ASTERIX_DFDL_XSD.contains("xmlns:ast=\"urn:eurocontrol:asterix\""));
        assert!(ASTERIX_DFDL_XSD.contains("<xs:appinfo source=\"urn:eurocontrol:asterix\">"));
        // Verify expected LSB resolution fractions across Cat034 and Cat048 items.
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/128</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/256</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>360/65536</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/4</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/64</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>1/16384</ast:resolution>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:resolution>360/8192</ast:resolution>"));
        // Verify physical units and item cross-reference tags.
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>seconds</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>NM</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>degrees</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>FL</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>feet</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>dBm</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:unit>replies</ast:unit>"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/040-RHO"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/040-THETA"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/090"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/130-SRL"));
        assert!(ASTERIX_DFDL_XSD.contains("<ast:item>I048/110"));

        // 2. Compile Cat048Record schema and verify new simpleTypes and facets
        let schema48 = compile_asterix_schema(Some("Cat048Record")).unwrap();
        let mut checked_cat48_facets = 0;
        for term in schema48.terms_iter() {
            let constraints = term.validation().and_then(|v| v.constraints.as_deref());
            match term.name.local_name.as_str() {
                // Polar range (16-bit unsigned, [0, 65535]).
                "rho" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                // Polar azimuth (16-bit unsigned, [0, 65535]).
                "theta" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                // Flight level container (16-bit unsigned, [0, 65535]).
                "flightLevel" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                // I048/130 radar plot characteristics subfields (8-bit unsigned, [0, 255]).
                "srl" | "srr" | "sam" | "prl" | "pam" | "rpd" | "apd" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("255"));
                    checked_cat48_facets += 1;
                }
                // I048/110 3D height (16-bit unsigned container, [0, 65535]).
                "height3d" => {
                    let c = constraints.unwrap();
                    assert_eq!(c.min_inclusive(), Some("0"));
                    assert_eq!(c.max_inclusive(), Some("65535"));
                    checked_cat48_facets += 1;
                }
                _ => {}
            }
        }
        // Confirm every expected Cat048 facet field was encountered and validated.
        assert!(
            checked_cat48_facets >= 10,
            "Expected at least 10 checked Cat048 facets, got {}",
            checked_cat48_facets
        );
    }

    /// Verifies end-to-end extraction of `SAMPLE_CAT_034_048_PCAP`: validates the little-endian
    /// `libpcap` global header, decodes all 100 Ethernet/IPv4/UDP packets, and counts 34 CAT 034
    /// and 86 CAT 048 ASTERIX data blocks.
    #[test]
    fn test_pcap_extraction() {
        // Arrange & Act: parse the PCAP global header and check magic/endianness.
        let (header, _) = pcap::parse_pcap_header(SAMPLE_CAT_034_048_PCAP).unwrap();
        assert_eq!(header.magic, 0xa1b2c3d4);
        assert!(header.is_little_endian);

        // Extract all 100 raw packet records from the capture.
        let packets = pcap::parse_pcap_packets(SAMPLE_CAT_034_048_PCAP, &header).unwrap();
        assert_eq!(packets.len(), 100);

        // Unwrap Ethernet/IPv4/UDP framing and tally ASTERIX blocks by category.
        let mut cat34_count = 0;
        let mut cat48_count = 0;
        for pkt in &packets {
            let udp_payload = pcap::extract_udp_payload(pkt.data).unwrap();
            let blocks = pcap::extract_asterix_blocks(udp_payload).unwrap();
            for block in blocks {
                if block.category == 34 {
                    cat34_count += 1;
                } else if block.category == 48 {
                    cat48_count += 1;
                }
            }
        }
        // Assert expected category distribution in the fixture capture.
        assert_eq!(cat34_count, 34);
        assert_eq!(cat48_count, 86);
    }

    /// Verifies DFDL expression-driven optional elements (`dfdl:occursCountKind="expression"`)
    /// using XPath `idiv`/`mod` bit tests on an ASTERIX-style `fspec` byte (`fieldA` = bit 7,
    /// `fieldB` = bit 6).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_occurs_count_fspec() {
        // Minimal inline DFDL schema testing single-byte FSPEC bitmask dispatch.
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                   lengthUnits="bytes" alignment="1" alignmentUnits="bytes" lengthKind="implicit"
                   leadingSkip="0" trailingSkip="0" initiator="" terminator="" separator=""
                   sequenceKind="ordered" initiatedContent="no"
                   encoding="ISO-8859-1" textBidi="no" floating="no" fillByte="%#r00;"
                   occursCountKind="implicit"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Record">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="fspec" type="xs:unsignedByte"/>
        <xs:element name="fieldA" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ (../fspec idiv 128) mod 2 }"/>
        <xs:element name="fieldB" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ (../fspec idiv 64) mod 2 }"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

        let compiler = dfdl_schema::SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).unwrap();

        // 1. Both present: fspec = 0xc0 (192 = 128 + 64), fieldA = 10, fieldB = 20
        let data1 = [0xc0, 10, 20];
        let doc1 = parse_asterix_record(&schema, &data1).unwrap();
        let xml1 = infoset_to_xml(&doc1);
        assert!(xml1.contains("<fieldA>10</fieldA>"));
        assert!(xml1.contains("<fieldB>20</fieldB>"));

        // 2. Only fieldA: fspec = 0x80 (128), fieldA = 10
        let data2 = [0x80, 10];
        let doc2 = parse_asterix_record(&schema, &data2).unwrap();
        let xml2 = infoset_to_xml(&doc2);
        assert!(xml2.contains("<fieldA>10</fieldA>"));
        assert!(!xml2.contains("<fieldB>"));

        // 3. Only fieldB: fspec = 0x40 (64), fieldB = 20
        let data3 = [0x40, 20];
        let doc3 = parse_asterix_record(&schema, &data3).unwrap();
        let xml3 = infoset_to_xml(&doc3);
        assert!(!xml3.contains("<fieldA>"));
        assert!(xml3.contains("<fieldB>20</fieldB>"));
    }

    /// Verifies cascading ASTERIX Field Extension (FX) FSPEC chaining via `dfdl:occursCount`
    /// expressions: `fspec1 mod 2` (bit 0) gates `<fspec2>`, and `(fspec1 idiv 128) mod 2`
    /// (bit 7) gates `<item010>`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_cascading_fspec_extension() {
        // Minimal inline DFDL schema modeling cascading FX-bit FSPEC extension.
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                   binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                   lengthUnits="bytes" alignment="1" alignmentUnits="bytes" lengthKind="implicit"
                   leadingSkip="0" trailingSkip="0" initiator="" terminator="" separator=""
                   sequenceKind="ordered" initiatedContent="no"
                   encoding="ISO-8859-1" textBidi="no" floating="no" fillByte="%#r00;"
                   occursCountKind="implicit"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="Record">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="fspec1" type="xs:unsignedByte"/>
        <xs:element name="fspec2" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ ../fspec1 mod 2 }"/>
        <!-- Field 1 in fspec1 (bit 7 = 128) -->
        <xs:element name="item010" type="xs:unsignedByte" minOccurs="0" maxOccurs="1"
                    dfdl:occursCountKind="expression"
                    dfdl:occursCount="{ (../fspec1 idiv 128) mod 2 }"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

        let compiler = dfdl_schema::SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).unwrap();

        // Case A: fspec1 = 0x81 (bit 7=1 -> item010 present; bit 0=1 -> fspec2 present)
        let data_a = [0x81, 0x55, 42];
        let doc_a = parse_asterix_record(&schema, &data_a).unwrap();
        let xml_a = infoset_to_xml(&doc_a);
        assert!(xml_a.contains("<fspec1>129</fspec1>"));
        assert!(xml_a.contains("<fspec2>85</fspec2>"));
        assert!(xml_a.contains("<item010>42</item010>"));

        // Case B: fspec1 = 0x80 (bit 7=1 -> item010 present; bit 0=0 -> fspec2 absent)
        let data_b = [0x80, 42];
        let doc_b = parse_asterix_record(&schema, &data_b).unwrap();
        let xml_b = infoset_to_xml(&doc_b);
        assert!(xml_b.contains("<fspec1>128</fspec1>"));
        assert!(!xml_b.contains("<fspec2>"));
        assert!(xml_b.contains("<item010>42</item010>"));

        // Case C: fspec1 = 0x00 (bit 7=0 -> item010 absent; bit 0=0 -> fspec2 absent)
        let data_c = [0x00];
        let doc_c = parse_asterix_record(&schema, &data_c).unwrap();
        let xml_c = infoset_to_xml(&doc_c);
        assert!(xml_c.contains("<fspec1>0</fspec1>"));
        assert!(!xml_c.contains("<fspec2>"));
        assert!(!xml_c.contains("<item010>"));
    }

    /// Verifies `AUD-022`: `infoset_to_xml` omits hidden elements, declares `xmlns:xsi` on
    /// the root when any visible descendant is nilled, and remaps raw control chars to PUA.
    #[test]
    fn test_aud022_infoset_to_xml_hidden_xsi_nil_and_pua() {
        use dfdl_core::infoset::{
            DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode,
        };
        use dfdl_core::types::QName;

        let mut hidden = InfosetElement::simple(
            QName::local("secret"),
            ElementState::Value(DfdlValue::String("xyz".to_string())),
        );
        hidden.is_hidden = true;
        let nil_elem = InfosetElement::simple(QName::local("opt"), ElementState::Nil);
        let ctrl_elem = InfosetElement::simple(
            QName::local("msg"),
            ElementState::Value(DfdlValue::String("a\x00b".to_string())),
        );
        let mut root = InfosetElement::complex(QName::local("root"));
        root.children.push(InfosetNode::Element(hidden));
        root.children.push(InfosetNode::Element(nil_elem));
        root.children.push(InfosetNode::Element(ctrl_elem));
        let mut doc = InfosetDocument::new();
        doc.root = Some(root);

        let xml = infoset_to_xml(&doc);
        assert!(
            xml.contains("xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\""),
            "missing xmlns:xsi: {xml}"
        );
        assert!(!xml.contains("secret"), "hidden element leaked: {xml}");
        assert!(
            xml.contains("<opt xsi:nil=\"true\"/>"),
            "missing nil elem: {xml}"
        );
        assert!(!xml.contains('\x00'), "raw NUL leaked: {xml}");
        assert!(xml.contains('\u{E000}'), "missing PUA remapped NUL: {xml}");
    }
}
