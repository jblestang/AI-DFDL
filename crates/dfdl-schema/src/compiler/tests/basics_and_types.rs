use super::*;

#[test]
fn test_parse_default_value_expressions_and_literals() {
    assert_eq!(
        parse_default_value("42", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    assert_eq!(
        parse_default_value("{ 42 }", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    assert_eq!(
        parse_default_value("{ (42) }", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    assert_eq!(
        parse_default_value("{ 10 + 32 }", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    assert_eq!(
        parse_default_value("{ 'hello' }", DfdlSimpleType::String, None),
        Some(DfdlValue::String(String::from("hello")))
    );
    assert_eq!(
        parse_default_value("hello", DfdlSimpleType::String, None),
        Some(DfdlValue::String(String::from("hello")))
    );
    assert_eq!(
        parse_default_value("true", DfdlSimpleType::Boolean, None),
        Some(DfdlValue::Boolean(true))
    );
    assert_eq!(
        parse_default_value("{ true }", DfdlSimpleType::Boolean, None),
        Some(DfdlValue::Boolean(true))
    );

    let mut vmap = VariableMap::new();
    vmap.define_variable(
        dfdl_core::types::QName::local("base"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(100)),
    );
    assert_eq!(
        parse_default_value("{ $base + 23 }", DfdlSimpleType::Int, Some(&vmap)),
        Some(DfdlValue::Int(123))
    );
}

#[test]
fn test_compile_schema_with_group_ref_and_root() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:ex="http://example.com"
        targetNamespace="http://example.com">
  <group name="setVars">
    <sequence>
      <annotation><appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:setVariable ref="requireLengthInWholeWords" value="yes"/>
      </appinfo></annotation>
    </sequence>
  </group>

  <element name="TwoByteSwapTest">
    <complexType>
      <sequence>
        <group ref="ex:setVars"/>
        <sequence>
          <element name="Block">
            <complexType>
              <sequence>
                <element name="Data" minOccurs="1" maxOccurs="30" type="xs:short"/>
              </sequence>
            </complexType>
          </element>
        </sequence>
      </sequence>
    </complexType>
  </element>
</schema>"#;

    let compiler = SchemaCompiler::new();
    let mut reader = XmlReader::with_limits(xml, compiler.limits);
    let mut resolver = |_loc: &str| -> Option<String> { None };
    let mut visited = Vec::new();
    let xsd_schema = compiler
        .parse_schema_document_internal(&mut reader, &mut resolver, &mut visited, Some(xml), None, None)
        .unwrap();
    assert_eq!(xsd_schema.top_level_elements.len(), 1);
    assert_eq!(
        xsd_schema
            .top_level_elements
            .first()
            .map(|e| e.name.local_name.as_str()),
        Some("TwoByteSwapTest")
    );
}

#[test]
fn test_choice_branch_key_duplicate_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root">
    <complexType>
      <choice dfdl:choiceDispatchKey="{ 'A' }">
        <element name="branch1" type="xs:int" dfdl:choiceBranchKey="A"/>
        <element name="branch2" type="xs:string" dfdl:choiceBranchKey="A"/>
      </choice>
    </complexType>
  </element>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err(), "Expected error on duplicate choiceBranchKey");
}

#[test]
fn test_zoned_text_number_rep_non_numeric_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5" dfdl:representation="text" dfdl:textNumberRep="zoned"/>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(
        res.is_err(),
        "Expected error on textNumberRep='zoned' for xs:string"
    );
}

#[test]
fn test_invalid_parse_unparse_policy_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:parseUnparsePolicy="invalidPolicy"/>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err(), "Expected error on invalid parseUnparsePolicy");
}

#[test]
fn test_invalid_fill_byte_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:fillByte="tooLongString"/>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err(), "Expected error on multi-character fillByte");
}

/// Tests that `dfdl:inputValueCalc` specified on a root element declaration
/// compiles cleanly to allow expression evaluations per Daffodil test suite patterns.
#[test]
fn test_input_value_calc_on_global_element_allowed() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:int" dfdl:inputValueCalc="{ 42 }"/>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(
        res.is_ok(),
        "inputValueCalc is permitted on root element declarations for expression testing"
    );
}

#[test]
fn test_input_value_calc_and_output_value_calc_both_specified_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="container">
    <complexType>
      <sequence>
        <element name="sub" type="xs:int" dfdl:inputValueCalc="{ 42 }" dfdl:outputValueCalc="{ 42 }"/>
      </sequence>
    </complexType>
  </element>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(
        res.is_err(),
        "Expected error on both inputValueCalc and outputValueCalc"
    );
}

#[test]
fn test_unsupported_layer_transform_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4" dfdlx:layerTransform="unsupportedCustomLayer"/>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err(), "Expected error on unsupported layerTransform");
}

/// A 1-bit signed binary int compiles by default and is rejected when the tunable disallows it.
#[test]
fn test_signed_integer_length_1bit_tunable() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="root" type="xs:int" dfdl:length="{ 1 }"/>
        </xs:schema>"#;
    let allowed = SchemaCompiler::new().compile_str(xml);
    assert!(allowed.is_ok(), "1-bit signed int allowed by default: {allowed:?}");
    let denied = SchemaCompiler::new()
        .with_allow_signed_integer_length_1bit(false)
        .compile_str(xml);
    assert!(denied.is_err(), "1-bit signed int rejected when tunable is false");
}

#[test]
fn test_invalid_total_digits_facet_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root">
    <simpleType>
      <restriction base="xs:int">
        <totalDigits value="0"/>
      </restriction>
    </simpleType>
  </element>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err(), "Expected error on totalDigits=0");
}

#[test]
fn test_implicit_length_unequal_min_max_length_facet_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" dfdl:representation="text" dfdl:lengthKind="implicit">
    <simpleType>
      <restriction base="xs:string">
        <minLength value="5"/>
        <maxLength value="10"/>
      </restriction>
    </simpleType>
  </element>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(
        res.is_err(),
        "Expected error when lengthKind='implicit' and minLength != maxLength"
    );
}

#[test]
fn test_missing_representation_property_error() {
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <annotation>
    <appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;"/>
    </appinfo>
  </annotation>
  <element name="root" type="xs:int"/>
</schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(
        res.is_err(),
        "Expected error when representation is missing"
    );
    let err_msg = alloc::format!("{}", res.unwrap_err());
    assert!(err_msg.contains("Property representation is not defined"));
}

#[test]
fn test_escape_scheme_literal_whitespace_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:defineEscapeScheme name="table1">
      <dfdl:escapeScheme escapeKind="escapeBlock" escapeBlockStart="[ start ]" escapeBlockEnd="[ end ]"
        escapeEscapeCharacter="%%" extraEscapedCharacters="?" generateEscapeBlock="whenNeeded"/>
    </dfdl:defineEscapeScheme>
    <xs:element name="e1" type="xs:string" />
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(
        res.is_err(),
        "Expected error on literal whitespace in escapeScheme, got: {:?}",
        res
    );
}

#[test]
fn test_missing_text_standard_decimal_separator_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;" representation="text" textNumberRep="standard" textStandardExponentRep="E"/>
    <xs:element name="myFloat" type="xs:float"/>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Property textStandardDecimalSeparator is not defined"));
}

#[test]
fn test_missing_text_standard_exponent_rep_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;" representation="text" textNumberRep="standard" textStandardDecimalSeparator="."/>
    <xs:element name="myDouble" type="xs:double"/>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Property textStandardExponentRep is not defined."));
}

#[test]
fn test_initiated_content_zero_length_initiator_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;" representation="text"/>
    <xs:element name="root">
        <xs:complexType>
            <xs:sequence dfdl:initiatedContent="yes">
                <xs:element name="child" type="xs:string" dfdl:initiator="%ES;"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("initiatedContent"));
    assert!(err.contains("zero"));
}

#[test]
fn test_bcd_signed_integer_type_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="explicit" length="4" binaryNumberRep="bcd" representation="binary"/>
    <xs:element name="myInt" type="xs:int"/>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("not an allowed type for bcd"));
}

#[test]
fn test_packed_implicit_length_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="implicit" binaryNumberRep="bcd" representation="binary"/>
    <xs:element name="myUInt" type="xs:unsignedInt"/>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("lengthKind='implicit' is not allowed with packed binary formats"));
}

#[test]
fn test_packed_bit_length_multiple_of_four_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" length="7" binaryNumberRep="bcd" representation="binary"/>
    <xs:element name="myUInt" type="xs:unsignedInt"/>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be a multiple of 4"));
}

#[test]
fn test_calendar_pattern_fractional_seconds_excess_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myTime" type="xs:time" dfdl:calendarPattern="hh:mm:ss.SSSSSSSSSS"/>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains(
        "More than 9 fractional seconds unsupported in dfdl:calendarPattern for xs:time"
    ));
}

#[test]
fn test_both_discriminator_and_assert_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myElem" type="xs:string">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:assert test="{ fn:true() }"/>
                <dfdl:discriminator test="{ fn:true() }"/>
            </xs:appinfo>
        </xs:annotation>
    </xs:element>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("both"));
    assert!(err.contains("discriminator"));
    assert!(err.contains("assert"));
}

#[test]
fn test_multiple_discriminator_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myElem" type="xs:string">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator test="{ fn:true() }"/>
                <dfdl:discriminator test="{ fn:true() }"/>
            </xs:appinfo>
        </xs:annotation>
    </xs:element>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("more than one discriminator"));
}

#[test]
fn test_choice_branch_min_occurs_zero_rejected() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myChoice">
        <xs:complexType>
            <xs:choice>
                <xs:element name="branch1" type="xs:string" minOccurs="0"/>
                <xs:element name="branch2" type="xs:int"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be non-optional"));
}

#[test]
fn test_occurs_count_kind_fixed_mismatch_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="myElem" type="xs:string" minOccurs="1" maxOccurs="5" dfdl:occursCountKind="fixed"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("occursCountKind='fixed'"));
}

#[test]
fn test_nan_range_facet_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myFloat">
        <xs:simpleType>
            <xs:restriction base="xs:float">
                <xs:minInclusive value="NaN"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:element>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("cannot be NaN"));
}

#[test]
fn test_integer_facet_overflow_error() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myByte">
        <xs:simpleType>
            <xs:restriction base="xs:byte">
                <xs:maxInclusive value="500"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:element>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("does not fit in type"));
}

#[test]
fn test_custom_namespace_type_resolution() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:custom="http://example.com/custom">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:simpleType name="string">
        <xs:restriction base="xs:int"/>
    </xs:simpleType>
    <xs:element name="myNumber" type="custom:string"/>
</xs:schema>"#;
    let compiler = SchemaCompiler::new();
    let schema = compiler.compile_hir_str(xml);
    assert!(matches!(
        schema.as_ref().ok().and_then(|s| s.root_term()),
        Some(term) if matches!(&term.kind, TermKind::Element(elem) if elem.type_ir == CompiledType::Simple(DfdlSimpleType::Int))
    ));
}

#[test]
fn test_choice_dispatch_key_compiler_validation() {
    let compiler = SchemaCompiler::new();

    // 1. Conflict with initiatedContent="yes"
    let xml_init = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }" dfdl:initiatedContent="yes">
                        <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="1" dfdl:initiator="a:"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err_init = alloc::format!("{}", compiler.compile_str(xml_init).unwrap_err());
    assert!(err_init.contains("choiceDispatchKey is defined with initiatedContent='yes'"));

    // 2. Missing branch key on one of the branches
    let xml_missing = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }">
                        <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="1"/>
                        <xs:element name="b" type="xs:string"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err_missing = alloc::format!("{}", compiler.compile_str(xml_missing).unwrap_err());
    assert!(err_missing.contains("choiceBranchKey or choiceBranchKeyRanges defined"));

    // 3. choiceBranchKey defined on global element
    let xml_global = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="globalElem" type="xs:string" dfdl:choiceBranchKey="1"/>
        </xs:schema>"#;
    let err_global = alloc::format!("{}", compiler.compile_str(xml_global).unwrap_err());
    assert!(err_global.contains("cannot be defined on a global element declaration"));

    // 4. choiceBranchKeyRanges odd number of values
    let xml_odd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }">
                        <xs:element name="a" type="xs:string" dfdlx:choiceBranchKeyRanges="1 10 20"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err_odd = alloc::format!("{}", compiler.compile_str(xml_odd).unwrap_err());
    assert!(err_odd.contains("even number of values"));

    // 5. choiceBranchKey conflict with choiceBranchKeyRanges
    let xml_conflict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }">
                        <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="5"/>
                        <xs:element name="b" type="xs:string" dfdlx:choiceBranchKeyRanges="1 10"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err_conflict = alloc::format!("{}", compiler.compile_str(xml_conflict).unwrap_err());
    assert!(err_conflict.contains("conflicts with"));
}

#[test]
fn test_assert_and_discriminator_multiple_forms_rejection() {
    let compiler = SchemaCompiler::new();

    // 1. Both test attribute and body expression on assert
    let xml_both_test_and_body = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="e1" type="xs:int">
                <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:assert test="{ xs:int(.) eq 42 }">{ xs:int(.) eq 42 }</dfdl:assert>
                    </xs:appinfo>
                </xs:annotation>
            </xs:element>
        </xs:schema>"#;
    let err1 = alloc::format!(
        "{}",
        compiler.compile_str(xml_both_test_and_body).unwrap_err()
    );
    assert!(err1.contains("You may not specify both test attribute and a body expression"));

    // 2. Both testPattern attribute and body expression on assert
    let xml_both_pattern_and_body = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="e2" type="xs:int">
                <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:assert testKind="pattern" testPattern="\d\d">\d\d</dfdl:assert>
                    </xs:appinfo>
                </xs:annotation>
            </xs:element>
        </xs:schema>"#;
    let err2 = alloc::format!(
        "{}",
        compiler.compile_str(xml_both_pattern_and_body).unwrap_err()
    );
    assert!(err2.contains("You may not specify both testPattern attribute and a body expression"));

    // 3. Both test and testPattern attributes on assert
    let xml_both_test_and_pattern = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="e3" type="xs:int">
                <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:assert test="{ xs:int(.) eq 42 }" testPattern="\d\d"/>
                    </xs:appinfo>
                </xs:annotation>
            </xs:element>
        </xs:schema>"#;
    let err3 = alloc::format!(
        "{}",
        compiler.compile_str(xml_both_test_and_pattern).unwrap_err()
    );
    assert!(err3.contains("You may not specify both test and testPattern attributes"));
}

#[test]
fn test_binary_integer_bit_length_bounds_rejection() {
    let compiler = SchemaCompiler::new();

    // 1. Unsigned binary integer length 0
    let xml_unsigned_zero = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="spare1" type="xs:unsignedInt" dfdl:length="{ 0 }"/>
        </xs:schema>"#;
    let err1 = alloc::format!("{}", compiler.compile_str(xml_unsigned_zero).unwrap_err());
    assert!(err1.contains("unsigned binary integer"));
    assert!(err1.contains("1 bit(s)"));
    assert!(err1.contains("0 out of range"));

    // 2. Signed binary integer length 1
    let xml_signed_one = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="spare3" type="xs:int" dfdl:length="{ 1 }"/>
        </xs:schema>"#;
    // With the allowSignedIntegerLength1Bit tunable disabled, 1-bit signed is rejected.
    let strict = SchemaCompiler::new().with_allow_signed_integer_length_1bit(false);
    let err2 = alloc::format!("{}", strict.compile_str(xml_signed_one).unwrap_err());
    assert!(err2.contains("signed binary integer"));
    assert!(err2.contains("2 bit(s)"));
    assert!(err2.contains("1 out of range"));

    // 3. Unsigned binary int length 64 (exceeds 32 bits)
    let xml_unsigned_64 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="spare4" type="xs:unsignedInt" dfdl:length="64"/>
        </xs:schema>"#;
    let err3 = alloc::format!("{}", compiler.compile_str(xml_unsigned_64).unwrap_err());
    assert!(err3.contains("out of range"));
    assert!(err3.contains("between 1 and 32"));
    assert!(err3.contains("on element 'spare4'"));

    // 4. Binary float with dynamic length expression
    let xml_float_expr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="dynFloat" type="xs:float" dfdl:length="{ 32 }"/>
        </xs:schema>"#;
    let err4 = alloc::format!("{}", compiler.compile_str(xml_float_expr).unwrap_err());
    assert!(err4.contains("Floating point binary numbers may not have runtime-specified lengths"));
}

#[test]
fn test_hidden_group_schema_constraints() {
    let compiler = SchemaCompiler::new();

    // 1. Empty hiddenGroupRef
    let xml_empty_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence>
                        <xs:sequence dfdl:hiddenGroupRef=""/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err1 = alloc::format!("{}", compiler.compile_str(xml_empty_hgr).unwrap_err());
    assert!(err1.contains("Cannot be empty string QName for hiddenGroupRef"));

    // 2. Sequence with hiddenGroupRef cannot have children
    let xml_hgr_children = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:group name="hg">
                <xs:sequence>
                    <xs:element name="f" type="xs:int" dfdl:outputValueCalc="{ 42 }"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence>
                        <xs:sequence dfdl:hiddenGroupRef="hg">
                            <xs:element name="illegal" type="xs:int"/>
                        </xs:sequence>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err2 = alloc::format!("{}", compiler.compile_str(xml_hgr_children).unwrap_err());
    assert!(err2.contains("A sequence with hiddenGroupRef cannot have children"));

    // 3. Complex type cannot have sequence with hiddenGroupRef as model group
    let xml_ct_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:group name="hg">
                <xs:sequence>
                    <xs:element name="f" type="xs:int" dfdl:outputValueCalc="{ 42 }"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence dfdl:hiddenGroupRef="hg"/>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err3 = alloc::format!("{}", compiler.compile_str(xml_ct_hgr).unwrap_err());
    assert!(err3.contains(
        "A complex type cannot have a sequence with a hiddenGroupRef as its model group"
    ));

    // 4. Element in hidden group must be defaultable or have outputValueCalc
    let xml_no_ovc_hg = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:group name="hg">
                <xs:sequence>
                    <xs:element name="f" type="xs:int"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence>
                        <xs:sequence dfdl:hiddenGroupRef="hg"/>
                        <xs:element name="g" type="xs:int"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    let err4 = alloc::format!("{}", compiler.compile_str(xml_no_ovc_hg).unwrap_err());
    assert!(err4.contains(
        "Element 'f' in hidden group must be defaultable or define dfdl:outputValueCalc"
    ));
}

#[test]
fn test_query_style_paths_rejected() {
    let compiler = SchemaCompiler::new();

    // 1. Array path step without index predicate is rejected as Query-style path (§23.2)
    let xml_query_path = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="items" type="xs:string" minOccurs="1" maxOccurs="10"/>
                    <xs:element name="target" type="xs:string" dfdl:inputValueCalc="{ /root/items }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let err = alloc::format!("{}", compiler.compile_str(xml_query_path).unwrap_err());
    assert!(
        err.contains("Query-style paths not supported"),
        "Expected query-style path error, got: {}",
        err
    );

    // 2. Array path step with index predicate is allowed
    let xml_indexed_path = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="items" type="xs:string" minOccurs="1" maxOccurs="10"/>
                    <xs:element name="target" type="xs:string" dfdl:inputValueCalc="{ /root/items[1] }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_indexed_path).is_ok());

    // 3. Array path inside fn:count is allowed as an exception (§23.5)
    let xml_count_path = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="items" type="xs:string" minOccurs="1" maxOccurs="10"/>
                    <xs:element name="target" type="xs:int" dfdl:inputValueCalc="{ fn:count(/root/items) }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_count_path).is_ok());
}

#[test]
fn test_prefix_length_type_bounds_rejected() {
    let compiler = SchemaCompiler::new();

    // prefixLengthType with 64 bits for xs:int must be rejected
    let xml_invalid = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:simpleType name="plt" dfdl:representation="binary" dfdl:lengthUnits="bits" dfdl:length="64">
            <xs:restriction base="xs:int"/>
        </xs:simpleType>
        <xs:element name="elem" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="plt"/>
    </xs:schema>"#;
    let err = alloc::format!("{}", compiler.compile_str(xml_invalid).unwrap_err());
    assert!(
        err.contains("Length in bits 64 out of range")
            && err.contains("between 1 and 32")
            && err.contains("prefixLengthType 'plt' on element 'elem'"),
        "Expected bit length error with element context, got: {}",
        err
    );

    // Valid prefixLengthType with 16 bits for xs:int is allowed
    let xml_valid = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:simpleType name="pltValid" dfdl:representation="binary" dfdl:lengthUnits="bits" dfdl:length="16">
            <xs:restriction base="xs:int"/>
        </xs:simpleType>
        <xs:element name="elem" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="pltValid"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_valid).is_ok());
}

#[test]
fn test_text_standard_base_rejection() {
    let compiler = SchemaCompiler::new();

    // 1. xs:float with textStandardBase="16" must be rejected
    let xml_float_base16 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
        <xs:element name="elem" type="xs:float" dfdl:textStandardBase="16"/>
    </xs:schema>"#;
    let err = alloc::format!("{}", compiler.compile_str(xml_float_base16).unwrap_err());
    assert!(err.contains("dfdl:textStandardBase=\"16\" is not allowed for xs:float"), "got: {}", err);

    // 2. xs:double with textStandardBase="2" must be rejected
    let xml_double_base2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
        <xs:element name="elem" type="xs:double" dfdl:textStandardBase="2"/>
    </xs:schema>"#;
    let err2 = alloc::format!("{}", compiler.compile_str(xml_double_base2).unwrap_err());
    assert!(err2.contains("dfdl:textStandardBase=\"2\" is not allowed for xs:double"), "got: {}", err2);

    // 3. xs:decimal with textStandardBase="8" must be rejected
    let xml_decimal_base8 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="elem" type="xs:decimal" dfdl:textStandardBase="8"/>
    </xs:schema>"#;
    let err3 = alloc::format!("{}", compiler.compile_str(xml_decimal_base8).unwrap_err());
    assert!(err3.contains("dfdl:textStandardBase=\"8\" is not allowed for xs:decimal"), "got: {}", err3);

    // 4. xs:integer and xs:nonNegativeInteger with textStandardBase="16" are allowed
    let xml_integer_base16 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="elem" type="xs:integer" dfdl:textStandardBase="16"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_integer_base16).is_ok());

    let xml_non_neg_base2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="elem" type="xs:nonNegativeInteger" dfdl:textStandardBase="2"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_non_neg_base2).is_ok());
}

#[test]
fn test_binary_calendar_rep_validation() {
    let compiler = SchemaCompiler::new();

    // 1. binaryMilliseconds on xs:date is rejected
    let xml_date_millis = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:element name="elem" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="64" dfdl:binaryCalendarRep="binaryMilliseconds"/>
    </xs:schema>"#;
    let err = alloc::format!("{}", compiler.compile_str(xml_date_millis).unwrap_err());
    assert!(err.contains("binaryCalendarRep='binaryMilliseconds' is not allowed"), "got: {}", err);

    // 2. binaryMilliseconds on xs:time is rejected
    let xml_time_millis = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:element name="elem" type="xs:time" dfdl:lengthKind="explicit" dfdl:length="64" dfdl:binaryCalendarRep="binaryMilliseconds"/>
    </xs:schema>"#;
    let err2 = alloc::format!("{}", compiler.compile_str(xml_time_millis).unwrap_err());
    assert!(err2.contains("binaryCalendarRep='binaryMilliseconds' is not allowed"), "got: {}", err2);

    // 3. BCD with length not multiple of 4 bits is rejected
    let xml_bcd_bad_len = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:element name="elem" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="7" dfdl:lengthUnits="bits" dfdl:binaryCalendarRep="bcd" dfdl:calendarPattern="MMddyy" dfdl:calendarPatternKind="explicit"/>
    </xs:schema>"#;
    let err3 = alloc::format!("{}", compiler.compile_str(xml_bcd_bad_len).unwrap_err());
    assert!(err3.contains("must be a multiple of 4"), "got: {}", err3);

    // 4. BCD with '-' in calendarPattern is rejected
    let xml_bcd_bad_pat = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bytes"/>
        <xs:element name="elem" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="3" dfdl:lengthUnits="bytes" dfdl:binaryCalendarRep="bcd" dfdl:calendarPattern="MM-dd-yy" dfdl:calendarPatternKind="explicit"/>
    </xs:schema>"#;
    let err4 = alloc::format!("{}", compiler.compile_str(xml_bcd_bad_pat).unwrap_err());
    assert!(err4.contains("Character '-' not allowed in dfdl:calendarPattern"), "got: {}", err4);
}

#[test]
fn test_invalid_default_value_constraint() {
    let compiler = SchemaCompiler::new();

    // 1. Invalid boolean default "FALSE" (lexical space is true, false, 1, 0)
    let xml_bool_bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textBooleanTrueRep="true 1" textBooleanFalseRep="false 0"/>
        <xs:element name="b" type="xs:boolean" default="FALSE"/>
    </xs:schema>"#;
    let err1 = alloc::format!("{}", compiler.compile_str(xml_bool_bad).unwrap_err());
    assert!(err1.contains("Invalid value constraint value"), "got: {}", err1);

    // 2. Valid boolean defaults "1" and "false" succeed
    let xml_bool_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textBooleanTrueRep="true 1" textBooleanFalseRep="false 0"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="b1" type="xs:boolean" default="1"/>
                    <xs:element name="b2" type="xs:boolean" default="false"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_bool_ok).is_ok());

    // 3. Invalid integer default "abc"
    let xml_int_bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="n" type="xs:int" default="abc"/>
    </xs:schema>"#;
    let err2 = alloc::format!("{}", compiler.compile_str(xml_int_bad).unwrap_err());
    assert!(err2.contains("Invalid value constraint value"), "got: {}", err2);
}

#[test]
fn test_wave4_date_pattern_tz_and_static_expr_checks() {
    let compiler = SchemaCompiler::new();

    // 1. xs:date calendarPattern allows timezone specifiers like 'Z'
    let xml_date_tz = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="d" type="xs:date" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="MMMM-dd-yyZ"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_date_tz).is_ok());

    // 2. fn:count rejects required scalar, allows optional (minOccurs=0, maxOccurs=1)
    let xml_count_scalar = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="r" dfdl:lengthKind="implicit">
            <xs:complexType><xs:sequence>
                <xs:element name="x" type="xs:int"/>
                <xs:element name="c" type="xs:int" dfdl:inputValueCalc="{ fn:count(../x) }"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_count_scalar).is_err());

    let xml_count_optional = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="r" dfdl:lengthKind="implicit">
            <xs:complexType><xs:sequence>
                <xs:element name="x" type="xs:int" minOccurs="0" maxOccurs="1"/>
                <xs:element name="c" type="xs:int" dfdl:inputValueCalc="{ fn:count(../x) }"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_count_optional).is_ok());

    // 3. Static arity rejection on fn:contains
    let xml_bad_arity = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="b" type="xs:boolean" dfdl:inputValueCalc="{ fn:contains('abc') }"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_bad_arity).is_err());
}

#[test]
fn test_circular_simple_type_and_group_ref_rejected() {
    let compiler = SchemaCompiler::new();

    // Direct / mutual simpleType restriction cycle must return SchemaDefinition instead of looping.
    let circular_st_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:simpleType name="A">
            <xs:restriction base="B"/>
        </xs:simpleType>
        <xs:simpleType name="B">
            <xs:restriction base="A"/>
        </xs:simpleType>
        <xs:element name="root" type="A"/>
    </xs:schema>"#;
    let st_err = compiler.compile_str(circular_st_xml).unwrap_err();
    assert!(
        alloc::format!("{}", st_err).contains("Circular simpleType restriction"),
        "unexpected error: {}",
        st_err
    );

    // Direct / mutual group reference cycle must return SchemaDefinition instead of silently truncating.
    let circular_grp_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="implicit"/>
        <xs:group name="G1">
            <xs:sequence>
                <xs:group ref="G2"/>
            </xs:sequence>
        </xs:group>
        <xs:group name="G2">
            <xs:sequence>
                <xs:group ref="G1"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:group ref="G1"/>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let grp_err = compiler.compile_str(circular_grp_xml).unwrap_err();
    assert!(
        alloc::format!("{}", grp_err).contains("Circular group reference"),
        "unexpected error: {}",
        grp_err
    );
}

#[test]
fn test_long_form_hidden_group_ref_and_custom_dfdl_prefix() {
    let compiler = SchemaCompiler::new();

    // P0-9: Long-form <dfdl:sequence hiddenGroupRef="..."/> and <dfdl:property name="hiddenGroupRef">
    let long_form_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="skip" type="xs:string" dfdl:length="2" dfdl:outputValueCalc="{ 'ab' }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="">
                    <xs:sequence>
                        <xs:annotation>
                            <xs:appinfo source="http://www.ogf.org/dfdl/">
                                <dfdl:sequence hiddenGroupRef="hg"/>
                            </xs:appinfo>
                        </xs:annotation>
                    </xs:sequence>
                    <xs:element name="val" type="xs:string" dfdl:length="3"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = compiler.compile_hir_str(long_form_ok).unwrap();
    let root_id = compiled.root_element_id();
    let root_term = compiled.get_term(root_id).unwrap();
    if let dfdl_core::schema::ir::TermKind::Element(e) = &root_term.kind {
        if let dfdl_core::schema::ir::CompiledType::Complex(seq_id) = e.type_ir {
            if let dfdl_core::schema::ir::TermKind::Sequence(seq) = &compiled.get_term(seq_id).unwrap().kind {
                let first_id = seq.members.first().copied().unwrap();
                let first = compiled.get_term(first_id).unwrap();
                assert!(
                    first.properties.is_hidden,
                    "long-form hiddenGroupRef sequence must produce a hidden group member"
                );
            }
        }
    }

    let long_form_prop_tag = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="skip" type="xs:string" dfdl:length="2" dfdl:outputValueCalc="{ 'ab' }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="">
                    <xs:sequence>
                        <xs:annotation>
                            <xs:appinfo source="http://www.ogf.org/dfdl/">
                                <dfdl:sequence>
                                    <dfdl:property name="hiddenGroupRef">hg</dfdl:property>
                                </dfdl:sequence>
                            </xs:appinfo>
                        </xs:annotation>
                    </xs:sequence>
                    <xs:element name="val" type="xs:string" dfdl:length="3"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let prop_res = compiler.compile_str(long_form_prop_tag);
    assert!(
        prop_res.is_ok(),
        "<dfdl:property name='hiddenGroupRef'> long form should compile: {:?}",
        prop_res.err()
    );

    let long_form_with_children = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="skip" type="xs:string" dfdl:length="2" dfdl:outputValueCalc="{ 'ab' }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="">
                    <xs:sequence>
                        <xs:annotation>
                            <xs:appinfo source="http://www.ogf.org/dfdl/">
                                <dfdl:sequence hiddenGroupRef="hg"/>
                            </xs:appinfo>
                        </xs:annotation>
                        <xs:element name="bad" type="xs:string" dfdl:length="2"/>
                    </xs:sequence>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let err = compiler.compile_str(long_form_with_children).unwrap_err();
    assert!(
        alloc::format!("{}", err).contains("cannot have children"),
        "unexpected error: {}",
        err
    );

    // P0-10: Custom prefix mapped to official DFDL URI must be recognized identically to `dfdl:`.
    let custom_prefix_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:d="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <d:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
            </xs:appinfo>
        </xs:annotation>
        <xs:element name="root" type="xs:string" d:length="4"/>
    </xs:schema>"#;
    let compiled_custom = compiler.compile_hir_str(custom_prefix_xml).unwrap();
    let custom_root = compiled_custom.get_term(compiled_custom.root_element_id()).unwrap();
    assert_eq!(custom_root.properties.length, Some(4));
    assert_eq!(
        custom_root.properties.representation,
        dfdl_core::schema::ir::Representation::Text
    );
}

#[test]
fn test_p1_group_annotation_and_ref_overlap_and_choice_branch_key() {
    let compiler = SchemaCompiler::new();

    // P1-10: <dfdl:group> allowed on <xs:group ref="...">
    let group_ann_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:group name="pair">
            <xs:sequence>
                <xs:element name="x" type="xs:string"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:group ref="pair">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:group initiator="[" terminator="]"/>
                    </xs:appinfo></xs:annotation>
                </xs:group>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = compiler.compile_hir_str(group_ann_ok).unwrap();
    assert!(matches!(
        &compiled.get_term(compiled.root_element_id()).unwrap().kind,
        dfdl_core::schema::ir::TermKind::Element(e)
            if matches!(e.type_ir, dfdl_core::schema::ir::CompiledType::Complex(_))
    ));

    // P1-10: <dfdl:group> rejected on <xs:element>
    let group_on_elem = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:group initiator="["/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(group_on_elem).is_err());

    // P1-11: dfdl:ref overlap on element ref vs target element declaration
    let elem_ref_overlap = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineFormat name="f1"><dfdl:format initiator="["/></dfdl:defineFormat>
            <dfdl:defineFormat name="f2"><dfdl:format initiator="("/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element ref="item" dfdl:ref="f2"/>
        </xs:sequence></xs:complexType></xs:element>
        <xs:element name="item" type="xs:string" dfdl:ref="f1"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(elem_ref_overlap).is_err());

    // P1-11: dfdl:ref overlap on group ref vs group sequence
    let group_ref_overlap = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineFormat name="f1"><dfdl:format separator=","/></dfdl:defineFormat>
            <dfdl:defineFormat name="f2"><dfdl:format separator=";"/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:group name="g"><xs:sequence dfdl:ref="f1">
            <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:group>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:group ref="g" dfdl:ref="f2"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(group_ref_overlap).is_err());

    // P1-11: choiceBranchKey forbidden on choice child of global group
    let choice_branch_key_in_group = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:group name="cg"><xs:choice dfdl:choiceBranchKey="k">
            <xs:element name="a" type="xs:string"/>
        </xs:choice></xs:group>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:group ref="cg"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(choice_branch_key_in_group).is_err());
}

#[test]
fn test_p1_simpletype_prefix_scoping_and_occurs_count_kind_and_escape_conflict() {
    let compiler = SchemaCompiler::new();

    // P1-12: base attribute prefix scoped in st.effective_props (imported schema uses different prefix)
    let base_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:nsA">
        <xs:simpleType name="BaseStr">
            <xs:restriction base="xs:string"/>
        </xs:simpleType>
    </xs:schema>"#;
    let mid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:nsA="urn:nsA"
        targetNamespace="urn:nsB">
        <xs:import namespace="urn:nsA" schemaLocation="a.xsd"/>
        <xs:simpleType name="MidStr">
            <xs:restriction base="nsA:BaseStr">
                <xs:minLength value="2"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:schema>"#;
    let main_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:b="urn:nsB"
        targetNamespace="urn:main">
        <xs:import namespace="urn:nsB" schemaLocation="b.xsd"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="b:MidStr" dfdl:length="4"/>
    </xs:schema>"#;
    let mut resolver = |loc: &str| -> Option<String> {
        match loc {
            "a.xsd" => Some(String::from(base_schema)),
            "b.xsd" => Some(String::from(mid_schema)),
            _ => None,
        }
    };
    assert!(compiler.compile_str_with_resolver(main_schema, &mut resolver).is_ok());

    // P1-13: optional (0..1) occursCountKind validation and unknown value rejection
    for ock_attr in [
        r#"dfdl:occursCountKind="fixed""#,
        r#"dfdl:occursCountKind="expression""#,
        r#"dfdl:occursCountKind="bogusKind""#,
    ] {
        let opt_xml = alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="root"><xs:complexType><xs:sequence>
                    <xs:element name="opt" type="xs:string" minOccurs="0" maxOccurs="1" {ock_attr}/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        );
        assert!(compiler.compile_str(&opt_xml).is_err(), "expected err for {ock_attr}");
    }

    // P1-14: element terminator conflicting with escapeCharacter
    let term_escape_conflict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineEscapeScheme name="es"><dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="!" escapeEscapeCharacter="!!"/></dfdl:defineEscapeScheme>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string" dfdl:terminator="!" dfdl:escapeSchemeRef="es"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(term_escape_conflict).is_err());
}

#[test]
fn test_p1_xsd_subset_import_include_variables_and_prefix_length() {
    let compiler = SchemaCompiler::new();

    // P1-15: XSD 1.0 subset exclusions
    let xsd_exclusions = [
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:element name="root"><xs:complexType mixed="true"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:element name="root"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence><xs:attribute name="x" type="xs:string"/></xs:complexType></xs:element>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:simpleType name="lst"><xs:list itemType="xs:string"/></xs:simpleType>
            <xs:element name="root" type="lst"/>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:element name="root"><xs:complexType><xs:all><xs:element name="a" type="xs:string"/></xs:all></xs:complexType></xs:element>
        </xs:schema>"#,
    ];
    for bad in xsd_exclusions {
        assert!(compiler.compile_str(bad).is_err());
    }

    // P1-15: import / include TNS mismatch
    let other_ns_doc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other"/>"#;
    let bad_include = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:main">
        <xs:include schemaLocation="other.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let mut res_other = |loc: &str| -> Option<String> {
        if loc == "other.xsd" { Some(String::from(other_ns_doc)) } else { None }
    };
    assert!(compiler.compile_str_with_resolver(bad_include, &mut res_other).is_err());

    let no_ns_doc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    let bad_import = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:main">
        <xs:import namespace="urn:other" schemaLocation="no_ns.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let mut res_no_ns = |loc: &str| -> Option<String> {
        if loc == "no_ns.xsd" { Some(String::from(no_ns_doc)) } else { None }
    };
    assert!(compiler.compile_str_with_resolver(bad_import, &mut res_no_ns).is_err());

    // P1-16: variable placement & duplicate defineVariable
    let dup_var = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineVariable name="v" type="xs:int"/>
            <dfdl:defineVariable name="v" type="xs:int"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(dup_var).is_err());

    let def_var_on_elem = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineVariable name="v" type="xs:int"/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(def_var_on_elem).is_err());

    let nvi_on_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineVariable name="v" type="xs:int"/>
            <dfdl:newVariableInstance ref="v"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(nvi_on_schema).is_err());

    // P1-16: cross-namespace variables with same local_name must not collide during merge
    let mut s1 = crate::xsd_ast::XsdSchema::default();
    let mut s2 = crate::xsd_ast::XsdSchema::default();
    s1.push_defined_variable(crate::xsd_ast::DfdlVariableDef {
        name: dfdl_core::types::QName::with_namespace("urn:one", "v", None),
        var_type: DfdlSimpleType::Int,
        default_value: Some(String::from("1")),
        direction: dfdl_core::expr::variables::VariableDirection::Both,
        external: false,
    });
    s2.push_defined_variable(crate::xsd_ast::DfdlVariableDef {
        name: dfdl_core::types::QName::with_namespace("urn:two", "v", None),
        var_type: DfdlSimpleType::String,
        default_value: Some(String::from("two")),
        direction: dfdl_core::expr::variables::VariableDirection::Both,
        external: false,
    });
    s1.merge(s2).unwrap();
    assert_eq!(s1.defined_variables.len(), 2);

    // P1-17: multi-level prefixLengthType chain + invalid annotation on base simpleType rejected
    let plt_chain_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:plt"
        targetNamespace="urn:plt">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary" alignment="1" lengthUnits="bytes" encoding="US-ASCII"/>
        </xs:appinfo></xs:annotation>
        <xs:simpleType name="LenBase" dfdl:lengthKind="explicit" dfdl:length="2">
            <xs:restriction base="xs:unsignedShort"/>
        </xs:simpleType>
        <xs:simpleType name="LenSub">
            <xs:restriction base="tns:LenBase"/>
        </xs:simpleType>
        <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:LenSub"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(plt_chain_ok).is_ok());

    let plt_chain_assert_err = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:plt"
        targetNamespace="urn:plt">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary" alignment="1" lengthUnits="bytes" encoding="US-ASCII"/>
        </xs:appinfo></xs:annotation>
        <xs:simpleType name="LenBase" dfdl:lengthKind="explicit" dfdl:length="2">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:assert test="{ . gt 0 }"/>
            </xs:appinfo></xs:annotation>
            <xs:restriction base="xs:unsignedShort"/>
        </xs:simpleType>
        <xs:simpleType name="LenSub">
            <xs:restriction base="tns:LenBase"/>
        </xs:simpleType>
        <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:LenSub"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(plt_chain_assert_err).is_err());
}

#[test]
fn test_hir03_imported_define_format_prefix_collision_preserves_provenance() {
    let imported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:p="urn:ns1"
        targetNamespace="urn:fmtlib">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:int" defaultValue="4"/>
            <dfdl:defineFormat name="LenFmt">
                <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"
                             xmlns:p="urn:fmtlib" length="{ $p:v }"/>
            </dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
    </xs:schema>"#;

    let main_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:f="urn:fmtlib"
        xmlns:p="urn:other_ns"
        targetNamespace="urn:main"
        elementFormDefault="qualified">
        <xs:import namespace="urn:fmtlib" schemaLocation="fmtlib.dfdl.xsd"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" alignment="1"
                         alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         lengthUnits="bytes"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string" dfdl:ref="f:LenFmt"/>
    </xs:schema>"#;

    let resolver = |loc: &str| {
        if loc.ends_with("fmtlib.dfdl.xsd") {
            Some(String::from(imported_xsd))
        } else {
            None
        }
    };
    let compiled = SchemaCompiler::new()
        .compile_hir_str_with_resolver_and_root(main_xsd, resolver, Some("root"));
    assert!(compiled.is_ok(), "imported defineFormat prefix collision compile failed: {:?}", compiled.err());
    if let Ok(schema) = compiled {
        if let Some(root) = schema.root_term() {
            let len_ns = root.properties.binding_namespaces("length");
            assert!(
                len_ns.iter().any(|(pfx, uri)| pfx == "p" && uri == "urn:fmtlib"),
                "expected preserved lexical namespace p->urn:fmtlib on length binding, got {len_ns:?}"
            );
        } else {
            assert!(schema.root_term().is_some());
        }
    }
}

#[test]
fn test_sir03_imported_define_format_prefix_collision_runtime_parse() {
    let imported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:p="urn:fmtlib"
        targetNamespace="urn:fmtlib">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:int" defaultValue="3"/>
            <dfdl:defineFormat name="LenFmt">
                <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"
                             xmlns:p="urn:fmtlib" length="{ $p:v }"/>
            </dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
    </xs:schema>"#;

    let main_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:f="urn:fmtlib"
        xmlns:p="urn:other_ns"
        targetNamespace="urn:main"
        elementFormDefault="qualified">
        <xs:import namespace="urn:fmtlib" schemaLocation="fmtlib.dfdl.xsd"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:int" defaultValue="7"/>
            <dfdl:format representation="text" encoding="US-ASCII" alignment="1"
                         alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         lengthUnits="bytes" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string" dfdl:ref="f:LenFmt"/>
    </xs:schema>"#;

    let resolver = |loc: &str| {
        if loc.ends_with("fmtlib.dfdl.xsd") {
            Some(String::from(imported_xsd))
        } else {
            None
        }
    };
    let compiled = SchemaCompiler::new().compile_str_with_resolver_and_root(
        main_xsd,
        resolver,
        Some("root"),
    );
    assert!(compiled.is_ok(), "compile failed: {:?}", compiled.err());
    if let Ok(schema) = compiled {
        let ep_opt = schema.expr_plan(schema.root_element_id());
        assert!(ep_opt.is_some());
        if let Some(ep) = ep_opt {
            assert!(ep.length_expr.is_some());
            if let Some(len_eid) = ep.length_expr {
                let entry = schema.expr_entry(len_eid);
                assert!(entry.is_some());
                assert!(entry.and_then(|e| e.ns_env.as_ref()).is_some());
            }
        }
        let src = dfdl_core::io::SliceByteSource::new(b"abc");
        let mut reader = dfdl_core::io::BitReader::new(
            src,
            dfdl_core::io::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::ByteOrder::BigEndian,
        );
        let mut parser = dfdl_core::kernel::ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document();
        assert!(doc.is_ok(), "parse failed: {:?}", doc.err());
        if let Ok(doc) = doc {
            let parsed_str = doc.root.as_ref().and_then(|r| match r.state {
                dfdl_core::infoset::ElementState::Value(dfdl_core::infoset::DfdlValue::String(
                    ref s,
                )) => Some(s.as_str()),
                _ => None,
            });
            assert_eq!(
                parsed_str,
                Some("abc"),
                "imported $p:v (=3) must be evaluated in fmtlib's lexical namespace, not main's $p:v (=7)"
            );
        }
    }
}

#[test]
fn test_sir04_shared_group_multi_context_permutation_invariance() {
    // 1. Past-root navigation present only in the shallow context must fail in BOTH orders.
    let make_past_root_xsd = |shallow_first: bool| -> String {
        let body = if shallow_first {
            r#"
            <xs:group ref="tns:SharedG"/>
            <xs:element name="deep">
                <xs:complexType><xs:sequence><xs:group ref="tns:SharedG"/></xs:sequence></xs:complexType>
            </xs:element>"#
        } else {
            r#"
            <xs:element name="deep">
                <xs:complexType><xs:sequence><xs:group ref="tns:SharedG"/></xs:sequence></xs:complexType>
            </xs:element>
            <xs:group ref="tns:SharedG"/>"#
        };
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                xmlns:tns="urn:sir04"
                targetNamespace="urn:sir04">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                                 alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                                 lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"/>
                </xs:appinfo></xs:annotation>
                <xs:group name="SharedG">
                    <xs:sequence>
                        <xs:element name="probe" type="xs:int" dfdl:inputValueCalc="{{ ../../x }}"/>
                    </xs:sequence>
                </xs:group>
                <xs:element name="root">
                    <xs:complexType><xs:sequence>
                        <xs:element name="x" type="xs:int"/>
                        {body}
                    </xs:sequence></xs:complexType>
                </xs:element>
            </xs:schema>"#
        )
    };

    for shallow_first in [true, false] {
        let res = SchemaCompiler::new()
            .compile_str_with_root(&make_past_root_xsd(shallow_first), Some("root"));
        assert!(
            res.is_err(),
            "shallow_first={shallow_first}: past-root path in one shared group context must be rejected regardless of order"
        );
    }

    // 2. Query-style path warning when one shared context has array sibling `x` and another has scalar `x`.
    let make_query_xsd = |scalar_first: bool| -> String {
        let order = if scalar_first {
            r#"
            <xs:element name="scalarWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>
            <xs:element name="arrayWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="parsed"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>"#
        } else {
            r#"
            <xs:element name="arrayWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="parsed"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>
            <xs:element name="scalarWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>"#
        };
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                xmlns:tns="urn:sir04q"
                targetNamespace="urn:sir04q">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                                 alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                                 lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"/>
                </xs:appinfo></xs:annotation>
                <xs:group name="CountG">
                    <xs:sequence>
                        <xs:element name="v" type="xs:int" dfdl:inputValueCalc="{{ ../item }}"/>
                    </xs:sequence>
                </xs:group>
                <xs:element name="root">
                    <xs:complexType><xs:sequence>{order}</xs:sequence></xs:complexType>
                </xs:element>
            </xs:schema>"#
        )
    };

    for scalar_first in [true, false] {
        let res = SchemaCompiler::new()
            .compile_str_with_root(&make_query_xsd(scalar_first), Some("root"));
        assert!(
            res.is_err(),
            "scalar_first={scalar_first}: ambiguous array vs scalar step in shared group must fail in BOTH orders"
        );
        if let Err(err) = res {
            let msg = alloc::format!("{err}");
            assert!(
                msg.contains("ambiguous"),
                "scalar_first={scalar_first}: expected ambiguity SDE, got {msg}"
            );
        }
    }
}




