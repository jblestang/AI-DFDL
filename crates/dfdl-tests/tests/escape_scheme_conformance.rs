//! Standalone DFDL 1.0 §13.2.1 escape-scheme conformance tests (`AUD-010`).
//!
//! Covers the 23 valid scenarios corresponding to the upstream skipped
//! `section07/escapeScheme/escapeScheme.tdml` file (whose upstream XML snapshot
//! contains a duplicate attribute at line 123). Exercises `escapeCharacter`,
//! `escapeEscapeCharacter`, `escapeBlockStart`/`End`, `generateEscapeBlock`,
//! `extraEscapedCharacters`, `escapeCharacterPolicy`, dynamic expressions,
//! entities, XML comments in annotations, parse/unparse round-trips, and SDEs.
//!
//! # Normative References
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`dfdl:escapeScheme`)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals & Entities)

#![allow(clippy::expect_used, clippy::unwrap_used)]

use dfdl_core::error::DFDLErrorKind;
use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::{BitOrder, ByteOrder, SliceByteSource, VecByteSink};
use dfdl_core::types::QName;
use dfdl_parser::ParserEngine;
use dfdl_schema::SchemaCompiler;
use dfdl_sir::SemanticSchema;
use dfdl_unparser::UnparserEngine;

/// Compiles a strict DFDL 1.0 schema string using `SchemaCompiler::new()`.
fn compile(xsd: &str) -> Result<SemanticSchema, DFDLErrorKind> {
    SchemaCompiler::new().compile_str(xsd).map_err(|e| e.kind)
}

/// Parses `input` bytes into an `InfosetDocument` using `schema`.
fn parse_doc(schema: &SemanticSchema, input: &[u8]) -> Result<InfosetDocument, DFDLErrorKind> {
    let src = SliceByteSource::new(input);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    ParserEngine::new(schema, &mut reader)
        .parse_document()
        .map_err(|e| e.kind)
}

/// Unparses `doc` into raw output bytes using `schema`.
fn unparse_doc(schema: &SemanticSchema, doc: &InfosetDocument) -> Result<Vec<u8>, DFDLErrorKind> {
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    UnparserEngine::new(schema, &mut writer)
        .unparse_document(doc)
        .map_err(|e| e.kind)?;
    writer.flush().map_err(|e| e.kind)?;
    Ok(writer.into_sink().into_vec())
}

/// Collects direct string child values from the root infoset element.
fn child_strings(doc: &InfosetDocument) -> Vec<String> {
    doc.root
        .as_ref()
        .map(|r| {
            r.children
                .iter()
                .filter_map(|c| match c {
                    InfosetNode::Element(e) => match &e.state {
                        ElementState::Value(DfdlValue::String(s)) => Some(s.clone()),
                        _ => None,
                    },
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Builds a flat `<root>` document containing `<f>` string children.
fn make_row(root: &str, field: &str, vals: &[&str]) -> InfosetDocument {
    let mut r = InfosetElement::complex(QName::local(root));
    for v in vals {
        r.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local(field),
            ElementState::Value(DfdlValue::String((*v).to_string())),
        )))
        .expect("add child");
    }
    InfosetDocument::with_root(r)
}

/// Shared base format preamble adhering to strict DFDL 1.0 §10 (no omitted mandatory props).
const BASE_FMT: &str = r#"
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                 alignment="8" alignmentUnits="bits" leadingSkip="0" trailingSkip="0"
                 fillByte="%#r00;" representation="text" encoding="US-ASCII"
                 encodingErrorPolicy="error" ignoreCase="no" outputNewLine="%LF;"
                 textBidi="no" textPadKind="none" textTrimKind="none"
                 truncateSpecifiedLengthString="no" textStringJustification="left"
                 lengthKind="delimited" lengthUnits="characters"
                 sequenceKind="ordered" initiatedContent="no" floating="no"
                 initiator="" terminator="" separator=""
                 separatorPosition="infix" separatorSuppressionPolicy="anyEmpty"
                 documentFinalTerminatorCanBeMissing="no" emptyValueDelimiterPolicy="both"
                 occursCountKind="parsed" escapeSchemeRef=""/>"#;

/// Wraps `body` in a complete strict DFDL schema header/footer.
fn wrap_schema(body: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                {BASE_FMT}
            </xs:appinfo></xs:annotation>
            {body}
        </xs:schema>"#
    )
}

/// Builds a CSV row schema referencing escape scheme `es`.
fn csv_char_schema(es_attrs: &str) -> String {
    wrap_schema(&format!(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="es">
                    <dfdl:escapeScheme {es_attrs}/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r"><xs:complexType>
               <xs:sequence dfdl:separator=",">
                   <xs:element name="f" type="xs:string" maxOccurs="unbounded" dfdl:escapeSchemeRef="es"/>
               </xs:sequence>
           </xs:complexType></xs:element>"#
    ))
}

#[test]
fn test_es_01_simple_escape_char() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, b"a/,b,c").expect("parse");
    assert_eq!(child_strings(&doc), vec!["a,b", "c"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), b"a/,b,c");
}

#[test]
fn test_es_02_escape_escape_character_literal_escape() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="/" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, b"a//,b,c").expect("parse");
    assert_eq!(child_strings(&doc), vec!["a/", "b", "c"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), b"a//,b,c");
}

#[test]
fn test_es_03_distinct_escape_and_escape_escape_char() {
    // Use `%%` (DFDL §6.3 escaped percent entity) for a literal `%` escape character.
    let s = compile(&csv_char_schema(r#"escapeKind="escapeCharacter" escapeCharacter="%%" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, br"a\%,b,c").expect("parse");
    assert_eq!(child_strings(&doc), vec!["a%", "b", "c"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), br"a\%,b,c");
}

#[test]
fn test_es_04_extra_escaped_characters_roundtrip() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeCharacter" escapeCharacter="\" escapeEscapeCharacter="\" extraEscapedCharacters="; :" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = make_row("r", "f", &["a;b", "c:d"]);
    let bytes = unparse_doc(&s, &doc).expect("unparse");
    assert_eq!(bytes, br"a\;b,c\:d");
    assert_eq!(
        child_strings(&parse_doc(&s, &bytes).expect("parse")),
        vec!["a;b", "c:d"]
    );
}

#[test]
fn test_es_05_escape_character_policy_delimiters_plain_char() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeCharacter" escapeCharacter="\" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="delimiters""#)).expect("compile");
    let doc = make_row("r", "f", &["a,b", "cd"]);
    let bytes = unparse_doc(&s, &doc).expect("unparse");
    assert_eq!(bytes, br"a\,b,cd");
    assert_eq!(
        child_strings(&parse_doc(&s, &bytes).expect("parse")),
        vec!["a,b", "cd"]
    );
}

#[test]
fn test_es_06_escape_character_policy_delimiters_multi_char_sep() {
    let xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="es">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="\" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="delimiters"/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r"><xs:complexType>
               <xs:sequence dfdl:separator="::">
                   <xs:element name="f" type="xs:string" maxOccurs="unbounded" dfdl:escapeSchemeRef="es"/>
               </xs:sequence>
           </xs:complexType></xs:element>"#,
    );
    let s = compile(&xsd).expect("compile");
    let doc = make_row("r", "f", &["a::b", "c"]);
    let bytes = unparse_doc(&s, &doc).expect("unparse");
    assert_eq!(bytes, br"a\::b::c");
    assert_eq!(
        child_strings(&parse_doc(&s, &bytes).expect("parse")),
        vec!["a::b", "c"]
    );
}

#[test]
fn test_es_07_escape_block_basic_parse_and_unparse() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeBlock" escapeBlockStart="&quot;" escapeBlockEnd="&quot;" escapeEscapeCharacter="&quot;" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, br#""a,b",c"#).expect("parse");
    assert_eq!(child_strings(&doc), vec!["a,b", "c"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), br#""a,b",c"#);
}

#[test]
fn test_es_08_escape_block_all_quotes_doubled() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeBlock" escapeBlockStart="&quot;" escapeBlockEnd="&quot;" escapeEscapeCharacter="&quot;" extraEscapedCharacters="" generateEscapeBlock="always" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, br#""a""b","c""#).expect("parse");
    assert_eq!(child_strings(&doc), vec![r#"a"b"#, "c"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), br#""a""b","c""#);
}

#[test]
fn test_es_09_escape_block_when_needed_skips_plain_field() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeBlock" escapeBlockStart="[" escapeBlockEnd="]" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = make_row("r", "f", &["plain", "has,comma"]);
    let bytes = unparse_doc(&s, &doc).expect("unparse");
    assert_eq!(bytes, b"plain,[has,comma]");
    assert_eq!(
        child_strings(&parse_doc(&s, &bytes).expect("parse")),
        vec!["plain", "has,comma"]
    );
}

#[test]
fn test_es_10_escape_block_always_wraps_plain_field() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeBlock" escapeBlockStart="[" escapeBlockEnd="]" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="always" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = make_row("r", "f", &["plain", "b"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), b"[plain],[b]");
}

#[test]
fn test_es_11_escape_block_same_start_end_escaped_end() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeBlock" escapeBlockStart="'" escapeBlockEnd="'" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, br"'it\'s,ok',next").expect("parse");
    assert_eq!(child_strings(&doc), vec!["it's,ok", "next"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), br"'it\'s,ok',next");
}

#[test]
fn test_es_12_escape_block_multiple_eec_before_end() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeBlock" escapeBlockStart="&lt;" escapeBlockEnd="&gt;" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="always" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, br"<a\\>,<b>").expect("parse");
    assert_eq!(child_strings(&doc), vec![r"a\", "b"]);
    assert_eq!(unparse_doc(&s, &doc).expect("unparse"), br"<a\\>,<b>");
}

#[test]
fn test_es_13_escape_scheme_empty_ref_disables_escaping() {
    let xsd = wrap_schema(
        r#"<xs:element name="r"><xs:complexType>
               <xs:sequence dfdl:separator=",">
                   <xs:element name="f" type="xs:string" maxOccurs="unbounded" dfdl:escapeSchemeRef=""/>
               </xs:sequence>
           </xs:complexType></xs:element>"#,
    );
    let s = compile(&xsd).expect("compile");
    assert_eq!(
        child_strings(&parse_doc(&s, b"a/,b").expect("parse")),
        vec!["a/", "b"]
    );
}

#[test]
fn test_es_14_escape_scheme_unused_definition_allowed() {
    let xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="unused">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r" type="xs:string"/>"#,
    );
    let s = compile(&xsd).expect("compile");
    assert!(parse_doc(&s, b"hello").is_ok());
}

#[test]
fn test_es_15_escape_scheme_with_dfdl_entity_char() {
    let s = compile(&csv_char_schema(r#"escapeKind="escapeCharacter" escapeCharacter="%#x5C;" escapeEscapeCharacter="%#x5C;" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#)).expect("compile");
    let doc = parse_doc(&s, br"x\,y,z").expect("parse");
    assert_eq!(child_strings(&doc), vec!["x,y", "z"]);
}

#[test]
fn test_es_16_escape_scheme_with_xml_comment_in_annotation() {
    let xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="es">
                    <!-- leading comment per AUD-012 -->
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                    <!-- trailing comment -->
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r"><xs:complexType>
               <xs:sequence dfdl:separator=",">
                   <xs:element name="f" type="xs:string" maxOccurs="unbounded" dfdl:escapeSchemeRef="es"/>
               </xs:sequence>
           </xs:complexType></xs:element>"#,
    );
    let s = compile(&xsd).expect("compile");
    assert_eq!(
        child_strings(&parse_doc(&s, b"p/,q,r").expect("parse")),
        vec!["p,q", "r"]
    );
}

#[test]
fn test_es_17_dynamic_escape_character_expression() {
    let xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="es">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="{ ../esc }" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r"><xs:complexType>
               <xs:sequence dfdl:separator=",">
                   <xs:element name="esc" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
                   <xs:element name="f" type="xs:string" maxOccurs="unbounded" dfdl:escapeSchemeRef="es"/>
               </xs:sequence>
           </xs:complexType></xs:element>"#,
    );
    let s = compile(&xsd).expect("compile");
    assert_eq!(
        child_strings(&parse_doc(&s, b"#,a#,b,c").expect("parse")),
        vec!["#", "a,b", "c"]
    );
}

#[test]
fn test_es_18_dynamic_escape_escape_character_expression() {
    let xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="es">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="{ ../ec }" escapeEscapeCharacter="{ ../eec }" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r"><xs:complexType>
               <xs:sequence dfdl:separator=",">
                   <xs:element name="ec" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
                   <xs:element name="eec" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
                   <xs:element name="f" type="xs:string" maxOccurs="unbounded" dfdl:escapeSchemeRef="es"/>
               </xs:sequence>
           </xs:complexType></xs:element>"#,
    );
    let s = compile(&xsd).expect("compile");
    // Use `!` (not bare `%`, which starts a DFDL entity) as the dynamic escape character.
    assert_eq!(
        child_strings(&parse_doc(&s, br"!,\,a\!,b").expect("parse")),
        vec!["!", "\\", "a!", "b"]
    );
}

#[test]
fn test_es_19_sde_missing_referenced_escape_scheme() {
    let xsd = wrap_schema(
        r#"<xs:element name="r" type="xs:string" dfdl:escapeSchemeRef="doesNotExist"/>"#,
    );
    assert_eq!(compile(&xsd).unwrap_err(), DFDLErrorKind::SchemaDefinition);
}

#[test]
fn test_es_20_sde_duplicate_define_escape_scheme() {
    let xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="dup">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                </dfdl:defineEscapeScheme>
                <dfdl:defineEscapeScheme name="dup">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="\" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all"/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r" type="xs:string"/>"#,
    );
    assert_eq!(compile(&xsd).unwrap_err(), DFDLErrorKind::SchemaDefinition);
}

#[test]
fn test_es_21_sde_empty_escape_character() {
    let s = csv_char_schema(
        r#"escapeKind="escapeCharacter" escapeCharacter="" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#,
    );
    assert_eq!(compile(&s).unwrap_err(), DFDLErrorKind::SchemaDefinition);
}

#[test]
fn test_es_22_sde_escape_block_missing_end() {
    let s = csv_char_schema(
        r#"escapeKind="escapeBlock" escapeBlockStart="[" escapeBlockEnd="" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#,
    );
    assert_eq!(compile(&s).unwrap_err(), DFDLErrorKind::SchemaDefinition);
}

#[test]
fn test_es_23_sde_invalid_escape_kind() {
    let s = csv_char_schema(
        r#"escapeKind="bogusKind" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="all""#,
    );
    assert_eq!(compile(&s).unwrap_err(), DFDLErrorKind::SchemaDefinition);
}

#[test]
fn test_es_24_aud_h14_delimiters_policy_overlapping_multi_char_roundtrip() {
    // 1. Overlapping terminator `"::"` with `escapeCharacterPolicy="delimiters"`:
    //    `best_len` advancement ensures parser and unparser agree on `":::"` and `"::::"`.
    let term_xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="es">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="\" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="delimiters"/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r"><xs:complexType>
               <xs:sequence>
                   <xs:element name="f" type="xs:string" dfdl:lengthKind="delimited" dfdl:terminator="::" dfdl:escapeSchemeRef="es"/>
               </xs:sequence>
           </xs:complexType></xs:element>"#,
    );
    let term_sch = compile(&term_xsd).expect("compile term");
    for (logical, expected_wire) in [
        ("a:::b", br"a\:::b::".as_slice()),
        ("a::::b", br"a\::\::b::".as_slice()),
    ] {
        let doc = make_row("r", "f", &[logical]);
        let wire = unparse_doc(&term_sch, &doc).expect("unparse");
        assert_eq!(wire, expected_wire);
        assert_eq!(
            child_strings(&parse_doc(&term_sch, &wire).expect("parse")),
            vec![logical]
        );
    }

    // 2. Overlapping distinct delimiters: separator `"ab"` and terminator `"bc"`.
    let overlap_xsd = wrap_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="es">
                    <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="\" escapeEscapeCharacter="\" extraEscapedCharacters="" generateEscapeBlock="whenNeeded" escapeCharacterPolicy="delimiters"/>
                </dfdl:defineEscapeScheme>
           </xs:appinfo></xs:annotation>
           <xs:element name="r"><xs:complexType>
               <xs:sequence dfdl:separator="ab" dfdl:terminator="bc">
                   <xs:element name="f" type="xs:string" maxOccurs="unbounded" dfdl:escapeSchemeRef="es"/>
               </xs:sequence>
           </xs:complexType></xs:element>"#,
    );
    let overlap_sch = compile(&overlap_xsd).expect("compile overlap");
    for vals in [vec!["abcd", "x"], vec!["abbc", "y"]] {
        let doc = make_row("r", "f", &vals);
        let wire = unparse_doc(&overlap_sch, &doc).expect("unparse overlap");
        assert_eq!(
            child_strings(&parse_doc(&overlap_sch, &wire).expect("parse overlap")),
            vals
        );
    }
}
