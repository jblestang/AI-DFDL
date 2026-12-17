use super::*;

/// Verifies simple type facet applicability and validation rules per XSD Part 2 §4.3 and DFDL 1.0.
#[test]
fn test_validate_simple_type_facets_comprehensive() {
    // 1. Pattern restriction on non-string type with policy=Error fails with SchemaDefinition
    let mut props_pat = PropertyStore::new();
    let _ = props_pat.set_property("pattern", "[0-9]+");
    let res_pat_err = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_pat,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    assert!(res_pat_err.is_err());
    assert!(res_pat_err.unwrap_err().message.as_str().contains("Pattern restriction is only allowed on types derived from string"));

    // Pattern restriction allowed on non-string with policy=Validate or Ignore
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_pat,
        "testInt",
        InvalidRestrictionPolicy::Validate,
    ).is_ok());

    // 2. minLength / maxLength invalid for non-string / non-hexBinary types
    let mut props_min = PropertyStore::new();
    let _ = props_min.set_property("minLength", "5");
    let res_min = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_min,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    assert!(res_min.is_err());
    assert!(res_min.unwrap_err().message.as_str().contains("Facet 'minLength' is not valid for type 'Int'"));

    let mut props_max = PropertyStore::new();
    let _ = props_max.set_property("maxLength", "10");
    let res_max = validate_simple_type_facets(
        DfdlSimpleType::Boolean,
        &props_max,
        "testBool",
        InvalidRestrictionPolicy::Error,
    );
    assert!(res_max.is_err());
    assert!(res_max.unwrap_err().message.as_str().contains("Facet 'maxLength' is not valid for type 'Boolean'"));

    // minLength / maxLength valid for String and HexBinary
    assert!(validate_simple_type_facets(
        DfdlSimpleType::String,
        &props_min,
        "testStr",
        InvalidRestrictionPolicy::Error,
    ).is_ok());
    assert!(validate_simple_type_facets(
        DfdlSimpleType::HexBinary,
        &props_max,
        "testHex",
        InvalidRestrictionPolicy::Error,
    ).is_ok());

    // 3. fractionDigits only valid for Decimal
    let mut props_frac = PropertyStore::new();
    let _ = props_frac.set_property("fractionDigits", "2");
    let res_frac = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_frac,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    assert!(res_frac.is_err());
    assert!(res_frac.unwrap_err().message.as_str().contains("Facet 'fractionDigits' is not valid for type 'Int'"));

    assert!(validate_simple_type_facets(
        DfdlSimpleType::Decimal,
        &props_frac,
        "testDec",
        InvalidRestrictionPolicy::Error,
    ).is_ok());

    // 4. totalDigits only valid for Decimal and integer-derived types
    let mut props_tot = PropertyStore::new();
    let _ = props_tot.set_property("totalDigits", "4");
    let res_tot_str = validate_simple_type_facets(
        DfdlSimpleType::String,
        &props_tot,
        "testStr",
        InvalidRestrictionPolicy::Error,
    );
    assert!(res_tot_str.is_err());
    assert!(res_tot_str.unwrap_err().message.as_str().contains("Facet 'totalDigits' is not valid for type 'String'"));

    // totalDigits = 0 must fail
    let mut props_tot_zero = PropertyStore::new();
    let _ = props_tot_zero.set_property("totalDigits", "0");
    let res_tot_zero = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_tot_zero,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    assert!(res_tot_zero.is_err());
    assert!(res_tot_zero.unwrap_err().message.as_str().contains("must be a positive integer greater than 0"));

    // totalDigits = non-integer must fail
    let mut props_tot_bad = PropertyStore::new();
    let _ = props_tot_bad.set_property("totalDigits", "abc");
    let res_tot_bad = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_tot_bad,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    assert!(res_tot_bad.is_err());
    assert!(res_tot_bad.unwrap_err().message.as_str().contains("not a valid positive integer"));
}

/// Verifies RFC 3986 and W3C XML Schema relative and absolute schemaLocation resolution.
#[test]
fn test_resolve_schema_location_edge_cases() {
    // Absolute paths return unchanged
    assert_eq!(
        resolve_schema_location(Some("/base/dir/schema.xsd"), "/abs/path/other.xsd"),
        "/abs/path/other.xsd"
    );

    // URI schemes return unchanged
    assert_eq!(
        resolve_schema_location(Some("/base/dir/schema.xsd"), "http://example.com/other.xsd"),
        "http://example.com/other.xsd"
    );
    assert_eq!(
        resolve_schema_location(Some("/base/dir/schema.xsd"), "urn:dfdl:other"),
        "urn:dfdl:other"
    );

    // None base returns target verbatim
    assert_eq!(
        resolve_schema_location(None, "relative.xsd"),
        "relative.xsd"
    );

    // Base without slash returns target verbatim
    assert_eq!(
        resolve_schema_location(Some("noslash.xsd"), "relative.xsd"),
        "relative.xsd"
    );

    // Normal relative path resolution with absolute base
    assert_eq!(
        resolve_schema_location(Some("/root/sub/schema.xsd"), "other.xsd"),
        "/root/sub/other.xsd"
    );

    // Relative path with parent traversal (..)
    assert_eq!(
        resolve_schema_location(Some("/root/sub/schema.xsd"), "../sibling.xsd"),
        "/root/sibling.xsd"
    );

    // Relative path with current directory (.)
    assert_eq!(
        resolve_schema_location(Some("/root/sub/schema.xsd"), "./nested/other.xsd"),
        "/root/sub/nested/other.xsd"
    );

    // Relative base directory
    assert_eq!(
        resolve_schema_location(Some("root/sub/schema.xsd"), "other.xsd"),
        "root/sub/other.xsd"
    );
}

/// Verifies DFDL-14-007R: A complex type's model group cannot be an empty sequence when delimited.
#[test]
fn test_dfdl_14_007r_empty_sequence_restriction() {
    let schema_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" lengthKind="delimited" encoding="utf-8"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="emptyComplex">
    <xs:complexType>
      <xs:sequence/>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(schema_xml);
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert!(
        err.message.as_str().contains("DFDL-14-007R"),
        "Expected error message mentioning DFDL-14-007R, got: {}",
        err.message.as_str()
    );
}

/// Verifies schema compiler facet boundary validations and compiler configuration options.
#[test]
fn test_facet_validation_and_compiler_configuration_coverage() {
    // 1. Compiler configuration options (lines 346-387)
    let compiler = SchemaCompiler::new()
        .with_check_delimiter_encoding(false)
        .with_require_encoding_error_policy(true)
        .with_max_occurs_bounds(Some(10))
        .with_require_text_bidi(true)
        .with_require_floating(true);
    assert!(compiler.allow_expression_result_coercion());

    // 2. Both minInclusive and minExclusive specified (lines 204-211)
    let schema_both_min = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="elem" type="badTypeMin"/>
  <xs:simpleType name="badTypeMin">
    <xs:restriction base="xs:int">
      <xs:minInclusive value="10"/>
      <xs:minExclusive value="5"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_both_min).is_err());

    // 3. Both maxInclusive and maxExclusive specified (lines 212-219)
    let schema_both_max = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="elem" type="badTypeMax"/>
  <xs:simpleType name="badTypeMax">
    <xs:restriction base="xs:int">
      <xs:maxInclusive value="10"/>
      <xs:maxExclusive value="20"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_both_max).is_err());

    // 4. Facet value exceeding type capacity (lines 182-200)
    let schema_bad_byte = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="elem" type="badByte"/>
  <xs:simpleType name="badByte">
    <xs:restriction base="xs:byte">
      <xs:minInclusive value="300"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_bad_byte).is_err());

    // 5. Duplicate top-level element definition error (lines 523-529)
    let schema_dup_elem = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="dup" type="xs:int"/>
  <xs:element name="dup" type="xs:int"/>
</xs:schema>"#;
    let err_dup_elem = SchemaCompiler::new().compile_str(schema_dup_elem).unwrap_err();
    assert!(err_dup_elem.message.as_str().contains("More than one definition for name: dup"));

    // 6. Duplicate named group definition error (lines 548-558)
    let schema_dup_grp = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType><xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence></xs:complexType></xs:element>
  <xs:group name="dupGrp"><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:group>
  <xs:group name="dupGrp"><xs:sequence><xs:element name="y" type="xs:int"/></xs:sequence></xs:group>
</xs:schema>"#;
    let err_dup_grp = SchemaCompiler::new().compile_str(schema_dup_grp).unwrap_err();
    assert!(err_dup_grp.message.as_str().contains("More than one definition for name: dupGrp"));

    // 7. Duplicate named complexType definition error (lines 578-588)
    let schema_dup_ct = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="root" type="dupCT"/>
  <xs:complexType name="dupCT"><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:complexType>
  <xs:complexType name="dupCT"><xs:sequence><xs:element name="y" type="xs:int"/></xs:sequence></xs:complexType>
</xs:schema>"#;
    let err_dup_ct = SchemaCompiler::new().compile_str(schema_dup_ct).unwrap_err();
    assert!(err_dup_ct.message.as_str().contains("More than one definition for name: dupCT"));

    // 8. Complex type sequence with hiddenGroupRef (lines 606-615)
    let schema_ct_hidden = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:group name="hGrp"><xs:sequence><xs:element name="h" type="xs:int"/></xs:sequence></xs:group>
  <xs:element name="root" type="ctWithHidden"/>
  <xs:complexType name="ctWithHidden">
    <xs:sequence dfdl:hiddenGroupRef="hGrp"/>
  </xs:complexType>
</xs:schema>"#;
    let err_ct_h = SchemaCompiler::new().compile_str(schema_ct_hidden).unwrap_err();
    assert!(err_ct_h.message.as_str().contains("A complex type cannot have a sequence with a hiddenGroupRef"));
}

/// Comprehensive test exercising SchemaCompiler edge paths:
/// 1. zoned textNumberRep validation without sign indicator (+ at start/end) on signed simple types
/// 2. facet parsing errors for long and unsignedLong restriction bounds
/// 3. global format setVariable definitions
/// 4. property annotation with text body rather than value attribute
/// 5. unrecognized / custom annotation elements with nested children
/// 6. assert annotations using testKind="pattern" and testPattern regex
/// 7. sequence and choice models containing nested sequences and choices with format properties
#[test]
fn test_schema_compiler_extended_coverage() {
    // 1. Zoned textNumberRep without + indicator on signed integer
    let schema_zoned_bad = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="text" lengthKind="delimited"/></xs:appinfo></xs:annotation>
  <xs:element name="root" type="xs:int" dfdl:textNumberRep="zoned" dfdl:textNumberPattern="000"/>
</xs:schema>"#;
    let err_zoned = SchemaCompiler::new().compile_str(schema_zoned_bad).unwrap_err();
    assert!(err_zoned.message.as_str().contains("textNumberPattern must have '+' at the beginning or end"));

    // 2. Facet parsing failures on long and unsignedLong restrictions
    let schema_bad_long = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="elem" type="badLong"/>
  <xs:simpleType name="badLong">
    <xs:restriction base="xs:long">
      <xs:minInclusive value="not_a_long_number"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_bad_long).is_err());

    let schema_bad_ulong = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="elem" type="badULong"/>
  <xs:simpleType name="badULong">
    <xs:restriction base="xs:unsignedLong">
      <xs:maxInclusive value="not_an_unsigned_long"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_bad_ulong).is_err());

    // 3. Global format with setVariable, property body text, and custom annotations
    let schema_rich_annotations = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:ex="http://example.com" targetNamespace="http://example.com">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineVariable name="myVar" type="xs:string" defaultValue="init"/>
      <dfdl:format representation="text" encoding="ASCII" lengthUnits="bytes" alignment="1" alignmentUnits="bytes" fillByte="0" occursCountKind="implicit" lengthKind="delimited" initiator="" terminator="">
        <dfdl:property name="separator">,</dfdl:property>
      </dfdl:format>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="patElem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5">
          <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:setVariable ref="ex:myVar" value="init_val"/>
              <dfdl:assert testKind="pattern" testPattern="^[0-9]+$"/>
            </xs:appinfo>
          </xs:annotation>
        </xs:element>
        <xs:choice>
          <xs:sequence>
            <xs:element name="sub1" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="4"/>
          </xs:sequence>
          <xs:choice>
            <xs:element name="sub2" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4"/>
          </xs:choice>
        </xs:choice>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_str(schema_rich_annotations);
    assert!(compiled.is_ok());
}

#[test]
fn test_simple_type_facet_validations_deep() {
    let mut props = PropertyStore::new();

    // Pattern restriction only allowed on types derived from string (with InvalidRestrictionPolicy::Error)
    props.set_property("pattern", "[0-9]+").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &props, "e1", InvalidRestrictionPolicy::Error).is_err());

    // minLength on non-string/hexBinary
    let mut p2 = PropertyStore::new();
    p2.set_property("minLength", "2").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p2, "e2", InvalidRestrictionPolicy::Validate).is_err());

    // maxLength on non-string/hexBinary
    let mut p3 = PropertyStore::new();
    p3.set_property("maxLength", "5").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p3, "e3", InvalidRestrictionPolicy::Validate).is_err());

    // fractionDigits on non-decimal
    let mut p4 = PropertyStore::new();
    p4.set_property("fractionDigits", "2").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p4, "e4", InvalidRestrictionPolicy::Validate).is_err());

    // totalDigits on non-decimal/integer
    let mut p5 = PropertyStore::new();
    p5.set_property("totalDigits", "5").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::String, &p5, "e5", InvalidRestrictionPolicy::Validate).is_err());

    // totalDigits == 0
    let mut p6 = PropertyStore::new();
    p6.set_property("totalDigits", "0").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p6, "e6", InvalidRestrictionPolicy::Validate).is_err());

    // totalDigits non-numeric
    let mut p7 = PropertyStore::new();
    p7.set_property("totalDigits", "abc").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p7, "e7", InvalidRestrictionPolicy::Validate).is_err());

    // fractionDigits > totalDigits
    let mut p8 = PropertyStore::new();
    p8.set_property("totalDigits", "3").unwrap();
    p8.set_property("fractionDigits", "5").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Decimal, &p8, "e8", InvalidRestrictionPolicy::Validate).is_err());

    // minLength > maxLength
    let mut p9 = PropertyStore::new();
    p9.set_property("minLength", "10").unwrap();
    p9.set_property("maxLength", "5").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::String, &p9, "e9", InvalidRestrictionPolicy::Validate).is_err());

    // minInclusive and minExclusive cannot both be specified
    let mut p10 = PropertyStore::new();
    p10.set_property("minInclusive", "10").unwrap();
    p10.set_property("minExclusive", "5").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p10, "e10", InvalidRestrictionPolicy::Validate).is_err());

    // maxInclusive and maxExclusive cannot both be specified
    let mut p11 = PropertyStore::new();
    p11.set_property("maxInclusive", "50").unwrap();
    p11.set_property("maxExclusive", "60").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p11, "e11", InvalidRestrictionPolicy::Validate).is_err());

    // Range facet cannot be NaN
    let mut p12 = PropertyStore::new();
    p12.set_property("minInclusive", "NaN").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p12, "e12", InvalidRestrictionPolicy::Validate).is_err());

    let mut p13 = PropertyStore::new();
    p13.set_property("maxExclusive", "nan").unwrap();
    assert!(validate_simple_type_facets(DfdlSimpleType::Int, &p13, "e13", InvalidRestrictionPolicy::Validate).is_err());

    // Range checks for Byte, Short, Int, Long, UnsignedByte, UnsignedShort, UnsignedInt, UnsignedLong
    for (st, bad_val) in [
        (DfdlSimpleType::Byte, "999"),
        (DfdlSimpleType::Short, "99999"),
        (DfdlSimpleType::Int, "99999999999"),
        (DfdlSimpleType::UnsignedByte, "-5"),
        (DfdlSimpleType::UnsignedShort, "-10"),
        (DfdlSimpleType::UnsignedInt, "-20"),
    ] {
        let mut p = PropertyStore::new();
        p.set_property("minInclusive", bad_val).unwrap();
        assert!(validate_simple_type_facets(st, &p, "overflow", InvalidRestrictionPolicy::Validate).is_err());
    }
}

#[test]
fn test_rep_type_and_rep_value_ranges_comprehensive() {
    // Odd number of tokens in repValueRanges
    let xsd_odd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="1 5 10"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_odd).is_err());

    // Low > high in repValueRanges
    let xsd_low_high = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="10 5"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_low_high).is_err());

    // Non-integer in repValueRanges
    let xsd_non_int = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="abc 10"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_non_int).is_err());

    // Overlapping repValueRanges with repValues
    let xsd_overlap1 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="1 10"/>
            <xs:enumeration value="B" dfdlx:repValues="5"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_overlap1).is_err());

    // Overlapping repValues with repValues
    let xsd_overlap2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValues="42"/>
            <xs:enumeration value="B" dfdlx:repValues="42"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_overlap2).is_err());

    // Overlapping repValueRanges with repValueRanges
    let xsd_overlap3 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="10 20"/>
            <xs:enumeration value="B" dfdlx:repValueRanges="15 25"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_overlap3).is_err());

    // repType without restriction base
    let xsd_no_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r" type="xs:string" dfdlx:repType="xs:int"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_no_base).is_err());

    // outputValueCalc and repType on same element
    let xsd_ovc_rep = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r" dfdl:outputValueCalc="{ 'test' }" dfdlx:repType="xs:int">
        <xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValues="1"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_ovc_rep).is_err());
}

#[test]
fn test_duplicate_named_components_and_schema_doc_errors() {
    // Duplicate top-level element
    let xsd_dup_elem = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="dup" type="xs:int"/>
      <xs:element name="dup" type="xs:string"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_dup_elem).is_err());

    // Duplicate named group
    let xsd_dup_group = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:group name="G">
        <xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence>
      </xs:group>
      <xs:group name="G">
        <xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence>
      </xs:group>
      <xs:element name="root"><xs:complexType><xs:sequence><xs:group ref="G"/></xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_dup_group).is_err());

    // Duplicate named complexType
    let xsd_dup_ct = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="CT"><xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence></xs:complexType>
      <xs:complexType name="CT"><xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence></xs:complexType>
      <xs:element name="root" type="CT"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_dup_ct).is_err());

    // Duplicate named simpleType
    let xsd_dup_st = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base="xs:int"/></xs:simpleType>
      <xs:simpleType name="ST"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_dup_st).is_err());

    // Unknown base type for xs:restriction in simpleType
    let xsd_bad_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base="xs:nonExistentType"/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_bad_base).is_err());

    // Base type with whitespace in xs:restriction
    let xsd_ws_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base=" xs:int "/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_ws_base).is_err());

    // ComplexType with sequence containing hiddenGroupRef
    let xsd_ct_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="HG"><xs:sequence><xs:element name="h" type="xs:int"/></xs:sequence></xs:group>
      <xs:complexType name="BadCT">
        <xs:sequence dfdl:hiddenGroupRef="HG"/>
      </xs:complexType>
      <xs:element name="root" type="BadCT"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_ct_hgr).is_err());

    // Group definition with sequence containing hiddenGroupRef
    let xsd_grp_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="G1"><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:group>
      <xs:group name="G2"><xs:sequence dfdl:hiddenGroupRef="G1"/></xs:group>
      <xs:element name="root"><xs:complexType><xs:sequence><xs:group ref="G2"/></xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_grp_hgr).is_err());

    // Empty hiddenGroupRef
    let xsd_empty_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence dfdl:hiddenGroupRef="   ">
            <xs:element name="x" type="xs:int"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(xsd_empty_hgr).is_err());
}

#[test]
fn test_import_and_include_edge_cases() {
    let schema_parent = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/ns1">
      <xs:import namespace="http://example.com/wrong_ns" schemaLocation="child.xsd"/>
      <xs:element name="root" type="xs:int"/>
    </xs:schema>"#;

    let child_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/ns2">
      <xs:element name="child" type="xs:string"/>
    </xs:schema>"#;

    let mut resolver = |loc: &str| -> Option<String> {
        if loc == "child.xsd" {
            Some(String::from(child_schema))
        } else {
            None
        }
    };

    // Import element specifies namespace http://example.com/wrong_ns but imported schema has http://example.com/ns2 -> SDE
    assert!(SchemaCompiler::new().compile_str_with_resolver(schema_parent, &mut resolver).is_err());
}

#[test]
fn test_lower_prefix_length_and_nillable_and_patterns() {
    // Assert with testKind="pattern" and empty testPattern -> SDE
    let schema_empty_pattern_assert = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5">
        <xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:assert testKind="pattern" testPattern=""/>
          </xs:appinfo>
        </xs:annotation>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_empty_pattern_assert).is_err());

    // Assert with failureType="recoverableError"
    let schema_recoverable_assert = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5">
        <xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:assert testKind="expression" test="{ 1 eq 1 }" failureType="recoverableError"/>
          </xs:appinfo>
        </xs:annotation>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_recoverable_assert).is_ok());

    // Nillable element with nilValue
    let schema_nil = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="%ES;" dfdl:lengthKind="explicit" dfdl:length="0"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_nil).is_ok());

    // LengthKind pattern on binary representation -> SDE
    let schema_pattern_binary = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" dfdl:representation="binary" dfdl:lengthKind="pattern" dfdl:lengthPattern="[0-9]+"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_pattern_binary).is_err());

    // PrefixLengthType lowering
    let schema_prefix = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:simpleType name="LenType">
        <xs:restriction base="xs:unsignedByte"/>
      </xs:simpleType>
      <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="LenType" dfdl:prefixIncludesPrefixLength="no"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_prefix).is_ok());
}

#[test]
fn test_enumeration_subsets_and_polymorphic_groups() {
    // Local enumeration subset error
    let schema_enum_subset = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="BaseEnum">
        <xs:restriction base="xs:string">
          <xs:enumeration value="A"/>
          <xs:enumeration value="B"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:simpleType name="DerivedEnum">
        <xs:restriction base="BaseEnum">
          <xs:enumeration value="A"/>
          <xs:enumeration value="C"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="root" type="DerivedEnum"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_enum_subset).is_err());

    // Discriminator with testKind="pattern"
    let schema_discrim_pattern = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="elem" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="3">
              <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:discriminator testKind="pattern" testPattern="[A-Z]{3}"/>
                </xs:appinfo>
              </xs:annotation>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_discrim_pattern).is_ok());

    // Polymorphic simple-vs-complex element reference in a named group expression
    let schema_poly_complex = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="g">
        <xs:sequence>
          <xs:choice dfdl:choiceDispatchKey="{ xs:string(if (../foo/hdr eq 1) then xs:int(../foo/bar) else xs:int(../foo/bar + 1)) }">
            <xs:element name="c1" type="xs:string" dfdl:choiceBranchKey="1" dfdl:lengthKind="delimited"/>
            <xs:element name="c2" type="xs:string" dfdl:choiceBranchKey="2" dfdl:lengthKind="delimited"/>
          </xs:choice>
        </xs:sequence>
      </xs:group>
      <xs:element name="r">
        <xs:complexType>
          <xs:sequence dfdl:separator="|">
            <xs:element name="e1">
              <xs:complexType>
                <xs:sequence>
                  <xs:element name="foo">
                    <xs:complexType>
                      <xs:sequence dfdl:separator="|">
                        <xs:element name="hdr" type="xs:int" dfdl:lengthKind="delimited"/>
                        <xs:element name="bar" type="xs:float" dfdl:lengthKind="delimited"/>
                        <xs:group ref="g"/>
                      </xs:sequence>
                    </xs:complexType>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
            </xs:element>
            <xs:element name="e2">
              <xs:complexType>
                <xs:sequence>
                  <xs:element name="foo">
                    <xs:complexType>
                      <xs:sequence dfdl:separator="|">
                        <xs:element name="hdr" type="xs:int" dfdl:lengthKind="delimited"/>
                        <xs:element name="bar">
                          <xs:complexType>
                            <xs:sequence>
                              <xs:element name="quux" type="xs:int" dfdl:lengthKind="delimited"/>
                            </xs:sequence>
                          </xs:complexType>
                        </xs:element>
                        <xs:group ref="g"/>
                      </xs:sequence>
                    </xs:complexType>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
            </xs:element>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    let err = SchemaCompiler::new().compile_str(schema_poly_complex).unwrap_err();
    let msg = alloc::format!("{}", err);
    assert!(msg.contains("Expression ../foo/bar"), "got: {msg}");
    assert!(msg.contains("with complex type at Location"), "got: {msg}");
    assert!(msg.contains("with xs:float type at Location"), "got: {msg}");
}

#[test]
fn test_schema_doc_define_format_and_properties() {
    // Test defineFormat with child format, property elements (attribute & inner text), and ref
    let schema_df = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineFormat name="baseFmt">
        <dfdl:format byteOrder="bigEndian" representation="text" lengthUnits="bytes"/>
      </dfdl:defineFormat>
      <dfdl:defineFormat name="childFmt">
        <dfdl:format ref="baseFmt">
          <dfdl:property name="encoding">UTF-8</dfdl:property>
          <dfdl:property name="textStringJustification">left</dfdl:property>
        </dfdl:format>
      </dfdl:defineFormat>
      <dfdl:format ref="childFmt" lengthKind="delimited"/>
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_df).is_ok());

    // Disallowed attribute on defineFormat -> SDE
    let schema_disallowed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineFormat name="badFmt" encoding="UTF-8">
        <dfdl:format byteOrder="bigEndian"/>
      </dfdl:defineFormat>
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_disallowed).is_err());

    // Duplicate defineFormat -> SDE
    let schema_dup_fmt = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineFormat name="dup">
        <dfdl:format byteOrder="bigEndian"/>
      </dfdl:defineFormat>
      <dfdl:defineFormat name="dup">
        <dfdl:format byteOrder="littleEndian"/>
      </dfdl:defineFormat>
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_dup_fmt).is_err());
}

#[test]
fn test_schema_doc_variables_and_directions() {
    // Test defineVariable with parseOnly, unparseOnly, both, and body text
    let schema_vars = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineVariable name="v1" type="xs:int" defaultValue="10" direction="parseOnly"/>
      <dfdl:defineVariable name="v2" type="xs:string" direction="unparseOnly">hello</dfdl:defineVariable>
      <dfdl:defineVariable name="v3" type="xs:boolean" defaultValue="true" direction="both"/>
      <xs:element name="root" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:representation="text">
        <xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:setVariable ref="v1" value="20"/>
          </xs:appinfo>
        </xs:annotation>
      </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_vars).is_ok());

    // Invalid variable direction -> SDE
    let schema_bad_dir = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineVariable name="vBad" type="xs:int" direction="invalidDir"/>
      <xs:element name="root" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(schema_bad_dir).is_err());
}

#[test]
fn test_aud_17_01_reptype_inherited_length_single_authority() {
    use dfdl_core::infoset::{DfdlValue, ElementState, InfosetNode};
    use dfdl_core::io::{BitReader, BitWriter, SliceByteSource, VecByteSink};
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::kernel::parser::ParserEngine;
    use dfdl_core::kernel::unparser::UnparserEngine;
    use dfdl_core::schema::semantic::SemanticLowerer;

    // Outer default format declares length="8" bytes, while repType uint4 uses explicit 4 bits.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                            xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                       alignment="1" alignmentUnits="bits"
                       lengthKind="explicit" lengthUnits="bytes" length="8"/>
        </xs:appinfo>
      </xs:annotation>
      <xs:simpleType name="uint4" dfdl:representation="binary" dfdl:lengthKind="explicit"
                     dfdl:lengthUnits="bits" dfdl:length="4">
        <xs:restriction base="xs:unsignedByte"/>
      </xs:simpleType>
      <xs:element name="root" dfdl:lengthKind="implicit">
        <xs:complexType>
          <xs:sequence dfdl:lengthKind="implicit">
            <xs:element name="flag" dfdlx:repType="uint4">
              <xs:simpleType>
                <xs:restriction base="xs:string">
                  <xs:enumeration value="ON" dfdlx:repValues="5"/>
                </xs:restriction>
              </xs:simpleType>
            </xs:element>
            <xs:element name="tail" type="xs:unsignedByte" dfdl:length="4" dfdl:lengthUnits="bits"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;

    let hir = SchemaCompiler::new().compile_hir_str(xsd).unwrap();
    let sem = SemanticLowerer::lower(hir).unwrap();
    let flag_id = sem.find_term_by_name("flag").unwrap();
    let flag_term = sem.semantic_term(flag_id).unwrap();

    // FramingPlan::explicit_length and dfdl:property("length") must agree on repType's 4 bits (not inherited 8).
    assert_eq!(flag_term.framing.explicit_length, Some(4));
    assert_eq!(sem.lookup_dfdl_property(flag_id, "length").unwrap(), "4");
    assert_eq!(sem.lookup_dfdl_property(flag_id, "lengthUnits").unwrap(), "bits");

    // 0x5A => high nibble 5 ("ON"), low nibble 0xA (10)
    let mut reader = BitReader::new(
        SliceByteSource::new(&[0x5A]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&sem, &mut reader);
    let doc = parser.parse_document().unwrap();
    let root = doc.root.as_ref().unwrap();
    assert_eq!(root.children.len(), 2);
    let InfosetNode::Element(ref flag_elem) = root.children.first().unwrap();
    assert_eq!(flag_elem.state, ElementState::Value(DfdlValue::String("ON".into())));

    let mut sink = VecByteSink::new();
    {
        let mut writer = BitWriter::new(&mut sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut unparser = UnparserEngine::new(&sem, &mut writer);
        unparser.unparse_document(&doc).unwrap();
    }
    assert_eq!(sink.into_vec(), alloc::vec![0x5A]);
}

