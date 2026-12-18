//! Legacy conformance cluster tests and targeted Daffodil TDML regressions.
//!
//! This module preserves the original grouped conformance tests and focused
//! Apache Daffodil TDML regression cases within `conformance_clusters`. It
//! bridges two styles of verification:
//!
//! 1. **Inline synthetic schema and bitstream tests** (`test_unsupported_types_and_formatters_cluster`
//!    and `test_other_parse_errors_cluster`) that compile compact DFDL schemas
//!    via `dfdl_schema::SchemaCompiler` and drive `dfdl_core::kernel::ParserEngine`
//!    over `BitReader<SliceByteSource>` to check infoset values directly.
//! 2. **Targeted TDML regressions** (`test_debug_text_boolean_ignore_case` through
//!    `test_pua_infoset_chars`) that parse official Daffodil `.tdml` suites via
//!    `TdmlTestSuite::parse_xml`, retain specific named cases, and execute them
//!    through `TdmlRunner::run_suite_with_base_dir`.
//!
//! # Path Resolution Convention
//!
//! Most TDML tests in this module probe `tests/daffodil/...` first (matching
//! `cargo test -p dfdl-tests` invoked from the crate directory) and fall back to
//! `crates/dfdl-tests/tests/daffodil/...` (matching workspace-root invocations).
//! `test_debug_text_boolean_ignore_case` uses the crate-relative path directly.
//!
//! # Test Inventory
//!
//! - **Inline parser & codec clusters**:
//!   - `test_unsupported_types_and_formatters_cluster`: IBM 4690 packed decimal codec +
//!     schema element, ICU text number center padding, custom NaN/Inf, and calendar dates.
//!   - `test_other_parse_errors_cluster`: custom exponents, multi-token booleans,
//!     ICU `*<pad>` subpatterns, `%LS;`/`%NEL;`/`%VT;`/`%#65;` separators, and empty `parsed` arrays.
//! - **TDML regressions**:
//!   - `test_debug_text_boolean_ignore_case`: `Boolean.tdml` case-insensitive boolean tokens.
//!   - `test_array_expressions_regression`: `ArrayOptionalElem.tdml` indexed path predicates.
//!   - `test_byte_entities_delimiters_regression`: `Entities.tdml` control/byte entity delimiters.
//!   - `test_text_number_pattern_affixes_regression`: `TextNumberProps.tdml` quoting/padding/zero-rep.
//!   - `test_ibm_format_and_multi_encoding`: `namespaces.tdml` IBM format & UTF-16 schemas.
//!   - `test_cluster1_and_cluster4_namespaces`: full `namespaces.tdml` diagnostic sweep.
//!   - `test_namespaces_qnames_expression_prefix_scoping`: annotation-local QName prefix binding.
//!   - `test_ock_implicit_24`: `ockImplicit.tdml` implicit occurrence bounds and separators.
//!   - `test_nul_pad_2`: `NulChars.tdml` sparse NUL-separated elements (`treatAsAbsent` + `anyEmpty`).
//!   - `test_general_format_04`: `includeImport.tdml` imported `dfdl:GeneralFormat` resolution.
//!   - `test_nested_prefixed_length`: `PrefixedTests.tdml` nested `lengthKind="prefixed"` (`xfail`).
//!   - `test_pua_infoset_chars`: Unicode PUA C0 control character unparsing (direct and `_ffb`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — DFDL Schema types and namespaces
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) — Syntax, namespaces, and DFDL string entities
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — `lengthKind` properties
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text number properties and ICU patterns
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary number representations
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequences and separator delimiters
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind` array parsing semantics
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — Test Data Markup Language runner format

use super::*;

    /// Tests packed decimal codecs, text number formatting, special floats, calendars,
    /// and IBM 4690 binary elements across five sub-scenarios.
    ///
    /// # Scenarios Covered
    ///
    /// 1. **IBM 4690 packed decimal codec roundtrip**: Exercises `encode_ibm4690_packed`
    ///    and `decode_ibm4690_packed` across zero, positive, negative, and 7-digit `i64` values.
    /// 2. **ICU text number patterns and center padding**: Parses a 15-byte fixed-length
    ///    `xs:decimal` using custom decimal (`^`), grouping (`:`), currency affix (`'$'`),
    ///    and `*` center padding trimmed via `dfdl:textTrimKind="padChar"`.
    /// 3. **Custom floating-point NaN and Infinity tokens**: Parses explicit-length
    ///    `xs:float` and `xs:double` elements with `textStandardNaNRep="notanumber"` and
    ///    `textStandardInfinityRep="forever"`.
    /// 4. **Calendar pattern with literal text and center padding**: Parses a 31-byte
    ///    `xs:date` formatted with `'Today is 'MMMM d, yyyy` and `.` padding.
    /// 5. **Schema-driven IBM 4690 packed decimal element**: Parses a 2-byte binary
    ///    `xs:int` element (`[0xF1, 0x23]`) with `dfdl:binaryNumberRep="ibm4690Packed"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) — `lengthKind="explicit"`
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) — Text justification and `padChar` trimming
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — `textNumberPattern`, `textStandardNaNRep`, `textStandardInfinityRep`
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — `binaryNumberRep="ibm4690Packed"`
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) — `calendarPattern` and `textCalendarJustification`
    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_unsupported_types_and_formatters_cluster() {
        // Import infoset, bitstream, parser engine, and schema compiler types locally.
        use dfdl_core::infoset::tree::InfosetNode;
        use dfdl_core::infoset::{state::ElementState, DfdlValue};
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // 1. IBM 4690 Packed Decimal roundtrip codec across multiple values
        // Covers zero, single-digit, multi-digit, negative, and 7-digit signed values.
        // IBM 4690 packed decimal packs BCD digits into nibbles with a sign/filler nibble
        // convention distinct from standard mainframe packed decimal (0xD negative sign).
        for val in [
            0i64, 5, 42, 123, 9999, -7, -42, -123, -9999, 1234567, -1234567,
        ] {
            // Encode integer to big-endian IBM 4690 packed nibbles and decode back.
            let encoded = dfdl_core::util::encode_ibm4690_packed(val);
            let decoded = dfdl_core::util::decode_ibm4690_packed(&encoded)
                .expect("Failed to decode IBM 4690 packed");
            // Assert lossless roundtrip across sign and magnitude boundaries.
            assert_eq!(
                decoded, val,
                "IBM 4690 codec roundtrip mismatch for {}",
                val
            );
        }

        // 2. Text number patterns, affixes, padding and separators
        // Schema declares a 15-byte explicit xs:decimal with center '*' padding and custom separators:
        // - `textNumberPattern`: `'$'#,##0.00;('$'#,##0.00)` specifies literal '$' prefix and 2 fraction digits.
        // - `textStandardDecimalSeparator="^"` and `textStandardGroupingSeparator=":"` override ICU defaults.
        // - `textTrimKind="padChar"` + `textNumberJustification="center"` strips symmetric '*' padding.
        let num_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Dec" type="xs:decimal" dfdl:lengthKind="explicit" dfdl:length="15"
                    dfdl:textNumberPattern="'$'#,##0.00;('$'#,##0.00)"
                    dfdl:textStandardDecimalSeparator="^"
                    dfdl:textStandardGroupingSeparator=":"
                    dfdl:textNumberPadCharacter="*"
                    dfdl:textNumberJustification="center"
                    dfdl:textTrimKind="padChar"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile schema and parse 15-byte payload: 3 leading '*', "$1:234^56", 3 trailing '*'.
        let compiler = SchemaCompiler::new();
        let schema = compiler
            .compile_str(num_xsd)
            .expect("Failed to compile num_xsd");

        // Feed 15-byte UTF-8 input through an MSB-first, big-endian BitReader into ParserEngine.
        // Byte layout: "***" (3 pad bytes) + "$1:234^56" (9 value bytes) + "***" (3 pad bytes).
        let data = b"***$1:234^56***";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser
            .parse_document()
            .expect("Failed to parse positive decimal");
        // Verify padding, '$' prefix, ':' grouping, and '^' decimal normalize to "1234.56".
        let root = doc.root.as_ref().unwrap();
        let InfosetNode::Element(ref el) = root.children.first().unwrap();
        assert_eq!(
            el.state,
            ElementState::Value(DfdlValue::Decimal(String::from("1234.56")))
        );

        // 3. Custom NaN and Infinity representations
        // Schema overrides default NaN/Inf tokens on element level:
        // - NaNVal (xs:float, 10 bytes) expects "notanumber"
        // - InfVal (xs:double, 7 bytes) expects "forever"
        let float_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="NaNVal" type="xs:float" dfdl:lengthKind="explicit" dfdl:length="10"
                    dfdl:textStandardNaNRep="notanumber"/>
                <xs:element name="InfVal" type="xs:double" dfdl:lengthKind="explicit" dfdl:length="7"
                    dfdl:textStandardInfinityRep="forever"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile float schema and parse concatenated "notanumber" + "forever" (17 bytes total).
        // Explicit lengths (10 + 7) partition the stream without delimiters or whitespace.
        let schema_flt = compiler
            .compile_str(float_xsd)
            .expect("Failed to compile float_xsd");
        // Wrap raw ASCII bytes in a SliceByteSource and MSB-first big-endian BitReader.
        let data_flt = b"notanumberforever";
        let src_flt = SliceByteSource::new(data_flt);
        let mut reader_flt = BitReader::new(
            src_flt,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run ParserEngine over the 2-element sequence.
        let mut parser_flt = ParserEngine::new(&schema_flt, &mut reader_flt);
        let doc_flt = parser_flt
            .parse_document()
            .expect("Failed to parse float document");
        // Assert first child yields IEEE 754 NaN (checked via is_nan since NaN != NaN) and second yields +Inf.
        let root_flt = doc_flt.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_nan) = root_flt.children.first().unwrap();
        // Match ElementState::Value(Float) specifically so any non-Float state fails loudly.
        if let ElementState::Value(DfdlValue::Float(f)) = el_nan.state {
            assert!(f.is_nan());
        } else {
            panic!("Expected float NaN");
        }
        // Second child (InfVal, 7 bytes) must map "forever" to f64::INFINITY.
        let InfosetNode::Element(ref el_inf) = root_flt.children.get(1).unwrap();
        assert_eq!(
            el_inf.state,
            ElementState::Value(DfdlValue::Double(f64::INFINITY))
        );

        // 4. Calendar pattern and padChar trimming
        // Schema declares a 31-byte explicit xs:date with quoted literal prefix and '.' center padding.
        // Uses `calendarPatternKind="explicit"` so ICU pattern `'Today is 'MMMM d, yyyy` governs
        // month name, day-of-month, and 4-digit year parsing after `textTrimKind="padChar"` strips '.'.
        let cal_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Cal" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="31"
                    dfdl:calendarPattern="'Today is 'MMMM d, yyyy"
                    dfdl:calendarPatternKind="explicit"
                    dfdl:textCalendarPadCharacter="."
                    dfdl:textCalendarJustification="center"
                    dfdl:textTrimKind="padChar"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile calendar schema and parse 31-byte payload (4 '.' pads on each side).
        // Trimming strips symmetric '.' padding leaving "Today is March 24, 2013" (23 bytes).
        let schema_cal = compiler
            .compile_str(cal_xsd)
            .expect("Failed to compile cal_xsd");
        // Construct MSB-first big-endian BitReader over the 31-byte date literal.
        let data_cal = b"....Today is March 24, 2013....";
        let src_cal = SliceByteSource::new(data_cal);
        let mut reader_cal = BitReader::new(
            src_cal,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute ParserEngine to decode the single `Cal` date child.
        let mut parser_cal = ParserEngine::new(&schema_cal, &mut reader_cal);
        let doc_cal = parser_cal
            .parse_document()
            .expect("Failed to parse calendar document");
        // Verify parsed xs:date normalizes to ISO-8601 "2013-03-24".
        let root_cal = doc_cal.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_cal) = root_cal.children.first().unwrap();
        assert_eq!(
            el_cal.state,
            ElementState::Value(DfdlValue::Date("2013-03-24".into()))
        );

        // 5. IBM 4690 Packed Decimal element in schema
        // Schema declares a 2-byte binary xs:int (`length="2"`, default lengthUnits="bytes")
        // using `dfdl:binaryNumberRep="ibm4690Packed"` inside a binary default format.
        let ibm_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="binary"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Val" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="2"
                    dfdl:binaryNumberRep="ibm4690Packed"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile IBM 4690 binary schema and feed 2-byte slice [0xF1, 0x23].
        let schema_ibm = compiler
            .compile_str(ibm_xsd)
            .expect("Failed to compile ibm_xsd");
        // 0xF1, 0x23 decodes as 123 in IBM 4690 packed decimal
        // High nibble 0xF acts as positive/unsigned zone prefix before BCD digits 1, 2, 3.
        let data_ibm = [0xF1u8, 0x23u8];
        let src_ibm = SliceByteSource::new(&data_ibm);
        // Use MSB-first, big-endian BitReader matching the schema's dfdl:format.
        let mut reader_ibm = BitReader::new(
            src_ibm,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse the 2-byte binary integer into the root's single `Val` child.
        let mut parser_ibm = ParserEngine::new(&schema_ibm, &mut reader_ibm);
        let doc_ibm = parser_ibm
            .parse_document()
            .expect("Failed to parse IBM 4690 packed element");
        // Confirm element infoset value matches i32 123.
        let root_ibm = doc_ibm.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_ibm) = root_ibm.children.first().unwrap();
        assert_eq!(el_ibm.state, ElementState::Value(DfdlValue::Int(123)));
    }

    /// Tests custom text exponents, case-insensitive booleans, pattern padding,
    /// Unicode character-entity delimiters, and empty parsed arrays.
    ///
    /// # Scenarios Covered
    ///
    /// 1. **Custom exponent representation with `ignoreCase="yes"`**: Parses delimited
    ///    `xs:float` and `xs:double` values using `dfdl:textStandardExponentRep="@"`
    ///    (e.g. `1.25@2` -> `125.0`, `3.5@1` -> `35.0`).
    /// 2. **Multi-token text booleans with `ignoreCase="yes"`**: Parses whitespace-separated
    ///    `textBooleanTrueRep="yes Y"` and `textBooleanFalseRep="no N"` on input `YES,no`.
    /// 3. **ICU `textNumberPattern` `*<pad-char>` padding and negative affixes**:
    ///    Parses `**begin: # :end` with repeated `*` pads and `*_####0;(*_0)` with `_`
    ///    pad characters inside parentheses (`(__99)` -> `-99`).
    /// 4. **DFDL character entity and numeric entity sequence separators**: Splits an
    ///    unbounded sequence on `%LS;` (U+2028), `%NEL;` (U+0085), `%VT;` (U+000B),
    ///    and `%#65;` (`'A'`).
    /// 5. **Empty input under `occursCountKind="parsed"`**: Verifies that an optional
    ///    unbounded delimited array cleanly yields zero occurrences at EOF without error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL character entities (`%LS;`, `%NEL;`, `%VT;`, `%#65;`)
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) — `lengthKind="delimited"`
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — `textStandardExponentRep` and `textNumberPattern` padding
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — `textBooleanTrueRep` and `textBooleanFalseRep`
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence separator lists
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="parsed"` EOF termination
    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn test_other_parse_errors_cluster() {
        // Import infoset, bitstream, parser engine, and compiler types locally.
        use dfdl_core::infoset::tree::InfosetNode;
        use dfdl_core::infoset::{state::ElementState, DfdlValue};
        use dfdl_core::io::bitstream::BitReader;
        use dfdl_core::io::source::SliceByteSource;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        use dfdl_core::kernel::ParserEngine;        use dfdl_schema::SchemaCompiler;

        // Shared compiler instance reused across the five synthetic sub-schemas.
        let compiler = SchemaCompiler::new();

        // 1. Custom exponent rep with ignoreCase
        // Schema configures '@' as the exponent marker (`textStandardExponentRep="@"`),
        // `ignoreCase="yes"`, and ';' as the terminator for F1 while F2 runs to EOF.
        let float_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"
        textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator=","
        textStandardExponentRep="@" textStandardInfinityRep="Inf" textStandardNaNRep="NaN" ignoreCase="yes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="F1" type="xs:float" dfdl:lengthKind="delimited" dfdl:terminator=";"/>
                <xs:element name="F2" type="xs:double" dfdl:lengthKind="delimited"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile float schema and feed "1.25@2;3.5@1" (F1 terminated by ';', F2 at EOF).
        let schema_float = compiler
            .compile_str(float_xsd)
            .expect("Failed to compile float_xsd");
        // Construct MSB-first BitReader over UTF-8 float sequence payload.
        let data_float = b"1.25@2;3.5@1";
        let src_float = SliceByteSource::new(data_float);
        let mut reader_float = BitReader::new(
            src_float,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse both delimited floating-point elements (`F1` then `F2`).
        let mut parser_float =
            ParserEngine::new(&schema_float, &mut reader_float);
        let doc_float = parser_float
            .parse_document()
            .expect("Failed to parse custom exponent float document");
        // Verify scientific notation scaling: 1.25e2 == 125.0 (f32) and 3.5e1 == 35.0 (f64).
        let root_float = doc_float.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_f1) = root_float.children[0];
        let InfosetNode::Element(ref el_f2) = root_float.children[1];
        assert_eq!(el_f1.state, ElementState::Value(DfdlValue::Float(125.0)));
        assert_eq!(el_f2.state, ElementState::Value(DfdlValue::Double(35.0)));

        // 2. Text boolean true and false representations
        // Schema supplies space-separated token lists ("yes Y" / "no N") with `ignoreCase="yes"`.
        // B1 is comma-terminated while B2 is delimited by end-of-stream.
        let bool_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"
        textBooleanTrueRep="yes Y" textBooleanFalseRep="no N" ignoreCase="yes"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="B1" type="xs:boolean" dfdl:lengthKind="delimited" dfdl:terminator=","/>
                <xs:element name="B2" type="xs:boolean" dfdl:lengthKind="delimited"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile boolean schema and parse "YES,no" (uppercase 'YES' matches "yes" under ignoreCase).
        let schema_bool = compiler
            .compile_str(bool_xsd)
            .expect("Failed to compile bool_xsd");
        // Comma separates B1 ("YES") from B2 ("no", terminated at EOF).
        let data_bool = b"YES,no";
        let src_bool = SliceByteSource::new(data_bool);
        let mut reader_bool = BitReader::new(
            src_bool,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Execute ParserEngine to populate B1 and B2 boolean infoset nodes.
        let mut parser_bool = ParserEngine::new(&schema_bool, &mut reader_bool);
        let doc_bool = parser_bool
            .parse_document()
            .expect("Failed to parse boolean document");
        // Verify B1 evaluates to true and B2 evaluates to false.
        let root_bool = doc_bool.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_b1) = root_bool.children[0];
        let InfosetNode::Element(ref el_b2) = root_bool.children[1];
        assert_eq!(el_b1.state, ElementState::Value(DfdlValue::Boolean(true)));
        assert_eq!(el_b2.state, ElementState::Value(DfdlValue::Boolean(false)));

        // 3. Pattern padding with *<pad-char> in textNumberPattern
        // Schema tests ICU '*<pad>' escapes in both positive ("**begin: # :end") and negative ("*_0") subpatterns.
        // Repeated '*' characters in input ("****") must all be stripped before matching "begin: ".
        // Negative subpattern "(*_0)" treats '_' as pad char inside parentheses ("(__99)" -> -99).
        let pad_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8"
        textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator=","/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Dec" type="xs:decimal" dfdl:lengthKind="delimited" dfdl:terminator=";"
                    dfdl:textNumberPattern="**begin: # :end"/>
                <xs:element name="NegInt" type="xs:int" dfdl:lengthKind="delimited"
                    dfdl:textNumberPattern="*_####0;(*_0)"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile pattern-padding schema and feed "****begin: 42 :end;(__99)".
        let schema_pad = compiler
            .compile_str(pad_xsd)
            .expect("Failed to compile pad_xsd");
        // ';' separates Dec ("****begin: 42 :end") from NegInt ("(__99)").
        let data_pad = b"****begin: 42 :end;(__99)";
        let src_pad = SliceByteSource::new(data_pad);
        let mut reader_pad = BitReader::new(
            src_pad,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse sequence and strip pattern-defined pad characters and literal affixes.
        let mut parser_pad = ParserEngine::new(&schema_pad, &mut reader_pad);
        let doc_pad = parser_pad
            .parse_document()
            .expect("Failed to parse pattern padding document");
        // Verify repeated pad characters and affixes strip cleanly to Decimal("42") and Int(-99).
        let root_pad = doc_pad.root.as_ref().unwrap();
        let InfosetNode::Element(ref el_dec) = root_pad.children[0];
        let InfosetNode::Element(ref el_neg) = root_pad.children[1];
        assert_eq!(
            el_dec.state,
            ElementState::Value(DfdlValue::Decimal(String::from("42")))
        );
        assert_eq!(el_neg.state, ElementState::Value(DfdlValue::Int(-99)));

        // 4. Character entity delimiters (%LS;, %NEL;, %VT;, %#65;)
        // Sequence uses a space-separated list of four DFDL character/numeric entities as separators.
        // Each `Item` element is delimited by whichever separator entity appears next in the UTF-8 stream.
        let delim_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence dfdl:separator="%LS; %NEL; %VT; %#65;">
                <xs:element name="Item" type="xs:string" dfdl:lengthKind="delimited" maxOccurs="unbounded"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile entity-separator schema and construct raw UTF-8 byte sequence for all four separators.
        let schema_delim = compiler
            .compile_str(delim_xsd)
            .expect("Failed to compile delim_xsd");
        // UTF-8 bytes for: "first" + \u{2028} + "second" + \u{0085} + "third" + \x0B + "fourth" + 'A' + "fifth"
        // Specifically: %LS; -> E2 80 A8, %NEL; -> C2 85, %VT; -> 0B, %#65; -> 41 ('A').
        let mut data_delim = Vec::new();
        data_delim.extend_from_slice(b"first\xE2\x80\xA8second\xC2\x85third\x0BfourthAfifth");
        let src_delim = SliceByteSource::new(&data_delim);
        // Wrap byte buffer in BitReader so UTF-8 multi-byte separators decode cleanly.
        let mut reader_delim = BitReader::new(
            src_delim,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Run ParserEngine over the infix-separated unbounded `Item` array.
        let mut parser_delim =
            ParserEngine::new(&schema_delim, &mut reader_delim);
        let doc_delim = parser_delim
            .parse_document()
            .expect("Failed to parse character entity delimited document");
        // Confirm the sequence splits into exactly 5 Item elements.
        let root_delim = doc_delim.root.as_ref().unwrap();
        assert_eq!(root_delim.children.len(), 5);

        // 5. occursCountKind="parsed" cleanly terminates on empty/EOF without error
        // Schema defines an optional unbounded delimited string element with minOccurs="0".
        // At EOF with 0 remaining bytes, the parser must stop speculative array parsing without
        // emitting a missing-terminator or unexpected-EOF Processing Error.
        let parsed_arr_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.dfdl.org/7793">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" representation="text" encoding="UTF-8" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
    <xs:element name="Root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="Arr" type="xs:string" dfdl:lengthKind="delimited" dfdl:terminator=","
                    dfdl:occursCountKind="parsed" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Compile parsed-array schema and feed an empty 0-byte slice.
        let schema_arr = compiler
            .compile_str(parsed_arr_xsd)
            .expect("Failed to compile parsed_arr_xsd");
        // Empty input triggers immediate EOF on the first speculative `Arr` occurrence.
        let data_arr = b"";
        let src_arr = SliceByteSource::new(data_arr);
        let mut reader_arr = BitReader::new(
            src_arr,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Parse empty document; minOccurs="0" + occursCountKind="parsed" must succeed with 0 items.
        let mut parser_arr = ParserEngine::new(&schema_arr, &mut reader_arr);
        let doc_arr = parser_arr
            .parse_document()
            .expect("Failed to parse empty parsed array");
        // Verify EOF terminates parsing cleanly with 0 children.
        let root_arr = doc_arr.root.as_ref().unwrap();
        assert_eq!(root_arr.children.len(), 0);
    }

    /// Verifies case-insensitive text boolean parsing via the Daffodil `Boolean.tdml` test.
    ///
    /// Loads `tests/daffodil/section05/simple_types/Boolean.tdml`, isolates the single
    /// `textBoolean_IgnoreCase` case, and asserts that it passes through `TdmlRunner`.
    ///
    /// # Edge Cases
    ///
    /// Uses the crate-relative path `tests/daffodil/...` directly without a workspace-root
    /// fallback, assuming execution from `crates/dfdl-tests`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) — `dfdl:textBooleanTrueRep`, `dfdl:textBooleanFalseRep`, and `dfdl:ignoreCase`
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML suite parsing and execution
    #[test]
    fn test_debug_text_boolean_ignore_case() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        // Read and parse the Daffodil Section 05 Boolean TDML suite.
        // Unlike newer tests below, this uses the crate-relative path directly.
        let path = Path::new("tests/daffodil/section05/simple_types/Boolean.tdml");
        let tdml_content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                panic!("Failed to read Boolean.tdml: {}", e);
            }
        };
        // Parse the TDML XML document into test cases and embedded/referenced schemas.
        let mut suite = match TdmlTestSuite::parse_xml(&tdml_content) {
            Ok(s) => s,
            Err(e) => {
                panic!("Failed to parse TDML: {}", e);
            }
        };
        // Filter suite down to the single target regression case and verify it exists.
        suite
            .test_cases
            .retain(|tc| tc.name == "textBoolean_IgnoreCase");
        assert_eq!(suite.test_cases.len(), 1);

        // Run with the TDML file's parent directory so relative schema imports resolve.
        // Assert exactly 1 test case passed.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.passed, 1);
    }

    /// Regression test for array index expressions in delimiters and path steps.
    ///
    /// Verifies that arrays with multiple occurrences properly evaluate path expressions
    /// and index predicates (`arrayExpressions02*` in `ArrayOptionalElem.tdml`) without
    /// triggering spurious query-style path errors.
    ///
    /// # Behavior Verified
    ///
    /// - Path-step evaluation across repeating elements without query-style ambiguity errors.
    /// - Relative `../` and indexed `[...]` predicates inside delimiter expressions.
    ///
    /// # TDML Cases
    ///
    /// Retains all cases in `ArrayOptionalElem.tdml` whose names start with
    /// `arrayExpressions02` (4 test cases) and asserts zero failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Arrays and optional elements (`occursCountKind`)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) — DFDL path expressions and array index predicates
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_array_expressions_regression() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        // Resolve TDML path from either crate root (`cargo test -p dfdl-tests`) or workspace root.
        let path = if Path::new(
            "tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml",
        )
        .exists()
        {
            Path::new("tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section16/array_optional_elem/ArrayOptionalElem.tdml")
        };
        // Load TDML XML from disk and parse embedded/external test models.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read ArrayOptionalElem.tdml");
        let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only the four arrayExpressions02* cases verifying indexed path steps.
        suite
            .test_cases
            .retain(|tc| tc.name.starts_with("arrayExpressions02"));
        // Execute retained cases with TDML parent directory as import base; require 4 passes, 0 failures.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0);
        assert_eq!(report.passed, 4);
    }

    /// Regression test for DFDL character and raw byte entity references in delimiters.
    ///
    /// Verifies that control character and byte entities (`%SOH;`, `%STX;`, etc.) are
    /// decoded and correctly matched by delimiter scanning during parsing.
    ///
    /// # TDML Cases
    ///
    /// Retains `byte_entities_6_01` and `byte_entities_6_02` from
    /// `section06/entities/Entities.tdml` and asserts both pass.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) — DFDL character entities
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) — Raw byte entities (`%#rXX;`)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_byte_entities_delimiters_regression() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        // Resolve Entities.tdml relative to crate or workspace root.
        let path = if Path::new("tests/daffodil/section06/entities/Entities.tdml").exists() {
            Path::new("tests/daffodil/section06/entities/Entities.tdml")
        } else {
            Path::new("crates/dfdl-tests/tests/daffodil/section06/entities/Entities.tdml")
        };
        // Load TDML XML and isolate the two Section 6 byte-entity delimiter tests.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read Entities.tdml");
        let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain only `byte_entities_6_01` and `byte_entities_6_02` covering control/byte entities.
        suite
            .test_cases
            .retain(|tc| tc.name == "byte_entities_6_01" || tc.name == "byte_entities_6_02");
        // Run filtered suite with TDML parent directory as base_dir and assert 2 passes, 0 failures.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0);
        assert_eq!(report.passed, 2);
    }

    /// Regression test for ICU `textNumberPattern` affixes, quoting, padding, and zero reps.
    ///
    /// Verifies that quoted literals (e.g., `o''clock`), pad escapes (`*##`, `* #0`),
    /// negative subpattern handling, and `textStandardZeroRep` matching behave per spec.
    ///
    /// # Behavior Verified
    ///
    /// - Quoted literal unescaping inside `dfdl:textNumberPattern` (e.g., `o''clock`).
    /// - ICU pad-character escapes (`*##`, `* #0`) and stripping of padded affixes.
    /// - Negative subpattern suppression and `textStandardZeroRep` matching.
    ///
    /// # TDML Cases
    ///
    /// Retains 9 cases from `section13/text_number_props/TextNumberProps.tdml`:
    /// - `textNumberPattern_specialChar03`
    /// - `textNumberPattern_padding05`, `07`, `08`, `12`
    /// - `textNumberPattern_negativeIgnored04`, `05`
    /// - `standardZeroRep05`, `09`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — `textNumberPattern`, pad escapes, negative subpatterns, and `textStandardZeroRep`
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_text_number_pattern_affixes_regression() {
        use crate::tdml::{TdmlRunner, TdmlTestSuite};
        use std::path::Path;

        // Resolve TextNumberProps.tdml from crate or workspace root.
        let path = if Path::new("tests/daffodil/section13/text_number_props/TextNumberProps.tdml")
            .exists()
        {
            Path::new("tests/daffodil/section13/text_number_props/TextNumberProps.tdml")
        } else {
            Path::new(
                "crates/dfdl-tests/tests/daffodil/section13/text_number_props/TextNumberProps.tdml",
            )
        };
        // Read and parse the TextNumberProps TDML suite XML.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read TextNumberProps.tdml");
        let mut suite = TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Retain the 9 targeted cases covering quoted specials, pattern padding, ignored negative subpatterns, and zero reps.
        suite.test_cases.retain(|tc| {
            tc.name == "textNumberPattern_specialChar03"
                || tc.name == "textNumberPattern_padding05"
                || tc.name == "textNumberPattern_padding07"
                || tc.name == "textNumberPattern_padding08"
                || tc.name == "textNumberPattern_padding12"
                || tc.name == "textNumberPattern_negativeIgnored04"
                || tc.name == "textNumberPattern_negativeIgnored05"
                || tc.name == "standardZeroRep05"
                || tc.name == "standardZeroRep09"
        });
        // Execute retained cases and assert all 9 pass without any failures.
        let report = TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 9);
    }

    /// Tests IBM GeneralPurposeFormat imports, multi-encoding schemas, and overlapping type names.
    ///
    /// Verifies that schemas referencing `/IBMdefined/GeneralPurposeFormat.xsd` and
    /// UTF-16 encoded schemas compile and execute cleanly without Schema Definition
    /// Errors (SDE) or XML tokenization failures.
    ///
    /// # Behavior Verified
    ///
    /// - Built-in `/IBMdefined/GeneralPurposeFormat.xsd` import resolution.
    /// - UTF-16 BOM / XML declaration encoding handling in schema compilation and parsing.
    /// - Disambiguation of overlapping user-defined type names across namespaces.
    ///
    /// # TDML Cases
    ///
    /// Retains 7 cases from `section06/namespaces/namespaces.tdml`:
    /// - `ibm_format_compat_01`, `02`, `03`
    /// - `multi_encoding_01`, `02`, `03`
    /// - `typeNameOverlap_02`
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) — XML namespaces in DFDL schemas
    /// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) — Schema `xs:include` / `xs:import` resolution
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_ibm_format_and_multi_encoding() {
        // Resolve namespaces.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml",
            )
        };
        // Load and parse namespaces.tdml XML.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read namespaces.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Filter down to the 7 IBM-compat, UTF-16 multi-encoding, and type-overlap regression cases.
        suite.test_cases.retain(|tc| {
            tc.name == "ibm_format_compat_01"
                || tc.name == "ibm_format_compat_02"
                || tc.name == "ibm_format_compat_03"
                || tc.name == "multi_encoding_01"
                || tc.name == "multi_encoding_02"
                || tc.name == "multi_encoding_03"
                || tc.name == "typeNameOverlap_02"
        });
        // Run retained cases with TDML parent directory so `/IBMdefined/...` and relative schemas resolve.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Print any diagnostic failure details to stderr before asserting counts.
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 7);
    }

    /// Runs the full `namespaces.tdml` suite as a Cluster 1 and Cluster 4 diagnostic harness.
    ///
    /// Executes every test case in `section06/namespaces/namespaces.tdml` without
    /// filtering and logs pass/fail counts plus individual failure messages to `stderr`
    /// for triage. Does not assert `report.failed == 0`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) — DFDL namespace resolution
    /// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) — Multi-file schema inclusion and import
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_cluster1_and_cluster4_namespaces() {
        // Resolve namespaces.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml",
            )
        };
        // Parse and execute the full suite without retaining a subset.
        // Note: this test serves as a diagnostic sweep and intentionally reports without failing on `report.failed > 0`.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read namespaces.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Emit summary counts and any failure messages to stderr for diagnostic visibility.
        eprintln!(
            "namespaces.tdml summary: passed={}, failed={}, total={}",
            report.passed,
            report.failed,
            suite.test_cases.len()
        );
        // Log each failing test case message individually for easy filtering in test logs.
        for msg in &report.failure_messages {
            eprintln!("[FAILURE namespaces] {}", msg);
        }
    }

    /// Regression test for `namespaces_qnames` local prefix scoping in expressions.
    ///
    /// Verifies that DFDL expressions referencing elements via local namespace prefix
    /// bindings (e.g., `{ ../ex1:len }`) resolve correctly when the prefix is declared
    /// locally on an annotation rather than on the enclosing element or schema root.
    ///
    /// # TDML Cases
    ///
    /// Retains `namespaces_qnames` from `section06/namespaces/namespaces.tdml` and asserts
    /// 1 pass and 0 failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — Schema components and QName scoping
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) — Namespace prefix bindings in DFDL annotations
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL Expression Language QName resolution
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_namespaces_qnames_expression_prefix_scoping() {
        // Resolve namespaces.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/namespaces.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/namespaces.tdml",
            )
        };
        // Load TDML XML and retain only the `namespaces_qnames` test case.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read namespaces.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| tc.name == "namespaces_qnames");
        // Run with TDML parent directory and require 1 pass with 0 failures.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        assert_eq!(
            report.failed, 0,
            "namespaces_qnames failed: {:?}",
            report.failure_messages
        );
        assert_eq!(report.passed, 1);
    }

    /// Regression test for `dfdl:occursCountKind="implicit"` array bounds and separator edge cases.
    ///
    /// Executes four targeted cases from `section14/occursCountKind/ockImplicit.tdml`
    /// covering implicit occurrence counting (`minOccurs`/`maxOccurs` bounds, optional
    /// trailing elements, and separator interaction).
    ///
    /// # Behavior Verified
    ///
    /// - Implicit occurrence bounds (`minOccurs` / `maxOccurs`) with infix/postfix separators.
    /// - Speculative array termination when input data or enclosing delimiters end.
    ///
    /// # TDML Cases
    ///
    /// Retains `ockImplicit17`, `ockImplicit19`, `ockImplicit24`, and `ockImplicit8`
    /// and asserts all 4 pass with 0 failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence separators with repeating elements
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — `occursCountKind="implicit"`
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_ock_implicit_24() {
        // Resolve ockImplicit.tdml relative to crate root or workspace root.
        let path =
            if std::path::Path::new("tests/daffodil/section14/occursCountKind/ockImplicit.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section14/occursCountKind/ockImplicit.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section14/occursCountKind/ockImplicit.tdml",
                )
            };
        // Load TDML XML and retain the four targeted `ockImplicit` regression cases.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read ockImplicit.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "ockImplicit17" || tc.name == "ockImplicit19" || tc.name == "ockImplicit24" || tc.name == "ockImplicit8"
        });
        // Run retained cases, log any unexpected failures, and assert all 4 pass.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 4);
    }

    /// Verifies parsing of repeating sparse elements separated by NUL characters.
    ///
    /// Exercises `dfdl:emptyElementParsePolicy="treatAsAbsent"` together with
    /// `dfdl:separatorSuppressionPolicy="anyEmpty"` across all three test cases in
    /// `section05/facets/NulChars.tdml`.
    ///
    /// # Behavior Verified
    ///
    /// - Treating NUL-delimited empty slots as absent infoset items under `treatAsAbsent`.
    /// - Suppressing trailing/extra separators cleanly via `separatorSuppressionPolicy="anyEmpty"`.
    ///
    /// # TDML Cases
    ///
    /// Runs the full `NulChars.tdml` suite (3 cases) and asserts 3 passes, 0 failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) — Empty elements and `emptyElementParsePolicy`
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) — `separatorSuppressionPolicy="anyEmpty"`
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) — Repeating optional elements
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_nul_pad_2() {
        // Resolve NulChars.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section05/facets/NulChars.tdml").exists()
        {
            std::path::Path::new("tests/daffodil/section05/facets/NulChars.tdml")
        } else {
            std::path::Path::new("crates/dfdl-tests/tests/daffodil/section05/facets/NulChars.tdml")
        };
        // Parse TDML and run all 3 NulChars test cases without filtering.
        let tdml_content = std::fs::read_to_string(path).expect("Failed to read NulChars.tdml");
        let suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        // Test all test cases in NulChars.tdml
        // Execute suite with TDML parent directory as import base.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Log any NUL-character parsing failures before asserting exact pass count (3).
        for msg in &report.failure_messages {
            eprintln!("[NULCHARS FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);
    }

    /// Regression test for `generalFormat04` imported default format resolution.
    ///
    /// Verifies that `dfdl:GeneralFormat` imported across schemas in
    /// `section06/namespaces/includeImport.tdml` applies default DFDL format
    /// properties correctly during compilation and execution.
    ///
    /// # TDML Cases
    ///
    /// Retains `generalFormat04` from `includeImport.tdml` and asserts 1 pass, 0 failures.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) — `xs:include` and `xs:import` in DFDL schemas
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) — `dfdl:format` and `dfdl:defineFormat` scoping
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution
    #[test]
    fn test_general_format_04() {
        // Resolve includeImport.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section06/namespaces/includeImport.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section06/namespaces/includeImport.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section06/namespaces/includeImport.tdml",
            )
        };
        // Parse TDML and isolate `generalFormat04`.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read includeImport.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| tc.name == "generalFormat04");
        // Run with TDML parent directory so imported schema files resolve, then assert 1 pass.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 1);
    }

    /// Tests nested prefixed lengths where `prefixLengthType` uses `lengthKind="prefixed"`.
    ///
    /// Isolates `pl_text_string_pl_txt_bytes` from `section12/lengthKind/PrefixedTests.tdml`.
    /// Currently expects an expected-failure (`xfailed == 1`, `failed == 0`) tracked by
    /// the TDML expectation metadata.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `lengthKind="prefixed"` and `prefixLengthType`
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML test suite execution and xfail accounting
    #[test]
    fn test_nested_prefixed_length() {
        // Resolve PrefixedTests.tdml relative to crate root or workspace root.
        let path = if std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
            .exists()
        {
            std::path::Path::new("tests/daffodil/section12/lengthKind/PrefixedTests.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section12/lengthKind/PrefixedTests.tdml",
            )
        };
        // Load TDML XML and retain only `pl_text_string_pl_txt_bytes`.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read PrefixedTests.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite
            .test_cases
            .retain(|tc| tc.name == "pl_text_string_pl_txt_bytes");
        // Execute suite and verify expected xfail accounting (`xfailed == 1`, `failed == 0`).
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.xfailed, 1);
    }
    /// Tests Unicode Private Use Area (PUA) control character remapping during unparsing.
    ///
    /// Verifies that XML-illegal C0 control characters mapped into Unicode PUA code points
    /// (`U+E000`–`U+E01F`) in the DFDL infoset are remapped back to raw control bytes on
    /// unparse, both in standard unparse mode and file-buffering (`_ffb`) mode.
    ///
    /// # Behavior Verified
    ///
    /// - Both direct-memory unparsing (`testUnparserGeneral.tdml`) and file-buffered
    ///   unparsing (`testUnparserFileBuffering.tdml`, `_ffb` suffix) preserve identical
    ///   PUA-to-control-byte mapping, including CR/CRLF edge cases.
    ///
    /// # TDML Cases
    ///
    /// - `testUnparserGeneral.tdml`: `puaInfosetChars_01`, `puaInfosetChars_02`,
    ///   `puaInfosetChars_CR_CRLF_01` (asserts 3 passed, 0 failed).
    /// - `testUnparserFileBuffering.tdml`: `puaInfosetChars_01_ffb`,
    ///   `puaInfosetChars_02_ffb` (asserts 2 passed, 0 failed).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) — DFDL Infoset representation of XML-illegal characters
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — Restricted `Char` production excluding C0 controls
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — Unparser TDML verification
    #[test]
    fn test_pua_infoset_chars() {
        // Phase 1: Resolve and run non-file-buffered PUA unparse tests in testUnparserGeneral.tdml.
        let path =
            if std::path::Path::new("tests/daffodil/section00/general/testUnparserGeneral.tdml")
                .exists()
            {
                std::path::Path::new("tests/daffodil/section00/general/testUnparserGeneral.tdml")
            } else {
                std::path::Path::new(
                    "crates/dfdl-tests/tests/daffodil/section00/general/testUnparserGeneral.tdml",
                )
            };
        // Parse TDML and retain the three PUA infoset character unparse tests.
        let tdml_content =
            std::fs::read_to_string(path).expect("Failed to read testUnparserGeneral.tdml");
        let mut suite =
            crate::tdml::TdmlTestSuite::parse_xml(&tdml_content).expect("Failed to parse TDML");
        suite.test_cases.retain(|tc| {
            tc.name == "puaInfosetChars_01"
                || tc.name == "puaInfosetChars_02"
                || tc.name == "puaInfosetChars_CR_CRLF_01"
        });
        // Run general PUA unparse cases and assert all 3 pass.
        let report = crate::tdml::TdmlRunner::run_suite_with_base_dir(&suite, "", path.parent());
        // Print any failure messages before asserting 0 failures and 3 passes.
        for msg in &report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(report.failed, 0, "Failures: {:?}", report.failure_messages);
        assert_eq!(report.passed, 3);

        // Phase 2: Resolve and run file-buffered (`_ffb`) PUA unparse tests in testUnparserFileBuffering.tdml.
        // This ensures PUA-to-control-byte remapping behaves identically when unparser output spills to file buffering.
        let ffb_path = if std::path::Path::new(
            "tests/daffodil/section00/general/testUnparserFileBuffering.tdml",
        )
        .exists()
        {
            std::path::Path::new("tests/daffodil/section00/general/testUnparserFileBuffering.tdml")
        } else {
            std::path::Path::new(
                "crates/dfdl-tests/tests/daffodil/section00/general/testUnparserFileBuffering.tdml",
            )
        };
        // Parse file-buffering TDML and retain the two `_ffb` PUA unparse tests.
        let ffb_content = std::fs::read_to_string(ffb_path)
            .expect("Failed to read testUnparserFileBuffering.tdml");
        let mut ffb_suite =
            crate::tdml::TdmlTestSuite::parse_xml(&ffb_content).expect("Failed to parse TDML");
        ffb_suite.test_cases.retain(|tc| {
            tc.name == "puaInfosetChars_01_ffb" || tc.name == "puaInfosetChars_02_ffb"
        });
        // Run file-buffering PUA unparse cases and assert both pass with 0 failures.
        let ffb_report =
            crate::tdml::TdmlRunner::run_suite_with_base_dir(&ffb_suite, "", ffb_path.parent());
        for msg in &ffb_report.failure_messages {
            eprintln!("[FAILURE] {}", msg);
        }
        assert_eq!(
            ffb_report.failed, 0,
            "Failures: {:?}",
            ffb_report.failure_messages
        );
        assert_eq!(ffb_report.passed, 2);
    }

