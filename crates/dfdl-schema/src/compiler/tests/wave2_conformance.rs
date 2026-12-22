//! Wave 2 audit regression tests for `dfdl-schema` (`AUD-04` and `AUD-08`).
//!
//! Covers:
//! - `AUD-04`: `StrictDfdl10` required-property checks (`bitOrder` on complex elements,
//!   sequences, and choices; `binaryNumberCheckPolicy` on packed/BCD calendars; encoding
//!   properties on `dfdlx:repType` elements with initiators; `useNilForDefault` on
//!   `element ref` targeting a nillable global element with a default) and
//!   `disallow_extensions = true` enforcement (included schemas, `<dfdl:property>`,
//!   extension XPath functions, unprefixed `direction`, while preserving normative
//!   `emptyElementParsePolicy`).
//! - `AUD-08`: Narrowed GFD.240 §7.7.1 predefined `$dfdl:*` variable check, XPath step
//!   predicate variable validation, imported `<dfdl:defineVariable>` prefix resolution,
//!   rejection of DFDL annotations on named `<xs:complexType>`, and GFD.240 §8.1.4 Rule 5
//!   inner-wins schema-default precedence across multi-schema `simpleType` chains.

#![allow(clippy::expect_used)]

use super::*;
use crate::resolver::MapResolver;
use alloc::format;

/// Baseline GFD.240 format attributes shared by strict-mode regression tests.
const BASE_FMT: &str = r##"alignment="implicit" bitOrder="mostSignificantBitFirst" byteOrder="bigEndian"
  calendarCenturyStart="53" calendarCheckPolicy="strict" calendarDaysInFirstWeek="4"
  calendarFirstDayOfWeek="Sunday" calendarLanguage="en"
  documentFinalTerminatorCanBeMissing="no" emptyElementParsePolicy="treatAsEmpty"
  encoding="ASCII" encodingErrorPolicy="replace" escapeSchemeRef="" extraEscapedCharacters=""
  fillByte="%#r20;" floating="no" ignoreCase="no" initiator="" leadingSkip="0"
  lengthKind="explicit" lengthUnits="bytes" occursCountKind="implicit" outputNewLine="%LF;"
  representation="text" separator="" terminator="" textBidi="no" textNumberCheckPolicy="lax"
  textNumberPattern="#,##0.###;-#,##0.###" textNumberRep="standard" textNumberRounding="pattern"
  textPadKind="none" textStandardBase="10" textStandardDecimalSeparator="."
  textStandardGroupingSeparator="," textStandardZeroRep="" textTrimKind="none"
  trailingSkip="0" truncateSpecifiedLengthString="no""##;

/// Builds a schema string using `fmt_attrs` and `body`.
fn schema_with(fmt_attrs: &str, body: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
  xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
  xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format {fmt_attrs}/>
  </xs:appinfo></xs:annotation>
  {body}
</xs:schema>"#
    )
}

/// Verifies `StrictDfdl10` requires `dfdl:bitOrder` on complex elements, sequences, and choices (`AUD-04`).
#[test]
fn test_aud04_strict_requires_bit_order_on_complex_and_groups() {
    let fmt_no_bo = BASE_FMT.replace("bitOrder=\"mostSignificantBitFirst\" ", "");
    let strict = SchemaCompiler::new();

    // Complex element with sequence missing `bitOrder` must fail with SDE.
    let xml_seq = schema_with(
        &fmt_no_bo,
        r#"<xs:element name="root"><xs:complexType><xs:sequence>
             <xs:element name="a" type="xs:string" dfdl:length="1" dfdl:bitOrder="mostSignificantBitFirst"/>
           </xs:sequence></xs:complexType></xs:element>"#,
    );
    let err_seq = strict
        .compile_str(&xml_seq)
        .expect_err("missing bitOrder on seq/complex");
    assert_eq!(err_seq.kind, DFDLErrorKind::SchemaDefinition);

    // Choice missing `bitOrder` must fail with SDE even when leaf specifies `bitOrder`.
    let xml_choice = schema_with(
        &fmt_no_bo,
        r#"<xs:element name="root" dfdl:bitOrder="mostSignificantBitFirst"><xs:complexType><xs:choice>
             <xs:element name="a" type="xs:string" dfdl:length="1" dfdl:bitOrder="mostSignificantBitFirst"/>
           </xs:choice></xs:complexType></xs:element>"#,
    );
    let err_ch = strict
        .compile_str(&xml_choice)
        .expect_err("missing bitOrder on choice");
    assert_eq!(err_ch.kind, DFDLErrorKind::SchemaDefinition);
}

/// Verifies `StrictDfdl10` requires `binaryNumberCheckPolicy` on packed/BCD calendars,
/// encoding properties on `repType` elements with initiators, and `useNilForDefault`
/// on `element ref` targeting a nillable global element with a default (`AUD-04`).
#[test]
fn test_aud04_strict_calendar_reptype_and_use_nil_for_default() {
    let strict = SchemaCompiler::new();

    // Packed binary calendar missing `binaryNumberCheckPolicy`.
    let cal_xml = schema_with(
        BASE_FMT,
        r#"<xs:element name="d" type="xs:date" dfdl:representation="binary"
             dfdl:binaryCalendarRep="packed" dfdl:length="4" dfdl:calendarPatternKind="explicit"
             dfdl:calendarPattern="yyyyMMdd" dfdl:calendarTimeZone="UTC"/>"#,
    );
    let err_cal = strict
        .compile_str(&cal_xml)
        .expect_err("missing binaryNumberCheckPolicy");
    assert_eq!(err_cal.kind, DFDLErrorKind::SchemaDefinition);

    // `dfdlx:repType` element with initiator missing `encoding`.
    let fmt_no_enc = BASE_FMT.replace("encoding=\"ASCII\" ", "");
    let rep_xml = schema_with(
        &fmt_no_enc,
        r#"<xs:simpleType name="repU8" dfdl:representation="binary" dfdl:lengthKind="implicit">
             <xs:restriction base="xs:unsignedByte"/>
           </xs:simpleType>
           <xs:simpleType name="logT" dfdlx:repType="repU8">
             <xs:restriction base="xs:string">
               <xs:enumeration value="A" dfdlx:repValues="1"/>
             </xs:restriction>
           </xs:simpleType>
           <xs:element name="root" type="logT" dfdl:initiator=":"/>"#,
    );
    let err_rep = strict
        .compile_str(&rep_xml)
        .expect_err("repType with initiator needs encoding");
    assert_eq!(err_rep.kind, DFDLErrorKind::SchemaDefinition);

    // `element ref` to nillable global element with `default` missing `useNilForDefault`.
    let nil_xml = schema_with(
        BASE_FMT,
        r#"<xs:element name="g" type="xs:string" nillable="true" default="x"
             dfdl:nilKind="literalValue" dfdl:nilValue="N" dfdl:length="1"/>
           <xs:element name="root"><xs:complexType><xs:sequence>
             <xs:element ref="g" minOccurs="0"/>
           </xs:sequence></xs:complexType></xs:element>"#,
    );
    let err_nil = strict
        .compile_str(&nil_xml)
        .expect_err("ref to nillable default needs useNilForDefault");
    assert_eq!(err_nil.kind, DFDLErrorKind::SchemaDefinition);
}

/// Verifies `disallow_extensions = true` rejects proprietary extensions across included schemas,
/// `<dfdl:property name="dfdlx:...">`, XPath `dfdlx:*` calls, and unprefixed `direction`,
/// while permitting normative `emptyElementParsePolicy="treatAsAbsent"` (`AUD-04`).
#[test]
fn test_aud04_disallow_extensions_enforcement_and_normative_allow() {
    let strict_no_ext = SchemaCompiler::new().with_disallow_extensions(true);

    // 1. Extension attribute inside an `<xs:include>`d schema.
    let inc_xml = schema_with(
        BASE_FMT,
        r#"<xs:include schemaLocation="ext.dfdl.xsd"/>
           <xs:element name="root" type="xs:string" dfdl:length="1"/>"#,
    );
    let mut resolver = MapResolver::new();
    resolver.add(
        "ext.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
             <xs:element name="helper" type="xs:int" dfdlx:parseUnparsePolicy="parseOnly"/>
           </xs:schema>"#,
    );
    let err_inc = strict_no_ext
        .compile_str_with_resolver(&inc_xml, resolver)
        .expect_err("included dfdlx attribute must be rejected");
    assert_eq!(err_inc.kind, DFDLErrorKind::SchemaDefinition);

    // 2. Long-form `<dfdl:property name="dfdlx:repType">`.
    let prop_xml = schema_with(
        BASE_FMT,
        r#"<xs:element name="root" type="xs:string" dfdl:length="1">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:element><dfdl:property name="dfdlx:repType">xs:int</dfdl:property></dfdl:element>
             </xs:appinfo></xs:annotation>
           </xs:element>"#,
    );
    assert_eq!(
        strict_no_ext
            .compile_str(&prop_xml)
            .expect_err("dfdlx property")
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 3. `dfdlx:*` XPath function call.
    let fn_xml = schema_with(
        BASE_FMT,
        r#"<xs:element name="root" type="xs:int" dfdl:inputValueCalc="{ dfdlx:bitXor(1, 2) }"/>"#,
    );
    assert_eq!(
        strict_no_ext
            .compile_str(&fn_xml)
            .expect_err("dfdlx xpath fn")
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 4. Unprefixed `direction="parseOnly"` on `<dfdl:defineVariable>`.
    let dir_xml = schema_with(
        BASE_FMT,
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
             <dfdl:defineVariable name="v" type="xs:int" direction="parseOnly"/>
           </xs:appinfo></xs:annotation>
           <xs:element name="root" type="xs:string" dfdl:length="1"/>"#,
    );
    assert_eq!(
        strict_no_ext
            .compile_str(&dir_xml)
            .expect_err("unprefixed direction")
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 5. Normative GFD.240 §12.2 `emptyElementParsePolicy="treatAsAbsent"` MUST remain allowed.
    let fmt_absent = BASE_FMT.replace("treatAsEmpty", "treatAsAbsent");
    let ok_xml = schema_with(
        &fmt_absent,
        r#"<xs:element name="root" type="xs:string" dfdl:length="1"/>"#,
    );
    strict_no_ext
        .compile_str(&ok_xml)
        .expect("normative emptyElementParsePolicy must be allowed");
}

/// Verifies predefined `$dfdl:*` narrowing, XPath predicate variable validation,
/// imported `defineVariable` prefix resolution, and named `<xs:complexType>` annotation
/// rejection (`AUD-08`).
#[test]
fn test_aud08_vars_predicates_imports_and_named_complex_type_annotation() {
    let compiler = SchemaCompiler::new();

    // 1. Undefined `$dfdl:bogus` fails with SDE while normative `$dfdl:encoding` succeeds.
    let bogus_var = schema_with(
        BASE_FMT,
        r#"<xs:element name="root" type="xs:string" dfdl:inputValueCalc="{ $dfdl:bogus }"/>"#,
    );
    assert_eq!(
        compiler
            .compile_str(&bogus_var)
            .expect_err("undefined $dfdl:bogus")
            .kind,
        DFDLErrorKind::SchemaDefinition
    );
    let ok_var = schema_with(
        BASE_FMT,
        r#"<xs:element name="root" type="xs:string" dfdl:inputValueCalc="{ $dfdl:encoding }"/>"#,
    );
    assert!(compiler.compile_str(&ok_var).is_ok());

    // 2. Undefined variable inside an XPath step predicate fails with SDE.
    let pred_xml = schema_with(
        BASE_FMT,
        r#"<xs:element name="root"><xs:complexType><xs:sequence>
             <xs:element name="item" type="xs:string" minOccurs="0" maxOccurs="2" dfdl:length="1"/>
             <xs:element name="pick" type="xs:string" dfdl:inputValueCalc="{ ../item[$undef] }"/>
           </xs:sequence></xs:complexType></xs:element>"#,
    );
    assert_eq!(
        compiler
            .compile_str(&pred_xml)
            .expect_err("undefined predicate var")
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 3. Imported `<dfdl:defineVariable>` with namespace prefix bound only on the imported schema.
    let main_imp = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
             xmlns:imp="http://example.com/imp">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:format {BASE_FMT}/>
             </xs:appinfo></xs:annotation>
             <xs:import namespace="http://example.com/imp" schemaLocation="imp.dfdl.xsd"/>
             <xs:element name="root" type="xs:string" dfdl:inputValueCalc="{{ $imp:v }}"/>
           </xs:schema>"#
    );
    let mut resolver = MapResolver::new();
    resolver.add(
        "imp.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
             xmlns:localp="http://example.com/imp"
             targetNamespace="http://example.com/imp">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:defineVariable name="base" type="xs:string" defaultValue="ok"/>
               <dfdl:defineVariable name="v" type="xs:string" defaultValue="{ $localp:base }"/>
             </xs:appinfo></xs:annotation>
           </xs:schema>"#,
    );
    compiler
        .compile_str_with_resolver(&main_imp, resolver)
        .expect("imported defineVariable prefix resolution must succeed");

    // 4. DFDL annotation inside named `<xs:complexType><xs:annotation>` fails with SDE,
    //    whereas `<xs:documentation>` is still permitted.
    let bad_ct = schema_with(
        BASE_FMT,
        r#"<xs:complexType name="CT">
             <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
               <dfdl:format separator=","/>
             </xs:appinfo></xs:annotation>
             <xs:sequence><xs:element name="a" type="xs:string" dfdl:length="1"/></xs:sequence>
           </xs:complexType>
           <xs:element name="root" type="CT"/>"#,
    );
    assert_eq!(
        compiler
            .compile_str(&bad_ct)
            .expect_err("dfdl annotation on named complexType")
            .kind,
        DFDLErrorKind::SchemaDefinition
    );

    let ok_ct = schema_with(
        BASE_FMT,
        r#"<xs:complexType name="CT">
             <xs:annotation><xs:documentation>Allowed doc comment</xs:documentation></xs:annotation>
             <xs:sequence dfdl:initiatedContent="no" dfdl:separatorPosition="infix"
               dfdl:separatorSuppressionPolicy="anyEmpty" dfdl:sequenceKind="ordered">
               <xs:element name="a" type="xs:string" dfdl:length="1"/>
             </xs:sequence>
           </xs:complexType>
           <xs:element name="root" type="CT"/>"#,
    );
    compiler
        .compile_str(&ok_ct)
        .expect("documentation annotation on named complexType must be allowed");
}

/// Verifies GFD.240 §8.1.4 Rule 5: across a multi-schema `simpleType` restriction chain,
/// the innermost base simpleType's containing-schema `<dfdl:format>` default wins over
/// outer derived simpleType schema defaults (`AUD-08` / `long_chain_06`).
#[test]
fn test_aud08_simple_type_chain_inner_schema_default_wins() {
    let base_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
      targetNamespace="http://example.com/base">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format terminator="INNER"/>
      </xs:appinfo></xs:annotation>
      <xs:simpleType name="BaseT"><xs:restriction base="xs:string"/></xs:simpleType>
    </xs:schema>"#;

    let mid_fmt = BASE_FMT.replace("terminator=\"\"", "terminator=\"OUTER\"");
    let main_schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
          xmlns:b="http://example.com/base">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format {mid_fmt}/>
          </xs:appinfo></xs:annotation>
          <xs:import namespace="http://example.com/base" schemaLocation="base.dfdl.xsd"/>
          <xs:simpleType name="DerivedT"><xs:restriction base="b:BaseT"/></xs:simpleType>
          <xs:element name="root" type="DerivedT" dfdl:lengthKind="delimited" dfdl:emptyValueDelimiterPolicy="both"/>
        </xs:schema>"#
    );

    let mut resolver = MapResolver::new();
    resolver.add("base.dfdl.xsd", base_schema);
    let compiled = SchemaCompiler::new()
        .compile_str_with_resolver(&main_schema, resolver)
        .expect("multi-schema simpleType chain compiles");
    let root = compiled.root_term().expect("root term");
    let term_str = match root.framing.terminator {
        dfdl_sir::semantic::DelimiterKind::Static(id) => {
            compiled.static_delim(id).map(|d| d.raw.as_ref())
        }
        _ => None,
    };
    assert_eq!(
        term_str,
        Some("INNER"),
        "expected INNER terminator from base schema default, got {:?}",
        root.framing.terminator
    );
}

/// Verifies `StrictDfdl10` rejects bare `<dfdl:format/>` directly under `<xs:schema>`
/// while `Compat` keeps accepting the shorthand (`AUD-15`).
#[test]
fn test_aud15_strict_rejects_bare_top_level_dfdl_format() {
    let bare_xml = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
             xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
             <dfdl:format {BASE_FMT}/>
             <xs:element name="root" type="xs:string" dfdl:length="1"/>
           </xs:schema>"#
    );
    let err = SchemaCompiler::new()
        .compile_str(&bare_xml)
        .expect_err("StrictDfdl10 must reject bare <dfdl:format/>");
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    SchemaCompiler::compat()
        .compile_str(&bare_xml)
        .expect("Compat must still allow bare <dfdl:format/> shorthand");
}
