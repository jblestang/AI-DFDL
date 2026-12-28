//! Differential and independent normative wire-vector tests covering architecture fixes W01-W07.

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetNode};
use dfdl_core::infoset::{DfdlValue, ElementState};
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::semantic::{BoundExprOp, FixedBinaryIneligibilityReason, SemanticTermKind};
use dfdl_sir::SemanticSchema;
use dfdl_unparser::UnparserEngine;

fn compile_xsd(xsd: &str) -> Result<SemanticSchema, String> {
    SchemaCompiler::compat()
        .compile_str(xsd)
        .map_err(|e| format!("compile failed: {e}"))
}

fn parse_with_stats(
    schema: &SemanticSchema,
    bytes: &[u8],
    force_general: bool,
) -> Result<(InfosetDocument, (usize, usize)), String> {
    let mut reader = BitReader::new(
        SliceByteSource::new(bytes),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = ParserEngine::new(schema, &mut reader).with_force_general_exec(force_general);
    let doc = engine
        .parse_document()
        .map_err(|e| format!("parse (force_general={force_general}) failed: {e}"))?;
    let stats = engine.fused_sequence_stats();
    Ok((doc, stats))
}

fn unparse_with_stats(
    schema: &SemanticSchema,
    doc: &InfosetDocument,
    force_general: bool,
) -> Result<(Vec<u8>, (usize, usize)), String> {
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine =
        UnparserEngine::new(schema, &mut writer).with_force_general_exec(force_general);
    engine
        .unparse_document(doc)
        .map_err(|e| format!("unparse (force_general={force_general}) failed: {e}"))?;
    let stats = engine.fused_sequence_stats();
    Ok((writer.into_sink().into_vec(), stats))
}

fn child_value<'a>(doc: &'a InfosetDocument, name: &str) -> Result<&'a DfdlValue, String> {
    let root = doc
        .root
        .as_ref()
        .ok_or_else(|| String::from("missing document root element"))?;
    for node in &root.children {
        let InfosetNode::Element(elem) = node;
        if elem.name.local_name == name {
            if let ElementState::Value(ref val) = elem.state {
                return Ok(val);
            }
            return Err(format!("element '{name}' has no scalar value"));
        }
    }
    Err(format!("missing child element '{name}'"))
}

#[test]
fn w01_wrapper_alignment_differential_and_folded() -> Result<(), String> {
    // Inner wrapper sequence aligns to 4 bytes after an 8-bit element (cum_bits = 8 -> skip 3 bytes).
    let xsd_rejected = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit"/>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="tag" type="xs:unsignedByte"/>
        <xs:sequence dfdl:alignment="4" dfdl:alignmentUnits="bytes">
          <xs:element name="val" type="xs:unsignedInt"/>
        </xs:sequence>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let sch_rej = compile_xsd(xsd_rejected)?;
    let has_wrapper_reason = sch_rej.terms_iter().any(|t| {
        matches!(
            &t.kind,
            SemanticTermKind::Sequence(sp)
                if sp.fixed_binary_ineligibility
                    == Some(FixedBinaryIneligibilityReason::WrapperAlignmentRequired)
        )
    });
    assert!(
        has_wrapper_reason,
        "expected WrapperAlignmentRequired on outer sequence"
    );

    // Wire: [tag=0x11][3 alignment bytes=0x00,0x00,0x00][val=0x12345678]
    let wire_rej = [0x11, 0x00, 0x00, 0x00, 0x12, 0x34, 0x56, 0x78];
    let (doc_f, _) = parse_with_stats(&sch_rej, &wire_rej, false)?;
    let (doc_g, _) = parse_with_stats(&sch_rej, &wire_rej, true)?;
    assert_eq!(doc_f, doc_g);
    let (out_f, _) = unparse_with_stats(&sch_rej, &doc_f, false)?;
    let (out_g, _) = unparse_with_stats(&sch_rej, &doc_g, true)?;
    assert_eq!(out_f, out_g);
    assert_eq!(out_f, wire_rej);

    // Inner wrapper sequence aligns to 2 bytes after 16-bit prefix (cum_bits = 16 -> multiple of 16).
    let xsd_folded = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit"/>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="hdr" type="xs:unsignedShort"/>
        <xs:sequence dfdl:alignment="2" dfdl:alignmentUnits="bytes">
          <xs:element name="payload" type="xs:unsignedByte"/>
        </xs:sequence>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let sch_ok = compile_xsd(xsd_folded)?;
    let wire_ok = [0xAA, 0xBB, 0xCC];
    let (doc_ok_f, stats_ok_f) = parse_with_stats(&sch_ok, &wire_ok, false)?;
    let (doc_ok_g, _) = parse_with_stats(&sch_ok, &wire_ok, true)?;
    assert_eq!(doc_ok_f, doc_ok_g);
    assert!(stats_ok_f.0 > 0, "expected fused hit for aligned wrapper");
    let (out_ok_f, ustats_ok_f) = unparse_with_stats(&sch_ok, &doc_ok_f, false)?;
    let (out_ok_g, _) = unparse_with_stats(&sch_ok, &doc_ok_g, true)?;
    assert_eq!(out_ok_f, wire_ok);
    assert_eq!(out_ok_g, wire_ok);
    assert!(ustats_ok_f.0 > 0);
    Ok(())
}

#[test]
fn w02_negative_contract_parity() -> Result<(), String> {
    let xsd_parse_only = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit"/>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="xs:unsignedByte" dfdlx:parseUnparsePolicy="parseOnly"/>
        <xs:element name="b" type="xs:unsignedByte"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let sch = compile_xsd(xsd_parse_only)?;
    let has_contract = sch.terms_iter().any(|t| {
        matches!(
            &t.kind,
            SemanticTermKind::Sequence(sp)
                if sp.fixed_binary_ineligibility
                    == Some(FixedBinaryIneligibilityReason::UnsupportedElementContract)
        )
    });
    assert!(has_contract);
    let (df, sf) = parse_with_stats(&sch, &[0x2A, 0x3B], false)?;
    let (dg, _) = parse_with_stats(&sch, &[0x2A, 0x3B], true)?;
    assert_eq!(df, dg);
    assert_eq!(sf.0, 0);
    Ok(())
}

#[test]
fn w03_independent_normative_wire_vectors() -> Result<(), String> {
    // Hand-encoded wire layout (total 22 bytes = 176 bits):
    // - i_be: xs:int (4B BE) = -42 = 0xFFFF_FFD6
    // - u_le: xs:unsignedShort (2B LE) = 0x1234 -> [0x34, 0x12]
    // - b3: 3-bit unsigned MSBF = 5 (0b101)
    // - b5: 5-bit unsigned MSBF = 25 (0b11001) -> byte = 0b1011_1001 = 0xB9
    // - f_be: xs:float (4B IEEE BE) = -0.0f32 -> 0x8000_0000
    // - d_le: xs:double (8B IEEE LE) = 1.5f64 (BE 0x3FF8_0000_0000_0000) -> [0,0,0,0,0,0,0xF8,0x3F]
    // - flag: xs:boolean (4B BE, true=7, false=0) -> [0,0,0,7]
    // - txt: xs:string (5B US-ASCII) = "HELLO" -> [0x48, 0x45, 0x4C, 0x4C, 0x4F]
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
               alignment="1" alignmentUnits="bits" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               binaryFloatRep="ieee" binaryBooleanTrueRep="7" binaryBooleanFalseRep="0"
               encodingErrorPolicy="error" lengthKind="explicit"/>
  <xs:element name="vec">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="i_be" type="xs:int" dfdl:lengthKind="implicit"/>
        <xs:element name="u_le" type="xs:unsignedShort" dfdl:lengthKind="implicit" dfdl:byteOrder="littleEndian"/>
        <xs:element name="b3" type="xs:unsignedByte" dfdl:lengthUnits="bits" dfdl:length="3"/>
        <xs:element name="b5" type="xs:unsignedByte" dfdl:lengthUnits="bits" dfdl:length="5"/>
        <xs:element name="f_be" type="xs:float" dfdl:lengthKind="implicit"/>
        <xs:element name="d_le" type="xs:double" dfdl:lengthKind="implicit" dfdl:byteOrder="littleEndian"/>
        <xs:element name="flag" type="xs:boolean" dfdl:length="4"/>
        <xs:element name="txt" type="xs:string" dfdl:length="5" dfdl:alignment="8"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let mut wire = Vec::new();
    wire.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xD6]); // -42
    wire.extend_from_slice(&[0x34, 0x12]); // 0x1234 LE
    wire.push(0xB9); // b3=5, b5=25
    wire.extend_from_slice(&[0x80, 0x00, 0x00, 0x00]); // -0.0f32
    wire.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF8, 0x3F]); // 1.5f64 LE
    wire.extend_from_slice(&[0x00, 0x00, 0x00, 0x07]); // bool true=7
    wire.extend_from_slice(b"HELLO");

    let sch = compile_xsd(xsd)?;
    let (doc_f, pstats_f) = parse_with_stats(&sch, &wire, false)?;
    let (doc_g, _) = parse_with_stats(&sch, &wire, true)?;
    assert_eq!(doc_f, doc_g);
    assert!(
        pstats_f.0 > 0,
        "expected fused parse hit on normative vector"
    );

    assert_eq!(child_value(&doc_f, "i_be")?, &DfdlValue::Int(-42));
    assert_eq!(
        child_value(&doc_f, "u_le")?,
        &DfdlValue::UnsignedShort(0x1234)
    );
    assert_eq!(child_value(&doc_f, "b3")?, &DfdlValue::UnsignedByte(5));
    assert_eq!(child_value(&doc_f, "b5")?, &DfdlValue::UnsignedByte(25));
    let f_bits = match child_value(&doc_f, "f_be")? {
        DfdlValue::Float(f) => f.to_bits(),
        other => return Err(format!("unexpected f_be value: {other:?}")),
    };
    assert_eq!(f_bits, 0x8000_0000, "negative zero sign bit must survive");
    assert_eq!(child_value(&doc_f, "d_le")?, &DfdlValue::Double(1.5));
    assert_eq!(child_value(&doc_f, "flag")?, &DfdlValue::Boolean(true));
    assert_eq!(
        child_value(&doc_f, "txt")?,
        &DfdlValue::String(String::from("HELLO"))
    );

    let (out_f, ustats_f) = unparse_with_stats(&sch, &doc_f, false)?;
    let (out_g, _) = unparse_with_stats(&sch, &doc_g, true)?;
    assert_eq!(out_f, wire);
    assert_eq!(out_g, wire);
    assert!(ustats_f.0 > 0, "expected fused unparse hit");

    // Invalid binary boolean rep (2 instead of 0 or 7) must fail cleanly in both modes.
    let mut bad_bool = wire;
    if let Some(b) = bad_bool.get_mut(22) {
        *b = 2;
    }
    let err_f = ParserEngine::new(
        &sch,
        &mut BitReader::new(
            SliceByteSource::new(&bad_bool),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        ),
    )
    .parse_document()
    .err()
    .ok_or_else(|| String::from("expected invalid boolean error in fused mode"))?;
    let err_g = ParserEngine::new(
        &sch,
        &mut BitReader::new(
            SliceByteSource::new(&bad_bool),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        ),
    )
    .with_force_general_exec(true)
    .parse_document()
    .err()
    .ok_or_else(|| String::from("expected invalid boolean error in general mode"))?;
    assert_eq!(err_f.kind, DFDLErrorKind::Parse);
    assert_eq!(err_f.kind, err_g.kind);
    Ok(())
}

#[test]
fn w04_external_content_length_ovc_fallback_parity() -> Result<(), String> {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               binaryFloatRep="ieee" lengthKind="implicit"/>
  <xs:element name="pkt">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="len" type="xs:unsignedShort"
                    dfdl:outputValueCalc="{ dfdl:contentLength(../body, 'bytes') }"/>
        <xs:element name="body">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="id" type="xs:unsignedShort"/>
              <xs:element name="val" type="xs:float"/>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let sch = compile_xsd(xsd)?;
    assert!(
        sch.needs_unparsed_start_bits(),
        "contentLength(../body, 'bytes') must set needs_unparsed_start_bits()"
    );
    let wire = [0x00, 0x06, 0x00, 0x2A, 0x40, 0x40, 0x00, 0x00]; // len=6, id=42, val=3.0
    let (doc_f, _) = parse_with_stats(&sch, &wire, false)?;
    let (doc_g, _) = parse_with_stats(&sch, &wire, true)?;
    assert_eq!(doc_f, doc_g);

    let (out_f, ustats_f) = unparse_with_stats(&sch, &doc_f, false)?;
    let (out_g, _) = unparse_with_stats(&sch, &doc_g, true)?;
    assert_eq!(out_f, wire);
    assert_eq!(out_g, wire);
    assert!(
        ustats_f.1 > 0,
        "expected unparser fixed-binary fallback when needs_unparsed_start_bits() is true"
    );
    Ok(())
}

#[test]
fn w06_bound_expr_dispatch_discriminator_and_length_parity() -> Result<(), String> {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineVariable name="strLen" type="xs:int" defaultValue="4" external="true"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="payload" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="{ $strLen }"/>
        <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
          <xs:element name="code42" type="xs:unsignedByte" dfdl:choiceBranchKey="42">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:discriminator test="{ . eq 42 }"/>
            </xs:appinfo></xs:annotation>
          </xs:element>
          <xs:element name="other" type="xs:unsignedByte" dfdl:choiceBranchKey="99"/>
        </xs:choice>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let sch = compile_xsd(xsd)?;
    assert!(sch
        .expr_inventory()
        .iter()
        .any(|e| matches!(e.bound_op, Some(BoundExprOp::VarSlotLoad(_)))));
    assert!(sch.expr_inventory().iter().any(|e| matches!(
        e.bound_op,
        Some(BoundExprOp::LookAheadU64 {
            cast_to_string: true,
            ..
        })
    )));
    assert!(sch
        .expr_inventory()
        .iter()
        .any(|e| matches!(e.bound_op, Some(BoundExprOp::SelfEqLiteral(_)))));

    let wire = [b'A', b'B', b'C', b'D', 42];
    let (df, _) = parse_with_stats(&sch, &wire, false)?;
    let (dg, _) = parse_with_stats(&sch, &wire, true)?;
    assert_eq!(df, dg);
    assert_eq!(child_value(&df, "code42")?, &DfdlValue::UnsignedByte(42));
    Ok(())
}

#[test]
fn w07_implicit_alignment_arc_dedup_via_xsd() -> Result<(), String> {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="implicit"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit"/>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="xs:int"/>
        <xs:element name="b" type="xs:int"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let xsd_single = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="implicit"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit"/>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="xs:int"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let sch_single = compile_xsd(xsd_single)?;
    let sch = compile_xsd(xsd)?;
    assert_eq!(sch.term_count(), 4);
    assert_eq!(
        sch.unique_format_pool_entries(),
        sch_single.unique_format_pool_entries(),
        "identical implicit-alignment simple elements must share deduplicated SIR format pools without growing pool entries"
    );
    let term_a = sch
        .find_term_by_name("a")
        .and_then(|id| sch.semantic_term(id))
        .ok_or_else(|| String::from("missing term 'a'"))?;
    let term_b = sch
        .find_term_by_name("b")
        .and_then(|id| sch.semantic_term(id))
        .ok_or_else(|| String::from("missing term 'b'"))?;
    assert_eq!(term_a.framing, term_b.framing);
    Ok(())
}

#[test]
fn perf_speculative_discriminator_pou_vs_non_pou_error() -> Result<(), String> {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit"/>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:choice>
          <xs:element name="b1" type="xs:unsignedByte">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:discriminator test="{ . eq 1 }"/>
            </xs:appinfo></xs:annotation>
          </xs:element>
          <xs:element name="b2" type="xs:unsignedByte">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:discriminator test="{ . eq 2 }"/>
            </xs:appinfo></xs:annotation>
          </xs:element>
        </xs:choice>
        <xs:element name="tail" type="xs:unsignedByte">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:discriminator test="{ . eq 9 }"/>
          </xs:appinfo></xs:annotation>
        </xs:element>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let sch = compile_xsd(xsd)?;
    // Matching second branch inside PoU succeeds identically under fast & general execution.
    let (df, _) = parse_with_stats(&sch, &[2, 9], false)?;
    let (dg, _) = parse_with_stats(&sch, &[2, 9], true)?;
    assert_eq!(df, dg);

    // Exhausting all speculative choice branches still reports full failure diagnostics.
    let choice_err = ParserEngine::new(
        &sch,
        &mut BitReader::new(
            SliceByteSource::new(&[3, 9]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        ),
    )
    .parse_document()
    .err()
    .ok_or_else(|| String::from("expected choice failure on unmatched discriminator"))?;
    assert_eq!(choice_err.kind, DFDLErrorKind::Parse);
    let choice_msg = choice_err.message.as_str();
    assert!(choice_msg.contains("All Choice Alternatives Failed"));
    assert!(choice_msg.contains("Discriminator failed"));

    // Outside PoU (`tail`), discriminator failure preserves detailed path diagnostic.
    let tail_err = ParserEngine::new(
        &sch,
        &mut BitReader::new(
            SliceByteSource::new(&[2, 7]),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        ),
    )
    .parse_document()
    .err()
    .ok_or_else(|| String::from("expected tail discriminator failure outside PoU"))?;
    assert_eq!(tail_err.kind, DFDLErrorKind::Parse);
    assert!(tail_err.message.as_str().contains("Discriminator failed"));
    Ok(())
}

#[test]
fn w08_aligned_slice_be_le_bcd_lookahead_and_mid_error_position() -> Result<(), String> {
    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" fillByte="%#r00;"
               encoding="US-ASCII" encodingErrorPolicy="replace"
               lengthUnits="bytes" binaryNumberRep="binary"
               lengthKind="implicit" binaryFloatRep="ieee"
               calendarLanguage="en" calendarTimeZone="UTC"/>
  <xs:element name="pkt">
    <xs:complexType>
      <xs:sequence>
        <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
          <xs:element name="rec" dfdl:initiator="T" dfdl:choiceBranchKey="84">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="i32le" type="xs:int" dfdl:byteOrder="littleEndian"/>
                <xs:element name="u16be" type="xs:unsignedShort"/>
                <xs:element name="f32le" type="xs:float" dfdl:byteOrder="littleEndian"/>
                <xs:element name="f64be" type="xs:double"/>
                <xs:element name="tod" type="xs:time" dfdl:binaryCalendarRep="bcd"
                            dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="hhmmss"
                            dfdl:lengthKind="explicit" dfdl:length="3"/>
                <xs:element name="flag" type="xs:boolean" dfdl:binaryBooleanTrueRep="1"
                            dfdl:binaryBooleanFalseRep="0" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="tag" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:choice>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let sch = compile_xsd(xsd)?;
    let mut wire = Vec::new();
    wire.push(b'T');
    wire.extend_from_slice(&(-42_i32).to_le_bytes());
    wire.extend_from_slice(&0x1234_u16.to_be_bytes());
    wire.extend_from_slice(&3.5_f32.to_le_bytes());
    wire.extend_from_slice(&(-9.25_f64).to_be_bytes());
    wire.extend_from_slice(&[0x12, 0x34, 0x56]); // 12:34:56 -> hhmmss "00:34:56"
    wire.push(1);
    wire.extend_from_slice(b"ABCD");

    let (doc_f, pstats) = parse_with_stats(&sch, &wire, false)?;
    let (doc_g, _) = parse_with_stats(&sch, &wire, true)?;
    assert_eq!(doc_f, doc_g);
    assert!(pstats.0 >= 1, "expected fused aligned sequence hit");

    let (out_f, ustats) = unparse_with_stats(&sch, &doc_f, false)?;
    let (out_g, _) = unparse_with_stats(&sch, &doc_g, true)?;
    assert_eq!(out_f, out_g);
    assert_eq!(out_f, wire);
    assert!(ustats.0 >= 1, "expected fused aligned stack unparse hit");

    // Corrupt `flag` (after T + 4 + 2 + 4 + 8 + 3 = byte 22 = bit 176) -> exact position preserved.
    let mut bad_bool = wire.clone();
    if let Some(slot) = bad_bool.get_mut(22) {
        *slot = 7;
    }
    let mut r_fast = BitReader::new(
        SliceByteSource::new(&bad_bool),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_fast = ParserEngine::new(&sch, &mut r_fast)
        .parse_document()
        .err()
        .ok_or_else(|| String::from("expected invalid boolean error on fast path"))?;
    let mut r_gen = BitReader::new(
        SliceByteSource::new(&bad_bool),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_gen = ParserEngine::new(&sch, &mut r_gen)
        .with_force_general_exec(true)
        .parse_document()
        .err()
        .ok_or_else(|| String::from("expected invalid boolean error on general path"))?;
    assert_eq!(err_fast.kind, err_gen.kind);
    assert_eq!(r_fast.position().0, r_gen.position().0);

    // Non-matching lookAhead choice byte returns exact unmatched dispatch error.
    let mut r_miss = BitReader::new(
        SliceByteSource::new(b"Z"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_miss = ParserEngine::new(&sch, &mut r_miss)
        .parse_document()
        .err()
        .ok_or_else(|| String::from("expected unmatched dispatch error"))?;
    assert_eq!(err_miss.kind, DFDLErrorKind::Parse);
    assert!(err_miss.message.as_str().contains("(90)"));
    Ok(())
}

#[test]
fn w09_lookahead_variants_padchar_ascii_and_pattern_peek_parity() -> Result<(), String> {
    use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};

    // 1. CompiledLookAheadDispatch across fn:string + custom prefix, non-zero offset, 16-bit, 4-bit, key_ranges, EOF.
    let xsd_la = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:fn="http://www.w3.org/2005/xpath-functions"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:ext="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
               encoding="US-ASCII" encodingErrorPolicy="replace"
               lengthUnits="bytes" binaryNumberRep="binary" lengthKind="implicit"/>
  <xs:element name="pkt">
    <xs:complexType>
      <xs:sequence>
        <xs:choice dfdl:choiceDispatchKey="{ fn:string(ext:lookAhead(8, 8)) }">
          <xs:element name="b1" dfdl:choiceBranchKey="42">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="hdr" type="xs:unsignedByte"/>
                <xs:element name="tag" type="xs:unsignedByte"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
          <xs:element name="b_range" ext:choiceBranchKeyRanges="50 60">
            <xs:complexType>
              <xs:sequence>
                <xs:element name="hdr" type="xs:unsignedByte"/>
                <xs:element name="tag" type="xs:unsignedByte"/>
              </xs:sequence>
            </xs:complexType>
          </xs:element>
        </xs:choice>
        <xs:choice dfdl:choiceDispatchKey="{ fn:string(ext:lookAhead(0, 16)) }">
          <xs:element name="w16" type="xs:unsignedShort" dfdl:choiceBranchKey="4660"/>
        </xs:choice>
        <xs:choice dfdl:choiceDispatchKey="{ fn:string(ext:lookAhead(0, 4)) }">
          <xs:element name="n4" type="xs:unsignedByte" dfdl:lengthKind="explicit" dfdl:lengthUnits="bits" dfdl:length="8" dfdl:choiceBranchKey="10"/>
        </xs:choice>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let sch_la = compile_xsd(xsd_la)?;
    let wire_la = [0x01u8, 55u8, 0x12u8, 0x34u8, 0xA5u8];
    let (doc_f, _) = parse_with_stats(&sch_la, &wire_la, false)?;
    let (doc_g, _) = parse_with_stats(&sch_la, &wire_la, true)?;
    assert_eq!(doc_f, doc_g);

    // Direct EOF on lookAhead returns Parse error cleanly (fast == general).
    let mut r_eof_f = BitReader::new(
        SliceByteSource::new(&[0x01u8]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_eof_f = ParserEngine::new(&sch_la, &mut r_eof_f)
        .parse_document()
        .err()
        .ok_or_else(|| String::from("expected EOF lookAhead parse error on fast path"))?;
    let mut r_eof_g = BitReader::new(
        SliceByteSource::new(&[0x01u8]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let err_eof_g = ParserEngine::new(&sch_la, &mut r_eof_g)
        .with_force_general_exec(true)
        .parse_document()
        .err()
        .ok_or_else(|| String::from("expected EOF lookAhead parse error on general path"))?;
    assert_eq!(err_eof_f.kind, DFDLErrorKind::Parse);
    assert_eq!(err_eof_f.kind, err_eof_g.kind);

    // PortableValidator supports LookAheadBits on both offset=8 and 16-bit dispatch.
    let val_plan = ValidatorPlan::compile(&sch_la).map_err(|r| format!("validator plan: {r:?}"))?;
    let mut validator = PortableValidator::new(val_plan, ValidatorConfig::default());
    assert!(validator.validate(&wire_la).is_valid);

    // "T" branch key must NOT falsely match byte 84 on lookAhead(0,8).
    let xsd_char_key = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1"
               encoding="US-ASCII" encodingErrorPolicy="replace" lengthKind="explicit" lengthUnits="bytes"/>
  <xs:element name="r">
    <xs:complexType>
      <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
        <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="T"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let sch_char_key = compile_xsd(xsd_char_key)?;
    assert!(ParserEngine::new(
        &sch_char_key,
        &mut BitReader::new(
            SliceByteSource::new(b"T"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        ),
    )
    .parse_document()
    .is_err());
    assert!(ValidatorPlan::compile(&sch_char_key).is_err());

    // 2. FixedAsciiString padChar/trimChar (%#r00; Left, '_' Right, '_' odd-width Center) parity.
    let xsd_pad = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="text" encoding="US-ASCII" encodingErrorPolicy="replace"
               alignment="1" alignmentUnits="bytes" lengthUnits="bytes"
               textTrimKind="padChar" textPadKind="padChar"
               sequenceKind="ordered" initiatedContent="no"/>
  <xs:element name="rec">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="l" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"
                    dfdl:textStringJustification="left" dfdl:textStringPadCharacter="%#r00;"/>
        <xs:element name="r" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"
                    dfdl:textStringJustification="right" dfdl:textStringPadCharacter="_"/>
        <xs:element name="c" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"
                    dfdl:textStringJustification="center" dfdl:textStringPadCharacter="_"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let sch_pad = compile_xsd(xsd_pad)?;
    let wire_pad = b"HI\0\0\0___OK__AB_";
    let (p_fast, pstats) = parse_with_stats(&sch_pad, wire_pad, false)?;
    let (p_gen, _) = parse_with_stats(&sch_pad, wire_pad, true)?;
    assert_eq!(p_fast, p_gen);
    assert!(
        pstats.0 >= 1,
        "padded ASCII sequence must use fused fast path"
    );

    let (u_fast, ustats) = unparse_with_stats(&sch_pad, &p_fast, false)?;
    let (u_gen, _) = unparse_with_stats(&sch_pad, &p_gen, true)?;
    assert_eq!(u_fast, wire_pad);
    assert_eq!(u_fast, u_gen);
    assert!(
        ustats.0 >= 1,
        "padded ASCII unparse must use single-pass fused path"
    );

    // 3. Zero-alloc pattern '.' peek parity (ASCII, ISO-8859-1, UTF-8 multibyte, malformed error vs replace, EOF).
    for (enc, policy, payload, expect_ok) in [
        ("US-ASCII", "error", b"A".as_slice(), true),
        ("US-ASCII", "error", b"\n".as_slice(), false),
        ("US-ASCII", "error", b"".as_slice(), false),
        ("US-ASCII", "error", b"\xFF".as_slice(), false),
        ("US-ASCII", "replace", b"\xFF".as_slice(), true),
        ("ISO-8859-1", "error", b"\xE9".as_slice(), true),
        ("UTF-8", "error", "é".as_bytes(), true),
        ("UTF-8", "error", b"\xFF".as_slice(), false),
        ("UTF-8", "replace", b"\xFF".as_slice(), true),
    ] {
        let xsd_pat = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <dfdl:format representation="text" encoding="{enc}" encodingErrorPolicy="{policy}" alignment="1"/>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="ch" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="characters" minOccurs="0" maxOccurs="1" dfdl:occursCountKind="implicit">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:discriminator testKind="pattern" testPattern="."/>
          </xs:appinfo></xs:annotation>
        </xs:element>
        <xs:element name="tail" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="1" minOccurs="0" maxOccurs="1" dfdl:occursCountKind="implicit"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#
        );
        let sch_pat = compile_xsd(&xsd_pat)?;
        let mut r = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(&sch_pat, &mut r)
            .parse_document()
            .map_err(|e| format!("pattern schema ({enc}/{policy}, {payload:?}) failed: {e}"))?;
        let has_ch = doc.root.as_ref().is_some_and(|el| {
            el.children.iter().any(|c| {
                matches!(
                    c,
                    dfdl_core::infoset::InfosetNode::Element(ce) if ce.name.local_name == "ch"
                )
            })
        });
        assert_eq!(has_ch, expect_ok, "mismatch for {enc}/{policy} {payload:?}");
    }
    Ok(())
}
