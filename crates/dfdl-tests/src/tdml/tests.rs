//! Unit tests for the TDML parser, runner, document assembly, and infoset verifier.
//!
//! This test module exercises the end-to-end TDML (Test Data Markup Language)
//! subsystem together with core `dfdl-schema` compilation and `dfdl-core`
//! parse/unparse invariants:
//!
//! - **Compiler tunables & policies**: `maxOccursBounds`, `requireEncodingErrorPolicy`,
//!   `requireTextBidiProperty`, and `requireFloatingProperty`.
//! - **DFDL runtime parsing**: longest-match delimiter selection, `occursCountKind="parsed"`
//!   vs. `"implicit"`, default `dfdl:format` separator inheritance, strict numeric pattern
//!   whitespace affixes, `xs:integer` zero-fraction formatting, explicit-length complex
//!   terminators, and optional complex array separator suppression.
//! - **TDML document assembly**: DFDL entity expansion (`%CR;`, `%LF;`, `%#x..;`, `%#rXX;`),
//!   heterogeneous `text`/`byte`/`hex`/`bits`/`file` parts, sub-byte `x-dfdl-bits-lsbf`,
//!   LSBF+RTL ordering, contiguous bit-packing across unaligned parts, and bitstream equality.
//! - **Infoset XML & verification**: `xsi:nil` validation, numeric/float/double tolerances
//!   and signed-zero distinction, XML 1.0 §2.11 EOL normalization, PUA `\u{E000}` NUL mapping,
//!   calendar sub-millisecond handling, `stringAsXml`, namespace/`xsi:type` checks, and
//!   strict rejection of empty or missing-root expectations.
//! - **Runner & round-trip orchestration**: XML BOM/UTF-16 encoding detection,
//!   `defineConfig` bindings/tunables, `onePass`/`twoPass`/`threePass` round-trip checks,
//!   diagnostic precision (`match="all"` / `ignoreCase`), and warning enforcement.
//!
//! # Test Categories
//!
//! | Area | Covered Behaviors |
//! | :--- | :--- |
//! | Schema tunables | `maxOccursBounds`, `requireEncodingErrorPolicy`, `requireTextBidiProperty`, `requireFloatingProperty` |
//! | Runtime parsing | Longest delimiter matching, `occursCountKind`, default format inheritance, `textNumberPattern` |
//! | Document assembly | `hex`, `byte`, `text`, `bits`, `file`, `x-dfdl-bits-lsbf`, `LSBFirst`+`RTL`, DFDL entities, unaligned packing |
//! | Infoset & XML | `xsi:nil`, numeric/float tolerances, `NaN`, `+0.0`/`-0.0`, EOL/CR/PUA `\u{E000}`, `stringAsXml`, `xmlns`/`xsi:type` |
//! | Suite & runner | XML BOM/UTF-16 detection, `defineConfig`, `onePass`/`twoPass`/`threePass` round-trips, error/warning matching |
//!
//! # Key Invariants
//!
//! - Every `TdmlReport` partition must satisfy `passed + xfailed + failed == total`.
//! - String values must never receive floating-point epsilon tolerance during infoset
//!   verification.
//! - Sub-byte bitstreams must match in both exact bit count and active bit values under
//!   the declared `bitOrder`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

use alloc::format;
use alloc::string::{String, ToString};

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::types::QName;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;

use super::parser::read_xml_file_to_string;
use super::*;

/// Parses `n` one-byte occurrences of an unbounded array under an optional `maxOccursBounds`.
///
/// Builds a minimal binary schema containing a sequence with an unbounded `xs:unsignedByte`
/// element `a` (`dfdl:length="1"`, `dfdl:occursCountKind="parsed"`) and runs `ParserEngine`
/// over a synthetic buffer of `n` bytes (`0x07`).
///
/// # Arguments
///
/// * `n` - Number of 1-byte occurrences to synthesize and expose via the reader's bit limit.
/// * `bound` - Optional `maxOccursBounds` tunable (`Option<usize>`) passed to `SchemaCompiler`.
///
/// # Returns
///
/// Returns `Ok(InfosetDocument)` with `n` parsed children when `n` does not exceed `bound`
/// (or `bound` is `None`), or `Err(DFDLError)` when the parser detects occurrences beyond `bound`.
///
/// # Bit-Reader Setup
///
/// Configures a big-endian, MSB-first `BitReader` over a repeating `0x07` byte vector and
/// sets `bit_limit` to `Some(n * 8)` so `occursCountKind="parsed"` reaches EOF cleanly after
/// `n` 1-byte items instead of reading past the synthetic buffer.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
fn parse_n(n: usize, bound: Option<usize>) -> DFDLResult<InfosetDocument> {
    // Minimal binary schema with an unbounded `occursCountKind="parsed"` child array.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="explicit" representation="binary"/>
            <xs:element name="r"><xs:complexType><xs:sequence>
              <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="parsed"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
    // Compile schema with the requested `maxOccursBounds` tunable.
    let schema = SchemaCompiler::compat()
        .with_max_occurs_bounds(bound)
        .compile_str(xml)
        .unwrap();
    // Synthesize `n` 1-byte occurrences and constrain the bit reader to exactly `n * 8` bits.
    let bytes = alloc::vec![7u8; n];
    let mut reader = BitReader::new(
        SliceByteSource::new(&bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    reader.set_bit_limit(Some(n * 8));
    // Execute the document parse and propagate any `maxOccursBounds` runtime failure.
    ParserEngine::new(&schema, &mut reader).parse_document()
}

/// Verifies that the `maxOccursBounds` tunable allows up to `bound` occurrences and errors past it.
///
/// Checks unbounded parsing (`None`), exact boundary (`3` with `Some(3)`), one-over-bound
/// (`4` with `Some(3)`), diagnostic message text (`"maxOccursBounds"`), and below-bound (`2` with `Some(3)`).
///
/// # Verification Matrix
///
/// - `parse_n(5, None)` -> `Ok` (unbounded `maxOccursBounds`)
/// - `parse_n(3, Some(3))` -> `Ok` (boundary equality `n == bound`)
/// - `parse_n(4, Some(3))` -> `Err` (exceeds bound by 1 occurrence)
/// - `parse_n(5, Some(3))` -> `Err` containing `"maxOccursBounds"`
/// - `parse_n(2, Some(3))` -> `Ok` (strictly below bound)
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
#[test]
fn test_max_occurs_bounds_tunable() {
    // Arrange & Act: `None` disables the cap, so 5 occurrences parse without error.
    assert!(parse_n(5, None).is_ok());
    // Exact boundary: 3 occurrences with `maxOccursBounds = Some(3)` must succeed.
    assert!(parse_n(3, Some(3)).is_ok());
    // Exceeding `bound = 3` by one occurrence (`n = 4`) must trigger a parse/bounds error.
    assert!(parse_n(4, Some(3)).is_err());
    // Capture diagnostic at `n = 5, bound = Some(3)` and verify it names `"maxOccursBounds"`.
    let err = parse_n(5, Some(3)).unwrap_err();
    assert!(err.message.to_string().contains("maxOccursBounds"));
    // Below-bound case (`n = 2 < 3`) completes cleanly.
    assert!(parse_n(2, Some(3)).is_ok());
}

/// Verifies the `requireEncodingErrorPolicy` compiler tunable for text-represented elements.
///
/// When enabled, omitting `dfdl:encodingErrorPolicy` on a text element produces a schema
/// definition error; defining `encodingErrorPolicy="replace"` or disabling the tunable compiles cleanly.
///
/// # Verification Cases
///
/// - Strict tunable `true` + missing `encodingErrorPolicy` -> `Err` mentioning `"encodingErrorPolicy is not defined"`.
/// - Strict tunable `true` + `encodingErrorPolicy="replace"` -> `Ok`.
/// - Default tunable `false` + missing `encodingErrorPolicy` -> `Ok`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
#[test]
fn test_require_encoding_error_policy_tunable() {
    // Helper closure emitting a single-element text schema with configurable format attributes.
    let schema = |policy: &str| {
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format representation="text" lengthKind="explicit" encoding="US-ASCII" {policy}/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </xs:schema>"#
        )
    };
    // Strict mode must reject missing `encodingErrorPolicy` with an explicit diagnostic.
    let strict = SchemaCompiler::compat().with_require_encoding_error_policy(true);
    // Compile with empty policy string and inspect the resulting SDE message.
    let err = strict.compile_str(&schema("")).unwrap_err();
    assert!(err
        .message
        .to_string()
        .contains("encodingErrorPolicy is not defined"));
    // Defining `encodingErrorPolicy="replace"` satisfies strict mode.
    // Confirm `"replace"` (valid DFDL enum value) compiles with zero errors.
    assert!(strict
        .compile_str(&schema("encodingErrorPolicy=\"replace\""))
        .is_ok());
    // Default compiler (tunable off) accepts schemas that omit `encodingErrorPolicy`.
    // Backwards-compatible default allows text elements without explicit policy.
    assert!(SchemaCompiler::compat().compile_str(&schema("")).is_ok());
}

/// Verifies that `requireTextBidiProperty` and `requireFloatingProperty` reject text elements missing them.
///
/// Tests each tunable independently to ensure neither property masks the other, and confirms
/// that default compilation without either tunable succeeds.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139)
#[test]
fn test_require_text_bidi_and_floating_tunables() {
    // Helper closure building a minimal text schema with extra `<dfdl:format>` attributes.
    let schema = |extra: &str| {
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format representation="text" lengthKind="explicit" encoding="US-ASCII" {extra}/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </xs:schema>"#
        )
    };
    // Assert that `textBidi` is enforced independently even when `floating` is present.
    let bidi = SchemaCompiler::compat().with_require_text_bidi(true);
    // Omitting `textBidi` fails compilation even though `floating="no"` is supplied.
    let err = bidi.compile_str(&schema("floating=\"no\"")).unwrap_err();
    assert!(err.message.to_string().contains("textBidi is not defined"));
    // Supplying `textBidi="no"` satisfies the `requireTextBidiProperty` check.
    assert!(bidi.compile_str(&schema("textBidi=\"no\"")).is_ok());
    // Assert that `floating` is enforced independently even when `textBidi` is present.
    let fl = SchemaCompiler::compat().with_require_floating(true);
    // Omitting `floating` fails compilation even though `textBidi="no"` is supplied.
    let err = fl.compile_str(&schema("textBidi=\"no\"")).unwrap_err();
    assert!(err.message.to_string().contains("floating is not defined"));
    // Supplying `floating="no"` satisfies the `requireFloatingProperty` check.
    assert!(fl.compile_str(&schema("floating=\"no\"")).is_ok());
    // Default compiler (both tunables false) allows omitting both properties.
    // Ensures strict property enforcement remains strictly opt-in.
    assert!(SchemaCompiler::compat().compile_str(&schema("")).is_ok());
}

/// Compiles `body` (a root element declaration) with a UTF-8 delimited text default format and parses `data`.
///
/// # Default Format Properties
///
/// - `representation="text"`, `encoding="UTF-8"`, `lengthKind="delimited"`, `lengthUnits="bytes"`
/// - `byteOrder="bigEndian"`, `alignment="1"`, `textNumberRep="standard"`
/// - `textStandardDecimalSeparator="."`, `textStandardGroupingSeparator=","`
/// - Empty default `initiator`, `terminator`, and `separator`
///
/// # Arguments
///
/// * `body` - XML Schema fragment defining the root `<xs:element>` (and any nested types).
/// * `data` - UTF-8 input text payload to feed to `ParserEngine`.
///
/// # Returns
///
/// Returns `Ok(InfosetDocument)` on successful parse, or `Err(DFDLError)` on parse failure.
/// Panics if `body` fails schema compilation.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
fn parse_text(body: &str, data: &str) -> DFDLResult<InfosetDocument> {
    // Wrap `body` in a schema with standard UTF-8 delimited text defaults.
    let xml = alloc::format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text" encoding="UTF-8" textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator="," initiator="" terminator="" separator=""/>
            {body}
        </xs:schema>"#
    );
    // Compile schema and initialize an MSBF/BigEndian bit reader over `data`.
    let schema = SchemaCompiler::compat().compile_str(&xml).unwrap();
    let bytes = data.as_bytes();
    let mut reader = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Bound the reader strictly to `bytes.len() * 8` bits so EOF delimiters behave accurately.
    reader.set_bit_limit(Some(bytes.len() * 8));
    ParserEngine::new(&schema, &mut reader).parse_document()
}

/// Verifies that when multiple initiator alternatives match, the longest alternative is consumed.
///
/// With `dfdl:initiator="{{ {{ ["`, input `"{{12"` must consume `"{{"` rather than stopping
/// after `"{"` (which would leave `"{12"` unparseable as `xs:int`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
#[test]
fn test_longest_delimiter_alternative_wins() {
    // Space-separated initiator list containing overlapping prefixes `"{{"` and `"{"`.
    // Note: `{{` inside `format!`/`xs:element` here is literal XML text (`r#"..."#` raw string).
    let body = r#"<xs:element name="r" type="xs:int" dfdl:initiator="{{ {{ ["/>"#;
    // Longest match `"{{"` must win over `"{"` on `"{{12"`, leaving `"12"` for `xs:int`.
    assert!(
        parse_text(body, "{{12").is_ok(),
        "the two-char alternative is longer"
    );
    // Single-char alternative `"{"` matches `"{12"` when the two-char prefix is absent.
    assert!(parse_text(body, "{12").is_ok());
    // Distinct alternative `"["` matches `"[12"`.
    assert!(parse_text(body, "[12").is_ok());
}

/// Verifies that `dfdl:occursCountKind="parsed"` ignores `maxOccurs`, whereas `"implicit"` enforces it.
///
/// Parses `"1|2|3|4"` (4 occurrences) against `maxOccurs="2"`: `"parsed"` succeeds across
/// all 4 elements, while `"implicit"` fails because occurrence count is bounded by `maxOccurs`.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
#[test]
fn test_parsed_occurs_ignores_max_occurs() {
    // Parameterized sequence with `maxOccurs="2"` and configurable `occursCountKind`.
    let body = |kind: &str| {
        alloc::format!(
            r#"<xs:element name="r"><xs:complexType><xs:sequence dfdl:separator="|">
                <xs:element name="a" type="xs:int" maxOccurs="2" dfdl:occursCountKind="{kind}"/>
                </xs:sequence></xs:complexType></xs:element>"#
        )
    };
    // With `occursCountKind="parsed"`, all 4 pipe-delimited integers parse past `maxOccurs="2"`.
    assert!(parse_text(&body("parsed"), "1|2|3|4").is_ok());
    // With `occursCountKind="implicit"`, parsing stops after 2 items and rejects trailing `|3|4`.
    assert!(parse_text(&body("implicit"), "1|2|3|4").is_err());
}

/// Verifies that an `<xs:sequence>` inherits `dfdl:separator` from the schema-level default `<dfdl:format>`.
///
/// Defines `separator="."` and `occursCountKind="parsed"` inside `<xs:annotation>/<xs:appinfo>`
/// at schema scope and verifies that `"1.2.3"` produces 3 `inty` child elements.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094)
#[test]
fn test_sequence_inherits_default_format_separator() {
    // Schema places `separator="."` on the top-level `<dfdl:format>` rather than `<xs:sequence>`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text" encoding="UTF-8" textNumberRep="standard" initiator="" terminator="" separator="." occursCountKind="parsed"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="e1"><xs:complexType><xs:sequence>
                <xs:element name="inty" type="xs:int" maxOccurs="unbounded"/>
                </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    // Compile schema and construct a `BitReader` bounded to the 5 bytes (`40` bits) of `"1.2.3"`.
    let schema = SchemaCompiler::compat().compile_str(xml).unwrap();
    let bytes = b"1.2.3";
    let mut reader = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    reader.set_bit_limit(Some(40));
    // Execute parse and verify that the sequence inherited `separator="."` from `<dfdl:format>`.
    let r = ParserEngine::new(&schema, &mut reader).parse_document();
    // Verify all 3 dot-separated `inty` children (`1`, `2`, `3`) were populated.
    let doc = r.unwrap();
    let count = doc.root.as_ref().map_or(0, |e| e.children.len());
    assert_eq!(count, 3);
}

/// Formats the scalar `ElementState::Value` of the document's root element as a `String`.
///
/// Returns an empty string if the root element is complex or `ElementState::Nil`/`Absent`.
///
/// # Arguments
///
/// * `doc` - Parsed `InfosetDocument` whose `root` is expected to be `Some`.
///
/// # Returns
///
/// Display-formatted scalar value of `doc.root`, or `""` for non-value states
/// (`ElementState::Nil`, `ElementState::Absent`, or complex elements).
///
/// # Panics
///
/// Panics if `doc.root` is `None`.
fn first_child_text(doc: &InfosetDocument) -> String {
    // Unwrap root element and format its scalar `DfdlValue` via `Display`.
    let root = doc.root.as_ref().unwrap();
    match root.state {
        ElementState::Value(ref v) => alloc::format!("{v}"),
        _ => String::new(),
    }
}

/// Verifies that `xs:integer` accepts an all-zero fractional suffix beyond `i64::MAX` and rejects non-zero fractions.
///
/// Uses `dfdl:textNumberPattern="###0.0##"` with `"9223372036854775808.000"` (`i64::MAX + 1`),
/// asserting arbitrary-precision integer formatting without overflow and rejection of `"12.5"`.
///
/// # Pattern Semantics
///
/// In DFDL §13.6.1, `xs:integer` allows a decimal pattern (`###0.0##`) provided every parsed
/// fractional digit is `'0'`; any non-zero fractional digit (e.g., `.5`) is a parse error.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn test_integer_text_pattern_zero_fraction() {
    // Raw string with `####` delimiter avoids `#` collision inside the pattern attribute.
    let body =
        r####"<xs:element name="n" type="xs:integer" dfdl:textNumberPattern="###0.0##"/>"####;
    // All-zero fraction `.000` on `xs:integer` above `i64::MAX` parses cleanly to `"9223372036854775808"`.
    let doc = parse_text(body, "9223372036854775808.000").unwrap();
    assert_eq!(first_child_text(&doc), "9223372036854775808");
    // Non-zero fraction `.5` violates `xs:integer` integral semantics and must fail.
    assert!(parse_text(body, "12.5").is_err());
}

/// Verifies that literal whitespace affixes in a `strict` `dfdl:textNumberPattern` are consumed with the number.
///
/// Pattern `"    0000    "` under `dfdl:textNumberCheckPolicy="strict"` requires 4 leading and
/// 4 trailing spaces around 4 digits, yielding integer value `52` from `"    0052    "`.
///
/// # Pattern Semantics
///
/// Under `textNumberCheckPolicy="strict"`, literal spaces in the positive prefix/suffix are
/// mandatory framing characters rather than optional padding, and `"0000"` requires 4 digits.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn test_strict_pattern_whitespace_affixes() {
    // Four leading spaces, four zero-padded integer digits, four trailing spaces.
    let body = r#"<xs:element name="n" type="xs:int" dfdl:textNumberCheckPolicy="strict" dfdl:textNumberPattern="    0000    "/>"#;
    // Strict pattern consumes prefix/suffix spaces and leading zeros, storing `52`.
    let doc = parse_text(body, "    0052    ").unwrap();
    assert_eq!(first_child_text(&doc), "52");
}

/// Verifies sub-byte `x-dfdl-bits-lsbf` text part assembly (`1` bit per character, LSB first).
///
/// Bitstring `"10110110"` placed LSB-first yields `0b01101101 = 0x6D` over `8` bits:
///
/// ```text
/// Char index:   0   1   2   3   4   5   6   7
/// Input bit:    1   0   1   1   0   1   1   0
/// Bit weight:  2^0 2^1 2^2 2^3 2^4 2^5 2^6 2^7
/// Byte value:  1 + 0 + 4 + 8 + 0 + 32 + 64 + 0 = 109 (0x6D)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_assemble_sub_byte_text_part() {
    // Construct a `text` part using Daffodil's special `x-dfdl-bits-lsbf` pseudo-encoding.
    let part = TdmlDocumentPart {
        part_type: String::from("text"),
        content: String::from("10110110"),
        bit_order: Some(String::from("LSBFirst")),
        byte_order: None,
        encoding: Some(String::from("x-dfdl-bits-lsbf")),
        replace_dfdl_entities: false,
    };
    // Assemble and verify bit-reversed byte value `0x6D` with exact length 8 bits.
    let (bytes, bits) =
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[part], None).unwrap();
    assert_eq!((bytes, bits), (alloc::vec![0x6D], 8));
}

/// Verifies `bits` document part assembly with `LSBFirst` bit order and `RTL` byte order.
///
/// Whitespace and `|` separators are stripped from `"1111 1 011| 010 001 11|101 11101"`,
/// producing 24 bits whose assembled byte sequence is `[189, 71, 251]` (`[0xBD, 0x47, 0xFB]`):
///
/// ```text
/// Group 0: 11111011 (251 = 0xFB)
/// Group 1: 01000111 ( 71 = 0x47)
/// Group 2: 10111101 (189 = 0xBD)
/// RTL byte order -> [189, 71, 251] (24 bits)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_assemble_bits_part_lsbf_rtl() {
    // Three 8-bit groups delimited by `|` and spaces, configured with `LSBFirst` + `RTL`.
    let part = TdmlDocumentPart {
        part_type: String::from("bits"),
        content: String::from("1111 1 011| 010 001 11|101 11101"),
        bit_order: Some(String::from("LSBFirst")),
        byte_order: Some(String::from("RTL")),
        encoding: None,
        replace_dfdl_entities: false,
    };
    // Assemble and confirm 24 bits with RTL-ordered bytes `[0xBD, 0x47, 0xFB]`.
    let (bytes, bits) =
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[part], None).unwrap();
    assert_eq!((bytes, bits), (alloc::vec![189, 71, 251], 24));
}

/// Verifies DFDL character entity replacement and error handling in `TdmlRunner::replace_dfdl_entities_in_text`.
///
/// Covers named mnemonic entities (`%CR;`, `%LF;`, `%SP;`, `%HT;`, `%NUL;`), escaped percent
/// (`%%`), decimal/hexadecimal numeric entities (`%#x41;`, `%#66;`, `%#X43;`), literal
/// preservation of unclosed `%` prefixes, and rejection of empty or surrogate codepoints (`D800`).
///
/// # Supported Entity Forms
///
/// - Mnemonic whitespace/control entities: `%CR;` (`\r`), `%LF;` (`\n`), `%SP;` (`' '`), `%HT;` (`\t`), `%NUL;` (`\0`)
/// - Literal percent escape: `%%` -> `%`
/// - Numeric character references: `%#xHH;` / `%#XHH;` (hex) and `%#DDD;` (decimal)
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
#[test]
fn test_replace_dfdl_entities_in_text() {
    // Exercise mnemonic entities (`\r`, `\n`, ` `, `\t`, `\0`), `%%` -> `%`,
    // hex char refs (`%#x41;` = `'A'`, `%#X43;` = `'C'`), decimal char ref (`%#66;` = `'B'`),
    // and trailing literal text (`"normal"`).
    let input = "%CR;%LF;%LF;%CR;%SP;%HT;%NUL;%%%#x41;%#66;%#X43;normal";
    let out = TdmlRunner::replace_dfdl_entities_in_text(input).unwrap();
    // Verify exact decoded string with control characters and ASCII letters in sequence.
    assert_eq!(out, "\r\n\n\r \t\0%ABCnormal");

    // Lone percent or unclosed prefix without ';' remains literal, while malformed closed
    // numeric entities return an error instead of being silently dropped.
    // Trailing `'%'` with no `;` is preserved verbatim.
    assert_eq!(TdmlRunner::replace_dfdl_entities_in_text("%").unwrap(), "%");
    // Unclosed numeric prefix `"%#x"` without `;` is preserved verbatim.
    assert_eq!(
        TdmlRunner::replace_dfdl_entities_in_text("%#x").unwrap(),
        "%#x"
    );
    // Empty hex/decimal numeric entities (`%#x;`, `%#;`) and UTF-16 surrogate (`0xD800`) must error.
    assert!(TdmlRunner::replace_dfdl_entities_in_text("%#x;").is_err());
    assert!(TdmlRunner::replace_dfdl_entities_in_text("%#;").is_err());
    assert!(TdmlRunner::replace_dfdl_entities_in_text("%#xD800;").is_err());
}

/// Verifies document byte/bit assembly across `hex`, `byte`, `text`, `bits`, `file`, and invalid part types.
///
/// Confirms sequential concatenation of `hex` and `byte` parts, DFDL entity expansion on
/// `text` parts (`replaceDFDLEntities="true"`), `MSBFirst` `bits` bit-packing, and explicit
/// error propagation for missing `file` paths and unknown `documentPart` types.
///
/// # Scenarios Covered
///
/// - `hex` + `byte` concatenation (`"DE AD BE EF"` + `"01 02"` -> 6 bytes)
/// - `text` with `replaceDFDLEntities="true"` (`"Hello%SP;World"` -> `"Hello World"`)
/// - `bits` with `MSBFirst` (`"10101010 01010101"` -> `[0xAA, 0x55]`, `16` bits)
/// - Missing `file` reference -> `"not found"` error
/// - Unknown `part_type` (`"raw"`) -> `"unknown documentPart type"` error
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_assemble_document_parts_comprehensive() {
    // Assemble adjacent `hex` and `byte` parts; spaces inside hex strings are ignored.
    // `hex` part contributes 4 bytes (`0xDE, 0xAD, 0xBE, 0xEF`).
    let hex_part = TdmlDocumentPart {
        part_type: String::from("hex"),
        content: String::from("DE AD BE EF"),
        bit_order: None,
        byte_order: None,
        encoding: None,
        replace_dfdl_entities: false,
    };
    // `byte` part aliases `hex` in TDML and appends 2 bytes (`0x01, 0x02`).
    let byte_part = TdmlDocumentPart {
        part_type: String::from("byte"),
        content: String::from("01 02"),
        bit_order: None,
        byte_order: None,
        encoding: None,
        replace_dfdl_entities: false,
    };
    // Verify sequential 6-byte concatenation without padding.
    let bytes = TdmlRunner::assemble_document_bytes(&[hex_part, byte_part]);
    assert_eq!(bytes, alloc::vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02]);

    // Text part with `replaceDFDLEntities="true"` expands `%SP;` into ASCII space (0x20).
    let text_part = TdmlDocumentPart {
        part_type: String::from("text"),
        content: String::from("Hello%SP;World"),
        bit_order: None,
        byte_order: None,
        encoding: Some(String::from("UTF-8")),
        replace_dfdl_entities: true,
    };
    // Verify UTF-8 encoding of `"Hello World"`.
    let bytes_txt = TdmlRunner::assemble_document_bytes(&[text_part]);
    assert_eq!(bytes_txt, b"Hello World");

    // Standard `MSBFirst` bits part packs 16 binary digits into `[0xAA, 0x55]` (16 bits).
    let bits_part = TdmlDocumentPart {
        part_type: String::from("bits"),
        content: String::from("10101010 01010101"),
        bit_order: Some(String::from("MSBFirst")),
        byte_order: None,
        encoding: None,
        replace_dfdl_entities: false,
    };
    // Assert both raw byte values (`0xAA`, `0x55`) and exact bit count (`16`).
    let (bits_bytes, total_bits) =
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[bits_part], None).unwrap();
    assert_eq!((bits_bytes, total_bits), (alloc::vec![0xAA, 0x55], 16));

    // Missing external `file` part must return an explicit `"not found"` error.
    let file_part = TdmlDocumentPart {
        part_type: String::from("file"),
        content: String::from("non_existent_file_xyz_123.bin"),
        bit_order: None,
        byte_order: None,
        encoding: None,
        replace_dfdl_entities: false,
    };
    // Confirm missing-file lookup fails cleanly with descriptive path diagnostic.
    let err =
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[file_part], None).unwrap_err();
    assert!(err.to_string().contains("not found"));

    // Unknown `documentPart` type (P2-5) must fail rather than being silently ignored.
    let other_part = TdmlDocumentPart {
        part_type: String::from("raw"),
        content: String::from("ABC"),
        bit_order: None,
        byte_order: None,
        encoding: None,
        replace_dfdl_entities: false,
    };
    // Confirm unsupported `part_type` `"raw"` yields `"unknown documentPart type"`.
    let other_err = TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[other_part], None)
        .unwrap_err();
    assert!(other_err.to_string().contains("unknown documentPart type"));
}

/// Verifies infoset XML parsing rules and edge cases in `TdmlRunner::compare_infoset_elements`.
///
/// Exercises `<dfdlInfoset>` unwrapping, `xsi:nil="true"` handling and invalid nil content
/// rejection, lexical integer/boolean/string preservation (leading zeros / `+` sign),
/// floating-point tolerance boundaries (`1e-6` for `Float`, `1e-14` for `Double`, none for
/// `String`), element QName mismatch detection, and rejection of blank expected XML.
///
/// # Comparison Rules Checked
///
/// - `DfdlValue::String` compares strictly lexically (`"1.00000001"` != `"1.0"`).
/// - `DfdlValue::Float` accepts differences within `1e-6` relative tolerance.
/// - `DfdlValue::Double` enforces `1e-14` relative tolerance (`1.000_000_1` fails, `1.0 + 1e-15` passes).
/// - Nilled elements cannot carry text or child elements, and `xsi:nil` accepts only XML booleans.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_parse_infoset_xml_and_comparison_edges() {
    // Nilled document wrapped in `<dfdlInfoset>` parses to `ElementState::Nil` and round-trips.
    // Note: `xsi:nil="true"` requires XMLSchema-instance namespace binding on `<root>`.
    let nil_xml = r#"<dfdlInfoset><root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/></dfdlInfoset>"#;
    let doc = TdmlRunner::parse_infoset_xml(nil_xml).unwrap();
    assert!(doc.root.as_ref().unwrap().state == ElementState::Nil);
    assert!(TdmlRunner::verify_infoset(&doc, nil_xml));

    // Non-boolean `xsi:nil` attribute value must be rejected.
    // Only `"true"`, `"false"`, `"1"`, and `"0"` are valid `xs:boolean` lexical values for `xsi:nil`.
    let bad_nil =
        r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="maybe"/>"#;
    assert!(TdmlRunner::parse_infoset_xml(bad_nil).is_err());

    // Nilled simple element carrying text content violates DFDL/XSD nil rules.
    // Per XML Schema Part 1 §3.2.7, a nilled element cannot have character children.
    let text_nil = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true">content</root>"#;
    assert!(TdmlRunner::parse_infoset_xml(text_nil).is_err());

    // Nilled complex element carrying child elements violates DFDL/XSD nil rules.
    // A nilled element must also have zero element children.
    let comp_nil = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"><child/></root>"#;
    assert!(TdmlRunner::parse_infoset_xml(comp_nil).is_err());

    // Verify inferred scalar kinds: booleans (`true`), `i32` (`42`), `i64` (`999999999999`),
    // and string prefixes (`0123`, `+0123`, `hello`) that must not lose leading `'0'` or `'+'`.
    let types_xml = r#"<root>
          <b>true</b>
          <n>42</n>
          <big>999999999999</big>
          <s_lead>0123</s_lead>
          <s_plus>+0123</s_plus>
          <s>hello</s>
        </root>"#;
    let doc_types = TdmlRunner::parse_infoset_xml(types_xml).unwrap();
    assert!(TdmlRunner::verify_infoset(&doc_types, types_xml));

    // Stringified numeric literals (`DfdlValue::String`) must compare lexically without float epsilon.
    // Even though `1.00000001` and `1.0` are within `1e-6`, untyped XML text is compared strictly.
    let f_str_doc1 = TdmlRunner::parse_infoset_xml("<root><f>1.00000001</f></root>").unwrap();
    let f_str_doc2 = TdmlRunner::parse_infoset_xml("<root><f>1.0</f></root>").unwrap();
    assert!(!TdmlRunner::compare_infoset_elements(
        f_str_doc1.root.as_ref().unwrap(),
        f_str_doc2.root.as_ref().unwrap()
    ));

    // `DfdlValue::Float` applies `1e-6` relative tolerance (`1.000_000_1` matches `1.0`).
    let mut f32_doc = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
    // Inject `DfdlValue::Float(1.000_000_1)` directly into child `<f>` to bypass lexical string inference.
    if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut f)) =
        f32_doc.root.as_mut().and_then(|r| r.children.first_mut())
    {
        f.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::Float(1.000_000_1));
    }
    // Difference `1e-7 <= 1e-6` passes under `Float` tolerance.
    assert!(TdmlRunner::compare_infoset_elements(
        f32_doc.root.as_ref().unwrap(),
        f_str_doc2.root.as_ref().unwrap()
    ));

    // `DfdlValue::Double` applies tighter `1e-14` tolerance: `1.000_000_1` is outside tolerance.
    let mut f64_far_doc = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
    if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut f)) = f64_far_doc
        .root
        .as_mut()
        .and_then(|r| r.children.first_mut())
    {
        f.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::Double(1.000_000_1));
    }
    // Difference `1e-7 > 1e-14` fails under `Double` tolerance.
    assert!(!TdmlRunner::compare_infoset_elements(
        f64_far_doc.root.as_ref().unwrap(),
        f_str_doc2.root.as_ref().unwrap()
    ));

    // `1.0 + 1e-15` (~5 ULPs above `1.0_f64`) exceeds the strict `<= 4` ULP tolerance (`AUD-010`),
    // whereas `1.0 + 4.0 * f64::EPSILON` (exactly 4 ULPs) matches `1.0`.
    let mut f64_near_doc = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
    if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut f)) = f64_near_doc
        .root
        .as_mut()
        .and_then(|r| r.children.first_mut())
    {
        f.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::Double(
            1.0 + 4.0 * f64::EPSILON,
        ));
    }
    // Difference of 4 ULPs passes under strict `Double` ULP tolerance.
    assert!(TdmlRunner::compare_infoset_elements(
        f64_near_doc.root.as_ref().unwrap(),
        f_str_doc2.root.as_ref().unwrap()
    ));
    if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut f)) = f64_near_doc
        .root
        .as_mut()
        .and_then(|r| r.children.first_mut())
    {
        f.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::Double(1.0 + 1e-15));
    }
    // Difference of ~5 ULPs (`1e-15`) fails under strict `<= 4` ULP tolerance.
    assert!(!TdmlRunner::compare_infoset_elements(
        f64_near_doc.root.as_ref().unwrap(),
        f_str_doc2.root.as_ref().unwrap()
    ));

    // Distinct float values (`1.000_000_1` vs `2.5`) must fail comparison.
    // Well outside `1e-6` relative tolerance, confirming tolerance does not over-accept.
    let f_doc3 = TdmlRunner::parse_infoset_xml("<root><f>2.5</f></root>").unwrap();
    // Assert `1.000_000_1` != `2.5`.
    assert!(!TdmlRunner::compare_infoset_elements(
        f32_doc.root.as_ref().unwrap(),
        f_doc3.root.as_ref().unwrap()
    ));

    // Distinct root local names (`root` vs `different`) must fail comparison.
    // Root QName local-name mismatch rejects even before comparing child lists.
    let name_doc = TdmlRunner::parse_infoset_xml("<different/>").unwrap();
    assert!(!TdmlRunner::compare_infoset_elements(
        f32_doc.root.as_ref().unwrap(),
        name_doc.root.as_ref().unwrap()
    ));

    // Empty or whitespace-only expected XML must fail verification rather than silently passing.
    // Guards against accidental no-op verification when expected infoset text is blank.
    assert!(!TdmlRunner::verify_infoset(&doc_types, "   "));
}

/// Verifies basic `<tdml:testSuite>` parsing, parser/unparser case execution, and `TdmlReport` tracking.
///
/// Parses a suite containing one `<tdml:defineSchema>`, one `<tdml:parserTestCase>`, and one
/// `<tdml:unparserTestCase>`, executes `TdmlRunner::run_suite`, and checks `TdmlReport::add_failure`.
///
/// # Suite Elements Verified
///
/// - `<tdml:defineSchema name="s1">`: registered in `suite.embedded_schemas` (`len == 1`).
/// - `<tdml:parserTestCase name="test_p1">`: verifies `"Hello"` parses to `<root>Hello</root>`.
/// - `<tdml:unparserTestCase name="test_u1">`: verifies `<root>World</root>` unparses to `"World"`.
/// - `TdmlReport::add_failure`: increments `failed` and appends to `failure_messages`.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_suite_parsing_and_report() {
    // Minimal suite pairing an explicit-length string schema with one parser and one unparser case.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://daffodil.apache.org/tdml"
          xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
          suiteName="SimpleSuite">
          <tdml:defineSchema name="s1">
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
            </xs:schema>
          </tdml:defineSchema>
          <tdml:parserTestCase name="test_p1" root="root" model="s1">
            <tdml:document>
              <tdml:documentPart type="text">Hello</tdml:documentPart>
            </tdml:document>
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <root>Hello</root>
              </tdml:dfdlInfoset>
            </tdml:infoset>
          </tdml:parserTestCase>
          <tdml:unparserTestCase name="test_u1" root="root" model="s1">
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <root>World</root>
              </tdml:dfdlInfoset>
            </tdml:infoset>
            <tdml:document>
              <tdml:documentPart type="text">World</tdml:documentPart>
            </tdml:document>
          </tdml:unparserTestCase>
        </tdml:testSuite>"#;

    // Parse suite structure and verify metadata counts.
    // Expect `suiteName="SimpleSuite"`, 2 test cases (`test_p1`, `test_u1`), and 1 schema (`s1`).
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    assert_eq!(suite.suite_name, "SimpleSuite");
    assert_eq!(suite.test_cases.len(), 2);
    assert_eq!(suite.embedded_schemas.len(), 1);

    // Execute both test cases and verify clean pass counts (`passed == 2`, `failed == 0`).
    // Test case `test_p1` exercises parser verification; `test_u1` exercises unparser output.
    let report = TdmlRunner::run_suite(&suite, "");
    assert_eq!(report.passed, 2);
    assert_eq!(report.failed, 0);

    // Verify `TdmlReport::add_failure` increments `failed` and records the diagnostic string.
    // Start from a clean `TdmlReport::default()` and inject a single failure message.
    let mut rep = TdmlReport::default();
    rep.add_failure(String::from("failure reason"));
    // Verify counter and stored failure message list stay synchronized.
    assert_eq!(rep.failed, 1);
    assert_eq!(rep.failure_messages.len(), 1);
}

/// Verifies XML file encoding detection in `read_xml_file_to_string` across BOM and BOM-less files.
///
/// Creates temporary files in a unique temp directory to test UTF-8 with BOM (`EF BB BF`),
/// UTF-16 BE with BOM (`FE FF`), UTF-16 LE with BOM (`FF FE`), BOM-less UTF-16 BE/LE using
/// XML declaration heuristics, and lossy UTF-8 fallback for arbitrary non-UTF-8 bytes.
///
/// # BOM & Heuristic Rules Tested
///
/// - `EF BB BF` -> UTF-8 with BOM stripped
/// - `FE FF` -> UTF-16 BE with BOM stripped
/// - `FF FE` -> UTF-16 LE with BOM stripped
/// - `00 3C 00 3F` (`"<?..."`) -> BOM-less UTF-16 BE
/// - `3C 00 3F 00` (`"<?..."`) -> BOM-less UTF-16 LE
/// - Invalid bytes (`[0x80, 0x81]`) -> lossy UTF-8 replacement string
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[test]
fn test_tdml_xml_encoding_detection() {
    // Create an isolated temporary directory keyed by PID and nanosecond timestamp.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("tdml_test_{}_{}", std::process::id(), nanos));
    let _ = std::fs::create_dir_all(&dir);

    // UTF-8 BOM (`0xEF 0xBB 0xBF`) is stripped when decoding to `String`.
    // Write 3-byte BOM + ASCII payload, decode via `read_xml_file_to_string`, and clean up.
    let p_utf8_bom = dir.join("test_utf8_bom.xml");
    let mut data_utf8_bom = alloc::vec![0xEF, 0xBB, 0xBF];
    data_utf8_bom.extend_from_slice(b"<root>hello</root>");
    std::fs::write(&p_utf8_bom, data_utf8_bom).unwrap();
    let res_utf8_bom = read_xml_file_to_string(&p_utf8_bom).unwrap();
    assert_eq!(res_utf8_bom, "<root>hello</root>");
    let _ = std::fs::remove_file(&p_utf8_bom);

    // UTF-16 BE BOM (`0xFE 0xFF`) decodes big-endian code units and drops the BOM.
    // Encode UTF-16 code units in network (big-endian) byte order after the 2-byte BOM.
    let p_utf16_be_bom = dir.join("test_utf16_be_bom.xml");
    let mut data_utf16_be_bom = alloc::vec![0xFE, 0xFF];
    for b in "<root>be_bom</root>".encode_utf16() {
        data_utf16_be_bom.extend_from_slice(&b.to_be_bytes());
    }
    std::fs::write(&p_utf16_be_bom, data_utf16_be_bom).unwrap();
    let res_utf16_be_bom = read_xml_file_to_string(&p_utf16_be_bom).unwrap();
    assert_eq!(res_utf16_be_bom, "<root>be_bom</root>");
    let _ = std::fs::remove_file(&p_utf16_be_bom);

    // UTF-16 LE BOM (`0xFF 0xFE`) decodes little-endian code units and drops the BOM.
    // Encode UTF-16 code units in little-endian byte order after the 2-byte BOM.
    let p_utf16_le_bom = dir.join("test_utf16_le_bom.xml");
    let mut data_utf16_le_bom = alloc::vec![0xFF, 0xFE];
    for b in "<root>le_bom</root>".encode_utf16() {
        data_utf16_le_bom.extend_from_slice(&b.to_le_bytes());
    }
    std::fs::write(&p_utf16_le_bom, data_utf16_le_bom).unwrap();
    let res_utf16_le_bom = read_xml_file_to_string(&p_utf16_le_bom).unwrap();
    assert_eq!(res_utf16_le_bom, "<root>le_bom</root>");
    let _ = std::fs::remove_file(&p_utf16_le_bom);

    // BOM-less UTF-16 BE is detected via leading `0x00 0x3C` (`<`) pattern.
    // Leading `0x00 0x3C 0x00 0x3F` (`"<?"`) identifies big-endian UTF-16 without a BOM.
    let p_utf16_be = dir.join("test_utf16_be.xml");
    let mut data_utf16_be = alloc::vec![];
    for b in "<?xml version=\"1.0\"?><root>be</root>".encode_utf16() {
        data_utf16_be.extend_from_slice(&b.to_be_bytes());
    }
    std::fs::write(&p_utf16_be, data_utf16_be).unwrap();
    let res_utf16_be = read_xml_file_to_string(&p_utf16_be).unwrap();
    assert_eq!(res_utf16_be, "<?xml version=\"1.0\"?><root>be</root>");
    let _ = std::fs::remove_file(&p_utf16_be);

    // BOM-less UTF-16 LE is detected via leading `0x3C 0x00` (`<`) pattern.
    // Leading `0x3C 0x00 0x3F 0x00` (`"<?"`) identifies little-endian UTF-16 without a BOM.
    let p_utf16_le = dir.join("test_utf16_le.xml");
    let mut data_utf16_le = alloc::vec![];
    for b in "<?xml version=\"1.0\"?><root>le</root>".encode_utf16() {
        data_utf16_le.extend_from_slice(&b.to_le_bytes());
    }
    std::fs::write(&p_utf16_le, data_utf16_le).unwrap();
    let res_utf16_le = read_xml_file_to_string(&p_utf16_le).unwrap();
    assert_eq!(res_utf16_le, "<?xml version=\"1.0\"?><root>le</root>");
    let _ = std::fs::remove_file(&p_utf16_le);

    // Invalid UTF-8 bytes without a UTF-16 signature fall back to lossy UTF-8 replacement.
    // Lone continuation bytes `0x80 0x81` decode to U+FFFD replacement characters.
    let p_lossy = dir.join("test_lossy.xml");
    std::fs::write(&p_lossy, alloc::vec![0x80, 0x81]).unwrap();
    let res_lossy = read_xml_file_to_string(&p_lossy).unwrap();
    assert!(!res_lossy.is_empty());
    let _ = std::fs::remove_file(&p_lossy);

    // Clean up the temporary test directory.
    let _ = std::fs::remove_dir_all(&dir);
}

/// Verifies `<tdml:defineConfig>` parsing, external variable bindings, tunables, and mixed document parts.
///
/// Parses a TDML suite declaring two `<tdml:defineConfig>` blocks (`cfgB` and `cfgA` with
/// CDATA variable bindings and `maxFieldContentLengthInBytes`), an embedded schema with
/// external `<dfdl:defineVariable>` declarations, a mixed `text`+`byte` parser case, an
/// expected parse error case, and an `IBMdefined/GeneralPurposeFormat.xsd` missing-model case.
///
/// # Config Precedence & Bindings
///
/// Confirms that both `<tdml:defineConfig>` blocks are indexed in `suite.configs`,
/// CDATA and plain-text `<tdml:bind>` variable values are collected, and
/// `config="cfgA"` applies its tunables (`maxFieldContentLengthInBytes=2048`) to `tc_parts`.
///
/// # Suite Cases Covered
///
/// - `tc_parts`: references `config="cfgA"`, mixes `text` (`"AB"`) and `byte` (`"43 44"` = `"CD"`)
///   to produce `"ABCD"`, and includes an extra attribute `myAttr="123"` ignored in infoset matching.
/// - `tc_err`: short input `"ZZ"` for `length="4"` triggers expected `"Parse Error"`.
/// - `tc_ibm_model`: missing `IBMdefined/GeneralPurposeFormat.xsd` model triggers expected `"Error"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_config_and_document_parts() {
    // TDML suite exercising config bindings, tunables, mixed parts, and expected errors.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://daffodil.apache.org/tdml"
          xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
          xmlns:ex="http://example.com"
          suiteName="ConfigSuite">
          <tdml:defineConfig name="cfgB">
            <tdml:externalVariableBindings>
              <tdml:bind name="ex:v_cdata"><![CDATA[initial_cdata]]></tdml:bind>
            </tdml:externalVariableBindings>
          </tdml:defineConfig>
          <tdml:defineConfig name="cfgA">
            <tdml:externalVariableBindings>
              <tdml:bind name="ex:v1">val1</tdml:bind>
              <tdml:bind name="ex:v2"><![CDATA[cdata_val]]></tdml:bind>
            </tdml:externalVariableBindings>
            <tdml:tunables>
              <maxFieldContentLengthInBytes>2048</maxFieldContentLengthInBytes>
            </tdml:tunables>
          </tdml:defineConfig>
          <tdml:defineSchema name="s_cfg">
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="http://example.com" elementFormDefault="unqualified">
              <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:defineVariable name="v1" type="xs:string" external="true"/>
                  <dfdl:defineVariable name="v2" type="xs:string" external="true"/>
                </xs:appinfo>
              </xs:annotation>
              <xs:element name="elem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>
          </tdml:defineSchema>
          <tdml:parserTestCase name="tc_parts" root="elem" model="s_cfg" config="cfgA">
            <tdml:document>
              <tdml:documentPart type="text" replaceDFDLEntities="true" encoding="utf-8">AB</tdml:documentPart>
              <tdml:documentPart type="byte" bitOrder="mostSignificantBitFirst" byteOrder="bigEndian">43 44</tdml:documentPart>
            </tdml:document>
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <elem myAttr="123">ABCD</elem>
              </tdml:dfdlInfoset>
            </tdml:infoset>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_err" root="elem" model="s_cfg">
            <tdml:document>
              <tdml:documentPart type="text">ZZ</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error><![CDATA[Parse Error]]></tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_ibm_model" root="elem" model="IBMdefined/GeneralPurposeFormat.xsd">
            <tdml:document>
              <tdml:documentPart type="text">ZZ</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>Error</tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
        </tdml:testSuite>"#;

    // Parse suite and confirm both `defineConfig` entries and default external bindings loaded.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    // Verify suite metadata name, 2 configs (`cfgB`, `cfgA`), and 2 default external bindings.
    assert_eq!(suite.suite_name, "ConfigSuite");
    assert_eq!(suite.configs.len(), 2);
    assert_eq!(suite.external_variable_bindings.len(), 2);

    // All 3 test cases (`tc_parts`, `tc_err`, `tc_ibm_model`) must pass.
    // Note: `tc_ibm_model` passes because it explicitly declares `<tdml:error>Error</tdml:error>`.
    let report = TdmlRunner::run_suite(&suite, "");
    assert_eq!(
        report.passed, 3,
        "Expected 3 passed, got {:?} (failures: {:?})",
        report, report.failure_messages
    );
}

/// Verifies runner error/failure paths for missing files, infoset mismatches, mixed bitOrder, and debug flags.
///
/// Enables `TDML_DEBUG` and `TDML_DEBUG_COMPARE` while running a 14-case suite covering
/// missing `<tdml:documentPart type="file">`, root name mismatch, inconsistent `bitOrder`
/// across parts, missing `<tdml:infoset>`, malformed unparser infoset XML, unparser output
/// length mismatches, missing external schema models, and expected-error substring mismatches.
///
/// # Runner Diagnostic Behavior
///
/// - Sets `TDML_DEBUG=1` and `TDML_DEBUG_COMPARE=1` to exercise cluster summary output
///   and detailed infoset diff logging, then clears both environment variables afterward.
/// - Supplies `Some(Path::new("."))` as `base_dir` so relative `<tdml:documentPart type="file">`
///   lookups execute real filesystem resolution paths and emit `"was not found"` errors.
///
/// # Expected Outcome Matrix (5 Pass, 9 Fail)
///
/// | Test Case | Expected Outcome | Reason |
/// | :--- | :--- | :--- |
/// | `tc_file_err_expected` | Pass | Missing file error matches `"was not found"` |
/// | `tc_file_err_unexpected` | Fail | Missing file error with no `<tdml:errors>` |
/// | `tc_compare_name_mismatch` | Fail | Actual `<fElem>` != expected `<otherElem>` |
/// | `tc_distinct_bos` | Pass | Conflicting `bitOrder` matches `"Must specify bitOrder"` |
/// | `tc_no_infoset` | Fail | Parser case lacks both infoset and errors |
/// | `tc_unp_file_err_exp` | Pass | Unparser missing file matches `"was not found"` |
/// | `tc_unp_file_err_unexp` | Fail | Unparser missing file with no `<tdml:errors>` |
/// | `tc_unp_len_diff_exp` | Pass | Unparsed 4 bytes vs 2 expected matches length mismatch |
/// | `tc_unp_no_infoset` | Fail | Unparser case lacks input `<tdml:infoset>` |
/// | `tc_unp_bad_infoset_exp` | Pass | Malformed XML `<unclosed` matches `"unclosed"` |
/// | `tc_unp_bad_infoset_unexp` | Fail | Malformed XML `<unclosed` with no `<tdml:errors>` |
/// | `tc_exp_unp_err_succ` | Fail | Expected `"ShouldFail"` error did not occur |
/// | `tc_schema_comp_fail` | Fail | Missing schema file `nonExistentSchema.xsd` |
/// | `tc_err_msg_mismatch` | Fail | Missing file error does not match expected string |
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_runner_file_part_and_debug_clusters() {
    // Enable runner debug and comparison diagnostic output during this test.
    std::env::set_var("TDML_DEBUG", "1");
    std::env::set_var("TDML_DEBUG_COMPARE", "1");

    // Build a 14-case suite spanning 5 expected-failure/success passes and 9 failing diagnostics.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://daffodil.apache.org/tdml"
          xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
          suiteName="FileAndDebugSuite">
          <tdml:defineSchema name="s_f">
            <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:element name="fElem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>
          </tdml:defineSchema>
          <tdml:parserTestCase name="tc_file_err_expected" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="file">non_existent_file_xyz.dat</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>was not found</tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_file_err_unexpected" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="file">non_existent_file_abc.dat</tdml:documentPart>
            </tdml:document>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_compare_name_mismatch" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="text">AAAA</tdml:documentPart>
            </tdml:document>
            <tdml:infoset>
              <tdml:dfdlInfoset>
                <otherElem>ZZZZ</otherElem>
              </tdml:dfdlInfoset>
            </tdml:infoset>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_distinct_bos" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="bits" bitOrder="mostSignificantBitFirst">1010</tdml:documentPart>
              <tdml:documentPart type="bits" bitOrder="leastSignificantBitFirst">0101</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>Must specify bitOrder</tdml:error>
            </tdml:errors>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_no_infoset" root="fElem" model="s_f">
            <tdml:document>
              <tdml:documentPart type="text">PASS</tdml:documentPart>
            </tdml:document>
          </tdml:parserTestCase>
          <tdml:unparserTestCase name="tc_unp_file_err_exp" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document>
              <tdml:documentPart type="file">unp_missing_1.dat</tdml:documentPart>
            </tdml:document>
            <tdml:errors>
              <tdml:error>was not found</tdml:error>
            </tdml:errors>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_file_err_unexp" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document>
              <tdml:documentPart type="file">unp_missing_2.dat</tdml:documentPart>
            </tdml:document>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_len_diff_exp" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PA</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>doesn't match expected length</tdml:error></tdml:errors>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_no_infoset" root="fElem" model="s_f">
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_bad_infoset_exp" root="fElem" model="s_f">
            <tdml:infoset><![CDATA[<unclosed]]></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>unclosed</tdml:error></tdml:errors>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_unp_bad_infoset_unexp" root="fElem" model="s_f">
            <tdml:infoset><![CDATA[<unclosed]]></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
          </tdml:unparserTestCase>
          <tdml:unparserTestCase name="tc_exp_unp_err_succ" root="fElem" model="s_f">
            <tdml:infoset><tdml:dfdlInfoset><fElem>PASS</fElem></tdml:dfdlInfoset></tdml:infoset>
            <tdml:document><tdml:documentPart type="text">PASS</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>ShouldFail</tdml:error></tdml:errors>
          </tdml:unparserTestCase>
          <tdml:parserTestCase name="tc_schema_comp_fail" root="badElem" model="nonExistentSchema.xsd">
            <tdml:document><tdml:documentPart type="text">1</tdml:documentPart></tdml:document>
          </tdml:parserTestCase>
          <tdml:parserTestCase name="tc_err_msg_mismatch" root="fElem" model="s_f">
            <tdml:document><tdml:documentPart type="file">non_existent_file_xyz.dat</tdml:documentPart></tdml:document>
            <tdml:errors><tdml:error>someNonExistentExpectedString</tdml:error></tdml:errors>
          </tdml:parserTestCase>
        </tdml:testSuite>"#;

    // Run suite with `.` as the filesystem base directory and validate pass/fail partition.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let report = TdmlRunner::run_suite_with_base_dir(&suite, "", Some(std::path::Path::new(".")));
    // Assert 5 expected-error cases passed and 9 unexpected-error / missing-expectation cases failed.
    assert_eq!(report.passed, 5);
    assert_eq!(report.failed, 9);
    // Parser and unparser cases lacking both infoset and `<tdml:errors>` must fail explicitly.
    // Confirm `tc_no_infoset` failure diagnostic is recorded in `failure_messages`.
    assert!(
        report
            .failure_messages
            .iter()
            .any(|m| m.contains("tc_no_infoset")),
        "expected tc_no_infoset to fail without an infoset or error"
    );
    // Confirm `tc_unp_no_infoset` failure diagnostic is recorded in `failure_messages`.
    assert!(
        report
            .failure_messages
            .iter()
            .any(|m| m.contains("tc_unp_no_infoset")),
        "expected tc_unp_no_infoset to fail without an infoset"
    );

    // Clean up process-wide debug env vars so subsequent tests stay quiet.
    std::env::remove_var("TDML_DEBUG");
    std::env::remove_var("TDML_DEBUG_COMPARE");
}

/// Verifies semantic and substring precision of `TdmlRunner::matches_expected_error`.
///
/// Ensures `DFDLErrorKind::SchemaDefinition` matches `"Schema Definition Error"` and its
/// specific message text, `DFDLErrorKind::Parse` matches `"Parse Error"` and its message,
/// and neither matches unrelated text or the other error kind's category label.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_matches_expected_error_precision() {
    use dfdl_core::error::{DFDLError, DFDLErrorKind};

    // Construct representative Schema Definition and Parse errors.
    let sde = DFDLError::new(
        DFDLErrorKind::SchemaDefinition,
        "Property separator cannot be empty string",
    );
    let pe = DFDLError::new(
        DFDLErrorKind::Parse,
        "Delimiter not found while parsing Field2",
    );

    // 1. Semantic category header match ("Schema Definition Error" / "Parse Error").
    // Each `DFDLErrorKind` maps to its canonical Daffodil error category prefix.
    assert!(TdmlRunner::matches_expected_error(
        &sde,
        &[String::from("Schema Definition Error")]
    ));
    assert!(TdmlRunner::matches_expected_error(
        &pe,
        &[String::from("Parse Error")]
    ));

    // 2. Specific message substring match against error text.
    // Verifies partial substrings match anywhere inside the formatted diagnostic message.
    assert!(TdmlRunner::matches_expected_error(
        &sde,
        &[String::from("separator cannot be empty")]
    ));
    assert!(TdmlRunner::matches_expected_error(
        &pe,
        &[String::from("Delimiter not found")]
    ));

    // 3. Unrelated strings and cross-kind headers must return `false`.
    // Prevents a `Parse` error from satisfying a `Schema Definition Error` expectation.
    assert!(!TdmlRunner::matches_expected_error(
        &sde,
        &[String::from("TotallyUnrelatedErrorString")]
    ));
    assert!(!TdmlRunner::matches_expected_error(
        &pe,
        &[String::from("Schema Definition Error")]
    ));
}

/// Verifies strict infoset comparison semantics and TDML normalization edge cases.
///
/// Tests rejection of substring mismatches, leading-zero mismatches (`"01"` vs `"1"`),
/// non-empty vs empty elements, empty `DfdlValue::String("")` matching `<v/>`, IEEE-754 `NaN`
/// equivalence, leaf whitespace preservation, XML 1.0 Private Use Area (`\u{E000}`) remapping
/// for NUL (`\0`), `Z` vs `+00:00` UTC calendar equivalence, contiguous bit packing across
/// unaligned `bits`+`byte`+`bits` parts, and XML 1.0 §2.11 EOL normalization (`\r\n`/`\r` -> `\n`).
///
/// # Normalization Rules Covered
///
/// - Substring bypass prevention: `"WRONG"` != `"EXPECTED"`.
/// - Leading-zero preservation: `"01"` (string) != `"1"` (integer).
/// - Empty string parity: `DfdlValue::String("")` == `<v/>`, whereas `"abc"` != `<v/>`.
/// - `NaN` identity: `DfdlValue::Double(f64::NAN)` == `<f>NaN</f>`, `<f>NaN</f>` != `<f>1.0</f>`.
/// - Whitespace preservation: 6 spaces inside `<spaces>` remain 6 spaces.
/// - Control-char PUA mapping: `\0\0\0` == `\u{E000}\u{E000}\u{E000}`.
/// - UTC offset normalization: `2003-10-11T22:14:15Z` == `2003-10-11T22:14:15+00:00`.
/// - Unaligned packing: 7b + 24b + 1b = 32b (`[0x07, 0xFF, 0xFF, 0xFE]`).
/// - XML 1.0 EOL normalization: `\r\n` / `\r` -> `\n` without misclassifying `"e3"` as float exponent.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[test]
fn test_verify_infoset_strict_no_substring_bypass() {
    use dfdl_core::infoset::tree::InfosetNode;
    use dfdl_core::infoset::value::DfdlValue;

    // Distinct element values (`WRONG` vs `EXPECTED`) must fail.
    let actual = TdmlRunner::parse_infoset_xml("<root><field>WRONG</field></root>").unwrap();
    assert!(!TdmlRunner::verify_infoset(
        &actual,
        "<root><field>EXPECTED</field></root>"
    ));

    // Leading zero `"01"` parses as a string and must not match numeric `"1"`.
    let lead_zero = TdmlRunner::parse_infoset_xml("<root><s>01</s></root>").unwrap();
    assert!(!TdmlRunner::verify_infoset(
        &lead_zero,
        "<root><s>1</s></root>"
    ));

    // Non-empty string `"abc"` must not match self-closing `<v/>`.
    let non_empty = TdmlRunner::parse_infoset_xml("<root><v>abc</v></root>").unwrap();
    assert!(!TdmlRunner::verify_infoset(&non_empty, "<root><v/></root>"));

    // Empty `DfdlValue::String("")` matches empty XML element `<v/>`.
    // Note: `<v/>` in expected XML parses as an empty simple element (`String("")`).
    let mut empty_str_doc = TdmlRunner::parse_infoset_xml("<root><v/></root>").unwrap();
    if let Some(ref mut r) = empty_str_doc.root {
        if let Some(InfosetNode::Element(ref mut v)) = r.children.first_mut() {
            v.state = ElementState::Value(DfdlValue::String(String::new()));
        }
    }
    // Assert empty actual string equals empty `<v/>` expectation.
    assert!(TdmlRunner::verify_infoset(
        &empty_str_doc,
        "<root><v/></root>"
    ));

    // `f64::NAN` matches `"NaN"` in expected infoset XML, and `"NaN"` never matches `"1.0"`.
    // Exercises IEEE-754 special-case handling since `f64::NAN != f64::NAN` under `==`.
    let nan_a = TdmlRunner::parse_infoset_xml("<root><f>NaN</f></root>").unwrap();
    let mut nan_b = TdmlRunner::parse_infoset_xml("<root><f/></root>").unwrap();
    if let Some(ref mut r) = nan_b.root {
        if let Some(InfosetNode::Element(ref mut f)) = r.children.first_mut() {
            f.state = ElementState::Value(DfdlValue::Double(f64::NAN));
        }
    }
    // `DfdlValue::Double(f64::NAN)` matches `"NaN"`, while `"NaN"` rejects `"1.0"`.
    assert!(TdmlRunner::verify_infoset(
        &nan_b,
        "<root><f>NaN</f></root>"
    ));
    assert!(!TdmlRunner::verify_infoset(
        &nan_a,
        "<root><f>1.0</f></root>"
    ));

    // Leaf-element whitespace is preserved verbatim without trimming.
    // Six ASCII spaces inside `<spaces>` must remain `"      "` (6 spaces).
    let spaces_doc = TdmlRunner::parse_infoset_xml("<root><spaces>      </spaces></root>").unwrap();
    let InfosetNode::Element(spaces_child) =
        spaces_doc.root.as_ref().unwrap().children.first().unwrap();
    assert_eq!(
        spaces_child.state,
        ElementState::Value(DfdlValue::String("      ".to_string()))
    );

    // Raw NUL (`\0`) in infoset strings matches XML 1.0 PUA `\u{E000}` representation.
    // XML 1.0 forbids U+0000, so DFDL infoset XML encodes NUL as U+E000 (`&#xE000;`).
    let mut raw_nul_doc = TdmlRunner::parse_infoset_xml("<root><foo/></root>").unwrap();
    if let Some(ref mut r) = raw_nul_doc.root {
        if let Some(InfosetNode::Element(ref mut foo)) = r.children.first_mut() {
            foo.state = ElementState::Value(DfdlValue::String("\0\0\0".to_string()));
        }
    }
    // Three NUL bytes match three U+E000 codepoints in expected infoset XML.
    assert!(TdmlRunner::verify_infoset(
        &raw_nul_doc,
        "<root><foo>\u{E000}\u{E000}\u{E000}</foo></root>"
    ));

    // UTC `Z` suffix and `+00:00` offset normalize to equal `xs:dateTime` instants.
    let mut dt_doc = TdmlRunner::parse_infoset_xml("<root><ts/></root>").unwrap();
    if let Some(ref mut r) = dt_doc.root {
        if let Some(InfosetNode::Element(ref mut ts)) = r.children.first_mut() {
            ts.state = ElementState::Value(DfdlValue::DateTime("2003-10-11T22:14:15Z".into()));
        }
    }
    // Verify `"2003-10-11T22:14:15Z"` equals `"2003-10-11T22:14:15+00:00"`.
    assert!(TdmlRunner::verify_infoset(
        &dt_doc,
        "<root><ts>2003-10-11T22:14:15+00:00</ts></root>"
    ));

    // Continuous bit/byte packing across unaligned parts:
    //
    // ```text
    // Part 1 (bits, 7b):   0000011
    // Part 2 (byte, 24b):  11111111 11111111 11111111  (0xFFFFFF)
    // Part 3 (bits, 1b):   0
    // Packed (32b):        [00000111, 11111111, 11111111, 11111110]
    //                    = [0x07,     0xFF,     0xFF,     0xFE]
    // ```
    let unaligned_parts = alloc::vec![
        TdmlDocumentPart {
            part_type: "bits".to_string(),
            content: "0000011".to_string(),
            encoding: None,
            replace_dfdl_entities: false,
            bit_order: None,
            byte_order: None,
        },
        TdmlDocumentPart {
            part_type: "byte".to_string(),
            content: "FFFFFF".to_string(),
            encoding: None,
            replace_dfdl_entities: false,
            bit_order: None,
            byte_order: None,
        },
        TdmlDocumentPart {
            part_type: "bits".to_string(),
            content: "0".to_string(),
            encoding: None,
            replace_dfdl_entities: false,
            bit_order: None,
            byte_order: None,
        },
    ];
    let (packed_bytes, packed_bits) =
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&unaligned_parts, None).unwrap();
    assert_eq!(packed_bits, 32);
    assert_eq!(packed_bytes, alloc::vec![0x07, 0xFF, 0xFF, 0xFE]);

    // XML 1.0 §2.11 EOL normalization (\r\n / \r -> \n) in expected string infosets
    // including strings containing '.' and 'e' (must not trigger float lexical matching)
    let mut eol_doc = TdmlRunner::parse_infoset_xml("<root><s/></root>").unwrap();
    if let Some(ref mut r) = eol_doc.root {
        if let Some(InfosetNode::Element(ref mut s)) = r.children.first_mut() {
            s.state =
                ElementState::Value(DfdlValue::String("hello.world\r\nline2\re3".to_string()));
        }
    }
    // `\r\n` and `\r` in actual value match `\n` in expected XML; `e3` vs `e4` still fails.
    assert!(TdmlRunner::verify_infoset(
        &eol_doc,
        "<root><s>hello.world\nline2\ne3</s></root>"
    ));
    assert!(!TdmlRunner::verify_infoset(
        &eol_doc,
        "<root><s>hello.world\nline2\ne4</s></root>"
    ));
}

/// Verifies that an explicit-length complex element's terminator does not prematurely terminate children.
///
/// Element `root` has `dfdl:lengthKind="explicit"`, `dfdl:length="9"`, and
/// `dfdl:terminator="%ES; END"`, wrapping a comma-separated sequence of unbounded `value` strings.
/// Parsing `"1,2,3,4,5END"` (9 content bytes + 3-byte terminator `"END"`) yields all 5 children.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
#[test]
fn test_explicit_length_complex_terminator_does_not_terminate_children() {
    // Explicit 9-byte complex container followed by `"END"` terminator:
    //
    // ```text
    // Bytes [0..9): "1,2,3,4,5"  -> delimited sequence children: ["1", "2", "3", "4", "5"]
    // Bytes [9..12): "END"       -> root dfdl:terminator
    // ```
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited" separator="" initiator="" terminator="" emptyValueDelimiterPolicy="both"/>
            <xs:element name="root" dfdl:lengthKind="explicit" dfdl:length="9" dfdl:terminator="%ES; END">
                <xs:complexType>
                    <xs:sequence dfdl:separator=",">
                        <xs:element name="value" type="xs:string" maxOccurs="unbounded"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Compile schema and parse 12-byte input `"1,2,3,4,5END"`.
    let schema = SchemaCompiler::compat().compile_str(xml).unwrap();
    let bytes = b"1,2,3,4,5END";
    let mut reader = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    reader.set_bit_limit(Some(bytes.len() * 8));
    // Run `ParserEngine` across the 12-byte input `"1,2,3,4,5END"`.
    // Note: `bit_limit` stops exactly after `"END"`, matching DFDL EOF boundaries.
    let doc = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    let root = doc.root.as_ref().unwrap();
    // Confirm all 5 comma-separated `<value>` elements (`"1"`..`"5"`) were emitted.
    assert_eq!(root.children.len(), 5);
}

/// Verifies `separatorSuppressionPolicy="anyEmpty"` on an optional complex array over blank vs comma lines.
///
/// With postfix `%NL;` record separators and infix `,` item separators, `"a,b\n,,,\nc\n\n"`
/// contains 3 non-empty records (`"a,b"`, `",,,"`, `"c"`) plus a trailing blank line (`\n\n`)
/// that must be skipped without adding a 4th empty `record`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
#[test]
fn test_optional_complex_array_skips_blank_line_keeps_commas() {
    // Nested sequence: postfix `%NL;` lines of optional `record` elements containing infix `,` items.
    //
    // ```text
    // Line 1: "a,b\n"  -> record 1 (items: "a", "b")
    // Line 2: ",,,\n"  -> record 2 (infix commas preserved)
    // Line 3: "c\n"    -> record 3 (item: "c")
    // Line 4: "\n"     -> empty line suppressed under anyEmpty
    // ```
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited" separator="" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" emptyValueDelimiterPolicy="both"/>
            <xs:element name="file">
                <xs:complexType>
                    <xs:sequence dfdl:separator="%NL;" dfdl:separatorPosition="postfix">
                        <xs:element name="record" minOccurs="0" maxOccurs="unbounded">
                            <xs:complexType>
                                <xs:sequence dfdl:separator=",">
                                    <xs:element name="item" type="xs:string" minOccurs="0" maxOccurs="unbounded"/>
                                </xs:sequence>
                            </xs:complexType>
                        </xs:element>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Parse 3 populated records plus trailing empty line (`\n\n`).
    let schema = SchemaCompiler::compat().compile_str(xml).unwrap();
    let bytes = b"a,b\n,,,\nc\n\n";
    let mut reader = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    reader.set_bit_limit(Some(bytes.len() * 8));
    // Only the 3 non-empty records (`a,b`, `,,,`, `c`) should appear in the infoset.
    // The final blank line `\n` is suppressed as an absent optional complex occurrence.
    let doc = ParserEngine::new(&schema, &mut reader)
        .parse_document()
        .unwrap();
    let root = doc.root.as_ref().unwrap();
    // Assert `file` has 3 `record` children (`a,b`, `,,,`, and `c`).
    assert_eq!(root.children.len(), 3);
}

/// Verifies Pass-1 XML attribute character reference decoding and CDATA preservation in TDML parsing.
///
/// Confirms that `&#x0A;` inside an embedded schema attribute (`dfdl:inputValueCalc`) is
/// decoded to a literal newline (`\n`) during Pass-1 TDML extraction, and that `<![CDATA[...]]>`
/// angle brackets and ampersands inside `<tdml:dfdlInfoset>` are preserved as literal characters.
///
/// # Two-Pass XML Extraction
///
/// Pass 1 parses the outer TDML file and resolves XML character references in attributes
/// (`&#x0A;` -> `\n`) while preserving inner schema elements and expected `<tdml:dfdlInfoset>`
/// CDATA blocks (`<![CDATA[email <a@b.com> & "c"]]>`) intact for Pass-2 schema/infoset parsing.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_cdata_angle_brackets_and_pass1_attr_ws_refs() {
    // Suite combining `&#x0A;` in a schema attribute and CDATA with `<`, `>`, `&` in expected infoset.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" lengthKind="delimited"/>
                <xs:element name="root">
                    <xs:complexType><xs:sequence>
                        <xs:element name="header" type="xs:string"/>
                        <xs:element name="calc" type="xs:string" dfdl:inputValueCalc="{ 'a&#x0A;b&#x0A;c' }"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="c" root="root" model="s">
                <tdml:document>email &lt;a@b.com&gt; &amp; "c"</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset>
                    <root>
                        <header><![CDATA[email <a@b.com> & "c"]]></header>
                        <calc>a b c</calc>
                    </root>
                </tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
    // Pass-1 XML parsing must preserve decoded `a\nb\nc` in the extracted schema string.
    // Verify embedded schema captured literal newlines from `&#x0A;` before Pass-2 schema compile.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let schema_str = &suite.embedded_schemas.first().unwrap().1;
    assert!(
        schema_str.contains("a\nb\nc"),
        "Pass-1 attribute char ref should become literal newline before Pass-2: {schema_str}"
    );
    // Parsing the captured expected infoset XML must yield unescaped `<a@b.com> & "c"`.
    // Extract raw `infoset_text` from test case `"c"` and parse into an `InfosetDocument`.
    let infoset_xml = suite
        .test_cases
        .first()
        .unwrap()
        .infoset_text
        .as_deref()
        .unwrap();
    let parsed = TdmlRunner::parse_infoset_xml(infoset_xml).unwrap();
    let root = parsed.root.unwrap();
    // Root element `<root>` must contain 2 children: `<header>` and `<calc>`.
    assert_eq!(root.children.len(), 2);
    let dfdl_core::infoset::tree::InfosetNode::Element(ref h) = *root.children.first().unwrap();
    // Verify CDATA content inside `<header>` preserved literal `<`, `>`, `&`, and `"` chars.
    assert_eq!(
        h.state,
        ElementState::Value(dfdl_core::infoset::value::DfdlValue::String(
            "email <a@b.com> & \"c\"".into()
        ))
    );
}

/// Verifies `<stringAsXml>` expected infoset comparison against a string-valued XML payload.
///
/// When an infoset leaf holds a serialized XML string (`"<?xml version='1.0'?><root><field>ok</field></root>"`),
/// TDML `<stringAsXml>` wraps the expected XML subtree and compares it structurally rather than
/// requiring whitespace-sensitive raw text equality.
///
/// # Verification
///
/// - Strips XML declaration (`<?xml version='1.0'?>`) when comparing parsed XML payload against `<stringAsXml>`.
/// - Rejects structural mismatches inside `<stringAsXml>` (`<field>bad</field>` != `<field>ok</field>`).
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_string_as_xml_infoset_verification() {
    // Populate `<xmlStr>` with an XML document string containing an XML declaration.
    let mut doc = TdmlRunner::parse_infoset_xml("<e><xmlStr/></e>").unwrap();
    if let Some(ref mut r) = doc.root {
        if let Some(dfdl_core::infoset::tree::InfosetNode::Element(ref mut x)) =
            r.children.first_mut()
        {
            x.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::String(
                "<?xml version='1.0'?><root><field>ok</field></root>".to_string(),
            ));
        }
    }
    // Matching `<stringAsXml>` subtree passes; altered `<field>bad</field>` fails.
    // Positive case: `<stringAsXml><root><field>ok</field></root></stringAsXml>` matches.
    assert!(TdmlRunner::verify_infoset(
        &doc,
        "<e><xmlStr><stringAsXml><root><field>ok</field></root></stringAsXml></xmlStr></e>"
    ));
    // Negative case: `<field>bad</field>` fails structural XML comparison.
    assert!(!TdmlRunner::verify_infoset(
        &doc,
        "<e><xmlStr><stringAsXml><root><field>bad</field></root></stringAsXml></xmlStr></e>"
    ));
}

/// Verifies `roundTrip="threePass"` execution when `dfdl:outputValueCalc` alters unparsed bytes.
///
/// Pass 1 parses `"1x"` (`len=1`, `val="x"`), unparses via `outputValueCalc="{ 5 }"` to `"5x"`,
/// Pass 2 reparses `"5x"` into `<r><len>5</len><val>x</val></r>` (matching expected infoset),
/// and Pass 3 unparses back to `"5x"` confirming convergence.
///
/// # Round-Trip Data Flow
///
/// ```text
/// Input bytes ("1x") --[Pass 1 Parse]--> <r><len>1</len><val>x</val></r>
///                    --[Unparse 1 (OVC)]--> "5x"
///                    --[Pass 2 Parse]-----> <r><len>5</len><val>x</val></r> == Expected
///                    --[Unparse 2]--------> "5x" == Unparse 1 (converged)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_runner_three_pass_roundtrip() {
    // Schema with `outputValueCalc="{ 5 }"` where initial input `"1x"` differs from canonical `"5x"`.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r">
                    <xs:complexType><xs:sequence>
                        <xs:element name="len" type="xs:int" dfdl:length="1"
                            dfdl:outputValueCalc="{ 5 }"/>
                        <xs:element name="val" type="xs:string" dfdl:length="1"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="three_pass" root="r" model="s" roundTrip="threePass">
                <tdml:document>1x</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset>
                    <r><len>5</len><val>x</val></r>
                </tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
    // Parse and run under `threePass`: Pass 2 infoset matches expected `<len>5</len><val>x</val>`.
    // Pass 1 produces `<len>1</len>`, Unparse 1 writes `"5x"` via OVC, Pass 2 produces `<len>5</len>`,
    // and Unparse 2 writes `"5x"` matching Unparse 1.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    let report = TdmlRunner::run_suite_with_base_dir(&suite, default_schema, None);
    // Assert zero failures and exactly 1 passing `threePass` case.
    assert_eq!(report.failed, 0, "failures: {:?}", report.failure_messages);
    assert_eq!(report.passed, 1);
}

/// Verifies millisecond-precision comparison semantics for `DfdlValue::DateTime`.
///
/// Sub-millisecond fractional zeros (`.000003`) truncate to `.000` (matching whole seconds
/// `"2003-08-24T05:14:15-07:00"`), whereas a 1 ms difference (`.001`) must fail verification.
///
/// # Millisecond Truncation Rule
///
/// For `xs:dateTime`, fractional seconds beyond 3 digits are truncated to milliseconds
/// (matching Apache Daffodil / Java `Calendar` millisecond precision), so `.000003` -> `.000`
/// while `.001` remains distinct.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_calendar_millisecond_comparison_truncation() {
    // Construct a root `DateTime` without fractional seconds (`15` seconds, `-07:00` tz).
    let mut doc = TdmlRunner::parse_infoset_xml("<t/>").unwrap();
    if let Some(ref mut r) = doc.root {
        r.state = ElementState::Value(dfdl_core::infoset::value::DfdlValue::DateTime(
            "2003-08-24T05:14:15-07:00".into(),
        ));
    }
    // Default strict comparison (`AUD-010`) preserves sub-millisecond digits and rejects `.000003`.
    assert!(!TdmlRunner::verify_infoset(
        &doc,
        "<t>2003-08-24T05:14:15.000003-07:00</t>"
    ));
    // Opt-in millisecond-truncation comparator matches `.000003` -> `.000` while rejecting `.001`.
    assert!(TdmlRunner::verify_infoset_truncating_datetime_millis(
        &doc,
        "<t>2003-08-24T05:14:15.000003-07:00</t>",
    ));
    assert!(!TdmlRunner::verify_infoset_truncating_datetime_millis(
        &doc,
        "<t>2003-08-24T05:14:15.001-07:00</t>",
    ));
}

/// Verifies that `TdmlRunner::verify_infoset` rejects empty expected XML and missing document roots.
///
/// Prevents vacuous passes when either the actual `InfosetDocument` has `root: None` or the
/// expected infoset string is empty or whitespace-only.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_verify_infoset_rejects_empty_and_missing_root() {
    // Populated document compared against empty/whitespace expected XML must return `false`.
    // Reject both `""` and whitespace-only `"   \n\t  "`.
    let doc = TdmlRunner::parse_infoset_xml("<t>1</t>").unwrap();
    assert!(!TdmlRunner::verify_infoset(&doc, ""));
    assert!(!TdmlRunner::verify_infoset(&doc, "   \n\t  "));

    // Empty `InfosetDocument` (`root == None`) must return `false` for both empty and valid XML.
    // Ensures missing actual parse output can never vacuously match empty expectations.
    let empty_doc = InfosetDocument::default();
    assert!(!TdmlRunner::verify_infoset(&empty_doc, ""));
    assert!(!TdmlRunner::verify_infoset(&empty_doc, "<t>1</t>"));
}

/// Verifies that a `<tdml:parserTestCase>` without `<tdml:infoset>` or `<tdml:errors>` fails.
///
/// Asserts that `TdmlReport` records 1 failure and preserves the accounting invariant
/// `passed + xfailed + failed == total`.
///
/// # Report Accounting Invariant
///
/// TDML parser test cases must declare at least one expectation (`<tdml:infoset>` or
/// `<tdml:errors>`); omitting both is treated as a malformed test case (`failed == 1`),
/// and `passed + xfailed + failed == total` must always hold.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_parser_case_without_infoset_or_errors_fails() {
    // Parser test case omits both `<tdml:infoset>` and `<tdml:errors>`.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </tdml:defineSchema>
            <tdml:parserTestCase name="missing_expectation" root="r" model="s">
                <tdml:document>a</tdml:document>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
    // Execute suite and check exact report partition counts:
    // total=1, passed=0, xfailed=0, failed=1, and `passed + xfailed + failed == total`.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let report = TdmlRunner::run_suite(
        &suite,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
    );
    assert_eq!(report.total, 1);
    assert_eq!(report.passed, 0);
    assert_eq!(report.xfailed, 0);
    assert_eq!(report.failed, 1);
    assert_eq!(report.passed + report.xfailed + report.failed, report.total);
}

/// Verifies that a `<tdml:parserTestCase>` referencing a missing external infoset file fails.
///
/// Uses `<tdml:dfdlInfoset type="file">nonexistent/dir/missing_infoset.xml</tdml:dfdlInfoset>`
/// and confirms the runner fails the test case rather than silently ignoring the missing file.
///
/// # External Infoset Resolution
///
/// When `<tdml:dfdlInfoset type="file">` names an unreachable file, the runner must report
/// a test failure (`failed == 1`) rather than treating `infoset_text` as inline XML or passing.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_parser_case_with_missing_external_infoset_fails() {
    // Parser test case points to a non-existent external infoset XML path.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r" type="xs:string" dfdl:length="1"/>
            </tdml:defineSchema>
            <tdml:parserTestCase name="missing_ext_infoset" root="r" model="s">
                <tdml:document>a</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset type="file">nonexistent/dir/missing_infoset.xml</tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
    // Missing external infoset file must produce `failed == 1` and preserve report totals.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let report = TdmlRunner::run_suite(
        &suite,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
    );
    // Verify single failure and report invariant `passed + xfailed + failed == total`.
    assert_eq!(report.total, 1);
    assert_eq!(report.passed, 0);
    assert_eq!(report.xfailed, 0);
    assert_eq!(report.failed, 1);
    assert_eq!(report.passed + report.xfailed + report.failed, report.total);
}

/// Verifies that a sub-byte `bits` part followed by a `text` part packs without byte padding between parts.
///
/// Assembles 1 bit (`"1"`) followed by `"42"` (16 bits: `0x34`, `0x32`), checking that the
/// resulting bitstream is 17 bits long (`[0x9A, 0x19, 0x00]`) rather than byte-aligned to 24 bits.
///
/// # Bit Layout
///
/// ```text
/// Part 1 (bits, 1b):  1
/// Part 2 (text, 16b): '4' (00110100) + '2' (00110010)
/// Stream (17b):       10011010_00011001_0[0000000 pad]
/// Bytes:              [0x9A, 0x19, 0x00]
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_bits_followed_by_text_packs_contiguously() {
    // Parse a two-part document (`1` bit + `"42"` text) from TDML XML.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <tdml:parserTestCase name="bits_plus_text" root="r" model="s">
                <tdml:document>
                    <tdml:documentPart type="bits">1</tdml:documentPart>
                    <tdml:documentPart type="text">42</tdml:documentPart>
                </tdml:document>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
    // Extract the parsed document parts slice and assemble contiguous bitstream.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let parts = suite
        .test_cases
        .first()
        .map(|tc| tc.document_parts.as_slice())
        .unwrap_or(&[]);
    // Assemble 1 bit + 2 US-ASCII characters into `(bytes, total_bits)`.
    let (bytes, total_bits) =
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(parts, None).unwrap();
    // Bit '1' + '4' (0x34 = 0011_0100) + '2' (0x32 = 0011_0010) ->
    // Byte 0: 1_0011010 = 0x9A, Byte 1: 0_0011001 = 0x19, Byte 2 (1 bit flushed MSB): 0x00.
    assert_eq!(total_bits, 17);
    assert_eq!(bytes, vec![0x9A, 0x19, 0x00]);
}

/// Verifies enforcement of `ignoreUnexpectedWarnings="false"` vs default warning tolerance.
///
/// Declares `dfdl:binaryNumberRep="binary"` on a `representation="text"` element, triggering a
/// schema definition warning; when `ignoreUnexpectedWarnings="false"`, the test case fails,
/// whereas under default settings it passes.
///
/// # Warning Policy Enforcement
///
/// `dfdl:binaryNumberRep="binary"` on `representation="text"` triggers a compile-time schema
/// definition warning (SDW). Setting `ignoreUnexpectedWarnings="false"` turns any unexpected
/// SDW into a test failure, while the TDML default (`true`) permits it.
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_ignore_unexpected_warnings_enforced_when_false() {
    // Embedded schema intentionally mixes `representation="text"` with `binaryNumberRep="binary"`.
    let base_case = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="2"/>
                <xs:element name="root" type="xs:int" dfdl:binaryNumberRep="binary"/>
            </tdml:defineSchema>"#;

    // `ignoreUnexpectedWarnings="false"` must fail because the schema emits an unexpected SDW.
    // Format strict test suite XML enabling warning enforcement on `strict_warn`.
    let strict_xml = format!(
        r#"{}
            <tdml:parserTestCase name="strict_warn" root="root" model="s" ignoreUnexpectedWarnings="false">
                <tdml:document>42</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><root>42</root></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase></tdml:testSuite>"#,
        base_case
    );
    // Execute strict suite and verify the SDW causes `failed == 1`.
    let strict_suite = TdmlTestSuite::parse_xml(&strict_xml).unwrap();
    let strict_report = TdmlRunner::run_suite(&strict_suite, "");
    assert_eq!(strict_report.failed, 1);

    // Omitting `ignoreUnexpectedWarnings` (default `true`) allows the case to pass despite the SDW.
    // Format identical test case without `ignoreUnexpectedWarnings="false"`.
    let default_xml = format!(
        r#"{}
            <tdml:parserTestCase name="default_warn" root="root" model="s">
                <tdml:document>42</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><root>42</root></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase></tdml:testSuite>"#,
        base_case
    );
    // Execute default suite and confirm `passed == 1, failed == 0`.
    let default_suite = TdmlTestSuite::parse_xml(&default_xml).unwrap();
    let default_report = TdmlRunner::run_suite(&default_suite, "");
    assert_eq!(default_report.passed, 1);
    assert_eq!(default_report.failed, 0);
}

/// Verifies that `matches_expected_error_with_mode` prevents false-positive cross-kind error bridges.
///
/// Ensures `Unparse` errors do not match `"encoding"`, leftover-data `Parse` errors do not match
/// unrelated runtime/expression/alignment phrases, and typed `Parse` errors do not match
/// `nilValue` or `"More than one definition"`.
///
/// # Kind-Aware Matching Rules
///
/// Prevents keyword synonyms or generic error-bridge heuristics from crossing `DFDLErrorKind`
/// boundaries or matching unrelated diagnostic categories (e.g., matching `"encoding"` against
/// an unparse missing-element error, or `"alignment"` against leftover-data parse errors).
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_error_matching_rejects_false_positive_cross_kind_bridges() {
    use dfdl_core::error::{DFDLError, DFDLErrorKind};
    // Unparse error `"Missing element"` must not match `"encoding"`.
    let unparse_err = DFDLError::new(DFDLErrorKind::Unparse, "Missing element");
    assert!(!TdmlRunner::matches_expected_error_with_mode(
        &unparse_err,
        &[String::from("encoding")],
        TdmlMatchMode::All,
    ));

    // Leftover-data `Parse` error must not match unrelated runtime, ES, expression, or alignment fragments.
    let leftover_err = DFDLError::new(DFDLErrorKind::Parse, "Left over data found after parsing");
    // Test each unrelated diagnostic phrase individually under `TdmlMatchMode::All`.
    for unrelated in [
        "Runtime Schema Definition Error",
        "ES entity cannot appear",
        "Expression result must be non-negative",
    ] {
        assert!(
            !TdmlRunner::matches_expected_error_with_mode(
                &leftover_err,
                &[String::from(unrelated)],
                TdmlMatchMode::All,
            ),
            "unexpectedly matched '{}'",
            unrelated
        );
    }
    // Multi-substring `All` check for `"alignment"` + `"multiple"` must also reject leftover-data error.
    assert!(!TdmlRunner::matches_expected_error_with_mode(
        &leftover_err,
        &[String::from("alignment"), String::from("multiple")],
        TdmlMatchMode::All,
    ));

    // Scalar integer parse error must not match `nilValue` or schema ambiguity diagnostics.
    let parse_int_err = DFDLError::new(DFDLErrorKind::Parse, "Unable to parse xs:int from 'abc'");
    // Iterate over unrelated error phrases and ensure none falsely match `parse_int_err`.
    for unrelated in ["nilValue", "More than one definition"] {
        assert!(
            !TdmlRunner::matches_expected_error_with_mode(
                &parse_int_err,
                &[String::from(unrelated)],
                TdmlMatchMode::All,
            ),
            "unexpectedly matched '{}'",
            unrelated
        );
    }
}

/// Verifies `bitstreams_equal` masking/length rules and document assembly input validation.
///
/// Tests bit-length inequality (`2` vs `3` bits), MSBF vs LSBF active-bit masking, rejection of
/// odd-nibble or invalid-hex `byte` parts, stripping of non-bit characters in `bits` parts,
/// `RTL` byte reversal, and extended DFDL text entities (`%SOH;`, `%US;`, `%NEL;`, `%LS;`, `%ES;`, `%#rFF;`).
///
/// # Bitstream Masking Rules
///
/// - `bitstreams_equal` compares exact `total_bits` first, then checks full bytes and masks the
///   final partial byte according to `lsbf` (`0xFF << (8 - rem)` for MSBF, `(1 << rem) - 1` for LSBF).
/// - `byte`/`hex` parts reject odd hex digit counts and non-hex characters.
/// - `bits` parts retain only `'0'`/`'1'` characters; `byteOrder="RTL"` reverses assembled bytes.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_bitstreams_equal_and_document_hardening() {
    // Different bit counts with identical padded byte values must not compare equal.
    assert!(!TdmlRunner::bitstreams_equal(&[0xC0], 2, &[0xC0], 3, false));
    // Unused trailing padding bits are ignored under MSBF high-bit masking and LSBF low-bit masking.
    // MSBF (`lsbf = false`): top 2 bits of `0xC0` (`11xxxxxx`) == top 2 bits of `0xFF` (`11xxxxxx`).
    assert!(TdmlRunner::bitstreams_equal(&[0xC0], 2, &[0xFF], 2, false));
    // LSBF (`lsbf = true`): bottom 2 bits of `0x03` (`xxxxxx11`) == bottom 2 bits of `0xFF` (`xxxxxx11`).
    assert!(TdmlRunner::bitstreams_equal(&[0x03], 2, &[0xFF], 2, true));
    // MSBF mismatch: `0x80` (`10xxxxxx`) != `0xC0` (`11xxxxxx`) in top 2 bits.
    assert!(!TdmlRunner::bitstreams_equal(&[0x80], 2, &[0xC0], 2, false));

    // Document validation rejects odd hex nibbles, bad hex chars, and bad bit chars.
    // Local helper constructor with default `None` bit/byte orders and `UTF-8` defaults.
    let mk_part = |part_type: &str, content: &str| crate::tdml::TdmlDocumentPart {
        part_type: String::from(part_type),
        content: String::from(content),
        bit_order: None,
        byte_order: None,
        encoding: None,
        replace_dfdl_entities: false,
    };
    // Odd nibble count (`"ABC"`) and non-hex digits (`"ZZ"`) must fail `byte` assembly.
    // Assert odd-length `"ABC"` (3 hex digits) returns `Err`.
    assert!(TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(
        &[mk_part("byte", "ABC")],
        None
    )
    .is_err());
    // Assert invalid hex characters `"ZZ"` return `Err`.
    assert!(TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(
        &[mk_part("byte", "ZZ")],
        None
    )
    .is_err());
    // Non-binary characters in `"HDR 101x"` are ignored, yielding 3 bits `101` -> `0xA0`.
    assert_eq!(
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(
            &[mk_part("bits", "HDR 101x")],
            None
        )
        .unwrap(),
        (vec![0xA0], 3)
    );

    // RTL byte order reverses assembled bytes (`"010203"` -> `[0x03, 0x02, 0x01]`, 24 bits).
    let mut rtl_part = mk_part("byte", "010203");
    rtl_part.byte_order = Some(String::from("RTL"));
    assert_eq!(
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[rtl_part], None).unwrap(),
        (vec![0x03, 0x02, 0x01], 24)
    );

    // Extended DFDL text entities including C0 controls, NEL/LS/ES, and %#rXX;.
    let mut text_part = mk_part("text", "%SOH;A%US;%NEL;%LS;%ES;%#rFF;");
    text_part.encoding = Some(String::from("UTF-8"));
    text_part.replace_dfdl_entities = true;
    let (bytes, bits) =
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[text_part], None).unwrap();
    // Verify exact UTF-8 byte sequence (`%ES;` emits zero bytes; `%#rFF;` emits raw byte `0xFF`).
    // `%SOH;` = `0x01`, `'A'` = `b'A'`, `%US;` = `0x1F`, `%NEL;` = U+0085, `%LS;` = U+2028.
    let mut expected = vec![0x01, b'A', 0x1F];
    expected.extend_from_slice("\u{0085}\u{2028}".as_bytes());
    expected.push(0xFF);
    assert_eq!(bytes, expected);
    assert_eq!(bits, expected.len().saturating_mul(8));
}

/// Verifies that mandatory `onePass`, `twoPass`, and `threePass` round-trips fail on divergence.
///
/// Uses a schema with `dfdl:outputValueCalc="{ 9 }"` on `<tag>` to trigger mismatches across
/// five cases: parser `onePass` bitstream mismatch, parser `twoPass` reparse mismatch,
/// unparser `onePass` reparse mismatch, unparser `threePass` reparse mismatch, and parser
/// `threePass` Pass-2 infoset mismatch.
///
/// # Why `outputValueCalc` Triggers Each Failure
///
/// Element `<tag>` declares `dfdl:outputValueCalc="{ 9 }"`, so parsing `"1x"` yields
/// `<tag>1</tag>` while unparsing any infoset always writes `'9'` (`"9x"`). Each round-trip
/// mode detects the resulting divergence at its mandatory verification checkpoint.
///
/// # Expected Matrix
///
/// | Case | Round-Trip Mode | Failure Mechanism | Expected Diagnostic Substring |
/// | :--- | :--- | :--- | :--- |
/// | `p1_fail` | Parser `onePass` | OVC `"9x"` != input `"1x"` | `"roundTrip (onePass) bitstream mismatch"` |
/// | `p1_fail` | Parser `twoPass` | Reparse `<tag>9</tag>` != `<tag>1</tag>` | `"roundTrip (twoPass) reparse infoset mismatch"` |
/// | `u1_fail` | Unparser `onePass` | Reparse `<tag>9</tag>` != input `<tag>1</tag>` | `"unparser roundTrip (onePass) infoset mismatch"` |
/// | `u1_fail` | Unparser `threePass` | Pass 3 reparse mismatch | `"unparser roundTrip (threePass)"` |
/// | `p1_fail` | Parser `threePass` | Pass 2 `<tag>9</tag>` != expected `<tag>1</tag>` | `"roundTrip (threePass) Pass 2 infoset mismatch"` |
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_mandatory_roundtrip_catches_mismatch_for_one_two_three_pass() {
    let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;

    // 1. Parser test with roundTrip="onePass": parses to expected infoset, but OVC emits
    // different bytes -> mandatory onePass bitstream comparison must FAIL.
    let parser_one_pass_fail = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r">
                    <xs:complexType><xs:sequence>
                        <xs:element name="tag" type="xs:int" dfdl:length="1" dfdl:outputValueCalc="{ 9 }"/>
                        <xs:element name="v" type="xs:string" dfdl:length="1"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="p1_fail" root="r" model="s" roundTrip="onePass">
                <tdml:document>1x</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><r xmlns="http://example.com"><tag>1</tag><v>x</v></r></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
    // Run parser `onePass` case and assert exact bitstream mismatch diagnostic.
    let rep = TdmlRunner::run_suite(
        &TdmlTestSuite::parse_xml(parser_one_pass_fail).unwrap(),
        default_schema,
    );
    assert_eq!(rep.failed, 1, "onePass parser mismatch must fail: {rep:?}");
    assert!(rep
        .failure_messages
        .first()
        .is_some_and(|m| m.contains("roundTrip (onePass) bitstream mismatch")));

    // 2. Parser test with roundTrip="twoPass": OVC changes reparsed <tag> to 9 != expected 1 -> FAIL.
    let parser_two_pass_fail =
        parser_one_pass_fail.replace("roundTrip=\"onePass\"", "roundTrip=\"twoPass\"");
    // Run parser `twoPass` case and assert reparse infoset mismatch diagnostic.
    let rep2 = TdmlRunner::run_suite(
        &TdmlTestSuite::parse_xml(&parser_two_pass_fail).unwrap(),
        default_schema,
    );
    assert_eq!(
        rep2.failed, 1,
        "twoPass parser reparse mismatch must fail: {rep2:?}"
    );
    assert!(rep2
        .failure_messages
        .first()
        .is_some_and(|m| m.contains("roundTrip (twoPass) reparse infoset mismatch")));

    // 3. Unparser test with roundTrip="onePass" (and threePass): input infoset produces matching
    // wire bytes ("9x"), or OVC unparse overwrites <tag> to 9 != input infoset <tag>1</tag> -> FAIL.
    let unparser_rt_fail = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="s">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="explicit"/>
                <xs:element name="r">
                    <xs:complexType><xs:sequence>
                        <xs:element name="tag" type="xs:int" dfdl:length="1" dfdl:outputValueCalc="{ 9 }"/>
                        <xs:element name="v" type="xs:string" dfdl:length="1"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:unparserTestCase name="u1_fail" root="r" model="s" roundTrip="onePass">
                <tdml:infoset><tdml:dfdlInfoset><r xmlns="http://example.com"><tag>1</tag><v>x</v></r></tdml:dfdlInfoset></tdml:infoset>
                <tdml:document>9x</tdml:document>
            </tdml:unparserTestCase>
        </tdml:testSuite>"#;
    // Run unparser `onePass` case and assert reparse mismatch diagnostic.
    let rep_u1 = TdmlRunner::run_suite(
        &TdmlTestSuite::parse_xml(unparser_rt_fail).unwrap(),
        default_schema,
    );
    assert_eq!(
        rep_u1.failed, 1,
        "onePass unparser reparse mismatch must fail: {rep_u1:?}"
    );
    assert!(rep_u1
        .failure_messages
        .first()
        .is_some_and(|m| m.contains("unparser roundTrip (onePass) infoset mismatch")));

    // Unparser test with roundTrip="threePass": unparse fails Pass 3 infoset check against input <tag>1</tag>.
    let unparser_three_pass_fail =
        unparser_rt_fail.replace("roundTrip=\"onePass\"", "roundTrip=\"threePass\"");
    // Run unparser `threePass` case and assert diagnostic identifies `threePass`.
    let rep_u3 = TdmlRunner::run_suite(
        &TdmlTestSuite::parse_xml(&unparser_three_pass_fail).unwrap(),
        default_schema,
    );
    assert_eq!(
        rep_u3.failed, 1,
        "threePass unparser reparse mismatch must fail: {rep_u3:?}"
    );
    assert!(rep_u3
        .failure_messages
        .first()
        .is_some_and(|m| m.contains("unparser roundTrip (threePass)")));

    // Parser test with roundTrip="threePass": Pass 1=1x -> unparse 1="9x" -> Pass 2=<tag>9</tag> != expected <tag>1</tag> -> FAIL.
    let parser_three_pass_fail =
        parser_one_pass_fail.replace("roundTrip=\"onePass\"", "roundTrip=\"threePass\"");
    // Run parser `threePass` case and assert Pass-2 infoset mismatch diagnostic.
    let rep3 = TdmlRunner::run_suite(
        &TdmlTestSuite::parse_xml(&parser_three_pass_fail).unwrap(),
        default_schema,
    );
    assert_eq!(
        rep3.failed, 1,
        "threePass parser mismatch must fail: {rep3:?}"
    );
    assert!(rep3
        .failure_messages
        .first()
        .is_some_and(|m| m.contains("roundTrip (threePass) Pass 2 infoset mismatch")));
}

/// Verifies Phase-4 infoset checks: namespace matching, schema typing, `Absent` state, and CR fidelity.
///
/// Covers standalone `verify_infoset` namespace enforcement (`ex:r`, `ex:c`), schema-aware
/// `verify_infoset_with_schema` (`rootNS` matching, `DfdlValue::String` rejection for `xs:int`,
/// child namespace enforcement under unprefixed expected shorthand), symmetric rejection of
/// `ElementState::Absent` against populated values, and strict `&#xD;` (`\r`) vs `\n` matching.
///
/// # Verification Cases
///
/// 1. **Standalone `verify_infoset`**: matches `ex:r`/`ex:c` in `http://example.com`, rejects wrong URI or unprefixed child.
/// 2. **Schema-aware `verify_infoset_with_schema`**: resolves unprefixed `<r><c>` via schema `targetNamespace`,
///    enforces `rootNS`, rejects `DfdlValue::String("42")` when schema requires `xs:int`, and rejects unqualified `c`.
/// 3. **`ElementState::Absent`**: symmetric inequality against populated elements; equal only to `Absent`.
/// 4. **Explicit `&#xD;`**: rejects `\n`-only string when expected infoset explicitly encodes CR (`&#xD;`).
///
/// # Normative References
///
/// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[test]
fn test_verify_infoset_phase4_namespaces_types_absent_and_cr() {
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use dfdl_core::infoset::value::DfdlValue;
    use dfdl_core::types::QName;
    use dfdl_schema::SchemaCompiler;

    // 1. Expected-vs-actual namespace enforcement (standalone verify_infoset)
    // Construct `<ex:r xmlns:ex="http://example.com"><ex:c>42</ex:c></ex:r>` programmatically.
    let mut r_ok =
        InfosetElement::complex(QName::with_namespace("http://example.com", "r", Some("ex")));
    r_ok.try_add_child(InfosetNode::Element(InfosetElement::simple(
        QName::with_namespace("http://example.com", "c", Some("ex")),
        ElementState::Value(DfdlValue::Int(42)),
    )))
    .unwrap();
    let doc_ns = InfosetDocument::with_root(r_ok);
    // Matching namespace URI passes.
    assert!(TdmlRunner::verify_infoset(
        &doc_ns,
        r#"<ex:r xmlns:ex="http://example.com"><ex:c>42</ex:c></ex:r>"#
    ));
    // Wrong namespace URI (`http://wrong.example.com`) must fail.
    assert!(!TdmlRunner::verify_infoset(
        &doc_ns,
        r#"<ex:r xmlns:ex="http://wrong.example.com"><ex:c>42</ex:c></ex:r>"#
    ));
    // Unprefixed child `<c>` inherits default empty namespace instead of `http://example.com`, so it fails.
    assert!(!TdmlRunner::verify_infoset(
        &doc_ns,
        r#"<ex:r xmlns:ex="http://example.com"><c>42</c></ex:r>"#
    ));

    // 2. Schema-typed simple value & schema namespace enforcement
    // Compile schema with `targetNamespace="http://example.com"` and `elementFormDefault="qualified"`.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="http://example.com"
            elementFormDefault="qualified">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bytes"
                    representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="r">
                <xs:complexType><xs:sequence>
                    <xs:element name="c" type="xs:int"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(schema_xml).unwrap();
    // With `schema`, unprefixed shorthand `<r><c>42</c></r>` passes when `rootNS` is `None`.
    assert!(TdmlRunner::verify_infoset_with_schema(
        &doc_ns,
        "<r><c>42</c></r>",
        &schema,
        None
    ));
    // Explicit `rootNS = Some("http://example.com")` matches `<r xmlns="http://example.com">`.
    assert!(TdmlRunner::verify_infoset_with_schema(
        &doc_ns,
        r#"<r xmlns="http://example.com"><c>42</c></r>"#,
        &schema,
        Some("http://example.com")
    ));
    // Mismatched `rootNS = Some("http://wrong.example.com")` fails schema root verification.
    assert!(!TdmlRunner::verify_infoset_with_schema(
        &doc_ns,
        r#"<r xmlns="http://example.com"><c>42</c></r>"#,
        &schema,
        Some("http://wrong.example.com")
    ));

    // Wrong DfdlValue discriminant (String("42") for xs:int schema element) MUST fail
    // Build an actual infoset whose `<c>` carries `DfdlValue::String("42")` instead of `Int(42)`.
    let mut r_wrong_type =
        InfosetElement::complex(QName::with_namespace("http://example.com", "r", Some("ex")));
    r_wrong_type
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::with_namespace("http://example.com", "c", Some("ex")),
            ElementState::Value(DfdlValue::String("42".to_string())),
        )))
        .unwrap();
    let doc_wrong_type = InfosetDocument::with_root(r_wrong_type);
    // Schema expects `xs:int`, so `DfdlValue::String("42")` must be rejected.
    assert!(!TdmlRunner::verify_infoset_with_schema(
        &doc_wrong_type,
        "<r><c>42</c></r>",
        &schema,
        None
    ));

    // Wrong actual child namespace vs schema MUST fail even under unprefixed expected shorthand
    // Here `c` uses `QName::local("c")` (no namespace) instead of `http://example.com`.
    let mut r_wrong_ns =
        InfosetElement::complex(QName::with_namespace("http://example.com", "r", Some("ex")));
    r_wrong_ns
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("c"),
            ElementState::Value(DfdlValue::Int(42)),
        )))
        .unwrap();
    let doc_wrong_child_ns = InfosetDocument::with_root(r_wrong_ns);
    // `elementFormDefault="qualified"` requires child `c` to belong to `http://example.com`.
    assert!(!TdmlRunner::verify_infoset_with_schema(
        &doc_wrong_child_ns,
        "<r><c>42</c></r>",
        &schema,
        None
    ));

    // 3. Exhaustive ElementState::Absent rejection
    // `Absent == Absent`, while `Absent != Value` in both argument directions.
    let abs_elem = InfosetElement::simple(QName::local("a"), ElementState::Absent);
    let val_elem =
        InfosetElement::simple(QName::local("a"), ElementState::Value(DfdlValue::Int(1)));
    assert!(TdmlRunner::compare_infoset_elements(&abs_elem, &abs_elem));
    assert!(!TdmlRunner::compare_infoset_elements(&abs_elem, &val_elem));
    assert!(!TdmlRunner::compare_infoset_elements(&val_elem, &abs_elem));

    // 4. Explicit CR expectation (&#xD;) must not match LF-only string
    // XML character reference `&#xD;` decodes to literal `\r` rather than undergoing EOL normalization.
    let lf_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("s"),
        ElementState::Value(DfdlValue::String("a\nb".to_string())),
    ));
    let cr_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("s"),
        ElementState::Value(DfdlValue::String("a\rb".to_string())),
    ));
    // LF-only `"a\nb"` rejects `"a&#xD;b"`, whereas CR `"a\rb"` matches it.
    assert!(!TdmlRunner::verify_infoset(&lf_doc, "<s>a&#xD;b</s>"));
    assert!(TdmlRunner::verify_infoset(&cr_doc, "<s>a&#xD;b</s>"));
    let _ = InfosetNode::Element(abs_elem);
}

/// Verifies TDML XML parser isolation for infoset element names colliding with TDML tags, escaping, `rootNS`, and `ignoreCase`.
///
/// Exercises `<tdml:defineSchema targetNamespace="http://custom.example/ns">` whose user
/// elements are named `<schema>`, `<error>`, `<warning>`, `<document>`, and `<bind>`—ensuring
/// none leak into suite metadata—alongside XML attribute escaping, `&#xD;` preservation,
/// `rootNS` enforcement, and `ignoreCase="true"` error matching.
///
/// # Isolation & Flag Checks
///
/// - Infoset elements `<error>`, `<warning>`, `<document>`, `<schema>`, and `<bind>` must not
///   trigger TDML metadata capture outside `<tdml:errors>` / `<tdml:warnings>`.
/// - XML attribute entity escapes (`&amp;`, `&quot;`, `&lt;`, `&gt;`) remain intact in captured infoset XML.
/// - `rootNS` on `<tdml:parserTestCase>` rejects infosets whose root namespace differs.
/// - `ignoreCase="true"` enables case-insensitive substring matching for `<tdml:error>`.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_parser_isolation_escaping_targetns_and_attrs() {
    let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"><xs:element name="dummy" type="xs:string"/></xs:schema>"#;
    // 1. Custom targetNamespace on <tdml:defineSchema>, TDML tag names inside infoset
    // (<error>, <warning>, <document>, <schema>, <bind>), attribute escaping (&, <, >, "),
    // and &#xD; preservation.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <tdml:defineSchema name="customNs" targetNamespace="http://custom.example/ns" elementFormDefault="qualified">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
                <xs:element name="schema">
                    <xs:complexType><xs:sequence dfdl:separator=",">
                        <xs:element name="error" type="xs:string"/>
                        <xs:element name="warning" type="xs:string"/>
                        <xs:element name="document" type="xs:string"/>
                        <xs:element name="bind" type="xs:string"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </tdml:defineSchema>
            <tdml:parserTestCase name="iso_test" root="schema" rootNS="http://custom.example/ns" model="customNs" roundTrip="onePass">
                <tdml:document><tdml:documentPart type="text" replaceDFDLEntities="true">e1,w1,d1,a%CR;b</tdml:documentPart></tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset>
                        <schema xmlns="http://custom.example/ns" note="A &amp; &quot;B&quot; &lt;C&gt;">
                            <error>e1</error>
                            <warning>w1</warning>
                            <document>d1</document>
                            <bind>a&#xD;b</bind>
                        </schema>
                    </tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="root_ns_wrong" root="schema" rootNS="http://other.example/ns" model="customNs">
                <tdml:document>e1,w1,d1,ab</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset>
                        <schema xmlns="http://custom.example/ns">
                            <error>e1</error><warning>w1</warning><document>d1</document><bind>ab</bind>
                        </schema>
                    </tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="ignore_case_err" root="schema" model="customNs" ignoreCase="true">
                <tdml:document><tdml:documentPart type="file">MISSING_FIXTURE.dat</tdml:documentPart></tdml:document>
                <tdml:errors><tdml:error>missing_fixture.dat</tdml:error></tdml:errors>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;

    // Verify infoset tags did not pollute `expected_errors`/`expected_warnings` and escaping stayed intact.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let iso_tc = suite.test_cases.first().unwrap();
    // `<error>` and `<warning>` inside `<tdml:dfdlInfoset>` must NOT populate diagnostic lists.
    assert!(
        iso_tc.expected_errors.is_empty(),
        "infoset <error> leaked into expected_errors"
    );
    assert!(
        iso_tc.expected_warnings.is_empty(),
        "infoset <warning> leaked into expected_warnings"
    );
    // Confirm `rootNS` attribute and `ignoreCase` attribute were parsed accurately.
    assert_eq!(iso_tc.root_ns.as_deref(), Some("http://custom.example/ns"));
    assert!(suite.test_cases.get(2).is_some_and(|t| t.ignore_case));
    // Confirm attribute escaping inside `<schema note="...">` was preserved verbatim.
    assert!(iso_tc
        .infoset_text
        .as_deref()
        .is_some_and(|s| s.contains("note=\"A &amp; &quot;B&quot; &lt;C&gt;\"")));

    // Case 1 (`iso_test`): passes with matching `rootNS`, escaping, and `onePass` round-trip.
    // Slice down to test case 0 and run in isolation.
    let mut single_ok = suite.clone();
    single_ok.test_cases.truncate(1);
    let rep_ok = TdmlRunner::run_suite(&single_ok, default_schema);
    assert_eq!(rep_ok.passed, 1, "iso_test should pass: {rep_ok:?}");

    // Case 2 (`root_ns_wrong`): fails because `rootNS` differs from `targetNamespace`.
    // Slice down to test case 1 and verify `rootNS` mismatch causes failure.
    let mut single_bad_ns = suite.clone();
    single_bad_ns.test_cases = alloc::vec![suite.test_cases.get(1).unwrap().clone()];
    let rep_bad_ns = TdmlRunner::run_suite(&single_bad_ns, default_schema);
    assert_eq!(
        rep_bad_ns.failed, 1,
        "wrong rootNS must fail: {rep_bad_ns:?}"
    );

    // Case 3 (`ignore_case_err`): passes because `ignoreCase="true"` matches `"MISSING_FIXTURE.dat"` vs `"missing_fixture.dat"`.
    // Slice down to test case 2 and verify case-insensitive error matching succeeds.
    let mut single_ic = suite.clone();
    single_ic.test_cases = alloc::vec![suite.test_cases.get(2).unwrap().clone()];
    let rep_ic = TdmlRunner::run_suite(&single_ic, default_schema);
    assert_eq!(
        rep_ic.passed, 1,
        "ignoreCase=true should match error case-insensitively: {rep_ic:?}"
    );
}

/// Verifies lexical `xmlns` prefix/default rebinding across nested infoset elements and `type="file"` flag.
///
/// Checks that `<tns:root>` inherits `urn:outer` from `<tdml:testSuite>`, `<tns:child xmlns:tns="urn:inner">`
/// rebinds `tns` to `urn:inner`, `<leaf xmlns="urn:default">` binds the default namespace to
/// `urn:default`, and `<tdml:dfdlInfoset type="file">` sets `infoset_is_file = true`.
///
/// # Lexical Namespace Scope Stack
///
/// Confirms that Pass-1 TDML extraction propagates outer namespace bindings (`xmlns:tns="urn:outer"`)
/// into `<tdml:dfdlInfoset>` without flattening inner `xmlns:tns` or default `xmlns` redeclarations.
///
/// # Normative References
///
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_child_xmlns_rebinding_and_infoset_type_file_flag() {
    // Suite tests nested `xmlns:tns` shadowing, default `xmlns` rebinding, and `type="file"`.
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:tns="urn:outer">
            <tdml:parserTestCase name="rebinding" root="root">
                <tdml:document>x</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset>
                        <tns:root>
                            <tns:child xmlns:tns="urn:inner">
                                <leaf xmlns="urn:default">ok</leaf>
                            </tns:child>
                        </tns:root>
                    </tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="ext_infoset" root="root">
                <tdml:document>x</tdml:document>
                <tdml:infoset>
                    <tdml:dfdlInfoset type="file">missing_inline_or_external_ref</tdml:dfdlInfoset>
                </tdml:infoset>
            </tdml:parserTestCase>
        </tdml:testSuite>"#;
    // Parse the captured infoset XML and assert resolved namespaces at all 3 tree depths.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    let rebind_xml = suite
        .test_cases
        .first()
        .unwrap()
        .infoset_text
        .as_deref()
        .unwrap();
    let (doc, _) = TdmlRunner::parse_infoset_xml_with_types(rebind_xml).unwrap();
    let root = doc.root.unwrap();
    // Depth 0 (`<tns:root>`): resolves `tns` from suite-level `xmlns:tns="urn:outer"`.
    assert_eq!(
        root.name.namespace.as_ref().map(|n| n.as_str()),
        Some("urn:outer")
    );
    // Depth 1 (`<tns:child>`): local `xmlns:tns="urn:inner"` shadows outer `tns`.
    let InfosetNode::Element(ref child) = *root.children.first().unwrap();
    assert_eq!(
        child.name.namespace.as_ref().map(|n| n.as_str()),
        Some("urn:inner")
    );
    // Depth 2 (`<leaf>`): default `xmlns="urn:default"` binds unprefixed leaf to `urn:default`.
    let InfosetNode::Element(ref leaf) = *child.children.first().unwrap();
    assert_eq!(
        leaf.name.namespace.as_ref().map(|n| n.as_str()),
        Some("urn:default")
    );
    // Verify second case recorded `infoset_is_file == true`.
    assert!(suite.test_cases.get(1).unwrap().infoset_is_file);
}

/// Verifies strict namespace precision, `xsi:type` enforcement, signed-zero/float checks, CR strictness, and `xs:time` sub-millis.
///
/// Tests five correctness invariants:
/// 1. Explicit `xmlns` and `xsi:type` attributes on expected infoset elements must match schema/actual values.
/// 2. Pure relative tolerance on `Float`/`Double` rejects `0.0` vs `1e-7` and distinguishes `+0.0` vs `-0.0`.
/// 3. Expected strings without newlines do not strip `\r` from actual values.
/// 4. `xs:time` preserves sub-millisecond digits (`.0001` != whole seconds, `.0001` == `.00010`).
/// 5. Plain `.bin` text without `xsi:type="xs:anyURI"` remains `DfdlValue::String`.
///
/// # Signed-Zero & Sub-Millisecond Rules
///
/// - Signed zeros `+0.0` and `-0.0` are distinguished via sign bit even though IEEE-754 `==`
///   treats them as equal.
/// - `xs:time` compares normalized fractional digits without truncating sub-millisecond digits,
///   preventing `.0001` from spuriously matching whole seconds while preserving `.0001 == .00010`.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_tdml_strict_namespace_precision_and_xsi_type() {
    // Compile a `targetNamespace="urn:nsA"` schema with `elementFormDefault="qualified"`.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:nsA" elementFormDefault="qualified">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <xs:element name="root">
                <xs:complexType><xs:sequence dfdl:separator=",">
                    <xs:element name="val" type="xs:int"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(schema_xml).unwrap();

    // Build actual infoset `<root><val>42</val></root>` in `urn:nsA`.
    let mut ns_root = InfosetElement::complex(QName::with_namespace("urn:nsA", "root", None));
    ns_root
        .try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::with_namespace("urn:nsA", "val", None),
            ElementState::Value(DfdlValue::Int(42)),
        )))
        .unwrap();
    let doc = InfosetDocument::with_root(ns_root);

    // Matching `xmlns` + `xsi:type="xs:int"` passes; wrong `xmlns`, empty `xmlns=""`,
    // wrong child `xmlns="urn:other"`, or mismatched `xsi:type="xs:long"` all fail.
    // Positive check: explicit `xmlns="urn:nsA"` and matching `xsi:type="xs:int"`.
    assert!(TdmlRunner::verify_infoset_with_schema(
        &doc,
        r#"<root xmlns="urn:nsA" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><val xsi:type="xs:int">42</val></root>"#,
        &schema,
        None,
    ));
    // Wrong root namespace (`urn:wrong` != `urn:nsA`) must fail.
    assert!(!TdmlRunner::verify_infoset_with_schema(
        &doc,
        r#"<root xmlns="urn:wrong"><val>42</val></root>"#,
        &schema,
        None,
    ));
    // Explicit empty default namespace (`xmlns=""`) suppresses schema namespace and must fail.
    assert!(!TdmlRunner::verify_infoset_with_schema(
        &doc,
        r#"<root xmlns=""><val>42</val></root>"#,
        &schema,
        None,
    ));
    // Child `<val>` rebinding `xmlns="urn:other"` disagrees with `urn:nsA` and must fail.
    assert!(!TdmlRunner::verify_infoset_with_schema(
        &doc,
        r#"<root xmlns="urn:nsA"><val xmlns="urn:other">42</val></root>"#,
        &schema,
        None,
    ));
    // Expected `xsi:type="xs:long"` disagrees with actual `DfdlValue::Int` (`xs:int`).
    assert!(!TdmlRunner::verify_infoset_with_schema(
        &doc,
        r#"<root xmlns="urn:nsA" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><val xsi:type="xs:long">42</val></root>"#,
        &schema,
        None,
    ));

    // Float/double pure relative tolerance and signed-zero equality:
    // `0.0` vs `1e-7` has infinite relative error and fails; `+0.0` vs `-0.0` signs differ.
    let f_zero = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("f"),
        ElementState::Value(DfdlValue::Float(0.0)),
    ));
    assert!(!TdmlRunner::verify_infoset(&f_zero, "<f>1e-7</f>"));
    assert!(!TdmlRunner::verify_infoset(&f_zero, "<f>-0.0</f>"));
    // `-0.0` matches `-0.0` but rejects `+0.0` (`is_sign_negative()` check).
    let d_neg_zero = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("d"),
        ElementState::Value(DfdlValue::Double(-0.0)),
    ));
    assert!(!TdmlRunner::verify_infoset(&d_neg_zero, "<d>0.0</d>"));
    assert!(TdmlRunner::verify_infoset(&d_neg_zero, "<d>-0.0</d>"));

    // Strict CR non-stripping when expected has no newline (`"a\rb"` != `"ab"`).
    let cr_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("s"),
        ElementState::Value(DfdlValue::String("a\rb".to_string())),
    ));
    assert!(!TdmlRunner::verify_infoset(&cr_doc, "<s>ab</s>"));

    // xs:time preserves sub-millisecond digits (no unconditional millis truncation):
    // `.0001` does not equal `12:00:00`, while trailing insignificant zero `.00010` matches.
    let t_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("t"),
        ElementState::Value(DfdlValue::Time("12:00:00.0001".into())),
    ));
    assert!(!TdmlRunner::verify_infoset(&t_doc, "<t>12:00:00</t>"));
    assert!(TdmlRunner::verify_infoset(&t_doc, "<t>12:00:00.00010</t>"));

    // Plain .bin string without xsi:type="xs:anyURI" stays a String (not treated as blob URI).
    let bin_doc = TdmlRunner::parse_infoset_xml("<s>missing_blob.bin</s>").unwrap();
    assert_eq!(
        bin_doc.root.unwrap().state,
        ElementState::Value(DfdlValue::String("missing_blob.bin".to_string()))
    );
}

/// Verifies sub-byte bitstream comparison, unmappable sub-byte encoding errors, `ignoreCase="false"`, missing-model failures, and `twoPass` unparser convergence.
///
/// Confirms 4-bit vs 8-bit mismatch rejection in both MSBF and LSBF modes, explicit error on
/// `'Z'` under `X-DFDL-BITS-LSBF`, strict `defaultIgnoreCase="false"` error-case checking,
/// failure when a referenced external `.dfdl.xsd` model does not exist (no silent fallback to
/// `default_schema`), and `roundTrip="twoPass"` unparser convergence when `dfdl:ignoreCase="yes"`
/// accepts canonical re-parse output.
///
/// # Case Matrix
///
/// - **Bitstream length**: `4` bits `[0x03]` != `8` bits `[0x03]` in both MSBF and LSBF.
/// - **Sub-byte encoding error**: `'Z'` is invalid under `X-DFDL-BITS-LSBF` (only `'0'`/`'1'`).
/// - **Case 1 (`ic_false_err`)**: `defaultIgnoreCase="false"` rejects `"delimiter not found"` against `"Delimiter not found..."`.
/// - **Case 2 (`missing_model_case`)**: non-existent `nonexistent_model_xyz.dfdl.xsd` must fail instead of falling back to `default_schema`.
/// - **Case 3 (`unp_twopass_converge`)**: `roundTrip="twoPass"` unparser passes when canonical Pass-1 output (`"HDR:abc"`) reparses to `<msg>abc</msg>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
#[test]
fn test_tdml_strict_diagnostics_bitstream_missing_model_and_twopass_unparser() {
    // Sub-byte bitstreams_equal must reject 4-bit vs 8-bit mismatch even in MSBF/LSBF
    // Equal backing byte `0x03` still differs whenever bit lengths (`4` vs `8`) do not match.
    assert!(!TdmlRunner::bitstreams_equal(&[0x03], 4, &[0x03], 8, false));
    assert!(!TdmlRunner::bitstreams_equal(&[0x03], 4, &[0x03], 8, true));

    // Sub-byte unmappable character returns explicit error
    // `'Z'` cannot be represented in `X-DFDL-BITS-LSBF` (expects `'0'` or `'1'`).
    let bad_subbyte = TdmlDocumentPart {
        part_type: String::from("text"),
        content: String::from("Z"),
        bit_order: Some(String::from("MSBFirst")),
        byte_order: None,
        encoding: Some(String::from("X-DFDL-BITS-LSBF")),
        replace_dfdl_entities: false,
    };
    assert!(
        TdmlRunner::assemble_document_bytes_and_bits_with_base_dir(&[bad_subbyte], None).is_err()
    );

    // Minimal fallback schema passed to `run_suite`; case 2 must NOT fall back to it.
    let default_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"><xs:element name="dummy" type="xs:string"/></xs:schema>"#;

    // 1. ignoreCase="false" must NOT match wrong-case expected error
    // 2. Missing model must fail (not silently use default_schema)
    // 3. Unparser twoPass allows canonical Pass-1 output differing from lowercase input if Pass 2 converges
    let tdml_xml = r#"<tdml:testSuite xmlns:tdml="http://www.ibm.com/xmlns/dfdl/testData"
            xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            defaultIgnoreCase="false">
            <tdml:defineSchema name="caseDelim">
                <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
                <dfdl:format ref="GeneralFormat" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
                <xs:element name="msg" type="xs:string" dfdl:initiator="HDR:" dfdl:ignoreCase="yes"/>
            </tdml:defineSchema>
            <tdml:parserTestCase name="ic_false_err" root="msg" model="caseDelim">
                <tdml:document>BAD:abc</tdml:document>
                <tdml:errors><tdml:error>delimiter not found</tdml:error></tdml:errors>
            </tdml:parserTestCase>
            <tdml:parserTestCase name="missing_model_case" root="dummy" model="nonexistent_model_xyz.dfdl.xsd">
                <tdml:document>hello</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><dummy>hello</dummy></tdml:dfdlInfoset></tdml:infoset>
            </tdml:parserTestCase>
            <tdml:unparserTestCase name="unp_twopass_converge" root="msg" model="caseDelim" roundTrip="twoPass">
                <tdml:document>HDR:abc</tdml:document>
                <tdml:infoset><tdml:dfdlInfoset><msg xmlns="http://example.com">abc</msg></tdml:dfdlInfoset></tdml:infoset>
            </tdml:unparserTestCase>
        </tdml:testSuite>"#;

    // Run each case individually to isolate pass/fail behavior per scenario.
    let suite = TdmlTestSuite::parse_xml(tdml_xml).unwrap();
    // Case 1: `ignoreCase="false"` enforces case-sensitive error matching.
    let mut s0 = suite.clone();
    s0.test_cases = alloc::vec![suite.test_cases.first().unwrap().clone()];
    let rep0 = TdmlRunner::run_suite(&s0, default_schema);
    assert_eq!(
        rep0.failed, 1,
        "ignoreCase=false must reject case-mismatched error: {rep0:?}"
    );

    // Case 2: missing external model file must fail rather than falling back to `default_schema`.
    let mut s1 = suite.clone();
    s1.test_cases = alloc::vec![suite.test_cases.get(1).unwrap().clone()];
    let rep1 = TdmlRunner::run_suite(&s1, default_schema);
    assert_eq!(
        rep1.failed, 1,
        "missing model must fail without default_schema fallback: {rep1:?}"
    );

    // Case 3: `twoPass` unparser converges cleanly to expected `"HDR:abc"`.
    let mut s2 = suite.clone();
    s2.test_cases = alloc::vec![suite.test_cases.get(2).unwrap().clone()];
    let rep2 = TdmlRunner::run_suite(&s2, default_schema);
    assert_eq!(rep2.passed, 1, "twoPass unparser should pass: {rep2:?}");
}

/// Regression tests for `AUD-010`:
/// - Tier-6 bridges enforce matching `DFDLErrorKind` (never cross-match SDE vs Parse/Unparse).
/// - `length-valid-restriction` never matches unrelated `Validation` errors.
/// - `xs:dateTime` preserves sub-millisecond fractional digits by default.
/// - Float/double comparisons enforce `<= 4` IEEE-754 ULPs rather than loose `1e-6`/`1e-14`.
#[test]
fn test_aud010_error_match_kind_guards_and_strict_infoset_tolerances() {
    use dfdl_core::error::DFDLError;
    use dfdl_core::{ParseKind, SdeKind, ValidationKind};
    // 1. SDE expectation must NOT match a Parse error (and vice versa).
    let parse_tnp = DFDLError::parse(
        ParseKind::NumberPatternMismatch,
        "Parse Error: textNumberPattern parse failed",
    );
    assert!(!TdmlRunner::matches_expected_error(
        &parse_tnp,
        &["symbol may not be used in textNumberPattern".to_string()],
    ));
    let sde_sep = DFDLError::sde(
        SdeKind::InvalidPropertyValue,
        "Schema Definition Error: invalid sep for sequence",
    );
    assert!(!TdmlRunner::matches_expected_error(
        &sde_sep,
        &["separator missing".to_string()],
    ));
    let sde_bool = DFDLError::sde(
        SdeKind::InvalidPropertyValue,
        "Schema Definition Error: cannot convert to xs:boolean",
    );
    assert!(!TdmlRunner::matches_expected_error(
        &sde_bool,
        &["value is not a valid xs:boolean".to_string()],
    ));
    // 2. Unrelated Validation error must NOT match `length-valid-restriction`.
    let val_enum = DFDLError::validation(
        ValidationKind::FacetEnumeration,
        "Validation Error: value not in enumeration",
    );
    assert!(!TdmlRunner::matches_expected_error(
        &val_enum,
        &["length-valid-restriction".to_string()],
    ));
    // 3. Matching same-kind error still succeeds.
    let sde_tnp = DFDLError::sde(
        SdeKind::InvalidNumberPattern,
        "Schema Definition Error: invalid textNumberPattern",
    );
    assert!(TdmlRunner::matches_expected_error(
        &sde_tnp,
        &["symbol may not be used in textNumberPattern".to_string()],
    ));
    // 4. `xs:dateTime` preserves sub-millisecond digits by default.
    let dt_doc = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("dt"),
        ElementState::Value(DfdlValue::DateTime("2020-01-01T00:00:00.123456".into())),
    ));
    assert!(!TdmlRunner::verify_infoset(
        &dt_doc,
        "<dt>2020-01-01T00:00:00.123999</dt>"
    ));
    assert!(TdmlRunner::verify_infoset(
        &dt_doc,
        "<dt>2020-01-01T00:00:00.1234560</dt>"
    ));
    // 5. Float comparison rejects >4 ULP errors while accepting <=4 ULP rounding.
    let f_exact = 1.0_f32;
    let f_5ulps = f32::from_bits(f_exact.to_bits() + 5);
    let f_4ulps = f32::from_bits(f_exact.to_bits() + 4);
    let doc_5 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("f"),
        ElementState::Value(DfdlValue::Float(f_5ulps)),
    ));
    let doc_4 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("f"),
        ElementState::Value(DfdlValue::Float(f_4ulps)),
    ));
    assert!(!TdmlRunner::verify_infoset(&doc_5, "<f>1.0</f>"));
    assert!(TdmlRunner::verify_infoset(&doc_4, "<f>1.0</f>"));
    // Double: 5 ULPs from 1.0 must fail; 4 ULPs must pass.
    let d_5ulps = f64::from_bits(1.0_f64.to_bits() + 5);
    let d_4ulps = f64::from_bits(1.0_f64.to_bits() + 4);
    let ddoc_5 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("d"),
        ElementState::Value(DfdlValue::Double(d_5ulps)),
    ));
    let ddoc_4 = InfosetDocument::with_root(InfosetElement::simple(
        QName::local("d"),
        ElementState::Value(DfdlValue::Double(d_4ulps)),
    ));
    assert!(!TdmlRunner::verify_infoset(&ddoc_5, "<d>1.0</d>"));
    assert!(TdmlRunner::verify_infoset(&ddoc_4, "<d>1.0</d>"));
}

/// Verifies the opt-in `truncate_datetime_to_millis` engine tunable preserves full
/// sub-millisecond precision by default (`false`) and truncates to milliseconds when `true`.
#[test]
#[allow(clippy::panic)]
fn test_truncate_datetime_to_millis_engine_tunable() {
    use dfdl_core::io::bitstream::BitReader;
    use dfdl_core::io::{BitOrder, ByteOrder, SliceByteSource};
    use dfdl_parser::ParserEngine;
    use dfdl_schema::SchemaCompiler;

    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                             alignment="8" alignmentUnits="bits" leadingSkip="0" trailingSkip="0"
                             representation="text" encoding="US-ASCII" encodingErrorPolicy="error"
                             lengthKind="delimited" sequenceKind="ordered" initiatedContent="no"
                             initiator="" terminator="" separator="" calendarPatternKind="explicit"
                             calendarPattern="yyyy-MM-dd'T'HH:mm:ss.SSSSSSXXX"
                             calendarTimeZone="UTC" calendarCheckPolicy="strict"
                             calendarLanguage="en" calendarFirstDayOfWeek="Sunday"
                             calendarDaysInFirstWeek="4" calendarObserveDST="no"
                             textPadKind="none" textTrimKind="none" fillByte="%#r00;"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="ts" type="xs:dateTime"/>
        </xs:schema>"#;
    let input = b"2020-05-01T12:34:56.123456Z";

    let val_str = |doc: &InfosetDocument| -> String {
        match &doc.root.as_ref().unwrap().state {
            ElementState::Value(v) => v.to_string(),
            other => panic!("expected Value state, got {other:?}"),
        }
    };

    // Default (`false`): preserves full microsecond digits.
    let sch_exact = SchemaCompiler::compat().compile_str(xsd).unwrap();
    assert!(!sch_exact.truncate_datetime_to_millis());
    let mut r1 = BitReader::new(
        SliceByteSource::new(input),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let d1 = ParserEngine::new(&sch_exact, &mut r1)
        .parse_document()
        .unwrap();
    let s1 = val_str(&d1);
    assert!(s1.contains(".123456"), "expected exact micros, got: {s1}");

    // Opt-in schema tunable (`true`): truncates to millisecond precision (`.123`).
    let sch_trunc = SchemaCompiler::compat()
        .with_truncate_datetime_to_millis(true)
        .compile_str(xsd)
        .unwrap();
    assert!(sch_trunc.truncate_datetime_to_millis());
    let mut r2 = BitReader::new(
        SliceByteSource::new(input),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let d2 = ParserEngine::new(&sch_trunc, &mut r2)
        .parse_document()
        .unwrap();
    let s2 = val_str(&d2);
    assert!(s2.contains(".123") && !s2.contains(".123456"), "got: {s2}");

    // Runtime parser override (`set_truncate_datetime_to_millis(true)`) on default schema.
    let mut r3 = BitReader::new(
        SliceByteSource::new(input),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p3 = ParserEngine::new(&sch_exact, &mut r3);
    p3.set_truncate_datetime_to_millis(true);
    let d3 = p3.parse_document().unwrap();
    let s3 = val_str(&d3);
    assert!(s3.contains(".123") && !s3.contains(".123456"), "got: {s3}");
}
