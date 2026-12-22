//! Unit and integration tests for XSD simple-type facets, schema-location resolution,
//! DFDL annotation directives, and `dfdlx:repType` compilation semantics.
//!
//! # Role in Architecture
//!
//! This test module lives under `dfdl_schema::compiler::tests` and validates two
//! complementary layers of schema compilation:
//! - Direct unit tests for compiler helper functions such as
//!   `validate_simple_type_facets` and `resolve_schema_location`.
//! - End-to-end compilation tests using `SchemaCompiler::compile_str`,
//!   `SchemaCompiler::compile_str_with_resolver`, and `SchemaCompiler::compile_hir_str`
//!   (plus `SemanticLowerer`, `ParserEngine`, and `UnparserEngine` round-trips) to
//!   verify Schema Definition Error (SDE) diagnostics and lowered runtime metadata.
//!
//! # Key Invariants Tested
//!
//! - XSD Part 2 facet applicability (`pattern`, `minLength`, `maxLength`,
//!   `totalDigits`, `fractionDigits`, and inclusive/exclusive numeric bounds) and
//!   policy-controlled restriction checks (`InvalidRestrictionPolicy`).
//! - RFC 3986 / XSD `schemaLocation` normalization across rooted paths, relative
//!   paths with `.` and `..`, URI schemes, and mismatched `<xs:import>` namespaces.
//! - DFDL 1.0 structural rules: `DFDL-14-007R` empty delimited sequences,
//!   `dfdl:hiddenGroupRef` restrictions on `<xs:complexType>` and `<xs:group>`,
//!   duplicate top-level component rejection, and `dfdl:outputValueCalc` vs.
//!   `dfdlx:repType` mutual exclusion.
//! - DFDL 1.0 annotation syntax and semantics: `<dfdl:defineFormat>`,
//!   `<dfdl:format>` / `<dfdl:property>` body text, `<dfdl:defineVariable>`
//!   directions (`parseOnly`, `unparseOnly`, `both`), `<dfdl:setVariable>`,
//!   `<dfdl:assert>`, and `<dfdl:discriminator>`.
//! - Daffodil `dfdlx:repType` / `dfdlx:repValues` / `dfdlx:repValueRanges` validation
//!   and single-authority bit-length propagation over outer `<dfdl:format>` defaults.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Types & Facets)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Syntax of DFDL Annotations)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Core Properties, Formats, Variables, Asserts)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties & Prefix Lengths)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Properties)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups & `hiddenGroupRef`)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Schema Composition & Identity)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets)

use super::*;

/// Verifies simple-type facet applicability and validation rules per XSD Part 2 and DFDL 1.0.
///
/// Directly exercises `validate_simple_type_facets` across type-specific facet matrices
/// and `InvalidRestrictionPolicy` modes:
/// - `pattern` on non-string primitives (`xs:int`) under `Error` vs. `Validate` policies.
/// - `minLength` and `maxLength` rejection on numeric/boolean types and acceptance on
///   `xs:string` and `xs:hexBinary`.
/// - `fractionDigits` restriction to `xs:decimal` (rejected on `xs:int`).
/// - `totalDigits` restriction to `xs:decimal` and integer-derived types, plus lexical
///   validation rejecting zero (`"0"`) and non-numeric strings (`"abc"`).
///
/// # Test Cases
///
/// 1. `pattern` on `xs:int` under `InvalidRestrictionPolicy::Error` -> `Err(SchemaDefinition)`.
/// 2. `pattern` on `xs:int` under `InvalidRestrictionPolicy::Validate` -> `Ok(())`.
/// 3. `minLength` on `xs:int` and `maxLength` on `xs:boolean` -> `Err(SchemaDefinition)`.
/// 4. `minLength` on `xs:string` and `maxLength` on `xs:hexBinary` -> `Ok(())`.
/// 5. `fractionDigits` on `xs:int` -> `Err` vs. `xs:decimal` -> `Ok`.
/// 6. `totalDigits` on `xs:string`, `"0"`, and `"abc"` -> `Err(SchemaDefinition)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_validate_simple_type_facets_comprehensive() {
    // 1. Pattern restriction on non-string type with policy=Error fails with SchemaDefinition.
    // Arrange: attach a regex `pattern` facet to a property store for `xs:int`.
    let mut props_pat = PropertyStore::new();
    let _ = props_pat.set_property("pattern", "[0-9]+");
    // Act: validate under strict `InvalidRestrictionPolicy::Error`.
    let res_pat_err = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_pat,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    // Assert: compiler rejects pattern restrictions on non-string types under strict policy.
    assert!(res_pat_err.is_err());
    assert!(res_pat_err
        .unwrap_err()
        .message
        .as_str()
        .contains("Pattern restriction is only allowed on types derived from string"));

    // Pattern restriction allowed on non-string with policy=Validate or Ignore.
    // Act & Assert: `Validate` defers non-string pattern checking to runtime validation.
    // Under non-Error policies, `validate_simple_type_facets` permits the regex facet to pass lowering.
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_pat,
        "testInt",
        InvalidRestrictionPolicy::Validate,
    )
    .is_ok());

    // 2. minLength / maxLength invalid for non-string / non-hexBinary types.
    // Arrange: set `minLength` on an `xs:int` element.
    // Note: length constraining facets are only meaningful for character/octet-sequence primitives.
    let mut props_min = PropertyStore::new();
    let _ = props_min.set_property("minLength", "5");
    // Act & Assert: `minLength` is rejected for `DfdlSimpleType::Int`.
    let res_min = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_min,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    // Assert: verify both error status and diagnostic naming `'minLength'` and `'Int'`.
    assert!(res_min.is_err());
    assert!(res_min
        .unwrap_err()
        .message
        .as_str()
        .contains("Facet 'minLength' is not valid for type 'Int'"));

    // Arrange: set `maxLength` on an `xs:boolean` element.
    let mut props_max = PropertyStore::new();
    let _ = props_max.set_property("maxLength", "10");
    // Act & Assert: `maxLength` is rejected for `DfdlSimpleType::Boolean`.
    let res_max = validate_simple_type_facets(
        DfdlSimpleType::Boolean,
        &props_max,
        "testBool",
        InvalidRestrictionPolicy::Error,
    );
    // Assert: verify diagnostic names `'maxLength'` and `'Boolean'`.
    assert!(res_max.is_err());
    assert!(res_max
        .unwrap_err()
        .message
        .as_str()
        .contains("Facet 'maxLength' is not valid for type 'Boolean'"));

    // minLength / maxLength valid for String and HexBinary.
    // Act & Assert: length facets are accepted on character strings (chars) and hexBinary (bytes).
    assert!(validate_simple_type_facets(
        DfdlSimpleType::String,
        &props_min,
        "testStr",
        InvalidRestrictionPolicy::Error,
    )
    .is_ok());
    // `xs:hexBinary` measures `maxLength` in octets (bytes) per XSD Part 2 §4.3.3.
    assert!(validate_simple_type_facets(
        DfdlSimpleType::HexBinary,
        &props_max,
        "testHex",
        InvalidRestrictionPolicy::Error,
    )
    .is_ok());

    // 3. fractionDigits only valid for Decimal.
    // Arrange: set `fractionDigits` to 2.
    let mut props_frac = PropertyStore::new();
    let _ = props_frac.set_property("fractionDigits", "2");
    // Act & Assert: rejected on `Int` (non-zero fractionDigits is invalid outside `Decimal`).
    let res_frac = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_frac,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    // Assert: error mentions invalid `fractionDigits` for `'Int'`.
    assert!(res_frac.is_err());
    assert!(res_frac
        .unwrap_err()
        .message
        .as_str()
        .contains("Facet 'fractionDigits' is not valid for type 'Int'"));

    // Act & Assert: accepted on `DfdlSimpleType::Decimal` (arbitrary-precision decimal).
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Decimal,
        &props_frac,
        "testDec",
        InvalidRestrictionPolicy::Error,
    )
    .is_ok());

    // 4. totalDigits only valid for Decimal and integer-derived types.
    // Arrange: set `totalDigits` to 4 and test against `xs:string`.
    let mut props_tot = PropertyStore::new();
    let _ = props_tot.set_property("totalDigits", "4");
    // Act & Assert: `totalDigits` is not valid on `String`.
    let res_tot_str = validate_simple_type_facets(
        DfdlSimpleType::String,
        &props_tot,
        "testStr",
        InvalidRestrictionPolicy::Error,
    );
    // Assert: error mentions invalid `totalDigits` for `'String'`.
    assert!(res_tot_str.is_err());
    assert!(res_tot_str
        .unwrap_err()
        .message
        .as_str()
        .contains("Facet 'totalDigits' is not valid for type 'String'"));

    // totalDigits = 0 must fail per XSD Part 2 positiveInteger value space (>= 1).
    let mut props_tot_zero = PropertyStore::new();
    let _ = props_tot_zero.set_property("totalDigits", "0");
    // Act & Assert: verify explicit error for non-positive `totalDigits`.
    let res_tot_zero = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_tot_zero,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    // Assert: diagnostic states `totalDigits` must be strictly greater than zero.
    assert!(res_tot_zero.is_err());
    assert!(res_tot_zero
        .unwrap_err()
        .message
        .as_str()
        .contains("must be a positive integer greater than 0"));

    // totalDigits = non-integer must fail lexical parsing.
    let mut props_tot_bad = PropertyStore::new();
    let _ = props_tot_bad.set_property("totalDigits", "abc");
    // Act & Assert: verify lexical error message for non-integer `totalDigits`.
    let res_tot_bad = validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props_tot_bad,
        "testInt",
        InvalidRestrictionPolicy::Error,
    );
    // Assert: diagnostic states `"abc"` is not a valid positive integer.
    assert!(res_tot_bad.is_err());
    assert!(res_tot_bad
        .unwrap_err()
        .message
        .as_str()
        .contains("not a valid positive integer"));
}

/// Verifies RFC 3986 and W3C XML Schema relative and absolute `schemaLocation` resolution.
///
/// Covers all path-normalization branches in `resolve_schema_location`:
/// - Absolute filesystem targets (`/abs/...`) and explicit URI schemes (`http://`, `urn:`)
///   returned verbatim without base resolution.
/// - Missing base (`None`) or slash-less base filenames (`"noslash.xsd"`) falling back to
///   the raw target string.
/// - Relative sibling, parent (`..`), and current-directory (`.`) segments resolved against
///   both rooted (`/root/sub/schema.xsd`) and relative (`root/sub/schema.xsd`) base paths.
///
/// # Invariants Verified
///
/// - Leading `/` on `base_loc` is preserved when normalizing relative targets; relative
///   `base_loc` remains relative without synthesizing a leading `/`.
/// - Parent-directory traversal (`..`) pops segments cleanly; `.` segments are elided.
/// - Rooted targets (`/...`) and explicit URI schemes (`http://`, `urn:`) short-circuit
///   before directory normalization.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:import` / `xs:include` `schemaLocation`)
#[test]
fn test_resolve_schema_location_edge_cases() {
    // Absolute paths return unchanged regardless of the enclosing schema's base location.
    assert_eq!(
        resolve_schema_location(Some("/base/dir/schema.xsd"), "/abs/path/other.xsd"),
        "/abs/path/other.xsd"
    );

    // Explicit URI schemes (`http://`, `urn:`) bypass base-directory resolution and return unchanged.
    assert_eq!(
        resolve_schema_location(Some("/base/dir/schema.xsd"), "http://example.com/other.xsd"),
        "http://example.com/other.xsd"
    );
    assert_eq!(
        resolve_schema_location(Some("/base/dir/schema.xsd"), "urn:dfdl:other"),
        "urn:dfdl:other"
    );

    // A `None` base location has no directory context, so target returns verbatim.
    assert_eq!(
        resolve_schema_location(None, "relative.xsd"),
        "relative.xsd"
    );

    // A bare base filename without `/` has no directory prefix, so target returns verbatim.
    assert_eq!(
        resolve_schema_location(Some("noslash.xsd"), "relative.xsd"),
        "relative.xsd"
    );

    // Normal relative path resolution strips the base filename and appends the target.
    assert_eq!(
        resolve_schema_location(Some("/root/sub/schema.xsd"), "other.xsd"),
        "/root/sub/other.xsd"
    );

    // Relative path with parent traversal (`..`) pops one directory segment from the base.
    assert_eq!(
        resolve_schema_location(Some("/root/sub/schema.xsd"), "../sibling.xsd"),
        "/root/sibling.xsd"
    );

    // Relative path with current-directory marker (`.`) elides `.` cleanly.
    assert_eq!(
        resolve_schema_location(Some("/root/sub/schema.xsd"), "./nested/other.xsd"),
        "/root/sub/nested/other.xsd"
    );

    // Relative base directory preserves relative output (does not prepend a leading `/`).
    assert_eq!(
        resolve_schema_location(Some("root/sub/schema.xsd"), "other.xsd"),
        "root/sub/other.xsd"
    );
}

/// Verifies `DFDL-14-007R`: a complex type's model group cannot be an empty sequence when delimited.
///
/// Compiles a minimal schema containing an `<xs:element>` whose `<xs:complexType>` wraps
/// an empty `<xs:sequence/>` under `dfdl:lengthKind="delimited"`, and asserts that
/// compilation fails with a `SchemaDefinition` diagnostic referencing `DFDL-14-007R`.
///
/// # Rationale
///
/// Per DFDL 1.0 §14, a complex element with `dfdl:lengthKind="delimited"` and an empty
/// `<xs:sequence/>` has no child content or framing delimiters to bound its extent,
/// which is rejected statically during schema compilation.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
#[test]
fn test_dfdl_14_007r_empty_sequence_restriction() {
    // Arrange: define a complex element with an empty `<xs:sequence/>` and delimited framing.
    // The default `<dfdl:format>` applies `representation="text"` and `lengthKind="delimited"`.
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

    // Act: compile the schema string via `SchemaCompiler`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(schema_xml);
    // Assert: compilation fails with the DFDL-14-007R empty-sequence diagnostic.
    assert!(res.is_err());
    // Extract the `DFDLError` and check that its diagnostic message cites rule `DFDL-14-007R`.
    let err = res.unwrap_err();
    assert!(
        err.message.as_str().contains("DFDL-14-007R"),
        "Expected error message mentioning DFDL-14-007R, got: {}",
        err.message.as_str()
    );
}

/// Verifies `SchemaCompiler` builder flags, facet boundary errors, and duplicate/hiddenGroupRef diagnostics.
///
/// Exercises eight distinct compiler scenarios:
/// 1. Fluent compiler configuration builders (`with_check_delimiter_encoding`,
///    `with_require_encoding_error_policy`, `with_max_occurs_bounds`,
///    `with_require_text_bidi`, `with_require_floating`) and `allow_expression_result_coercion`.
/// 2. Mutually exclusive `minInclusive` + `minExclusive` on the same simple type.
/// 3. Mutually exclusive `maxInclusive` + `maxExclusive` on the same simple type.
/// 4. Out-of-range facet value (`300` on `xs:byte`, whose signed 8-bit range is `[-128, 127]`).
/// 5. Duplicate top-level `<xs:element>` declarations.
/// 6. Duplicate named `<xs:group>` definitions.
/// 7. Duplicate named `<xs:complexType>` definitions.
/// 8. Illegal `dfdl:hiddenGroupRef` directly on a `<xs:complexType>`'s `<xs:sequence>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_facet_validation_and_compiler_configuration_coverage() {
    // 1. Compiler configuration options: exercise builder setters and default coercion flag.
    // Arrange: chain every optional strictness/bounds flag onto a fresh `SchemaCompiler`.
    let compiler = SchemaCompiler::compat()
        .with_check_delimiter_encoding(false)
        .with_require_encoding_error_policy(true)
        .with_max_occurs_bounds(Some(10))
        .with_require_text_bidi(true)
        .with_require_floating(true);
    // Assert: expression result coercion defaults to enabled (`true`) unless explicitly disabled.
    assert!(compiler.allow_expression_result_coercion());

    // 2. Both minInclusive and minExclusive specified on the same restriction -> SDE.
    // Per XSD Part 2 §4.3.7-4.3.9, inclusive and exclusive lower bounds are mutually exclusive.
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
    // Act & Assert: lower-bound facet conflict fails compilation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_both_min)
        .is_err());

    // 3. Both maxInclusive and maxExclusive specified on the same restriction -> SDE.
    // Per XSD Part 2 §4.3.7-4.3.8, inclusive and exclusive upper bounds cannot coexist.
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
    // Act & Assert: upper-bound facet conflict fails compilation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_both_max)
        .is_err());

    // 4. Facet value exceeding type capacity (300 exceeds signed 8-bit xs:byte max of 127).
    // Signed 8-bit `xs:byte` only represents values in `[-128, 127]`.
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
    // Act & Assert: out-of-range byte facet fails compilation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_bad_byte)
        .is_err());

    // 5. Duplicate top-level element definition error -> SDE.
    // Global element declarations share a single symbol table per target namespace.
    let schema_dup_elem = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="dup" type="xs:int"/>
  <xs:element name="dup" type="xs:int"/>
</xs:schema>"#;
    // Act & Assert: verify duplicate element diagnostic reports `"dup"`.
    let err_dup_elem = SchemaCompiler::compat()
        .compile_str(schema_dup_elem)
        .unwrap_err();
    assert!(err_dup_elem
        .message
        .as_str()
        .contains("More than one definition for name: dup"));

    // 6. Duplicate named group definition error -> SDE.
    // Named `<xs:group>` definitions must have unique local names within a namespace.
    let schema_dup_grp = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="root"><xs:complexType><xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence></xs:complexType></xs:element>
  <xs:group name="dupGrp"><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:group>
  <xs:group name="dupGrp"><xs:sequence><xs:element name="y" type="xs:int"/></xs:sequence></xs:group>
</xs:schema>"#;
    // Act & Assert: verify duplicate group diagnostic reports `"dupGrp"`.
    let err_dup_grp = SchemaCompiler::compat()
        .compile_str(schema_dup_grp)
        .unwrap_err();
    assert!(err_dup_grp
        .message
        .as_str()
        .contains("More than one definition for name: dupGrp"));

    // 7. Duplicate named complexType definition error -> SDE.
    // Named `<xs:complexType>` and `<xs:simpleType>` definitions share the type symbol space.
    let schema_dup_ct = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:element name="root" type="dupCT"/>
  <xs:complexType name="dupCT"><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:complexType>
  <xs:complexType name="dupCT"><xs:sequence><xs:element name="y" type="xs:int"/></xs:sequence></xs:complexType>
</xs:schema>"#;
    // Act & Assert: verify duplicate complexType diagnostic reports `"dupCT"`.
    let err_dup_ct = SchemaCompiler::compat()
        .compile_str(schema_dup_ct)
        .unwrap_err();
    assert!(err_dup_ct
        .message
        .as_str()
        .contains("More than one definition for name: dupCT"));

    // 8. Complex type sequence with hiddenGroupRef -> SDE (hiddenGroupRef belongs on a group ref inside a sequence).
    // DFDL 1.0 §14.5 only permits `dfdl:hiddenGroupRef` on an `<xs:sequence>` nested inside another model group,
    // not as the top-level model group directly owned by an `<xs:complexType>`.
    let schema_ct_hidden = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="binary"/></xs:appinfo></xs:annotation>
  <xs:group name="hGrp"><xs:sequence><xs:element name="h" type="xs:int"/></xs:sequence></xs:group>
  <xs:element name="root" type="ctWithHidden"/>
  <xs:complexType name="ctWithHidden">
    <xs:sequence dfdl:hiddenGroupRef="hGrp"/>
  </xs:complexType>
</xs:schema>"#;
    // Act & Assert: verify SDE forbids `hiddenGroupRef` on complexType's own sequence.
    let err_ct_h = SchemaCompiler::compat()
        .compile_str(schema_ct_hidden)
        .unwrap_err();
    assert!(err_ct_h
        .message
        .as_str()
        .contains("A complex type cannot have a sequence with a hiddenGroupRef"));
}

/// Comprehensive test exercising `SchemaCompiler` annotation and facet parsing paths.
///
/// Covers:
/// 1. Zoned `dfdl:textNumberRep="zoned"` validation requiring a `+` sign indicator at
///    the beginning or end of `dfdl:textNumberPattern` on signed simple types.
/// 2. Facet lexical parsing errors on `xs:long` (`minInclusive`) and `xs:unsignedLong` (`maxInclusive`).
/// 3. Global `<dfdl:defineVariable>` with `<dfdl:format>` containing nested `<dfdl:property>`
///    element body text (`separator`).
/// 4. Element-level `<dfdl:setVariable>` and `<dfdl:assert testKind="pattern" testPattern="..."/>`.
/// 5. Nested `<xs:choice>` containing both an inner `<xs:sequence>` and an inner `<xs:choice>`.
///
/// # Why These Cases Matter
///
/// - Zoned decimal fields encode sign overpunch in the leading or trailing digit; omitting
///   `+` from `dfdl:textNumberPattern` leaves the sign position ambiguous on signed integers.
/// - `<dfdl:property name="separator">,</dfdl:property>` tests long-form property syntax
///   whose value is stored as XML element character data rather than an XML attribute.
/// - Nesting `<xs:sequence>` and `<xs:choice>` inside an outer `<xs:choice>` exercises
///   recursive format-property propagation across anonymous model groups.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`dfdl:property` Element Syntax)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:defineVariable`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation)
#[test]
fn test_schema_compiler_extended_coverage() {
    // 1. Zoned textNumberRep without `+` sign indicator on signed integer (`xs:int`) -> SDE.
    // Signed types using `textNumberRep="zoned"` require an explicit leading or trailing `+`.
    let schema_zoned_bad = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:format representation="text" lengthKind="delimited"/></xs:appinfo></xs:annotation>
  <xs:element name="root" type="xs:int" dfdl:textNumberRep="zoned" dfdl:textNumberPattern="000"/>
</xs:schema>"#;
    // Act & Assert: zoned pattern missing `+` fails compilation with explicit pattern guidance.
    let err_zoned = SchemaCompiler::compat()
        .compile_str(schema_zoned_bad)
        .unwrap_err();
    assert!(err_zoned
        .message
        .as_str()
        .contains("textNumberPattern must have '+' at the beginning or end"));

    // 2. Facet parsing failures on signed `xs:long` and unsigned `xs:unsignedLong` restrictions.
    // Verifies 64-bit signed (`i64`) lexical parsing failure path in range-facet validation.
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
    // Act & Assert: non-numeric `xs:long` bound fails compilation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_bad_long)
        .is_err());

    // Verifies 64-bit unsigned (`u64`) lexical parsing failure path in range-facet validation.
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
    // Act & Assert: non-numeric `xs:unsignedLong` bound fails compilation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_bad_ulong)
        .is_err());

    // 3. Global format with defineVariable, `<dfdl:property>` body text, setVariable, pattern assert,
    //    and nested sequence/choice model groups.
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
    // Act & Assert: rich annotations and nested choice/sequence groups compile cleanly.
    let compiled = SchemaCompiler::compat().compile_str(schema_rich_annotations);
    assert!(compiled.is_ok());
}

/// Deep unit tests for `validate_simple_type_facets` relational and numeric-range checks.
///
/// Covers error paths under `InvalidRestrictionPolicy::Error` and `InvalidRestrictionPolicy::Validate`:
/// - `pattern` rejected on non-string primitives under `InvalidRestrictionPolicy::Error`.
/// - `minLength` / `maxLength` rejected on `xs:int`.
/// - `fractionDigits` rejected on `xs:int`; `totalDigits` rejected on `xs:string`, `"0"`, and `"abc"`.
/// - Cross-facet inconsistencies: `fractionDigits > totalDigits` and `minLength > maxLength`.
/// - Mutually exclusive lower (`minInclusive` + `minExclusive`) and upper (`maxInclusive` + `maxExclusive`) bounds.
/// - `"NaN"` / `"nan"` rejected in range facets, and signed/unsigned integer width overflows
///   across `Byte`, `Short`, `Int`, `UnsignedByte`, `UnsignedShort`, and `UnsignedInt`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.3 constraining facets)
#[test]
fn test_simple_type_facet_validations_deep() {
    let mut props = PropertyStore::new();

    // Pattern restriction only allowed on types derived from string (with InvalidRestrictionPolicy::Error).
    // Arrange: populate `"pattern"` and assert strict `Error` policy rejects `DfdlSimpleType::Int`.
    props.set_property("pattern", "[0-9]+").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &props,
        "e1",
        InvalidRestrictionPolicy::Error
    )
    .is_err());

    // minLength on non-string/hexBinary fails even under Validate policy.
    // Arrange & Act: `"minLength"` is structurally invalid on numeric `xs:int`.
    let mut p2 = PropertyStore::new();
    p2.set_property("minLength", "2").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p2,
        "e2",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // maxLength on non-string/hexBinary fails even under Validate policy.
    // Arrange & Act: `"maxLength"` is structurally invalid on numeric `xs:int`.
    let mut p3 = PropertyStore::new();
    p3.set_property("maxLength", "5").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p3,
        "e3",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // fractionDigits on non-decimal (`xs:int` with non-zero fractionDigits) fails.
    // Arrange & Act: non-zero `fractionDigits` requires `xs:decimal`.
    let mut p4 = PropertyStore::new();
    p4.set_property("fractionDigits", "2").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p4,
        "e4",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // totalDigits on non-decimal/integer (`xs:string`) fails.
    // Arrange & Act: `totalDigits` only constrains decimal and integer-derived primitives.
    let mut p5 = PropertyStore::new();
    p5.set_property("totalDigits", "5").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::String,
        &p5,
        "e5",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // totalDigits == 0 violates XSD positiveInteger requirement (>= 1).
    // Arrange & Act: zero digits is invalid even on integer types.
    let mut p6 = PropertyStore::new();
    p6.set_property("totalDigits", "0").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p6,
        "e6",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // totalDigits non-numeric fails lexical integer parsing.
    // Arrange & Act: non-digit lexical value `"abc"` fails facet parsing.
    let mut p7 = PropertyStore::new();
    p7.set_property("totalDigits", "abc").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p7,
        "e7",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // Cross-facet invariant: fractionDigits (5) cannot exceed totalDigits (3) on Decimal.
    // Arrange & Act: XSD Part 2 §4.3.12 requires `fractionDigits <= totalDigits`.
    let mut p8 = PropertyStore::new();
    p8.set_property("totalDigits", "3").unwrap();
    p8.set_property("fractionDigits", "5").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Decimal,
        &p8,
        "e8",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // Cross-facet invariant: minLength (10) cannot exceed maxLength (5) on String.
    // Arrange & Act: XSD Part 2 §4.3.2 requires `minLength <= maxLength`.
    let mut p9 = PropertyStore::new();
    p9.set_property("minLength", "10").unwrap();
    p9.set_property("maxLength", "5").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::String,
        &p9,
        "e9",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // minInclusive and minExclusive cannot both be specified on the same simple type.
    // Arrange & Act: simultaneous inclusive/exclusive lower bounds violate XSD Part 2.
    let mut p10 = PropertyStore::new();
    p10.set_property("minInclusive", "10").unwrap();
    p10.set_property("minExclusive", "5").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p10,
        "e10",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // maxInclusive and maxExclusive cannot both be specified on the same simple type.
    // Arrange & Act: simultaneous inclusive/exclusive upper bounds violate XSD Part 2.
    let mut p11 = PropertyStore::new();
    p11.set_property("maxInclusive", "50").unwrap();
    p11.set_property("maxExclusive", "60").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p11,
        "e11",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // Range facet values cannot be NaN (case-insensitive) for integer/ordered types.
    // Arrange & Act: test both `"NaN"` (minInclusive) and `"nan"` (maxExclusive).
    let mut p12 = PropertyStore::new();
    p12.set_property("minInclusive", "NaN").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p12,
        "e12",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    let mut p13 = PropertyStore::new();
    p13.set_property("maxExclusive", "nan").unwrap();
    assert!(validate_simple_type_facets(
        DfdlSimpleType::Int,
        &p13,
        "e13",
        InvalidRestrictionPolicy::Validate
    )
    .is_err());

    // Range overflow / sign-underflow checks across signed and unsigned integer bit widths:
    // Byte (i8 max 127), Short (i16 max 32767), Int (i32 max 2147483647), and negative values on unsigned types.
    for (st, bad_val) in [
        (DfdlSimpleType::Byte, "999"),
        (DfdlSimpleType::Short, "99999"),
        (DfdlSimpleType::Int, "99999999999"),
        (DfdlSimpleType::UnsignedByte, "-5"),
        (DfdlSimpleType::UnsignedShort, "-10"),
        (DfdlSimpleType::UnsignedInt, "-20"),
    ] {
        // Arrange & Act: attempt to set an out-of-range `minInclusive` for each integer primitive.
        let mut p = PropertyStore::new();
        p.set_property("minInclusive", bad_val).unwrap();
        // Assert: compiler rejects any bound outside the target integer width's representable domain.
        assert!(validate_simple_type_facets(
            st,
            &p,
            "overflow",
            InvalidRestrictionPolicy::Validate
        )
        .is_err());
    }
}

/// Verifies `dfdlx:repType`, `dfdlx:repValues`, and `dfdlx:repValueRanges` validation errors.
///
/// Exercises every malformed or conflicting enumeration-mapping configuration:
/// - Odd token count in `dfdlx:repValueRanges` (ranges must be `[low high]` pairs).
/// - Inverted range where `low > high`.
/// - Non-integer token inside `dfdlx:repValueRanges`.
/// - Overlapping mappings: `repValueRanges` vs. `repValues`, duplicate `repValues`, and
///   overlapping `repValueRanges` across `<xs:enumeration>` facets.
/// - `dfdlx:repType` on an element without an `<xs:simpleType><xs:restriction>` base.
/// - Conflicting `dfdl:outputValueCalc` combined with `dfdlx:repType` on the same element.
///
/// # Invariants Checked
///
/// - Each `dfdlx:repValueRanges` attribute must hold an even-length whitespace-separated
///   list of integer `[low, high]` pairs with `low <= high`.
/// - All `repValues` and `repValueRanges` intervals across `<xs:enumeration>` facets of
///   a single simple type must be pairwise disjoint so parse/unparse bijections remain
///   unambiguous.
/// - Elements using `dfdlx:repType` must derive via `<xs:restriction>` and cannot also
///   specify `dfdl:outputValueCalc`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc` interaction)
#[test]
fn test_rep_type_and_rep_value_ranges_comprehensive() {
    // Odd number of tokens in repValueRanges (`"1 5 10"` cannot pair into low/high bounds).
    let xsd_odd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="1 5 10"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: odd token count fails `repValueRanges` pair parsing.
    assert!(SchemaCompiler::compat().compile_str(xsd_odd).is_err());

    // Low > high in repValueRanges (`"10 5"` is an inverted interval).
    let xsd_low_high = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="10 5"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: inverted range fails compilation.
    assert!(SchemaCompiler::compat().compile_str(xsd_low_high).is_err());

    // Non-integer token (`"abc"`) in repValueRanges fails integer parsing.
    let xsd_non_int = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r">
        <xs:simpleType dfdlx:repType="xs:int">
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValueRanges="abc 10"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: non-numeric token fails compilation.
    assert!(SchemaCompiler::compat().compile_str(xsd_non_int).is_err());

    // Overlapping repValueRanges (`[1, 10]`) with singleton repValues (`5`) creates ambiguity.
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
    // Act & Assert: interval-vs-singleton overlap fails compilation.
    assert!(SchemaCompiler::compat().compile_str(xsd_overlap1).is_err());

    // Duplicate singleton repValues (`42` mapped to both `"A"` and `"B"`) must fail.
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
    // Act & Assert: singleton-vs-singleton overlap fails compilation.
    assert!(SchemaCompiler::compat().compile_str(xsd_overlap2).is_err());

    // Overlapping repValueRanges (`[10, 20]` and `[15, 25]`) across enumerations must fail.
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
    // Act & Assert: interval-vs-interval overlap fails compilation.
    assert!(SchemaCompiler::compat().compile_str(xsd_overlap3).is_err());

    // dfdlx:repType on an element with direct `type="xs:string"` (no restriction/enumeration) -> SDE.
    let xsd_no_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r" type="xs:string" dfdlx:repType="xs:int"/>
    </xs:schema>"#;
    // Act & Assert: missing simpleType restriction fails compilation.
    assert!(SchemaCompiler::compat().compile_str(xsd_no_base).is_err());

    // outputValueCalc and repType cannot coexist on the same element -> SDE.
    let xsd_ovc_rep = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
      <xs:element name="r" dfdl:outputValueCalc="{ 'test' }" dfdlx:repType="xs:int">
        <xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:enumeration value="A" dfdlx:repValues="1"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: conflicting `dfdl:outputValueCalc` and `dfdlx:repType` fails compilation.
    assert!(SchemaCompiler::compat().compile_str(xsd_ovc_rep).is_err());
}

/// Verifies duplicate named schema component rejections and structural `schema_doc` errors.
///
/// Covers:
/// - Duplicate top-level `<xs:element>`, `<xs:group>`, `<xs:complexType>`, and `<xs:simpleType>`.
/// - Unknown `<xs:restriction base="...">` QName and surrounding-whitespace base QNames (`" xs:int "`).
/// - Illegal `dfdl:hiddenGroupRef` on a `<xs:complexType>`'s sequence, on a `<xs:group>`'s
///   top-level sequence, and blank/whitespace-only `dfdl:hiddenGroupRef="   "`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (`dfdl:hiddenGroupRef`)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Unique symbol spaces)
#[test]
fn test_duplicate_named_components_and_schema_doc_errors() {
    // Duplicate top-level element (`dup`) in the same target namespace must fail.
    let xsd_dup_elem = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="dup" type="xs:int"/>
      <xs:element name="dup" type="xs:string"/>
    </xs:schema>"#;
    // Act & Assert: duplicate top-level element declaration rejected.
    assert!(SchemaCompiler::compat().compile_str(xsd_dup_elem).is_err());

    // Duplicate named group (`G`) in the same target namespace must fail.
    let xsd_dup_group = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:group name="G">
        <xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence>
      </xs:group>
      <xs:group name="G">
        <xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence>
      </xs:group>
      <xs:element name="root"><xs:complexType><xs:sequence><xs:group ref="G"/></xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // Act & Assert: duplicate named model group rejected.
    assert!(SchemaCompiler::compat().compile_str(xsd_dup_group).is_err());

    // Duplicate named complexType (`CT`) in the same target namespace must fail.
    let xsd_dup_ct = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="CT"><xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence></xs:complexType>
      <xs:complexType name="CT"><xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence></xs:complexType>
      <xs:element name="root" type="CT"/>
    </xs:schema>"#;
    // Act & Assert: duplicate complex type definition rejected.
    assert!(SchemaCompiler::compat().compile_str(xsd_dup_ct).is_err());

    // Duplicate named simpleType (`ST`) in the same target namespace must fail.
    let xsd_dup_st = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base="xs:int"/></xs:simpleType>
      <xs:simpleType name="ST"><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    // Act & Assert: duplicate simple type definition rejected.
    assert!(SchemaCompiler::compat().compile_str(xsd_dup_st).is_err());

    // Unknown base type (`xs:nonExistentType`) for xs:restriction in simpleType -> SDE.
    let xsd_bad_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base="xs:nonExistentType"/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    // Act & Assert: unresolvable restriction base QName rejected.
    assert!(SchemaCompiler::compat().compile_str(xsd_bad_base).is_err());

    // Base type QName with leading/trailing whitespace (`" xs:int "`) is invalid in XSD.
    let xsd_ws_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ST"><xs:restriction base=" xs:int "/></xs:simpleType>
      <xs:element name="root" type="ST"/>
    </xs:schema>"#;
    // Act & Assert: non-trimmed QName base fails schema parsing/resolution.
    assert!(SchemaCompiler::compat().compile_str(xsd_ws_base).is_err());

    // ComplexType with sequence directly carrying dfdl:hiddenGroupRef -> SDE.
    let xsd_ct_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="HG"><xs:sequence><xs:element name="h" type="xs:int"/></xs:sequence></xs:group>
      <xs:complexType name="BadCT">
        <xs:sequence dfdl:hiddenGroupRef="HG"/>
      </xs:complexType>
      <xs:element name="root" type="BadCT"/>
    </xs:schema>"#;
    // Act & Assert: `hiddenGroupRef` is disallowed on `<xs:complexType>`'s direct sequence.
    assert!(SchemaCompiler::compat().compile_str(xsd_ct_hgr).is_err());

    // Group definition with top-level sequence carrying dfdl:hiddenGroupRef -> SDE.
    let xsd_grp_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:group name="G1"><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:group>
      <xs:group name="G2"><xs:sequence dfdl:hiddenGroupRef="G1"/></xs:group>
      <xs:element name="root"><xs:complexType><xs:sequence><xs:group ref="G2"/></xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // Act & Assert: `hiddenGroupRef` is disallowed on `<xs:group>`'s direct sequence.
    assert!(SchemaCompiler::compat().compile_str(xsd_grp_hgr).is_err());

    // Whitespace-only dfdl:hiddenGroupRef="   " must fail compilation.
    let xsd_empty_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root">
        <xs:complexType>
          <xs:sequence dfdl:hiddenGroupRef="   ">
            <xs:element name="x" type="xs:int"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: blank `dfdl:hiddenGroupRef` attribute fails validation.
    assert!(SchemaCompiler::compat().compile_str(xsd_empty_hgr).is_err());
}

/// Verifies `<xs:import>` namespace-mismatch rejection via `compile_str_with_resolver`.
///
/// Supplies a custom resolver returning `child.xsd` whose `targetNamespace`
/// (`"http://example.com/ns2"`) disagrees with the `<xs:import namespace="...">`
/// attribute (`"http://example.com/wrong_ns"`), verifying that compilation fails with
/// a `SchemaDefinition` error.
///
/// # Why This Matters
///
/// Per XML Schema 1.0 Part 1 §4.2.3, when `<xs:import>` declares a `namespace` attribute,
/// the resolved schema document's `targetNamespace` must match that URI exactly; silent
/// acceptance would bind imported components into the wrong namespace symbol table.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§4.2.3 `xs:import`)
#[test]
fn test_import_and_include_edge_cases() {
    // Arrange: parent schema imports `"child.xsd"` under `http://example.com/wrong_ns`.
    let schema_parent = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/ns1">
      <xs:import namespace="http://example.com/wrong_ns" schemaLocation="child.xsd"/>
      <xs:element name="root" type="xs:int"/>
    </xs:schema>"#;

    // Arrange: child schema declares a different `targetNamespace` (`.../ns2`).
    let child_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="http://example.com/ns2">
      <xs:element name="child" type="xs:string"/>
    </xs:schema>"#;

    // Arrange: in-memory resolver serving `child.xsd` by relative schemaLocation.
    // Returns `None` for any unexpected location so missing-schema errors remain distinct.
    let mut resolver = |loc: &str| -> Option<String> {
        if loc == "child.xsd" {
            Some(String::from(child_schema))
        } else {
            None
        }
    };

    // Act & Assert: Import element specifies namespace http://example.com/wrong_ns but imported schema has http://example.com/ns2 -> SDE.
    // `compile_str_with_resolver` propagates the namespace mismatch as a `SchemaDefinition` error.
    assert!(SchemaCompiler::compat()
        .compile_str_with_resolver(schema_parent, &mut resolver)
        .is_err());
}

/// Verifies `dfdl:assert` (`pattern` and `recoverableError`), `nillable`/`dfdl:nilValue`,
/// `dfdl:lengthKind="pattern"` representation restrictions, and `dfdl:prefixLengthType` lowering.
///
/// # Scenarios Tested
///
/// 1. `<dfdl:assert testKind="pattern" testPattern=""/>` rejected (empty pattern SDE).
/// 2. `<dfdl:assert testKind="expression" test="{ 1 eq 1 }" failureType="recoverableError"/>` accepted.
/// 3. `nillable="true"` with `dfdl:nilKind="literalValue"` and `dfdl:nilValue="%ES;"` accepted.
/// 4. `dfdl:lengthKind="pattern"` paired with `dfdl:representation="binary"` rejected (SDE).
/// 5. `dfdl:lengthKind="prefixed"` with `dfdl:prefixLengthType="LenType"` and
///    `dfdl:prefixIncludesPrefixLength="no"` lowered cleanly.
///
/// # Specification Details
///
/// - `dfdl:assert` with `testKind="pattern"` compiles the `testPattern` regex; an empty
///   pattern provides no match specification and is rejected at compile time.
/// - `failureType="recoverableError"` downgrades assertion failures into processing
///   errors that allow backtracking in choice/optional branches.
/// - `dfdl:prefixIncludesPrefixLength="no"` means the prefix value measures only the
///   content payload length, excluding the 1-byte `LenType` (`xs:unsignedByte`) header.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
#[test]
fn test_lower_prefix_length_and_nillable_and_patterns() {
    // Assert with testKind="pattern" and empty testPattern -> SDE.
    let schema_empty_pattern_assert = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5">
        <xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:assert testKind="pattern" testPattern=""/>
          </xs:appinfo>
        </xs:annotation>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: empty `testPattern` is invalid for `testKind="pattern"`.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_empty_pattern_assert)
        .is_err());

    // Assert with failureType="recoverableError" and constant-true expression compiles cleanly.
    let schema_recoverable_assert = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5">
        <xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:assert testKind="expression" test="{ 1 eq 1 }" failureType="recoverableError"/>
          </xs:appinfo>
        </xs:annotation>
      </xs:element>
    </xs:schema>"#;
    // Act & Assert: `recoverableError` failureType lowers cleanly for expression assertions.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_recoverable_assert)
        .is_ok());

    // Nillable element with literal empty-string `%ES;` nilValue compiles cleanly.
    let schema_nil = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="%ES;" dfdl:lengthKind="explicit" dfdl:length="0"/>
    </xs:schema>"#;
    // Act & Assert: `nillable="true"` with `%ES;` literal nil representation succeeds.
    assert!(SchemaCompiler::compat().compile_str(schema_nil).is_ok());

    // LengthKind="pattern" is only valid for text representation; binary representation -> SDE.
    let schema_pattern_binary = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:element name="root" type="xs:string" dfdl:representation="binary" dfdl:lengthKind="pattern" dfdl:lengthPattern="[0-9]+"/>
    </xs:schema>"#;
    // Act & Assert: `lengthKind="pattern"` on binary representation fails compilation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_pattern_binary)
        .is_err());

    // PrefixLengthType lowering resolves `LenType` (`xs:unsignedByte`) as the length prefix.
    let schema_prefix = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <xs:simpleType name="LenType">
        <xs:restriction base="xs:unsignedByte"/>
      </xs:simpleType>
      <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="LenType" dfdl:prefixIncludesPrefixLength="no"/>
    </xs:schema>"#;
    // Act & Assert: prefixed string element with `LenType` prefix compiles cleanly.
    assert!(SchemaCompiler::compat().compile_str(schema_prefix).is_ok());
}

/// Verifies enumeration restriction subsetting, pattern discriminators, and polymorphic
/// relative path resolution inside shared named groups.
///
/// # Scenarios Tested
///
/// 1. Derived enumeration `DerivedEnum` adding value `"C"` not present in `BaseEnum` (`{"A", "B"}`) -> SDE.
/// 2. `<dfdl:discriminator testKind="pattern" testPattern="[A-Z]{3}"/>` accepted on an explicit string element.
/// 3. Shared `<xs:group name="g">` referencing `../foo/bar` inside `dfdl:choiceDispatchKey`:
///    when instantiated under `e1` (`bar` is `xs:float`) and `e2` (`bar` is complex), the compiler
///    rejects the polymorphic type mismatch and names both conflicting source locations.
///
/// # Why Polymorphic Path Resolution Fails
///
/// In DFDL 1.0, a shared `<xs:group>` is compiled once per reference context or checked
/// for type consistency across all call sites; because `../foo/bar` is evaluated inside
/// an arithmetic/cast expression (`xs:int(../foo/bar)`), binding `bar` to a complex type
/// in `e2` conflicts with `xs:float` in `e1`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Path Resolution)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:enumeration` restriction narrowing)
#[test]
fn test_enumeration_subsets_and_polymorphic_groups() {
    // Local enumeration subset error: DerivedEnum ("A", "C") is not a subset of BaseEnum ("A", "B").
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
    // Act & Assert: `DerivedEnum` widening beyond `BaseEnum` fails compilation.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_enum_subset)
        .is_err());

    // Discriminator with testKind="pattern" compiles cleanly on an explicit-length string element.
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
    // Act & Assert: regex discriminator compiles cleanly.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_discrim_pattern)
        .is_ok());

    // Polymorphic simple-vs-complex element reference (`../foo/bar`) in a shared named group expression:
    // under `e1`, `bar` is `xs:float`; under `e2`, `bar` is an anonymous complexType.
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
    // Act & Assert: compilation fails and formats both conflicting call-site types (`complex` and `xs:float`).
    // Because `../foo/bar` inside named group `g` resolves to two incompatible types across `e1` and `e2`,
    // the expression type-checker emits a diagnostic naming the expression and both source locations.
    let err = SchemaCompiler::compat()
        .compile_str(schema_poly_complex)
        .unwrap_err();
    let msg = alloc::format!("{}", err);
    // Assert: error identifies the polymorphic relative path `../foo/bar`.
    assert!(msg.contains("Expression ../foo/bar"), "got: {msg}");
    // Assert: error cites the complex-typed call site under `e2`.
    assert!(msg.contains("with complex type at Location"), "got: {msg}");
    // Assert: error cites the `xs:float`-typed call site under `e1`.
    assert!(msg.contains("with xs:float type at Location"), "got: {msg}");
}

/// Verifies `<dfdl:defineFormat>` chaining, `<dfdl:property>` body text, and `<dfdl:defineFormat>` validation errors.
///
/// Covers:
/// - Chained format inheritance (`childFmt` referencing `baseFmt` via `ref`, augmented by
///   `<dfdl:property name="...">value</dfdl:property>` children and referenced by top-level `<dfdl:format>`).
/// - Rejection of disallowed attributes (e.g., `encoding="UTF-8"`) directly on `<dfdl:defineFormat>`.
/// - Rejection of duplicate `<dfdl:defineFormat name="dup">` definitions in the same schema.
///
/// # Specification Rules Checked
///
/// - `<dfdl:defineFormat>` accepts only `name` (an NCName); format properties belong on its
///   single `<dfdl:format>` child element or `<dfdl:property>` grandchildren.
/// - Format resolution merges base `ref` chains before applying local overrides on `<dfdl:format>`.
/// - Duplicate named format definitions in the same schema document produce an SDE.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (`dfdl:format`)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:defineFormat`)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:property`)
#[test]
fn test_schema_doc_define_format_and_properties() {
    // Test defineFormat with child format, `<dfdl:property>` elements (inner text), and `ref` chaining.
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
    // Act & Assert: format inheritance and `<dfdl:property>` body text compile cleanly.
    assert!(SchemaCompiler::compat().compile_str(schema_df).is_ok());

    // Disallowed attribute (`encoding`) placed directly on `<dfdl:defineFormat>` instead of child `<dfdl:format>` -> SDE.
    let schema_disallowed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineFormat name="badFmt" encoding="UTF-8">
        <dfdl:format byteOrder="bigEndian"/>
      </dfdl:defineFormat>
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    // Act & Assert: disallowed attribute on `<dfdl:defineFormat>` is rejected.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_disallowed)
        .is_err());

    // Duplicate `<dfdl:defineFormat name="dup">` in the same schema namespace -> SDE.
    let schema_dup_fmt = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineFormat name="dup">
        <dfdl:format byteOrder="bigEndian"/>
      </dfdl:defineFormat>
      <dfdl:defineFormat name="dup">
        <dfdl:format byteOrder="littleEndian"/>
      </dfdl:defineFormat>
      <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    // Act & Assert: duplicate named format definition is rejected.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_dup_fmt)
        .is_err());
}

/// Verifies `<dfdl:defineVariable>` direction values, element-body default values, and `<dfdl:setVariable>`.
///
/// Covers valid `direction` settings (`parseOnly`, `unparseOnly`, `both`), inline element
/// body default value (`"hello"`), `<dfdl:setVariable>` inside `<xs:element>` annotations,
/// and SDE rejection for an unrecognized `direction="invalidDir"`.
///
/// # Specification Rules Checked
///
/// - `dfdl:defineVariable` accepts default values via either the `defaultValue` attribute
///   or element text content (`"hello"`), typed against `xs:int` / `xs:string` / `xs:boolean`.
/// - `direction` (Daffodil extension `dfdlx:direction` / unprefixed `direction`) is restricted
///   to `"parseOnly"`, `"unparseOnly"`, or `"both"`.
/// - `<dfdl:setVariable ref="..." value="..."/>` binds to an in-scope variable declaration.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:defineVariable`)
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:setVariable`)
#[test]
fn test_schema_doc_variables_and_directions() {
    // Test defineVariable with parseOnly, unparseOnly, both, and body-text default value, plus setVariable.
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
    // Act & Assert: valid variable directions (`parseOnly`, `unparseOnly`, `both`) compile cleanly.
    assert!(SchemaCompiler::compat().compile_str(schema_vars).is_ok());

    // Invalid variable direction (`"invalidDir"`) must fail with a SchemaDefinition error.
    let schema_bad_dir = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
      <dfdl:defineVariable name="vBad" type="xs:int" direction="invalidDir"/>
      <xs:element name="root" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    // Act & Assert: invalid `direction` value is rejected at schema compile time.
    assert!(SchemaCompiler::compat()
        .compile_str(schema_bad_dir)
        .is_err());
}

/// Regression test (`AUD-17-01`) ensuring `dfdlx:repType` length and units override outer format defaults
/// as a single source of truth across HIR, `FramingPlan`, parser, and unparser.
///
/// The schema declares an outer `<dfdl:format>` default of `lengthUnits="bytes"` and
/// `length="8"` (64 bits), while `uint4` (`dfdlx:repType` for `flag`) specifies
/// `lengthUnits="bits"` and `length="4"`. Both `FramingPlan::explicit_length` and
/// `SemanticSchema::lookup_dfdl_property` must agree on 4 bits so that parsing byte `0x5A`
/// yields `flag = "ON"` (high nibble `5`) and `tail = 10` (low nibble `0xA`), and unparsing
/// round-trips back to `[0x5A]`.
///
/// # Why This Regression Matters
///
/// Previously, `FramingPlan` could read the `repType` bit length (`4`) while
/// `lookup_dfdl_property` still observed the enclosing default format's `length="8"`
/// and `lengthUnits="bytes"`, causing length-authority divergence between parser framing
/// and property-based runtime queries.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping Rules)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Explicit Length in Bits/Bytes)
#[test]
fn test_aud_17_01_reptype_inherited_length_single_authority() {
    use dfdl_core::infoset::{DfdlValue, ElementState, InfosetNode};
    use dfdl_core::io::traits::{BitOrder, ByteOrder};
    use dfdl_core::io::{BitReader, BitWriter, SliceByteSource, VecByteSink};
    use dfdl_hir::SemanticLowerer;
    use dfdl_parser::ParserEngine;
    use dfdl_unparser::UnparserEngine;

    // Arrange: outer default format declares length="8" bytes, while repType uint4 uses explicit 4 bits.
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

    // Act: compile to HIR and lower to SemanticSchema.
    // `compile_hir_str` performs XML parsing, QName resolution, and property inheritance;
    // `SemanticLowerer::lower` builds the compiled `FramingPlan` and runtime lookup tables.
    let hir = SchemaCompiler::compat().compile_hir_str(xsd).unwrap();
    let sem = SemanticLowerer::lower(hir).unwrap();
    // Look up the lowered term ID for `flag` to inspect both its plan and property table.
    let flag_id = sem.find_term_by_name("flag").unwrap();
    let flag_term = sem.semantic_term(flag_id).unwrap();

    // Assert: FramingPlan::explicit_length and dfdl:property("length") must agree on repType's 4 bits (not inherited 8 bytes).
    // Specifically, `explicit_length` is measured in `lengthUnits` (`bits`), so `4` means 4 bits (not 4 bytes).
    assert_eq!(flag_term.framing.explicit_length, Some(4));
    assert_eq!(sem.lookup_dfdl_property(flag_id, "length").unwrap(), "4");
    assert_eq!(
        sem.lookup_dfdl_property(flag_id, "lengthUnits").unwrap(),
        "bits"
    );

    // Act: parse 0x5A => high nibble 5 ("ON"), low nibble 0xA (10) in MSBF big-endian bit order.
    // Bit layout of 0x5A (`0b0101_1010`):
    // - bits `[0..4)` = `0b0101` (5) -> `flag` maps via `repValues="5"` to `"ON"`
    // - bits `[4..8)` = `0b1010` (10) -> `tail` (`xs:unsignedByte`)
    let mut reader = BitReader::new(
        SliceByteSource::new(&[0x5A]),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut parser = ParserEngine::new(&sem, &mut reader);
    let doc = parser.parse_document().unwrap();
    // Assert: root holds both 4-bit fields and `flag` maps wire nibble 5 to `"ON"`.
    let root = doc.root.as_ref().unwrap();
    assert_eq!(root.children.len(), 2);
    // Inspect the first child (`flag`) and confirm logical enumeration string `"ON"`.
    let InfosetNode::Element(ref flag_elem) = root.children.first().unwrap();
    assert_eq!(
        flag_elem.state,
        ElementState::Value(DfdlValue::String("ON".into()))
    );

    // Act & Assert: unparse the parsed infoset back to bytes and verify exact `[0x5A]` round-trip.
    // The unparser reverses `"ON"` -> `5` (`0b0101`) using `uint4`'s 4-bit framing, followed by `tail` = `10` (`0b1010`).
    let mut sink = VecByteSink::new();
    {
        let mut writer = BitWriter::new(
            &mut sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(&sem, &mut writer);
        unparser.unparse_document(&doc).unwrap();
    }
    // Verify exact byte-level round-trip fidelity (single byte `0x5A`).
    assert_eq!(sink.into_vec(), alloc::vec![0x5A]);
}

/// Verifies `MissingPropertyPolicy::StrictDfdl10` vs `Compat` enforcement across DFDL 1.0 §10,
/// §13.6 (`textStandardExponentRep`), §18.5.3 (`dfdl:property`), and conditional properties.
#[test]
fn test_missing_property_policy_strict_vs_compat() {
    use crate::MissingPropertyPolicy;

    let compat = SchemaCompiler::compat();
    let strict = SchemaCompiler::new();
    assert_eq!(
        strict.missing_property_policy,
        MissingPropertyPolicy::StrictDfdl10
    );

    // Helper building a schema with a baseline format minus specified attributes.
    let make_schema = |extra_fmt: &str, body: &str| {
        alloc::format!(
            r##"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="implicit" bitOrder="mostSignificantBitFirst" byteOrder="bigEndian"
      calendarCenturyStart="53" calendarCheckPolicy="strict" calendarDaysInFirstWeek="4"
      calendarFirstDayOfWeek="Sunday" calendarLanguage="en"
      documentFinalTerminatorCanBeMissing="no" emptyElementParsePolicy="treatAsEmpty"
      encodingErrorPolicy="replace" escapeSchemeRef="" extraEscapedCharacters="" fillByte="%#r20;"
      floating="no" ignoreCase="no" initiator="" lengthKind="explicit" lengthUnits="bytes"
      occursCountKind="implicit" outputNewLine="%LF;" representation="text" terminator=""
      textBidi="no" textNumberCheckPolicy="lax" textNumberPattern="#,##0.###;-#,##0.###"
      textNumberRep="standard" textNumberRounding="pattern" textPadKind="none"
      textStandardBase="10" textStandardDecimalSeparator="." textStandardGroupingSeparator=","
      textStandardZeroRep="" textTrimKind="none" truncateSpecifiedLengthString="no" {extra_fmt}/>
  </xs:appinfo></xs:annotation>
  {body}
</xs:schema>"##
        )
    };

    let str_el = r#"<xs:element name="r" type="xs:string" dfdl:length="2"/>"#;
    let int_el = r#"<xs:element name="r" type="xs:int" dfdl:length="2"/>"#;

    // 1. Missing `encoding` passes in Compat, fails with SDE in StrictDfdl10.
    let no_enc = make_schema(
        r#"calendarPatternKind="implicit" calendarTimeZone="" leadingSkip="0" trailingSkip="0""#,
        str_el,
    );
    assert!(compat.compile_str(&no_enc).is_ok());
    let err = strict.compile_str(&no_enc).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.message.as_str().contains("encoding"));

    // 2. Both `leadingSkip` and `trailingSkip` omitted passes in Compat, fails in StrictDfdl10.
    let no_skips = make_schema(
        r#"calendarPatternKind="implicit" calendarTimeZone="" encoding="US-ASCII""#,
        str_el,
    );
    assert!(compat.compile_str(&no_skips).is_ok());
    let err = strict.compile_str(&no_skips).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.message.as_str().contains("leadingSkip"));

    // 3. Base-10 standard `xs:int` without `textStandardExponentRep` fails in StrictDfdl10 (§13.6).
    let no_exp = make_schema(
        r#"calendarPatternKind="implicit" calendarTimeZone="" encoding="US-ASCII" leadingSkip="0" trailingSkip="0""#,
        int_el,
    );
    let err = strict.compile_str(&no_exp).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.message.as_str().contains("textStandardExponentRep"));

    // 4. Conditional `utf16Width`: allowed omitted on US-ASCII, required on UTF-16BE.
    let ascii_ok = make_schema(
        r#"calendarPatternKind="implicit" calendarTimeZone="" encoding="US-ASCII" leadingSkip="0" trailingSkip="0""#,
        str_el,
    );
    assert!(strict.compile_str(&ascii_ok).is_ok());
    let utf16_bad = make_schema(
        r#"calendarPatternKind="implicit" calendarTimeZone="" encoding="UTF-16BE" leadingSkip="0" trailingSkip="0""#,
        str_el,
    );
    let err = strict.compile_str(&utf16_bad).unwrap_err();
    assert!(err.message.as_str().contains("utf16Width"));

    // 5. Conditional `calendarObserveDST`: omitted ok with empty tz, required with IANA tz.
    let date_el = r#"<xs:element name="r" type="xs:date" dfdl:length="10"/>"#;
    let tz_empty = make_schema(
        r#"encoding="US-ASCII" leadingSkip="0" trailingSkip="0" calendarTimeZone="" calendarPattern="yyyy-MM-dd" calendarPatternKind="explicit""#,
        date_el,
    );
    assert!(strict.compile_str(&tz_empty).is_ok());
    let tz_iana = make_schema(
        r#"encoding="US-ASCII" leadingSkip="0" trailingSkip="0" calendarPattern="yyyy-MM-dd" calendarPatternKind="explicit" calendarTimeZone="America/New_York""#,
        date_el,
    );
    let err = strict.compile_str(&tz_iana).unwrap_err();
    assert!(err.message.as_str().contains("calendarObserveDST"));

    // 6. `dfdl:property('bitOrder')` must reject undefined `bitOrder` on an IVC element (§18.5.3).
    let ivc_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:element name="r" type="xs:string" dfdl:inputValueCalc="{ dfdl:property('bitOrder') }"/>
</xs:schema>"#;
    let sem = strict.compile_str(ivc_schema).unwrap();
    let root_id = sem.root_term().unwrap().id;
    let err = sem.lookup_dfdl_property(root_id, "bitOrder").unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    // 7. P1(a): `prefixLengthType` missing `binaryNumberRep` fails in StrictDfdl10.
    let plt_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst" byteOrder="bigEndian"
      binaryNumberCheckPolicy="lax" encoding="US-ASCII" encodingErrorPolicy="replace" fillByte="%#r20;"
      floating="no" ignoreCase="no" initiator="" leadingSkip="0" lengthKind="explicit" lengthUnits="bytes"
      outputNewLine="%LF;" prefixIncludesPrefixLength="no" representation="binary" terminator=""
      textBidi="no" textPadKind="none" textTrimKind="none" trailingSkip="0" truncateSpecifiedLengthString="no"/>
  </xs:appinfo></xs:annotation>
  <xs:simpleType name="pLen" dfdl:length="1"><xs:restriction base="xs:unsignedByte"/></xs:simpleType>
  <xs:element name="r" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="pLen"/>
</xs:schema>"#;
    let err = strict.compile_str(plt_schema).unwrap_err();
    assert!(err.message.as_str().contains("binaryNumberRep"));

    // 8. P1(b): Complex element with direct `lengthKind="explicit"` missing `lengthUnits` fails.
    let cx_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" fillByte="%#r20;" floating="no" initiator=""
      leadingSkip="0" terminator="" trailingSkip="0" encoding="US-ASCII" encodingErrorPolicy="replace"
      ignoreCase="no" outputNewLine="%LF;" bitOrder="mostSignificantBitFirst" textBidi="no"
      emptyElementParsePolicy="treatAsEmpty" escapeSchemeRef=""
      textPadKind="none" textTrimKind="none" truncateSpecifiedLengthString="no"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r" dfdl:lengthKind="explicit" dfdl:length="2">
    <xs:complexType><xs:sequence dfdl:sequenceKind="ordered" dfdl:separator="" dfdl:initiatedContent="no">
      <xs:element name="a" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="bytes"/>
    </xs:sequence></xs:complexType>
  </xs:element>
</xs:schema>"#;
    let err = strict.compile_str(cx_schema).unwrap_err();
    assert!(err.message.as_str().contains("lengthUnits"));

    // 9. P1(c): `defineEscapeScheme` missing `escapeCharacterPolicy` fails in StrictDfdl10.
    let esc_schema = make_schema(
        r#"calendarPatternKind="implicit" calendarTimeZone="" encoding="US-ASCII" leadingSkip="0" trailingSkip="0""#,
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:defineEscapeScheme name="es"><dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/"/></dfdl:defineEscapeScheme>
  </xs:appinfo></xs:annotation>
  <xs:element name="r" type="xs:string" dfdl:length="2" dfdl:escapeSchemeRef="es"/>"#,
    );
    let err = strict.compile_str(&esc_schema).unwrap_err();
    assert!(err.message.as_str().contains("escapeCharacterPolicy"));

    // 10. P2(a): `fillByte`, `outputNewLine`, `truncateSpecifiedLengthString`, and `documentFinalTerminatorCanBeMissing`
    // are enforced when missing under StrictDfdl10.
    let no_fill = esc_schema.replace(r#"fillByte="%#r20;""#, "");
    let err = strict.compile_str(&no_fill).unwrap_err();
    assert!(err.message.as_str().contains("fillByte"));
}

/// Verifies P0 conflicting-default fixes in `dfdl-schema`:
/// - `alignment_checks.rs` reads `resolved_props.length_kind` / `text_pad_kind` instead of
///   defaulting `lengthKind` to `"delimited"`, so unpadded explicit-length text booleans with
///   inferred `lengthKind="explicit"` (from `dfdl:length`) enforce equal-length reps (§13.10).
/// - `rep_type_and_facets.rs` uses `resolved_props.is_alignment_implicit()` for implicit alignment.
#[test]
fn test_p0_conflicting_defaults_fixed() {
    let compiler = SchemaCompiler::compat();

    // Text boolean with `dfdl:length="3"` and omitted `lengthKind`: `dfdl-hir` infers `"explicit"`.
    // Unequal `trueRep="yes"` (3) vs `falseRep="no"` (2) must fail with SDE.
    let bool_unequal = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format representation="text" encoding="US-ASCII" lengthUnits="bytes"
      textBooleanTrueRep="yes" textBooleanFalseRep="no"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="flag" type="xs:boolean" dfdl:length="3"/>
</xs:schema>"#;
    let err = compiler.compile_str(bool_unequal).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);

    // Binary `xs:int` with `alignment="implicit"` computes natural 4-byte alignment via `is_alignment_implicit()`.
    let bin_align = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format representation="binary" byteOrder="bigEndian" alignment="implicit"
      alignmentUnits="bytes" lengthKind="implicit"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="n" type="xs:int"/>
</xs:schema>"#;
    let hir = compiler.compile_hir_str(bin_align).unwrap();
    let root = hir.root_term().unwrap();
    assert_eq!(root.properties.alignment, 4);
}

/// Verifies `AUD-006`: `SchemaCompiler::new()` defaults to `MissingPropertyPolicy::StrictDfdl10`
/// and rejects each of the 6 newly closed property gaps in `required_props.rs`.
#[test]
fn test_aud006_strict_default_and_six_new_gaps() {
    use crate::MissingPropertyPolicy;
    use alloc::string::ToString;

    let strict = SchemaCompiler::new();
    assert_eq!(
        strict.missing_property_policy,
        MissingPropertyPolicy::StrictDfdl10
    );

    // Helper building a schema whose baseline format omits only the property under test.
    let base_hdr = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/""#;

    // Gap 1: Complex element missing `lengthKind` (and `lengthUnits` when `explicit` inherited).
    let complex_no_lk = alloc::format!(
        r#"<xs:schema {base_hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
      leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no"
      initiator="" terminator="" separator="" sequenceKind="ordered" initiatedContent="no"
      encoding="US-ASCII" encodingErrorPolicy="replace" ignoreCase="no" outputNewLine="%LF;"
      textBidi="no" textPadKind="none" textTrimKind="none" truncateSpecifiedLengthString="no"
      escapeSchemeRef=""/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r"><xs:complexType><xs:sequence>
    <xs:element name="a" type="xs:int" dfdl:representation="binary" dfdl:lengthKind="implicit"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#
    );
    let err = strict.compile_str(&complex_no_lk).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.to_string().contains("lengthKind"), "got: {err}");

    // Gap 1b: Complex element inheriting `lengthKind="explicit"` via format must require `lengthUnits`.
    let complex_inh_exp = alloc::format!(
        r#"<xs:schema {base_hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
      leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no"
      initiator="" terminator="" separator="" sequenceKind="ordered" initiatedContent="no"
      lengthKind="explicit" encoding="US-ASCII" encodingErrorPolicy="replace" ignoreCase="no"
      outputNewLine="%LF;" textBidi="no" textPadKind="none" textTrimKind="none"
      truncateSpecifiedLengthString="no" escapeSchemeRef=""/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r" dfdl:length="4"><xs:complexType><xs:sequence>
    <xs:element name="a" type="xs:int" dfdl:representation="binary" dfdl:lengthKind="implicit"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#
    );
    let err = strict.compile_str(&complex_inh_exp).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.to_string().contains("lengthUnits"), "got: {err}");

    // Gap 2: Base-10 standard text number missing `textStandardDecimalSeparator` / `GroupingSeparator`.
    let text_num_no_sep = alloc::format!(
        r##"<xs:schema {base_hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" leadingSkip="0" trailingSkip="0" fillByte="%SP;" floating="no"
      initiator="" terminator="" separator="" encoding="US-ASCII" encodingErrorPolicy="replace"
      ignoreCase="no" outputNewLine="%LF;" textBidi="no" textPadKind="none" textTrimKind="none"
      representation="text" lengthKind="delimited" textNumberRep="standard" textStandardBase="10"
      textNumberPattern="#0" textNumberCheckPolicy="lax" textStandardZeroRep=""
      textStandardExponentRep="E" textNumberRounding="explicit" textNumberRoundingMode="roundHalfEven"
      textNumberRoundingIncrement="0" escapeSchemeRef=""/>
  </xs:appinfo></xs:annotation>
  <xs:element name="n" type="xs:int"/>
</xs:schema>"##
    );
    let err = strict.compile_str(&text_num_no_sep).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(
        err.to_string().contains("textStandardDecimalSeparator"),
        "got: {err}"
    );

    // Gap 3: Binary calendar with non-UTC Olson timezone missing `calendarObserveDST`.
    let bin_cal_no_dst = alloc::format!(
        r#"<xs:schema {base_hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no"
      initiator="" terminator="" separator="" representation="binary" lengthKind="explicit"
      lengthUnits="bytes" binaryCalendarRep="binarySeconds" binaryCalendarEpoch="1970-01-01T00:00:00"
      calendarPatternKind="implicit" calendarCheckPolicy="strict" calendarTimeZone="America/New_York"
      calendarFirstDayOfWeek="Sunday" calendarDaysInFirstWeek="4" calendarCenturyStart="53"
      calendarLanguage="en"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="t" type="xs:dateTime" dfdl:length="4"/>
</xs:schema>"#
    );
    let err = strict.compile_str(&bin_cal_no_dst).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.to_string().contains("calendarObserveDST"), "got: {err}");

    // Gap 4: Packed binary number missing `binaryPackedSignCodes`.
    let packed_no_sign = alloc::format!(
        r#"<xs:schema {base_hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no"
      initiator="" terminator="" separator="" representation="binary" lengthKind="explicit"
      lengthUnits="bytes" binaryNumberRep="packed" binaryNumberCheckPolicy="lax"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="p" type="xs:int" dfdl:length="4"/>
</xs:schema>"#
    );
    let err = strict.compile_str(&packed_no_sign).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(
        err.to_string().contains("binaryPackedSignCodes"),
        "got: {err}"
    );

    // Gap 5: Sequence with non-empty terminator missing `documentFinalTerminatorCanBeMissing`.
    let seq_term_no_doc_final = alloc::format!(
        r#"<xs:schema {base_hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" leadingSkip="0" trailingSkip="0" fillByte="%SP;" floating="no"
      initiator="" terminator="" separator="" sequenceKind="ordered" initiatedContent="no"
      encoding="US-ASCII" encodingErrorPolicy="replace" ignoreCase="no" outputNewLine="%LF;"
      textBidi="no" textPadKind="none" textTrimKind="none" lengthKind="implicit"
      emptyValueDelimiterPolicy="both" escapeSchemeRef=""/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r"><xs:complexType><xs:sequence dfdl:terminator=";">
    <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#
    );
    let err = strict.compile_str(&seq_term_no_doc_final).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(
        err.to_string()
            .contains("documentFinalTerminatorCanBeMissing"),
        "got: {err}"
    );

    // Gap 6: Choice with `choiceLengthKind="explicit"` missing `choiceLength`.
    let choice_no_len = alloc::format!(
        r#"<xs:schema {base_hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" floating="no"
      initiator="" terminator="" separator="" sequenceKind="ordered" initiatedContent="no"
      choiceLengthKind="explicit" lengthKind="implicit" representation="binary"
      binaryNumberRep="binary" binaryNumberCheckPolicy="lax"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r"><xs:complexType><xs:sequence>
    <xs:choice><xs:element name="a" type="xs:int"/></xs:choice>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#
    );
    let err = strict.compile_str(&choice_no_len).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.to_string().contains("choiceLength"), "got: {err}");
}

/// Verifies `AUD-011`: included documents whose `<dfdl:format ref="..."/>` references a
/// `<dfdl:defineFormat>` declared in the root schema resolve post-merge, and unresolved
/// references in included documents fail with `DFDLErrorKind::SchemaDefinition`.
#[test]
fn test_aud011_post_merge_doc_format_refs() {
    let hdr = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/""#;
    let root_ok = alloc::format!(
        r#"<xs:schema {hdr}>
  <xs:include schemaLocation="child.dfdl.xsd"/>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:defineFormat name="RootFmt">
      <dfdl:format representation="binary" byteOrder="littleEndian" lengthKind="explicit" lengthUnits="bytes"/>
    </dfdl:defineFormat>
  </xs:appinfo></xs:annotation>
  <xs:element name="root" type="xs:int" dfdl:length="4" dfdl:byteOrder="bigEndian"/>
</xs:schema>"#
    );
    let child_ok = alloc::format!(
        r#"<xs:schema {hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format ref="RootFmt"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="child" type="xs:int" dfdl:length="4"/>
</xs:schema>"#
    );
    // Compile with `child` as root: must inherit `littleEndian` from root's `RootFmt`.
    let mut resolver_ok = crate::resolver::MapResolver::new();
    resolver_ok.add("child.dfdl.xsd", child_ok);
    let compiled = SchemaCompiler::compat()
        .compile_str_with_resolver_and_root(&root_ok, resolver_ok, Some("child"))
        .unwrap();
    let root_term = compiled.root_term().unwrap();
    assert_eq!(
        root_term.framing.byte_order,
        dfdl_core::io::traits::ByteOrder::LittleEndian
    );

    // Negative case: missing format ref in included document must fail with SDE.
    let child_bad = alloc::format!(
        r#"<xs:schema {hdr}>
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format ref="DoesNotExist"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="child" type="xs:int" dfdl:length="4"/>
</xs:schema>"#
    );
    let mut resolver_bad = crate::resolver::MapResolver::new();
    resolver_bad.add("child.dfdl.xsd", child_bad);
    let err = SchemaCompiler::compat()
        .compile_str_with_resolver(&root_ok, resolver_bad)
        .unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
}

/// Verifies `AUD-012`: XML comments and processing instructions inside DFDL annotation
/// bodies (`<dfdl:assert>` and `<dfdl:property>`) are skipped without truncating text.
#[test]
fn test_aud012_comments_and_pis_in_annotations() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r">
    <xs:complexType>
      <xs:sequence>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:sequence><dfdl:property name="separator"><!-- c --><?pi ignored?>,</dfdl:property></dfdl:sequence>
        </xs:appinfo></xs:annotation>
        <xs:element name="a" type="xs:int">
          <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:assert>{ <!-- leading comment --> . eq 7 }</dfdl:assert>
          </xs:appinfo></xs:annotation>
        </xs:element>
        <xs:element name="b" type="xs:int"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).unwrap();
    // Confirm the comma separator survived the embedded comment and PI.
    let mut r = dfdl_core::io::bitstream::BitReader::new(
        dfdl_core::io::SliceByteSource::new(b"7,9"),
        dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
        dfdl_core::io::traits::ByteOrder::BigEndian,
    );
    let mut engine = dfdl_parser::ParserEngine::new(&schema, &mut r);
    assert!(engine.parse_document().is_ok());
}

/// Verifies `AUD-019`: deprecated `dfdl:separatorPolicy` is rejected as SDE under
/// `StrictDfdl10` and emits a deprecation warning under `Compat`.
#[test]
fn test_aud019_separator_policy_strict_vs_compat() {
    use alloc::string::ToString;
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format alignment="1" alignmentUnits="bytes" bitOrder="mostSignificantBitFirst"
      byteOrder="bigEndian" leadingSkip="0" trailingSkip="0" fillByte="%SP;" floating="no"
      initiator="" terminator="" separator="" sequenceKind="ordered" initiatedContent="no"
      encoding="US-ASCII" encodingErrorPolicy="replace" ignoreCase="no" outputNewLine="%LF;"
      textBidi="no" textPadKind="none" textTrimKind="none" lengthKind="delimited"
      representation="text" separatorPosition="infix" separatorPolicy="required"
      escapeSchemeRef=""/>
  </xs:appinfo></xs:annotation>
  <xs:element name="r"><xs:complexType><xs:sequence dfdl:separator=",">
    <xs:element name="a" type="xs:string"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;
    // Strict mode rejects deprecated `separatorPolicy` as SDE.
    let err = SchemaCompiler::new().compile_str(xsd).unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    assert!(err.to_string().contains("separatorPolicy"), "got: {err}");

    // Compat mode compiles and records a deprecation warning referencing `separatorSuppressionPolicy`.
    let (ok_res, warnings) = SchemaCompiler::compat().compile_str_with_resolver_root_and_warnings(
        xsd,
        crate::resolver::MapResolver::new(),
        None,
    );
    let _ok = ok_res.unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("separatorPolicy") && w.contains("deprecated")),
        "expected deprecation warning, got: {warnings:?}"
    );
}

/// Verifies `AUD-019`: `<dfdl:assert>` and its `message` expression resolve XML namespace
/// prefixes declared only on `<dfdl:assert>` (not on `<xs:element>`), producing identical
/// results under both fast-path (`force_general = false`) and general (`true`) evaluation.
#[test]
fn test_aud019_assert_local_ns_env_and_differential_parity() {
    use alloc::string::ToString;
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                           targetNamespace="urn:test:vars"
                           xmlns:def="urn:test:vars">
  <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
    <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"/>
    <dfdl:defineVariable name="v" type="xs:int" defaultValue="42"/>
  </xs:appinfo></xs:annotation>
  <xs:element name="n" type="xs:int" dfdl:length="2">
    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:assert xmlns:loc="urn:test:vars"
                   test="{ $loc:v eq xs:int(.) }"
                   message="{ xs:string($loc:v) }"/>
    </xs:appinfo></xs:annotation>
  </xs:element>
</xs:schema>"#;
    let schema = SchemaCompiler::compat().compile_str(xsd).unwrap();

    // Run both matching (`"42"`) and failing (`"99"`) payloads on fast and general paths.
    for force_general in [false, true] {
        let mut r_ok = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::SliceByteSource::new(b"42"),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        let ok = dfdl_parser::ParserEngine::new(&schema, &mut r_ok)
            .with_force_general_exec(force_general)
            .parse_document();
        assert!(ok.is_ok(), "force_general={force_general}: {ok:?}");

        let mut r_bad = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::SliceByteSource::new(b"99"),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        let err = dfdl_parser::ParserEngine::new(&schema, &mut r_bad)
            .with_force_general_exec(force_general)
            .parse_document()
            .unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Parse);
        assert!(err.to_string().contains("42"), "got: {err}");
    }
}
