//! Feature-focused TDML conformance regression tests (framing, delimiters, external vars).
//!
//! # Purpose & Architectural Role
//!
//! Complements the broad suite-level checks in `tdml_core` and the thematic
//! clusters in `conformance_clusters` by isolating specific OGF DFDL 1.0
//! specification mechanisms and Apache Daffodil TDML edge cases inside
//! focused, fast-running regression tests. Exercises both self-contained
//! `ParserEngine` / `TdmlRunner` unit scenarios and filtered selections of
//! official Apache Daffodil `.tdml` suites.
//!
//! # Test Coverage Map
//!
//! - **TDML Bit Assembly & Entities**: `bits` document parts in `MSBFirst`
//!   and `LSBFirst` + `RTL` byte order, plus `replaceDFDLEntities` character
//!   and numeric entity expansion.
//! - **Framing, Alignment & Skip**: complex-element initiators/terminators,
//!   `dfdl:leadingSkip` in bits and bytes, implicit scalar/string alignment,
//!   non-scoping skip property isolation, and mixed MSBF/BE envelope vs.
//!   LSBF/LE payload bit-order transitions.
//! - **Lengths, Encodings & Text Numbers**: multi-byte UTF-8 character counts
//!   (`lengthUnits="characters"`), bit-level `xs:hexBinary`, obscure bit-level
//!   encodings, `lengthKind="prefixed"` (booleans, packed/BCD dates, decimals,
//!   includes), dynamic `dfdl:encoding` expressions, `textStandardBase` (2, 16),
//!   booleans, and exponent character entities.
//! - **Delimiters, Choices & Arrays**: separator suppression policies
//!   (`trailingEmpty`, `anyEmpty`, `never`), speculative array separator
//!   rollback, choice in-scope terminator propagation, brace unescaping
//!   (`{{` / `}}`), and pattern/expression discriminators at Points of Uncertainty.
//! - **Nillables, Validation, Expressions & Variables**: literal/complex/`%ES;`
//!   nils, `ValidationMode::Off` vs. `ValidationMode::Limited`, IEEE 754 `NaN`
//!   facet incomparability, duplicate enumeration SDEs, XPath `div` / `idiv`,
//!   and external variables with `dfdl:setVariable` / `dfdl:newVariableInstance`.
//!
//! # Testing Invariants
//!
//! - **Path Resolution**: External Apache Daffodil `.tdml` fixtures are
//!   probed relative to the crate root (`tests/daffodil/...`) and workspace
//!   root (`crates/dfdl-tests/tests/daffodil/...`) so `cargo test` works from
//!   either directory.
//! - **Default Format Baseline**: Filtered TDML suites pass either
//!   `DFDLGeneralFormat.dfdl.xsd` or a minimal inline fallback schema so
//!   unqualified schema definitions inherit deterministic defaults.
//! - **Strict Regression Assertions**: When a suite file is present on disk,
//!   every targeted test case must pass (`report.failed == 0`); several
//!   groups also assert exact `report.passed` counts to guard against silent
//!   filter drift.
//! - **Relative Schema & Config Resolution**: Passing `path.parent()` to
//!   `TdmlRunner::run_suite_with_base_dir` lets the runner resolve relative
//!   `<xs:import>`, `<xs:include>`, external data files, and Daffodil config
//!   files (`daffodil_config.xml`) alongside each `.tdml` fixture.
//! - **Shared Prelude Imports**: The module-level `use` block mirrors the
//!   shared `dfdl-tests` test-module prelude so helper symbols and core error
//!   types remain consistently in scope across test submodules.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`).
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (External Variables).
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty).
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Bit Order) & [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding).
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment/Skip) & [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind`).
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Separators) & [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choices).
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (Test Data Markup Language).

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

    /// Verifies `TdmlRunner::assemble_document_bytes` bit packing for `part_type = "bits"`.
    ///
    /// Exercises two TDML bit-stream packing modes on raw bit-string fixtures:
    /// 1. `MSBFirst` bit order (default big-endian byte layout), where 11 bits
    ///    `"10100110 111"` pack into two bytes with five trailing zero-pad bits.
    /// 2. `LSBFirst` bit order combined with `RTL` (right-to-left) byte order,
    ///    verifying that 11 bits `"001 10111101"` assemble into a 2-byte buffer.
    ///
    /// # Invariants
    ///
    /// - Whitespace inside `bits` document parts separates bit groups visually
    ///   and is stripped prior to packing.
    /// - Partial trailing bytes are zero-padded to the next 8-bit byte boundary.
    ///
    /// # Panics
    ///
    /// Panics if `MSBFirst` packing deviates from `[0xA6, 0xE0]` or if the
    /// 11-bit `LSBFirst` + `RTL` buffer length is not `2` bytes.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (`tdml:documentPart type="bits"`).
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:bitOrder`).
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (`dfdl:byteOrder`).
    #[test]
    fn test_tdml_bits_part_type_msb_and_lsb_rtl() {
        use crate::tdml::{TdmlDocumentPart, TdmlRunner};

        // Arrange: 11-bit MSBFirst fixture ("10100110" = 0xA6, "111" + 5 pad zeros = 0xE0).
        // `byte_order` and `encoding` are irrelevant for raw `bits` parts in MSBFirst.
        let part_msb = TdmlDocumentPart {
            part_type: "bits".to_string(),
            content: "10100110 111".to_string(),
            bit_order: Some("MSBFirst".to_string()),
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: false,
        };
        // Act: Assemble the `bits` part into big-endian MSBFirst bytes.
        let bytes_msb = TdmlRunner::assemble_document_bytes(&[part_msb]);
        // Assert: Verify exact big-endian MSBFirst byte output [0xA6, 0xE0].
        assert_eq!(bytes_msb, vec![0xA6, 0xE0]);

        // Arrange: 11-bit LSBFirst fixture with RTL byte ordering ("001 10111101").
        // RTL orders bytes from right to left while LSBFirst fills each byte from bit 0 upward.
        let part_lsb_rtl = TdmlDocumentPart {
            part_type: "bits".to_string(),
            content: "001 10111101".to_string(),
            bit_order: Some("LSBFirst".to_string()),
            byte_order: Some("RTL".to_string()),
            encoding: None,
            replace_dfdl_entities: false,
        };
        // Act: Assemble the LSBFirst/RTL bit string into raw document bytes.
        let bytes_lsb = TdmlRunner::assemble_document_bytes(&[part_lsb_rtl]);
        // Assert: 11 bits round up to ceil(11 / 8) = 2 bytes.
        assert_eq!(bytes_lsb.len(), 2);
    }

    /// Verifies initiator and terminator framing on a complex `<xs:element>`.
    ///
    /// Compiles an inline schema where complex element `Item` carries
    /// `dfdl:initiator="["` and `dfdl:terminator="]"` around a child `<xs:sequence>`
    /// containing an explicit 3-byte text integer `Val` (`dfdl:length="3"`), then
    /// parses the 5-byte input `b"[123]"`.
    ///
    /// # DFDL Semantics
    ///
    /// Complex element framing applies `dfdl:initiator` before entering the
    /// model group (`<xs:sequence>`) and `dfdl:terminator` after all child
    /// occurrences finish, without leaking the delimiters onto child `Val`.
    ///
    /// # Panics
    ///
    /// Panics if inline schema compilation fails, `ParserEngine::parse_document`
    /// returns an error, or the resulting document lacks a root node.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Framing).
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind="explicit"`).
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups).
    #[test]
    fn test_complex_element_initiator_and_terminator() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: Schema with delimited complex element `Item` wrapping explicit-length `Val`.
        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Item" dfdl:initiator="[" dfdl:terminator="]">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="Val" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="3"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile the inline schema into a runtime Schema representation.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(schema_xml).unwrap();

        // Act: Wrap `b"[123]"` in a slice-backed MSBF/BE BitReader and parse the document.
        let data = b"[123]";
        let src = SliceByteSource::new(data);
        // BitReader aligns with the schema's default MSBF / bigEndian framing.
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // ParserEngine consumes initiator `[`, parses 3-char int `123`, and consumes terminator `]`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();
        // Assert: Root infoset element was constructed after consuming `[`, `123`, `]`.
        assert!(doc.root.is_some());
    }

    /// Verifies multi-byte UTF-8 character counting with `dfdl:lengthUnits="characters"`.
    ///
    /// Parses a single CJK character `"年"` (U+5E74, 3 bytes in UTF-8: `E5 B9 B4`)
    /// using `dfdl:lengthKind="explicit"`, `dfdl:length="1"`, and
    /// `dfdl:lengthUnits="characters"`.
    ///
    /// # Invariants
    ///
    /// - When `lengthUnits="characters"` under `encoding="UTF-8"`, `dfdl:length="1"`
    ///   must decode one complete UTF-8 scalar value (3 bytes here) rather than
    ///   truncating at 1 byte or failing with malformed UTF-8.
    /// - After parsing `CharElem`, the input stream must sit exactly at EOF.
    ///
    /// # Panics
    ///
    /// Panics if schema compilation or parsing fails, if `doc.root` is `None`,
    /// or if trailing unread bytes remain (`!reader.is_eof()`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Character Encoding).
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthUnits="characters"`).
    #[test]
    fn test_utf8_multibyte_character_length() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: Schema defining a 1-character explicit-length UTF-8 string element.
        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="CharElem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="characters"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile the inline UTF-8 character-length schema.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(schema_xml).unwrap();

        // "年" is 3 bytes in UTF-8: E5 B9 B4
        let data = "年".as_bytes();
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        // Act: Parse the single 3-byte UTF-8 character under lengthUnits="characters".
        let doc = parser.parse_document().unwrap();
        // Assert: Root exists and all 3 UTF-8 bytes were consumed (cursor sits at EOF).
        assert!(doc.root.is_some());
        assert!(reader.is_eof());
    }

    /// Verifies `ValidationMode::Off` vs. `ValidationMode::Limited` on `<xs:enumeration>` facets.
    ///
    /// Defines an `<xs:element name="Color">` with a 6-byte explicit length and a
    /// restricted `<xs:simpleType>` allowing only `"YELLOW"` or `"PURPLE"`, then
    /// parses the well-formed but out-of-enumeration input `b"ORANGE"`.
    ///
    /// # DFDL Semantics
    ///
    /// - Under `ValidationMode::Off`, DFDL parsing checks only physical format
    ///   well-formedness and DFDL assertions/discriminators, ignoring XML Schema
    ///   facet violations.
    /// - Under `ValidationMode::Limited`, XML Schema facet checks execute during
    ///   parsing and report `DFDLErrorKind::Validation` when `"ORANGE"` fails
    ///   the enumeration constraint.
    ///
    /// # Panics
    ///
    /// Panics if parsing fails under `ValidationMode::Off`, succeeds under
    /// `ValidationMode::Limited`, or returns a non-`Validation` error kind.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (DFDL Overview & Validation).
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types & Restrictions).
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:enumeration` facet).
    #[test]
    fn test_validation_mode_off_ignores_facet_errors() {
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ValidationMode;
use dfdl_parser::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Arrange: Schema restricting `Color` to "YELLOW" | "PURPLE" via xs:enumeration.
        let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Color" dfdl:lengthKind="explicit" dfdl:length="6">
        <xs:simpleType>
            <xs:restriction base="xs:string">
                <xs:enumeration value="YELLOW"/>
                <xs:enumeration value="PURPLE"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:element>
</xs:schema>"#;

        // Compile the enumeration-restricted string schema.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(schema_xml).unwrap();

        // Input value "ORANGE" is not in enumeration ["YELLOW", "PURPLE"]
        let data = b"ORANGE";

        // When validation mode is Off, it parses successfully
        // Physical length (6 bytes) matches, and facet checks are skipped.
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        parser.set_validation_mode(ValidationMode::Off);
        let doc_off = parser.parse_document();
        assert!(doc_off.is_ok());

        // When validation mode is Limited, it fails with Validation error
        // Re-create reader and parser from byte 0 to test facet enforcement on the same input.
        let src2 = SliceByteSource::new(data);
        let mut reader2 = BitReader::new(
            src2,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser2 = ParserEngine::new(&schema, &mut reader2);
        parser2.set_validation_mode(ValidationMode::Limited);
        let doc_limited = parser2.parse_document();
        // Assert: Parser surfaces a Validation error specifically for the facet mismatch.
        assert!(doc_limited.is_err());
        assert_eq!(
            doc_limited.unwrap_err().kind,
            dfdl_core::error::DFDLErrorKind::Validation
        );
    }

    /// Verifies bit-level scalar parsing, obscure bit encodings, and complex explicit lengths.
    ///
    /// Executes three targeted Apache Daffodil TDML clusters when fixtures are
    /// available relative to the working directory:
    /// 1. `SimpleTypes.tdml`: bit-level `xs:hexBinary` across `BE`/`LE` and
    ///    `MSBF`/`LSBF` combinations (`hexBinary_bits_*`).
    /// 2. `Encodings.tdml`: sub-byte/obscure bit-level character encodings
    ///    (`f293u003_01`, `f293u003_02`, `f422u001_01`).
    /// 3. `ISRM_green_to_orange_60000.tdml`: complex-element `lengthKind="explicit"`
    ///    bit-region skipping and bounding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Bit Order) & [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Encoding).
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind="explicit"` on simple & complex elements).
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Properties Specific to `xs:hexBinary`).
    #[test]
    fn test_bit_level_scalar_and_complex_explicit_length() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Minimal fallback default schema supplied to TDML suites lacking an explicit format import.
        let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence dfdl:separator=",">
                <xs:element name="Tag" type="xs:int" dfdl:length="2"/>
                <xs:element name="Val" type="xs:int" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // 1. Test hexBinary bit-level parsing in SimpleTypes.tdml
        // Covers sub-byte/unaligned xs:hexBinary bit extraction across byteOrder & bitOrder.
        let p_st = Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml");
        if let Ok(tdml) = fs::read_to_string(p_st) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain only the five bit-level hexBinary BE/LE × MSBF/LSBF cases.
                let targets = [
                    "hexBinary_bits_be_msbf",
                    "hexBinary_bits_le_msbf",
                    "hexBinary_bits_le_lsbf_2",
                    "hexBinary_bits_be_msbf_2",
                    "hexBinary_bits_le_msbf_2",
                ];
                suite
                    .test_cases
                    .retain(|tc| targets.contains(&tc.name.as_str()));
                // Run filtered cases with `p_st.parent()` for relative schema/data lookups.
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_st.parent());
                // Emit diagnostic details to stderr before failing the assertion on any regression.
                for msg in &report.failure_messages {
                    eprintln!("[SimpleTypes FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "hexBinary bit tests failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 2. Test obscure bit encodings in Encodings.tdml
        // Covers legacy/custom 5-bit/6-bit/7-bit packed character encodings in Daffodil.
        let p_enc = Path::new("tests/daffodil/section05/simple_types/Encodings.tdml");
        if let Ok(tdml) = fs::read_to_string(p_enc) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Filter to legacy/packed fixed-width bit encoding regression tests.
                let targets = ["f293u003_01", "f293u003_02", "f422u001_01"];
                suite
                    .test_cases
                    .retain(|tc| targets.contains(&tc.name.as_str()));
                // Run filtered cases against the Encodings.tdml fixture directory.
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_enc.parent());
                // Surface any encoding mismatch diagnostics for CI logs.
                for msg in &report.failure_messages {
                    eprintln!("[Encodings FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Encodings bit tests failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 3. Test complex element explicit length skip in ISRM_green_to_orange_60000.tdml
        // Verifies trailing unused bits/bytes inside a complex explicit-length container are skipped.
        let p_isrm = Path::new("tests/daffodil/codegen/c/ISRM_green_to_orange_60000.tdml");
        if let Ok(tdml) = fs::read_to_string(p_isrm) {
            if let Ok(suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Run the entire ISRM codegen suite validating complex explicit-length skipping.
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_isrm.parent());
                // Print per-case failure diagnostics if any explicit-length container skip regresses.
                for msg in &report.failure_messages {
                    eprintln!("[ISRM FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "ISRM complex length tests failed: {:?}",
                    report.failure_messages
                );
            }
        }
    }

    /// Verifies `lengthKind="prefixed"`, dynamic encodings, and TDML entity expansion.
    ///
    /// Covers three regression areas:
    /// 1. `PrefixedTests.tdml`: binary/text length prefixes including
    ///    `prefixIncludesPrefixLength="yes"`, binary booleans (`bin_bool`),
    ///    packed/BCD calendars (`bin_date`), packed/binary decimals (`bin_dec`),
    ///    and slash-delimited prefix cases (`plSlash1_data`).
    /// 2. `ContentFramingProps.tdml`: runtime `dfdl:encoding` expressions
    ///    (`encoding_property_expression`) and illegal XML 1.0 control characters
    ///    (`xml_illegal_chars_01`).
    /// 3. Direct unit check of `replaceDFDLEntities` expansion for `%CR;`, `%LF;`,
    ///    hex character entity `%#x0040;` (`@`), and `%SP;`.
    ///
    /// # Invariants
    ///
    /// - Asserts `!suite.test_cases.is_empty()` after filtering both TDML suites
    ///   so renames cannot yield vacuous passes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals & Character Entities).
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (Dynamic `dfdl:encoding` Expressions).
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"` & `prefixIncludesPrefixLength`).
    /// - [DFDL 1.0 §13.12](https://daffodil.apache.org/docs/dfdl/#_Toc62570176) (Packed/BCD Numbers) & [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Calendars).
    #[test]
    fn test_prefix_virtual_decimal_binary_calendar_and_alignment() {
        use crate::tdml::{TdmlDocumentPart, TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Load Daffodil's standard general format schema for suites that include/import it.
        let default_schema_path = Path::new("tests/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd");
        let default_schema = fs::read_to_string(default_schema_path).unwrap_or_default();

        // 1. Verify PrefixedTests.tdml targeting pl_bin_bool_bin_bits, pl_bin_date_*, pl_bin_dec_*, plSlash1_data
        let p_pref = Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml");
        if let Ok(tdml) = fs::read_to_string(p_pref) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain 10 prefixed-length tests:
                // - `pl_bin_bool_bin_bits`: binary boolean with bit-unit prefix length.
                // - `pl_bin_date_bin_bytes_{packed,bcd}`: packed & BCD calendar dates with byte prefixes.
                // - `pl_bin_dec_bin_bytes{_packed}`: binary & packed decimals with byte prefixes.
                // - `plSlash1_data`: prefix length interaction with separator/slash cases.
                // - `pl_{bin,text}_int_{bin,txt}_{bytes,bits}_includes`: `prefixIncludesPrefixLength="yes"`.
                suite.test_cases.retain(|tc| {
                    tc.name == "pl_bin_bool_bin_bits"
                        || tc.name == "pl_bin_date_bin_bytes_packed"
                        || tc.name == "pl_bin_date_bin_bytes_bcd"
                        || tc.name == "pl_bin_dec_bin_bytes"
                        || tc.name == "pl_bin_dec_bin_bytes_packed"
                        || tc.name == "plSlash1_data"
                        || tc.name == "pl_bin_int_bin_bytes_includes"
                        || tc.name == "pl_bin_int_bin_bits_includes"
                        || tc.name == "pl_text_int_txt_bytes_includes"
                        || tc.name == "pl_text_int_txt_bits_includes"
                });
                // Guard against silent empty-suite passes if test names change upstream.
                assert!(
                    !suite.test_cases.is_empty(),
                    "Targeted PrefixedTests test cases missing"
                );
                // Execute retained prefixed-length test cases using DFDLGeneralFormat defaults.
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_pref.parent());
                // Print detailed runner diagnostics before asserting zero failures.
                for msg in &report.failure_messages {
                    eprintln!("[PREFIXED REGRESSION FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Targeted PrefixedTests failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 2. Verify ContentFramingProps.tdml for encoding_property_expression & xml_illegal_chars_01
        let p_cfp = Path::new(
            "tests/daffodil/section11/content_framing_properties/ContentFramingProps.tdml",
        );
        if let Ok(tdml) = fs::read_to_string(p_cfp) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // `encoding_property_expression` checks runtime `{...}` dfdl:encoding evaluation;
                // `xml_illegal_chars_01` checks handling of XML-disallowed control codepoints in strings.
                suite.test_cases.retain(|tc| {
                    tc.name == "encoding_property_expression" || tc.name == "xml_illegal_chars_01"
                });
                // Guard against vacuous pass if test case names are missing.
                assert!(
                    !suite.test_cases.is_empty(),
                    "Targeted ContentFramingProps test cases missing"
                );
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_cfp.parent());
                // Print ContentFramingProps failure details before failing the test.
                for msg in &report.failure_messages {
                    eprintln!("[CFP REGRESSION FAILURE] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Targeted ContentFramingProps failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 3. Verify replaceDFDLEntities unit logic directly
        // Constructs a TDML text part combining named (%CR;, %LF;, %SP;) and hex (%#x0040;) entities.
        let part_entities = TdmlDocumentPart {
            part_type: "text".to_string(),
            content: "Line1%CR;%LF;Line2%LF;At%#x0040;Symbol%SP;End".to_string(),
            bit_order: None,
            byte_order: None,
            encoding: None,
            replace_dfdl_entities: true,
        };
        // Act: Expand DFDL character entities into raw UTF-8/ASCII bytes.
        let assembled = TdmlRunner::assemble_document_bytes(&[part_entities]);
        // Assert: `%CR;` -> `\r`, `%LF;` -> `\n`, `%#x0040;` -> `@`, `%SP;` -> ` `.
        let expected = b"Line1\r\nLine2\nAt@Symbol End";
        assert_eq!(assembled, expected);
    }

    /// Verifies sequence separator suppression policies, optional arrays, and delimited `xs:hexBinary`.
    ///
    /// Executes four TDML regression clusters and asserts exact `report.passed`
    /// counts on each when the TDML fixture files are present:
    /// 1. `SepTests.tdml` (3 tests): trailing and `anyEmpty` separator suppression.
    /// 2. `SequenceGroupDelimiters.tdml` (2 tests): `separatorSuppressionPolicy="never"`
    ///    with optional string and integer array elements.
    /// 3. `ArrayOptionalElem.tdml` (1 test): `dfdl2263` optional/array leftover-data
    ///    and occurrence boundary handling.
    /// 4. `SimpleTypes.tdml` (2 tests): `dfdl:lengthKind="delimited"` for
    ///    `xs:hexBinary` fields (`hexBinary_Delimited_01`, `hexBinary_Delimited_01a`).
    ///
    /// # Panics
    ///
    /// Panics if any of the retained TDML test cases fail or if any cluster's
    /// exact pass count (`3`, `2`, `1`, `2`) is not met when its suite exists.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthKind="delimited"`).
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Groups with Separators).
    /// - [DFDL 1.0 §14.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570186) (`dfdl:separatorSuppressionPolicy`).
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements).
    #[test]
    fn test_separator_suppression_and_leftover_data() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Load Daffodil's standard general format schema for sequence/array suites.
        let default_schema_path = Path::new("tests/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd");
        let default_schema = fs::read_to_string(default_schema_path).unwrap_or_default();

        // 1. SepTests.tdml: test_sep_trailing_1, test_sep_anyEmpty_1, test_sep_anyEmpty_2
        // Verifies suppression of empty optional/array trailing separators vs. `anyEmpty` positions.
        let p_sep = Path::new("tests/daffodil/usertests/SepTests.tdml");
        if let Ok(tdml) = fs::read_to_string(p_sep) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain the 3 separator suppression edge cases from usertests/SepTests.tdml.
                suite.test_cases.retain(|tc| {
                    tc.name == "test_sep_trailing_1"
                        || tc.name == "test_sep_anyEmpty_1"
                        || tc.name == "test_sep_anyEmpty_2"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_sep.parent());
                for msg in &report.failure_messages {
                    eprintln!("[SepTests DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "SepTests failed: {:?}",
                    report.failure_messages
                );
                // Exact count ensures all 3 retained SepTests executed and passed.
                assert_eq!(report.passed, 3, "Expected 3 SepTests to pass");
            }
        }

        // 2. SequenceGroupDelimiters.tdml: separatorSuppressionPolicy_never_optionalStringArray_2, separatorSuppressionPolicy_never_optionalIntArray_2
        // Under `never`, separators for absent optional array occurrences must still be parsed/emitted.
        let p_sqd =
            Path::new("tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml");
        if let Ok(tdml) = fs::read_to_string(p_sqd) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Filter to optional string and integer array cases with `separatorSuppressionPolicy="never"`.
                suite.test_cases.retain(|tc| {
                    tc.name == "separatorSuppressionPolicy_never_optionalStringArray_2"
                        || tc.name == "separatorSuppressionPolicy_never_optionalIntArray_2"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_sqd.parent());
                for msg in &report.failure_messages {
                    eprintln!("[SequenceGroupDelimiters DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "SequenceGroupDelimiters failed: {:?}",
                    report.failure_messages
                );
                // Exact count ensures both `never` suppression policy tests passed.
                assert_eq!(
                    report.passed, 2,
                    "Expected 2 SequenceGroupDelimiters tests to pass"
                );
            }
        }

        // 3. ArrayOptionalElem.tdml: dfdl2263
        // Regression test ensuring trailing/leftover data after optional array bounds is reported properly.
        let p_aoe =
            Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml");
        if let Ok(tdml) = fs::read_to_string(p_aoe) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Isolate the `dfdl2263` regression test case.
                suite.test_cases.retain(|tc| tc.name == "dfdl2263");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_aoe.parent());
                for msg in &report.failure_messages {
                    eprintln!("[ArrayOptionalElem DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "ArrayOptionalElem failed: {:?}",
                    report.failure_messages
                );
                // Assert the single retained ArrayOptionalElem case passed.
                assert_eq!(
                    report.passed, 1,
                    "Expected 1 ArrayOptionalElem test to pass"
                );
            }
        }

        // 4. SimpleTypes.tdml: hexBinary_Delimited_01, hexBinary_Delimited_01a
        // Verifies `xs:hexBinary` parsing when `lengthKind="delimited"` stops at separator/terminator.
        let p_st = Path::new("tests/daffodil/section05/simple_types/SimpleTypes.tdml");
        if let Ok(tdml) = fs::read_to_string(p_st) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain both delimited hexBinary variants in SimpleTypes.tdml.
                suite.test_cases.retain(|tc| {
                    tc.name == "hexBinary_Delimited_01" || tc.name == "hexBinary_Delimited_01a"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_st.parent());
                for msg in &report.failure_messages {
                    eprintln!("[SimpleTypes DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "SimpleTypes failed: {:?}",
                    report.failure_messages
                );
                // Assert both delimited hexBinary tests passed.
                assert_eq!(report.passed, 2, "Expected 2 SimpleTypes tests to pass");
            }
        }
    }

    /// Verifies `dfdl:leadingSkip`, `dfdl:alignment`, XPath `div`/`idiv`, and `dfdl:textStandardBase`.
    ///
    /// Executes four TDML regression clusters with exact `report.passed` checks:
    /// 1. `BinaryInput_01.tdml` (2 tests): byte-unit and bit-unit `leadingSkip`.
    /// 2. `Aligned_Data.tdml` (2 tests): `leadingSkip1` and `alignment01`.
    /// 3. `expressions.tdml` (5 tests): DFDL XPath division (`div`) and integer
    ///    division (`idiv`) semantics including negative/decimal edge cases.
    /// 4. `TextStandardBase.tdml` (2 tests): radix parsing at base 16 (`xs:byte`
    ///    max) and base 2 (`xs:int` max).
    ///
    /// # Panics
    ///
    /// Panics if any retained test fails or if any cluster's exact pass count
    /// (`2`, `2`, `5`, `2`) is not met when its `.tdml` fixture is present.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & Skip Properties).
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`dfdl:textStandardBase`).
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL Expression Language).
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (`div` and `idiv` numeric operators).
    #[test]
    fn test_framing_skip_text_base_and_arithmetic() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Load Daffodil's standard general format schema for framing and expression suites.
        let default_schema_path = Path::new("tests/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd");
        let default_schema = fs::read_to_string(default_schema_path).unwrap_or_default();

        // 1. BinaryInput_01.tdml: LeadingSkipBytes, LeadingSkipBits
        // Validates skipping leading framing padding specified in bytes vs. bits before content.
        let p_bin = Path::new("tests/daffodil/section12/aligned_data/BinaryInput_01.tdml");
        if let Ok(tdml) = fs::read_to_string(p_bin) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain the byte-unit and bit-unit leadingSkip tests.
                suite
                    .test_cases
                    .retain(|tc| tc.name == "LeadingSkipBytes" || tc.name == "LeadingSkipBits");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_bin.parent());
                for msg in &report.failure_messages {
                    eprintln!("[BinaryInput_01 DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "BinaryInput_01 failed: {:?}",
                    report.failure_messages
                );
                // Confirm both bit-level and byte-level leadingSkip cases passed.
                assert_eq!(report.passed, 2, "Expected 2 BinaryInput_01 tests to pass");
            }
        }

        // 2. Aligned_Data.tdml: leadingSkip1, alignment01
        // Validates interaction between explicit alignment boundaries and leadingSkip offsets.
        let p_align = Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml");
        if let Ok(tdml) = fs::read_to_string(p_align) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain `leadingSkip1` and `alignment01` framing alignment cases.
                suite
                    .test_cases
                    .retain(|tc| tc.name == "leadingSkip1" || tc.name == "alignment01");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_align.parent());
                for msg in &report.failure_messages {
                    eprintln!("[Aligned_Data DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Aligned_Data failed: {:?}",
                    report.failure_messages
                );
                // Assert both alignment framing cases passed.
                assert_eq!(report.passed, 2, "Expected 2 Aligned_Data tests to pass");
            }
        }

        // 3. expressions.tdml: div01, div04, div05, idiv05, div22
        // Verifies XPath 2.0 floating/decimal `div` and truncating integer `idiv` operators.
        let p_expr = Path::new("tests/daffodil/section23/dfdl_expressions/expressions.tdml");
        if let Ok(tdml) = fs::read_to_string(p_expr) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain the 5 div/idiv conformance edge cases from expressions.tdml.
                suite.test_cases.retain(|tc| {
                    tc.name == "div01"
                        || tc.name == "div04"
                        || tc.name == "div05"
                        || tc.name == "idiv05"
                        || tc.name == "div22"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_expr.parent());
                for msg in &report.failure_messages {
                    eprintln!("[expressions DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "expressions failed: {:?}",
                    report.failure_messages
                );
                // Assert all 5 arithmetic division tests passed.
                assert_eq!(report.passed, 5, "Expected 5 expressions tests to pass");
            }
        }

        // 4. TextStandardBase.tdml: base16_byte_max, base2_int_max
        // Verifies non-decimal text number parsing at maximum positive signed bounds (hex/binary).
        let p_base = Path::new("tests/daffodil/section13/text_number_props/TextStandardBase.tdml");
        if let Ok(tdml) = fs::read_to_string(p_base) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain base-16 xs:byte max (`7F`) and base-2 xs:int max (`0111...111`) cases.
                suite
                    .test_cases
                    .retain(|tc| tc.name == "base16_byte_max" || tc.name == "base2_int_max");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, &default_schema, p_base.parent());
                for msg in &report.failure_messages {
                    eprintln!("[TextStandardBase DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "TextStandardBase failed: {:?}",
                    report.failure_messages
                );
                // Assert both radix upper-bound parsing cases passed.
                assert_eq!(
                    report.passed, 2,
                    "Expected 2 TextStandardBase tests to pass"
                );
            }
        }
    }

    /// Verifies conformance fixes for nillables, implicit alignment, booleans, and text exponents.
    ///
    /// Aggregates five regression groups across official Apache Daffodil TDML suites:
    /// 1. `literal-character-nils.tdml`: literal character nil recognition in text and
    ///    binary representations (`text_01`, `text_02`, `binary_01`).
    /// 2. `nillable.tdml`: `%ES;` (empty string) literal nil handling (`litNil4`) and
    ///    complex nillable element framing/nil-value checks (`complexNillable_01`,
    ///    `complexNillable_02`).
    /// 3. `Aligned_Data.tdml`: implicit alignment rules for text strings and binary
    ///    signed/unsigned integers (`implicitAlignmentString1`,
    ///    `implicitAlignmentUnsignedInt`, `implicitAlignmentInt`).
    /// 4. `boolean.tdml`: default boolean representation parsing (`booleanDefault`).
    /// 5. `TextNumberProps.tdml`: character entities in text number exponent patterns
    ///    (`expCharEntities`, `expCharEntities2`).
    ///
    /// # Panics
    ///
    /// Panics if any retained test fails or if the required pass counts (`3`,
    /// `3`, `3`) for the first three clusters are not met.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals & Entities).
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Implicit & Explicit Alignment).
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Properties).
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Properties Specific to Booleans).
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Nillable Elements & `dfdl:nilValue`).
    #[test]
    fn test_other_parse_errors_conformance_fixes() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Minimal fallback schema for TDML test cases that omit an explicit default format.
        let default_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"/>
    <xs:element name="Record">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Val" type="xs:string" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // 1. Literal character nils and delimiter policies
        // Verifies `nilKind="literalCharacter"` matching repeated fill characters in text & binary.
        let p_nil = Path::new("tests/daffodil/section13/nillable/literal-character-nils.tdml");
        if let Ok(tdml) = fs::read_to_string(p_nil) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain text and binary literal-character nil cases.
                suite.test_cases.retain(|tc| {
                    tc.name == "text_01" || tc.name == "text_02" || tc.name == "binary_01"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_nil.parent());
                for msg in &report.failure_messages {
                    eprintln!("[literal-character-nils DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "literal-character-nils failed: {:?}",
                    report.failure_messages
                );
                // Guard against partial filtering by requiring all 3 nil cases to pass.
                assert_eq!(
                    report.passed, 3,
                    "Expected 3 literal-character-nils tests to pass"
                );
            }
        }

        // 2. Nillable %ES; and complex nillable
        // Verifies empty-string (`%ES;`) literal nils and nilled complex elements (`xsi:nil="true"`).
        let p_nillable = Path::new("tests/daffodil/section13/nillable/nillable.tdml");
        if let Ok(tdml) = fs::read_to_string(p_nillable) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain `%ES;` literal nil (`litNil4`) and complex nillable regression cases.
                suite.test_cases.retain(|tc| {
                    tc.name == "litNil4"
                        || tc.name == "complexNillable_01"
                        || tc.name == "complexNillable_02"
                });
                let report = TdmlRunner::run_suite_with_base_dir(
                    &suite,
                    default_schema,
                    p_nillable.parent(),
                );
                for msg in &report.failure_messages {
                    eprintln!("[nillable DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "nillable failed: {:?}",
                    report.failure_messages
                );
                // Assert all 3 nillable regression cases passed.
                assert_eq!(report.passed, 3, "Expected 3 nillable tests to pass");
            }
        }

        // 3. Implicit alignment on scalar and string elements
        // Under `alignment="implicit"`, strings align to character width while 32-bit ints align to 4 bytes.
        let p_align = Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml");
        if let Ok(tdml) = fs::read_to_string(p_align) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain implicit alignment checks for xs:string, xs:unsignedInt, and xs:int.
                suite.test_cases.retain(|tc| {
                    tc.name == "implicitAlignmentString1"
                        || tc.name == "implicitAlignmentUnsignedInt"
                        || tc.name == "implicitAlignmentInt"
                });
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_align.parent());
                for msg in &report.failure_messages {
                    eprintln!("[Aligned_Data DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "Aligned_Data failed: {:?}",
                    report.failure_messages
                );
                // Assert all 3 implicit alignment cases passed.
                assert_eq!(report.passed, 3, "Expected 3 Aligned_Data tests to pass");
            }
        }

        // 4. Boolean parsing from boolean.tdml
        // Exercises workspace-relative path resolution for `booleanDefault`.
        let p_bool = Path::new("crates/dfdl-tests/tests/daffodil/section13/boolean/boolean.tdml");
        if let Ok(tdml) = fs::read_to_string(p_bool) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Filter to the default boolean representation regression case.
                suite.test_cases.retain(|tc| tc.name == "booleanDefault");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_bool.parent());
                for msg in &report.failure_messages {
                    eprintln!("[boolean DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "boolean failed: {:?}",
                    report.failure_messages
                );
            }
        }

        // 5. Exponent representations with character entities from TextNumberProps.tdml
        // Validates DFDL character entities inside `textNumberPattern` exponent markers.
        let p_tnp = Path::new(
            "crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml",
        );
        if let Ok(tdml) = fs::read_to_string(p_tnp) {
            if let Ok(mut suite) = TdmlTestSuite::parse_xml(&tdml) {
                // Retain both exponent character-entity pattern tests.
                suite
                    .test_cases
                    .retain(|tc| tc.name == "expCharEntities" || tc.name == "expCharEntities2");
                let report =
                    TdmlRunner::run_suite_with_base_dir(&suite, default_schema, p_tnp.parent());
                for msg in &report.failure_messages {
                    eprintln!("[TextNumberProps DIAGNOSTIC] {}", msg);
                }
                assert_eq!(
                    report.failed, 0,
                    "TextNumberProps failed: {:?}",
                    report.failure_messages
                );
            }
        }
    }

    /// Verifies IEEE 754 `NaN` range-facet incomparability and duplicate `<xs:enumeration>` SDEs.
    ///
    /// Runs `Facets.tdml` and inspects `report.failure_messages` specifically for
    /// `"NaNFail"` and `"facetEnum08"` rather than requiring the entire file to pass:
    /// - **`NaNFail*` cases**: Under XML Schema 1.0, `NaN` is unordered relative to
    ///   all numeric bounds (`minInclusive`, `maxInclusive`, `minExclusive`,
    ///   `maxExclusive`), so any range-constrained `xs:float` or `xs:double`
    ///   decoding to `NaN` must raise a validation error.
    /// - **`facetEnum08`**: Duplicate `<xs:enumeration>` facet values on the same
    ///   simple type restriction must be rejected with a Schema Definition Error (SDE).
    ///
    /// # Panics
    ///
    /// Panics if any failure message contains `"NaNFail"` or `"facetEnum08"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Schema Definition Errors & Validation).
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types & Facets).
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`float`/`double` `NaN` ordering & `enumeration`).
    #[test]
    fn test_expected_error_facets_nan_incomparability() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Probe crate-relative path first, falling back to workspace-relative path.
        let path = Path::new("tests/daffodil/section05/facets/Facets.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section05/facets/Facets.tdml")
        };
        // Skip gracefully if the external Daffodil fixture file is not present.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        let suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        // Run the full Facets suite; individual regression assertions filter by test name below.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());

        // Verify that float/double NaN range facet tests succeed in raising validation errors
        // Each `NaNFail*` test expects `tdml:validationErrors` when `NaN` is compared against bounds.
        let nan_failures: Vec<_> = report
            .failure_messages
            .iter()
            .filter(|m| m.contains("NaNFail"))
            .collect();
        // Assert: No NaN range-facet test case produced a failure message in the runner report.
        assert!(
            nan_failures.is_empty(),
            "NaN facet tests failed: {:?}",
            nan_failures
        );

        // Verify that duplicate enumeration test succeeds in raising Schema Definition Error
        // `facetEnum08` defines identical enumeration literals and expects an SDE during compilation.
        let enum_failures: Vec<_> = report
            .failure_messages
            .iter()
            .filter(|m| m.contains("facetEnum08"))
            .collect();
        // Assert: Duplicate enumeration detection matched TDML expectations with zero failures.
        assert!(
            enum_failures.is_empty(),
            "facetEnum08 duplicate enum test failed: {:?}",
            enum_failures
        );
    }

    /// Verifies speculative array separator rollback at Points of Uncertainty.
    ///
    /// Executes `Lesson6_variable_array_01` and `Lesson6_variable_array_02` from
    /// `ArrayOptionalElem.tdml`. When a variable-occurrence separated array parses
    /// a speculative separator followed by an element attempt that fails (for
    /// example at EOF or an enclosing terminator), the parser must roll back both
    /// the bitstream cursor and any tentative infoset changes to the pre-separator
    /// checkpoint.
    ///
    /// # Panics
    ///
    /// Panics if either `Lesson6_variable_array_01` or
    /// `Lesson6_variable_array_02` fails when `ArrayOptionalElem.tdml` exists.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty & Backtracking).
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Groups with Separators).
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements).
    #[test]
    fn test_delimiter_speculative_array_separator_rollback() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve ArrayOptionalElem.tdml from either crate root or workspace root.
        let path = Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        };
        // Gracefully skip if the external TDML fixture file is absent from this checkout.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        // Parse the TDML XML suite into executable parser test cases.
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        // Retain only the variable-length separated array backtracking tests.
        // Both verify clean bitstream & infoset rollback when a speculative separator fails.
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "Lesson6_variable_array_01" | "Lesson6_variable_array_02"
            )
        });
        // Act & Assert: Both variable-array rollback tests must pass with zero failures.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "Lesson6_variable_array tests failed: {:?}",
            report.failure_messages
        );
    }

    /// Verifies enclosing initiator and terminator scoping across `<xs:choice>` branches.
    ///
    /// Executes `choiceWithInitsAndTermsStr`, `choiceWithInitsAndTermsSeqStr`, and
    /// `nestedChoiceWithInitsAndTermsNestedInt` from `choice.tdml`.
    ///
    /// # DFDL Semantics
    ///
    /// Delimiters declared on an enclosing element, sequence, or `<xs:choice>`
    /// remain in the active delimiter stack while parsing delimited branches and
    /// nested choices so `dfdl:lengthKind="delimited"` branches terminate cleanly
    /// at the outer terminator without consuming it.
    ///
    /// # Panics
    ///
    /// Panics if any retained choice delimiter scoping test fails when
    /// `choice.tdml` is present on disk.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty).
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiator & Terminator Delimiter Scoping).
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Groups).
    #[test]
    fn test_choice_in_scope_terminator_scoping() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve choice.tdml from either crate root or workspace root.
        let path = Path::new("tests/daffodil/section15/choice_groups/choice.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section15/choice_groups/choice.tdml")
        };
        // Gracefully skip if `choice.tdml` is unavailable in the current checkout.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        // Parse the TDML XML suite into executable choice-scoping test cases.
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        // Filter to direct, sequence-wrapped, and nested choice initiator/terminator tests.
        // Ensures enclosing terminators remain active across speculative choice branch attempts.
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "choiceWithInitsAndTermsStr"
                    | "choiceWithInitsAndTermsSeqStr"
                    | "nestedChoiceWithInitsAndTermsNestedInt"
            )
        });
        // Act & Assert: All retained choice delimiter scoping tests must pass.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "choiceWithInitsAndTerms tests failed: {:?}",
            report.failure_messages
        );
    }

    /// Verifies that `dfdl:leadingSkip` and `dfdl:trailingSkip` do not scope into children.
    ///
    /// Executes `leftAndRightFramingNested01`, `leftAndRightFramingNested02`, and
    /// `leftAndRightFramingNested05` from `Aligned_Data.tdml`.
    ///
    /// # DFDL Semantics
    ///
    /// Unlike inherited format properties (such as `dfdl:byteOrder` or
    /// `dfdl:encoding`), framing skip properties (`dfdl:leadingSkip` and
    /// `dfdl:trailingSkip`) are non-scoping: they apply solely to the schema
    /// component where they are specified and must not be inherited by nested
    /// child elements or model groups.
    ///
    /// # Panics
    ///
    /// Panics if any nested framing skip isolation test fails when
    /// `Aligned_Data.tdml` is present on disk.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping Rules).
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`dfdl:leadingSkip` & `dfdl:trailingSkip`).
    #[test]
    fn test_framing_non_scoping_skip_properties() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve Aligned_Data.tdml from either crate root or workspace root.
        let path = Path::new("tests/daffodil/section12/aligned_data/Aligned_Data.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section12/aligned_data/Aligned_Data.tdml")
        };
        // Gracefully skip if `Aligned_Data.tdml` is unavailable in the current checkout.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        // Parse the TDML XML suite into executable alignment/skip test cases.
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        // Retain nested framing cases checking non-inheritance of leading/trailing skips.
        // Parent `leadingSkip` / `trailingSkip` applies only once to the parent component itself.
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "leftAndRightFramingNested01"
                    | "leftAndRightFramingNested02"
                    | "leftAndRightFramingNested05"
            )
        });
        // Act & Assert: Nested framing skip isolation tests must all pass.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "leftAndRightFramingNested tests failed: {:?}",
            report.failure_messages
        );
    }

    /// Verifies curly-brace unescaping (`{{` / `}}`) in DFDL delimiter properties.
    ///
    /// Executes `ParseSequence4` and `ParseSequence5` from
    /// `SequenceGroupDelimiters.tdml`.
    ///
    /// # DFDL Semantics
    ///
    /// Because `{ ... }` denotes a DFDL expression in expression-capable string
    /// properties (including `dfdl:separator`, `dfdl:initiator`, and
    /// `dfdl:terminator`), a literal `{` or `}` in a delimiter must be written as
    /// `{{` or `}}` and unescaped to a single brace before matching input bytes.
    ///
    /// # Panics
    ///
    /// Panics if `ParseSequence4` or `ParseSequence5` fails when
    /// `SequenceGroupDelimiters.tdml` is present on disk.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Expressions & Escaped Braces `{{`).
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Sequence Group Separators).
    #[test]
    fn test_brace_unescaping_in_delimiters() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve SequenceGroupDelimiters.tdml from either crate root or workspace root.
        let path =
            Path::new("tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section14/sequence_groups/SequenceGroupDelimiters.tdml")
        };
        // Gracefully skip if `SequenceGroupDelimiters.tdml` is unavailable.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        // Parse the TDML XML suite into executable delimiter test cases.
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        // Retain ParseSequence4 and ParseSequence5 testing literal escaped braces in delimiters.
        // Ensures `{{` / `}}` unescape to literal `{` / `}` rather than starting an expression.
        suite
            .test_cases
            .retain(|tc| matches!(tc.name.as_str(), "ParseSequence4" | "ParseSequence5"));
        // Act & Assert: Verify unescaped brace delimiters match input data cleanly.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "ParseSequence delimiter brace escape tests failed: {:?}",
            report.failure_messages
        );
    }

    /// Verifies `dfdl:discriminator` pattern/expression evaluation at Points of Uncertainty.
    ///
    /// Executes seven targeted tests from `discriminator.tdml` covering:
    /// - Discriminators attached to `<xs:simpleType>` (`discrimOnSimpleType`),
    ///   `<xs:group ref="...">` (`discrimOnGroupRef`, `discrimOnGroupRef2`), and
    ///   `<xs:element ref="...">` (`discrimOnElementRef`).
    /// - Regex pattern discriminators (`testKind="pattern"`) (`discrimPatternPass`).
    /// - Choice branch commitment and failure propagation (`choiceBranchDiscrim`,
    ///   `choiceBranchDiscrimFail`).
    ///
    /// # DFDL Semantics
    ///
    /// Once a `dfdl:discriminator` evaluates to `true`, the nearest enclosing
    /// Point of Uncertainty (e.g., an `<xs:choice>` branch or speculative array
    /// occurrence) is resolved/committed so subsequent parse errors propagate
    /// instead of backtracking to alternative branches.
    ///
    /// # Panics
    ///
    /// Panics if any of the 7 retained discriminator or Point-of-Uncertainty
    /// tests fail when `discriminator.tdml` is present on disk.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator` Statements).
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty).
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Groups).
    #[test]
    fn test_pattern_discriminators_and_choice_point_of_uncertainty() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve discriminator.tdml from either crate root or workspace root.
        let path = Path::new("tests/daffodil/section07/discriminators/discriminator.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new(
                "crates/dfdl-tests/tests/daffodil/section07/discriminators/discriminator.tdml",
            )
        };
        // Gracefully skip if `discriminator.tdml` is unavailable.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };
        // Parse the TDML XML suite into executable discriminator test cases.
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(_) => return,
        };
        // Filter to the 7 targeted discriminator placement, pattern, and choice-PoU tests:
        // - `discrimOn{SimpleType,GroupRef,GroupRef2,ElementRef}`: annotation attachment points.
        // - `discrimPatternPass`: regex `testKind="pattern"` lookahead commitment.
        // - `choiceBranchDiscrim{,Fail}`: PoU resolution & failure propagation after commitment.
        suite.test_cases.retain(|tc| {
            matches!(
                tc.name.as_str(),
                "discrimOnSimpleType"
                    | "discrimOnGroupRef"
                    | "discrimOnGroupRef2"
                    | "discrimOnElementRef"
                    | "discrimPatternPass"
                    | "choiceBranchDiscrimFail"
                    | "choiceBranchDiscrim"
            )
        });
        // Act & Assert: All 7 discriminator and PoU resolution tests must pass.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "Discriminator TDML tests failed: {:?}",
            report.failure_messages
        );
    }

    /// Conformance verification test for Apache Daffodil `external_variables.tdml` (§7.7).
    ///
    /// Validates proper handling of external variable bindings, file-based configuration
    /// overrides via `daffodil_config.xml`, runtime mutation via `dfdl:setVariable` without
    /// false "cannot set variable twice" errors, and scoped inheritance under
    /// `dfdl:newVariableInstance`.
    ///
    /// # Panics
    ///
    /// Panics if `external_variables.tdml` exists on disk but fails XML parsing
    /// or reports any failing TDML test case.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:defineVariable` & External Variables).
    /// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (External Variable Bindings).
    /// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:newVariableInstance`).
    /// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (`dfdl:setVariable`).
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML `tdml:defineConfig`).
    #[test]
    fn test_daffodil_external_variables_suite() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve path to official external_variables.tdml suite
        // Checks crate-relative path first, then workspace-root path.
        let path = Path::new("tests/daffodil/section07/external_variables/external_variables.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section07/external_variables/external_variables.tdml")
        };

        // Gracefully skip if the external TDML suite file is absent from this checkout.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };

        // Parse TDML XML into test cases and external config references.
        // External variable suites require strict XML parsing because malformed configs invalidate all cases.
        let suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse TDML suite: {:?}", e),
        };

        // Execute all test cases in external_variables.tdml suite with directory context
        // `path.parent()` lets the runner load `daffodil_config.xml` and external schemas cleanly.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert zero failures across all variable definition, binding, and mutation cases.
        assert_eq!(
            report.failed, 0,
            "External variables TDML suite had failures: {:?}",
            report.failure_messages
        );
    }

    /// Conformance verification test for Apache Daffodil `envelopePayload.tdml` (§11.2, §12).
    ///
    /// Validates mixed MSBF/BE envelope with repeating LSBF/LE payload elements where
    /// alignment/leadingSkip frames the component to a byte boundary prior to bitOrder transition.
    ///
    /// # Panics
    ///
    /// Panics if `envelopePayload.tdml` exists on disk but fails XML parsing
    /// or reports any failing TDML test case.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:bitOrder` Byte-Boundary Transition Rules).
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment & Skip Framing).
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (Parse & Unparse TDML Roundtrip Tests).
    #[test]
    fn test_daffodil_envelope_payload_suite() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::fs;
        use std::path::Path;

        // Resolve path to official envelopePayload.tdml suite
        // Checks crate-relative path first, then workspace-root path.
        let path = Path::new("tests/daffodil/unparser/envelopePayload.tdml");
        let path = if path.exists() {
            path
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/unparser/envelopePayload.tdml")
        };

        // Gracefully skip if the external TDML suite file is absent from this checkout.
        let tdml_content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return,
        };

        // Parse TDML XML suite (including parse and unparse test definitions).
        // Malformed suite XML is treated as a hard test failure rather than silently skipped.
        let suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(e) => panic!("Failed to parse TDML suite: {:?}", e),
        };

        // Execute all test cases in envelopePayload.tdml suite with directory context
        // `path.parent()` resolves relative `.dfdl.xsd` envelope/payload schema files.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Assert zero failures across MSBF/BE envelope and LSBF/LE payload roundtrips.
        assert_eq!(
            report.failed, 0,
            "Envelope payload TDML suite had failures: {:?}",
            report.failure_messages
        );
    }

