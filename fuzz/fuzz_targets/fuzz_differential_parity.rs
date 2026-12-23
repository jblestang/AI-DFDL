//! Fuzz target verifying differential parity across `ParserEngine`, `DirectArenaParser`,
//! `PortableValidator`, `UnparserEngine`, and `UnparserEngine::unparse_arena`.

#![no_main]

use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::limits::ResourceLimits;
use dfdl_sir::semantic::SemanticSchema;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::InfosetArena;

/// Bit-exact comparison of two `InfosetDocument` trees (`NaN == NaN`, `-0.0 != +0.0`).
fn docs_bitwise_eq(a: &InfosetDocument, b: &InfosetDocument) -> bool {
    match (&a.root, &b.root) {
        (Some(ra), Some(rb)) => elems_bitwise_eq(ra, rb),
        (None, None) => true,
        _ => false,
    }
}

fn elems_bitwise_eq(a: &InfosetElement, b: &InfosetElement) -> bool {
    let state_eq = match (&a.state, &b.state) {
        (ElementState::Value(va), ElementState::Value(vb)) => va.bitwise_eq(vb),
        (ElementState::Nil, ElementState::Nil)
        | (ElementState::NoValue, ElementState::NoValue) => true,
        _ => false,
    };
    a.name == b.name
        && a.is_hidden == b.is_hidden
        && a.nil_attribute == b.nil_attribute
        && state_eq
        && a.children.len() == b.children.len()
        && a.children
            .iter()
            .zip(b.children.iter())
            .all(|(ca, cb)| {
                let (InfosetNode::Element(ea), InfosetNode::Element(eb)) = (ca, cb);
                elems_bitwise_eq(ea, eb)
            })
}
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_unparser::UnparserEngine;
use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};
use libfuzzer_sys::fuzz_target;

/// Pre-compiled representative schemas paired with optional `ValidatorPlan`.
struct ParityEntry {
    schema: SemanticSchema,
    validator_plan: Option<ValidatorPlan>,
}

/// Compiles fixed-binary, choice, and delimited schemas once per fuzz worker.
fn build_parity_entries() -> Vec<ParityEntry> {
    let xsds = [
            // Fixed binary sequence with BE integers and sub-byte flags.
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                                 alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"
                                 encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                                 binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                                 sequenceKind="ordered" initiatedContent="no"
                                 initiator="" terminator="" separator="" floating="no"
                                 leadingSkip="0" trailingSkip="0"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="hdr"><xs:complexType><xs:sequence>
                    <xs:element name="ver" type="xs:unsignedByte" dfdl:length="3"/>
                    <xs:element name="flags" type="xs:unsignedByte" dfdl:length="5"/>
                    <xs:element name="len" type="xs:unsignedShort" dfdl:length="16"/>
                    <xs:element name="seq" type="xs:unsignedInt" dfdl:length="32"/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Choice-dispatched binary packet.
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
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
            </xs:schema>"#,
            // Delimited text sequence with repeating array.
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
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
            </xs:schema>"#,
        ];
        xsds.iter()
            .filter_map(|x| {
                let schema = SchemaCompiler::compat().compile_str(x).ok()?;
                let validator_plan = ValidatorPlan::compile(&schema).ok();
                Some(ParityEntry {
                    schema,
                    validator_plan,
                })
            })
            .collect()
}

thread_local! {
    static ENTRIES: Vec<ParityEntry> = build_parity_entries();
}

fuzz_target!(|data: &[u8]| {
    let Some((&selector, payload)) = data.split_first() else {
        return;
    };
    ENTRIES.with(|entries| {
        let Some(entry) = entries.get(usize::from(selector) % entries.len().max(1)) else {
            return;
        };
        let mut limits = ResourceLimits::default();
        limits.max_array_occurrences = 32;
        limits.max_nesting_depth = 32;

        // General ParserEngine execution.
        let mut r_gen = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let gen_res = ParserEngine::new(&entry.schema, &mut r_gen)
            .with_limits(limits)
            .with_force_general_exec(true)
            .parse_document();
        let gen_bits = r_gen.position().0;

        // Direct/arena fast-path execution.
        let mut r_fast = BitReader::new(
            SliceByteSource::new(payload),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut arena = InfosetArena::new();
        let fast_res = ParserEngine::new(&entry.schema, &mut r_fast)
            .with_limits(limits)
            .with_force_general_exec(false)
            .parse_into_arena_checked(&mut arena);
        let fast_bits = r_fast.position().0;

        match (&gen_res, &fast_res) {
            (Ok(gen_doc), Ok(())) => {
                assert_eq!(gen_bits, fast_bits);
                let fast_doc = arena
                    .to_document()
                    .expect("arena.to_document must succeed after Ok parse");
                assert!(docs_bitwise_eq(gen_doc, &fast_doc));
                // Compare PortableValidator processing outcome when eligible.
                if let Some(plan) = &entry.validator_plan {
                    let mut validator =
                        PortableValidator::new(plan.clone(), ValidatorConfig::default());
                    let outcome = validator.validate(payload);
                    assert!(outcome.processing_error.is_none());
                    assert_eq!(outcome.consumed_bits, gen_bits);
                }
                // Unparse differential parity: general vs arena fast path.
                let mut w_gen = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let u_gen = UnparserEngine::new(&entry.schema, &mut w_gen)
                    .with_limits(limits)
                    .with_force_general_exec(true)
                    .unparse_document(gen_doc);
                let mut w_fast = BitWriter::new(
                    VecByteSink::new(),
                    BitOrder::MostSignificantBitFirst,
                    ByteOrder::BigEndian,
                );
                let u_fast = UnparserEngine::new(&entry.schema, &mut w_fast)
                    .with_limits(limits)
                    .with_force_general_exec(false)
                    .unparse_arena(&arena);
                match (u_gen, u_fast) {
                    (Ok(()), Ok(())) => {
                        assert_eq!(
                            w_gen.into_sink().into_vec(),
                            w_fast.into_sink().into_vec()
                        );
                    }
                    (Err(e1), Err(e2)) => assert_eq!(e1.kind, e2.kind),
                    (r1, r2) => panic!("unparse parity mismatch: gen={r1:?}, fast={r2:?}"),
                }
            }
            (Err(e1), Err(e2)) => {
                assert_eq!(e1.kind, e2.kind);
                if let Some(plan) = &entry.validator_plan {
                    let mut validator =
                        PortableValidator::new(plan.clone(), ValidatorConfig::default());
                    let outcome = validator.validate(payload);
                    assert!(outcome.processing_error.is_some());
                }
            }
            (r1, r2) => panic!("parse parity mismatch: gen={r1:?}, fast={r2:?}"),
        }
    });
});
