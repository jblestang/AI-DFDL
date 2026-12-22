//! Wave S1 conformance tests for the `dfdl-schema` compiler and runtime fixed-value enforcement.
//!
//! # Purpose and Architecture Role
//! This module validates core DFDL v1.0 specification conformance invariants across schema
//! parsing, namespace/QName resolution, XSD subset enforcement, DFDL annotation placement and
//! syntax validation, and semantic lowering into `dfdl-core`. Where required by the spec,
//! it also exercises `SemanticLowerer::lower`, `ParserEngine`, and `UnparserEngine` to confirm
//! that compile-time metadata (`fixed_value` / `default_value`) is enforced consistently at runtime.
//!
//! # Conformance Coverage
//! - **P0-1**: Rejects W3C XML Schema 1.0 constructs excluded from the DFDL v1.0 subset
//!   (`xs:redefine`, `xs:notation`, `xs:complexContent`, `xs:simpleContent`, `xs:whiteSpace`,
//!   identity constraints, and `xs:all`/`xs:any`/`xs:attribute` inside named `xs:group`).
//! - **P0-2**: Verifies `xs:element/@fixed` lowering, mutual exclusion with `@default`,
//!   rejection on complex elements, and runtime enforcement across `ValidationMode` levels.
//! - **P0-3**: Verifies unprefixed user type resolution under `targetNamespace` default `xmlns`,
//!   locally-scoped XSD prefixes, rejection of unknown `xs:*` types even when shadowed, and
//!   rejection of malformed multi-colon QNames.
//! - **P0-11 & P1-7**: Ensures `<xs:documentation>` subtrees and non-DFDL `<xs:appinfo>` blocks
//!   are ignored without side effects.
//! - **P0-12**: Enforces strict XML namespace checks on `<xs:schema>` and `dfdl:` prefixes.
//! - **P0-13 & P0-14**: Tests `<dfdl:property>` child elements inside `<dfdl:escapeScheme>` and
//!   strict `<dfdl:defineVariable/@type>` validation.
//! - **P0-16 .. P0-18**: Enforces complex type single-model-group bounds, safe handling of
//!   elements named `"restriction"`, mandatory `name` attributes on top-level definitions, and
//!   rejection of direct model groups under `<xs:element>`.
//! - **P1-8 .. P1-15**: Validates `dfdl:` attribute bans on DFDL annotation elements, Table 10
//!   annotation placement, DFDL-7-015R single-format-annotation limits, short/long form
//!   constraints, unknown property/annotation rejection, and `<dfdl:assert>` /
//!   `<dfdl:discriminator>` attribute rules.
//!
//! # Normative References
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Subset of XML Schema)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Namespaces and Annotations)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Syntax of DFDL Annotations)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default and Fixed Values)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
//!
//! # Invariants
//! - All schema compilation checks operate on in-memory XML strings via `SchemaCompiler::compat()`,
//!   ensuring deterministic diagnostics independent of filesystem state or external catalogs.
//! - Negative cases assert diagnostic substrings (`assert_sde_contains`) so regressions that fail
//!   for the wrong reason are caught immediately.

use super::*;

/// Wraps `body` XML inside a minimal, valid OGF DFDL v1.0 `<xs:schema>` document.
///
/// The generated schema binds `xs` to the W3C XML Schema 1.0 namespace and `dfdl` to the
/// OGF DFDL v1.0 namespace, and attaches a schema-level `<dfdl:format>` annotation with
/// valid baseline properties (`representation="text"`, `encoding="UTF-8"`,
/// `byteOrder="bigEndian"`, `lengthKind="delimited"`).
///
/// # Arguments
/// - `body`: Raw XML fragment containing top-level schema declarations (types, elements,
///   groups, or annotations) to embed inside `<xs:schema>`.
///
/// # Returns
/// A complete XML schema string suitable for `SchemaCompiler::compile_str` or
/// `SchemaCompiler::compile_hir_str`.
///
/// # Invariants
/// - The wrapper always closes `<xs:schema>` cleanly around `body` without injecting a
///   `targetNamespace`, so declarations in `body` live in the no-namespace unless `body`
///   specifies otherwise.
///
/// # Example
/// ```text
/// let xml = wrap_ogf_schema(r#"<xs:element name="r" type="xs:string"/>"#);
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:format` schema default)
fn wrap_ogf_schema(body: &str) -> String {
    // Interpolate caller-supplied schema declarations beneath the baseline schema-level format.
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

/// Compiles `schema` and asserts that compilation fails with a `SchemaDefinition` error
/// whose formatted message contains `expected_substr`.
///
/// This helper isolates negative conformance tests so that each invalid construct is verified
/// to fail for the expected diagnostic reason rather than an unrelated parser error.
///
/// # Arguments
/// - `schema`: Complete XML schema document text to compile.
/// - `expected_substr`: Substring expected to appear in the `Display` output of the error.
/// - `label`: Human-readable test case identifier included in assertion failure messages.
///
/// # Panics
/// Panics if `SchemaCompiler::compile_str` unexpectedly succeeds, or if the formatted error
/// string does not contain `expected_substr`.
///
/// # Invariants
/// - Uses `SchemaCompiler::compat()` with default configuration (no external catalog or URI
///   resolution), so errors reflect self-contained schema compilation diagnostics.
///
/// # Normative References
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Schema Definition Errors)
fn assert_sde_contains(schema: &str, expected_substr: &str, label: &str) {
    // Arrange: instantiate a default compiler with no external schema resolvers.
    let compiler = SchemaCompiler::compat();
    // Act: compile the negative test schema.
    let res = compiler.compile_str(schema);
    // Assert: compilation must reject the schema rather than producing a compiled IR.
    assert!(
        res.is_err(),
        "{}: expected SchemaDefinition error, got Ok",
        label
    );
    // Format the returned error via Display to inspect its diagnostic text.
    let err = alloc::format!("{}", res.unwrap_err());
    // Assert: the diagnostic message must match the expected normative failure reason.
    assert!(
        err.contains(expected_substr),
        "{}: expected error containing '{}', got: {}",
        label,
        expected_substr,
        err
    );
}

/// Verifies P0-1: W3C XML Schema 1.0 constructs excluded from the DFDL v1.0 subset are
/// rejected as Schema Definition Errors.
///
/// Tests 11 disallowed XSD declarations and particles: `xs:redefine`, `xs:notation`,
/// `xs:complexContent`, `xs:simpleContent`, `xs:whiteSpace`, `xs:unique`, `xs:key`,
/// `xs:keyref`, `xs:all` in `xs:group`, `xs:any` in `xs:group`, and `xs:attribute` in
/// `xs:group`. Each schema still includes a valid `<xs:element name="r" type="xs:string"/>`
/// root so failure is solely attributable to the excluded construct.
///
/// # Normative References
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Subset of XML Schema)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD constructs not in DFDL)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple type restriction facets)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[test]
fn test_wave_s1_p0_1_excluded_xsd_constructs_rejected() {
    // Arrange: enumerate (label, schema_body) pairs for each excluded XSD 1.0 construct.
    // Even though a valid root element <xs:element name="r" type="xs:string"/> is present,
    // the compiler must eagerly reject every top-level, type-level, or group-level construct
    // that falls outside the DFDL v1.0 subset of W3C XML Schema 1.0.
    let cases = [
        (
            // xs:redefine is prohibited in DFDL schemas (only xs:include and xs:import are supported).
            "xs:redefine",
            r#"<xs:redefine schemaLocation="other.xsd"/><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            // xs:notation declarations are outside the DFDL schema subset.
            "xs:notation",
            r#"<xs:notation name="n" public="pub"/><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            // xs:complexContent (type derivation by extension/restriction on complex types) is excluded.
            "xs:complexContent",
            r#"<xs:complexType name="CT"><xs:complexContent><xs:extension base="xs:anyType"/></xs:complexContent></xs:complexType><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            // xs:simpleContent (complex types with simple content and attributes) is excluded; DFDL has no attributes in the infoset.
            "xs:simpleContent",
            r#"<xs:element name="r"><xs:complexType><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType></xs:element>"#,
        ),
        (
            // xs:whiteSpace facet is not part of the DFDL simpleType restriction subset.
            "xs:whiteSpace",
            r#"<xs:simpleType name="ST"><xs:restriction base="xs:string"><xs:whiteSpace value="collapse"/></xs:restriction></xs:simpleType><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            // xs:unique identity constraints are excluded from DFDL.
            "xs:unique",
            r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="."/></xs:unique></xs:element>"#,
        ),
        (
            // xs:key identity constraints are excluded from DFDL.
            "xs:key",
            r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:key name="k"><xs:selector xpath="a"/><xs:field xpath="."/></xs:key></xs:element>"#,
        ),
        (
            // xs:keyref identity constraints are excluded from DFDL.
            "xs:keyref",
            r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:keyref name="kr" refer="k"><xs:selector xpath="a"/><xs:field xpath="."/></xs:keyref></xs:element>"#,
        ),
        (
            // xs:all inside a named xs:group is excluded; DFDL groups allow only xs:sequence or xs:choice.
            "xs:all in group",
            r#"<xs:group name="G"><xs:all><xs:element name="a" type="xs:string"/></xs:all></xs:group><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            // xs:any wildcard particles are excluded from DFDL model groups.
            "xs:any in group",
            r#"<xs:group name="G"><xs:any/></xs:group><xs:element name="r" type="xs:string"/>"#,
        ),
        (
            // xs:attribute declarations are excluded from DFDL (DFDL models element-only infosets).
            "xs:attribute in group",
            r#"<xs:group name="G"><xs:attribute name="a" type="xs:string"/></xs:group><xs:element name="r" type="xs:string"/>"#,
        ),
    ];

    // Act & Assert: compile each wrapped schema independently with a fresh compiler
    // to ensure no cached types or format state leak across negative test cases.
    for (label, body) in cases {
        // Wrap the isolated construct under a valid DFDL schema shell so only the construct fails.
        let schema = wrap_ogf_schema(body);
        assert!(
            SchemaCompiler::compat().compile_str(&schema).is_err(),
            "P0-1: {} must be rejected",
            label
        );
    }
}

/// Verifies P0-2: `xs:element/@fixed` lowering, runtime validation, and attribute/type bans.
///
/// Exercises four scenarios:
/// 1. A simple `xs:int` element with `fixed="42"` lowers `default_value` and `fixed_value`
///    to `DfdlValue::Int(42)` in compiled HIR, fails parsing `"99"` under
///    `ValidationMode::Limited`, succeeds parsing `"99"` without validation errors under
///    `ValidationMode::Off`, and fails unparsing the mismatched infoset under
///    `ValidationMode::Full`.
/// 2. Specifying both `default` and `fixed` on the same `<xs:element>` triggers an SDE.
/// 3. Specifying `fixed` on an inline complex `<xs:element>` triggers an SDE.
/// 4. Specifying `default` on a complex `<xs:element>` referencing a named `<xs:complexType>`
///    triggers an SDE.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (`default` / `fixed` restrictions)
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default and Fixed Values)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[test]
fn test_wave_s1_p0_2_fixed_attribute_and_complex_default_rejection() {
    // Instantiate a single compiler shared across the positive HIR check below.
    let compiler = SchemaCompiler::compat();

    // 1. Valid simple element with xs:fixed sets both default_value and fixed_value in compiled IR.
    let fixed_ok = wrap_ogf_schema(r#"<xs:element name="f" type="xs:int" fixed="42"/>"#);
    let compiled = compiler.compile_hir_str(&fixed_ok).unwrap();
    let root_term = compiled.get_term(compiled.root_element_id()).unwrap();
    // Verify HIR lowering maps fixed="42" onto Element::default_value as DfdlValue::Int(42)
    // so that default/fixed value substitution and serialization behave uniformly.
    // Additionally, verify fixed_value() preserves the fixed constraint separately from default.
    let is_fixed_42 = matches!(
        &root_term.kind,
        TermKind::Element(el) if el.default_value == Some(DfdlValue::Int(42))
    );
    assert!(
        is_fixed_42,
        "expected Element with default Int(42), got {:?}",
        root_term.kind
    );
    // Verify resolved properties also preserve the fixed constraint for runtime validation.
    assert_eq!(
        root_term.properties.fixed_value(),
        Some(&DfdlValue::Int(42))
    );

    // Lower compiled HIR into the runtime semantic representation for parse/unparse checks.
    let semantic = dfdl_hir::SemanticLowerer::lower(compiled).unwrap();

    // Runtime parse enforcement under ValidationMode::Limited:
    // Feed ASCII text "99" (mismatching fixed="42") with MSB-first / big-endian bit reader defaults.
    let mut reader_bad = dfdl_core::io::BitReader::new(
        dfdl_core::io::SliceByteSource::new(b"99"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut parser_limited = dfdl_parser::ParserEngine::new(&semantic, &mut reader_bad);
    // Limited mode checks facet/fixed constraints and aborts parsing on fixed-value mismatch.
    parser_limited.set_validation_mode(dfdl_core::kernel::ValidationMode::Limited);
    let parse_err = parser_limited.parse_document().unwrap_err();
    assert!(alloc::format!("{}", parse_err).contains("fixed value '42'"));

    // Runtime parse under ValidationMode::Off:
    // Fixed-value validation is disabled, so "99" parses into an infoset document without errors.
    let mut reader_off = dfdl_core::io::BitReader::new(
        dfdl_core::io::SliceByteSource::new(b"99"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut parser_off = dfdl_parser::ParserEngine::new(&semantic, &mut reader_off);
    parser_off.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
    let doc_bad = parser_off.parse_document().unwrap();
    // Confirm Off mode suppresses both fatal errors and recorded validation diagnostics.
    assert!(parser_off.validation_errors().is_empty());

    // Runtime unparse enforcement under ValidationMode::Full:
    // Unparsing the mismatched infoset (99 != 42) into an in-memory sink must flag the violation.
    let mut writer = dfdl_core::io::BitWriter::new(
        dfdl_core::io::VecByteSink::new(),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut unparser = dfdl_unparser::UnparserEngine::new(&semantic, &mut writer);
    // Full validation checks fixed constraints during unparsing as well as parsing.
    unparser.set_validation_mode(dfdl_core::kernel::ValidationMode::Full);
    let unparse_res = unparser.unparse_document(&doc_bad);
    // Check either a returned Err or a recorded validation error on the unparser engine,
    // depending on whether Full mode fails fast or collects diagnostics.
    let unparse_err_msg = unparse_res
        .err()
        .map(|e| alloc::format!("{}", e))
        .or_else(|| {
            unparser
                .validation_errors()
                .first()
                .map(|e| alloc::format!("{}", e))
        });
    assert!(unparse_err_msg
        .as_deref()
        .is_some_and(|m| m.contains("fixed value '42'")));

    // 2. Both default and fixed on the same element -> SDE (mutually exclusive per XSD 1.0 & DFDL 1.0).
    let both_attrs =
        wrap_ogf_schema(r#"<xs:element name="b" type="xs:int" default="1" fixed="1"/>"#);
    assert_sde_contains(&both_attrs, "both 'default' and 'fixed'", "default+fixed");

    // 3. Inline complex element with fixed or default -> SDE (only simple-typed elements may carry default/fixed).
    let complex_fixed = wrap_ogf_schema(
        r#"<xs:element name="c" fixed="x"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#,
    );
    assert_sde_contains(
        &complex_fixed,
        "'default' or 'fixed' attribute is not allowed on complex element",
        "inline complex fixed",
    );

    // 4. Complex element via named complexType with default -> SDE (deferred type resolution must reject complex content).
    let named_complex_default = wrap_ogf_schema(
        r#"<xs:complexType name="CT"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
        <xs:element name="c" type="CT" default="x"/>"#,
    );
    assert_sde_contains(
        &named_complex_default,
        "'default' or 'fixed' attribute is not allowed on complex element",
        "named complex default",
    );
}

/// Verifies P0-3: Namespace resolution, local prefix scopes, unknown XSD types, and QName syntax.
///
/// Covers four resolution boundaries:
/// 1. Unprefixed user `simpleType` references resolve against the default `xmlns` when it matches
///    `targetNamespace`, even while `xs:` is bound separately.
/// 2. A locally scoped `xmlns:p="http://www.w3.org/2001/XMLSchema"` declared directly on a
///    self-closing `<xs:element>` resolves `type="p:int"` to `DfdlSimpleType::Int` after the
///    element's XML tag scope closes.
/// 3. Referencing a non-existent `xs:noSuchType` fails with an SDE even if a user-defined
///    complexType with the local name `noSuchType` exists in the schema.
/// 4. A QName containing multiple colons (`ex:ex:string`) fails as an invalid QName lexical value
///    regardless of whether `ex` is bound to a valid namespace URI.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces)
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) (QName Resolution)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`QName` datatype)
#[test]
fn test_wave_s1_p0_3_type_namespace_and_qname_resolution() {
    let compiler = SchemaCompiler::compat();

    // 1. Default xmlns points to targetNamespace while xs: carries XSD:
    // Unprefixed type="MyInt" must resolve in {urn:test} rather than being treated as built-in or no-namespace.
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

    // 2. Local xmlns:p bound directly on a self-closing xs:element:
    // Namespace bindings must be captured per element so deferred type binding still sees p -> XSD.
    let local_xsd_ns = wrap_ogf_schema(
        r#"<xs:element name="n" xmlns:p="http://www.w3.org/2001/XMLSchema" type="p:int"/>"#,
    );
    let compiled = compiler.compile_hir_str(&local_xsd_ns).unwrap();
    // Verify the compiled root element resolved p:int to the built-in DfdlSimpleType::Int.
    let root_kind = &compiled.get_term(compiled.root_element_id()).unwrap().kind;
    let is_int = matches!(
        root_kind,
        TermKind::Element(el) if el.type_ir == CompiledType::Simple(DfdlSimpleType::Int)
    );
    assert!(is_int, "expected simple Int element, got {:?}", root_kind);

    // 3. Non-existent XSD built-in type fails resolution even if a same-named user type exists in no-namespace:
    // type="xs:noSuchType" scopes to the XSD namespace and must not fall back to local "noSuchType".
    let unknown_xsd_type = wrap_ogf_schema(
        r#"<xs:complexType name="noSuchType"><xs:sequence/></xs:complexType>
        <xs:element name="r" type="xs:noSuchType"/>"#,
    );
    assert_sde_contains(
        &unknown_xsd_type,
        "No type definition found",
        "unknown xs type",
    );

    // 4. Malformed QName with multiple colons fails as invalid QName regardless of prefix URI binding:
    // XML Schema QName lexical syntax permits at most one colon separating NCName prefix and local name.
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
    assert_sde_contains(
        bad_qname,
        "is not a valid value for 'QName'",
        "multi-colon QName",
    );
}

/// Verifies P0-11 & P1-7: `<xs:documentation>` subtrees, `<xs:annotation>` attributes, and
/// non-DFDL `<xs:appinfo source="...">` blocks are skipped cleanly without side effects.
///
/// Places arbitrary nested `<dfdl:format>`, `<dfdl:unknownTag/>`, and `<xs:element>` nodes
/// inside `<xs:documentation>`, places `dfdl:` attributes on `<xs:annotation>` and
/// `<xs:appinfo>`, and puts `representation="binary"` inside a non-DFDL `<xs:appinfo>`
/// block (`source="http://www.ogf.org/dfdl/other"`). Asserts that only the genuine
/// `source="http://www.ogf.org/dfdl/"` block applies and the root element retains
/// `Representation::Text`.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (XML Schema Annotations)
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (`xs:appinfo` `source` attribute)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`xs:documentation` ignored)
/// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (Non-DFDL annotations ignored)
#[test]
fn test_wave_s1_p0_11_and_p1_7_documentation_and_appinfo_source() {
    let compiler = SchemaCompiler::compat();

    // Build a schema containing three ignored annotation decoys alongside one valid DFDL appinfo:
    // - dfdl:representation="binary" on <xs:annotation> (annotations are not schema components)
    // - <xs:documentation> containing unknown attributes and fake <xs:element>/<dfdl:unknownTag/>
    // - <xs:appinfo source="http://www.ogf.org/dfdl/other"> (non-DFDL source URI)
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

    // Compile to HIR and inspect resolved properties on the root element "r".
    let compiled = compiler.compile_hir_str(schema).unwrap();
    let root_props = &compiled
        .get_term(compiled.root_element_id())
        .unwrap()
        .properties;
    // The binary representation from the non-DFDL appinfo source and annotation attribute must NOT apply;
    // only the valid source="http://www.ogf.org/dfdl/" block sets Representation::Text.
    assert_eq!(root_props.representation, Representation::Text);
}

/// Verifies P0-12: Strict XML namespace validation on `<xs:schema>` and DFDL/XSD elements.
///
/// Confirms that:
/// 1. A root `<xs:schema>` element bound to a bogus namespace URI (`http://example.com/not-xsd`)
///    is rejected with an SDE indicating it is not `xs:schema`.
/// 2. Using `<dfdl:format>` without declaring `xmlns:dfdl` fails strict XML namespace parsing.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)
#[test]
fn test_wave_s1_p0_12_strict_namespaces() {
    // 1. Root element named xs:schema with wrong namespace URI must be rejected:
    // the compiler checks both local name ("schema") and expanded XSD namespace URI.
    let wrong_schema_ns = r#"<xs:schema xmlns:xs="http://example.com/not-xsd" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    assert_sde_contains(wrong_schema_ns, "is not xs:schema", "wrong schema ns");

    // 2. Unbound dfdl: prefix inside xs:appinfo must fail XML namespace resolution
    // rather than falling back to prefix-string matching without an xmlns:dfdl declaration.
    let unbound_prefix = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
      </xs:appinfo></xs:annotation>
      <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    assert!(
        SchemaCompiler::compat()
            .compile_str(unbound_prefix)
            .is_err(),
        "unbound dfdl prefix must fail strict XML namespace parsing"
    );
}

/// Verifies P0-13 & P0-14: `<dfdl:property>` child elements inside `<dfdl:escapeScheme>` and
/// strict type validation on `<dfdl:defineVariable/@type>`.
///
/// Covers:
/// - **P0-13**: Long-form `<dfdl:property>` syntax for `escapeKind`, `escapeCharacter`,
///   `escapeEscapeCharacter`, and empty `extraEscapedCharacters` inside `<dfdl:escapeScheme>`,
///   verified via compiled `escape_scheme` properties on the referencing element.
/// - **P0-14**: Rejection of unsupported XSD/non-DFDL variable types (`xs:ID`, `xs:anyType`)
///   on `<dfdl:defineVariable/@type>` as Schema Definition Errors.
///
/// # Normative References
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Long Form / `dfdl:property` Syntax)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:defineEscapeScheme` and `dfdl:escapeScheme`)
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:defineVariable`)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Scheme Properties)
#[test]
fn test_wave_s1_p0_13_and_p0_14_escape_property_and_define_variable_type() {
    let compiler = SchemaCompiler::compat();

    // P0-13: Escape scheme configured via <dfdl:property> child elements (element-value syntax),
    // including an explicitly empty <dfdl:property name="extraEscapedCharacters"></dfdl:property>.
    // Per DFDL §7.6 & §13.2.1, escapeCharacter="\" with escapeEscapeCharacter="\" enables
    // backslash-escaping of delimiters and escape characters on the referencing text element.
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
    // Inspect resolved escape_scheme on the root element referencing "esProp" via escapeSchemeRef.
    let es_opt = compiled
        .get_term(compiled.root_element_id())
        .unwrap()
        .properties
        .escape_scheme
        .as_ref();
    // Confirm the escape scheme resolved and parsed escapeCharacter="\" from <dfdl:property>.
    assert!(es_opt.is_some(), "escape scheme should be compiled");
    assert_eq!(es_opt.unwrap().escape_character.as_deref(), Some("\\"));

    // P0-14: Invalid/unsupported XSD simple type xs:ID on defineVariable @type -> SDE
    // (xs:ID is an XML attribute-identity type outside the DFDL simple type subset).
    let bad_var_type = wrap_ogf_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineVariable name="bad" type="xs:ID" defaultValue="abc"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>"#,
    );
    assert_sde_contains(
        &bad_var_type,
        "Unsupported or invalid type",
        "defineVariable xs:ID",
    );

    // P0-14: Complex/ur-type xs:anyType on defineVariable @type -> SDE
    // (DFDL variables may only hold supported simple types, never xs:anyType).
    let any_var_type = wrap_ogf_schema(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineVariable name="bad2" type="xs:anyType"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>"#,
    );
    assert_sde_contains(
        &any_var_type,
        "Unsupported or invalid type",
        "defineVariable xs:anyType",
    );
}

/// Verifies P0-16, P0-17, and P0-18: ComplexType model group multiplicity, `"restriction"`
/// element name disambiguation, top-level definition naming, and direct model group rejection.
///
/// Covers:
/// - **P0-16**: A named `<xs:complexType>` containing more than one model group (`<xs:sequence>`
///   plus `<xs:choice>`) is rejected.
/// - **P0-17**: An `<xs:element name="restriction">` containing an inline `<xs:simpleType>`
///   with `<xs:restriction base="xs:int">` compiles cleanly without confusing the element's
///   closing tag or state machine with XSD's `<xs:restriction>` node.
/// - **P0-18**: Unnamed top-level `<xs:group>`, `<xs:complexType>`, and `<xs:simpleType>`
///   definitions, as well as placing `<xs:sequence>` directly inside `<xs:element>` without an
///   enclosing `<xs:complexType>`, are rejected as SDEs.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Allowed XSD components)
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex Types and Model Groups)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[test]
fn test_wave_s1_p0_16_to_p0_18_structure_boundaries() {
    let compiler = SchemaCompiler::compat();

    // P0-16: Named complexType with >1 model group (sequence + choice) is invalid XML Schema / DFDL;
    // a complexType content model allows at most a single model group particle.
    let multi_group_ct = wrap_ogf_schema(
        r#"<xs:complexType name="CT">
          <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
          <xs:choice><xs:element name="b" type="xs:string"/></xs:choice>
        </xs:complexType>
        <xs:element name="r" type="CT"/>"#,
    );
    assert!(
        compiler.compile_str(&multi_group_ct).is_err(),
        "complexType with >1 model group must fail"
    );

    // P0-17: Element named "restriction" must not confuse parse_element_node when enclosing an xs:restriction facet;
    // the compiler must match on XSD element tags rather than element @name attribute strings.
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
    // Confirm the compiled root element preserved its local name "restriction".
    let term = compiled.get_term(compiled.root_element_id()).unwrap();
    assert_eq!(term.name.local_name, "restriction");

    // P0-18a: Top-level xs:group without @name -> SDE (only named global groups are valid top-level defs).
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:group><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:group><xs:element name="r" type="xs:string"/>"#,
        ),
        "requires a 'name'",
        "unnamed top-level xs:group",
    );
    // P0-18b: Top-level xs:complexType without @name -> SDE (anonymous complexTypes are only valid inline under xs:element).
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType><xs:element name="r" type="xs:string"/>"#,
        ),
        "requires a 'name'",
        "unnamed top-level xs:complexType",
    );
    // P0-18c: Top-level xs:simpleType without @name -> SDE (anonymous simpleTypes are only valid inline under xs:element/restriction).
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType><xs:element name="r" type="xs:string"/>"#,
        ),
        "requires a 'name'",
        "unnamed top-level xs:simpleType",
    );
    // P0-18d: Direct xs:sequence directly under xs:element (missing xs:complexType wrapper) -> SDE.
    // XSD 1.0 and DFDL §5.3 require model groups inside an element to be wrapped in <xs:complexType>.
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:element>"#,
        ),
        "xs:complexType",
        "direct xs:sequence under xs:element",
    );
}

/// Verifies P1-8 through P1-15: DFDL annotation attribute rules, Table 10 placement,
/// DFDL-7-015R multiplicity, short/long form constraints, unknown properties/elements, and
/// `<dfdl:assert>` / `<dfdl:discriminator>` validation.
///
/// Exercises:
/// - **P1-8**: Rejecting `dfdl:`-prefixed attributes on DFDL annotation elements
///   (`<dfdl:format>`, `<dfdl:defineVariable>`, `<dfdl:property>`).
/// - **P1-10**: Enforcing Table 10 host-component placement (`<dfdl:sequence>` on
///   `<xs:element>`, `<dfdl:format>` on `<xs:element>`, `<dfdl:setVariable>` on `<xs:schema>`).
/// - **P1-11**: Enforcing DFDL-7-015R (at most one format annotation per schema component).
/// - **P1-12 / P1-13**: Rejecting short-form properties on `<xs:schema>`, `<xs:complexType>`,
///   and `<xs:restriction>`, and rejecting simultaneous short-form `dfdl:ref` and long-form
///   `<dfdl:simpleType ref="..."/>` on `<xs:simpleType>`.
/// - **P1-14**: Rejecting unknown DFDL properties (`dfdl:nonExistentProp`) and unknown
///   `<dfdl:*>` annotation elements (`<dfdl:unknownAnnotation/>`).
/// - **P1-15**: Validating `<dfdl:assert>` and `<dfdl:discriminator>` attributes (`test`
///   non-emptiness, `testKind`, `failureType`, and forbidding `testPattern` when
///   `testKind="expression"`).
///
/// # Normative References
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (DFDL Annotation Elements / Table 10)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Short, Long, and Attribute Forms)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (DFDL Property Syntax)
#[test]
fn test_wave_s1_p1_8_to_p1_15_annotations_and_assertions() {
    // P1-8: Reject dfdl:-prefixed attributes on DFDL annotation elements (per DFDL §7.2 / §8.1,
    // attributes on DFDL elements like <dfdl:format>, <dfdl:defineVariable>, and <dfdl:property>
    // must be unprefixed; dfdl:-prefixed attributes are short-form properties on XSD components only).
    // Case P1-8a: dfdl:representation on <dfdl:format> -> SDE.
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
    // Case P1-8b: dfdl:name on <dfdl:defineVariable> -> SDE.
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
    // Case P1-8c: dfdl:name on <dfdl:property> -> SDE.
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

    // P1-10: Table 10 placement violations (annotation element mismatched with host XSD component).
    // DFDL §7.1 Table 10 strictly maps each <dfdl:*> annotation element to its valid XSD hosts.
    // Case P1-10a: <dfdl:sequence> placed inside <xs:element> instead of <xs:sequence> -> SDE.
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
    // Case P1-10b: <dfdl:format> placed on <xs:element> -> SDE
    // (<dfdl:format> is valid only on <xs:schema> or as the child of <dfdl:defineFormat>).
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
    // Case P1-10c: <dfdl:setVariable> placed directly on <xs:schema> -> SDE
    // (variable assignments execute at component boundaries: element, sequence, choice, or group).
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

    // P1-11: DFDL-7-015R enforces at most one format annotation per schema component
    // (multiple <dfdl:element> or <dfdl:format> siblings in appinfo cannot be merged).
    // Case P1-11a: Two <dfdl:element> annotations on a single <xs:element> -> SDE.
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
    // Case P1-11b: Two <dfdl:format> annotations on <xs:schema> -> SDE.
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

    // P1-12/P1-13: Short-form attributes banned on schema/complexType/restriction, plus short+long ref overlap on simpleType.
    // DFDL §7.2 allows short-form dfdl:* attributes only on element, sequence, choice, group, and simpleType.
    // Case P1-12a: Short-form dfdl:representation on <xs:schema> (must use <dfdl:format> in appinfo) -> SDE.
    assert_sde_contains(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" dfdl:representation="text">
          <xs:element name="r" type="xs:string"/>
        </xs:schema>"#,
        "Short-form DFDL property",
        "short form on xs:schema",
    );
    // Case P1-12b: Short-form dfdl:initiator on <xs:complexType> (properties belong on element or sequence) -> SDE.
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:element name="r"><xs:complexType dfdl:initiator="["><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#,
        ),
        "Short-form DFDL property",
        "short form on xs:complexType",
    );
    // Case P1-12c: Short-form dfdl:lengthKind on <xs:restriction> (properties belong on simpleType or element) -> SDE.
    assert_sde_contains(
        &wrap_ogf_schema(
            r#"<xs:simpleType name="ST"><xs:restriction base="xs:string" dfdl:lengthKind="explicit"/></xs:simpleType><xs:element name="r" type="ST"/>"#,
        ),
        "Short-form DFDL property",
        "short form on xs:restriction",
    );
    // Case P1-13: Simultaneous short-form dfdl:ref="F" and long-form <dfdl:simpleType ref="F"/> on <xs:simpleType> -> SDE
    // (a component may specify at most one format reference across short and long forms).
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

    // P1-14: Unknown DFDL properties and unknown <dfdl:*> annotation elements rejected as SDEs
    // so typos in property names or annotation tags never silently fall back to defaults.
    // Case P1-14a: Unknown short-form DFDL property attribute on <xs:element> -> SDE.
    assert_sde_contains(
        &wrap_ogf_schema(r#"<xs:element name="r" type="xs:string" dfdl:nonExistentProp="1"/>"#),
        "Unknown DFDL property",
        "unknown DFDL property",
    );
    // Case P1-14b: Unknown element in the DFDL namespace inside <xs:appinfo> -> SDE.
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

    // P1-15: <dfdl:assert> and <dfdl:discriminator> attribute/body consistency validation.
    // Per DFDL §7.3 / §7.4, testKind defaults to "expression" (requiring a non-empty test
    // expression in @test or element text) and is mutually exclusive with @testPattern.
    // Case P1-15a: testKind="expression" with empty test="" attribute (and empty element body) -> SDE.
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
    // Case P1-15b: Unrecognized testKind value ("bogus"; only "expression" and "pattern" are valid) -> SDE.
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
    // Case P1-15c: Unrecognized failureType value ("bogus"; only "processingError" and "recoverableError" are valid) -> SDE.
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
    // Case P1-15d: testPattern attribute provided when testKind="expression" (mutually incompatible) -> SDE.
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
