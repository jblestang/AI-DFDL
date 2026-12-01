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
    <xs:element name="myElem" type="xs:string" minOccurs="1" maxOccurs="5" dfdl:occursCountKind="fixed"/>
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
    let schema = compiler.compile_str(xml);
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
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="elem" type="xs:float" dfdl:textStandardBase="16"/>
    </xs:schema>"#;
    let err = alloc::format!("{}", compiler.compile_str(xml_float_base16).unwrap_err());
    assert!(err.contains("dfdl:textStandardBase=\"16\" is not allowed for xs:float"), "got: {}", err);

    // 2. xs:double with textStandardBase="2" must be rejected
    let xml_double_base2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="elem" type="xs:double" dfdl:textStandardBase="2"/>
    </xs:schema>"#;
    let err2 = alloc::format!("{}", compiler.compile_str(xml_double_base2).unwrap_err());
    assert!(err2.contains("dfdl:textStandardBase=\"2\" is not allowed for xs:double"), "got: {}", err2);

    // 3. xs:decimal with textStandardBase="8" must be rejected
    let xml_decimal_base8 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="elem" type="xs:decimal" dfdl:textStandardBase="8"/>
    </xs:schema>"#;
    let err3 = alloc::format!("{}", compiler.compile_str(xml_decimal_base8).unwrap_err());
    assert!(err3.contains("dfdl:textStandardBase=\"8\" is not allowed for xs:decimal"), "got: {}", err3);

    // 4. xs:integer and xs:nonNegativeInteger with textStandardBase="16" are allowed
    let xml_integer_base16 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="elem" type="xs:integer" dfdl:textStandardBase="16"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_integer_base16).is_ok());

    let xml_non_neg_base2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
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
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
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

