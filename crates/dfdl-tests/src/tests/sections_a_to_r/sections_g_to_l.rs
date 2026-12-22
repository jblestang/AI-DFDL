//! Integration tests for DFDL expressions (§G), schema compilation (§H),
//! bidirectional kernel execution (§I), sequences and delimiters (§J),
//! array occurrences (§K), and choice dispatch with discriminators (§L).
//!
//! # Architecture Role
//! These tests bridge the lower-level primitive suites (`sections_a_to_f`)
//! and full TDML conformance suites by exercising end-to-end compilation from
//! XML Schema + DFDL annotations via `SchemaCompiler` into compiled `Schema`
//! IR, followed by symmetric parse/unparse roundtrips via `ParserEngine` and
//! `UnparserEngine` over `BitReader`/`BitWriter`.
//!
//! # Key Invariants Exercised
//! - Property scoping and inheritance from `<dfdl:format>` defaults to
//!   element-level overrides (`PropertyStore::to_resolved_properties`).
//! - Exact roundtrip identity: parsing valid wire bytes into an infoset tree
//!   and unparsing that infoset reproduces the original byte sequence bit-for-bit.
//! - Transactional Point of Uncertainty (PoU) rollback across sequence
//!   delimiters, array bounds, and choice branches with discriminators.
//!
//! # Coverage Map
//! - `§G`: Pest DFDL/XPath expression parsing, variable binding, and
//!   `<dfdl:format>` -> `<xs:element>` property inheritance.
//! - `§H`: End-to-end `SchemaCompiler::compile_str` lowering and rejection of
//!   rootless `<xs:schema>` documents with `DFDLErrorKind::SchemaDefinition`.
//! - `§I`: Symmetric binary parse/unparse kernel execution over `BitReader` and
//!   `BitWriter`.
//! - `§J`: Text `<xs:sequence>` delimiter modes (`infix`, `prefix`, `postfix`),
//!   `initiator`/`terminator` framing, and missing-separator parse errors.
//! - `§K`: Fixed (`minOccurs == maxOccurs`) and expression-counted
//!   (`dfdl:occursCountKind="expression"`) arrays plus `minOccurs` failures.
//! - `§L`: `<xs:choice>` PoU backtracking on initiator mismatch and
//!   `dfdl:discriminator` predicates, plus exhausted-choice parse errors.
//!
//! # Test Harness Conventions
//! - All bitstream tests wrap raw byte slices in `SliceByteSource` and read
//!   via `BitReader` configured with `MostSignificantBitFirst` and `BigEndian`
//!   defaults unless overridden by schema annotations.
//! - Unparse assertions write into an in-memory `VecByteSink` via `BitWriter`
//!   and compare `writer.sink().as_slice()` byte-for-byte against the input.
//! - Inline schemas bind `xmlns:dfdl="http://www.dfdl.org/7793"` and set
//!   baseline `<dfdl:format>` defaults per test section.
//!
//! # Normative References
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL schema syntax and XML Schema integration)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property scoping rules)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of uncertainty)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and separators)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and occursCountKind)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL expression language)

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink, InfosetSource};
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetBuilder, InfosetTreeSource};
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::{FixedSliceByteSink, VecByteSink};
use dfdl_core::io::source::{BoundedSource, SliceByteSource};
use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::schema::types::NodeId;
use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
use dfdl_xml::limits::XmlReaderLimits;
use dfdl_xml::{XmlEvent, XmlReader};

    /// Section G: Verifies Pest-based DFDL expression parsing and evaluation.
    ///
    /// Parses `{ fn:concat('Length: ', $len + 10) }`, binds `$len` to a 64-bit
    /// signed integer (`DfdlValue::Long(32)`), evaluates the AST under an
    /// `ExprContext`, and asserts numeric addition plus string coercion in
    /// `fn:concat` produce `"Length: 42"`.
    ///
    /// # Edge Cases & Semantics
    /// - Braced `{ ... }` delimiters identify a DFDL expression rather than a
    ///   literal string constant.
    /// - `fn:concat` promotes numeric operands (`32 + 10 = 42`) to their
    ///   canonical XPath string lexical form before concatenation.
    ///
    /// # Returns / Errors
    /// Unwraps `parse_expr` and `eval_expr`; any syntax or type-coercion
    /// regression panics the test immediately.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression syntax and variable references)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL expression functions)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Operator promotion and `fn:concat`)
    #[test]
    fn test_section_g_pest_expression_parsing_and_eval() {
        use dfdl_core::expr::parse_expr;
use dfdl_expression::{eval_expr, ExprContext};

        // Arrange: parse the braced DFDL expression into an AST and bind `$len = 32`.
        // `parse_expr` strips `{ ... }` and compiles the XPath 2.0 arithmetic/call tree.
        let ast = parse_expr("{ fn:concat('Length: ', $len + 10) }").unwrap();
        // Bind evaluation at the document root with a single external variable `len`.
        let path = InfosetPath::root();
        let vars = [("len", DfdlValue::Long(32))];

        // Act: construct an evaluation context at the document root with no infoset tree.
        // Passing `None` for the infoset ensures only `$vars` and literals are referenced.
        let mut ctx = ExprContext::new(None, &path, &vars);
        let val = eval_expr(&ast, &mut ctx).unwrap();

        // Assert: addition yields 42 and `fn:concat` formats the combined string.
        // Confirms implicit integer-to-string coercion inside `fn:concat`.
        // Expected output combines the literal prefix `'Length: '` with `'42'`.
        assert_eq!(val, DfdlValue::String(String::from("Length: 42")));
    }

    /// Section G: Verifies DFDL property inheritance and element-level resolution.
    ///
    /// Merges a format-level `PropertyStore` (`byteOrder`, `bitOrder`,
    /// `alignment`) with an element-level `PropertyStore` (`representation`,
    /// `lengthKind`, `length`) via `to_resolved_properties`, confirming that
    /// inherited defaults fill unset element properties without overwriting
    /// explicit element settings.
    ///
    /// # Units & Indexing
    /// - `alignment = 1` is measured in alignmentUnits (bytes by default).
    /// - `length = 16` here is a raw property integer whose unit (`bits` vs
    ///   `bytes`) is resolved later by type/schema compilation.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:format` default definitions)
    /// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Scoping and property combining rules)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` and `dfdl:length`)
    #[test]
    fn test_section_g_property_resolution_inheritance() {
        use dfdl_hir::properties::PropertyStore;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::schema::types::{LengthKind, Representation};

        // Arrange: populate shared `<dfdl:format>` defaults (endianness and alignment).
        // These serve as the parent scoping layer when element-local properties are absent.
        let mut format_defaults = PropertyStore::new();
        format_defaults
            .set_property("byteOrder", "bigEndian")
            .unwrap();
        format_defaults
            .set_property("bitOrder", "mostSignificantBitFirst")
            .unwrap();
        format_defaults.set_property("alignment", "1").unwrap();

        // Arrange: populate local element properties that omit byteOrder/bitOrder/alignment.
        // Only representation and explicit length framing are specified locally.
        let mut element_props = PropertyStore::new();
        element_props
            .set_property("representation", "binary")
            .unwrap();
        element_props
            .set_property("lengthKind", "explicit")
            .unwrap();
        element_props.set_property("length", "16").unwrap();

        // Act: resolve effective properties with `format_defaults` as parent fallback.
        // Unspecified properties fall back to `format_defaults` per DFDL §8 scoping.
        let resolved = element_props
            .to_resolved_properties(Some(&format_defaults))
            .unwrap();

        // Assert: local properties take effect while omitted framing properties inherit.
        // Verify both inherited framing fields and locally specified length attributes.
        // `length` stays `Some(16)` as parsed from the property string before bit-scaling.
        assert_eq!(resolved.representation, Representation::Binary);
        assert_eq!(resolved.byte_order, ByteOrder::BigEndian);
        assert_eq!(resolved.bit_order, BitOrder::MostSignificantBitFirst);
        assert_eq!(resolved.length_kind, LengthKind::Explicit);
        assert_eq!(resolved.length, Some(16));
        assert_eq!(resolved.alignment, 1);
    }

    /// Section H: Verifies end-to-end compilation of a DFDL-annotated XML Schema.
    ///
    /// Compiles a minimal schema containing `<dfdl:format>` defaults and a single
    /// global `<xs:element>` (`PacketLength` of type `xs:unsignedShort`) that
    /// overrides `dfdl:byteOrder="littleEndian"` and specifies `dfdl:length="2"`
    /// under `dfdl:lengthKind="explicit"`.
    ///
    /// # Invariants & Units
    /// - Element-level `dfdl:byteOrder="littleEndian"` overrides the `<dfdl:format>`
    ///   default `bigEndian`.
    /// - Default `dfdl:lengthUnits` is `bytes`, so `dfdl:length="2"` resolves to
    ///   an exact static analysis length of `16` bits.
    ///
    /// # Preconditions & Compilation Pipeline
    /// `SchemaCompiler::new()` initializes default DFDL namespace bindings and
    /// validates attribute inheritance before static `bit_length` resolution.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL XML Schema representation)
    /// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Local override of format defaults)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Explicit length calculation)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:unsignedShort`)
    #[test]
    fn test_section_h_schema_compiler_end_to_end() {
        use dfdl_schema::SchemaCompiler;
        // Arrange: build a schema with bigEndian format defaults and a littleEndian 2-byte element.
        // The `<dfdl:format>` applies `bigEndian` globally; `PacketLength` overrides only `byteOrder`,
        // inheriting `alignment="1"` and `representation="binary"`.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"/>
    <xs:element name="PacketLength" type="xs:unsignedShort" dfdl:byteOrder="littleEndian" dfdl:lengthKind="explicit" dfdl:length="2"/>
</xs:schema>"#;

        // Act: parse the XML Schema and lower it into compiled `Schema` IR.
        // `root_term()` returns the resolved root element declaration and its analysis.
        let schema = compiler.compile_str(xml).unwrap();
        let root = schema.root_term().unwrap();

        // Assert: root term preserves local name, overridden byte order, and 16-bit static width.
        // `dfdl:byteOrder="littleEndian"` on `<xs:element>` overrides `<dfdl:format>` `bigEndian`.
        // Explicit length `2` bytes yields `bit_length.exact() == Some(16)` bits.
        assert_eq!(root.name.local_name, "PacketLength");
        assert_eq!(root.framing.byte_order, ByteOrder::LittleEndian);
        assert_eq!(root.analysis.bit_length.exact(), Some(16));
    }

    /// Section H: Verifies that `SchemaCompiler` rejects a schema lacking a root element.
    ///
    /// Supplies a syntactically valid `<xs:schema>` document with no global
    /// `<xs:element>` declarations and checks that compilation fails cleanly with
    /// `DFDLErrorKind::SchemaDefinition` rather than panicking or producing an
    /// empty schema.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Schema Definition Error classification)
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Top-level schema component requirements)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    #[test]
    fn test_section_h_schema_compiler_invalid_xml_rejection() {
        use dfdl_schema::SchemaCompiler;
        // Arrange: valid XML Schema envelope containing zero element declarations.
        // No `<xs:element>` exists at top level, so `SchemaCompiler` has no root term to resolve.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"></xs:schema>"#;

        // Act: attempt compilation without a global root element.
        // DFDL schemas require at least one global `<xs:element>` as the document root.
        let res = compiler.compile_str(xml);

        // Assert: compilation fails with a SchemaDefinition error.
        // Confirms invalid/incomplete schemas are classified as `SchemaDefinition`, not `Parse`.
        assert!(res.is_err());
        assert_eq!(res.unwrap_err().kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Section I: Verifies bidirectional parse and unparse roundtrip on a binary integer.
    ///
    /// Compiles a 4-byte big-endian `xs:int` schema (`Header`), parses the raw
    /// network-order bytes `[0x00, 0x00, 0x00, 0x2A]` into an infoset containing
    /// `DfdlValue::Int(42)`, and unparses that infoset back through `BitWriter`
    /// to verify bit-exact reconstruction of the original byte slice.
    ///
    /// # Wire Layout (`4` bytes = `32` bits, Big-Endian)
    /// Byte `0..3` = `[0x00, 0x00, 0x00, 0x2A]` -> signed 32-bit integer `42`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039) (Symmetric parsing and unparsing model)
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset representation)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary integer representation)
    #[test]
    fn test_section_i_bidirectional_kernel_parse_and_unparse() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a 4-byte explicit binary `xs:int` root element.
        // `Header` uses two's-complement big-endian 32-bit encoding (`0x0000002A == 42`).
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"/>
    <xs:element name="Header" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit"/>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse raw binary bytes `[0x00, 0x00, 0x00, 0x2A]` -> `Int(42)`.
        // `SliceByteSource` borrows the 4-byte slice without copying; `BitReader` reads MSBF/BigEndian.
        let data = [0x00, 0x00, 0x00, 0x2A];
        let src = SliceByteSource::new(&data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Execute the parser kernel to materialize the full `InfosetDocument`.
        // `ParserEngine` traverses the compiled schema from `root_term()` using `reader`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert: root element carries local name `"Header"` and scalar value `42`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Header");
        assert_eq!(
            root.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // 2. Unparse the parsed Infoset document back to a big-endian binary stream.
        // `VecByteSink` collects emitted bytes as `BitWriter` serializes `Int(42)` in 4 bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Drive the unparser kernel over the infoset document.
        // `writer.sink()` exposes the serialized byte buffer once `unparse_document` returns.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert: unparsed output matches the input byte array identically.
        let unparsed_bytes = writer.sink().as_slice();
        assert_eq!(unparsed_bytes, &data);
    }

    /// Section J: Verifies sequence parsing and unparsing with `dfdl:separatorPosition="infix"`.
    ///
    /// Defines a two-field text `<xs:sequence>` (`Field1` of length 3, `Field2` of
    /// length 4) separated by an infix `","` delimiter, parses `"123,4567"`,
    /// verifies the resulting child elements, and unparses back to `"123,4567"`.
    ///
    /// # Semantics
    /// In `infix` mode, the separator appears strictly between adjacent sequence
    /// children (never before the first child or after the last child).
    ///
    /// # Wire Layout
    /// `"123"` (`Field1`, 3 chars) + `","` (infix sep) + `"4567"` (`Field2`, 4 chars).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:separator` and `dfdl:separatorPosition="infix"`)
    #[test]
    fn test_section_j_sequence_infix_separator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a text record schema with two explicit-length integers and infix `,`.
        // Complex element `Record` wraps an `<xs:sequence>` whose children have fixed character widths (3, 4).
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Field1" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Field2" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act (Parse): consume text stream `"123,4567"` into a 2-child infoset tree.
        // Note `Field1` consumes 3 ASCII digits, `,` is matched as infix separator, then `Field2` consumes 4 digits.
        let data = b"123,4567";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): verify `Record` contains `Field1=123` and `Field2=4567`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "Record");
        assert_eq!(root.children.len(), 2);

        // Inspect child 0 (`Field1`) extracted before the infix comma.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref f1) = root.children.first().unwrap();
        assert_eq!(f1.name.local_name, "Field1");
        assert_eq!(
            f1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(123))
        );

        // Inspect child 1 (`Field2`) extracted after the infix comma.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref f2) = root.children.get(1).unwrap();
        assert_eq!(f2.name.local_name, "Field2");
        assert_eq!(
            f2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(4567))
        );

        // Act & Assert (Unparse): serialize infoset back to `"123,4567"` with single infix comma.
        // `UnparserEngine` emits `Field1`, inserts `","`, then emits `Field2`.
        // Exact byte equality proves delimiter symmetry between parse and unparse.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section J: Verifies sequence parsing and unparsing with `dfdl:separatorPosition="prefix"`.
    ///
    /// Defines a two-field text `<xs:sequence>` (`Val1`, `Val2`) using `";"` as a
    /// prefix separator, parses `";100;200"`, verifies both integer children, and
    /// unparses back to `";100;200"`.
    ///
    /// # Semantics
    /// In `prefix` mode, the separator precedes every child occurrence in the
    /// sequence, including the first element (`";"` before `100` and before `200`).
    ///
    /// # Wire Layout
    /// `";"` (prefix sep) + `"100"` (`Val1`, 3 chars) + `";"` (prefix sep) + `"200"` (`Val2`, 3 chars).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:separatorPosition="prefix"`)
    #[test]
    fn test_section_j_sequence_prefix_separator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a text record schema with prefix separator `;`.
        // Both `Val1` and `Val2` are 3-digit explicit-length text integers preceded by `;`.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator=";" dfdl:separatorPosition="prefix" dfdl:representation="text">
                <xs:element name="Val1" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Val2" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act (Parse): parse stream `";100;200"` where `;` leads each element.
        // Both child 0 (`Val1`) and child 1 (`Val2`) require a preceding `";"` delimiter.
        let data = b";100;200";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): both `Val1` (100) and `Val2` (200) are extracted without delimiters.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        // Child 0: `Val1` parsed from the 3 digits following the first `;`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref v1) = root.children.first().unwrap();
        assert_eq!(
            v1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(100))
        );

        // Child 1: `Val2` parsed from the 3 digits following the second `;`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref v2) = root.children.get(1).unwrap();
        assert_eq!(
            v2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(200))
        );

        // Act & Assert (Unparse): emit leading `;` before each element -> `";100;200"`.
        // Verify symmetric prefix separator insertion before child 0 as well as child 1.
        // Compare serialized buffer against the original `data` bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section J: Verifies sequence parsing and unparsing with `dfdl:separatorPosition="postfix"`.
    ///
    /// Defines a two-field text `<xs:sequence>` (`Alpha`, `Beta` as 3-character
    /// `xs:string` elements) using `"|"` as a postfix separator, parses `"abc|def|"`,
    /// verifies both string values, and unparses back to `"abc|def|"`.
    ///
    /// # Semantics
    /// In `postfix` mode, the separator follows every child occurrence in the
    /// sequence, including the final element (`"|"` after `abc` and after `def`).
    ///
    /// # Wire Layout
    /// `"abc"` (`Alpha`, 3 chars) + `"|"` (postfix sep) + `"def"` (`Beta`, 3 chars) + `"|"` (postfix sep).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:separatorPosition="postfix"`)
    #[test]
    fn test_section_j_sequence_postfix_separator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a text record schema with postfix separator `|` and string fields.
        // Both `Alpha` and `Beta` are 3-character `xs:string` elements followed by `|`.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator="|" dfdl:separatorPosition="postfix" dfdl:representation="text">
                <xs:element name="Alpha" type="xs:string" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Beta" type="xs:string" dfdl:length="3" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act (Parse): consume `"abc|def|"` where `|` terminates each child occurrence.
        // Because `lengthKind="explicit"` and `length="3"`, exactly 3 chars are read before matching `|`.
        let data = b"abc|def|";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): verify `Alpha="abc"` and `Beta="def"`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        // Child 0: `Alpha` holds `"abc"` with trailing `|` stripped.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref a) = root.children.first().unwrap();
        assert_eq!(
            a.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(String::from("abc")))
        );

        // Child 1: `Beta` holds `"def"` with final postfix `|` stripped.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref b) = root.children.get(1).unwrap();
        assert_eq!(
            b.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::String(String::from("def")))
        );

        // Act & Assert (Unparse): emit trailing `|` after each child -> `"abc|def|"`.
        // Postfix mode appends `"|"` after both `Alpha` and `Beta`.
        // Compare serialized buffer against the original `data` bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section J: Verifies sequence `dfdl:initiator` and `dfdl:terminator` framing with infix separator.
    ///
    /// Wraps a comma-separated sequence of two 2-digit integers in `dfdl:initiator="["`
    /// and `dfdl:terminator="]"`, parses `"[10,20]"`, asserts `Item1=10` and `Item2=20`,
    /// and unparses back to `"[10,20]"`.
    ///
    /// # Framing Order
    /// Sequence framing processes `initiator` -> child 1 -> infix `separator` ->
    /// child 2 -> `terminator` symmetrically across parse and unparse.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiator and terminator framing)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence separators)
    #[test]
    fn test_section_j_sequence_initiator_and_terminator() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a bracket-framed sequence `[Item1,Item2]`.
        // Sequence defines `initiator="["`, `terminator="]"`, and `separator=","` (`infix`).
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Group">
        <xs:complexType>
            <xs:sequence dfdl:initiator="[" dfdl:terminator="]" dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item1" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
                <xs:element name="Item2" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act (Parse): consume `"[10,20]"`, stripping `[` initiator, `,` separator, and `]` terminator.
        // Group framing wraps the entire sequence, whereas `,` applies between `Item1` and `Item2`.
        let data = b"[10,20]";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): confirm `Item1 = 10` and `Item2 = 20`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 2);

        // Child 0: `Item1` parsed between `[` and `,`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref i1) = root.children.first().unwrap();
        assert_eq!(
            i1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(10))
        );

        // Child 1: `Item2` parsed between `,` and `]`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref i2) = root.children.get(1).unwrap();
        assert_eq!(
            i2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(20))
        );

        // Act & Assert (Unparse): emit `[` + `10` + `,` + `20` + `]` -> `"[10,20]"`.
        // Confirms group framing delimiters and infix separator compose in exact wire order.
        // Compare serialized buffer against the original `data` bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section J: Verifies that a missing required sequence separator yields `DFDLErrorKind::Parse`.
    ///
    /// Supplies `"123 4567"` (space instead of `","`) to an infix-comma sequence
    /// expecting `Field1` (3 chars), `","`, and `Field2` (4 chars), confirming the
    /// parser emits a `Parse` error referencing the failed separator lookup for `Field2`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Processing Error classification)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Required sequence separator matching)
    #[test]
    fn test_section_j_sequence_missing_separator_error() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile the infix `,` sequence schema.
        // Expects `<Field1:3><','><Field2:4>`; any other byte at offset 3 must fail.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Field1" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit"/>
                <xs:element name="Field2" type="xs:int" dfdl:length="4" dfdl:lengthKind="explicit"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act: parse invalid stream `"123 4567"` where `' '` appears instead of `','`.
        // `Field1` succeeds on `"123"`, then infix separator scanning fails at index 3.
        let data = b"123 4567";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();

        // Assert: parser returns `DFDLErrorKind::Parse` with a separator diagnostic.
        // Ensure diagnostic context names either `Field2` separator failure or `separator`.
        let err = res.expect_err("Expected parse error due to missing separator");
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("sep for 'Field2' failed")
                || err.message.as_str().contains("separator"),
            "Unexpected error message: {}",
            err.message
        );
    }
    /// Section K: Verifies fixed-occurrence array parsing and unparsing (`minOccurs == maxOccurs`).
    ///
    /// Declares a repeating `Item` element with `minOccurs="3" maxOccurs="3"`
    /// inside an infix comma-separated `<xs:sequence>`, parses `"10,20,30"` into
    /// three sibling elements (`[10, 20, 30]`), and roundtrips the infoset back
    /// to `"10,20,30"`.
    ///
    /// # Semantics & Bounds
    /// - When `minOccurs == maxOccurs` and `occursCountKind` is omitted or `fixed`,
    ///   the parser requires exactly `3` occurrences separated by `","`.
    /// - No trailing separator is expected after the 3rd element in `infix` mode.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind` fixed bounds)
    #[test]
    fn test_section_k_fixed_array_occurrences() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a fixed-size 3-element array separated by infix commas.
        // `minOccurs="3" maxOccurs="3"` pins the occurrence loop to exactly 3 `Item` elements.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ListRecord">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" minOccurs="3" maxOccurs="3"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse text stream `"10,20,30"` into 3 `Item` children.
        // Infix separator `","` is matched before occurrences 2 and 3 (indices 1 and 2).
        let data = b"10,20,30";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): verify occurrence count == 3 and element values `[10, 20, 30]`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 3);

        // Occurrence 0 -> `10`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref i1) = root.children.first().unwrap();
        assert_eq!(
            i1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(10))
        );

        // Occurrence 1 -> `20`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref i2) = root.children.get(1).unwrap();
        assert_eq!(
            i2.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(20))
        );

        // Occurrence 2 -> `30`.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref i3) = root.children.get(2).unwrap();
        assert_eq!(
            i3.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(30))
        );

        // 2. Unparse back to stream `"10,20,30"` with infix separators between occurrences.
        // Only 2 commas are emitted across the 3 `Item` elements.
        // Compare serialized buffer against the original `data` bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section K: Verifies expression-driven array occurrence counting (`dfdl:occursCountKind="expression"`).
    ///
    /// Configures an unbounded array (`minOccurs="0" maxOccurs="unbounded"`) with
    /// `dfdl:occursCountKind="expression"` and `dfdl:occursCount="{ 3 }"`, parses
    /// `"11,22,33"`, confirms 3 `Item` children are materialized, and unparses
    /// back to `"11,22,33"`.
    ///
    /// # Semantics
    /// Under `occursCountKind="expression"`, the parser evaluates `dfdl:occursCount`
    /// once before reading array elements and requires exactly that many
    /// occurrences, ignoring `minOccurs`/`maxOccurs` speculation.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind="expression"` and `dfdl:occursCount`)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL expression evaluation)
    #[test]
    fn test_section_k_expression_array_occurrences() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile an expression-counted array schema where `{ 3 }` drives loop count.
        // `occursCountKind="expression"` bypasses speculative parsing and reads `occursCount` items.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ExprRecord">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:occursCountKind="expression" dfdl:occursCount="{ 3 }" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse stream `"11,22,33"` expecting 3 elements as dictated by `{ 3 }`.
        // `dfdl:occursCount` overrides `minOccurs="0" maxOccurs="unbounded"` with an exact count.
        let data = b"11,22,33";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): verify 3 children exist and the first item equals `11`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 3);

        // Check first occurrence value (`11`) to confirm payload parsing inside expression loop.
        let dfdl_core::infoset::tree::InfosetNode::Element(ref i1) = root.children.first().unwrap();
        assert_eq!(
            i1.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(11))
        );

        // 2. Unparse back to `"11,22,33"` preserving exact separator placement.
        // Unparser iterates the 3 materialized infoset children with infix commas.
        // Compare serialized buffer against the original `data` bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section K: Verifies that fewer than `minOccurs` array elements yields `DFDLErrorKind::Parse`.
    ///
    /// Supplies `"10,20"` (only 2 elements) to a schema requiring `minOccurs="3"
    /// maxOccurs="3"`, asserting that the parser fails with `DFDLErrorKind::Parse`
    /// and a diagnostic referencing minimum occurrence failure or missing 3rd separator.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Array occurrence constraints)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`minOccurs` enforcement)
    #[test]
    fn test_section_k_array_min_occurs_violation_error() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a fixed 3-occurrence array schema.
        // Requires 3 `Item` occurrences (`10,20,30`); supplying only 2 must fail parsing.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ListRecord">
        <xs:complexType>
            <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix" dfdl:representation="text">
                <xs:element name="Item" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" minOccurs="3" maxOccurs="3"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act: parse truncated stream `"10,20"` (2 items present vs `minOccurs=3` required).
        // After reading `10` and `20`, EOF prevents matching the 3rd occurrence's infix comma.
        let data = b"10,20";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();

        // Assert: parser returns `DFDLErrorKind::Parse` with an occurrence/separator error.
        // Accept either explicit `minOccurs` count violation or missing infix separator error.
        let err = res.expect_err("Expected parse error due to minOccurs violation");
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("minimum occurrences violation")
                || err.message.as_str().contains("minOccurs")
                || err.message.as_str().contains("elem prefix/infix sep for 'Item' failed"),
            "Unexpected error message: {}",
            err.message
        );
    }
    /// Section L: Verifies `<xs:choice>` branch selection via initiator mismatch rollback and unparsing.
    ///
    /// Defines a choice with two text branches: `OptionA` (`dfdl:initiator="A:"`,
    /// length 2) and `OptionB` (`dfdl:initiator="B:"`, length 3). On input `"B:123"`,
    /// `OptionA` fails initiator matching, the parser rolls back to the Point of
    /// Uncertainty (PoU) checkpoint, `OptionB` succeeds with `Int(123)`, and
    /// unparsing reconstructs `"B:123"`.
    ///
    /// # Edge Cases & Semantics
    /// - Branch speculation must restore both bitstream cursor position and
    ///   infoset tree state on failure before trying the next branch.
    /// - Unparsing dispatches directly to the branch element present in the infoset.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of uncertainty and backtracking)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`dfdl:initiator` framing)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
    #[test]
    fn test_section_l_choice_branch_selection_and_unparsing() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a tagged choice between `OptionA` (`A:`) and `OptionB` (`B:`).
        // Both branches are 2- or 3-digit text integers gated by their distinct `dfdl:initiator`.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ChoicePayload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="OptionA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:initiator="A:"/>
                <xs:element name="OptionB" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit" dfdl:initiator="B:"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // 1. Parse text stream `"B:123"` -> `OptionA` fails on initiator `"A:"`, rolls back -> `OptionB` succeeds.
        // Note `OptionA` has length 2 whereas `OptionB` has length 3, so rollback resets bit position to 0.
        let data = b"B:123";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): selected child is `OptionB` with parsed integer value `123`.
        // Failed `OptionA` speculation leaves no residue in `root.children`.
        let root = doc.root.as_ref().unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(ref opt) =
            root.children.first().unwrap();
        assert_eq!(opt.name.local_name, "OptionB");
        assert_eq!(
            opt.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(123))
        );

        // 2. Unparse back to stream `"B:123"`, emitting `OptionB`'s `B:` initiator.
        // Unparser matches the active infoset element `OptionB` directly without trying `OptionA`.
        // Compare serialized buffer against the original `data` bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section L: Verifies `<xs:choice>` disambiguation using `dfdl:discriminator` expressions.
    ///
    /// Defines two structurally identical 2-digit integer branches (`BranchA` and
    /// `BranchB`) without distinct initiators, attaching `dfdl:discriminator="{ 1 eq 2 }"`
    /// to `BranchA` and `dfdl:discriminator="{ 1 eq 1 }"` to `BranchB`. On `"55"`,
    /// `BranchA` parses speculatively, fails its discriminator, rolls back the
    /// stream and infoset, and `BranchB` succeeds and roundtrips `"55"`.
    ///
    /// # Semantics
    /// A `dfdl:discriminator` evaluating to `false` causes a processing error that
    /// rejects the current Point of Uncertainty branch and triggers rollback.
    ///
    /// # Error & Rollback Invariants
    /// - `BranchA` consumes `"55"` temporarily while evaluating `{ 1 eq 2 }`;
    ///   PoU rollback guarantees `"55"` is re-read from bit offset `0` for `BranchB`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminators and PoU resolution)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Boolean XPath expressions)
    #[test]
    fn test_section_l_choice_discriminator_expression() {
        use dfdl_core::infoset::value::DfdlValue;
        use dfdl_core::io::bitstream::{BitReader, BitWriter};
        use dfdl_core::io::sink::VecByteSink;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;
use dfdl_unparser::UnparserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile a choice whose two branches differ only in their discriminator predicates.
        // Without discriminators, `BranchA` would greedily consume `"55"` and mask `BranchB`.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="DiscPayload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="BranchA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:discriminator="{ 1 eq 2 }"/>
                <xs:element name="BranchB" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:discriminator="{ 1 eq 1 }"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act (Parse): `BranchA` parses `"55"` then fails `{ 1 eq 2 }`, rolling back so `BranchB` accepts `"55"`.
        // Even though `BranchA` succeeds syntactically on `"55"`, the false discriminator forces PoU rollback.
        let data = b"55";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): only `BranchB` remains in the infoset with value `55`.
        // Verify speculative `BranchA` node was discarded during rollback.
        let root = doc.root.as_ref().unwrap();
        let dfdl_core::infoset::tree::InfosetNode::Element(ref opt) =
            root.children.first().unwrap();
        assert_eq!(opt.name.local_name, "BranchB");
        assert_eq!(
            opt.state,
            dfdl_core::infoset::state::ElementState::Value(DfdlValue::Int(55))
        );

        // Act & Assert (Unparse): serialize `BranchB(55)` back to `"55"`.
        // Discriminators are parse-time assertions and do not alter unparsed bytes.
        // Compare serialized buffer against the original `data` bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Section L: Verifies that exhausting all `<xs:choice>` branches produces `DFDLErrorKind::Parse`.
    ///
    /// Supplies `"C:99"` to a choice expecting either `"A:"` (`OptionA`) or `"B:"`
    /// (`OptionB`), confirming both branches fail and the parser returns a
    /// `DFDLErrorKind::Parse` error indicating all choice branches failed.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Exhausted choice Point of Uncertainty)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
    #[test]
    fn test_section_l_choice_all_branches_failed_error() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: compile the tagged `OptionA` / `OptionB` choice schema.
        // Any input lacking both `"A:"` and `"B:"` prefixes exhausts all choice branches.
        let compiler = SchemaCompiler::new();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format representation="text"/>
    <xs:element name="ChoicePayload">
        <xs:complexType>
            <xs:choice dfdl:representation="text">
                <xs:element name="OptionA" type="xs:int" dfdl:length="2" dfdl:lengthKind="explicit" dfdl:initiator="A:"/>
                <xs:element name="OptionB" type="xs:int" dfdl:length="3" dfdl:lengthKind="explicit" dfdl:initiator="B:"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let schema = compiler.compile_str(xml).unwrap();

        // Act: parse `"C:99"`, which matches neither `OptionA` (`A:`) nor `OptionB` (`B:`).
        // Both branches fail initiator matching and roll back to the PoU checkpoint.
        let data = b"C:99";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();

        // Assert: parser fails with `DFDLErrorKind::Parse` reporting all branches failed.
        // Exhausting every branch in `<xs:choice>` surfaces an unambiguous Parse error.
        let err = res.expect_err("Expected parse error when all choice branches fail");
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(
            err.message.as_str().contains("All choice branches failed to parse or satisfy discriminators"),
            "Unexpected error message: {}",
            err.message
        );
    }
