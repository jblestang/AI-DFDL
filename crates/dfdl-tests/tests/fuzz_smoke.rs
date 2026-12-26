//! Deterministic adversarial smoke test suite mirroring all 5 `cargo-fuzz` targets
//! (`fuzz_xml`, `fuzz_schema`, `fuzz_parser`, `fuzz_regex`, `fuzz_layers`).
//!
//! Runs curated adversarial cases (deeply nested XML, malformed UTF-8, recursive XSDs,
//! catastrophic regex backtracking, gzip bombs, huge repeats) plus 200 deterministic
//! PRNG-mutated buffers per target under tight resource limits.

#![allow(clippy::unwrap_used)]

use dfdl_core::infoset::InfosetArena;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::limits::ResourceLimits;
use dfdl_kernel::shared::calendar::tz::{
    effective_tz_offset_minutes_at_hms, resolve_tz_name, CivilDateTime,
};
use dfdl_layers::ais::dearmor_ais_payload_with_bits;
use dfdl_layers::base64::decode_base64_mime_checked;
use dfdl_layers::byteswap::{swap_four_bytes, swap_two_bytes};
use dfdl_layers::gzip::{gzip_compress, gzip_decompress_with_limit, try_gzip_compress};
use dfdl_layers::linefold::try_unfold_imf;
use dfdl_parser::ParserEngine;
use dfdl_regex::{CompileOptions, DfdlRegex};
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;
use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};
use dfdl_xml::{XmlReader, XmlReaderLimits};

/// Simple deterministic xorshift64 PRNG so CI smoke runs are fully reproducible.
struct SmokePrng(u64);

impl SmokePrng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn fill_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push((self.next_u64() & 0xff) as u8);
        }
        out
    }

    fn ascii_bytes(&mut self, len: usize) -> Vec<u8> {
        const ALPHABET: &[u8] = b"<>\"'=/&;:?,(){}[]+*\\^$aAbB01 \t\r\n";
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let idx = (self.next_u64() as usize)
                .checked_rem(ALPHABET.len())
                .unwrap_or(0);
            if let Some(&b) = ALPHABET.get(idx) {
                out.push(b);
            }
        }
        out
    }
}

/// Drains `XmlReader` with tight limits without panicking.
fn run_xml(input: &str) {
    let limits = XmlReaderLimits {
        max_depth: 64,
        max_attributes: 64,
        max_token_length: 4096,
        max_entity_expansion_bytes: 64 * 1024,
        strict_namespaces: true,
    };
    let mut reader = XmlReader::with_limits(input, limits);
    for _ in 0..10_000 {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
}

#[test]
fn fuzz_smoke_xml() {
    let nested = format!("{}{}", "<a>".repeat(200), "</a>".repeat(200));
    let wide_attrs = format!(
        "<r {}/>",
        (0..200)
            .map(|i| format!("a{i}=\"v\""))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let curated = [
        "",
        "<",
        "<a>",
        "<!DOCTYPE x [<!ENTITY a \"b\">]><x>&a;</x>",
        "<a>&#x0;&#xD800;&#x110000;</a>",
        "<a><![CDATA[unterminated",
        nested.as_str(),
        wide_attrs.as_str(),
    ];
    for s in curated {
        run_xml(s);
    }
    let mut rng = SmokePrng(0xA1DF_D101);
    for i in 0..200 {
        let bytes = rng.ascii_bytes(i % 128);
        if let Ok(s) = core::str::from_utf8(&bytes) {
            run_xml(s);
        }
    }
}

#[test]
fn fuzz_smoke_schema() {
    let xml_limits = XmlReaderLimits {
        max_depth: 64,
        max_attributes: 64,
        max_token_length: 4096,
        max_entity_expansion_bytes: 64 * 1024,
        strict_namespaces: true,
    };
    let mut compiler = SchemaCompiler::with_limits(xml_limits);
    compiler.max_skip_length_in_bytes = 256;

    let curated = [
        "",
        "<xs:schema/>",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:defineFormat name="a"><dfdl:format ref="b"/></dfdl:defineFormat>
            <dfdl:defineFormat name="b"><dfdl:format ref="a"/></dfdl:defineFormat>
            <dfdl:format ref="a"/>
            <xs:element name="r" type="xs:string"/>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format representation="binary" byteOrder="bigEndian" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="r" type="xs:unsignedInt" dfdl:length="999999999999999"/>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:group name="g"><xs:sequence><xs:group ref="g"/></xs:sequence></xs:group>
            <xs:element name="r"><xs:complexType><xs:sequence><xs:group ref="g"/></xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
    ];
    for xsd in curated {
        let _ = compiler.compile_str(xsd);
    }
    let mut rng = SmokePrng(0xA1DF_D102);
    for i in 0..200 {
        let bytes = rng.ascii_bytes(i % 160);
        if let Ok(s) = core::str::from_utf8(&bytes) {
            let _ = compiler.compile_str(s);
        }
    }
}

#[test]
fn fuzz_smoke_parser_and_unparser() {
    let bin_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                         encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                         binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                         sequenceKind="ordered" initiatedContent="no"
                         initiator="" terminator="" separator="" floating="no"
                         leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="pkt"><xs:complexType><xs:sequence>
            <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
            <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                <xs:element name="a" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="1"/>
                <xs:element name="b" type="xs:string" dfdl:length="4" dfdl:choiceBranchKey="2"/>
            </xs:choice>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let csv_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="UTF-8" encodingErrorPolicy="replace"
                         byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bytes" lengthKind="delimited"
                         sequenceKind="ordered" initiatedContent="no"
                         initiator="" terminator="" separator=""
                         textPadKind="none" textTrimKind="none" fillByte="%#r20;"
                         floating="no" leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="csv"><xs:complexType><xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
            <xs:element name="item" type="xs:string" minOccurs="0" maxOccurs="16" dfdl:occursCountKind="parsed"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schemas = [
        SchemaCompiler::compat().compile_str(bin_xsd).unwrap(),
        SchemaCompiler::compat().compile_str(csv_xsd).unwrap(),
    ];
    let limits = ResourceLimits {
        max_array_occurrences: 32,
        max_nesting_depth: 32,
        ..Default::default()
    };

    let curated: &[&[u8]] = &[
        b"",
        b"\x01",
        b"\x01\x00\x02",
        b"\x02\xff\xfe\xfd\xfc",
        b",,,,,,,,,,,,,,,,",
        b"a,\xc3\x28,b,c\x00d",
    ];
    let mut rng = SmokePrng(0xA1DF_D103);
    for schema in &schemas {
        for payload in curated.iter().copied() {
            let mut reader = BitReader::new(
                SliceByteSource::new(payload),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut parser = ParserEngine::new(schema, &mut reader);
            parser.set_limits(limits);
            if let Ok(doc) = parser.parse_document() {
                let mut writer = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut unparser = UnparserEngine::new(schema, &mut writer);
                unparser.set_limits(limits);
                let _ = unparser.unparse_document(&doc);
            }
        }
        for i in 0..200 {
            let payload = rng.fill_bytes(i % 64);
            let mut reader = BitReader::new(
                SliceByteSource::new(&payload),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut parser = ParserEngine::new(schema, &mut reader);
            parser.set_limits(limits);
            if let Ok(doc) = parser.parse_document() {
                let mut writer = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut unparser = UnparserEngine::new(schema, &mut writer);
                unparser.set_limits(limits);
                let _ = unparser.unparse_document(&doc);
            }
        }
    }
}

#[test]
fn fuzz_smoke_regex() {
    let opts = CompileOptions {
        max_nesting_depth: 32,
        max_steps: 50_000,
        max_backtrack_frames: 4_096,
        ..Default::default()
    };

    // Adversarial ReDoS and malformed pattern cases must return cleanly within budget.
    let curated = [
        ("(a+)+$", "aaaaaaaaaaaaaaaaaaaaaa!"),
        ("([a-zA-Z]+)*$", "aaaaaaaaaaaaaaaaaaaaaa!"),
        (&"(".repeat(80), "abc"),
        ("(?<=\\w{1,100})a", "abc"),
        ("[[a-z]&&[^aeiou]]+", "hello world"),
        ("\\N{SNOWMAN}", "x"),
    ];
    for (pat, hay) in curated {
        if let Ok(re) = DfdlRegex::with_options(pat, opts) {
            let _ = re.try_is_match(hay);
            let _ = re.try_is_match_at_start(hay);
        }
    }
    let mut rng = SmokePrng(0xA1DF_D104);
    for i in 0..200 {
        let p = rng.ascii_bytes(i % 48);
        let h = rng.ascii_bytes(i % 64);
        if let (Ok(ps), Ok(hs)) = (core::str::from_utf8(&p), core::str::from_utf8(&h)) {
            if let Ok(re) = DfdlRegex::with_options(ps, opts) {
                let _ = re.try_is_match(hs);
            }
        }
    }
}

#[test]
fn fuzz_smoke_layers() {
    const MAX_OUT: usize = 64 * 1024;
    // Construct a compressed zero bomb (512 KiB zeros) and confirm bounded rejection.
    let big_zeros = vec![0u8; 512 * 1024];
    let gz_bomb = gzip_compress(&big_zeros, 6);
    assert!(gzip_decompress_with_limit(&gz_bomb, MAX_OUT).is_err());

    let curated: &[&[u8]] = &[
        b"",
        b"\x1f\x8b\x08\x00",
        b"!!!not-base64!!!====",
        b"Subject: hello\r\n world\r\n\tcontinuation\r\n\r\n",
        b"13u@dt?00000",
        &[0xff; 19],
    ];
    for data in curated {
        let _ = gzip_decompress_with_limit(data, MAX_OUT);
        let _ = decode_base64_mime_checked(data, MAX_OUT);
        let _ = try_unfold_imf(data);
        let _ = dearmor_ais_payload_with_bits(data);
        let mut b2 = data.to_vec();
        swap_two_bytes(&mut b2);
        let mut b4 = data.to_vec();
        swap_four_bytes(&mut b4);
    }

    let mut rng = SmokePrng(0xA1DF_D105);
    for i in 0..200 {
        let data = rng.fill_bytes(i % 128);
        let _ = gzip_decompress_with_limit(&data, MAX_OUT);
        let _ = decode_base64_mime_checked(&data, MAX_OUT);
        let _ = try_unfold_imf(&data);
        let _ = dearmor_ais_payload_with_bits(&data);
        let mut b2 = data.clone();
        swap_two_bytes(&mut b2);
        let mut b4 = data;
        swap_four_bytes(&mut b4);
    }
}

/// Smoke tests exercising the three Phase 3 hardened third-party boundaries (`AUD-F18`):
/// `miniz_oxide` unparse compression, `regex-syntax` `\p{...}` resolution, and `jiff` TZ lookup.
#[test]
fn fuzz_smoke_third_party_boundaries() {
    let mut rng = SmokePrng(0xA1DF_D106);
    for i in 0..200 {
        let data = rng.fill_bytes(i % 256);
        let level = (i % 12) as u8;
        if let Ok(gz) = try_gzip_compress(&data, level) {
            let (plain, consumed) = gzip_decompress_with_limit(&gz, 64 * 1024).unwrap();
            assert_eq!(consumed, gz.len());
            assert_eq!(plain, data);
        }
        if let Ok(s) = core::str::from_utf8(&data) {
            let _ = dfdl_regex::unicode::resolve_unicode_property(s, false, 0);
            if resolve_tz_name(s).is_some() {
                let dt = CivilDateTime {
                    year: 2026,
                    month: 6,
                    day: 15,
                    hour: 12,
                    minute: 0,
                    second: 0,
                };
                let _ = effective_tz_offset_minutes_at_hms(s, dt, true, false);
            }
        }
    }
}

/// Deterministic differential parity smoke test mirroring `fuzz_differential_parity`.
#[test]
fn fuzz_smoke_differential_parity() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
                         encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                         binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                         sequenceKind="ordered" initiatedContent="no"
                         initiator="" terminator="" separator="" floating="no"
                         leadingSkip="0" trailingSkip="0"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="pkt"><xs:complexType><xs:sequence>
            <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
            <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                <xs:element name="a" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="1"/>
                <xs:element name="b" type="xs:unsignedInt" dfdl:length="4" dfdl:choiceBranchKey="2"/>
            </xs:choice>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).unwrap();
    let plan = ValidatorPlan::compile(&schema).unwrap();
    let limits = ResourceLimits {
        max_array_occurrences: 32,
        max_nesting_depth: 32,
        ..ResourceLimits::default()
    };
    let mut rng = SmokePrng(0xA1DF_D107);
    let curated: &[&[u8]] = &[&[1, 0, 42], &[2, 1, 2, 3, 4], &[3, 0, 0], &[1], &[]];
    let mut inputs: Vec<Vec<u8>> = curated.iter().map(|s| s.to_vec()).collect();
    for i in 0..200 {
        let mut buf = rng.fill_bytes(i % 10);
        if i % 3 != 0 {
            if let Some(first) = buf.first_mut() {
                *first = ((i % 2) + 1) as u8;
            }
        }
        inputs.push(buf);
    }
    for payload in &inputs {
        let mut r_gen = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let gen_res = ParserEngine::new(&schema, &mut r_gen)
            .with_limits(limits)
            .with_force_general_exec(true)
            .parse_document();
        let gen_bits = r_gen.position().0;

        let mut r_fast = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut arena = InfosetArena::new();
        let fast_res = ParserEngine::new(&schema, &mut r_fast)
            .with_limits(limits)
            .with_force_general_exec(false)
            .parse_into_arena_checked(&mut arena);
        let fast_bits = r_fast.position().0;

        let mut validator = PortableValidator::new(plan.clone(), ValidatorConfig::default());
        let outcome = validator.validate(payload);

        match (&gen_res, &fast_res) {
            (Ok(gen_doc), Ok(())) => {
                assert_eq!(gen_bits, fast_bits);
                assert_eq!(gen_doc, &arena.to_document().unwrap());
                assert!(outcome.processing_error.is_none());
                assert_eq!(outcome.consumed_bits, gen_bits);

                let mut w_gen = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let mut w_fast = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                UnparserEngine::new(&schema, &mut w_gen)
                    .with_limits(limits)
                    .with_force_general_exec(true)
                    .unparse_document(gen_doc)
                    .unwrap();
                UnparserEngine::new(&schema, &mut w_fast)
                    .with_limits(limits)
                    .with_force_general_exec(false)
                    .unparse_arena(&arena)
                    .unwrap();
                assert_eq!(w_gen.into_sink().into_vec(), w_fast.into_sink().into_vec());
            }
            (Err(e1), Err(e2)) => {
                assert_eq!(e1.kind, e2.kind);
                assert!(outcome.processing_error.is_some());
            }
            (r1, r2) => assert!(
                matches!((r1, r2), (Ok(_), Ok(())) | (Err(_), Err(_))),
                "differential smoke mismatch: gen={r1:?}, fast={r2:?}"
            ),
        }
    }
}

/// Deterministic smoke tests mirroring `fuzz_jit`, `fuzz_expression`, and
/// `fuzz_unparser_arbitrary` (`AUD-H21`).
#[test]
fn fuzz_smoke_jit_expression_and_unparser_arbitrary() {
    use dfdl_core::expr::parse_expr;
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_core::types::{InfosetPath, QName};
    use dfdl_expression::{eval_expr, ExprContext};
    use dfdl_jit::{HybridRuntime, JitCompiler};

    let jit_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
          alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
          encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
          binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
          sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
          floating="no" leadingSkip="0" trailingSkip="0"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="pkt"><xs:complexType><xs:sequence>
        <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
        <xs:element name="a" type="xs:unsignedShort" dfdl:length="2"/>
        <xs:element name="b" type="xs:unsignedInt" dfdl:length="4"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let jit_schema = SchemaCompiler::compat().compile_str(jit_xsd).unwrap();
    let dec = JitCompiler::compile(&jit_schema, None).unwrap();
    let hybrid = HybridRuntime::new(&jit_schema);
    let mut rng = SmokePrng(0xBAD5_EED1);
    for i in 0..100 {
        let data = rng.fill_bytes(i % 16);
        let mut rec = vec![0u8; dec.record_size()];
        let _ = dec.decode(&data, &mut rec);
        if let Ok(doc) = hybrid.parse_document(&data) {
            let _ = hybrid.unparse_document(&doc);
        }
    }

    let root = InfosetPath::parse("/root");
    for expr in [
        "1 + 2 * 3",
        "xs:decimal('1') div xs:decimal('3')",
        "fn:concat('a', 'b', 'c')",
        "-(xs:decimal(' 1.5 '))",
        "xs:long('-9223372036854775808') idiv xs:long('-1')",
        "parent::..",
        "self::.",
    ] {
        if let Ok(ast) = parse_expr(expr) {
            let mut ctx = ExprContext::new(None, &root, &[]).with_max_work(10_000);
            let _ = eval_expr(&ast, &mut ctx);
        }
    }

    let unp_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
          alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
          encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
          binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
          sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
          floating="no" leadingSkip="0" trailingSkip="0"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
        <xs:element name="b" type="xs:string" dfdl:representation="text" dfdl:alignment="8" dfdl:alignmentUnits="bits" dfdl:length="4" dfdl:textPadKind="padChar" dfdl:textStringPadCharacter="%SP;" dfdl:textStringJustification="left" dfdl:truncateSpecifiedLengthString="no"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let unp_schema = SchemaCompiler::compat().compile_str(unp_xsd).unwrap();
    for i in 0..50 {
        let mut r_el = InfosetElement::complex(QName::local("r"));
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::UnsignedByte((i & 0xff) as u8)),
            )));
        let s = if i % 2 == 0 { "hi" } else { "too_long_value" };
        r_el.children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("b"),
                ElementState::Value(DfdlValue::String(String::from(s))),
            )));
        let doc = InfosetDocument::with_root(r_el);
        let mut w = BitWriter::new(
            VecByteSink::with_max_bytes(4096),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let _ = UnparserEngine::new(&unp_schema, &mut w)
            .with_limits(ResourceLimits::default())
            .unparse_document(&doc);
    }
}

/// Deterministic property-style smoke test (`AUD-M14`) exercising 500+ randomized
/// arbitrary infoset trees (mixed `Value`/`Empty`/`Nil`/`NoValue` states, extra and
/// missing children) plus parse→unparse→reparse invariants across binary and text schemas.
#[test]
fn fuzz_smoke_unparser_arbitrary_trees_and_roundtrip_properties() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_core::types::QName;

    let bin_choice_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
          alignment="8" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bytes"
          encoding="ISO-8859-1" encodingErrorPolicy="error" fillByte="%#r00;"
          binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee"
          sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
          floating="no" leadingSkip="0" trailingSkip="0"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="pkt"><xs:complexType><xs:sequence>
        <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
        <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
          <xs:element name="i" type="xs:int" dfdl:length="4" dfdl:choiceBranchKey="1"/>
          <xs:element name="u" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="2"/>
        </xs:choice>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let text_csv_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="text" encoding="UTF-8" encodingErrorPolicy="replace"
          byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
          alignment="1" alignmentUnits="bytes" lengthKind="delimited"
          sequenceKind="ordered" initiatedContent="no" initiator="" terminator="" separator=""
          textPadKind="none" textTrimKind="none" fillByte="%#r20;"
          separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty"
          emptyValueDelimiterPolicy="both" escapeSchemeRef=""
          floating="no" leadingSkip="0" trailingSkip="0"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="csv"><xs:complexType><xs:sequence dfdl:separator=",">
        <xs:element name="item" type="xs:string" nillable="true" dfdl:nilValue="NIL" minOccurs="0" maxOccurs="8" dfdl:occursCountKind="parsed"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;

    let bin_schema = SchemaCompiler::compat()
        .compile_str(bin_choice_xsd)
        .unwrap();
    let csv_schema = SchemaCompiler::compat().compile_str(text_csv_xsd).unwrap();
    let mut rng = SmokePrng(0xA1DF_D401);

    // 1. 500 arbitrary infoset trees unparsed without panics under bounded sink.
    for iter in 0..500usize {
        let is_bin = (iter & 1) == 0;
        let schema = if is_bin { &bin_schema } else { &csv_schema };
        let mut root = InfosetElement::complex(QName::local(if is_bin { "pkt" } else { "csv" }));
        let count = (rng.next_u64() as usize) % 6;
        for c in 0..count {
            let name = if is_bin {
                match c {
                    0 => "tag",
                    1 if (rng.next_u64() & 1) == 0 => "i",
                    1 => "u",
                    _ => "extra",
                }
            } else {
                "item"
            };
            let state = match rng.next_u64() % 8 {
                0 => ElementState::Nil,
                1 => ElementState::Empty,
                2 => ElementState::NoValue,
                3 => ElementState::Value(DfdlValue::UnsignedByte((rng.next_u64() & 0xff) as u8)),
                4 => ElementState::Value(DfdlValue::Int(rng.next_u64() as i32)),
                5 => ElementState::Value(DfdlValue::Double(f64::from_bits(rng.next_u64()))),
                6 => ElementState::Value(DfdlValue::Boolean((rng.next_u64() & 1) == 1)),
                _ => {
                    let len = (rng.next_u64() as usize) % 12;
                    let raw = rng.ascii_bytes(len);
                    let s = String::from_utf8_lossy(&raw).into_owned();
                    ElementState::Value(DfdlValue::String(s))
                }
            };
            let mut el = InfosetElement::simple(QName::local(name), state);
            if matches!(el.state, ElementState::Nil) {
                el.nil_attribute = Some(true);
            }
            root.children.push(InfosetNode::Element(el));
        }
        let doc = InfosetDocument::with_root(root);
        let mut w = BitWriter::new(
            VecByteSink::with_max_bytes(4096),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let _ = UnparserEngine::new(schema, &mut w)
            .with_limits(ResourceLimits::default())
            .unparse_document(&doc);
    }

    // 2. Round-trip property check: any valid binary choice payload satisfies
    //    parse -> unparse -> byte-identical output and identical re-parsed infoset.
    for _ in 0..200 {
        let len = if (rng.next_u64() & 1) == 0 { 5 } else { 3 };
        let mut bytes = rng.fill_bytes(len);
        if let Some(tag) = bytes.first_mut() {
            *tag = if len == 5 { 1 } else { 2 };
        }
        let mut r1 = BitReader::new(
            SliceByteSource::new(&bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc1 = ParserEngine::new(&bin_schema, &mut r1)
            .parse_document()
            .unwrap();
        let mut w = BitWriter::new(
            VecByteSink::with_max_bytes(64),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        UnparserEngine::new(&bin_schema, &mut w)
            .unparse_document(&doc1)
            .unwrap();
        w.flush().unwrap();
        let out = w.into_sink().into_vec();
        assert_eq!(out, bytes);
        let mut r2 = BitReader::new(
            SliceByteSource::new(&out),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc2 = ParserEngine::new(&bin_schema, &mut r2)
            .parse_document()
            .unwrap();
        assert_eq!(doc1, doc2);
    }
}
