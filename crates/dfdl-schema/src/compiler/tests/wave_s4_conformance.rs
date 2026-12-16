use super::*;
use crate::resolver::{CachingResolver, MapResolver, SchemaResolver};

const HDR: &str = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/""#;
const FMT: &str = r#"<dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" encoding="UTF-8" representation="text" lengthKind="delimited" lengthUnits="bytes" textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardZeroRep="" textPadKind="none" textTrimKind="none" emptyValueDelimiterPolicy="none" initiatedContent="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" sequenceKind="ordered" occursCountKind="implicit" ignoreCase="no" nilKind="literalValue" nilValueDelimiterPolicy="none" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0" calendarPatternKind="implicit" calendarTimeZone="UTC"/>"#;

/// Compiles `body` wrapped in a standard DFDL schema with baseline format defaults.
fn compile_std(body: &str) -> DFDLResult<CompiledSchema> {
    let doc = alloc::format!("<xs:schema {HDR}>\n{FMT}\n{body}\n</xs:schema>");
    SchemaCompiler::new().compile_hir_str(&doc)
}

/// Asserts that `schema` fails compilation with `SchemaDefinition` containing `expected`.
fn assert_sde(schema: &str, expected: &str, label: &str) {
    let res = SchemaCompiler::new().compile_str(schema);
    assert!(res.is_err(), "{label}: expected SDE, got Ok");
    if let Err(err) = res {
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition, "{label}: {err:?}");
        let msg = alloc::format!("{err}");
        assert!(
            expected.is_empty() || msg.contains(expected),
            "{label}: expected '{expected}' in '{msg}'"
        );
    }
}

/// Returns the root element IR of a compiled schema after asserting presence.
fn unwrap_root_element<'a>(compiled: &'a CompiledSchema, label: &str) -> Option<&'a CompiledElement> {
    let root_term = compiled.get_term(compiled.root_element_id());
    assert!(root_term.is_some(), "{label}: root term missing");
    if let Some(term) = root_term {
        if let TermKind::Element(ref elem_ir) = term.kind {
            return Some(elem_ir);
        }
        assert!(matches!(term.kind, TermKind::Element(_)), "{label}: root not Element");
    }
    None
}

/// Returns the `CompiledSequence` term for `id` after asserting presence and variant.
fn get_seq<'a>(compiled: &'a CompiledSchema, id: NodeId, label: &str) -> Option<&'a CompiledSequence> {
    let term = compiled.get_term(id);
    assert!(term.is_some(), "{label}: sequence term missing");
    if let Some(t) = term {
        if let TermKind::Sequence(ref seq) = t.kind {
            return Some(seq);
        }
        assert!(matches!(t.kind, TermKind::Sequence(_)), "{label}: expected Sequence, got {:?}", t.kind);
    }
    None
}

/// P2-1: Validates `xs:element` `ref` attribute conflicts, `type` + inline type overlap,
/// global occurrence/form restrictions, `nillable`/`form`/`elementFormDefault` domains,
/// and `xs:NCName` checks across named schema components.
#[test]
fn test_wave_s4_p2_1_element_structural_attributes_and_ncnames() {
    // Every disallowed attribute paired with `ref` must raise a SchemaDefinition error.
    for attr in [
        r#"name="dup""#,
        r#"type="xs:string""#,
        r#"nillable="true""#,
        r#"default="x""#,
        r#"fixed="x""#,
        r#"form="qualified""#,
    ] {
        let schema = alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="target" type="xs:string"/>
            <xs:element name="root"><xs:complexType><xs:sequence>
              <xs:element ref="target" {attr}/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        );
        assert_sde(&schema, "cannot appear", &alloc::format!("P2-1 ref+{attr}"));
    }

    // `ref` combined with an inline type definition must also be rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="target" type="xs:string"/>
            <xs:element name="root"><xs:complexType><xs:sequence>
              <xs:element ref="target"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:element>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "cannot contain an inline type",
        "P2-1 ref+inline",
    );

    // `type` combined with an inline type definition must be rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:string">
              <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
            </xs:element>
            </xs:schema>"#
        ),
        "cannot specify both 'type' attribute and an inline type definition",
        "P2-1 type+inline",
    );

    // Global elements cannot specify `minOccurs`, `maxOccurs`, or `form`.
    for global_attr in [r#"minOccurs="1""#, r#"maxOccurs="1""#, r#"form="qualified""#] {
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR}>{FMT}
                <xs:element name="root" type="xs:string" {global_attr}/>
                </xs:schema>"#
            ),
            "Global xs:element cannot specify",
            &alloc::format!("P2-1 global {global_attr}"),
        );
    }

    // `nillable="1"` parses as boolean `true` on compiled elements.
    let res_nillable = compile_std(
        r#"<xs:element name="root" type="xs:string" nillable="1" dfdl:nilValue="NIL"/>"#,
    );
    assert!(res_nillable.is_ok(), "P2-1 nillable=1 failed: {res_nillable:?}");
    if let Ok(compiled) = res_nillable {
        if let Some(elem_ir) = unwrap_root_element(&compiled, "P2-1") {
            assert!(elem_ir.is_nillable, "P2-1 expected nillable='1' to set is_nillable=true");
        }
    }

    // Invalid `nillable`, `form`, and `elementFormDefault` values must be rejected.
    assert_sde(
        &alloc::format!(r#"<xs:schema {HDR}>{FMT}<xs:element name="r" type="xs:string" nillable="yes"/></xs:schema>"#),
        "Invalid boolean value",
        "P2-1 invalid nillable",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}<xs:element name="r"><xs:complexType><xs:sequence>
              <xs:element name="c" type="xs:string" form="both"/>
            </xs:sequence></xs:complexType></xs:element></xs:schema>"#
        ),
        "Invalid form",
        "P2-1 invalid form",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} elementFormDefault="maybe">{FMT}<xs:element name="r" type="xs:string"/></xs:schema>"#
        ),
        "Invalid elementFormDefault",
        "P2-1 invalid elementFormDefault",
    );

    // Invalid XML NCNames on top-level/local element, simpleType, complexType, and group.
    for bad in ["1bad", "tns:bad"] {
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR} xmlns:tns="urn:t">{FMT}<xs:element name="{bad}" type="xs:string"/></xs:schema>"#
            ),
            "Invalid NCName",
            &alloc::format!("P2-1 element NCName {bad}"),
        );
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR} xmlns:tns="urn:t">{FMT}
                <xs:simpleType name="{bad}"><xs:restriction base="xs:string"/></xs:simpleType>
                <xs:element name="r" type="xs:string"/></xs:schema>"#
            ),
            "Invalid NCName",
            &alloc::format!("P2-1 simpleType NCName {bad}"),
        );
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR} xmlns:tns="urn:t">{FMT}
                <xs:complexType name="{bad}"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
                <xs:element name="r" type="xs:string"/></xs:schema>"#
            ),
            "Invalid NCName",
            &alloc::format!("P2-1 complexType NCName {bad}"),
        );
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR} xmlns:tns="urn:t">{FMT}
                <xs:group name="{bad}"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:group>
                <xs:element name="r" type="xs:string"/></xs:schema>"#
            ),
            "Invalid NCName",
            &alloc::format!("P2-1 group NCName {bad}"),
        );
    }
}

/// P2-2: Rejects empty/multi-group/direct-group-ref `<xs:group>`, ignores pure `<xs:documentation>`
/// without spurious warnings, and rejects `<xs:restriction>` without `base`.
#[test]
fn test_wave_s4_p2_2_group_defs_docs_and_missing_restriction_base() {
    // Empty <xs:group name> must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:group name="emptyG"/>
            <xs:element name="r"><xs:complexType><xs:group ref="emptyG"/></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "Global xs:group definition cannot be empty",
        "P2-2 empty group",
    );

    // Multiple model groups inside <xs:group name> must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:group name="multiG">
              <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
              <xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence>
            </xs:group>
            <xs:element name="r" type="xs:string"/>
            </xs:schema>"#
        ),
        "must contain exactly one model group",
        "P2-2 multiple model groups in group",
    );

    // Direct <xs:group ref> child inside <xs:group name> must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:group name="innerG"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:group>
            <xs:group name="wrapG"><xs:group ref="innerG"/></xs:group>
            <xs:element name="r" type="xs:string"/>
            </xs:schema>"#
        ),
        "cannot contain a direct xs:group child",
        "P2-2 direct xs:group inside xs:group",
    );

    // Pure <xs:documentation> on <xs:group> and <xs:complexType> must NOT trigger warnings.
    let doc_schema = alloc::format!(
        r#"<xs:schema {HDR}>{FMT}
        <xs:group name="docG">
          <xs:annotation><xs:documentation>Pure documentation</xs:documentation></xs:annotation>
          <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
        </xs:group>
        <xs:element name="r">
          <xs:complexType>
            <xs:annotation><xs:documentation>Pure CT documentation</xs:documentation></xs:annotation>
            <xs:group ref="docG"/>
          </xs:complexType>
        </xs:element>
        </xs:schema>"#
    );
    let (res, warnings) =
        SchemaCompiler::new().compile_str_with_resolver_root_and_warnings(&doc_schema, MapResolver::new(), None);
    assert!(res.is_ok(), "P2-2 documentation-only annotations should compile: {res:?}");
    assert!(
        warnings.is_empty(),
        "P2-2 pure documentation should produce zero warnings, got: {warnings:?}"
    );

    // Missing `base` on named and inline <xs:restriction> must raise SDE when used.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:simpleType name="noBase"><xs:restriction/></xs:simpleType>
            <xs:element name="r" type="noBase"/>
            </xs:schema>"#
        ),
        "xs:restriction must specify a 'base' attribute",
        "P2-2 named simpleType missing base",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:simpleType><xs:restriction/></xs:simpleType></xs:element>
            </xs:schema>"#
        ),
        "xs:restriction must specify a 'base' attribute",
        "P2-2 inline simpleType missing base",
    );
}

/// P2-3: Verifies `CachingResolver` includes `base_uri` in its lookup cache key so identical
/// relative `schemaLocation` values under distinct directories do not collide.
#[test]
fn test_wave_s4_p2_3_caching_resolver_base_uri_keyed() {
    struct MockDirResolver;
    impl SchemaResolver for MockDirResolver {
        fn resolve_schema(&mut self, location: &str, base_uri: Option<&str>) -> Option<String> {
            match (base_uri, location) {
                (Some("dirA/main.xsd"), "leaf.xsd") => Some(String::from("FROM_DIR_A")),
                (Some("dirB/main.xsd"), "leaf.xsd") => Some(String::from("FROM_DIR_B")),
                _ => None,
            }
        }
    }

    let mut caching = CachingResolver::new(MockDirResolver);
    let first = caching.resolve_schema("leaf.xsd", Some("dirA/main.xsd"));
    let second = caching.resolve_schema("leaf.xsd", Some("dirB/main.xsd"));
    assert_eq!(first.as_deref(), Some("FROM_DIR_A"));
    assert_eq!(second.as_deref(), Some("FROM_DIR_B"));
    assert_ne!(
        first, second,
        "P2-3 CachingResolver must key cache entries by (base_uri, location)"
    );
}

/// P2-4: Verifies `<dfdl:property>` preserves exact newline characters (no whitespace trimming)
/// and `<dfdl:defineFormat>` inherits ancestor namespaces while rejecting unknown attributes.
#[test]
fn test_wave_s4_p2_4_property_whitespace_and_define_format_integrity() {
    // Literal newline (&#x0A;) inside <dfdl:property name="terminator"> must survive verbatim.
    let res = compile_std(
        r#"<xs:element name="line" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:element><dfdl:property name="terminator">&#x0A;</dfdl:property></dfdl:element>
            </xs:appinfo></xs:annotation>
        </xs:element>"#,
    );
    assert!(res.is_ok(), "P2-4 newline property failed: {res:?}");
    if let Ok(compiled) = res {
        let root_term = compiled.get_term(compiled.root_element_id());
        assert!(root_term.is_some(), "P2-4 root missing");
        if let Some(rt) = root_term {
            assert_eq!(
                rt.properties.terminator_str(),
                Some("\n"),
                "P2-4 expected &#x0A; terminator to be preserved"
            );
        }
    }

    // Invalid attribute on <dfdl:defineFormat> must be rejected.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              {FMT}
              <dfdl:defineFormat name="badFmt" bogusAttr="1">
                <dfdl:format encoding="UTF-8"/>
              </dfdl:defineFormat>
            </xs:appinfo></xs:annotation>
            <xs:element name="r" type="xs:string"/>
            </xs:schema>"#
        ),
        "are not allowed on 'defineFormat'",
        "P2-4 defineFormat extra attr",
    );

    // Ancestor schema prefix bindings must be visible inside <dfdl:defineFormat> format refs.
    let ancestor_ns_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:nsfmt" xmlns:f="urn:nsfmt">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineFormat name="BaseFmt">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bytes" encoding="UTF-8" representation="text" lengthKind="delimited"/>
          </dfdl:defineFormat>
          <dfdl:defineFormat name="DerivedFmt">
            <dfdl:format ref="f:BaseFmt" terminator=";"/>
          </dfdl:defineFormat>
          <dfdl:format ref="f:DerivedFmt"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    assert!(
        SchemaCompiler::new().compile_str(ancestor_ns_schema).is_ok(),
        "P2-4 expected ancestor prefix inside defineFormat ref to resolve"
    );
}

/// P2-5: Verifies `unqualifiedPathStepPolicy` and `allowExpressionResultCoercion` inherited via
/// `<dfdl:format ref="..."/>` take effect, and nested unseparated sequences drop outer separators.
#[test]
fn test_wave_s4_p2_5_resolved_global_format_flags_and_unseparated_separator() {
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:daf="urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext"
        targetNamespace="urn:cfg" xmlns:tns="urn:cfg">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineFormat name="CfgFmt">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bytes"
              encoding="UTF-8" representation="text" lengthKind="delimited"
              daf:unqualifiedPathStepPolicy="defaultNamespace"
              daf:allowExpressionResultCoercion="false"/>
          </dfdl:defineFormat>
          <dfdl:format ref="tns:CfgFmt"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r">
          <xs:complexType>
            <xs:sequence dfdl:separator=",">
              <xs:element name="outerA" type="xs:string"/>
              <xs:sequence>
                <xs:element name="inner1" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
                <xs:element name="inner2" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
              </xs:sequence>
            </xs:sequence>
          </xs:complexType>
        </xs:element>
    </xs:schema>"#;

    let res = SchemaCompiler::new().compile_hir_str(schema_xml);
    assert!(res.is_ok(), "P2-5 failed to compile: {res:?}");
    if let Ok(compiled) = res {
        assert_eq!(
            compiled.unqualified_path_step_policy(),
            dfdl_core::types::UnqualifiedPathStepPolicy::DefaultNamespace,
            "P2-5 expected resolved global format unqualifiedPathStepPolicy to apply"
        );
        assert!(
            compiled.disallow_expression_result_coercion(),
            "P2-5 expected resolved global format allowExpressionResultCoercion='false' to apply"
        );

        // Outer sequence has separator ","; inner unseparated sequence must NOT inherit it.
        if let Some(root_el) = unwrap_root_element(&compiled, "P2-5") {
            assert!(
                matches!(root_el.type_ir, CompiledType::Complex(_)),
                "P2-5 root not complex"
            );
            if let CompiledType::Complex(outer_seq_id) = root_el.type_ir {
                let outer_seq_term = compiled.get_term(outer_seq_id);
                assert!(outer_seq_term.is_some(), "P2-5 outer seq missing");
                if let Some(ost) = outer_seq_term {
                    assert_eq!(ost.properties.separator_str(), Some(","));
                }
                if let Some(outer_seq) = get_seq(&compiled, outer_seq_id, "P2-5 outer") {
                    let inner_member = outer_seq.members.get(1);
                    assert!(inner_member.is_some(), "P2-5 inner seq member missing");
                    if let Some(&inner_seq_id) = inner_member {
                        let inner_term = compiled.get_term(inner_seq_id);
                        assert!(inner_term.is_some(), "P2-5 inner seq term missing");
                        if let Some(it) = inner_term {
                            assert_eq!(
                                it.properties.separator_str(),
                                None,
                                "P2-5 nested unseparated sequence must not inherit outer separator"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// P2-6: Verifies `dfdl:documentFinalTerminatorCanBeMissing` only accepts `"yes"`/`"no"`.
#[test]
fn test_wave_s4_p2_6_document_final_terminator_enum() {
    for valid in ["yes", "no"] {
        assert!(
            compile_std(&alloc::format!(
                r#"<xs:element name="r" type="xs:string" dfdl:terminator=";" dfdl:documentFinalTerminatorCanBeMissing="{valid}"/>"#
            ))
            .is_ok(),
            "P2-6 expected '{valid}' to be accepted"
        );
    }
    for invalid in ["true", "false"] {
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR}>{FMT}
                <xs:element name="r" type="xs:string" dfdl:terminator=";" dfdl:documentFinalTerminatorCanBeMissing="{invalid}"/>
                </xs:schema>"#
            ),
            "not facet-valid with respect to enumeration '[yes, no]' for property 'documentFinalTerminatorCanBeMissing'",
            &alloc::format!("P2-6 invalid {invalid}"),
        );
    }
}

/// P2-7: Verifies `lengthKind="endOfParent"` rejection and enclosing sequence
/// separator/terminator encoding compatibility checks (including nested unseparated wrappers).
#[test]
fn test_wave_s4_p2_7_end_of_parent_and_delimiter_encoding() {
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r" type="xs:string" dfdl:lengthKind="endOfParent"/>
            </xs:schema>"#
        ),
        "lengthKind='endOfParent' is not implemented",
        "P2-7 endOfParent rejected",
    );

    // Direct child with UTF-16 encoding inside UTF-8 terminated sequence must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:sequence dfdl:encoding="UTF-8" dfdl:terminator=";">
                <xs:element name="a" type="xs:string" dfdl:encoding="UTF-16BE"/>
              </xs:sequence>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "encoding of terminator does not match element encoding",
        "P2-7 terminator encoding mismatch",
    );

    // Child inside nested unseparated sequence inside UTF-8 separated sequence must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:sequence dfdl:encoding="UTF-8" dfdl:separator=",">
                <xs:sequence>
                  <xs:element name="a" type="xs:string" dfdl:encoding="UTF-16BE"/>
                </xs:sequence>
                <xs:element name="b" type="xs:string" dfdl:encoding="UTF-8"/>
              </xs:sequence>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "encoding of separator does not match element encoding",
        "P2-7 nested unseparated sequence delimiter encoding mismatch",
    );
}

/// P2-8: Verifies empty `<xs:sequence/>` inside `<xs:complexType>` is accepted when delimited
/// (`initiator`/`terminator`) and rejected (`DFDL-14-007R`) when bare/undelimited.
#[test]
fn test_wave_s4_p2_8_empty_complex_sequence_with_delimiters() {
    assert!(
        compile_std(
            r#"<xs:element name="delimEmpty" dfdl:initiator="[" dfdl:terminator="]">
                <xs:complexType><xs:sequence/></xs:complexType>
            </xs:element>"#
        )
        .is_ok(),
        "P2-8 empty complex sequence with delimiters should compile"
    );

    assert!(
        compile_std(
            r#"<xs:element name="seqTermEmpty">
                <xs:complexType><xs:sequence dfdl:terminator=";"/></xs:complexType>
            </xs:element>"#
        )
        .is_ok(),
        "P2-8 empty sequence carrying dfdl:terminator should compile"
    );

    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="bareEmpty"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "DFDL-14-007R",
        "P2-8 bare empty sequence rejected",
    );
}

/// P2-9: Verifies `<xs:group name><xs:sequence><xs:choice>...</xs:choice></xs:sequence></xs:group>`
/// lowers as a `Sequence` wrapping a `Choice`, whereas `<xs:group name><xs:choice>` lowers as `Choice`.
#[test]
fn test_wave_s4_p2_9_group_single_choice_sequence_not_reclassified() {
    let res_seq_choice = compile_std(
        r#"<xs:group name="seqWrappingChoice">
          <xs:sequence>
            <xs:choice>
              <xs:element name="a" type="xs:int"/>
              <xs:element name="b" type="xs:string"/>
            </xs:choice>
          </xs:sequence>
        </xs:group>
        <xs:element name="root"><xs:complexType><xs:group ref="seqWrappingChoice"/></xs:complexType></xs:element>"#,
    );
    assert!(res_seq_choice.is_ok(), "P2-9 seq-wrapping-choice failed: {res_seq_choice:?}");
    if let Ok(compiled_sc) = res_seq_choice {
        if let Some(root_el) = unwrap_root_element(&compiled_sc, "P2-9 seq") {
            assert!(matches!(root_el.type_ir, CompiledType::Complex(_)), "P2-9 root not complex");
            if let CompiledType::Complex(seq_id) = root_el.type_ir {
                if let Some(outer_wrapper) = get_seq(&compiled_sc, seq_id, "P2-9 seq wrapper") {
                    let first_mem = outer_wrapper.members.first();
                    assert!(first_mem.is_some(), "P2-9 seq inner member missing");
                    if let Some(&sc_inner_id) = first_mem {
                        let inner_term = compiled_sc.get_term(sc_inner_id);
                        assert!(inner_term.is_some(), "P2-9 seq inner term missing");
                        if let Some(it) = inner_term {
                            assert!(
                                matches!(it.kind, TermKind::Sequence(_)),
                                "P2-9 expected <xs:group><xs:sequence><xs:choice> inner term to remain Sequence, got {:?}",
                                it.kind
                            );
                        }
                    }
                }
            }
        }
    }

    // By contrast, `<xs:group name="g"><xs:choice>...</xs:choice></xs:group>` must lower directly as Choice.
    let res_direct_choice = compile_std(
        r#"<xs:group name="directChoice">
          <xs:choice>
            <xs:element name="a" type="xs:int"/>
            <xs:element name="b" type="xs:string"/>
          </xs:choice>
        </xs:group>
        <xs:element name="root"><xs:complexType><xs:group ref="directChoice"/></xs:complexType></xs:element>"#,
    );
    assert!(res_direct_choice.is_ok(), "P2-9 direct choice failed: {res_direct_choice:?}");
    if let Ok(compiled_dc) = res_direct_choice {
        if let Some(dc_el) = unwrap_root_element(&compiled_dc, "P2-9 direct") {
            assert!(matches!(dc_el.type_ir, CompiledType::Complex(_)), "P2-9 direct root not complex");
            if let CompiledType::Complex(dc_id) = dc_el.type_ir {
                if let Some(dc_wrapper) = get_seq(&compiled_dc, dc_id, "P2-9 direct wrapper") {
                    let first_mem = dc_wrapper.members.first();
                    assert!(first_mem.is_some(), "P2-9 direct choice inner member missing");
                    if let Some(&inner_id) = first_mem {
                        let inner_term = compiled_dc.get_term(inner_id);
                        assert!(inner_term.is_some(), "P2-9 direct choice inner term missing");
                        if let Some(it) = inner_term {
                            assert!(
                                matches!(it.kind, TermKind::Choice(_)),
                                "P2-9 expected <xs:group><xs:choice> inner term to lower as Choice, got {:?}",
                                it.kind
                            );
                        }
                    }
                }
            }
        }
    }
}

/// P2-10: Verifies `minOccurs="0" maxOccurs="0"` enters `occursCountKind` validation and
/// literal `dfdl:occursStopValue` tokens are validated against the element's simpleType.
#[test]
fn test_wave_s4_p2_10_zero_max_occurs_and_stop_value_token_validation() {
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType><xs:sequence>
              <xs:element name="zeroArr" type="xs:string" minOccurs="0" maxOccurs="0" dfdl:occursCountKind="expression"/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "requires dfdl:occursCount",
        "P2-10 minOccurs=0 maxOccurs=0 expression without occursCount",
    );

    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=",">
              <xs:element name="nums" type="xs:int" minOccurs="0" maxOccurs="unbounded"
                dfdl:occursCountKind="stopValue" dfdl:occursStopValue="STOP"/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "occursStopValue 'STOP' is not valid",
        "P2-10 invalid int stopValue token",
    );

    assert!(
        compile_std(
            r#"<xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=",">
              <xs:element name="nums" type="xs:int" minOccurs="0" maxOccurs="unbounded"
                dfdl:occursCountKind="stopValue" dfdl:occursStopValue="-1 999"/>
            </xs:sequence></xs:complexType></xs:element>"#,
        )
        .is_ok(),
        "P2-10 valid integer occursStopValue tokens should compile"
    );
}

/// P2-11: Verifies un-shadowed 0-bit and 1-bit binary integer validation diagnostics and
/// deduplicated `objectKind` / `textNumberRep="zoned"` float checks.
#[test]
fn test_wave_s4_p2_11_unshadowed_binary_int_zero_and_dedup_checks() {
    // 0-bit static unsigned integer must report the un-shadowed unsigned minimum-length error.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="u0" type="xs:unsignedInt" dfdl:representation="binary"
              dfdl:lengthKind="explicit" dfdl:length="0" dfdl:lengthUnits="bits"/>
            </xs:schema>"#
        ),
        "unsigned binary integer: minimum length is 1 bit(s)",
        "P2-11 unsigned 0-bit binary int",
    );

    // 0-bit static signed integer must report the signed minimum-length error.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s0" type="xs:int" dfdl:representation="binary"
              dfdl:lengthKind="explicit" dfdl:length="0" dfdl:lengthUnits="bytes"/>
            </xs:schema>"#
        ),
        "signed binary integer: minimum length is 2 bit(s)",
        "P2-11 signed 0-byte binary int",
    );

    // 1-bit signed integer emits SDW by default, and SDE when disallowed.
    let one_bit_signed = alloc::format!(
        r#"<xs:schema {HDR}>{FMT}
        <xs:element name="s1" type="xs:int" dfdl:representation="binary"
          dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bits"/>
        </xs:schema>"#
    );
    let (res_warn, warnings) = SchemaCompiler::new()
        .compile_str_with_resolver_root_and_warnings(&one_bit_signed, MapResolver::new(), None);
    assert!(res_warn.is_ok(), "P2-11 expected 1-bit signed int warning mode to compile");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("signed binary integer: minimum length is 2 bit(s)")),
        "P2-11 expected 1-bit signed integer warning, got: {warnings:?}"
    );

    let mut strict_compiler = SchemaCompiler::new();
    strict_compiler.disallow_signed_integer_length_1bit = true;
    assert!(
        strict_compiler.compile_str(&one_bit_signed).is_err(),
        "P2-11 strict 1-bit signed int should fail"
    );

    // Consolidated `objectKind` and `textNumberRep="zoned"` float checks remain enforced.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">{FMT}
            <xs:element name="b" type="xs:hexBinary" dfdl:representation="binary"
              dfdl:lengthKind="explicit" dfdl:length="4" dfdlx:objectKind="chars"/>
            </xs:schema>"#
        ),
        "objectKind='chars' is not supported",
        "P2-11 objectKind chars",
    );
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="zf" type="xs:float" dfdl:representation="text"
              dfdl:lengthKind="explicit" dfdl:length="4" dfdl:textNumberRep="zoned" dfdl:textNumberPattern="+0000"/>
            </xs:schema>"#
        ),
        r#"textNumberRep="zoned" cannot be used with xs:float"#,
        "P2-11 zoned float",
    );
}
