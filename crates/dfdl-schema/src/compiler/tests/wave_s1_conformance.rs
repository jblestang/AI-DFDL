use super::*;

/// Wraps body XML inside a standard OGF DFDL v1.0 schema with a valid default format.
fn wrap_ogf_schema(body: &str) -> String {
    alloc::format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
    </xs:appinfo>
  </xs:annotation>
  {}
</xs:schema>"#,
        body
    )
}

/// Asserts that compiling `schema` fails with a `SchemaDefinition` error whose message contains `expected_substr`.
fn assert_sde_contains(schema: &str, expected_substr: &str, label: &str) {
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(schema);
    assert!(
        res.is_err(),
        "{}: expected SchemaDefinition error, got Ok",
        label
    );
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(
        err.contains(expected_substr),
        "{}: expected error containing '{}', got: {}",
        label,
        expected_substr,
        err
    );
}

/// P0-1: Excluded W3C XSD 1.0 constructs outside the DFDL v1.0 subset must be rejected as SDE.
#[test]
fn test_wave_s1_p0_1_excluded_xsd_constructs_rejected() {
    let cases = [
        (
            "xs:redefine",
            r#"<xs:redefine schemaLocation="other.xsd"/><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            "xs:notation",
            r#"<xs:notation name="n" public="pub"/><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            "xs:complexContent",
            r#"<xs:complexType name="CT"><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            "xs:simpleContent",
            r#"<xs:element name="r"><xs:complexType><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType></xs:element>"#,
        ),
        (
            "xs:whiteSpace",
            r#"<xs:simpleType name="ST"><xs:restriction base="xs:string"><xs:whiteSpace value="collapse"/></xs:restriction></xs:simpleType><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            "xs:unique",
            r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="."/></xs:unique></xs:element>"#,
        ),
        (
            "xs:key",
            r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:key name="k"><xs:selector xpath="a"/><xs:field xpath="."/></xs:key></xs:element>"#,
        ),
        (
            "xs:keyref",
            r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:keyref name="kr" refer="k"><xs:selector xpath="a"/><xs:field xpath="."/></xs:keyref></xs:element>"#,
        ),
        (
            "xs:all in group",
            r#"<xs:group name="G"><xs:all><xs:element name="a" type="xs:string"/></xs:all></xs:group><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            "xs:any in group",
            r#"<xs:group name="G"><xs:any/></xs:group><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            "xs:attribute in group",
            r#"<xs:group name="G"><xs:attribute name="a" type="xs:string"/></xs:group><xs:element name="r" type="xs:string"/>"#,
        ),
    ];

    for (label, body) in cases {
        let schema = wrap_ogf_schema(body);
        assert!(
            SchemaCompiler::new().compile_str(&schema).is_err(),
            "P0-1: {} must be rejected",
            label
        );
    }
}

/// P0-2: `xs:fixed` lowers like default on simple elements, excludes `default`, and fails on complex elements.
#[test]
fn test_wave_s1_p0_2_fixed_attribute_and_complex_default_rejection() {
    let compiler = SchemaCompiler::new();

    // 1. Valid simple element with xs:fixed sets default_value in compiled IR.
    let fixed_ok = wrap_ogf_schema(r#"<xs:element name="f" type="xs:int" fixed="42"/>"#);
    let compiled = compiler.compile_hir_str(&fixed_ok).unwrap();
    let root_term = compiled.get_term(compiled.root_element_id()).unwrap();
    let is_fixed_42 = matches!(
        &root_term.kind,
        TermKind::Element(el) if el.default_value == Some(DfdlValue::Int(42))
    );
    assert!(is_fixed_42, "expected Element with default Int(42), got {:?}", root_term.kind);
    assert_eq!(root_term.properties.fixed_value(), Some(&DfdlValue::Int(42)));

    let semantic = dfdl_core::schema::semantic::SemanticLowerer::lower(compiled).unwrap();

    // Runtime parse/unparse enforcement of xs:element/@fixed under Limited vs Off
    let mut reader_bad = dfdl_core::io::BitReader::new(
        dfdl_core::io::SliceByteSource::new(b"99"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut parser_limited =
        dfdl_core::kernel::parser::ParserEngine::new(&semantic, &mut reader_bad);
    parser_limited.set_validation_mode(dfdl_core::kernel::ValidationMode::Limited);
    let parse_err = parser_limited.parse_document().unwrap_err();
    assert!(alloc::format!("{}", parse_err).contains("fixed value '42'"));

    let mut reader_off = dfdl_core::io::BitReader::new(
        dfdl_core::io::SliceByteSource::new(b"99"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut parser_off =
        dfdl_core::kernel::parser::ParserEngine::new(&semantic, &mut reader_off);
    parser_off.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
    let doc_bad = parser_off.parse_document().unwrap();
    assert!(parser_off.validation_errors().is_empty());

    let mut writer = dfdl_core::io::BitWriter::new(
        dfdl_core::io::VecByteSink::new(),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut unparser =
        dfdl_core::kernel::unparser::UnparserEngine::new(&semantic, &mut writer);
    unparser.set_validation_mode(dfdl_core::kernel::ValidationMode::Full);
    let unparse_res = unparser.unparse_document(&doc_bad);
    let unparse_err_msg = unparse_res
        .err()
        .map(|e| alloc::format!("{}", e))
        .or_else(|| unparser.validation_errors().first().map(|e| alloc::format!("{}", e)));
    assert!(unparse_err_msg
        .as_deref()
        .is_some_and(|m| m.contains("fixed value '42'")));

    // 2. Both default and fixed on the same element -> SDE.
    let both_attrs = wrap_ogf_schema(r#"<xs:element name="b" type="xs:int" default="1" fixed="1"/>"#);
    assert_sde_contains(&both_attrs, "both 'default' and 'fixed'", "default+fixed");

    // 3. Inline complex element with fixed or default -> SDE.
    let complex_fixed = wrap_ogf_schema(
        r#"<xs:element name="c" fixed="x"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#,
    );
    assert_sde_contains(&complex_fixed, "'default' or 'fixed' attribute is not allowed on complex element", "inline complex fixed");

    // 4. Complex element via named complexType with default -> SDE.
    let named_complex_default = wrap_ogf_schema(
        r#"<xs:complexType name="CT"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
        <xs:element name="c" type="CT" default="x"/>"#,
    );
    assert_sde_contains(&named_complex_default, "'default' or 'fixed' attribute is not allowed on complex element", "named complex default");
}

/// P0-3: Unprefixed user types, local XSD prefix scopes, unknown XSD types, and malformed QNames.
#[test]
fn test_wave_s1_p0_3_type_namespace_and_qname_resolution() {
    let compiler = SchemaCompiler::new();

    // 1. Default xmlns points to targetNamespace while xs: carries XSD: unprefixed user simpleType resolves.
    let default_target_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:test" xmlns="urn:test">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        </xs:appinfo>
      </xs:annotation>
      <xs:simpleType name="MyInt">
        <xs:restriction base="xs:int"/>
      </xs:simpleType>
      <xs:element name="root" type="MyInt"/>
    </xs:schema>"#;
    assert!(
        compiler.compile_str(default_target_ns).is_ok(),
        "unprefixed user simpleType under targetNamespace default xmlns should resolve"
    );

    // 2. Local xmlns:p bound directly on xs:element resolves built-in XSD type even after element ends.
    let local_xsd_ns = wrap_ogf_schema(
        r#"<xs:element name="n" xmlns:p="http://www.w3.org/2001/XMLSchema" type="p:int"/>"#,
    );
    let compiled = compiler.compile_hir_str(&local_xsd_ns).unwrap();
    let root_kind = &compiled.get_term(compiled.root_element_id()).unwrap().kind;
    let is_int = matches!(
        root_kind,
        TermKind::Element(el) if el.type_ir == CompiledType::Simple(DfdlSimpleType::Int)
    );
    assert!(is_int, "expected simple Int element, got {:?}", root_kind);

    // 3. Non-existent XSD built-in type fails resolution even if a same-named user type exists.
    let unknown_xsd_type = wrap_ogf_schema(
        r#"<xs:complexType name="noSuchType"><xs:sequence/></xs:complexType>
        <xs:element name="r" type="xs:noSuchType"/>"#,
    );
    assert_sde_contains(&unknown_xsd_type, "No type definition found", "unknown xs type");

    // 4. Malformed QName with multiple colons fails as invalid QName regardless of prefix URI.
    let bad_qname = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:ex="urn:example" targetNamespace="urn:example">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        </xs:appinfo>
      </xs:annotation>
      <xs:element name="r" type="ex:ex:string"/>
    </xs:schema>"#;
    assert_sde_contains(bad_qname, "is not a valid value for 'QName'", "multi-colon QName");
}

/// P0-11 & P1-7: `<xs:documentation>` subtrees and non-DFDL `<xs:appinfo source="...">` blocks are skipped cleanly.
#[test]
fn test_wave_s1_p0_11_and_p1_7_documentation_and_appinfo_source() {
    let compiler = SchemaCompiler::new();

    // Documentation containing malformed/nested markup + non-DFDL appinfo + annotation attrs must all be ignored.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:annotation id="ann1" dfdl:representation="binary">
        <xs:documentation>
          <dfdl:format lengthKind="explicit" unknownDocAttr="1"/>
          <xs:element name="fakeDocElem"/>
        </xs:documentation>
        <xs:appinfo source="http://www.ogf.org/dfdl/other" dfdl:byteOrder="littleEndian">
          <dfdl:format representation="binary"/>
        </xs:appinfo>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        </xs:appinfo>
      </xs:annotation>
      <xs:element name="r" type="xs:string">
        <xs:annotation>
          <xs:documentation><xs:sequence><dfdl:unknownTag/></xs:sequence></xs:documentation>
        </xs:annotation>
      </xs:element>
    </xs:schema>"#;

    let compiled = compiler.compile_hir_str(schema).unwrap();
    let root_props = &compiled.get_term(compiled.root_element_id()).unwrap().properties;
    // The binary representation from the non-DFDL appinfo source must NOT apply.
    assert_eq!(root_props.representation, Representation::Text);
}

/// P0-12: Strict XML namespace validation on `<xs:schema>` and DFDL/XSD elements.
#[test]
fn test_wave_s1_p0_12_strict_namespaces() {
    let wrong_schema_ns = r#"<xs:schema xmlns:xs="http://example.com/not-xsd" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(wrong_schema_ns, "is not xs:schema", "wrong schema ns");

    let unbound_prefix = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    assert!(
        SchemaCompiler::new().compile_str(unbound_prefix).is_err(),
        "unbound dfdl prefix must fail strict XML namespace parsing"
    );
}

/// P0-13 & P0-14: `<dfdl:property>` inside `<dfdl:escapeScheme>` and strict `<dfdl:defineVariable/@type>`.
#[test]
fn test_wave_s1_p0_13_and_p0_14_escape_property_and_define_variable_type() {
    let compiler = SchemaCompiler::new();

    // P0-13: Escape scheme configured via <dfdl:property> child elements.
    let es_prop_schema = wrap_ogf_schema(
        r#"<xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineEscapeScheme name="esProp">
              <dfdl:escapeScheme>
                <dfdl:property name="escapeKind">escapeCharacter</dfdl:property>
                <dfdl:property name="escapeCharacter">\</dfdl:property>
                <dfdl:property name="escapeEscapeCharacter">\</dfdl:property>
                <dfdl:property name="extraEscapedCharacters"></dfdl:property>
              </dfdl:escapeScheme>
            </dfdl:defineEscapeScheme>
          </xs:appinfo>
        </xs:annotation>
        <xs:element name="r" type="xs:string" dfdl:escapeSchemeRef="esProp"/>"#,
    );
    let compiled = compiler.compile_hir_str(&es_prop_schema).unwrap();
    let es_opt = compiled
        .get_term(compiled.root_element_id())
        .unwrap()
        .properties
        .escape_scheme
        .as_ref();
    assert!(es_opt.is_some(), "escape scheme should be compiled");
    assert_eq!(es_opt.unwrap().escape_character.as_deref(), Some("\\"));

    // P0-14: Invalid/unsupported defineVariable @type rejected as SDE.
    let bad_var_type = wrap_ogf_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineVariable name="bad" type="xs:ID" defaultValue="abc"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>"#,
    );
    assert_sde_contains(&bad_var_type, "Unsupported or invalid type", "defineVariable xs:ID");

    let any_var_type = wrap_ogf_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineVariable name="bad2" type="xs:anyType"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>"#,
    );
    assert_sde_contains(&any_var_type, "Unsupported or invalid type", "defineVariable xs:anyType");
}

/// P0-16, P0-17, P0-18: ComplexType multi-group rejection, `name="restriction"` element safety, unnamed defs, direct group.
#[test]
fn test_wave_s1_p0_16_to_p0_18_structure_boundaries() {
    let compiler = SchemaCompiler::new();

    // P0-16: Named complexType with >1 model group is rejected.
    let multi_group_ct = wrap_ogf_schema(
        r#"<xs:complexType name="CT">
          <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
          <xs:choice><xs:element name="b" type="xs:string"/></xs:choice>
        </xs:complexType>
        <xs:element name="r" type="CT"/>"#,
    );
    assert!(compiler.compile_str(&multi_group_ct).is_err(), "complexType with >1 model group must fail");

    // P0-17: Element named "restriction" does not break parse_element_node prematurely.
    let named_restriction = wrap_ogf_schema(
        r#"<xs:element name="restriction">
          <xs:simpleType>
            <xs:restriction base="xs:int">
              <xs:minInclusive value="1"/>
            </xs:restriction>
          </xs:simpleType>
        </xs:element>"#,
    );
    let compiled = compiler.compile_hir_str(&named_restriction).unwrap();
    let term = compiled.get_term(compiled.root_element_id()).unwrap();
    assert_eq!(term.name.local_name, "restriction");

    // P0-18: Unnamed top-level definitions and direct model group under xs:element rejected.
    assert_sde_contains(
        &wrap_ogf_schema(r#"<xs:group><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:group><xs:element name="r" type="xs:string"/>"#),
        "requires a 'name'",
        "unnamed top-level xs:group",
    );
    assert_sde_contains(
        &wrap_ogf_schema(r#"<xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:element name="r" type="xs:string"/>"#),
        "requires a 'name'",
        "unnamed top-level xs:complexType",
    );
    assert_sde_contains(
        &wrap_ogf_schema(r#"<xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType><xs:element name="r" type="xs:string"/>"#),
        "requires a 'name'",
        "unnamed top-level xs:simpleType",
    );
    assert_sde_contains(
        &wrap_ogf_schema(r#"<xs:element name="r"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:element>"#),
        "xs:complexType",
        "direct xs:sequence under xs:element",
    );
}

/// P1-8 through P1-15: Annotation attrs, Table 10 placement, DFDL-7-015R, short/long forms, unknown props, asserts.
#[test]
fn test_wave_s1_p1_8_to_p1_15_annotations_and_assertions() {
    // P1-8: Reject dfdl:-prefixed attributes on DFDL annotation elements.
    assert_sde_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format dfdl:representation="text"/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:string"/>
        </xs:schema>"#,
        "not allowed on DFDL annotation element",
        "dfdl: attr on dfdl:format",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:defineVariable dfdl:name="v" type="xs:string"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="r" type="xs:string"/>"#,
        ),
        "not allowed on DFDL annotation element",
        "dfdl: attr on dfdl:defineVariable",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:element><dfdl:property dfdl:name="lengthKind">delimited</dfdl:property></dfdl:element>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "not allowed on DFDL annotation element",
        "dfdl: attr on dfdl:property",
    );

    // P1-10: Table 10 placement violations.
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:sequence separator=","/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "expected dfdl:element",
        "dfdl:sequence on xs:element",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format lengthKind="delimited"/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "may only be used on xs:schema",
        "valid dfdl:format on xs:element",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:setVariable ref="x" value="1"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="r" type="xs:string"/>"#,
        ),
        "not allowed on xs:schema",
        "dfdl:setVariable on xs:schema",
    );

    // P1-11: DFDL-7-015R at most one format annotation per component.
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:element lengthKind="explicit"/>
                <dfdl:element length="4"/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "At most one DFDL format annotation",
        "two dfdl:element on xs:element",
    );
    assert_sde_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
            <dfdl:format initiator="["/>
          </xs:appinfo></xs:annotation>
          <xs:element name="r" type="xs:string"/>
        </xs:schema>"#,
        "At most one DFDL format annotation",
        "two dfdl:format on xs:schema",
    );

    // P1-12/P1-13: Short-form on schema/complexType/restriction & short+long ref overlap on simpleType.
    assert_sde_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" dfdl:representation="text">
          <xs:element name="r" type="xs:string"/>
        </xs:schema>"#,
        "Short-form DFDL property",
        "short form on xs:schema",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r"><xs:complexType dfdl:initiator="["><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#,
        ),
        "Short-form DFDL property",
        "short form on xs:complexType",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:simpleType name="ST"><xs:restriction base="xs:string" dfdl:lengthKind="explicit"/></xs:simpleType><xs:element name="r" type="ST"/>"#,
        ),
        "Short-form DFDL property",
        "short form on xs:restriction",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:defineFormat name="F"><dfdl:format lengthKind="delimited"/></dfdl:defineFormat>
            </xs:appinfo></xs:annotation>
            <xs:simpleType name="ST" dfdl:ref="F">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:simpleType ref="F"/>
              </xs:appinfo></xs:annotation>
              <xs:restriction base="xs:string"/>
            </xs:simpleType>
            <xs:element name="r" type="ST"/>"#,
        ),
        "Both long form and short form ref",
        "short+long ref on xs:simpleType",
    );

    // P1-14: Unknown DFDL properties and unknown <dfdl:*> annotation elements rejected.
    assert_sde_contains(
        &wrap_ogf_schema(r#"<xs:element name="r" type="xs:string" dfdl:nonExistentProp="1"/>"#),
        "Unknown DFDL property",
        "unknown DFDL property",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:unknownAnnotation/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "Unknown",
        "unknown dfdl:* annotation",
    );

    // P1-15: <dfdl:assert> and <dfdl:discriminator> attribute/body validation.
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:assert testKind="expression" test=""/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "non-empty test expression",
        "empty assert test",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator testKind="bogus" test="{ true() }"/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "testKind",
        "invalid discriminator testKind",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:assert failureType="bogus" test="{ true() }"/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "failureType",
        "invalid assert failureType",
    );
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r" type="xs:string">
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:assert testKind="expression" testPattern="[a-z]+"/>
              </xs:appinfo></xs:annotation>
            </xs:element>"#,
        ),
        "testPattern",
        "testPattern with testKind=expression",
    );
}
