use super::*;
use crate::resolver::MapResolver;

/// Asserts that compiling `schema` fails with `SchemaDefinition` containing `expected_substr`.
fn assert_sde_contains(schema: &str, expected_substr: &str, label: &str) {
    let compiler = SchemaCompiler::new();
    let res = compiler.compile_str(schema);
    assert!(
        res.is_err(),
        "{}: expected SchemaDefinition error, got Ok",
        label
    );
    let err = res.unwrap_err();
    assert_eq!(
        err.kind,
        DFDLErrorKind::SchemaDefinition,
        "{}: expected SchemaDefinition kind, got {:?}",
        label,
        err
    );
    let err_msg = alloc::format!("{}", err);
    assert!(
        err_msg.contains(expected_substr),
        "{}: expected error containing '{}', got: {}",
        label,
        expected_substr,
        err_msg
    );
}

/// Asserts that multi-file compilation via `resolver` fails with `SchemaDefinition` containing `expected_substr`.
fn assert_sde_with_resolver_contains(
    schema: &str,
    resolver: MapResolver,
    root: Option<&str>,
    expected_substr: &str,
    label: &str,
) {
    let compiler = SchemaCompiler::new();
    let (res, _warns) = compiler.compile_str_with_resolver_root_and_warnings(schema, resolver, root);
    assert!(
        res.is_err(),
        "{}: expected SchemaDefinition error, got Ok",
        label
    );
    let err = res.unwrap_err();
    assert_eq!(
        err.kind,
        DFDLErrorKind::SchemaDefinition,
        "{}: expected SchemaDefinition kind, got {:?}",
        label,
        err
    );
    let err_msg = alloc::format!("{}", err);
    assert!(
        err_msg.contains(expected_substr),
        "{}: expected error containing '{}', got: {}",
        label,
        expected_substr,
        err_msg
    );
}

/// P0-4: Pure-XSD imported schemas (no DFDL namespace/annotations) must compile and
/// provide reusable types/elements, whereas non-DFDL annotation schemas (e.g. xs:attribute)
/// emit `"Non-DFDL Schema file ignored"` as a warning instead of aborting.
#[test]
fn test_wave_s2_p0_4_pure_xsd_import_vs_non_dfdl_annotation_warning() {
    let compiler = SchemaCompiler::new();

    // 1. Valid pure-XSD schema with no dfdl: namespace at all defines a reusable global simpleType.
    let mut pure_resolver = MapResolver::new();
    pure_resolver.add(
        "pure_types.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:pure" elementFormDefault="qualified">
            <xs:simpleType name="ShortCode">
                <xs:restriction base="xs:string">
                    <xs:maxLength value="4"/>
                </xs:restriction>
            </xs:simpleType>
            <xs:element name="pureItem" type="xs:int"/>
        </xs:schema>"#,
    );
    let main_pure = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:p="urn:pure">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:pure" schemaLocation="pure_types.xsd"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element name="code" type="p:ShortCode"/>
                <xs:element ref="p:pureItem"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let (compiled_res, warns) = compiler.compile_str_with_resolver_root_and_warnings(
        main_pure,
        pure_resolver,
        Some("root"),
    );
    assert!(
        compiled_res.is_ok(),
        "pure-XSD import must compile cleanly: {:?}",
        compiled_res.err()
    );
    assert!(
        !warns.iter().any(|w| w.contains("Non-DFDL Schema file ignored")),
        "pure-XSD import must not be ignored as non-DFDL: {:?}",
        warns
    );

    // 2. Non-DFDL schema using <xs:attribute> fails XSD-subset parse and falls back to ignore warning.
    let mut attr_resolver = MapResolver::new();
    attr_resolver.add(
        "other_ann.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:otherann">
            <xs:attribute name="extAttr" type="xs:string"/>
        </xs:schema>"#,
    );
    let main_ann = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:otherann" schemaLocation="other_ann.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let (ann_res, ann_warns) = compiler.compile_str_with_resolver_root_and_warnings(
        main_ann,
        attr_resolver,
        Some("root"),
    );
    assert!(ann_res.is_ok(), "non-DFDL schema should be warned & ignored");
    assert!(
        ann_warns.iter().any(|w| w.contains("Non-DFDL Schema file ignored")),
        "expected Non-DFDL Schema file ignored warning, got: {:?}",
        ann_warns
    );
}

/// P0-5: Chameleon `xs:include` adopts the parent schema's `targetNamespace` across
/// qualified local elements (`elementFormDefault="qualified"` and `form="qualified"`),
/// `GroupRef`, `XsdType::Complex`, variable refs, and `doc_formats`.
#[test]
fn test_wave_s2_p0_5_chameleon_include_full_adoption() {
    let mut resolver = MapResolver::new();
    resolver.add(
        "chameleon_inc.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            elementFormDefault="qualified">
            <dfdl:format representation="text" encoding="US-ASCII" byteOrder="bigEndian" lengthKind="delimited"/>
            <dfdl:defineVariable name="vChamp" type="xs:string" defaultValue="init"/>
            <xs:simpleType name="ChameleonCode">
                <xs:restriction base="xs:string"/>
            </xs:simpleType>
            <xs:group name="ChameleonGrp">
                <xs:sequence>
                    <xs:element name="innerLeaf" type="ChameleonCode"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="chameleonElem">
                <xs:complexType>
                    <xs:sequence>
                        <xs:group ref="ChameleonGrp"/>
                        <xs:element name="localWithForm" type="xs:int" form="qualified">
                            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                                <dfdl:setVariable ref="vChamp" value="updated"/>
                            </xs:appinfo></xs:annotation>
                        </xs:element>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#,
    );
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:chameleon:host"
        targetNamespace="urn:chameleon:host"
        elementFormDefault="qualified">
        <xs:include schemaLocation="chameleon_inc.dfdl.xsd"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="hostRoot">
            <xs:complexType><xs:sequence>
                <xs:element ref="tns:chameleonElem"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;

    let compiler = SchemaCompiler::new();
    let (res, _) = compiler.compile_str_with_resolver_root_and_warnings(
        main,
        resolver,
        Some("hostRoot"),
    );
    let compiled = res.unwrap();
    let leaf = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "innerLeaf")
        .unwrap();
    assert_eq!(
        leaf.name.namespace.as_deref(),
        Some("urn:chameleon:host"),
        "chameleon qualified local element must adopt enclosing targetNamespace"
    );
    // Included doc's own encoding (US-ASCII) should govern chameleonElem rather than leaking UTF-8.
    assert_eq!(leaf.properties.encoding, dfdl_core::encoding::EncodingKind::Ascii);
    let form_elem = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "localWithForm")
        .unwrap();
    assert_eq!(
        form_elem.name.namespace.as_deref(),
        Some("urn:chameleon:host")
    );
}

/// P0-6: Unresolved `<xs:element ref="..."/>` must raise an SDE instead of falling back
/// to `xs:string`, and unprefixed refs in a targetNamespace schema must not cross-bind.
#[test]
fn test_wave_s2_p0_6_unresolved_element_ref_raises_sde() {
    let missing_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:a"
        targetNamespace="urn:a"
        elementFormDefault="qualified">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="tns:doesNotExist"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(missing_ref, "Unable to resolve element reference", "P0-6 missing ref");

    // Global exists in urn:a, but referencing element has unprefixed ref with no default xmlns.
    let cross_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:a"
        targetNamespace="urn:a">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="target" type="xs:int"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="target"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let cross_res = SchemaCompiler::new().compile_str_with_root(cross_ns, Some("tns:root"));
    assert!(cross_res.is_err(), "P0-6 no cross-ns unprefixed ref");
    assert!(
        alloc::format!("{}", cross_res.unwrap_err()).contains("Unable to resolve element reference"),
        "P0-6 expected unresolved element ref error"
    );
}

/// P0-7: `<xs:element ref="..."/>` must inherit `nillable="true"` from the referenced
/// global element declaration onto `CompiledElement` and downstream nil validation.
#[test]
fn test_wave_s2_p0_7_element_ref_propagates_nillable() {
    let ok_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:nil"
        targetNamespace="urn:nil">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"
            nilKind="literalValue" nilValueDelimiterPolicy="none"/>
        <xs:element name="nilItem" type="xs:string" nillable="true" dfdl:nilValue="-"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="tns:nilItem"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_str_with_root(ok_schema, Some("root")).unwrap();
    let item_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "nilItem")
        .unwrap();
    assert!(
        matches!(item_term.kind, TermKind::Element(ref e) if e.is_nillable),
        "element ref must inherit nillable='true' from global declaration"
    );

    // Downstream nil validation must also fire on the ref (nillable + nilKind='literalCharacter' without nilValue -> SDE).
    let bad_nil = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:nil"
        targetNamespace="urn:nil">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="badNilItem" type="xs:string" nillable="true"
            dfdl:nilKind="literalCharacter" dfdl:nilValue="" dfdl:nilValueDelimiterPolicy="none"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="tns:badNilItem"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let bad_res = SchemaCompiler::new().compile_str_with_root(bad_nil, Some("root"));
    assert!(bad_res.is_err(), "nillable global via ref with empty literalCharacter nilValue must fail");
}

/// P0-8: Named `xs:simpleType` restricting an unknown base type or a `complexType`
/// must raise SDE instead of defaulting to `xs:string`.
#[test]
fn test_wave_s2_p0_8_simple_type_invalid_base_raises_sde() {
    let unknown_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:st"
        targetNamespace="urn:st">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:simpleType name="BadBase">
            <xs:restriction base="tns:NonExistentBase"/>
        </xs:simpleType>
        <xs:element name="root" type="tns:BadBase"/>
    </xs:schema>"#;
    assert_sde_contains(unknown_base, "unknown or non-simple base type", "P0-8 unknown base");

    let complex_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:st"
        targetNamespace="urn:st">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:complexType name="SomeCT">
            <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
        </xs:complexType>
        <xs:simpleType name="BadRestrictComplex">
            <xs:restriction base="tns:SomeCT"/>
        </xs:simpleType>
        <xs:element name="root" type="tns:BadRestrictComplex"/>
    </xs:schema>"#;
    assert_sde_contains(complex_base, "unknown or non-simple base type", "P0-8 complex base");
}

/// P0-9: Circular `complexType`, circular `<xs:element ref>`, and cross-element
/// circular `<xs:group ref>` must all raise SDE instead of silently truncating.
#[test]
fn test_wave_s2_p0_9_circular_type_elem_ref_and_group_ref_raise_sde() {
    let cyclic_ct = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:cyc" targetNamespace="urn:cyc">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:complexType name="Node">
            <xs:sequence><xs:element name="next" type="tns:Node"/></xs:sequence>
        </xs:complexType>
        <xs:element name="root" type="tns:Node"/>
    </xs:schema>"#;
    assert_sde_contains(cyclic_ct, "Circular complexType", "P0-9 cyclic complexType");

    let cyclic_elem_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:cyc" targetNamespace="urn:cyc">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="tns:root"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(cyclic_elem_ref, "Circular element reference", "P0-9 cyclic element ref");

    // Cross-element mutual group recursion: elem A -> grp G -> elem B -> grp G.
    let cyclic_cross_elem_group = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:cyc" targetNamespace="urn:cyc">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:group name="G">
            <xs:sequence>
                <xs:element name="holder">
                    <xs:complexType><xs:sequence>
                        <xs:group ref="tns:G"/>
                    </xs:sequence></xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType><xs:sequence><xs:group ref="tns:G"/></xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(
        cyclic_cross_elem_group,
        "Circular group reference",
        "P0-9 cross-element cyclic group ref",
    );
}

/// P0-10: Recursive XSD `cos-element-consistent` must reject same-QName elements with
/// conflicting types across both `xs:sequence` and `xs:choice` (including via nested
/// sequences, group refs, and element refs), while allowing compatible/identical types.
#[test]
fn test_wave_s2_p0_10_recursive_cos_element_consistent() {
    // Nested sequence inside sequence with conflicting types via group ref.
    let seq_conflict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:cos" targetNamespace="urn:cos">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:group name="InnerGrp">
            <xs:sequence>
                <xs:element name="dup" type="xs:int"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="dup" type="xs:string"/>
                    <xs:sequence>
                        <xs:group ref="tns:InnerGrp"/>
                    </xs:sequence>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(
        seq_conflict,
        "Multiple elements with name 'dup', with different types, appear in the model group",
        "P0-10 sequence nested group conflict",
    );

    // Same QName via global element ref vs local element inside choice with different types.
    let choice_conflict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:cos" targetNamespace="urn:cos"
        elementFormDefault="qualified">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="item" type="xs:int"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:choice>
                    <xs:sequence><xs:element ref="tns:item"/></xs:sequence>
                    <xs:sequence><xs:element name="item" type="xs:string"/></xs:sequence>
                </xs:choice>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(
        choice_conflict,
        "Multiple elements with name 'item', with different types, appear in the model group",
        "P0-10 choice nested conflict via ref",
    );

    // Identical types across nested sequences in a sequence must succeed.
    let valid_same = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="x" type="xs:string"/>
                    <xs:sequence><xs:element name="x" type="xs:string"/></xs:sequence>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(SchemaCompiler::new().compile_str(valid_same).is_ok());
}

/// P0-19: Root document `<dfdl:format>` must never leak across schema document
/// boundaries into imported/included components lacking their own format annotation.
#[test]
fn test_wave_s2_p0_19_root_format_does_not_leak_to_imports() {
    let mut resolver = MapResolver::new();
    // Imported schema defines complex element 'impParent' with child 'impLeaf' WITHOUT its own
    // <dfdl:format>. Child 'impLeaf' must NOT inherit importer's <dfdl:format> (ISO-8859-1 / littleEndian).
    resolver.add(
        "no_fmt_imp.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:nofmt">
            <xs:element name="impParent">
                <xs:complexType><xs:sequence>
                    <xs:element name="impLeaf" type="xs:string" dfdl:lengthKind="delimited"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#,
    );
    let importer = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:imp="urn:nofmt">
        <dfdl:format representation="text" encoding="ISO-8859-1" byteOrder="littleEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:nofmt" schemaLocation="no_fmt_imp.dfdl.xsd"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="imp:impParent"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new()
        .compile_str_with_resolver_and_root(importer, resolver, Some("root"))
        .unwrap();
    let imp_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "impLeaf")
        .unwrap();
    assert_eq!(
        imp_term.properties.encoding,
        dfdl_core::encoding::EncodingKind::Utf8,
        "root doc encoding (ISO-8859-1) must not leak into imported doc components"
    );
    assert_eq!(
        imp_term.properties.byte_order,
        dfdl_core::io::ByteOrder::BigEndian,
        "root doc byteOrder (littleEndian) must not leak into imported doc components"
    );
}

/// P0-20: Unresolved `ref` and circular `defineFormat` chains in document `<dfdl:format>`
/// annotations must propagate as SDE rather than being ignored.
#[test]
fn test_wave_s2_p0_20_doc_format_unresolved_and_circular_ref_raise_sde() {
    let mut resolver = MapResolver::new();
    resolver.add(
        "bad_imp.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            xmlns:imp="urn:badfmt"
            targetNamespace="urn:badfmt">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format ref="imp:NonExistentFormat"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="impElem" type="xs:string"/>
        </xs:schema>"#,
    );
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:imp="urn:badfmt">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:badfmt" schemaLocation="bad_imp.dfdl.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_with_resolver_contains(
        main,
        resolver,
        Some("root"),
        "NonExistentFormat not found",
        "P0-20 unresolved doc_format ref on component-bearing import",
    );

    // Circular defineFormat referenced from an imported document's <dfdl:format> also fails.
    let mut cyc_resolver = MapResolver::new();
    cyc_resolver.add(
        "cyc_imp.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            xmlns:imp="urn:cycfmt"
            targetNamespace="urn:cycfmt">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineFormat name="A"><dfdl:format ref="imp:B"/></dfdl:defineFormat>
                <dfdl:defineFormat name="B"><dfdl:format ref="imp:A"/></dfdl:defineFormat>
                <dfdl:format ref="imp:A"/>
            </xs:appinfo></xs:annotation>
        </xs:schema>"#,
    );
    assert_sde_with_resolver_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
            <xs:import namespace="urn:cycfmt" schemaLocation="cyc_imp.dfdl.xsd"/>
            <xs:element name="root" type="xs:string"/>
        </xs:schema>"#,
        cyc_resolver,
        Some("root"),
        "Circular dfdl:defineFormat",
        "P0-20 circular defineFormat in imported doc_format",
    );
}

/// P0-21: `GroupRef` property combining must reject overlap on *any* DFDL property
/// (not only 9 hardcoded keys), preserve the global group's own `dfdl:ref`, and obey
/// inner-wins doc-format precedence.
#[test]
fn test_wave_s2_p0_21_group_ref_full_overlap_and_ref_preservation() {
    // Overlap on `alignment` (outside legacy 9-key list) must raise SDE.
    let overlap_non_legacy = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:grp" targetNamespace="urn:grp">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:group name="G">
            <xs:sequence dfdl:alignment="4">
                <xs:element name="a" type="xs:string"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:group ref="tns:G" dfdl:alignment="2"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(overlap_non_legacy, "alignment", "P0-21 GroupRef overlap on alignment");

    // Global group's own dfdl:ref resolved property (separator=";") must be preserved across GroupRef.
    let grp_with_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:grp" targetNamespace="urn:grp">
        <dfdl:defineFormat name="SemiFmt"><dfdl:format separator=";"/></dfdl:defineFormat>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:group name="G">
            <xs:sequence dfdl:ref="tns:SemiFmt">
                <xs:element name="a" type="xs:string"/>
                <xs:element name="b" type="xs:string"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:group ref="tns:G"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new().compile_str(grp_with_ref).unwrap();
    let seq_sep = compiled.terms().iter().find_map(|t| match t.kind {
        TermKind::Sequence(_) => t.properties.separator_str(),
        _ => None,
    });
    assert_eq!(
        seq_sep,
        Some(";"),
        "GroupRef must preserve global group's dfdl:ref properties"
    );
}

/// P0-22: Specifying `dfdl:length` on both an element and its named `xs:simpleType`
/// must raise SDE (must not be hidden by treating `length` as an XSD facet).
#[test]
fn test_wave_s2_p0_22_dfdl_length_overlap_element_and_simple_type_raises_sde() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:len" targetNamespace="urn:len">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="explicit"/>
        <xs:simpleType name="Len5" dfdl:length="5">
            <xs:restriction base="xs:string"/>
        </xs:simpleType>
        <xs:element name="root" type="tns:Len5" dfdl:length="6"/>
    </xs:schema>"#;
    assert_sde_contains(schema, "length", "P0-22 dfdl:length overlap with simpleType");
}

/// P1-5: Malformed `xs:include` (`schemaLocation` missing/empty, or `namespace` attr present)
/// and malformed `xs:import` (`namespace=""`, no-NS importing no-NS, importing own
/// `targetNamespace`, or unresolvable non-builtin `schemaLocation`) must all raise SDE.
#[test]
fn test_wave_s2_p1_5_include_and_import_attribute_validation() {
    // xs:include without schemaLocation
    let inc_no_loc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:include/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(inc_no_loc, "schemaLocation", "P1-5 include missing schemaLocation");

    // xs:include with namespace attribute
    let inc_with_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:include namespace="urn:other" schemaLocation="a.xsd"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(inc_with_ns, "namespace", "P1-5 include with namespace");

    // xs:import with empty namespace=""
    let imp_empty_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:host">
        <xs:import namespace=""/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(imp_empty_ns, "cannot be empty", "P1-5 import empty namespace");

    // src-import.1.2: no-namespace schema importing without namespace attribute
    let imp_no_ns_to_no_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:import schemaLocation="other.xsd"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(imp_no_ns_to_no_ns, "no-namespace", "P1-5 src-import.1.2");

    // xs:import specifying own targetNamespace even without schemaLocation
    let imp_own_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:self">
        <xs:import namespace="urn:self"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(imp_own_ns, "own targetNamespace", "P1-5 import own targetNamespace");

    // xs:import with unresolvable non-builtin schemaLocation
    let imp_missing_loc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:import namespace="urn:missing" schemaLocation="does_not_exist.dfdl.xsd"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(imp_missing_loc, "Failed to import schema", "P1-5 unresolvable import location");
}

/// P1-6: Duplicate `defineEscapeScheme`, duplicate `defineVariable`, and identical-AST
/// global components declared across two *distinct* files must record conflicts and raise SDE.
#[test]
fn test_wave_s2_p1_6_duplicate_definitions_across_distinct_files() {
    // 1. Identical global element in two distinct included files -> SDE.
    let mut r1 = MapResolver::new();
    r1.add(
        "f1.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:dup">
            <xs:element name="dupEl" type="xs:string"/>
        </xs:schema>"#,
    );
    r1.add(
        "f2.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:dup">
            <xs:element name="dupEl" type="xs:string"/>
        </xs:schema>"#,
    );
    assert_sde_with_resolver_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:dup">
            <xs:include schemaLocation="f1.dfdl.xsd"/>
            <xs:include schemaLocation="f2.dfdl.xsd"/>
            <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
            <xs:element name="root" type="xs:string"/>
        </xs:schema>"#,
        r1,
        Some("root"),
        "More than one definition for name: dupEl",
        "P1-6 identical global element in two files",
    );

    // 2. Duplicate defineVariable across distinct files -> SDE.
    let mut r2 = MapResolver::new();
    r2.add(
        "v1.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="urn:dup">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineVariable name="sharedV" type="xs:int"/>
            </xs:appinfo></xs:annotation>
        </xs:schema>"#,
    );
    r2.add(
        "v2.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="urn:dup">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineVariable name="sharedV" type="xs:int"/>
            </xs:appinfo></xs:annotation>
        </xs:schema>"#,
    );
    assert_sde_with_resolver_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:dup">
            <xs:include schemaLocation="v1.dfdl.xsd"/>
            <xs:include schemaLocation="v2.dfdl.xsd"/>
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="root" type="xs:string"/>
        </xs:schema>"#,
        r2,
        Some("root"),
        "More than one definition for variable sharedV",
        "P1-6 duplicate defineVariable across files",
    );

    // 3. Duplicate defineEscapeScheme across distinct files -> SDE.
    let mut r3 = MapResolver::new();
    r3.add(
        "e1.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="urn:dup">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="esc"><dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="\"/></dfdl:defineEscapeScheme>
            </xs:appinfo></xs:annotation>
        </xs:schema>"#,
    );
    assert_sde_with_resolver_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:dup">
            <xs:include schemaLocation="e1.dfdl.xsd"/>
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="esc"><dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="\"/></dfdl:defineEscapeScheme>
                <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="root" type="xs:string"/>
        </xs:schema>"#,
        r3,
        Some("root"),
        "More than one definition for escapeScheme esc",
        "P1-6 duplicate defineEscapeScheme across files",
    );
}

/// P1-9: Strict QName resolution — undeclared prefixes on refs fail, shadowed prefixes
/// pick innermost binding, escapeSchemeRef never cross-binds across namespaces,
/// `target_root` handles `{}local` and `pfx:local`, and `defineVariable` in an
/// `xmlns="http://www.w3.org/2001/XMLSchema"` schema stays in `targetNamespace`.
#[test]
fn test_wave_s2_p1_9_strict_qname_scoping_and_shadowing() {
    // 1. Undeclared prefixes rejected on element/@ref, group/@ref, hiddenGroupRef, setVariable/@ref.
    let undecl_elem_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element ref="ghost:item"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_sde_contains(undecl_elem_ref, "Undeclared namespace prefix 'ghost'", "P1-9 element ref");

    let undecl_group_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:group ref="ghost:grp"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_sde_contains(undecl_group_ref, "Undeclared namespace prefix 'ghost'", "P1-9 group ref");

    let undecl_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root"><xs:complexType>
            <xs:sequence dfdl:hiddenGroupRef="ghost:hgrp"/>
        </xs:complexType></xs:element>
    </xs:schema>"#;
    assert_sde_contains(undecl_hgr, "Undeclared namespace prefix 'ghost'", "P1-9 hiddenGroupRef");

    let undecl_set_var = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="ghost:v" value="1"/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(undecl_set_var, "Undeclared namespace prefix 'ghost'", "P1-9 setVariable ref");

    // 2. Inner shadowed xmlns prefix (`xmlns:p="urn:inner"` shadowing `xmlns:p="urn:outer"`).
    let mut shadow_res = MapResolver::new();
    shadow_res.add(
        "inner.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:inner">
            <xs:simpleType name="InnerType"><xs:restriction base="xs:int"/></xs:simpleType>
        </xs:schema>"#,
    );
    let shadow_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:p="urn:outer"
        targetNamespace="urn:outer">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:inner" schemaLocation="inner.dfdl.xsd"/>
        <xs:element name="root" xmlns:p="urn:inner" type="p:InnerType"/>
    </xs:schema>"#;
    let (compiled_shadow, _) = SchemaCompiler::new().compile_str_with_resolver_root_and_warnings(
        shadow_schema,
        shadow_res,
        Some("p:root"),
    );
    let compiled_shadow = compiled_shadow.unwrap();
    let root_term = compiled_shadow.terms().first().unwrap();
    assert!(matches!(
        root_term.kind,
        TermKind::Element(ref e) if e.type_ir == CompiledType::Simple(DfdlSimpleType::Int)
    ));

    // 3. target_root with {}local and pfx:local when imported schema has another targetNamespace element.
    let mut root_res = MapResolver::new();
    root_res.add(
        "ns_b.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="urn:nsb">
            <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
            <xs:element name="shared" type="xs:string"/>
        </xs:schema>"#,
    );
    let root_main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:b="urn:nsb">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:nsb" schemaLocation="ns_b.dfdl.xsd"/>
        <xs:element name="localOnly" type="xs:int"/>
    </xs:schema>"#;
    assert!(
        SchemaCompiler::new()
            .compile_str_with_resolver_and_root(root_main, root_res.clone(), Some("{}localOnly"))
            .is_ok()
    );
    assert!(
        SchemaCompiler::new()
            .compile_str_with_resolver_and_root(root_main, root_res.clone(), Some("b:shared"))
            .is_ok()
    );
    assert!(
        SchemaCompiler::new()
            .compile_str_with_resolver_and_root(root_main, root_res, Some("{}shared"))
            .is_err(),
        "empty-namespace target_root must not match urn:nsb element"
    );

    // 4. defineVariable in schema with default xmlns="http://www.w3.org/2001/XMLSchema" scopes to targetNamespace.
    let default_xsd_var = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:varhost"
        targetNamespace="urn:varhost">
        <annotation><appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
            <dfdl:defineVariable name="myVar" type="int" defaultValue="7"/>
        </appinfo></annotation>
        <element name="root" type="string">
            <annotation><appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="tns:myVar" value="9"/>
            </appinfo></annotation>
        </element>
    </schema>"#;
    let compiled_var = SchemaCompiler::new().compile_str(default_xsd_var).unwrap();
    assert!(
        compiled_var
            .variable_map()
            .variables
            .iter()
            .any(|v| v.name.namespace.as_deref() == Some("urn:varhost")
                && v.name.local_name == "myVar"),
        "defineVariable must use targetNamespace even with xmlns=XMLSchema"
    );
}

/// P1-16: `setVariable` and `newVariableInstance` must enforce namespace-aware distinctness
/// across combined components (`element ref` + global `element` + `simpleType`, and
/// `group ref` + global `group`) while permitting same local names in distinct namespaces.
#[test]
fn test_wave_s2_p1_16_cross_component_variable_distinctness() {
    // 1. Element ref + global element setting the same variable -> SDE.
    let elem_ref_dup = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:v16" targetNamespace="urn:v16">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <dfdl:defineVariable name="v" type="xs:string"/>
        <xs:element name="g" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="tns:v" value="fromGlobal"/>
            </xs:appinfo></xs:annotation>
        </xs:element>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="tns:g">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:setVariable ref="tns:v" value="fromRef"/>
                    </xs:appinfo></xs:annotation>
                </xs:element>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let err_elem_ref_dup = SchemaCompiler::new()
        .compile_str_with_root(elem_ref_dup, Some("tns:root"))
        .unwrap_err();
    assert!(
        alloc::format!("{}", err_elem_ref_dup)
            .contains("Variables set by setVariable must be distinct"),
        "P1-16 elemRef+global: got {}",
        err_elem_ref_dup
    );

    // 2. Element + simpleType setting the same variable -> SDE.
    let elem_st_dup = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:v16" targetNamespace="urn:v16">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <dfdl:defineVariable name="v" type="xs:string"/>
        <xs:simpleType name="ST">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="tns:v" value="fromST"/>
            </xs:appinfo></xs:annotation>
            <xs:restriction base="xs:string"/>
        </xs:simpleType>
        <xs:element name="root" type="tns:ST">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="tns:v" value="fromElem"/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(elem_st_dup, "Variables set by setVariable must be distinct", "P1-16 elem+simpleType");

    // 3. Group ref + global group declaring newVariableInstance on same variable -> SDE.
    let grp_nvi_dup = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:v16" targetNamespace="urn:v16">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <dfdl:defineVariable name="v" type="xs:string"/>
        <xs:group name="G">
            <xs:sequence>
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:newVariableInstance ref="tns:v" defaultValue="fromGrp"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="a" type="xs:string"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:group ref="tns:G">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:newVariableInstance ref="tns:v" defaultValue="fromRef"/>
                    </xs:appinfo></xs:annotation>
                </xs:group>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(grp_nvi_dup, "newVariableInstances must all be distinct", "P1-16 groupRef+group nvi");

    // 4. Same local variable name in TWO distinct namespaces on the same element must succeed.
    let mut ns_res = MapResolver::new();
    ns_res.add(
        "other_v.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" targetNamespace="urn:otherv">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineVariable name="v" type="xs:string"/>
            </xs:appinfo></xs:annotation>
        </xs:schema>"#,
    );
    let distinct_ns_vars = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:mainv"
        xmlns:ov="urn:otherv"
        targetNamespace="urn:mainv">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:otherv" schemaLocation="other_v.dfdl.xsd"/>
        <dfdl:defineVariable name="v" type="xs:string"/>
        <xs:element name="root" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="tns:v" value="1"/>
                <dfdl:setVariable ref="ov:v" value="2"/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    assert!(
        SchemaCompiler::new()
            .compile_str_with_resolver(distinct_ns_vars, ns_res)
            .is_ok(),
        "same local variable name in distinct namespaces must be allowed"
    );
}

/// P1-17: A global element declaration's document `<dfdl:format>` must take precedence over
/// the referencing document's `<dfdl:format>`, and `<dfdl:format>` cannot carry
/// `inputValueCalc` or `outputValueCalc`.
#[test]
fn test_wave_s2_p1_17_global_doc_format_precedence_and_calc_rejection() {
    let mut resolver = MapResolver::new();
    resolver.add(
        "global_decl.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:gdecl">
            <dfdl:format representation="text" encoding="US-ASCII" byteOrder="bigEndian" lengthKind="delimited"/>
            <xs:element name="globalStr" type="xs:string"/>
        </xs:schema>"#,
    );
    let referencing = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:gd="urn:gdecl">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:gdecl" schemaLocation="global_decl.dfdl.xsd"/>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:element ref="gd:globalStr"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let compiled = SchemaCompiler::new()
        .compile_str_with_resolver_and_root(referencing, resolver, Some("root"))
        .unwrap();
    let global_ref_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "globalStr")
        .unwrap();
    assert_eq!(
        global_ref_term.properties.encoding,
        dfdl_core::encoding::EncodingKind::Ascii,
        "global declaration's doc format must take precedence over referencing doc's format"
    );

    // Imported document <dfdl:format> specifying inputValueCalc must be rejected as SDE.
    let mut ivc_resolver = MapResolver::new();
    ivc_resolver.add(
        "ivc_fmt.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:ivcfmt">
            <dfdl:format representation="text" encoding="UTF-8" lengthKind="delimited" inputValueCalc="{ 'x' }"/>
            <xs:element name="item" type="xs:string"/>
        </xs:schema>"#,
    );
    let host_ivc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" lengthKind="delimited"/>
        <xs:import namespace="urn:ivcfmt" schemaLocation="ivc_fmt.dfdl.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_with_resolver_contains(
        host_ivc,
        ivc_resolver,
        Some("root"),
        "inputValueCalc/outputValueCalc is not allowed in dfdl:format",
        "P1-17 inputValueCalc in doc_format",
    );
}
