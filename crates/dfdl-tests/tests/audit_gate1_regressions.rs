//! Gate 1 audit remediation regression tests (`AUD-C02`, `AUD-H03`, `AUD-M05`, `AUD-M04`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::io::{BitOrder, BitReader, ByteOrder, SliceByteSource};
use dfdl_core::limits::ResourceLimits;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;

const TEXT_BASE_FMT: &str = r#"representation="text" encoding="US-ASCII" encodingErrorPolicy="error" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator="" separator="" initiatedContent="no" sequenceKind="ordered" lengthKind="delimited" textPadKind="none" textTrimKind="none" textStringJustification="left" truncateSpecifiedLengthString="no" ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both" escapeSchemeRef="" separatorPosition="infix" separatorSuppressionPolicy="trailingEmpty" documentFinalTerminatorCanBeMissing="yes" fillByte="%#r20;""#;

/// `AUD-C02`: External override on `$A`, reading lazy-default `$B` (`defaultValue="{ $A }"`),
/// and then calling `dfdl:setVariable(ref="B")` must raise an SDE (cannot set after read).
#[test]
fn test_aud_c02_lazy_default_set_after_read_sde() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
            <dfdl:defineVariable name="A" type="xs:int" external="true" defaultValue="10"/>
            <dfdl:defineVariable name="B" type="xs:int" defaultValue="{{ $A }}"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="x" type="xs:int" dfdl:inputValueCalc="{{ $B }}"/>
            <xs:element name="y" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="B">{{ 99 }}</dfdl:setVariable>
              </xs:appinfo></xs:annotation>
            </xs:element>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let data = b"Z";
    let mut reader = BitReader::new(
        SliceByteSource::new(data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    parser.set_external_variable("A", "42").unwrap();
    let err = parser.parse_document().unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// `AUD-C02`: Reading a `direction="parseOnly"` variable whose lazy default depends on an
/// external variable during unparsing must raise a `SchemaDefinition` error.
#[test]
fn test_aud_c02_lazy_default_parse_only_on_unparse_sde() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
            <dfdl:defineVariable name="A" type="xs:int" external="true" defaultValue="10"/>
            <dfdl:defineVariable name="B" type="xs:int" defaultValue="{{ $A }}" direction="parseOnly"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"
                      dfdl:outputValueCalc="{{ xs:string($B) }}"/>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let mut sink = dfdl_core::io::VecByteSink::new();
    let mut writer = dfdl_core::io::BitWriter::new(
        &mut sink,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut unparser = dfdl_unparser::UnparserEngine::new(&schema, &mut writer);
    unparser.set_external_variable("A", "7").unwrap();
    let doc = dfdl_core::infoset::InfosetDocument {
        root: Some(dfdl_core::infoset::InfosetElement::simple(
            dfdl_core::types::QName::local("r"),
            dfdl_core::infoset::ElementState::Value(dfdl_core::infoset::DfdlValue::String(
                String::from("7"),
            )),
        )),
        total_nodes: 1,
    };
    let err = unparser.unparse_document(&doc).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// `AUD-C02`: `newVariableInstance` inherits a dependent lazy default expression after an
/// external override on `$A`, and unprefixed `$B` resolves inside a `targetNamespace` schema.
#[test]
fn test_aud_c02_lazy_default_new_var_instance_and_target_ns() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                      xmlns:tns="urn:example:vars"
                      targetNamespace="urn:example:vars"
                      elementFormDefault="qualified">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
            <dfdl:defineVariable name="A" type="xs:int" external="true" defaultValue="1"/>
            <dfdl:defineVariable name="B" type="xs:int" defaultValue="{{ $A + 10 }}"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:newVariableInstance ref="tns:B"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="v" type="xs:int" dfdl:inputValueCalc="{{ $B }}"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let mut reader = BitReader::new(
        SliceByteSource::new(&[]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    parser.set_external_variable("tns:A", "32").unwrap();
    let doc = parser.parse_document().unwrap();
    let root = doc.root.unwrap();
    let v_val = root
        .children
        .iter()
        .find_map(|c| match c {
            dfdl_core::infoset::InfosetNode::Element(e) if e.name.local_name == "v" => {
                match &e.state {
                    dfdl_core::infoset::ElementState::Value(v) => Some(v.to_string()),
                    _ => None,
                }
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(v_val, "42");
}

/// `AUD-C02`: Point-of-Uncertainty backtracking rolls back a lazy-default `Read` back to
/// `Undefined` so an alternate choice branch can `dfdl:setVariable(ref="B")` without SDE.
#[test]
fn test_aud_c02_lazy_default_read_rolls_back_on_pou() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
            <dfdl:defineVariable name="A" type="xs:int" external="true" defaultValue="1"/>
            <dfdl:defineVariable name="B" type="xs:int" defaultValue="{{ $A }}"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:choice>
              <xs:sequence>
                <xs:element name="tryRead" type="xs:int" dfdl:inputValueCalc="{{ $B }}"/>
                <xs:element name="fail" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"
                            dfdl:initiator="NOPE"/>
              </xs:sequence>
              <xs:sequence>
                <xs:element name="ok" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1">
                  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:setVariable ref="B">{{ 99 }}</dfdl:setVariable>
                  </xs:appinfo></xs:annotation>
                </xs:element>
              </xs:sequence>
            </xs:choice>
            <xs:element name="finalB" type="xs:int" dfdl:inputValueCalc="{{ $B }}"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let mut reader = BitReader::new(
        SliceByteSource::new(b"Y"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    parser.set_external_variable("A", "5").unwrap();
    let doc = parser.parse_document().unwrap();
    let root = doc.root.unwrap();
    let final_b = root
        .children
        .iter()
        .find_map(|c| match c {
            dfdl_core::infoset::InfosetNode::Element(e) if e.name.local_name == "finalB" => {
                match &e.state {
                    dfdl_core::infoset::ElementState::Value(v) => Some(v.to_string()),
                    _ => None,
                }
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(final_b, "99");
}

/// `AUD-H03`: `trailingEmptyStrict` and `trailingEmpty` separator lookahead hitting
/// `max_backtrack_bytes` (including inside `<xs:choice>`) must return fatal `ImplementationLimit`.
#[test]
fn test_aud_h03_separator_lookahead_backtrack_limit() {
    for ssp in ["trailingEmptyStrict", "trailingEmpty"] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format {TEXT_BASE_FMT}/>
              </xs:appinfo></xs:annotation>
              <xs:element name="r"><xs:complexType><xs:choice>
                <xs:sequence dfdl:separator="," dfdl:separatorSuppressionPolicy="{ssp}">
                  <xs:element name="a" type="xs:string" dfdl:initiator="X:" minOccurs="0" maxOccurs="5" dfdl:occursCountKind="implicit"/>
                </xs:sequence>
                <xs:element name="fallback" type="xs:string"/>
              </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#
        );
        let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
        let data = vec![b','; 256];
        let mut reader = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser = ParserEngine::new(&schema, &mut reader);
        parser.set_limits(ResourceLimits {
            max_backtrack_bytes: 16,
            ..ResourceLimits::default()
        });
        let err = parser.parse_document().unwrap_err();
        assert_eq!(
            err.kind,
            DFDLErrorKind::ImplementationLimit,
            "expected ImplementationLimit for ssp={ssp}, got {err:?}"
        );
    }
}

/// `AUD-H03`: Sub-byte 7-bit packed pattern discriminator `A+B` over 70,000 `A`s + `B` inside
/// `<xs:choice>` must raise fatal `ImplementationLimit` rather than silently failing the branch.
#[test]
fn test_aud_h03_sub_byte_pattern_discriminator_limit() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="text" encoding="X-DFDL-US-ASCII-7-BIT-PACKED"
                     encodingErrorPolicy="error" byteOrder="littleEndian"
                     bitOrder="leastSignificantBitFirst" alignment="1" alignmentUnits="bits"
                     leadingSkip="0" trailingSkip="0" floating="no" initiator="" terminator=""
                     separator="" initiatedContent="no" sequenceKind="ordered"
                     lengthKind="explicit" lengthUnits="bits" textPadKind="none" textTrimKind="none"
                     textStringJustification="left" truncateSpecifiedLengthString="no"
                     ignoreCase="no" outputNewLine="%LF;" emptyValueDelimiterPolicy="both"
                     escapeSchemeRef="" fillByte="%#r00;"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="r"><xs:complexType><xs:choice>
        <xs:element name="a" type="xs:string" dfdl:length="7">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:discriminator testKind="pattern" testPattern="A+B"/>
          </xs:appinfo></xs:annotation>
        </xs:element>
        <xs:element name="b" type="xs:string" dfdl:length="7"/>
      </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).unwrap();
    // Pack 70,000 'A' (0x41) + 1 'B' (0x42) as 7-bit LSB-first stream.
    let total_chars = 70_001usize;
    let total_bits = total_chars * 7;
    let mut packed = vec![0u8; total_bits.div_ceil(8)];
    let mut bit_pos = 0usize;
    for i in 0..total_chars {
        let ch = if i + 1 == total_chars { b'B' } else { b'A' };
        for b in 0..7 {
            if ((ch >> b) & 1) != 0 {
                let byte_i = bit_pos / 8;
                let bit_i = bit_pos % 8;
                packed[byte_i] |= 1u8 << bit_i;
            }
            bit_pos += 1;
        }
    }
    let mut reader = BitReader::new(
        SliceByteSource::new(&packed),
        BitOrder::LeastSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    reader.set_bit_limit(Some(total_bits));
    let mut parser = ParserEngine::new(&schema, &mut reader);
    let err = parser.parse_document().unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
}

/// `AUD-M05`: Delimited nil probe rollback exceeding `max_backtrack_bytes` must raise
/// `ImplementationLimit`.
#[test]
fn test_aud_m05_delimited_nil_probe_backtrack_limit() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT} nilKind="literalValue" nilValue="NULL" nilValueDelimiterPolicy="both"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r"><xs:complexType><xs:sequence dfdl:terminator=",">
            <xs:element name="x" type="xs:string" nillable="true"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
    );
    let schema = SchemaCompiler::compat().compile_str(&xsd).unwrap();
    let mut data = vec![b'X'; 64];
    data.push(b',');
    let mut reader = BitReader::new(
        SliceByteSource::new(&data),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&schema, &mut reader);
    parser.set_limits(ResourceLimits {
        max_backtrack_bytes: 8,
        ..ResourceLimits::default()
    });
    let err = parser.parse_document().unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::ImplementationLimit);
}

/// `AUD-M04`: Static whitespace-only `dfdl:initiator` on `<xs:group ref>` under
/// `dfdl:initiatedContent="yes"` must raise a Runtime SDE.
#[test]
fn test_aud_m04_group_ref_whitespace_initiator_initiated_content_sde() {
    let xsd = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {TEXT_BASE_FMT}/>
          </xs:appinfo></xs:annotation>
          <xs:group name="g">
            <xs:sequence>
              <xs:element name="a" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
            </xs:sequence>
          </xs:group>
          <xs:element name="r"><xs:complexType>
            <xs:choice dfdl:initiatedContent="yes">
              <xs:group ref="g" dfdl:initiator="   "/>
            </xs:choice>
          </xs:complexType></xs:element>
        </xs:schema>"#
    );
    let compiled = SchemaCompiler::compat().compile_str(&xsd);
    match compiled {
        Err(e) => assert_eq!(e.kind, DFDLErrorKind::SchemaDefinition),
        Ok(schema) => {
            let mut reader = BitReader::new(
                SliceByteSource::new(b"   a"),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let err = ParserEngine::new(&schema, &mut reader)
                .parse_document()
                .unwrap_err();
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        }
    }
}
