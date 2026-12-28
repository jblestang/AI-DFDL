//! Benchmarking, differential parity, and infoset validation suite for AI-DFDL using FakeTDL tactical messaging assets.
//!
//! # Architecture Role
//! This crate sits above `dfdl-core` and `dfdl-schema` to measure end-to-end schema compilation,
//! parsing, unparsing, and roundtrip performance against both realistic multi-file DFDL schemas
//! and a hand-written native Rust baseline ([`native`]), alongside the multi-workload Gate Q / Gate E
//! suite in [`workloads`].
//!
//! # Processing Pipeline
//! 1. Embedded FakeTDL XSD schemas in [`schemas`] are resolved in-memory via [`resolve_faketdl_schema`].
//! 2. [`compile_faketdl_schema`] compiles the schema graph into a [`SemanticSchema`] rooted at
//!    either `fakeTDL` (single 64-byte message) or `fakeTDLFile` (sequence of messages).
//! 3. [`parse_faketdl`] and [`unparse_faketdl`] drive [`dfdl_parser::parse_document`] and
//!    [`dfdl_unparser::unparse_document`] over MSB-first, big-endian [`BitReader`] / [`BitWriter`] streams.
//! 4. [`validate_infoset`] parses reference XML infosets via [`parse_xml_infoset`] and checks
//!    structural, nil-state, and numeric equivalence via [`compare_infoset_elements`].
//! 5. [`benchmark_op`] and [`benchmark_fallible_op`] collect warmup-excluded latency percentiles
//!    and throughput into [`BenchmarkResult`], rendered by [`format_benchmark_table`] and
//!    [`format_comparison_table`].
//!
//! # Key Invariants
//! - Every FakeTDL tactical message is fixed at 64 bytes in MSB-first, big-endian bit/byte order.
//! - Infoset comparison ignores hidden-group elements (`is_hidden == true`) and treats floating-point
//!   values within `1e-4` as equivalent to accommodate decimal formatting differences.
//! - Benchmark loops prevent dead-code elimination by passing every result to `std::hint::black_box`.
//!
//! # Assets
//! Assets sourced from:
//! - <https://github.com/DFDLSchemas/faketdl>
//! - <https://github.com/OpenDFDL/training-dfdl-using-fakeTDL>
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Schema inclusion and property scoping)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and unparsing semantics)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance and validation)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
//! - [FakeTDL DFDL Schema](https://github.com/DFDLSchemas/faketdl)

#![deny(missing_docs)]

use std::time::{Duration, Instant};

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::infoset::InfosetArena;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::types::QName;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::SemanticSchema;
use dfdl_xml::{XmlEvent, XmlReader};

/// Hand-written native Rust encoder and decoder for FakeTDL messages.
pub mod native;
/// Gate Q / Gate E multi-workload suite and structural footprint profiler.
pub mod workloads;
/// Re-exports all native FakeTDL message structs, enums, and codec error types at the crate root.
pub use native::*;

/// Embedded FakeTDL and Apache Daffodil general-format DFDL schemas.
///
/// All schema documents are embedded at compile time via `include_str!` or imported from
/// `dfdl_schema::resolver` so benchmarks and integration tests run hermetically without
/// filesystem I/O.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Schema component model)
/// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Schema inclusion and import)
pub mod schemas {
    /// Root FakeTDL DFDL schema defining top-level `fakeTDL` and `fakeTDLFile` global elements.
    pub const FAKETDL_XSD: &str = include_str!("../assets/schemas/fakeTDL.dfdl.xsd");
    /// Base FakeTDL format schema defining shared default `<dfdl:format>` properties and framing rules.
    pub const FAKETDL_BASE_XSD: &str = include_str!("../assets/schemas/fakeTDL-base.dfdl.xsd");
    /// Complex type definitions for FakeTDL message variants (Track, Identity, and Ack).
    pub const FAKETDL_TYPE_XSD: &str = include_str!("../assets/schemas/fakeTDLType.dfdl.xsd");
    /// Simple field types, binary/BCD representations, and value facet constraints for FakeTDL fields.
    pub const FAKETDL_FIELD_TYPES_XSD: &str =
        include_str!("../assets/schemas/fakeTDL-field-types.dfdl.xsd");
    /// Enumeration definitions for FakeTDL `entityTypeDetail` tactical sub-classifications.
    pub const FAKETDL_ENUM_XSD: &str =
        include_str!("../assets/schemas/fakeTDL-enum-entityTypeDetail.dfdl.xsd");
    /// Built-in Apache Daffodil `DFDLGeneralFormat` schema providing standard default format properties.
    pub const GENERAL_FORMAT_XSD: &str = dfdl_schema::resolver::BUILTIN_GENERAL_FORMAT_XSD;
    /// Built-in Apache Daffodil `DFDLGeneralFormatBase` schema referenced by `DFDLGeneralFormat`.
    pub const GENERAL_FORMAT_BASE_XSD: &str =
        dfdl_schema::resolver::BUILTIN_GENERAL_FORMAT_BASE_XSD;
}

/// Embedded FakeTDL binary test fixtures and their canonical reference XML infosets.
///
/// Each `.dat` binary fixture has a paired `.xml` reference infoset used by [`validate_infoset`]
/// to verify exact structural and value conformance after DFDL parsing.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub mod data {
    /// Binary fixture containing 3 sequential FakeTDL messages (Track, Identity, Ack), 192 bytes total.
    pub const TEST_FILE_01_DAT: &[u8] = include_bytes!("../assets/data/test_file_01.dat");
    /// Canonical reference XML infoset corresponding to `TEST_FILE_01_DAT` (`fakeTDLFile` root).
    pub const TEST_FILE_01_XML: &str = include_str!("../assets/data/test_file_01.xml");

    /// Binary fixture containing a single 64-byte FakeTDL Track message (`'T'` initiator).
    pub const TEST_MSG_01_DAT: &[u8] = include_bytes!("../assets/data/test_msg_01.dat");
    /// Canonical reference XML infoset corresponding to `TEST_MSG_01_DAT` (`fakeTDL` root).
    pub const TEST_MSG_01_XML: &str = include_str!("../assets/data/test_msg_01.xml");

    /// Binary fixture containing a single valid 64-byte FakeTDL Track message from Lab 05.
    pub const TEST_TRACK_GOOD_01_DAT: &[u8] =
        include_bytes!("../assets/data/test_track_good_01.dat");
    /// Canonical reference XML infoset corresponding to `TEST_TRACK_GOOD_01_DAT` (`fakeTDL` root).
    pub const TEST_TRACK_GOOD_01_XML: &str = include_str!("../assets/data/test_track_good_01.xml");
}

/// Resolves FakeTDL `<xs:include>` and `<xs:import>` `schemaLocation` values against embedded schemas.
///
/// Suffix-based matching is used so both bare filenames (e.g., `"fakeTDL-base.dfdl.xsd"`) and
/// relative directory paths (e.g., `"../schemas/fakeTDL-base.dfdl.xsd"`) resolve without
/// touching the host filesystem.
///
/// # Arguments
/// - `location`: The `schemaLocation` attribute string from an `<xs:include>` or `<xs:import>`.
///
/// # Returns
/// `Some(String)` containing the embedded schema XML when `location` ends with a known FakeTDL
/// or Daffodil general-format schema filename, or `None` if the location is unrecognized.
///
/// # Normative References
/// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Schema inclusion and namespaces)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[must_use]
pub fn resolve_faketdl_schema(location: &str) -> Option<String> {
    // Match by filename suffix to tolerate relative import/include prefixes.
    // Every branch maps a canonical FakeTDL or Daffodil schema filename to its compile-time asset.
    if location.ends_with("fakeTDL-base.dfdl.xsd") {
        // Shared default framing, encoding, and binary representation properties.
        Some(schemas::FAKETDL_BASE_XSD.to_string())
    } else if location.ends_with("fakeTDLType.dfdl.xsd") {
        // Complex types for Track, Identity, and Ack message structures.
        Some(schemas::FAKETDL_TYPE_XSD.to_string())
    } else if location.ends_with("fakeTDL-field-types.dfdl.xsd") {
        // Leaf simple types, BCD time formats, and numeric range facets.
        Some(schemas::FAKETDL_FIELD_TYPES_XSD.to_string())
    } else if location.ends_with("fakeTDL-enum-entityTypeDetail.dfdl.xsd") {
        // Enumerated tactical entity detail codes referenced by Identity messages.
        Some(schemas::FAKETDL_ENUM_XSD.to_string())
    } else if location.ends_with("DFDLGeneralFormat.dfdl.xsd") {
        // Standard Daffodil general format wrapper imported by FakeTDL base schema.
        Some(schemas::GENERAL_FORMAT_XSD.to_string())
    } else if location.ends_with("DFDLGeneralFormatBase.dfdl.xsd") {
        // Base Daffodil format definitions included by DFDLGeneralFormat.
        Some(schemas::GENERAL_FORMAT_BASE_XSD.to_string())
    } else if location.ends_with("fakeTDL.dfdl.xsd") {
        // Self-referential or explicit root schema resolution fallback.
        Some(schemas::FAKETDL_XSD.to_string())
    } else {
        // Unknown schema location; let the schema compiler report an unresolved import error.
        None
    }
}

/// Compiles the embedded FakeTDL schema graph for a specific root `<xs:element>`.
///
/// Uses [`SchemaCompiler`] with [`resolve_faketdl_schema`] so all cross-file includes
/// and imports resolve strictly from embedded strings.
///
/// # Arguments
/// - `root_element`: Local name of the global root element to compile (typically `"fakeTDL"` for
///   a single 64-byte message or `"fakeTDLFile"` for a multi-message file).
///
/// # Returns
/// A compiled [`SemanticSchema`] ready for [`parse_faketdl`] and [`unparse_faketdl`].
///
/// # Errors
/// Returns [`DFDLError`] if XML parsing, schema resolution, or DFDL property compilation fails.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL schema component model)
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Syntax of DFDL annotations)
pub fn compile_faketdl_schema(root_element: &str) -> DFDLResult<SemanticSchema> {
    // Instantiate a stateless schema compiler and point it at the root FakeTDL document.
    // Compile the root schema string with our hermetic in-memory include/import resolver.
    let compiler = SchemaCompiler::new();
    compiler.compile_str_with_resolver_and_root(
        schemas::FAKETDL_XSD,
        resolve_faketdl_schema,
        Some(root_element),
    )
}

/// Parses a binary FakeTDL byte buffer into an [`InfosetDocument`] using [`dfdl_parser::parse_document`].
///
/// Configures the underlying [`BitReader`] in `MostSignificantBitFirst` bit order and
/// `BigEndian` byte order to match the FakeTDL wire specification.
///
/// # Arguments
/// - `schema`: Compiled FakeTDL [`SemanticSchema`] (rooted at `fakeTDL` or `fakeTDLFile`).
/// - `data`: Raw binary input slice in bytes (64 bytes for a single message, or a multiple of 64 bytes).
///
/// # Returns
/// The parsed [`InfosetDocument`] tree.
///
/// # Errors
/// Returns [`DFDLError`] on unexpected EOF, discriminator/choice failure, invalid BCD nibbles,
/// or any DFDL processing error encountered during parsing.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing overview)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Byte order and bit order)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and alignment)
pub fn parse_faketdl(schema: &SemanticSchema, data: &[u8]) -> DFDLResult<InfosetDocument> {
    // Wrap the borrowed input slice in a MSB-first, big-endian bitstream reader.
    // FakeTDL uses network byte order and MSB-first bit numbering across all field types.
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute the general parser engine via the convenience free function.
    dfdl_parser::parse_document(schema, &mut reader)
}

/// Unparses an [`InfosetDocument`] back into raw FakeTDL bytes using [`dfdl_unparser::unparse_document`].
///
/// Pre-allocates a 64-byte [`VecByteSink`] (matching a single FakeTDL message frame) and writes
/// bits in `MostSignificantBitFirst` bit order and `BigEndian` byte order.
///
/// # Arguments
/// - `schema`: Compiled FakeTDL [`SemanticSchema`] matching the document's root element.
/// - `doc`: Source [`InfosetDocument`] to serialize.
///
/// # Returns
/// A `Vec<u8>` containing the serialized binary wire bytes.
///
/// # Errors
/// Returns [`DFDLError`] if required elements are missing, values violate representation rules,
/// or output length/framing constraints cannot be satisfied.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Unparsing overview)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Byte order and bit order)
pub fn unparse_faketdl(schema: &SemanticSchema, doc: &InfosetDocument) -> DFDLResult<Vec<u8>> {
    // Pre-size for a single 64-byte FakeTDL message frame to avoid small reallocations.
    // Multi-message documents grow the VecByteSink dynamically as subsequent frames are written.
    let sink = VecByteSink::with_capacity(64);
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Execute the general unparser engine via the convenience free function.
    dfdl_unparser::unparse_document(schema, &mut writer, doc)?;
    let bytes = writer.into_sink().into_vec();
    Ok(bytes)
}

/// Performs a full parse-then-unparse roundtrip on a binary FakeTDL payload.
///
/// Useful for verifying lossless wire-format fidelity and measuring combined roundtrip latency.
///
/// # Arguments
/// - `schema`: Compiled FakeTDL [`SemanticSchema`].
/// - `data`: Raw binary input slice in bytes.
///
/// # Returns
/// A tuple `(doc, output_bytes)` containing the intermediate [`InfosetDocument`] and the
/// re-serialized binary byte vector.
///
/// # Errors
/// Returns [`DFDLError`] if either [`parse_faketdl`] or [`unparse_faketdl`] fails.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and unparsing)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Roundtrip conformance)
pub fn roundtrip_faketdl(
    schema: &SemanticSchema,
    data: &[u8],
) -> DFDLResult<(InfosetDocument, Vec<u8>)> {
    // Parse raw wire bytes into an infoset, then serialize that infoset back to wire bytes.
    let doc = parse_faketdl(schema, data)?;
    let output = unparse_faketdl(schema, &doc)?;
    Ok((doc, output))
}

/// Parses binary FakeTDL bytes directly into a reusable [`InfosetArena`] without per-node heap allocations.
///
/// # Arguments
/// - `schema`: Compiled FakeTDL [`SemanticSchema`].
/// - `data`: Canonical input byte slice.
/// - `arena`: Reusable destination [`InfosetArena`] cleared in-place while preserving capacity.
///
/// # Errors
/// Propagates any [`DFDLError`] from [`dfdl_parser::parse_into_arena`].
pub fn parse_faketdl_arena(
    schema: &SemanticSchema,
    data: &[u8],
    arena: &mut InfosetArena,
) -> DFDLResult<()> {
    let source = SliceByteSource::new(data);
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    dfdl_parser::parse_into_arena(schema, &mut reader, arena)
}

/// Unparses directly from a populated [`InfosetArena`] into a reused [`VecByteSink`].
///
/// Clears `sink` in-place prior to writing so steady-state iterations perform zero heap allocations.
///
/// # Arguments
/// - `schema`: Compiled FakeTDL [`SemanticSchema`].
/// - `arena`: Populated [`InfosetArena`] matching `schema`.
/// - `sink`: Reusable output byte sink cleared before serialization.
///
/// # Errors
/// Propagates any [`DFDLError`] from [`dfdl_unparser::unparse_arena`].
pub fn unparse_faketdl_arena(
    schema: &SemanticSchema,
    arena: &InfosetArena,
    sink: &mut VecByteSink,
) -> DFDLResult<()> {
    sink.clear();
    let mut writer = BitWriter::new(
        sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    dfdl_unparser::unparse_arena(schema, &mut writer, arena)
}

/// Performs a zero-allocation parse-then-unparse roundtrip using a reusable [`InfosetArena`] and [`VecByteSink`].
///
/// # Arguments
/// - `schema`: Compiled FakeTDL [`SemanticSchema`].
/// - `data`: Canonical input byte slice.
/// - `arena`: Reusable [`InfosetArena`].
/// - `sink`: Reusable [`VecByteSink`].
///
/// # Errors
/// Propagates any [`DFDLError`] from [`parse_faketdl_arena`] or [`unparse_faketdl_arena`].
pub fn roundtrip_faketdl_arena(
    schema: &SemanticSchema,
    data: &[u8],
    arena: &mut InfosetArena,
    sink: &mut VecByteSink,
) -> DFDLResult<()> {
    parse_faketdl_arena(schema, data, arena)?;
    unparse_faketdl_arena(schema, arena, sink)
}

/// Parses a serialized XML infoset string into an [`InfosetDocument`] for validation comparison.
///
/// Builds an element tree via [`XmlReader`] using an explicit parent stack:
/// - Recognizes `nil="true"` / `nil="1"` and `nil="false"` / `nil="0"` attributes on `<xs:element>` nodes.
/// - Preserves XML namespace URI and prefix on each [`QName`] when present.
/// - Infers [`DfdlValue::Boolean`] for `"true"` / `"false"` trimmed text content, storing all
///   other non-empty text as [`DfdlValue::String`] (numeric equivalence is handled later by
///   [`compare_infoset_elements`]).
///
/// # Arguments
/// - `xml`: UTF-8 XML infoset document string.
///
/// # Returns
/// An [`InfosetDocument`] containing the parsed root element and its children.
///
/// # Errors
/// Returns [`DFDLError`] if the XML is malformed or contains no root element.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
pub fn parse_xml_infoset(xml: &str) -> DFDLResult<InfosetDocument> {
    let mut reader = XmlReader::new(xml);
    let mut root_elem: Option<InfosetElement> = None;
    // Stack of currently open XML elements from root down to the active element.
    let mut elem_stack: Vec<InfosetElement> = Vec::new();

    while let Some(event) = reader
        .next_event()
        .map_err(dfdl_schema::xml_error_to_dfdl)?
    {
        match event {
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                // Inspect attributes for XML Schema `nil` indicators (`xsi:nil` / `nil`).
                let mut nil_attr: Option<bool> = None;
                for attr in &attributes {
                    if attr.name.local_name == "nil" {
                        // Accept both lexical XML Schema boolean forms ("true"/"1" and "false"/"0").
                        match attr.value.trim() {
                            "true" | "1" => nil_attr = Some(true),
                            "false" | "0" => nil_attr = Some(false),
                            _ => {}
                        }
                    }
                }
                // Construct a qualified name preserving namespace/prefix when present.
                let elem_name = if let Some(ref ns) = name.namespace {
                    QName::with_namespace(ns.as_str(), &name.local_name, name.prefix.as_deref())
                } else {
                    QName::local(&name.local_name)
                };
                // Start as complex/empty; a subsequent Text event promotes it to a simple value.
                let mut elem = InfosetElement::complex(elem_name);
                elem.nil_attribute = nil_attr;
                // Mark nillable elements explicitly so ElementState::Nil matches parser output.
                if nil_attr == Some(true) {
                    elem.state = ElementState::Nil;
                }
                elem_stack.push(elem);
            }
            XmlEvent::Text { ref content, .. } => {
                // Ignore formatting whitespace between tags; assign trimmed text to the active leaf.
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    if let Some(top) = elem_stack.last_mut() {
                        // Normalize XML boolean literals so they match typed DfdlValue::Boolean items.
                        let val = if trimmed == "true" {
                            DfdlValue::Boolean(true)
                        } else if trimmed == "false" {
                            DfdlValue::Boolean(false)
                        } else {
                            DfdlValue::String(trimmed.to_string())
                        };
                        top.state = ElementState::Value(val);
                    }
                }
            }
            XmlEvent::EndElement { name, .. } => {
                // Pop the completed element and attach it to its parent, or capture it as root.
                if let Some(finished) = elem_stack.pop() {
                    // Only attach when the closing tag matches the most recently opened element.
                    if finished.name.local_name == name.local_name {
                        if let Some(parent) = elem_stack.last_mut() {
                            // Propagate child-insertion errors (e.g., duplicate/capacity failures).
                            parent.try_add_child(InfosetNode::Element(finished))?;
                        } else {
                            // Stack is now empty, so this element is the document root.
                            root_elem = Some(finished);
                        }
                    }
                }
            }
            // Ignore XML declarations, comments, and processing instructions.
            _ => {}
        }
    }

    // Reject empty inputs or documents that never closed a root element.
    let root = root_elem.ok_or_else(|| {
        DFDLError::parse_static(
            dfdl_core::ParseKind::ConversionFailed,
            "Empty or invalid XML infoset document",
        )
    })?;

    Ok(InfosetDocument::with_root(root))
}

/// Recursively compares two [`InfosetElement`] trees for DFDL infoset equivalence.
///
/// Comparison rules:
/// 1. Local element names must match.
/// 2. Nil status (`ElementState::Nil` or `nil_attribute == Some(true)`) must agree.
/// 3. Simple scalar values are compared via stringification, falling back to `f64` parsing with
///    an absolute tolerance of `1e-4` so float formatting differences (e.g., `41.0` vs `41`) pass.
/// 4. Scalar-vs-complex state mismatches are rejected when the complex side has children.
/// 5. Hidden-group elements (`is_hidden == true`) are excluded before comparing child counts and
///    recursing pairwise in document order.
///
/// # Arguments
/// - `actual`: Element produced by the DFDL parser.
/// - `expected`: Reference element parsed from canonical XML.
///
/// # Returns
/// `Ok(())` when both subtrees match under the rules above.
///
/// # Errors
/// Returns a human-readable `String` pinpointing the child index, element name, and mismatch reason.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups excluded from infoset)
pub fn compare_infoset_elements(
    actual: &InfosetElement,
    expected: &InfosetElement,
) -> Result<(), String> {
    // 1. Verify element local names match (namespace prefixes may differ across XML vs schema).
    if actual.name.local_name != expected.name.local_name {
        return Err(format!(
            "Element name mismatch: actual '{}', expected '{}'",
            actual.name.local_name, expected.name.local_name
        ));
    }

    // 2. Verify nil status equivalence across both ElementState::Nil and `nil_attribute`.
    let actual_is_nil = actual.state == ElementState::Nil || actual.nil_attribute == Some(true);
    let expected_is_nil =
        expected.state == ElementState::Nil || expected.nil_attribute == Some(true);
    if actual_is_nil != expected_is_nil {
        return Err(format!(
            "Element '{}' nil status mismatch: actual nil={}, expected nil={}",
            actual.name.local_name, actual_is_nil, expected_is_nil
        ));
    }

    // 3. Compare element value states (typed values vs complex/empty states).
    match (&actual.state, &expected.state) {
        (ElementState::Value(a_val), ElementState::Value(e_val)) => {
            let a_str = a_val.to_string();
            let e_str = e_val.to_string();
            if a_str != e_str {
                // Check if float equivalence applies (e.g. 41.0 vs 41)
                let a_num = a_str.parse::<f64>();
                let e_num = e_str.parse::<f64>();
                match (a_num, e_num) {
                    (Ok(a_f), Ok(e_f)) => {
                        // Allow 1e-4 absolute delta for binary-to-decimal float serialization drift.
                        if (a_f - e_f).abs() > 1e-4 {
                            return Err(format!(
                                "Element '{}' numeric mismatch: actual '{}', expected '{}'",
                                actual.name.local_name, a_str, e_str
                            ));
                        }
                    }
                    // Non-numeric strings or unparseable values require exact string equality.
                    _ => {
                        return Err(format!(
                            "Element '{}' value mismatch: actual '{}', expected '{}'",
                            actual.name.local_name, a_str, e_str
                        ));
                    }
                }
            }
        }
        // Reject when one side holds a scalar value and the other holds child elements.
        (ElementState::Value(a_val), ElementState::NoValue) if !expected.children.is_empty() => {
            return Err(format!(
                "Element '{}' state mismatch: actual has scalar value '{}' while expected is complex",
                actual.name.local_name, a_val
            ));
        }
        (ElementState::NoValue, ElementState::Value(e_val)) if !actual.children.is_empty() => {
            return Err(format!(
                "Element '{}' state mismatch: actual is complex while expected has scalar value '{}'",
                actual.name.local_name, e_val
            ));
        }
        _ => {}
    }

    // 4. Collect visible element children, filtering out DFDL hidden-group items.
    // Hidden groups (`dfdl:hiddenGroupRef`) remain in the internal infoset for unparsing/expressions
    // but are excluded from XML infoset serialization per DFDL 1.0 §14.5.
    let actual_children: Vec<&InfosetElement> = actual
        .children
        .iter()
        .filter_map(|c| match c {
            InfosetNode::Element(e) if !e.is_hidden => Some(e),
            _ => None,
        })
        .collect();

    // Apply the same visibility filter to the expected tree for symmetric comparison.
    let expected_children: Vec<&InfosetElement> = expected
        .children
        .iter()
        .filter_map(|c| match c {
            InfosetNode::Element(e) if !e.is_hidden => Some(e),
            _ => None,
        })
        .collect();

    // Verify both elements have the same number of visible children.
    // Structural cardinality mismatches fail before recursing into individual child pairs.
    if actual_children.len() != expected_children.len() {
        return Err(format!(
            "Element '{}' child count mismatch: actual {} children, expected {} children",
            actual.name.local_name,
            actual_children.len(),
            expected_children.len()
        ));
    }

    // 5. Recursively validate each child pair in order, wrapping errors with the child path.
    // Preserves the 0-based child index chain so deep diffs pinpoint the exact failing node.
    for (i, (a_child, e_child)) in actual_children
        .iter()
        .zip(expected_children.iter())
        .enumerate()
    {
        compare_infoset_elements(a_child, e_child).map_err(|err| {
            format!(
                "Child #{} of '{}' differed -> {}",
                i, actual.name.local_name, err
            )
        })?;
    }

    Ok(())
}

/// Validates that an actual [`InfosetDocument`] matches a canonical reference XML infoset string.
///
/// Parses `expected_xml` via [`parse_xml_infoset`], extracts both root elements, and delegates
/// deep structural and value verification to [`compare_infoset_elements`].
///
/// # Arguments
/// - `actual_doc`: Infoset document produced by the DFDL parser.
/// - `expected_xml`: Canonical reference XML infoset string.
///
/// # Returns
/// `Ok(())` if the documents are equivalent.
///
/// # Errors
/// Returns a descriptive `String` if `expected_xml` fails to parse, either document lacks a root
/// element, or [`compare_infoset_elements`] detects a discrepancy.
///
/// # Normative References
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance)
pub fn validate_infoset(actual_doc: &InfosetDocument, expected_xml: &str) -> Result<(), String> {
    // Parse the reference XML string into an InfosetDocument for structural comparison.
    let expected_doc = parse_xml_infoset(expected_xml)
        .map_err(|e| format!("Failed to parse expected XML infoset: {:?}", e))?;

    // Both documents must contain a root element to compare.
    let actual_root = actual_doc
        .root
        .as_ref()
        .ok_or_else(|| "Actual infoset document has no root element".to_string())?;

    let expected_root = expected_doc
        .root
        .as_ref()
        .ok_or_else(|| "Expected infoset document has no root element".to_string())?;

    compare_infoset_elements(actual_root, expected_root)
}

/// Aggregated latency and throughput statistics for a DFDL or native benchmark run.
///
/// Captures summary statistics over `iterations` measured invocations (excluding warmup
/// iterations): `min`, `max`, `mean`, `median`, `p95`, `p99`, population `stddev`, operation
/// rate (`ops_per_sec`), and byte bandwidth (`mb_per_sec` in MiB/s using `1024.0 * 1024.0`).
#[derive(Debug, Clone)]
pub struct BenchmarkResult {
    /// Human-readable name or label of the benchmarked operation (rendered in 32-char column).
    pub name: String,
    /// Number of measured iterations executed after warmup.
    pub iterations: usize,
    /// Total wall-clock duration elapsed across the entire measured loop.
    pub total_duration: Duration,
    /// Fastest single-iteration duration observed in the measured sample.
    pub min: Duration,
    /// Slowest single-iteration duration observed in the measured sample.
    pub max: Duration,
    /// Arithmetic mean iteration duration across all `iterations` samples.
    pub mean: Duration,
    /// Median (50th-percentile) iteration duration via sorted middle index `iterations / 2`.
    pub median: Duration,
    /// 95th-percentile iteration duration (nearest-rank index clamped to sample bounds).
    pub p95: Duration,
    /// 99th-percentile iteration duration (nearest-rank index clamped to sample bounds).
    pub p99: Duration,
    /// Population standard deviation of per-iteration durations.
    pub stddev: Duration,
    /// Measured throughput in operations per second (`iterations / total_duration_secs`).
    pub ops_per_sec: f64,
    /// Measured payload bandwidth in MiB/s (`(bytes_per_op * iterations) / 1024^2 / total_secs`).
    pub mb_per_sec: f64,
}

/// Computes summary latency percentiles, population standard deviation, and throughput metrics.
///
/// Sorts `durations` in place to extract order statistics (`min`, `median`, `p95`, `p99`, `max`),
/// guards denominators against zero (`bench_iters.max(1)` and `total_secs.max(1e-12)`), and
/// derives MiB/s bandwidth from `bytes_per_op`.
///
/// # Arguments
/// - `name`: Operation label stored in [`BenchmarkResult::name`].
/// - `bytes_per_op`: Logical input/output payload size in bytes per single operation.
/// - `bench_iters`: Number of measured iterations (normally matches `durations.len()`).
/// - `total_duration`: Outer wall-clock elapsed time covering the measured loop.
/// - `durations`: Per-iteration elapsed durations collected during the measured loop.
///
/// # Returns
/// A populated [`BenchmarkResult`] summarizing all timing and throughput metrics.
///
/// # Notes
/// Empty `durations` slices yield `Duration::ZERO` for order statistics rather than panicking.
fn finalize_benchmark_stats(
    name: &str,
    bytes_per_op: usize,
    bench_iters: usize,
    total_duration: Duration,
    mut durations: Vec<Duration>,
) -> BenchmarkResult {
    // Sort durations ascending so min, max, median, p95, and p99 are O(1) index lookups.
    durations.sort_unstable();

    // Fall back to ZERO if `bench_iters == 0` produced an empty sample vector.
    let min = *durations.first().unwrap_or(&Duration::ZERO);
    let max = *durations.last().unwrap_or(&Duration::ZERO);

    // Accumulate in u128 nanoseconds to avoid u64 overflow across high iteration counts.
    let sum_nanos: u128 = durations.iter().map(|d| d.as_nanos()).sum();
    // Clamp denominator to >= 1 so 0-iteration runs safely compute a 0 ns mean.
    let mean_nanos = (sum_nanos as f64) / (bench_iters.max(1) as f64);
    let mean = Duration::from_nanos(mean_nanos as u64);

    // Extract nearest-rank median, 95th, and 99th percentiles, clamped for small samples.
    let median_idx = bench_iters / 2;
    let median = durations.get(median_idx).copied().unwrap_or(Duration::ZERO);

    // Clamp upper percentile indices to `bench_iters - 1` when `bench_iters` is small.
    let p95_idx = ((bench_iters as f64) * 0.95) as usize;
    let p95 = durations
        .get(p95_idx.min(bench_iters.saturating_sub(1)))
        .copied()
        .unwrap_or(Duration::ZERO);

    // Compute p99 index using the same bounded nearest-rank strategy.
    let p99_idx = ((bench_iters as f64) * 0.99) as usize;
    let p99 = durations
        .get(p99_idx.min(bench_iters.saturating_sub(1)))
        .copied()
        .unwrap_or(Duration::ZERO);

    // Compute population variance and standard deviation in nanoseconds.
    let variance_nanos: f64 = durations
        .iter()
        .map(|d| {
            let diff = (d.as_nanos() as f64) - mean_nanos;
            diff * diff
        })
        .sum::<f64>()
        / (bench_iters.max(1) as f64);
    let stddev = Duration::from_nanos(variance_nanos.sqrt() as u64);

    // Guard against zero-duration edge cases (e.g., 0 iterations or sub-timer-resolution runs).
    let total_secs = total_duration.as_secs_f64().max(1e-12);
    // Derive operations per second and MiB/s payload bandwidth from the guarded elapsed time.
    let ops_per_sec = (bench_iters as f64) / total_secs;
    let total_bytes = (bytes_per_op as f64) * (bench_iters as f64);
    let mb_per_sec = (total_bytes / (1024.0 * 1024.0)) / total_secs;

    BenchmarkResult {
        name: name.to_string(),
        iterations: bench_iters,
        total_duration,
        min,
        max,
        mean,
        median,
        p95,
        p99,
        stddev,
        ops_per_sec,
        mb_per_sec,
    }
}

/// Benchmarks an infallible closure across warmup and measured iterations.
///
/// Runs `warmup_iters` untimed calls to prime caches and branch predictors, then times
/// `bench_iters` individual calls via `Instant::now()`. Every return value is passed to
/// `std::hint::black_box` so the compiler cannot elide pure computations.
///
/// # Type Parameters
/// - `F`: Infallible `FnMut() -> R` workload closure.
/// - `R`: Return type kept alive via `black_box`.
///
/// # Arguments
/// - `name`: Benchmark operation label.
/// - `bytes_per_op`: Payload size in bytes processed per invocation (used for MiB/s calculation).
/// - `warmup_iters`: Number of untimed warmup invocations before measurement begins.
/// - `bench_iters`: Number of timed invocations recorded for statistics.
/// - `op`: Workload closure to execute repeatedly.
///
/// # Returns
/// A [`BenchmarkResult`] containing latency distribution and throughput metrics.
pub fn benchmark_op<F, R>(
    name: &str,
    bytes_per_op: usize,
    warmup_iters: usize,
    bench_iters: usize,
    mut op: F,
) -> BenchmarkResult
where
    F: FnMut() -> R,
{
    // Warm up instruction/data caches without recording timings.
    for _ in 0..warmup_iters {
        std::hint::black_box(op());
    }

    // Pre-allocate the sample vector to avoid heap growth during the timed loop.
    let mut durations = Vec::with_capacity(bench_iters);
    let start_all = Instant::now();

    // Measure each iteration individually while keeping the result observable to LLVM.
    for _ in 0..bench_iters {
        let t0 = Instant::now();
        let res = op();
        let elapsed = t0.elapsed();
        // Black-box after stopping the clock so hint barriers don't skew per-op timing.
        std::hint::black_box(res);
        durations.push(elapsed);
    }

    // Aggregate percentiles, standard deviation, and throughput from collected samples.
    finalize_benchmark_stats(
        name,
        bytes_per_op,
        bench_iters,
        start_all.elapsed(),
        durations,
    )
}

/// Benchmarks a fallible closure across warmup and measured iterations, aborting on any `Err`.
///
/// Mirrors [`benchmark_op`] for operations returning `Result<T, E>`: every warmup and measured
/// iteration must succeed (`Ok`), and the unwrapped `T` value is passed to `std::hint::black_box`.
///
/// # Type Parameters
/// - `F`: Fallible `FnMut() -> Result<T, E>` workload closure.
/// - `T`: Success payload type kept alive via `black_box`.
/// - `E`: Displayable error type formatted into a contextual failure message.
///
/// # Arguments
/// - `name`: Benchmark operation label.
/// - `bytes_per_op`: Payload size in bytes processed per invocation.
/// - `warmup_iters`: Number of untimed warmup invocations.
/// - `bench_iters`: Number of timed invocations.
/// - `op`: Fallible workload closure to execute repeatedly.
///
/// # Returns
/// `Ok(BenchmarkResult)` when all warmup and benchmark iterations return `Ok`.
///
/// # Errors
/// Returns a `String` naming `name`, the phase (`warmup` or `iter`), the 0-based iteration index,
/// and the formatted underlying error if any invocation returns `Err`.
pub fn benchmark_fallible_op<F, T, E>(
    name: &str,
    bytes_per_op: usize,
    warmup_iters: usize,
    bench_iters: usize,
    mut op: F,
) -> Result<BenchmarkResult, String>
where
    F: FnMut() -> Result<T, E>,
    E: core::fmt::Display,
{
    // Validate and warm up the fallible workload; fail fast with phase and iteration index.
    for iter in 0..warmup_iters {
        let val = op().map_err(|e| format!("{name} warmup iter {iter} failed: {e}"))?;
        std::hint::black_box(val);
    }

    // Pre-allocate the sample vector outside the timed loop to keep measurements clean.
    let mut durations = Vec::with_capacity(bench_iters);
    let start_all = Instant::now();

    // Time each invocation, unwrap before `black_box`, and fail immediately on error.
    for iter in 0..bench_iters {
        let t0 = Instant::now();
        let res = op();
        let elapsed = t0.elapsed();
        // Unwrap and black-box outside the `t0..elapsed` window to avoid skewing latency.
        let val = res.map_err(|e| format!("{name} iter {iter} failed: {e}"))?;
        std::hint::black_box(val);
        durations.push(elapsed);
    }

    // Aggregate and return final statistics if every measured iteration succeeded.
    Ok(finalize_benchmark_stats(
        name,
        bytes_per_op,
        bench_iters,
        start_all.elapsed(),
        durations,
    ))
}

/// Formats a [`Duration`] into a compact human-readable string with adaptive units.
///
/// Selects units by total nanosecond magnitude:
/// - `< 1_000` ns: integer nanoseconds (`"500 ns"`)
/// - `< 1_000_000` ns: microseconds with 2 decimals (`"12.34 µs"`)
/// - `< 1_000_000_000` ns: milliseconds with 2 decimals (`"1.23 ms"`)
/// - `>= 1_000_000_000` ns: seconds with 2 decimals (`"1.50 s"`)
///
/// # Arguments
/// - `d`: Duration to format.
///
/// # Returns
/// Formatted duration string suitable for fixed-width report columns.
#[must_use]
pub fn format_duration(d: Duration) -> String {
    let nanos = d.as_nanos();
    // Choose the largest metric prefix that keeps the leading value >= 1.0.
    if nanos < 1_000 {
        // Sub-microsecond durations stay exact integer nanoseconds.
        format!("{} ns", nanos)
    } else if nanos < 1_000_000 {
        // Sub-millisecond durations scale to microseconds (`10^3` ns).
        format!("{:.2} µs", (nanos as f64) / 1_000.0)
    } else if nanos < 1_000_000_000 {
        // Sub-second durations scale to milliseconds (`10^6` ns).
        format!("{:.2} ms", (nanos as f64) / 1_000_000.0)
    } else {
        // Durations of 1 second or longer use fractional seconds.
        format!("{:.2} s", d.as_secs_f64())
    }
}

/// Formats a slice of [`BenchmarkResult`] entries as a bordered ASCII summary table.
///
/// Columns include operation name, iteration count, `Mean`, `Median`, `Min`, `p95`, `p99`,
/// operation throughput (`o/s`), and payload bandwidth (`MB/s`).
///
/// # Arguments
/// - `results`: Slice of benchmark summaries to render as rows.
///
/// # Returns
/// Multi-line ASCII table string terminated with a bottom border and trailing newline.
#[must_use]
pub fn format_benchmark_table(results: &[BenchmarkResult]) -> String {
    let mut out = String::new();
    // Fixed column widths align formatted duration strings and numeric metrics.
    // Header and row separators share the exact column boundaries for monospace output.
    let sep = "+----------------------------------+--------+-----------+-----------+-----------+-----------+-----------+--------------+------------+\n";
    out.push_str(sep);
    out.push_str("| Operation                        | Iters  | Mean      | Median    | Min       | p95       | p99       | Throughput   | Bandwidth  |\n");
    out.push_str(sep);

    // Emit one formatted row per BenchmarkResult.
    // Latency columns use `format_duration`; throughput is rounded to integer ops/sec.
    for r in results {
        out.push_str(&format!(
            "| {:<32} | {:>6} | {:>9} | {:>9} | {:>9} | {:>9} | {:>9} | {:>10.0} o/s | {:>8.2} MB/s |\n",
            r.name,
            r.iterations,
            format_duration(r.mean),
            format_duration(r.median),
            format_duration(r.min),
            format_duration(r.p95),
            format_duration(r.p99),
            r.ops_per_sec,
            r.mb_per_sec,
        ));
    }

    // Close the table with a matching bottom rule.
    out.push_str(sep);
    out
}

/// Formats paired interpreted-vs-native [`BenchmarkResult`] entries into an ASCII speedup table.
///
/// Computes `speedup = interp_mean / native_mean` (clamping both means to `>= 1e-12` seconds to
/// prevent division by zero) and displays native throughput alongside both mean latencies.
///
/// # Arguments
/// - `pairs`: Slice of `(label, interpreted_result, native_result)` tuples to compare row-by-row.
///
/// # Returns
/// Multi-line ASCII comparison table string with header, rows, and bottom border.
#[must_use]
pub fn format_comparison_table(pairs: &[(&str, &BenchmarkResult, &BenchmarkResult)]) -> String {
    let mut out = String::new();
    let sep = "+----------------------------------+-------------------+-------------------+--------------+---------------------+\n";
    out.push_str(sep);
    out.push_str("| Operation                        | Interpreted Mean  | Native Mean       | Speedup      | Native Throughput   |\n");
    out.push_str(sep);

    // Compute relative speedup factor for each (interpreted, native) benchmark pair.
    for (label, interp, native) in pairs {
        // Clamp both means to >= 1 ps to avoid division by zero on sub-nanosecond mocks.
        let interp_secs = interp.mean.as_secs_f64().max(1e-12);
        let native_secs = native.mean.as_secs_f64().max(1e-12);
        // Speedup > 1.0 indicates native execution is faster than interpreted DFDL execution.
        let speedup = interp_secs / native_secs;

        // Render row with fixed-width alignment matching the table header.
        out.push_str(&format!(
            "| {:<32} | {:>17} | {:>17} | {:>10.1}x | {:>15.0} o/s |\n",
            label,
            format_duration(interp.mean),
            format_duration(native.mean),
            speedup,
            native.ops_per_sec,
        ));
    }

    out.push_str(sep);
    out
}

/// Integration, differential parity, and unit tests for FakeTDL DFDL schemas,
/// native codecs, infoset validation, and benchmark statistics.
#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies lossless parse-then-unparse roundtrip of a single 64-byte FakeTDL Track message (`test_msg_01.dat`).
    ///
    /// Asserts byte-for-byte wire identity and the exact expected infoset node count (`18`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and unparsing)
    #[test]
    fn test_track_msg_01_roundtrip() {
        // Arrange: compile the single-message `fakeTDL` schema.
        let schema = compile_faketdl_schema("fakeTDL").expect("compile fakeTDL");
        // Act: parse the 64-byte Track fixture and immediately unparse it back to bytes.
        let (doc, bytes) =
            roundtrip_faketdl(&schema, data::TEST_MSG_01_DAT).expect("roundtrip msg_01");
        // Assert: roundtripped wire bytes match input verbatim and infoset contains 18 nodes.
        assert_eq!(bytes.as_slice(), data::TEST_MSG_01_DAT);
        assert_eq!(doc.total_nodes, 18);
    }

    /// Verifies that the DFDL-parsed infoset of `test_msg_01.dat` matches its canonical reference XML (`test_msg_01.xml`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
    #[test]
    fn test_track_msg_01_xml_validation() {
        // Arrange: compile single-message schema.
        let schema = compile_faketdl_schema("fakeTDL").expect("compile fakeTDL");
        // Act: parse binary fixture into an InfosetDocument.
        let doc = parse_faketdl(&schema, data::TEST_MSG_01_DAT).expect("parse msg_01");
        // Assert: every visible element name, nil state, and scalar value matches reference XML.
        validate_infoset(&doc, data::TEST_MSG_01_XML).expect("validate msg_01 against XML");
    }

    /// Verifies lossless parse-then-unparse roundtrip of the Lab 05 valid Track fixture (`test_track_good_01.dat`).
    ///
    /// Asserts exact 64-byte wire preservation and 18 total infoset nodes.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and unparsing)
    #[test]
    fn test_track_good_01_roundtrip() {
        // Arrange: compile single-message schema.
        let schema = compile_faketdl_schema("fakeTDL").expect("compile fakeTDL");
        // Act: execute parse -> unparse roundtrip on the Lab 05 Track message.
        let (doc, bytes) =
            roundtrip_faketdl(&schema, data::TEST_TRACK_GOOD_01_DAT).expect("roundtrip good_01");
        // Assert: output bytes match the 64-byte fixture and node count equals 18.
        assert_eq!(bytes.as_slice(), data::TEST_TRACK_GOOD_01_DAT);
        assert_eq!(doc.total_nodes, 18);
    }

    /// Verifies that parsing `test_track_good_01.dat` produces an infoset matching `test_track_good_01.xml`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
    #[test]
    fn test_track_good_01_xml_validation() {
        // Arrange: compile single-message schema.
        let schema = compile_faketdl_schema("fakeTDL").expect("compile fakeTDL");
        // Act: parse the Lab 05 Track fixture.
        let doc = parse_faketdl(&schema, data::TEST_TRACK_GOOD_01_DAT).expect("parse good_01");
        // Assert: parsed tree matches the canonical reference XML infoset.
        validate_infoset(&doc, data::TEST_TRACK_GOOD_01_XML).expect("validate good_01 against XML");
    }

    /// Verifies lossless parse-then-unparse roundtrip of the 3-message `test_file_01.dat` (192 bytes).
    ///
    /// Exercises Track (`'T'`), Identity (`'D'`), and Ack (`'A'`) choice dispatch under the
    /// `fakeTDLFile` root element and confirms `39` total infoset nodes.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and unparsing)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
    #[test]
    fn test_file_01_roundtrip() {
        // Arrange: compile the multi-message `fakeTDLFile` root element.
        let schema = compile_faketdl_schema("fakeTDLFile").expect("compile fakeTDLFile");
        // Act: roundtrip the 192-byte multi-message payload.
        let (doc, bytes) =
            roundtrip_faketdl(&schema, data::TEST_FILE_01_DAT).expect("roundtrip file_01");
        // Assert: exact 192-byte reconstruction and expected multi-message node count (39).
        assert_eq!(bytes.as_slice(), data::TEST_FILE_01_DAT);
        assert_eq!(doc.total_nodes, 39);
    }

    /// Verifies that parsing `test_file_01.dat` under `fakeTDLFile` matches `test_file_01.xml`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Information Set)
    #[test]
    fn test_file_01_xml_validation() {
        // Arrange: compile the multi-message `fakeTDLFile` schema.
        let schema = compile_faketdl_schema("fakeTDLFile").expect("compile fakeTDLFile");
        // Act: parse the 3-message binary file fixture.
        let doc = parse_faketdl(&schema, data::TEST_FILE_01_DAT).expect("parse file_01");
        // Assert: multi-message infoset matches canonical reference XML.
        validate_infoset(&doc, data::TEST_FILE_01_XML).expect("validate file_01 against XML");
    }

    /// Verifies basic statistical invariants of [`benchmark_op`] (`min <= mean <= max`, iteration count, positive throughput).
    #[test]
    fn test_benchmark_stats() {
        // Act: run 100 measured iterations of a small wrapping sum loop after 10 warmup iterations.
        let res = benchmark_op("dummy_test", 100, 10, 100, || {
            let mut x = 0u64;
            for i in 0..100 {
                x = x.wrapping_add(i);
            }
            x
        });
        // Assert: iteration count, ordering invariants, and positive ops/sec hold.
        assert_eq!(res.iterations, 100);
        assert!(res.min <= res.mean);
        assert!(res.mean <= res.max);
        assert!(res.ops_per_sec > 0.0);
    }

    /// Verifies native Rust decoding field values and lossless re-encoding for `test_msg_01.dat`.
    #[test]
    fn test_native_track_msg_01_roundtrip() {
        // Act: decode the 64-byte Track fixture using the native codec.
        let msg = FakeTdlMessage::decode(data::TEST_MSG_01_DAT).expect("native decode msg_01");
        // Assert: every decoded Track field matches the known fixture contents.
        if let FakeTdlMessage::Track(t) = &msg {
            // Header fields: 5-byte ASCII source, 3-byte BCD sendTime (01:02:03), ack flag, ID 1.
            assert_eq!(&t.source, b"AG123");
            assert_eq!(t.send_time, TimeOfDay::new(1, 2, 3));
            assert!(!t.must_ack);
            assert_eq!(t.message_id, 1);
            // Track body fields: 5-byte trackNum, Waypoint, Actual quality, course 75°, speed 200.
            assert_eq!(&t.track_num, b"UU777");
            assert_eq!(t.point_type, TrackPointType::Waypoint);
            assert_eq!(t.quality, TrackPointQuality::Actual);
            assert_eq!(t.course, 75);
            assert_eq!(t.speed, 200);
        }
        // Confirm the top-level enum variant is specifically Track.
        assert!(matches!(msg, FakeTdlMessage::Track(_)));
        // Act/Assert: re-encoding produces byte-for-byte identical 64-byte output.
        let encoded = msg.encode();
        assert_eq!(encoded.as_slice(), data::TEST_MSG_01_DAT);
    }

    /// Verifies native Rust decode-and-encode roundtrip for `test_track_good_01.dat`.
    #[test]
    fn test_native_track_good_01_roundtrip() {
        // Act: decode and re-encode the Lab 05 Track message via the native codec.
        let msg =
            FakeTdlMessage::decode(data::TEST_TRACK_GOOD_01_DAT).expect("native decode good_01");
        let encoded = msg.encode();
        // Assert: wire bytes roundtrip identically.
        assert_eq!(encoded.as_slice(), data::TEST_TRACK_GOOD_01_DAT);
    }

    /// Verifies native multi-message decoding (`Track`, `Identity`, `Ack`) and roundtrip for `test_file_01.dat`.
    #[test]
    fn test_native_file_01_roundtrip() {
        // Act: decode the 192-byte multi-message fixture.
        let file = FakeTdlFile::decode(data::TEST_FILE_01_DAT).expect("native decode file_01");
        // Assert: 3 messages decoded in order: Track, Identity, then Ack.
        assert_eq!(file.messages.len(), 3);
        assert!(matches!(
            file.messages.first(),
            Some(FakeTdlMessage::Track(_))
        ));
        assert!(matches!(
            file.messages.get(1),
            Some(FakeTdlMessage::Identity(_))
        ));
        assert!(matches!(file.messages.get(2), Some(FakeTdlMessage::Ack(_))));

        // Act/Assert: re-encoding reconstructs all 192 bytes identically.
        let encoded = file.encode();
        assert_eq!(encoded.as_slice(), data::TEST_FILE_01_DAT);
    }

    /// Verifies adaptive unit selection in [`format_duration`] and header/row rendering in [`format_benchmark_table`].
    #[test]
    fn test_format_duration_and_table() {
        // Assert each magnitude bracket formats with the expected unit suffix.
        assert_eq!(format_duration(Duration::from_nanos(500)), "500 ns");
        assert!(format_duration(Duration::from_micros(500)).contains("µs"));
        assert!(format_duration(Duration::from_millis(500)).contains("ms"));
        assert!(format_duration(Duration::from_secs(5)).contains("s"));

        // Arrange/Act: create a small BenchmarkResult and format it as an ASCII table.
        let res = benchmark_op("TestOp", 64, 2, 5, || {
            let mut v = Vec::with_capacity(10);
            v.push(42);
        });
        let table = format_benchmark_table(&[res]);
        // Assert: table includes the operation label and expected column header.
        assert!(table.contains("TestOp"));
        assert!(table.contains("Throughput"));
    }

    /// Verifies every branch of [`resolve_faketdl_schema`], including all 7 known schemas and the unknown fallback.
    #[test]
    fn test_resolve_faketdl_schema_branches() {
        // Assert: all 7 embedded FakeTDL / Daffodil general-format schemas resolve to `Some`.
        assert!(resolve_faketdl_schema("fakeTDL-base.dfdl.xsd").is_some());
        assert!(resolve_faketdl_schema("fakeTDLType.dfdl.xsd").is_some());
        assert!(resolve_faketdl_schema("fakeTDL-field-types.dfdl.xsd").is_some());
        assert!(resolve_faketdl_schema("fakeTDL-enum-entityTypeDetail.dfdl.xsd").is_some());
        assert!(resolve_faketdl_schema("DFDLGeneralFormat.dfdl.xsd").is_some());
        assert!(resolve_faketdl_schema("DFDLGeneralFormatBase.dfdl.xsd").is_some());
        assert!(resolve_faketdl_schema("fakeTDL.dfdl.xsd").is_some());
        // Assert: unrecognized locations return `None`.
        assert!(resolve_faketdl_schema("nonexistent.xsd").is_none());
    }

    /// Verifies [`roundtrip_faketdl`] returns a populated root infoset and identical wire bytes.
    #[test]
    fn test_roundtrip_faketdl_function() {
        // Arrange: compile `fakeTDL` schema.
        let schema = compile_faketdl_schema("fakeTDL").expect("compile");
        // Act: run roundtrip helper.
        let (doc, bytes) = roundtrip_faketdl(&schema, data::TEST_MSG_01_DAT).expect("roundtrip");
        // Assert: root element is present and output bytes match input.
        assert!(doc.root.is_some());
        assert_eq!(bytes.as_slice(), data::TEST_MSG_01_DAT);
    }

    /// Verifies both success and error-propagation paths of [`benchmark_fallible_op`].
    #[test]
    fn test_benchmark_fallible_op_ok_and_err() {
        // Act/Assert: infallible-returning closure yields `Ok` with exact iteration count.
        let ok = benchmark_fallible_op::<_, u64, &str>("ok_op", 8, 2, 5, || Ok(42u64))
            .expect("ok benchmark should pass");
        assert_eq!(ok.iterations, 5);

        // Act/Assert: failing closure aborts and preserves the formatted underlying error text.
        let err = benchmark_fallible_op::<_, u64, &str>("failing_op", 8, 2, 5, || Err("boom"));
        assert!(err.is_err());
        assert!(err.unwrap_err().contains("boom"));
    }

    /// Verifies XML infoset parsing (`nil` forms, booleans, empty/malformed rejections) and all
    /// mismatch branches of [`compare_infoset_elements`] and [`validate_infoset`].
    #[test]
    fn test_xml_infoset_parsing_and_comparison_mismatches() {
        // Arrange/Act: parse XML exercising `nil="true"`, `nil="0"`, `nil="1"`, and boolean text.
        let xml_bools = r#"<Root><Item nil="true"/><Item2 nil="0">false</Item2><Item3 nil="1">true</Item3></Root>"#;
        let doc = parse_xml_infoset(xml_bools).expect("parse xml bools");
        assert!(doc.root.is_some());

        // Assert: empty input, malformed XML, and rootless actual documents are rejected.
        assert!(parse_xml_infoset("").is_err());
        assert!(validate_infoset(&doc, "<bad-xml").is_err());

        // An empty InfosetDocument (`root == None`) must fail validation against valid XML.
        let doc_empty = InfosetDocument::new();
        assert!(validate_infoset(&doc_empty, xml_bools).is_err());

        // Assert: local-name mismatch fails comparison.
        let e1 = InfosetElement::simple(
            QName::local("ElemA"),
            ElementState::Value(DfdlValue::String("hello".into())),
        );
        let mut e2 = InfosetElement::simple(
            QName::local("ElemB"),
            ElementState::Value(DfdlValue::String("hello".into())),
        );
        assert!(compare_infoset_elements(&e1, &e2).is_err());

        // Assert: matching names with differing nil status (`Value` vs `Nil`) fail comparison.
        e2.name = QName::local("ElemA");
        e2.state = ElementState::Nil;
        assert!(compare_infoset_elements(&e1, &e2).is_err());

        // Assert: matching names with differing string values fail comparison.
        e2.state = ElementState::Value(DfdlValue::String("world".into()));
        assert!(compare_infoset_elements(&e1, &e2).is_err());

        // Assert: float equivalence passes within 1e-4 tolerance and fails outside it.
        let ef1 = InfosetElement::simple(
            QName::local("Num"),
            ElementState::Value(DfdlValue::Double(42.0)),
        );
        let ef2 = InfosetElement::simple(
            QName::local("Num"),
            ElementState::Value(DfdlValue::Double(42.00001)),
        );
        assert!(compare_infoset_elements(&ef1, &ef2).is_ok());

        // Delta of 1.0 exceeds 1e-4 tolerance and must be rejected.
        let ef3 = InfosetElement::simple(
            QName::local("Num"),
            ElementState::Value(DfdlValue::Double(43.0)),
        );
        assert!(compare_infoset_elements(&ef1, &ef3).is_err());

        // Assert: complex-vs-scalar mismatches (in both directions) and child-count mismatches fail.
        let mut ec = InfosetElement::complex(QName::local("Parent"));
        ec.try_add_child(InfosetNode::Element(e1)).unwrap();
        let es = InfosetElement::simple(
            QName::local("Parent"),
            ElementState::Value(DfdlValue::Int(10)),
        );
        assert!(compare_infoset_elements(&ec, &es).is_err());
        assert!(compare_infoset_elements(&es, &ec).is_err());

        // Empty complex element (0 children) vs complex element with 1 child must fail.
        let ec2 = InfosetElement::complex(QName::local("Parent"));
        assert!(compare_infoset_elements(&ec, &ec2).is_err());
    }

    /// Verifies `Display` formatting for every [`NativeCodecError`](native::NativeCodecError) variant
    /// and exercises all native decode error conditions (EOF, initiators, BCD, enums, Ack bounds).
    #[test]
    fn test_native_error_display_and_decode_failures() {
        use native::NativeCodecError;

        // Assert: every error variant formats to a non-empty diagnostic message.
        let errs = [
            NativeCodecError::UnexpectedEof {
                expected: 64,
                actual: 10,
            },
            NativeCodecError::UnknownMessageType { byte: b'Z' },
            NativeCodecError::InvalidBcd { byte: 0xFF },
            NativeCodecError::InvalidPointType { byte: b'X' },
            NativeCodecError::InvalidQuality { byte: b'X' },
            NativeCodecError::InvalidIff { byte: b'X' },
            NativeCodecError::InvalidCategory { byte: b'X' },
            NativeCodecError::InvalidAckCount { count: 15 },
        ];
        for err in &errs {
            let msg = format!("{}", err);
            assert!(!msg.is_empty());
        }

        // Assert: short buffers (< 64B) or non-64-byte file lengths (70B) produce UnexpectedEof.
        assert!(matches!(
            FakeTdlMessage::decode(&[0u8; 10]),
            Err(NativeCodecError::UnexpectedEof { .. })
        ));
        assert!(matches!(
            FakeTdlFile::decode(&[0u8; 70]),
            Err(NativeCodecError::UnexpectedEof { .. })
        ));

        // Assert: invalid initiator byte triggers UnknownMessageType (valid: 'T', 'D', 'A').
        let mut bad_msg = [0u8; 64];
        bad_msg[0] = b'Z';
        assert!(matches!(
            FakeTdlMessage::decode(&bad_msg),
            Err(NativeCodecError::UnknownMessageType { .. })
        ));

        // Assert: corrupting pointType (byte 42), quality (byte 43), or BCD time (byte 6) fails Track decode.
        let mut bad_track = [0u8; 64];
        bad_track.copy_from_slice(data::TEST_MSG_01_DAT);
        // Byte 42 holds `pointType` ('S', 'W', or 'E'); '?' must trigger InvalidPointType.
        bad_track[42] = b'?';
        assert!(FakeTdlMessage::decode(&bad_track).is_err());

        bad_track.copy_from_slice(data::TEST_MSG_01_DAT);
        // Byte 43 holds `quality` ('E' or 'A'); '?' must trigger InvalidQuality.
        bad_track[43] = b'?';
        assert!(FakeTdlMessage::decode(&bad_track).is_err());

        bad_track.copy_from_slice(data::TEST_MSG_01_DAT);
        // Byte 6 is the first byte of 3-byte BCD `sendTime`; 0xFF has invalid nibbles (> 9).
        bad_track[6] = 0xFF; // Invalid BCD
        assert!(FakeTdlMessage::decode(&bad_track).is_err());

        // Assert: TrackPointType accepts 'S', 'W', 'E' and rejects unknown byte codes.
        assert_eq!(
            TrackPointType::from_byte(b'S').unwrap(),
            TrackPointType::Start
        );
        assert_eq!(
            TrackPointType::from_byte(b'W').unwrap(),
            TrackPointType::Waypoint
        );
        assert_eq!(
            TrackPointType::from_byte(b'E').unwrap(),
            TrackPointType::End
        );
        assert!(TrackPointType::from_byte(b'?').is_err());

        // Assert: TrackPointQuality accepts 'E' and 'A' and rejects unknown byte codes.
        assert_eq!(
            TrackPointQuality::from_byte(b'E').unwrap(),
            TrackPointQuality::Estimated
        );
        assert_eq!(
            TrackPointQuality::from_byte(b'A').unwrap(),
            TrackPointQuality::Actual
        );
        assert!(TrackPointQuality::from_byte(b'?').is_err());

        // Assert: Iff accepts 'U', 'F', 'E' and rejects unknown byte codes.
        assert_eq!(Iff::from_byte(b'U').unwrap(), Iff::Unknown);
        assert_eq!(Iff::from_byte(b'F').unwrap(), Iff::Friend);
        assert_eq!(Iff::from_byte(b'E').unwrap(), Iff::Enemy);
        assert!(Iff::from_byte(b'?').is_err());

        // Assert: Category accepts 'L', 'S', 'U', 'A', 'W' and rejects unknown byte codes.
        assert_eq!(Category::from_byte(b'L').unwrap(), Category::Land);
        assert_eq!(Category::from_byte(b'S').unwrap(), Category::Sea);
        assert_eq!(Category::from_byte(b'U').unwrap(), Category::Subsurface);
        assert_eq!(Category::from_byte(b'A').unwrap(), Category::Air);
        assert_eq!(Category::from_byte(b'W').unwrap(), Category::Weapon);
        assert!(Category::from_byte(b'?').is_err());

        // Assert: TimeOfDay constructor stores fields verbatim.
        let t = TimeOfDay::new(12, 34, 56);
        assert_eq!(t.hours, 12);
        assert_eq!(t.minutes, 34);
        assert_eq!(t.seconds, 56);

        // Test AckMessage decode error (count 0 or > 12)
        let mut bad_ack = [b'X'; 64];
        bad_ack[0] = b'A';
        // Bytes 14..16 encode the big-endian u16 ack message-ID count (valid range 1..=12).
        bad_ack[14] = 0;
        bad_ack[15] = 0; // count 0
        assert!(AckMessage::decode(&bad_ack).is_err());

        // Count 13 exceeds the 12-slot fixed capacity of an Ack message frame.
        bad_ack[15] = 13; // count 13
        assert!(AckMessage::decode(&bad_ack).is_err());
    }

    /// Verifies fixed-slice [`RawTrackMessage`] decode, active 48-byte encode preservation, and initiator check.
    #[test]
    fn test_native_raw_track_roundtrip() {
        // Arrange: copy the 64-byte Track fixture into a fixed `[u8; 64]` array.
        let mut msg_arr = [0u8; 64];
        msg_arr.copy_from_slice(data::TEST_MSG_01_DAT);

        // Act: decode as RawTrackMessage and inspect numeric fields.
        let raw = RawTrackMessage::decode(&msg_arr).expect("raw track decode failed");
        assert_eq!(raw.message_id, 1);
        assert_eq!(raw.course, 75);
        assert_eq!(raw.speed, 200);

        // Assert: first 48 payload bytes encode identically, and bad initiator `'Z'` fails decode.
        let encoded = raw.encode();
        assert_eq!(&encoded[..48], &msg_arr[..48]);

        let mut bad_arr = msg_arr;
        bad_arr[0] = b'Z';
        assert!(RawTrackMessage::decode(&bad_arr).is_err());
    }

    /// Verifies Gate Q structural footprint profiling and workload construction across all 7 workloads.
    #[test]
    fn test_gate_q_workloads_roundtrip_and_footprint() {
        // Assert: core type size table is populated with positive byte sizes.
        let sizes = workloads::collect_type_sizes();
        assert!(!sizes.is_empty());
        assert!(sizes.iter().all(|s| s.bytes > 0));

        // Act: build all 7 Gate Q workloads and compute schema footprints.
        let wl = workloads::build_all_workloads().expect("build Gate Q workloads");
        assert_eq!(wl.len(), 7);
        // Assert: every compiled workload has non-zero semantic terms and SIR pool entries.
        for w in &wl {
            let fp = workloads::summarize_schema_footprint(w.label, &w.schema);
            assert!(fp.term_count > 0);
            assert!(fp.sir_pool_entries > 0);
        }
    }

    /// Verifies Gate E fixed-binary sequence plan qualification and differential parse/unparse parity.
    ///
    /// Checks four guarantees across `W1`, `W2a`, and `W2b`:
    /// 1. `trackMessageType`, `identityMessageType`, and `W2b` `Array64` (`total_bits == 2048`)
    ///    compile `FixedBinarySequencePlan` fast paths.
    /// 2. Fast-path execution (`force_general_exec = false`) matches general execution
    ///    (`force_general_exec = true`) in infoset, diagnostic count, and unparsed bytes across
    ///    `ValidationMode::Off`, `Limited`, and `Full`.
    /// 3. Truncating `W1` at every prefix `[0..w1.input.len()]` produces identical `DFDLErrorKind`.
    /// 4. Malformed BCD nibbles and `course = 500 > maxInclusive 359` facet violations yield
    ///    identical error kinds and validation diagnostics between fast and general paths.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and unparsing)
    /// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (BCD representation)
    /// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Validation modes)
    #[test]
    fn test_gate_e_faketdl_fixed_binary_qualification_and_differential() {
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ValidationMode;
        use dfdl_parser::ParserEngine;
        use dfdl_sir::semantic::SemanticTermKind;
        use dfdl_unparser::UnparserEngine;

        // Arrange: build all Gate E workloads and locate W1 (Track), W2a (fakeTDLFile), W2b (Array64).
        let wl = workloads::build_all_workloads().expect("build Gate E workloads");
        let w1 = wl.iter().find(|w| w.label.starts_with("W1 ")).expect("W1");
        let w2a = wl.iter().find(|w| w.label.starts_with("W2a")).expect("W2a");
        let w2b = wl.iter().find(|w| w.label.starts_with("W2b")).expect("W2b");

        // FakeTDL trackMessageType & identityMessageType sequences and W2b Array64 must qualify.
        // Count SequencePlans in W2a (`fakeTDLFile`) that qualified for FixedBinarySequencePlan.
        let faketdl_fb_plans: usize = w2a
            .schema
            .terms_iter()
            .filter_map(|t| w2a.schema.sequence_plan(t.id))
            .filter(|sp| sp.fixed_binary.is_some())
            .count();
        assert!(
            faketdl_fb_plans >= 2,
            "FakeTDL must qualify both trackMessageType and identityMessageType FixedBinarySequencePlans (got {faketdl_fb_plans})"
        );
        // Verify W2b (`Array64` of 64x `xs:unsignedInt`) compiles to a 2048-bit (256-byte) fixed plan.
        let w2b_has_fb = w2b.schema.terms_iter().any(|st| {
            matches!(
                &st.kind,
                SemanticTermKind::Sequence(sp) if sp.fixed_binary.as_ref().is_some_and(|fb| fb.total_bits == 2048)
            )
        });
        assert!(w2b_has_fb, "W2b Array64 must qualify with total_bits=2048");

        // Differential parse & unparse parity (`force_general_exec = false` vs `true`) across W1, W2a, W2b and validation modes.
        for w in [w1, w2a, w2b] {
            for mode in [
                ValidationMode::Off,
                ValidationMode::Limited,
                ValidationMode::Full,
            ] {
                // Fast-path parse with current validation mode.
                let mut rf = BitReader::new(
                    SliceByteSource::new(&w.input),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut pf = ParserEngine::new(&w.schema, &mut rf);
                pf.set_validation_mode(mode);
                let res_fast = pf.parse_document_with_diagnostics().expect("fast parse");

                // General-interpreter parse (`force_general_exec = true`) on identical input/mode.
                let mut rg = BitReader::new(
                    SliceByteSource::new(&w.input),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut pg = ParserEngine::new(&w.schema, &mut rg).with_force_general_exec(true);
                pg.set_validation_mode(mode);
                let res_gen = pg.parse_document_with_diagnostics().expect("general parse");

                // Verify identical infoset trees and diagnostic counts between fast and general parsers.
                assert_eq!(res_fast.0, res_gen.0, "infoset mismatch for {}", w.label);
                assert_eq!(
                    res_fast.1.len(),
                    res_gen.1.len(),
                    "validation diag count mismatch for {}",
                    w.label
                );

                // Fast-path unparse from the fast-parsed infoset.
                let mut wf = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut uf = UnparserEngine::new(&w.schema, &mut wf);
                uf.set_validation_mode(mode);
                let uf_ok = uf.unparse_document(&res_fast.0);

                // General-interpreter unparse from the general-parsed infoset.
                let mut wg = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut ug = UnparserEngine::new(&w.schema, &mut wg).with_force_general_exec(true);
                ug.set_validation_mode(mode);
                let ug_ok = ug.unparse_document(&res_gen.0);

                // Assert unparse success/failure status and emitted bytes match exactly.
                assert_eq!(uf_ok.is_ok(), ug_ok.is_ok(), "unparse parity {}", w.label);
                if uf_ok.is_ok() {
                    assert_eq!(
                        wf.into_sink().into_vec(),
                        wg.into_sink().into_vec(),
                        "unparse bytes mismatch for {}",
                        w.label
                    );
                }
            }
        }

        // Truncation parity across every prefix 0..W1.input.len()
        for trunc in 0..w1.input.len() {
            // Slice W1 input to `trunc` bytes so every partial field boundary is exercised.
            let slice = w1.input.get(..trunc).unwrap_or(&[]);
            // Execute fast-path parser on the truncated prefix.
            let mut rf = BitReader::new(
                SliceByteSource::new(slice),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err_f = ParserEngine::new(&w1.schema, &mut rf)
                .parse_document()
                .unwrap_err();
            // Execute general-interpreter parser on the identical truncated prefix.
            let mut rg = BitReader::new(
                SliceByteSource::new(slice),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err_g = ParserEngine::new(&w1.schema, &mut rg)
                .with_force_general_exec(true)
                .parse_document()
                .unwrap_err();
            // Both execution paths must classify the truncated stream with the same DFDLErrorKind.
            assert_eq!(err_f.kind, err_g.kind, "FakeTDL truncation {trunc}");
        }

        // Malformed BCD timeOfDay nibble (byte 6 in FakeTDL Track after 'T' + 5-byte unitNumber) & facet violation parity
        let mut bad_bcd = w1.input.clone();
        // Inject 0xAA (invalid decimal nibble `0xA` > 9) into byte 6 of `sendTime`.
        if let Some(b) = bad_bcd.get_mut(6) {
            *b = 0xAA;
        }
        // Fast-path parser must reject the invalid BCD nibble.
        let err_bcd_f = ParserEngine::new(
            &w1.schema,
            &mut BitReader::new(
                SliceByteSource::new(&bad_bcd),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            ),
        )
        .parse_document()
        .unwrap_err();
        // General-interpreter parser must fail with the exact same DFDLErrorKind.
        let err_bcd_g = ParserEngine::new(
            &w1.schema,
            &mut BitReader::new(
                SliceByteSource::new(&bad_bcd),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            ),
        )
        .with_force_general_exec(true)
        .parse_document()
        .unwrap_err();
        // Verify fast and general paths emit identical error kinds on invalid BCD nibbles.
        assert_eq!(err_bcd_f.kind, err_bcd_g.kind);

        // Facet-violating FakeTDL Track (`course = 500 > maxInclusive 359`) under Limited validation
        let mut bad_facet = w1.input.clone();
        // Overwrite big-endian u16 `course` field at bytes 44..46 with 0x01F4 (500 > 359).
        if let Some(b) = bad_facet.get_mut(44) {
            *b = 0x01;
        }
        if let Some(b) = bad_facet.get_mut(45) {
            *b = 0xF4; // 500 big-endian at course offset (bytes 44..46 including 'T')
        }
        // Run fast-path parser with Limited validation to collect facet diagnostics.
        let mut rf = BitReader::new(
            SliceByteSource::new(&bad_facet),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut pf = ParserEngine::new(&w1.schema, &mut rf);
        pf.set_validation_mode(ValidationMode::Limited);
        let diag_f = pf.parse_document_with_diagnostics().expect("limited parse");

        // Run general-path parser with Limited validation and compare infoset + diagnostic parity.
        let mut rg = BitReader::new(
            SliceByteSource::new(&bad_facet),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut pg = ParserEngine::new(&w1.schema, &mut rg).with_force_general_exec(true);
        pg.set_validation_mode(ValidationMode::Limited);
        let diag_g = pg.parse_document_with_diagnostics().expect("limited parse");
        // Both paths must report at least one validation diagnostic and match identically.
        assert!(!diag_f.1.is_empty());
        assert_eq!(diag_f.0, diag_g.0);
        assert_eq!(diag_f.1.len(), diag_g.1.len());
    }

    #[test]
    fn test_direct_free_parse_unparse_document_parity() {
        use dfdl_parser::ParserEngine;
        use dfdl_unparser::UnparserEngine;

        let workloads = workloads::build_all_workloads().expect("build workloads");
        for label in [
            "W1 Fixed Binary (64B Track)",
            "W2a Repeated Multi-Msg (192B)",
            "W3 Delimited Text CSV (85B)",
        ] {
            let w = workloads
                .iter()
                .find(|w| w.label == label)
                .expect("workload exists");
            let mut rf = BitReader::new(
                SliceByteSource::new(&w.input),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_free = dfdl_parser::parse_document(&w.schema, &mut rf).expect("free parse");

            let mut re = BitReader::new(
                SliceByteSource::new(&w.input),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_eng = ParserEngine::new(&w.schema, &mut re)
                .with_force_general_exec(true)
                .parse_document()
                .expect("engine parse");
            assert_eq!(doc_free, doc_eng, "infoset parity mismatch for {label}");

            let mut wf = BitWriter::new(
                VecByteSink::with_capacity(w.input.len()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            dfdl_unparser::unparse_document(&w.schema, &mut wf, &doc_free).expect("free unparse");
            assert_eq!(
                wf.into_sink().into_vec(),
                w.input,
                "free unparse roundtrip mismatch for {label}"
            );

            let mut we = BitWriter::new(
                VecByteSink::with_capacity(w.input.len()),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            UnparserEngine::new(&w.schema, &mut we)
                .with_force_general_exec(true)
                .unparse_document(&doc_eng)
                .expect("engine unparse");
            assert_eq!(we.into_sink().into_vec(), w.input);
        }

        // Error-parity check on truncated W1 payload (checkpoint rollback -> ParserEngine).
        let w1 = workloads
            .iter()
            .find(|w| w.label == "W1 Fixed Binary (64B Track)")
            .expect("W1 exists");
        let truncated = w1.input.get(..12).expect("W1 input length >= 12");
        let mut rf = BitReader::new(
            SliceByteSource::new(truncated),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_free = dfdl_parser::parse_document(&w1.schema, &mut rf).expect_err("truncated");
        let mut re = BitReader::new(
            SliceByteSource::new(truncated),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_eng = ParserEngine::new(&w1.schema, &mut re)
            .with_force_general_exec(true)
            .parse_document()
            .expect_err("truncated");
        assert_eq!(err_free.kind, err_eng.kind);
        assert_eq!(err_free.message, err_eng.message);
    }

    #[test]
    fn test_faketdl_pivot_mediation_and_frame_plan_parity() {
        use dfdl_core::infoset::{ArenaElementState, ArenaValue};
        use dfdl_parser::ParserEngine;

        let msg_schema = compile_faketdl_schema("fakeTDL").expect("compile fakeTDL");
        let file_schema = compile_faketdl_schema("fakeTDLFile").expect("compile fakeTDLFile");

        let msg_plan = msg_schema.direct_frame_plan().expect("fakeTDL frame plan");
        assert_eq!(msg_plan.frame_bytes, Some(64));
        assert_eq!(msg_plan.fill_byte, b'X');
        assert!(msg_plan.all_branches_covered);
        assert!(msg_plan.frame_repeat.is_none());
        assert_eq!(msg_plan.branches.len(), 3);

        let file_plan = file_schema
            .direct_frame_plan()
            .expect("fakeTDLFile frame plan");
        assert_eq!(file_plan.frame_bytes, Some(64));
        assert!(file_plan.all_branches_covered);
        assert_eq!(file_plan.branches.len(), 3);
        assert!(file_plan.frame_repeat.is_some());

        // 1. Single-frame Track parse parity (incl. `location`).
        let mut arena_src = InfosetArena::with_capacity(32, 256);
        let mut r_fast = BitReader::new(
            SliceByteSource::new(data::TEST_MSG_01_DAT),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_parser::parse_into_arena(&msg_schema, &mut r_fast, &mut arena_src)
            .expect("fast parse fakeTDL");

        let mut r_gen = BitReader::new(
            SliceByteSource::new(data::TEST_MSG_01_DAT),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_gen = ParserEngine::new(&msg_schema, &mut r_gen)
            .with_force_general_exec(true)
            .parse_document()
            .expect("general parse fakeTDL");
        assert_eq!(arena_src.to_document().expect("to_doc"), doc_gen);

        // Unparse unmodified Track byte-for-byte.
        let mut w_orig = BitWriter::new(
            VecByteSink::with_capacity(64),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::unparse_arena(&msg_schema, &mut w_orig, &arena_src)
            .expect("fast unparse fakeTDL");
        assert_eq!(w_orig.into_sink().into_vec(), data::TEST_MSG_01_DAT);

        // 2. Zero-InfosetDocument pivot mediation: mutate `source` + `speed`, copy to 2nd arena, unparse.
        let root_id = arena_src.root().expect("root");
        let (track_id, _) = arena_src
            .find_child_by_name(root_id, &QName::local("track"))
            .expect("track child");
        let (source_id, _) = arena_src
            .find_child_by_name(track_id, &QName::local("source"))
            .expect("source child");
        let (speed_id, _) = arena_src
            .find_child_by_name(track_id, &QName::local("speed"))
            .expect("speed child");
        arena_src
            .set_str_value(source_id, "GW901")
            .expect("mutate source");
        arena_src
            .set_scalar_value(speed_id, ArenaValue::UnsignedShort(450))
            .expect("mutate speed");

        let mut arena_dst = InfosetArena::with_capacity(32, 256);
        arena_dst
            .bind_schema_names(msg_schema.schema_uid(), msg_schema.term_slot_count(), |i| {
                msg_schema.term_qname(i)
            })
            .expect("bind dst schema");
        arena_src
            .copy_subtree_into(root_id, &mut arena_dst)
            .expect("copy subtree");

        let mut w_mod = BitWriter::new(
            VecByteSink::with_capacity(64),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::unparse_arena(&msg_schema, &mut w_mod, &arena_dst)
            .expect("unparse mediated frame");
        let modified_wire = w_mod.into_sink().into_vec();
        assert_eq!(modified_wire.len(), 64);

        // Verify via general parser (`force_general_exec = true`).
        let mut r_verify = BitReader::new(
            SliceByteSource::new(&modified_wire),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_verify = ParserEngine::new(&msg_schema, &mut r_verify)
            .with_force_general_exec(true)
            .parse_document()
            .expect("verify mediated wire");
        let expected_doc = arena_src.to_document().expect("src doc");
        assert_eq!(doc_verify, expected_doc);
        let dst_root = arena_dst.root().expect("dst root");
        let (dst_track, _) = arena_dst
            .find_child_by_name(dst_root, &QName::local("track"))
            .expect("dst track");
        let (_, dst_speed) = arena_dst
            .find_child_by_name(dst_track, &QName::local("speed"))
            .expect("dst speed");
        assert_eq!(
            dst_speed.state,
            ArenaElementState::Value(ArenaValue::UnsignedShort(450))
        );

        // 3. Multi-frame `fakeTDLFile` (Track + Identity + Ack) parity and exact roundtrip.
        let mut file_arena = InfosetArena::with_capacity(128, 512);
        let mut rf_fast = BitReader::new(
            SliceByteSource::new(data::TEST_FILE_01_DAT),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_parser::parse_into_arena(&file_schema, &mut rf_fast, &mut file_arena)
            .expect("fast parse fakeTDLFile");

        let mut rf_gen = BitReader::new(
            SliceByteSource::new(data::TEST_FILE_01_DAT),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let file_doc_gen = ParserEngine::new(&file_schema, &mut rf_gen)
            .with_force_general_exec(true)
            .parse_document()
            .expect("general parse fakeTDLFile");
        assert_eq!(file_arena.to_document().expect("file to_doc"), file_doc_gen);

        let mut wf = BitWriter::new(
            VecByteSink::with_capacity(192),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::unparse_arena(&file_schema, &mut wf, &file_arena)
            .expect("fast unparse fakeTDLFile");
        assert_eq!(wf.into_sink().into_vec(), data::TEST_FILE_01_DAT);

        // 3b. Mediating an `ack` frame: unlink one `item` and verify OVC `fn:count(../item)` recomputes.
        let file_root = file_arena.root().expect("file root");
        let ack_frame = file_arena
            .children(file_root)
            .find_map(|(cid, _)| {
                file_arena
                    .find_child_by_name(cid, &QName::local("ack"))
                    .map(|(ack_id, _)| ack_id)
            })
            .expect("ack branch in test_file_01");
        let (ack_id_elem, _) = file_arena
            .find_child_by_name(ack_frame, &QName::local("ackID"))
            .expect("ackID container");
        let items: Vec<_> = file_arena
            .children(ack_id_elem)
            .filter(|(_, n)| {
                file_arena
                    .node_name(n)
                    .is_some_and(|qn| qn.local_name == "item")
            })
            .map(|(id, _)| id)
            .collect();
        if items.len() >= 2 {
            let last_item = *items.last().expect("last item");
            file_arena
                .unlink_child(ack_id_elem, last_item)
                .expect("unlink last ack item");
            let mut wf_ack = BitWriter::new(
                VecByteSink::with_capacity(192),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            dfdl_unparser::unparse_arena(&file_schema, &mut wf_ack, &file_arena)
                .expect("unparse mediated ack");
            let ack_wire = wf_ack.into_sink().into_vec();
            assert_eq!(ack_wire.len(), 192);
            // Byte offset 128 ('A' frame) + 1 ('A') + 5 (source) + 3 (sendTime) + 5 (dest) = 142 (2B BE count).
            let count_be = u16::from_be_bytes([
                *ack_wire.get(142).expect("count hi"),
                *ack_wire.get(143).expect("count lo"),
            ]);
            assert_eq!(usize::from(count_be), items.len() - 1);
            let mut rf_ack_gen = BitReader::new(
                SliceByteSource::new(&ack_wire),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let doc_ack_gen = ParserEngine::new(&file_schema, &mut rf_ack_gen)
                .with_force_general_exec(true)
                .parse_document()
                .expect("re-parse mediated ack with general engine");
            let mut expected_ack_doc = file_arena.to_document().expect("ack arena doc");
            // General parser produces the recomputed `count` value.
            if let Some(root_el) = expected_ack_doc.root.as_mut() {
                for node in &mut root_el.children {
                    let InfosetNode::Element(frame_el) = node;
                    for child in &mut frame_el.children {
                        let InfosetNode::Element(br) = child;
                        if br.name.local_name == "ack" {
                            for c2 in &mut br.children {
                                let InfosetNode::Element(aid) = c2;
                                if aid.name.local_name == "ackID" {
                                    for c3 in &mut aid.children {
                                        let InfosetNode::Element(ce) = c3;
                                        if ce.name.local_name == "count" {
                                            ce.state = ElementState::Value(
                                                DfdlValue::UnsignedShort(count_be),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            assert_eq!(doc_ack_gen, expected_ack_doc);
        }

        // 4. Negative parity: corrupt BCD nibble in `sendTime` (byte offset 6: `T` + 5B source).
        let mut bad = data::TEST_MSG_01_DAT.to_vec();
        *bad.get_mut(6).expect("byte 6") = 0xAB;
        let mut rb_fast = BitReader::new(
            SliceByteSource::new(&bad),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_fast = dfdl_parser::parse_into_arena(&msg_schema, &mut rb_fast, &mut arena_src)
            .expect_err("bad bcd fast");
        let mut rb_gen = BitReader::new(
            SliceByteSource::new(&bad),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err_gen = ParserEngine::new(&msg_schema, &mut rb_gen)
            .with_force_general_exec(true)
            .parse_document()
            .expect_err("bad bcd gen");
        assert_eq!(err_fast.kind, err_gen.kind);
    }
}
