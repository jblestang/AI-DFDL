use super::*;

/// Unit test verifying `dfdl:defineEscapeScheme` definition, reference resolution,
/// and negative schema validation (colon in NCName, missing child escapeScheme).
#[test]
fn test_define_escape_scheme_resolution_and_validation() {
    let compiler = SchemaCompiler::new();

    // 1. Valid top-level defineEscapeScheme resolved via escapeSchemeRef
    let valid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="es1">
            <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters=""/>
        </dfdl:defineEscapeScheme>
        <xs:element name="field" type="xs:string" dfdl:escapeSchemeRef="es1"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(valid_schema).is_ok());

    // 2. defineEscapeScheme missing child escapeScheme tag must be rejected
    let incomplete_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="incomplete"/>
        <xs:element name="field" type="xs:string"/>
    </xs:schema>"#;
    let res = compiler.compile_str(incomplete_schema);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("content of element 'dfdl:defineEscapeScheme' is not complete"), "got: {}", err);

    // 3. defineEscapeScheme with colon in name must be rejected
    let colon_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="foo:bar">
            <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters=""/>
        </dfdl:defineEscapeScheme>
        <xs:element name="field" type="xs:string"/>
    </xs:schema>"#;
    let res2 = compiler.compile_str(colon_schema);
    assert!(res2.is_err());
    let err2 = alloc::format!("{}", res2.unwrap_err());
    assert!(err2.contains("must be an NCName and cannot contain a colon"), "got: {}", err2);
}

/// Unit test verifying that scalar elements inheriting `occursCountKind="expression"`
/// from default format do NOT require `dfdl:occursCount`, per DFDL §16.1.
#[test]
fn test_scalar_element_inheriting_occurs_count_kind_expression_accepted() {
    let compiler = SchemaCompiler::new();

    // 1. Scalar element inherits occursCountKind="expression" without dfdl:occursCount
    let scalar_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" occursCountKind="expression"/>
        <xs:element name="scalarElem" type="xs:int"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(scalar_schema).is_ok());

    // 2. Array element with occursCountKind="expression" must require dfdl:occursCount
    let array_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" occursCountKind="expression"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arrElem" type="xs:int" minOccurs="1" maxOccurs="unbounded"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(array_schema);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("requires dfdl:occursCount to be defined"), "got: {}", err);
}

/// Unit test verifying hidden group validation recurses into complex child elements
/// and accepts leaf elements defining `outputValueCalc` or default values.
#[test]
fn test_hidden_group_complex_elements_with_ovc() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="complexLeaf">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="val" type="xs:int" dfdl:outputValueCalc="{ 42 }"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence dfdl:hiddenGroupRef="hg"/>
                    <xs:element name="data" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Unit test verifying choice branches can specify both discrete `choiceBranchKey`
/// and continuous `choiceBranchKeyRanges` simultaneously on the same branch.
#[test]
fn test_choice_branch_both_key_and_ranges() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="tag" type="xs:int"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                        <xs:element name="b1" type="xs:string" dfdl:choiceBranchKey="0" dfdlx:choiceBranchKeyRanges="10 20"/>
                        <xs:element name="b2" type="xs:string" dfdl:choiceBranchKey="1" dfdlx:choiceBranchKeyRanges="30 40"/>
                    </xs:choice>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Unit test verifying `textStandardExponentRep=""` is accepted as an explicit empty exponent rep.
#[test]
fn test_empty_text_standard_exponent_rep_allowed() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardExponentRep="" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
        <xs:element name="f" type="xs:float"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Unit test verifying that an `<xs:element>` declaration without either a `name`
/// or a `ref` attribute is rejected with a Schema Definition Error.
#[test]
fn test_element_missing_name_and_ref_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element type="xs:int"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("'name'"));
}

/// Unit test verifying that an `<xs:complexType>` with no sequence, choice, or group
/// child is rejected with a Schema Definition Error (DFDL §14).
#[test]
fn test_complex_type_without_model_group_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="emptyComplex">
            <xs:complexType>
                <xs:annotation><xs:documentation>No model group</xs:documentation></xs:annotation>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("A complex type must have exactly one model-group"));
}

/// Unit test verifying that an unordered sequence without members is rejected
/// as a Schema Definition Error (DFDL §14.3).
#[test]
fn test_unordered_sequence_empty_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="emptyUnordered">
            <xs:complexType>
                <xs:sequence dfdl:sequenceKind="unordered" dfdl:separator=","/>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Unordered sequences must not be empty"));
}

/// Unit test verifying that duplicate element branch names in a choice are
/// rejected under Unique Particle Attribution (UPA) rules (DFDL §15).
#[test]
fn test_choice_duplicate_branch_names_upa_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="upaRoot">
            <xs:complexType>
                <xs:choice>
                    <xs:element name="dup" type="xs:string"/>
                    <xs:element name="dup" type="xs:string"/>
                </xs:choice>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Unique Particle Attribution"));
}

/// Unit test verifying that numeric elements with binary representation and
/// delimited lengthKind are rejected (DFDL-12-160R).
#[test]
fn test_binary_delimited_numeric_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes"/>
        <xs:element name="binInt" type="xs:int" dfdl:representation="binary" dfdl:lengthKind="delimited"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Binary data elements cannot have lengthKind='delimited'"));
}

/// Unit test verifying that calendar elements with text representation cannot
/// use lengthKind="implicit" (DFDL-12-067R).
#[test]
fn test_calendar_text_implicit_length_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes"/>
        <xs:element name="calTime" type="xs:time" dfdl:representation="text" dfdl:lengthKind="implicit"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("cannot have lengthKind='implicit'"));
}

/// Unit test verifying that string elements with lengthKind="implicit" must
/// specify both minLength and maxLength facets and they must be equal (DFDL-5-063R).
#[test]
fn test_string_implicit_length_without_facets_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text"/>
        <xs:element name="strImp" type="xs:string" dfdl:lengthKind="implicit"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("both minLength and maxLength facets must be specified"));
}

/// Unit test verifying that lengthKind="endOfParent" is rejected as unsupported.
#[test]
fn test_end_of_parent_length_kind_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text"/>
        <xs:element name="eop" type="xs:string" dfdl:lengthKind="endOfParent"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("lengthKind='endOfParent' is not implemented"));
}

/// Unit test verifying that dfdlx:objectKind="bytes" requires explicit or prefixed lengthKind.
#[test]
fn test_bytes_object_kind_non_explicit_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="binary"/>
        <xs:element name="blobElem" type="xs:hexBinary" dfdlx:objectKind="bytes" dfdl:lengthKind="delimited"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("objectKind='bytes' must have dfdl:lengthKind='explicit'"));
}

/// Unit test verifying that dfdl:terminator on a delimited element cannot contain %ES;.
#[test]
fn test_delimited_terminator_containing_es_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text"/>
        <xs:element name="termElem" type="xs:string" dfdl:lengthKind="delimited" dfdl:terminator="%ES;"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("dfdl:terminator cannot contain own %ES; when lengthKind='delimited'"));
}

/// Unit test verifying that textNumberPattern with virtual decimal 'V' is forbidden on integer types.
#[test]
fn test_zoned_virtual_decimal_on_integer_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited" textNumberRep="zoned"/>
        <xs:element name="byteElem" type="xs:byte" dfdl:textNumberPattern="+99V99"/>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("virtual decimal point 'V' is only valid for types xs:decimal, xs:float, xs:double"));
}

/// Unit test verifying that dfdl:occursCount referencing parent complex element '..' is rejected.
#[test]
fn test_occurs_count_expression_parent_complex_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="expression" dfdl:occursCount="{ .. }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("cannot be converted to xs:unsignedLong"));
}

/// Unit test verifying that dfdl:occursCount with downward relative path is rejected.
#[test]
fn test_occurs_count_expression_non_upward_relative_path_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="expression" dfdl:occursCount="{ down/step }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be absolute or begin with an upward step"));
}

/// Unit test verifying that occursCountKind='implicit' with unbounded maxOccurs cannot precede required elements in a positional separated sequence (DFDL §14.2.2 & §16.1.2).
#[test]
fn test_occurs_count_kind_implicit_unbounded_not_last_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorSuppressionPolicy="trailingEmpty">
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="implicit"/>
                    <xs:element name="required" type="xs:int" minOccurs="1"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("occursCountKind='implicit' with unbounded maxOccurs only allowed for last element"));
}

/// Unit test verifying that an unseparated sequence with unbounded occursCountKind='implicit'
/// before a required element is allowed (not a positional sequence).
#[test]
fn test_occurs_count_kind_implicit_unbounded_unseparated_allowed() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="implicit" dfdl:terminator=";"/>
                    <xs:element name="required" type="xs:int" minOccurs="1" dfdl:terminator="."/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Unit tests for separator/delimiter encoding compatibility checking on text delimited sequences.
#[test]
fn test_separator_delimiter_encoding_compatibility() {
    let compiler = SchemaCompiler::new();
    // Last scalar UTF-8 element in an infix ISO-8859-1 separated sequence is NOT terminated by the separator.
    let ok_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited" encoding="ISO-8859-1"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
                    <xs:element name="head" type="xs:string"/>
                    <xs:element name="msg" type="xs:string" dfdl:encoding="UTF-8"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(ok_xml).is_ok());

    // Non-last delimited simple element with mismatched encoding against infix separator IS rejected.
    let bad_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited" encoding="UTF-16BE"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
                    <xs:element name="first" type="xs:string" dfdl:encoding="UTF-8"/>
                    <xs:element name="second" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let err = compiler.compile_str(bad_xml).unwrap_err();
    assert!(alloc::format!("{}", err).contains("encoding of separator does not match element encoding"));
}

/// Unit test verifying that inputValueCalc with type mismatch requires manual cast (DFDL §17).
#[test]
fn test_input_value_calc_type_mismatch_rejected() {
    let compiler = SchemaCompiler::new();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="intElem" type="xs:int" dfdl:inputValueCalc="{ 2.5 }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be manually cast to Int"));
}

/// Unit test verifying that integer literal in inputValueCalc to xs:string is allowed
/// by default and rejected only when allowExpressionResultCoercion is false.
#[test]
fn test_input_value_calc_coercion_to_string() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="case-1" type="xs:string" dfdl:inputValueCalc="{1}"/>
    </xs:schema>"#;

    // 1. By default, allowExpressionResultCoercion is true -> compilation succeeds.
    let compiler_default = SchemaCompiler::new();
    assert!(compiler_default.compile_str(schema_xml).is_ok());

    // 2. When allowExpressionResultCoercion is false -> compilation fails with SDE.
    let compiler_strict = SchemaCompiler::new().with_allow_expression_result_coercion(false);
    let res_strict = compiler_strict.compile_str(schema_xml);
    assert!(res_strict.is_err());
    let err = alloc::format!("{}", res_strict.unwrap_err());
    assert!(err.contains("Expression result type Int must be manually cast to String"));

    // 3. In-schema daf:allowExpressionResultCoercion="false" disables coercion even with default compiler.
    let schema_schema_strict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:daf="urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"
            daf:allowExpressionResultCoercion="false"/>
        <xs:element name="case-1" type="xs:string" dfdl:inputValueCalc="{1}"/>
    </xs:schema>"#;
    let res_schema_strict = compiler_default.compile_str(schema_schema_strict);
    assert!(res_schema_strict.is_err());
    let err_schema_strict = alloc::format!("{}", res_schema_strict.unwrap_err());
    assert!(err_schema_strict.contains("Expression result type Int must be manually cast to String"));

    // 4. In-schema daf:allowExpressionResultCoercion="true" succeeds.
    let schema_schema_lenient = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:daf="urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"
            daf:allowExpressionResultCoercion="true"/>
        <xs:element name="case-1" type="xs:string" dfdl:inputValueCalc="{1}"/>
    </xs:schema>"#;
    assert!(compiler_default.compile_str(schema_schema_lenient).is_ok());
}


/// Wraps global declarations and an annotated root group in a minimal DFDL schema and compiles it.
fn compile_var_schema(globals: &str, annotation: &str, component: &str) -> Result<(), String> {
    let xml = alloc::format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        {globals}
        <xs:element name="root">
          <xs:complexType>
            <xs:{component}>
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">{annotation}</xs:appinfo></xs:annotation>
              <xs:element name="a" type="xs:string"/>
            </xs:{component}>
          </xs:complexType>
        </xs:element>
    </xs:schema>"#
    );
    SchemaCompiler::new()
        .compile_str(&xml)
        .map(|_| ())
        .map_err(|e| alloc::format!("{}", e))
}

/// DFDL §7.2: a defineVariable default may not be given as both attribute and body.
#[test]
fn test_define_variable_default_attr_and_body_rejected() {
    let g = r#"<dfdl:defineVariable name="v" type="xs:string" defaultValue="x">y</dfdl:defineVariable>"#;
    let err = compile_var_schema(g, "", "sequence").unwrap_err();
    assert!(err.contains("supplied both as attribute and element value"));
    let ok = r#"<dfdl:defineVariable name="v" type="xs:string">y</dfdl:defineVariable>"#;
    assert!(compile_var_schema(ok, "", "sequence").is_ok());
}

/// DFDL §7.7: setVariable value may not be both attribute and body, and refs must be distinct.
#[test]
fn test_set_variable_value_and_distinctness() {
    let g = r#"<dfdl:defineVariable name="v" type="xs:string"/>"#;
    let both = r#"<dfdl:setVariable ref="v" value="1">2</dfdl:setVariable>"#;
    assert!(compile_var_schema(g, both, "sequence")
        .unwrap_err()
        .contains("Cannot have both a value attribute and an element value"));
    let dup = r#"<dfdl:setVariable ref="v" value="1"/><dfdl:setVariable ref="v" value="2"/>"#;
    assert!(compile_var_schema(g, dup, "sequence")
        .unwrap_err()
        .contains("must be distinct at the same location"));
    let one = r#"<dfdl:setVariable ref="v" value="1"/>"#;
    assert!(compile_var_schema(g, one, "sequence").is_ok());
}

/// DFDL §7.4: newVariableInstance refs are distinct and not allowed on elements.
#[test]
fn test_new_variable_instance_distinct_and_placement() {
    let g = r#"<dfdl:defineVariable name="v" type="xs:string"/>"#;
    let dup = r#"<dfdl:newVariableInstance ref="v"/><dfdl:newVariableInstance ref="v"/>"#;
    assert!(compile_var_schema(g, dup, "sequence")
        .unwrap_err()
        .contains("must all be distinct"));
    let one = r#"<dfdl:newVariableInstance ref="v" defaultValue="7"/>"#;
    assert!(compile_var_schema(g, one, "sequence").is_ok());
}

/// Compiles a root sequence with the given separator whose child uses an escape scheme built from the given attributes.
fn compile_escape_schema(scheme_attrs: &str, sep: &str) -> Result<(), String> {
    let xml = alloc::format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="es"><dfdl:escapeScheme {scheme_attrs}/></dfdl:defineEscapeScheme>
        <xs:element name="root"><xs:complexType>
          <xs:sequence dfdl:separator="{sep}">
            <xs:element name="a" type="xs:string" dfdl:escapeSchemeRef="es"/>
          </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#
    );
    SchemaCompiler::new()
        .compile_str(&xml)
        .map(|_| ())
        .map_err(|e| alloc::format!("{}", e))
}

/// DFDL §13.2.1: separator may not begin with escapeCharacter or escapeEscapeCharacter.
#[test]
fn test_escape_character_conflicts_with_separator() {
    let ec = r##"escapeKind="escapeCharacter" escapeCharacter="#" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded""##;
    assert!(compile_escape_schema(ec, "#").unwrap_err().contains("may not begin with"));
    assert!(compile_escape_schema(ec, ",").is_ok());
    let ee = r#"escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="$" extraEscapedCharacters="" generateEscapeBlock="whenNeeded""#;
    assert!(compile_escape_schema(ee, "$;").unwrap_err().contains("escapeEscapeCharacter"));
    // escapeBlock schemes only conflict through escapeEscapeCharacter.
    let blk = r#"escapeKind="escapeBlock" escapeBlockStart="/*" escapeBlockEnd="*/" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded""#;
    assert!(compile_escape_schema(blk, "#").is_ok());
}

/// DFDL §13.2.1: extraEscapedCharacters items are single characters; byte/class entities rejected.
#[test]
fn test_extra_escaped_characters_validation() {
    let mk = |v: &str| {
        alloc::format!(
            r#"escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="\" extraEscapedCharacters="{v}" generateEscapeBlock="whenNeeded""#
        )
    };
    assert!(compile_escape_schema(&mk("A BB C"), ",").unwrap_err().contains("exactly 1 character"));
    assert!(compile_escape_schema(&mk("%#r0A; ,"), ",").unwrap_err().contains("Byte Entity"));
    assert!(compile_escape_schema(&mk("%#WSP*; ,"), ",").unwrap_err().contains("Invalid DFDL Entity"));
    assert!(compile_escape_schema(&mk("%SP; %#126; %#x21; , | ;"), ".").is_ok());
}

/// DFDL-12-039R: an element declaring lengthKind='explicit' without dfdl:length is an SDE,
/// while an inherited default-format lengthKind is not checked on the element.
#[test]
fn test_explicit_length_kind_requires_length() {
    let mk = |attrs: &str| {
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
            <xs:element name="a" type="xs:string" {attrs}/>
        </xs:schema>"#
        )
    };
    let err = SchemaCompiler::new()
        .compile_str(&mk(r#"dfdl:lengthKind="explicit""#))
        .unwrap_err();
    assert!(alloc::format!("{}", err).contains("Property length is not defined"));
    assert!(SchemaCompiler::new()
        .compile_str(&mk(r#"dfdl:lengthKind="explicit" dfdl:length="3""#))
        .is_ok());
    assert!(SchemaCompiler::new().compile_str(&mk("")).is_ok());
}

/// DFDL §12.3 Table 23: lengthKind='delimited' is allowed for packed, bcd, and ibm4690Packed
/// binary numbers, but disallowed for standard binary representation.
#[test]
fn test_binary_delimited_representation_rules() {
    let mk = |type_name: &str, num_rep: &str| {
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="binary" lengthKind="delimited" initiator="" terminator=";" binaryPackedSignCodes="C D F C"/>
            <xs:element name="a" type="{type_name}" dfdl:binaryNumberRep="{num_rep}"/>
        </xs:schema>"#
        )
    };
    // Packed and IBM4690Packed are allowed with lengthKind="delimited" on xs:int
    assert!(SchemaCompiler::new().compile_str(&mk("xs:int", "packed")).is_ok());
    assert!(SchemaCompiler::new().compile_str(&mk("xs:int", "ibm4690Packed")).is_ok());

    // BCD is allowed with lengthKind="delimited" on unsigned types or decimal
    assert!(SchemaCompiler::new().compile_str(&mk("xs:unsignedInt", "bcd")).is_ok());

    // Standard binary representation is disallowed
    let err = SchemaCompiler::new().compile_str(&mk("xs:int", "binary")).unwrap_err();
    assert!(alloc::format!("{}", err).contains("Binary data elements cannot have lengthKind='delimited'"));
}

/// DFDL §14.4.1: A hidden choice is valid if at least one branch can legally produce output
/// without requiring infoset events (e.g. branch with outputValueCalc), while a hidden choice
/// where no branch can produce output without infoset is rejected.
#[test]
fn test_hidden_choice_validation() {
    let valid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:group name="c1">
            <xs:choice>
                <xs:element name="x" type="xs:string" default="hello"/>
                <xs:element name="y" type="xs:string" dfdl:outputValueCalc="{ 'world' }"/>
            </xs:choice>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence dfdl:hiddenGroupRef="c1"/>
                    <xs:element name="body" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(valid_schema).is_ok());

    let invalid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:group name="c2">
            <xs:choice>
                <xs:element name="x" type="xs:string"/>
                <xs:element name="y" type="xs:string"/>
            </xs:choice>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence dfdl:hiddenGroupRef="c2"/>
                    <xs:element name="body" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let err = SchemaCompiler::new().compile_str(invalid_schema).unwrap_err();
    assert!(alloc::format!("{}", err).contains("hidden choice"));
}

/// Verifies that schemas with identical escapeScheme local names under different namespaces
/// are cleanly distinguished and resolved via QName prefix bindings.
#[test]
fn test_multi_namespace_escape_scheme_qname_resolution() {
    // Defines an imported schema with target namespace http://example.com/ns1
    // containing an escapeScheme named 'esc' using escapeCharacter '\'.
    let schema_ns1 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="http://example.com/ns1">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="esc">
                    <dfdl:escapeScheme escapeCharacter="\" escapeKind="escapeCharacter"
                        escapeEscapeCharacter="\" extraEscapedCharacters="?" generateEscapeBlock="whenNeeded"/>
                </dfdl:defineEscapeScheme>
            </xs:appinfo>
        </xs:annotation>
    </xs:schema>"#;

    // Defines the primary schema with target namespace http://example.com/ns2
    // importing ns1 and defining its own escapeScheme named 'esc' using escapeCharacter '/'.
    let schema_ns2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:ns1="http://example.com/ns1"
        xmlns:ns2="http://example.com/ns2"
        targetNamespace="http://example.com/ns2">
        <xs:import namespace="http://example.com/ns1" schemaLocation="schema_ns1.xsd"/>
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="esc">
                    <dfdl:escapeScheme escapeCharacter="/" escapeKind="escapeCharacter"
                        escapeEscapeCharacter="/" extraEscapedCharacters="?" generateEscapeBlock="whenNeeded"/>
                </dfdl:defineEscapeScheme>
            </xs:appinfo>
        </xs:annotation>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="item" type="xs:string" dfdl:representation="text"
                        dfdl:lengthKind="delimited" dfdl:escapeSchemeRef="ns2:esc"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;

    // Provide resolver returning schema_ns1 for imported schemaLocation
    let compiler = SchemaCompiler::new();
    let resolver = |loc: &str| -> Option<String> {
        if loc == "schema_ns1.xsd" {
            Some(String::from(schema_ns1))
        } else {
            None
        }
    };

    // Both escapeSchemes must co-exist without "More than one definition" error
    let res = compiler.compile_str_with_resolver(schema_ns2, resolver);
    assert!(res.is_ok(), "Expected compilation to succeed: {:?}", res.err());
}

/// Verifies that top-level `<xs:element ref="..."/>` references an imported definition
/// without triggering a duplicate definition error.
#[test]
fn test_top_level_element_ref_deduplication() {
    // Imported schema defining global element 'base'
    let schema_a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="http://example.com/a">
        <xs:element name="base" type="xs:string" dfdl:representation="text" dfdl:lengthKind="delimited"/>
    </xs:schema>"#;

    // Primary schema importing schema_a and exposing <xs:element ref="a:base"/> at the top level
    let schema_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:a="http://example.com/a"
        targetNamespace="http://example.com/base">
        <xs:import namespace="http://example.com/a" schemaLocation="schema_a.xsd"/>
        <xs:element ref="a:base"/>
    </xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let resolver = |loc: &str| -> Option<String> {
        if loc == "schema_a.xsd" {
            Some(String::from(schema_a))
        } else {
            None
        }
    };

    let res = compiler.compile_str_with_resolver(schema_base, resolver);
    assert!(res.is_ok(), "Expected compilation to succeed: {:?}", res.err());
}

/// Verifies that annotation syntax errors on individual components are recorded
/// and only raised when compiling the erroneous component, allowing valid sibling
/// components in the same schema document to compile and parse successfully.
#[test]
fn test_scoped_component_annotation_error_raised_on_compile() {
    // Schema containing both a valid element and an invalid element with misplaced dfdl:property
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="validElem" type="xs:int">
            <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:element lengthKind="delimited" textNumberRep="standard"/>
                </xs:appinfo>
            </xs:annotation>
        </xs:element>
        <xs:element name="invalidElem" type="xs:int">
            <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:property name="representation">text</dfdl:property>
                </xs:appinfo>
            </xs:annotation>
        </xs:element>
    </xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let dummy_resolver = |_: &str| -> Option<String> { None };

    // Compiling the schema with root="validElem" must succeed
    let compiled_valid = compiler.compile_str_with_resolver_and_root(schema, dummy_resolver, Some("validElem"));
    assert!(compiled_valid.is_ok(), "Expected validElem compilation to succeed");

    // Compiling the schema with root="invalidElem" must fail with the expected SDE
    let compiled_invalid = compiler.compile_str_with_resolver_and_root(schema, dummy_resolver, Some("invalidElem"));
    assert!(compiled_invalid.is_err(), "Expected invalidElem compilation to fail");
    let err_msg = alloc::format!("{}", compiled_invalid.unwrap_err());
    assert!(
        err_msg.contains("The dfdl:property annotation element is not allowed directly under xs:appinfo"),
        "Unexpected error message: {}",
        err_msg
    );
}

#[test]
fn test_debug_property_scoping_s3() {
    let s3 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="http://example.com"
        targetNamespace="http://example.com">
    <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
    <dfdl:format ref="tns:GeneralFormat" initiator=""
      terminator="" encoding="utf-8" binaryNumberRep="binary"
      initiatedContent="no" />

    <xs:element name="a">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:element representation="binary" />
        </xs:appinfo>
      </xs:annotation>
      <xs:simpleType>
        <xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:simpleType byteOrder="bigEndian" />
          </xs:appinfo>
        </xs:annotation>
        <xs:restriction base="xs:int" />
      </xs:simpleType>
    </xs:element>

    <xs:element name="aa" type="tns:c">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:element representation="binary" />
        </xs:appinfo>
      </xs:annotation>
    </xs:element>

    <xs:simpleType name="c">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:simpleType byteOrder="bigEndian" />
        </xs:appinfo>
      </xs:annotation>
      <xs:restriction base="xs:int" />
    </xs:simpleType>

    <xs:element name="aaa" dfdl:lengthKind="implicit">
      <xs:complexType>
        <xs:sequence dfdl:separator="">
          <xs:element ref="tns:aa" dfdl:occursCountKind="fixed"
            minOccurs="3" maxOccurs="3" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>
  </xs:schema>"#;

    let resolver = |loc: &str| -> Option<String> {
        crate::resolver::resolve_builtin_schema(loc).map(String::from)
    };

    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str_with_resolver_and_root(s3, resolver, Some("aaa"));
    assert!(res.is_ok(), "Expected s3 compilation to succeed: {:?}", res.err());
}

#[test]
fn test_element_ref_cannot_have_name_and_type() {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="invalidElem" type="xs:string" ref="targetElem" />
      </xs:sequence>
    </xs:complexType>
  </xs:element>
  <xs:element name="targetElem" type="xs:string" />
</xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(schema);
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    let msg = err.message.as_str();
    assert!(msg.contains("cannot appear"));
    assert!(msg.contains("name"));
    assert!(msg.contains("type"));
}

#[test]
fn test_restriction_unknown_xsd_base_type() {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:simpleType name="badType">
    <xs:restriction base="xs:nonExistent" />
  </xs:simpleType>
  <xs:element name="root" type="badType" />
</xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(schema);
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    let msg = err.message.as_str();
    assert!(msg.contains("Unknown base type"));
    assert!(msg.contains("nonExistent"));
}

#[test]
fn test_empty_escape_scheme_ref_compiles() {
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited" escapeSchemeRef=""/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root" type="xs:string" dfdl:escapeSchemeRef=""/>
</xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(schema);
    assert!(res.is_ok(), "Expected empty escapeSchemeRef to compile: {:?}", res.err());
}

#[test]
fn test_prefixed_and_chameleon_format_ref_resolution() {
    let base_fmt_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="GeneralFormat">
        <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited" emptyElementParsePolicy="treatAsEmpty"/>
      </dfdl:defineFormat>
    </xs:appinfo>
  </xs:annotation>
</xs:schema>"#;

    let main_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:ex="http://example.com"
           targetNamespace="http://example.com">
  <xs:include schemaLocation="base_fmt.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="textual1">
        <dfdl:format ref="ex:GeneralFormat" textStringJustification="left"/>
      </dfdl:defineFormat>
      <dfdl:format ref="ex:textual1"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root" type="xs:string"/>
</xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let resolver = |loc: &str| -> Option<String> {
        if loc == "base_fmt.xsd" {
            Some(String::from(base_fmt_xsd))
        } else {
            None
        }
    };

    let res = compiler.compile_str_with_resolver(main_xsd, resolver);
    assert!(res.is_ok(), "Expected format ref to resolve successfully: {:?}", res.err());
}

/// DFDL §12.3.1 Table 33: If dfdl:representation is 'binary', dfdl:lengthUnits can only be 'bytes' or 'bits'.
#[test]
fn test_binary_representation_with_characters_length_units_rejected() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="characters" length="4"/>
        <xs:element name="root" type="xs:int"/>
    </xs:schema>"#;
    let res = SchemaCompiler::new().compile_str(xml);
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert!(
        alloc::format!("{:?}", err).contains("cannot be 'characters' when dfdl:representation is 'binary'"),
        "Unexpected error: {:?}",
        err
    );
}

/// DFDL §12.3.4: Nested prefixLengthType with depth > 1 is rejected at compile time.
#[test]
fn test_nested_prefixed_depth_validation() {
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:ex="http://example.com" targetNamespace="http://example.com">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="utf-8"/>
        <xs:simpleType name="nest3" dfdl:lengthKind="explicit" dfdl:length="2">
            <xs:restriction base="xs:integer"/>
        </xs:simpleType>
        <xs:simpleType name="nest2" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:nest3">
            <xs:restriction base="xs:integer"/>
        </xs:simpleType>
        <xs:simpleType name="nest1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:nest2">
            <xs:restriction base="xs:integer"/>
        </xs:simpleType>
        <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:nest1"/>
    </xs:schema>"#;
    let res = SchemaCompiler::new().compile_str(xml);
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert!(
        alloc::format!("{:?}", err).contains("Nested dfdl:lengthKind")
            && alloc::format!("{:?}", err).contains("not supported"),
        "Unexpected error: {:?}",
        err
    );
}

#[test]
fn test_is_known_layer_validation() {
    dfdl_layers::init();
    use super::lower::is_known_layer;

    // Standard Daffodil extension layers.
    assert!(is_known_layer("fourByteSwap"));
    assert!(is_known_layer("twoByteSwap"));
    assert!(is_known_layer("byteSwap"));
    assert!(is_known_layer("gzip"));
    assert!(is_known_layer("base64_MIME"));
    assert!(is_known_layer("lineFolded_IMF"));
    assert!(is_known_layer("aisPayloadArmoring"));
    assert!(is_known_layer("ais:aisPayloadArmor"));
    assert!(is_known_layer("IPv4Checksum"));
    assert!(is_known_layer("checkDigit"));
    assert!(is_known_layer("bm:boundaryMark"));

    // Test suite layers.
    assert!(is_known_layer("tl:stlBombOutLayer"));
    assert!(is_known_layer("tl:stlOk1"));
    assert!(is_known_layer("tl:stlOk2"));
    assert!(is_known_layer("tl:stlOk3"));
    assert!(is_known_layer("tl:stlOk4"));
    assert!(is_known_layer("tl:allTypesLayer"));

    // Unknown or invalid layers must be rejected.
    assert!(!is_known_layer("stlBadNotInMETAINFServices"));
    assert!(!is_known_layer("nonExistentCustomLayer"));
    assert!(!is_known_layer(""));
}

#[test]
fn test_nested_chameleon_includes_with_multiple_namespaces() {
    let chameleon_base = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="BaseFmt">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="utf-8"/>
      </dfdl:defineFormat>
    </xs:appinfo>
  </xs:annotation>
</xs:schema>"#;

    let chameleon_mid = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:include schemaLocation="base.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="MidFmt">
        <dfdl:format ref="BaseFmt" lengthKind="delimited"/>
      </dfdl:defineFormat>
    </xs:appinfo>
  </xs:annotation>
</xs:schema>"#;

    let schema_a = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:nsA="http://nsA.com"
           targetNamespace="http://nsA.com">
  <xs:include schemaLocation="mid.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format ref="nsA:MidFmt"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="rootA" type="xs:string"/>
</xs:schema>"#;

    let schema_b = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:nsB="http://nsB.com"
           targetNamespace="http://nsB.com">
  <xs:include schemaLocation="mid.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format ref="nsB:MidFmt"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="rootB" type="xs:string"/>
</xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let mut resolver = |loc: &str| -> Option<String> {
        match loc {
            "base.xsd" => Some(alloc::string::String::from(chameleon_base)),
            "mid.xsd" => Some(alloc::string::String::from(chameleon_mid)),
            _ => None,
        }
    };

    // First, compile schema A into namespace nsA.
    let compiled_a = compiler.compile_str_with_resolver(schema_a, &mut resolver);
    assert!(compiled_a.is_ok(), "Schema A compilation failed: {:?}", compiled_a.err());

    // Next, compile schema B into namespace nsB. Chameleon base and mid must be re-included
    // cleanly into nsB without collision or missing BaseFmt.
    let compiled_b = compiler.compile_str_with_resolver(schema_b, &mut resolver);
    assert!(compiled_b.is_ok(), "Schema B compilation failed: {:?}", compiled_b.err());
}

/// Verifies SchemaCompiler builder methods and tunable configuration.
#[test]
fn test_schema_compiler_tunables_and_builder_methods() {
    let limits = XmlReaderLimits {
        max_depth: 32,
        max_attributes: 50,
        max_token_length: 4096,
        max_entity_expansion_bytes: 16384,
        strict_namespaces: true,
    };
    let compiler = SchemaCompiler::with_limits(limits)
        .with_escalate_warnings(true)
        .with_unqualified_path_step_policy(UnqualifiedPathStepPolicy::PreferDefaultNamespace)
        .with_max_hex_binary_length_in_bytes(Some(256))
        .with_invalid_restriction_policy(InvalidRestrictionPolicy::Error);

    assert!(compiler.escalate_warnings);
    assert!(compiler.unqualified_path_step_policy_explicit);
    assert_eq!(compiler.unqualified_path_step_policy, UnqualifiedPathStepPolicy::PreferDefaultNamespace);
    assert_eq!(compiler.max_hex_binary_length_in_bytes, Some(256));
    assert_eq!(compiler.invalid_restriction_policy, InvalidRestrictionPolicy::Error);
    assert_eq!(compiler.limits.max_depth, 32);

    // Explicit NoNamespace must not be overridden by targetNamespace during lowering.
    let explicit_no_ns_compiler = SchemaCompiler::new()
        .with_unqualified_path_step_policy(UnqualifiedPathStepPolicy::NoNamespace);
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   targetNamespace="urn:test:ns"
                   xmlns:tns="urn:test:ns">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let compiled = explicit_no_ns_compiler.compile_str(schema_xml).unwrap();
    assert_eq!(compiled.unqualified_path_step_policy(), UnqualifiedPathStepPolicy::NoNamespace);
}

#[test]
fn test_define_variable_unescapes_leading_double_brace() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v1" type="xs:string" defaultValue="{{"/>
            <dfdl:defineVariable name="v2" type="xs:string" defaultValue="{{}"/>
        </xs:appinfo></xs:annotation>
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_hir_str(schema_xml).unwrap();
    assert_eq!(
        compiled.variable_map().get_variable("v1"),
        Some(&dfdl_core::infoset::DfdlValue::String(String::from("{")))
    );
    assert_eq!(
        compiled.variable_map().get_variable("v2"),
        Some(&dfdl_core::infoset::DfdlValue::String(String::from("{}")))
    );
}

#[test]
fn test_top_level_dfdl_format_parses_child_property_elements() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited">
            <dfdl:property name="separator"> { fn:concat("1", "2") } </dfdl:property>
        </dfdl:format>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="e" type="xs:int" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_hir_str(schema_xml).unwrap();
    let root_term = compiled.get_term(compiled.root_element_id()).unwrap();
    let seq_id = match &root_term.kind {
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(id) => Some(id),
            _ => None,
        },
        _ => None,
    };
    let seq_term = compiled.get_term(seq_id.unwrap()).unwrap();
    assert!(
        matches!(seq_term.properties.separator_prop, Some(DfdlProp::Expression(_))),
        "expected compiled expression separator_prop, got {:?}",
        seq_term.properties.separator_prop
    );
}

#[test]
fn test_deeply_nested_complex_lowering_above_32_levels() {
    let mut xml = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="binary" binaryNumberRep="binary" lengthUnits="bytes" lengthKind="explicit" length="1"/>"#,
    );
    for i in 0..20 {
        xml.push_str(&alloc::format!(r#"<xs:element name="n{}"><xs:complexType><xs:sequence>"#, i));
    }
    xml.push_str(r#"<xs:element name="leaf" type="xs:int"/>"#);
    for _ in 0..20 {
        xml.push_str("</xs:sequence></xs:complexType></xs:element>");
    }
    xml.push_str("</xs:schema>");

    let compiled = SchemaCompiler::new().compile_hir_str(&xml).unwrap();
    let mut cur_id = compiled.root_element_id();
    for _ in 0..20 {
        let term = compiled.get_term(cur_id).unwrap();
        let seq_id = match &term.kind {
            TermKind::Element(e) => match e.type_ir {
                CompiledType::Complex(id) => Some(id),
                _ => None,
            },
            _ => None,
        }
        .unwrap();
        let seq_term = compiled.get_term(seq_id).unwrap();
        cur_id = match &seq_term.kind {
            TermKind::Sequence(seq) => *seq.members.first().unwrap(),
            _ => cur_id,
        };
    }
    let leaf = compiled.get_term(cur_id).unwrap();
    assert!(matches!(
        leaf.kind,
        TermKind::Element(ref e) if e.type_ir == CompiledType::Simple(DfdlSimpleType::Int)
    ));
}

#[test]
fn test_deferred_hiddengroupref_and_nillable_empty_sequence() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="h" type="xs:int" dfdl:outputValueCalc="{ 1 }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="validRoot" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="%ES;">
            <xs:complexType><xs:sequence/></xs:complexType>
        </xs:element>
        <xs:element name="unusedInvalidSibling">
            <xs:complexType><xs:sequence dfdl:hiddenGroupRef="hg"/></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_str(schema_xml);
    assert!(compiled.is_ok(), "unexpected error: {:?}", compiled.err());
}

#[test]
fn test_schema_warnings_emission_and_suppression() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   attributeFormDefault="unqualified">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="2"/>
        <xs:element name="root" type="xs:int" dfdl:binaryNumberRep="binary"/>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_hir_str(schema_xml).unwrap();
    assert!(compiled.warnings().iter().any(|w| w.contains("attributeFormDefault")));
    assert!(compiled.warnings().iter().any(|w| w.contains("binaryNumberRep") && w.contains("ignored")));

    // Suppressing by ID or "all" drops warnings and prevents escalation.
    let suppressed = SchemaCompiler::new()
        .with_suppressed_warnings(alloc::vec![alloc::string::String::from("all")])
        .with_escalate_warnings(true)
        .compile_str(schema_xml)
        .unwrap();
    assert!(suppressed.warnings().is_empty());
}

#[test]
fn test_facets_contradict_and_duplicate_sequence_member_warnings() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="dup">
                        <xs:simpleType>
                            <xs:restriction base="xs:string">
                                <xs:enumeration value="a"/>
                                <xs:enumeration value="abcd"/>
                                <xs:minLength value="2"/>
                                <xs:maxLength value="3"/>
                            </xs:restriction>
                        </xs:simpleType>
                    </xs:element>
                    <xs:element name="dup" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_hir_str(schema_xml).unwrap();
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|w| w.contains("FacetsContradict") && w.contains("'a'") && w.contains("minLength")),
        "warnings: {:?}",
        compiled.warnings()
    );
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|w| w.contains("FacetsContradict") && w.contains("'abcd'") && w.contains("maxLength")),
        "warnings: {:?}",
        compiled.warnings()
    );
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|w| w.contains("Two or more members") && w.contains("same name") && w.contains("dup")),
        "warnings: {:?}",
        compiled.warnings()
    );
}

#[test]
fn test_group_ref_property_overlap_and_standalone_wsp_star_rejected() {
    let overlap_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:group name="g">
            <xs:sequence dfdl:separator=",">
                <xs:element name="a" type="xs:string"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:group ref="g" dfdl:separator="||"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let err = SchemaCompiler::new().compile_str(overlap_xml).unwrap_err();
    assert!(err.message.as_str().contains("Overlap"), "unexpected: {}", err);

    let wsp_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string" dfdl:terminator="%WSP*;"/>
    </xs:schema>"#;
    let wsp_err = SchemaCompiler::new().compile_str(wsp_xml).unwrap_err();
    assert!(wsp_err.message.as_str().contains("%WSP*;"), "unexpected: {}", wsp_err);
}

/// Ensures an explicit `target_root` that matches no declared global element returns a
/// `SchemaDefinition` error instead of silently falling back to the first top-level element.
#[test]
fn test_missing_explicit_root_returns_schema_definition_error() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="alpha" type="xs:string"/>
        <xs:element name="beta" type="xs:string"/>
    </xs:schema>"#;

    // Unknown explicit root must fail compilation with SchemaDefinition naming the missing root.
    let missing_res = SchemaCompiler::new().compile_str_with_root(schema_xml, Some("gamma"));
    assert!(missing_res.is_err(), "expected missing explicit root error");
    if let Err(err) = missing_res {
        assert_eq!(err.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);
        assert!(
            err.message
                .as_str()
                .contains("No global element found matching root 'gamma'"),
            "unexpected error: {}",
            err
        );
    }

    // Explicit match selects the requested second global element.
    let beta_res = SchemaCompiler::new().compile_hir_str_with_root(schema_xml, Some("beta"));
    assert!(beta_res.is_ok(), "beta should compile: {:?}", beta_res.err());
    if let Ok(compiled_beta) = beta_res {
        let beta_root = compiled_beta.get_term(compiled_beta.root_element_id());
        assert!(matches!(
            beta_root.map(|t| &t.kind),
            Some(dfdl_core::schema::ir::TermKind::Element(el)) if el.name.local_name == "beta"
        ));
    }

    // Default (None) continues to select the first top-level element.
    let default_res = SchemaCompiler::new().compile_hir_str_with_root(schema_xml, None);
    assert!(
        default_res.is_ok(),
        "default root should compile: {:?}",
        default_res.err()
    );
    if let Ok(compiled_default) = default_res {
        let default_root = compiled_default.get_term(compiled_default.root_element_id());
        assert!(matches!(
            default_root.map(|t| &t.kind),
            Some(dfdl_core::schema::ir::TermKind::Element(el)) if el.name.local_name == "alpha"
        ));
    }
}

/// Unit test verifying that occursCountKind='stopValue' requires a non-empty
/// dfdl:occursStopValue (DFDL §16.1.5).
#[test]
fn test_occurs_count_kind_stop_value_requires_non_empty_stop_value() {
    let compiler = SchemaCompiler::new();
    let missing_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="item" type="xs:string" maxOccurs="unbounded"
                                dfdl:occursCountKind="stopValue" dfdl:terminator=","/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let res = compiler.compile_str(missing_xml);
    assert!(res.is_err());
    let err = res.err().map(|e| e.kind);
    assert_eq!(err, Some(dfdl_core::error::DFDLErrorKind::SchemaDefinition));
}

/// Unit test verifying invalid dfdl:useNilForDefault values produce a Schema Definition Error.
#[test]
fn test_use_nil_for_default_invalid_rejected() {
    let compiler = SchemaCompiler::new();
    let bad_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="item" type="xs:string" nillable="true" dfdl:nilValue="-" dfdl:useNilForDefault="maybe"/>
    </xs:schema>"#;
    let res = compiler.compile_str(bad_xml);
    assert!(res.is_err());
    let err = res.err().map(|e| e.kind);
    assert_eq!(err, Some(dfdl_core::error::DFDLErrorKind::SchemaDefinition));
}

#[test]
fn test_p2_schema_validation_hardening() {
    let compiler = SchemaCompiler::new();

    // 1. <dfdl:defineFormat ref="..."/> is invalid (ref must be on child <dfdl:format>).
    let define_fmt_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineFormat name="F1"><dfdl:format representation="text"/></dfdl:defineFormat>
            <dfdl:defineFormat name="F2" ref="F1"><dfdl:format/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(define_fmt_ref).is_err());

    // 2. Duplicate property as attribute + child <dfdl:property> in same <dfdl:format>.
    let dup_fmt_prop = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" separator=",">
                <dfdl:property name="separator">;</dfdl:property>
            </dfdl:format>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(dup_fmt_prop).is_err());

    // 3. xs:hexBinary with lengthKind="delimited" and omitted encoding (defaults to UTF-8 != ISO-8859-1).
    let hex_delim = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" lengthUnits="bytes"/>
        <xs:element name="r" type="xs:hexBinary" dfdl:lengthKind="delimited" dfdl:terminator=";"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(hex_delim).is_err());

    // 4. choiceLengthKind="explicit" without choiceLength on xs:choice.
    let choice_no_len = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="r"><xs:complexType><xs:choice dfdl:choiceLengthKind="explicit">
            <xs:element name="a" type="xs:string"/>
        </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(choice_no_len).is_err());

    // 5. PrefixLengthDescriptor preserves is_signed for user-defined signed simpleType.
    let signed_plt = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bytes"/>
        <xs:simpleType name="myFiveByteSignedInt" dfdl:lengthKind="explicit" dfdl:length="5">
            <xs:restriction base="xs:long"/>
        </xs:simpleType>
        <xs:element name="r" type="xs:string" dfdl:encoding="US-ASCII" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="myFiveByteSignedInt"/>
    </xs:schema>"#;
    let compiled = compiler.compile_hir_str(signed_plt);
    assert!(compiled.is_ok(), "signed custom prefixLengthType failed: {:?}", compiled.err());
    if let Ok(sch) = compiled {
        if let Some(root) = sch.root_term() {
            let is_signed = root.properties.prefix_length_type.as_ref().is_some_and(|d| d.is_signed);
            assert!(is_signed, "expected PrefixLengthDescriptor.is_signed == true for user-defined xs:long subtype");
        }
    }
}

#[test]
fn test_schema_compiler_with_layer_registry_isolation_and_custom_layer() {
    use dfdl_core::error::DFDLResult;
    use dfdl_core::kernel::layer::{Layer, LayerRegistry, LayerUnparseContext};
    use alloc::sync::Arc;
    use alloc::vec::Vec;

    struct CustomLayer;
    impl Layer for CustomLayer {
        fn name(&self) -> &'static str {
            "myCustomLayer"
        }

        fn unparse_transform(
            &self,
            _buffer: &mut Vec<u8>,
            _ctx: &mut LayerUnparseContext<'_>,
        ) -> DFDLResult<()> {
            Ok(())
        }
    }

    let custom_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence dfdlx:layerTransform="myCustomLayer">
        <xs:element name="a" type="xs:string" dfdl:length="2"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let mut reg = LayerRegistry::new();
    reg.register(Arc::new(CustomLayer));

    // Compiles when `myCustomLayer` is supplied via explicit `with_layer_registry`.
    assert!(SchemaCompiler::new()
        .with_layer_registry(&reg)
        .compile_str(custom_schema)
        .is_ok());

    // Fails when an empty explicit `LayerRegistry` is attached.
    let empty_reg = LayerRegistry::new();
    let custom_err = SchemaCompiler::new()
        .with_layer_registry(&empty_reg)
        .compile_str(custom_schema)
        .unwrap_err();
    assert!(
        alloc::format!("{}", custom_err).contains("Unsupported layer transform"),
        "expected unsupported layer error, got: {}",
        custom_err
    );

    // Fails for built-in global layers (`twoByteSwap`) when an empty explicit `LayerRegistry` is used.
    let global_layer_schema = custom_schema.replace("myCustomLayer", "twoByteSwap");
    let iso_err = SchemaCompiler::new()
        .with_layer_registry(&empty_reg)
        .compile_str(&global_layer_schema)
        .unwrap_err();
    assert!(
        alloc::format!("{}", iso_err).contains("Unsupported layer transform"),
        "expected isolated SchemaCompiler to reject un-registered global layer, got: {}",
        iso_err
    );
}



