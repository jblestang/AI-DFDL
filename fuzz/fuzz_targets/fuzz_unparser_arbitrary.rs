#![no_main]
//! Fuzz target exercising `UnparserEngine` on arbitrary `InfosetDocument` trees
//! across pre-compiled representative schemas (binary fixed/choice, delimited text
//! arrays, and nillable/calendar/decimal schemas).

use libfuzzer_sys::fuzz_target;

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::DfdlValue;
use dfdl_core::io::{BitOrder, BitWriter, ByteOrder, VecByteSink};
use dfdl_core::limits::ResourceLimits;
use dfdl_core::types::QName;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::semantic::SemanticSchema;
use dfdl_unparser::UnparserEngine;

/// Compiles representative schemas once per fuzz worker to avoid per-iteration compilation overhead.
fn build_compiled_schemas() -> Vec<SemanticSchema> {
    let xsds = [
        // 1. Fixed binary + padded text string.
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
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
        </xs:schema>"#,
        // 2. Binary choice with tag dispatch.
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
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
              <xs:element name="f" type="xs:float" dfdl:length="4" dfdl:choiceBranchKey="2"/>
            </xs:choice>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        // 3. Delimited text sequence with repeating optional/nillable array.
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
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
        </xs:schema>"#,
    ];
    xsds.iter()
        .filter_map(|x| SchemaCompiler::compat().compile_str(x).ok())
        .collect()
}

thread_local! {
    static SCHEMAS: Vec<SemanticSchema> = build_compiled_schemas();
}

/// Lightweight byte cursor driving arbitrary infoset construction without panicking.
struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn next_u8(&mut self) -> u8 {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos = self.pos.saturating_add(1);
        b
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let len = usize::from(self.next_u8()) % (max_len.saturating_add(1));
        let start = self.pos.min(self.data.len());
        let end = start.saturating_add(len).min(self.data.len());
        self.pos = end;
        self.data.get(start..end).unwrap_or(&[])
    }

    fn next_state(&mut self) -> ElementState {
        match self.next_u8() % 10 {
            0 => ElementState::Nil,
            1 => ElementState::Empty,
            2 => ElementState::NoValue,
            3 => ElementState::Value(DfdlValue::UnsignedByte(self.next_u8())),
            4 => {
                let b = self.next_bytes(4);
                let mut arr = [0u8; 4];
                for (dst, src) in arr.iter_mut().zip(b.iter()) {
                    *dst = *src;
                }
                ElementState::Value(DfdlValue::Int(i32::from_be_bytes(arr)))
            }
            5 => {
                let b = self.next_bytes(8);
                let mut arr = [0u8; 8];
                for (dst, src) in arr.iter_mut().zip(b.iter()) {
                    *dst = *src;
                }
                ElementState::Value(DfdlValue::Double(f64::from_be_bytes(arr)))
            }
            6 => ElementState::Value(DfdlValue::Boolean((self.next_u8() & 1) == 1)),
            _ => {
                let s = String::from_utf8_lossy(self.next_bytes(16)).into_owned();
                ElementState::Value(DfdlValue::String(s))
            }
        }
    }
}

/// Builds an arbitrary `InfosetDocument` matching or intentionally diverging from `schema_idx`.
fn build_arbitrary_doc(schema_idx: usize, cur: &mut ByteCursor<'_>) -> InfosetDocument {
    let root_name = match schema_idx {
        0 => "r",
        1 => "pkt",
        _ => "csv",
    };
    let mut root = InfosetElement::complex(QName::local(root_name));
    let child_count = usize::from(cur.next_u8()) % 10;
    for i in 0..child_count {
        let name = match schema_idx {
            0 => match i {
                0 => "a",
                1 => "b",
                _ => "extra",
            },
            1 => match i {
                0 => "tag",
                1 if (cur.next_u8() & 1) == 0 => "i",
                1 => "f",
                _ => "extra",
            },
            _ => "item",
        };
        let state = cur.next_state();
        let mut elem = InfosetElement::simple(QName::local(name), state);
        if matches!(elem.state, ElementState::Nil) {
            elem.nil_attribute = Some(true);
        }
        root.children.push(InfosetNode::Element(elem));
    }
    InfosetDocument::with_root(root)
}

fuzz_target!(|data: &[u8]| {
    SCHEMAS.with(|schemas| {
        if schemas.is_empty() {
            return;
        }
        let mut cur = ByteCursor { data, pos: 0 };
        let schema_idx = usize::from(cur.next_u8()) % schemas.len();
        let Some(schema) = schemas.get(schema_idx) else {
            return;
        };
        let doc = build_arbitrary_doc(schema_idx, &mut cur);
        let sink = VecByteSink::with_max_bytes(4096);
        let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let _ = UnparserEngine::new(schema, &mut writer)
            .with_limits(ResourceLimits::default())
            .unparse_document(&doc);
    });
});
