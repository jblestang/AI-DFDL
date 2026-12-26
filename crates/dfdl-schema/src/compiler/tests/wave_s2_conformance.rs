//! Wave S2 specification conformance tests for `dfdl-schema` compilation.
//!
//! # Module Purpose
//!
//! This test suite validates Wave S2 conformance fixes across schema document
//! loading, namespace/QName scoping, property resolution, cycle detection, and
//! cross-component validation in `SchemaCompiler`. Each test corresponds to a
//! tracked Wave S2 conformance requirement (`P0-4` through `P0-10`,
//! `P0-19` through `P0-22`, `P1-5`, `P1-6`, `P1-9`, `P1-16`, and `P1-17`).
//!
//! # Architecture Role
//!
//! Tests exercise the full compilation pipeline from XML schema parsing
//! (`schema_doc`) through annotation/property resolution (`annotations`) and
//! HIR lowering (`lower`), verifying both positive HIR/IR outputs
//! (`CompiledSchema` terms, `PropertyStore` values, `VariableMap` entries) and
//! deterministic `DFDLErrorKind::SchemaDefinition` diagnostics (SDEs) or
//! non-fatal warnings. Multi-file scenarios use an in-memory `MapResolver` to
//! isolate `xs:import` and `xs:include` semantics from host filesystem state.
//!
//! # Coverage Summary
//!
//! - **Imports & Includes**: Pure-XSD imports vs. non-DFDL schema warnings
//!   (`P0-4`), chameleon `xs:include` namespace adoption (`P0-5`), `xs:include`
//!   and `xs:import` attribute validation (`P1-5`), and duplicate definitions
//!   across distinct files (`P1-6`).
//! - **References, Inheritance & Cycles**: Unresolved element references
//!   (`P0-6`), `nillable` inheritance through `<xs:element ref>` (`P0-7`),
//!   invalid `xs:simpleType` restriction bases (`P0-8`), circular
//!   `complexType` / element-ref / cross-element group-ref cycles (`P0-9`), and
//!   recursive XSD `cos-element-consistent` checks (`P0-10`).
//! - **Format Scoping & Precedence**: Isolation of root `<dfdl:format>` from
//!   imported components (`P0-19`), propagation of unresolved or cyclic
//!   `<dfdl:format>` references (`P0-20`), full property overlap and
//!   `dfdl:ref` preservation across `GroupRef` (`P0-21`), `dfdl:length` overlap
//!   between element and `simpleType` (`P0-22`), and global declaration
//!   document-format precedence plus `inputValueCalc`/`outputValueCalc`
//!   rejection inside `<dfdl:format>` (`P1-17`).
//! - **QName Scoping & Variable Distinctness**: Strict prefix resolution,
//!   inner `xmlns` shadowing, `target_root` QName forms, and `defineVariable`
//!   namespace binding (`P1-9`), alongside namespace-aware distinctness for
//!   `setVariable` and `newVariableInstance` across combined components
//!   (`P1-16`).
//!
//! # Key Invariants
//!
//! - All invalid DFDL or XSD-subset constructs must fail with
//!   `DFDLErrorKind::SchemaDefinition` rather than silently defaulting (e.g., to
//!   `xs:string`), truncating cycles, or leaking properties across documents.
//! - Multi-document property isolation requires each schema document's own
//!   `<dfdl:format>` to govern its own global declarations without bleeding
//!   into imported or included schemas unless explicitly referenced.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema and XML Schema 1.0 subset)
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL Schema Files, `xs:include`, and `xs:import`)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Standard XML Schema Annotations)
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:format` and short/attribute/element forms)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:defineFormat` and `dfdl:defineEscapeScheme`)
//! - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:defineVariable`)
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:newVariableInstance` and `dfdl:setVariable`)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping Rules for Properties)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (XSD schema composition and `cos-element-consistent`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (XSD simple types and restrictions)

// Import parent test-prelude re-exports (`SchemaCompiler`, `TermKind`, `DFDLErrorKind`, etc.).
use super::*;
// Import in-memory schema resolver used to test multi-file `xs:import` and `xs:include` graphs.
use crate::resolver::MapResolver;

/// Asserts that single-file compilation of `schema` fails with a
/// `DFDLErrorKind::SchemaDefinition` error whose formatted message contains
/// `expected_substr`.
///
/// # Arguments
///
/// - `schema`: Complete XML Schema / DFDL document string passed directly to
///   `SchemaCompiler::compile_str`.
/// - `expected_substr`: Substring expected to appear in the formatted error
///   display string to ensure the failure originates from the intended check
///   rather than an unrelated parse error.
/// - `label`: Short diagnostic label (for example `"P0-6 missing ref"`) included
///   in assertion failure messages to pinpoint the failing sub-case.
///
/// # Panics
///
/// Panics if compilation succeeds, returns an error kind other than
/// `DFDLErrorKind::SchemaDefinition`, or formats an error message lacking
/// `expected_substr`.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
fn assert_sde_contains(schema: &str, expected_substr: &str, label: &str) {
    // Arrange: construct a default compiler instance with standard settings.
    let compiler = SchemaCompiler::compat();
    // Act: compile the single-document schema string without external imports.
    let res = compiler.compile_str(schema);
    // Assert: verify compilation failed before unwrapping the error payload.
    assert!(
        res.is_err(),
        "{}: expected SchemaDefinition error, got Ok",
        label
    );
    // Extract the error and verify its DFDL error classification is SchemaDefinition.
    let err = res.unwrap_err();
    assert_eq!(
        err.kind,
        DFDLErrorKind::SchemaDefinition,
        "{}: expected SchemaDefinition kind, got {:?}",
        label,
        err
    );
    // Format the human-readable diagnostic and verify the expected cause fragment.
    let err_msg = alloc::format!("{}", err);
    assert!(
        err_msg.contains(expected_substr),
        "{}: expected error containing '{}', got: {}",
        label,
        expected_substr,
        err_msg
    );
}

/// Asserts that multi-file compilation of `schema` with `resolver` and optional
/// `root` element QName fails with a `DFDLErrorKind::SchemaDefinition` error
/// containing `expected_substr`.
///
/// Warnings emitted prior to failure are ignored because this helper specifically
/// validates hard Schema Definition Errors across `xs:import` / `xs:include`
/// boundaries.
///
/// # Arguments
///
/// - `schema`: Root schema document string referencing imported or included
///   schema locations resolved by `resolver`.
/// - `resolver`: In-memory `MapResolver` mapping relative `schemaLocation`
///   strings to XML schema document contents.
/// - `root`: Optional root element name (unqualified or QName) passed to
///   `SchemaCompiler::compile_str_with_resolver_root_and_warnings`.
/// - `expected_substr`: Substring expected inside the formatted SDE message.
/// - `label`: Diagnostic context label shown when an assertion fails.
///
/// # Panics
///
/// Panics if compilation succeeds, yields a non-`SchemaDefinition` error kind,
/// or omits `expected_substr` from the formatted error message.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Multi-file DFDL schema composition)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
fn assert_sde_with_resolver_contains(
    schema: &str,
    resolver: MapResolver,
    root: Option<&str>,
    expected_substr: &str,
    label: &str,
) {
    // Arrange: instantiate a compiler using default tunables.
    let compiler = SchemaCompiler::compat();
    // Act: run multi-file compilation collecting both the Result and any non-fatal warnings.
    let (res, _warns) =
        compiler.compile_str_with_resolver_root_and_warnings(schema, resolver, root);
    // Assert: ensure the multi-file schema failed with a SchemaDefinition error.
    assert!(
        res.is_err(),
        "{}: expected SchemaDefinition error, got Ok",
        label
    );
    // Unwrap and confirm the error kind is specifically SchemaDefinition.
    let err = res.unwrap_err();
    assert_eq!(
        err.kind,
        DFDLErrorKind::SchemaDefinition,
        "{}: expected SchemaDefinition kind, got {:?}",
        label,
        err
    );
    // Verify the formatted diagnostic contains the expected failure reason.
    let err_msg = alloc::format!("{}", err);
    assert!(
        err_msg.contains(expected_substr),
        "{}: expected error containing '{}', got: {}",
        label,
        expected_substr,
        err_msg
    );
}

/// P0-4: Verifies that pure-XSD imported schemas (lacking the DFDL namespace or
/// any `dfdl:*` annotations) compile cleanly and supply reusable types and
/// global elements, whereas schemas containing non-DFDL-subset XSD constructs
/// (such as `<xs:attribute>`) emit `"Non-DFDL Schema file ignored"` as a
/// warning instead of aborting compilation.
///
/// # Why This Matters
///
/// Real-world DFDL schemas frequently import shared W3C XML Schema files for
/// common simple-type libraries (`xs:simpleType`, `xs:element`). Those files
/// do not declare `xmlns:dfdl` and must still participate in type/element
/// resolution. Conversely, auxiliary XML Schema files containing constructs
/// outside the DFDL 1.0 subset (such as `<xs:attribute>`) should be gracefully
/// skipped with a warning when unreferenced, rather than causing spurious SDEs.
///
/// # Invariants Verified
///
/// - A valid XSD-subset file with no `xmlns:dfdl` declaration is loaded as a
///   participating schema document, making its global `xs:simpleType` and
///   `xs:element` components resolvable by the importing DFDL schema.
/// - No `"Non-DFDL Schema file ignored"` warning is emitted for valid pure-XSD
///   imports.
/// - An imported file containing non-DFDL XSD declarations (here
///   `<xs:attribute>`) fails DFDL-subset parsing and falls back to ignoring the
///   file with a `"Non-DFDL Schema file ignored"` warning while allowing the
///   importing root element to compile.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL XML Schema 1.0 subset)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL Schema Files and imports)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:import` schema composition)
#[test]
fn test_wave_s2_p0_4_pure_xsd_import_vs_non_dfdl_annotation_warning() {
    // Arrange: shared compiler instance for both import sub-cases.
    let compiler = SchemaCompiler::compat();

    // 1. Valid pure-XSD schema with no dfdl: namespace at all defines a reusable global simpleType.
    // Populate resolver with `pure_types.xsd` exporting `ShortCode` and `pureItem` in `urn:pure`.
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
    // Construct the host DFDL schema importing `pure_types.xsd` and referencing both components.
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
    // Act: compile with `root` selected and collect diagnostic warnings.
    let (compiled_res, warns) = compiler.compile_str_with_resolver_root_and_warnings(
        main_pure,
        pure_resolver,
        Some("root"),
    );
    // Assert: pure-XSD import succeeds without triggering the non-DFDL ignore fallback.
    // Both `p:ShortCode` (xs:simpleType) and `p:pureItem` (xs:element ref) resolved in `urn:pure`.
    assert!(
        compiled_res.is_ok(),
        "pure-XSD import must compile cleanly: {:?}",
        compiled_res.err()
    );
    // Ensure `schema_doc::imports` did not mistakenly classify `pure_types.xsd` as non-DFDL.
    assert!(
        !warns
            .iter()
            .any(|w| w.contains("Non-DFDL Schema file ignored")),
        "pure-XSD import must not be ignored as non-DFDL: {:?}",
        warns
    );

    // 2. Non-DFDL schema using <xs:attribute> fails XSD-subset parse and falls back to ignore warning.
    // Arrange: register an auxiliary schema containing `<xs:attribute>`, which is excluded from DFDL.
    let mut attr_resolver = MapResolver::new();
    attr_resolver.add(
        "other_ann.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:otherann">
            <xs:attribute name="extAttr" type="xs:string"/>
        </xs:schema>"#,
    );
    // Host schema imports `other_ann.xsd` without referencing its disallowed components.
    let main_ann = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:otherann" schemaLocation="other_ann.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Act: compile and capture warnings emitted during import ingestion.
    let (ann_res, ann_warns) =
        compiler.compile_str_with_resolver_root_and_warnings(main_ann, attr_resolver, Some("root"));
    // Assert: compilation succeeds and warns that the non-DFDL schema file was ignored.
    // Because `root` does not depend on `urn:otherann`, skipping `other_ann.xsd` is non-fatal.
    assert!(
        ann_res.is_ok(),
        "non-DFDL schema should be warned & ignored"
    );
    // Check that the exact Daffodil-compatible ignore warning text was emitted.
    assert!(
        ann_warns
            .iter()
            .any(|w| w.contains("Non-DFDL Schema file ignored")),
        "expected Non-DFDL Schema file ignored warning, got: {:?}",
        ann_warns
    );
}

/// P0-5: Verifies full chameleon `xs:include` adoption, where an included
/// schema document without a `targetNamespace` adopts the including schema's
/// `targetNamespace` across all nested components and annotations while
/// retaining its own document-level `<dfdl:format>` properties.
///
/// # Invariants Verified
///
/// - Qualified local elements inside a global `xs:group` (via
///   `elementFormDefault="qualified"`) adopt the enclosing schema's
///   `targetNamespace`.
/// - Local elements explicitly marked `form="qualified"` inside a global
///   complex element also adopt the enclosing `targetNamespace`.
/// - Unprefixed references inside the chameleon file (`ChameleonCode`,
///   `ChameleonGrp`, `vChamp`) resolve within the adopted namespace across
///   `GroupRef`, `XsdType::Complex`, and `dfdl:setVariable` annotations.
/// - Document-level `<dfdl:format>` (`encoding="US-ASCII"`) defined on the
///   included chameleon document continues to govern its components rather than
///   being overwritten by the host schema's `UTF-8` document format.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Schema file inclusion and chameleon schemas)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping rules for properties)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Chameleon `xs:include` semantics)
#[test]
fn test_wave_s2_p0_5_chameleon_include_full_adoption() {
    // Arrange: define a chameleon schema (no `targetNamespace`) with US-ASCII doc format,
    // a variable, a simpleType, a group, and a complex element using `form="qualified"`.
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
    // Host schema declares `targetNamespace="urn:chameleon:host"` and references `tns:chameleonElem`.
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

    // Act: lower the schema into HIR starting from `hostRoot`.
    // Using `compile_hir_str_with_resolver_and_root` preserves lowered `CompiledTerm` metadata
    // (`name.namespace` and `properties.encoding`) for direct inspection.
    let compiler = SchemaCompiler::compat();
    let compiled = compiler
        .compile_hir_str_with_resolver_and_root(main, resolver, Some("hostRoot"))
        .unwrap();
    // Locate `innerLeaf` expanded from `ChameleonGrp` inside `chameleonElem`.
    // This verifies transitive namespace adoption through `GroupRef` -> `ChameleonGrp` -> `innerLeaf`.
    let leaf = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "innerLeaf")
        .unwrap();
    // Assert: `innerLeaf` adopted `urn:chameleon:host` via `elementFormDefault="qualified"`.
    assert_eq!(
        leaf.name.namespace.as_deref(),
        Some("urn:chameleon:host"),
        "chameleon qualified local element must adopt enclosing targetNamespace"
    );
    // Included doc's own encoding (US-ASCII) should govern chameleonElem rather than leaking UTF-8.
    // Document format properties stay scoped to the file where the component was declared.
    assert_eq!(
        leaf.properties.encoding,
        dfdl_core::encoding::EncodingKind::Ascii
    );
    // Locate `localWithForm` and assert explicit `form="qualified"` also adopts `urn:chameleon:host`.
    // Also exercises `dfdl:setVariable ref="vChamp"` resolving `vChamp` in the adopted namespace.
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

/// P0-6: Verifies that an unresolved `<xs:element ref="..."/>` raises a Schema
/// Definition Error instead of silently falling back to `xs:string`, and that
/// unprefixed element references inside a schema with a `targetNamespace` do
/// not cross-bind to globals in `targetNamespace` when no default `xmlns` maps
/// to that namespace.
///
/// # Invariants Verified
///
/// - Prefixed references targeting an absent global element (`tns:doesNotExist`)
///   fail with `"Unable to resolve element reference"`.
/// - Unprefixed references (`ref="target"`) when no default namespace (`xmlns`)
///   is bound resolve in the empty namespace and must not accidentally match a
///   global `<xs:element name="target">` declared in `targetNamespace="urn:a"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QName resolution)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (QName resolution on `ref` attributes)
#[test]
fn test_wave_s2_p0_6_unresolved_element_ref_raises_sde() {
    // Case 1: Prefixed `ref="tns:doesNotExist"` has no matching global element in `urn:a`.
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
    // Assert: missing prefixed global element raises SDE with explicit reference error.
    assert_sde_contains(
        missing_ref,
        "Unable to resolve element reference",
        "P0-6 missing ref",
    );

    // Global exists in urn:a, but referencing element has unprefixed ref with no default xmlns.
    // Case 2: `target` lives in `urn:a`, whereas `ref="target"` resolves to `{}` because no `xmlns="..."` is set.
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
    // Act & Assert: compile with explicit root `tns:root` and verify unprefixed `ref="target"` fails.
    // Specifying `Some("tns:root")` guarantees `tns:root` is lowered rather than `tns:target`.
    let cross_res = SchemaCompiler::compat().compile_str_with_root(cross_ns, Some("tns:root"));
    // Verify lowering rejects `{}` `target` instead of falling back to `{urn:a}target` or `xs:string`.
    assert!(cross_res.is_err(), "P0-6 no cross-ns unprefixed ref");
    assert!(
        alloc::format!("{}", cross_res.unwrap_err())
            .contains("Unable to resolve element reference"),
        "P0-6 expected unresolved element ref error"
    );
}

/// P0-7: Verifies that `<xs:element ref="..."/>` inherits `nillable="true"`
/// from the referenced global element declaration onto `CompiledElement` and
/// triggers downstream nil-property validation on the resulting element term.
///
/// # Invariants Verified
///
/// - When a global element declares `nillable="true"` with a valid
///   `dfdl:nilValue`, referencing it via `<xs:element ref="tns:nilItem"/>`
///   produces a `TermKind::Element` with `is_nillable == true`.
/// - When a nillable global element has an invalid nil configuration
///   (`dfdl:nilKind="literalCharacter"` with empty `dfdl:nilValue=""`), the
///   inherited `is_nillable` flag causes downstream nil validation to emit an
///   SDE when lowering the element reference.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Element references and XSD properties)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil value processing: `nilKind`, `nilValue`, `nilValueDelimiterPolicy`)
#[test]
fn test_wave_s2_p0_7_element_ref_propagates_nillable() {
    // Case 1: Valid nillable global element referenced via `tns:nilItem`.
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
    // Act: lower to HIR and inspect the lowered `nilItem` element term.
    // `nilKind="literalValue"` with `nilValue="-"` and `nilValueDelimiterPolicy="none"` is valid.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str_with_root(ok_schema, Some("root"))
        .unwrap();
    let item_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "nilItem")
        .unwrap();
    // Assert: `is_nillable` was propagated from the global declaration onto the lowered element.
    assert!(
        matches!(item_term.kind, TermKind::Element(ref e) if e.is_nillable),
        "element ref must inherit nillable='true' from global declaration"
    );

    // Downstream nil validation must also fire on the ref (nillable + nilKind='literalCharacter' without nilValue -> SDE).
    // Case 2: Global `badNilItem` combines `nillable="true"`, `nilKind="literalCharacter"`, and empty `nilValue`.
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
    // Act & Assert: lowering `root` validates `badNilItem` via its ref and rejects empty `nilValue`.
    // Per DFDL 1.0 §13.15, `nilKind="literalCharacter"` requires a non-empty character value when `nillable="true"`.
    let bad_res = SchemaCompiler::compat().compile_str_with_root(bad_nil, Some("root"));
    assert!(
        bad_res.is_err(),
        "nillable global via ref with empty literalCharacter nilValue must fail"
    );
}

/// P0-8: Verifies that a named `<xs:simpleType>` restricting either an unknown
/// base type or a `<xs:complexType>` raises a Schema Definition Error instead
/// of silently defaulting to `xs:string`.
///
/// # Invariants Verified
///
/// - `<xs:restriction base="tns:NonExistentBase"/>` produces an SDE mentioning
///   `"unknown or non-simple base type"`.
/// - `<xs:restriction base="tns:SomeCT"/>` targeting a named `complexType`
///   produces the same SDE, upholding DFDL's restriction that simple types may
///   only derive from built-in or user-defined simple types.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (DFDL Simple Types)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type restriction base validity)
#[test]
fn test_wave_s2_p0_8_simple_type_invalid_base_raises_sde() {
    // Case 1: Simple type restricts a QName (`tns:NonExistentBase`) that is not defined in the schema.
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
    // Assert: fails with explicit unknown/non-simple base type SDE.
    assert_sde_contains(
        unknown_base,
        "unknown or non-simple base type",
        "P0-8 unknown base",
    );

    // Case 2: Simple type restricts an existing global `xs:complexType` (`tns:SomeCT`), which is illegal.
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
    // Assert: fails with the same base-type validation SDE.
    assert_sde_contains(
        complex_base,
        "unknown or non-simple base type",
        "P0-8 complex base",
    );
}

/// P0-9: Verifies that recursive schema component cycles across `complexType`
/// definitions, `<xs:element ref>` chains, and cross-element `<xs:group ref>`
/// expansions all raise Schema Definition Errors instead of truncating or
/// causing unbounded recursion.
///
/// # Invariants Verified
///
/// - Direct `complexType` self-recursion (`Node -> next: tns:Node`) fails with
///   `"Circular complexType"`.
/// - Self-referential global element chains (`root -> ref="tns:root"`) fail
///   with `"Circular element reference"`.
/// - Indirect mutual recursion crossing element and group boundaries
///   (`root -> group G -> element holder -> group G`) preserves the active group
///   stack across element lowering and fails with `"Circular group reference"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex types and non-recursive DFDL structures)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Model groups and group references)
#[test]
fn test_wave_s2_p0_9_circular_type_elem_ref_and_group_ref_raise_sde() {
    // Case 1: Named complexType `Node` contains a child element of type `tns:Node`.
    // Without active-type tracking during complexType lowering, this would infinitely recurse or truncate.
    let cyclic_ct = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:cyc" targetNamespace="urn:cyc">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:complexType name="Node">
            <xs:sequence><xs:element name="next" type="tns:Node"/></xs:sequence>
        </xs:complexType>
        <xs:element name="root" type="tns:Node"/>
    </xs:schema>"#;
    // Assert: cycle detector reports circular complexType reference.
    assert_sde_contains(cyclic_ct, "Circular complexType", "P0-9 cyclic complexType");

    // Case 2: Global element `root` directly references itself via `<xs:element ref="tns:root"/>`.
    // Active element-ref stack catches self-reference on the second visit to `{urn:cyc}root`.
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
    // Assert: element-reference cycle detector reports circular element reference.
    assert_sde_contains(
        cyclic_elem_ref,
        "Circular element reference",
        "P0-9 cyclic element ref",
    );

    // Cross-element mutual group recursion: elem A -> grp G -> elem B -> grp G.
    // Case 3: Group `G` defines an inline complex element `holder` that re-references `tns:G`.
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
    // Assert: group stack propagates through nested element `holder` to catch `tns:G` re-entry.
    assert_sde_contains(
        cyclic_cross_elem_group,
        "Circular group reference",
        "P0-9 cross-element cyclic group ref",
    );
}

/// P0-10: Verifies recursive enforcement of XSD `cos-element-consistent`
/// (Element Declarations Consistent), rejecting same-QName elements with
/// conflicting types across both `xs:sequence` and `xs:choice` particles
/// (including across nested sequences, `<xs:group ref>`, and
/// `<xs:element ref>`), while permitting multiple occurrences sharing identical
/// types.
///
/// # Compiler Mechanism
///
/// Particle consistency checking cannot stop at direct children of a complex
/// type's top-level model group: it must flatten/recurse through nested
/// `<xs:sequence>` and `<xs:choice>` groups and follow `<xs:group ref>` and
/// `<xs:element ref>` targets, keying each element by its expanded QName
/// `(namespace, local_name)`.
///
/// # Invariants Verified
///
/// - A local `xs:string` element `dup` and a nested `<xs:group ref>` bringing
///   in an `xs:int` element `dup` inside the same outer model group fail with
///   `"Multiple elements with name 'dup', with different types, appear in the model group"`.
/// - Inside an `xs:choice`, a qualified global `<xs:element ref="tns:item"/>`
///   (`xs:int`) and a qualified local `<xs:element name="item" type="xs:string"/>`
///   placed in nested sequences conflict on `{urn:cos}item` and raise SDE.
/// - Same-QName elements with identical types (`xs:string` and `xs:string`)
///   across nested sequences compile successfully.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Model group particle consistency)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`cos-element-consistent` constraint)
#[test]
fn test_wave_s2_p0_10_recursive_cos_element_consistent() {
    // Nested sequence inside sequence with conflicting types via group ref.
    // Case 1: Outer sequence has `dup: xs:string`, nested sequence expands `InnerGrp` containing `dup: xs:int`.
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
    // Assert: recursive particle walk detects type mismatch on `dup` across sequence and group ref.
    assert_sde_contains(
        seq_conflict,
        "Multiple elements with name 'dup', with different types, appear in the model group",
        "P0-10 sequence nested group conflict",
    );

    // Same QName via global element ref vs local element inside choice with different types.
    // Case 2: `elementFormDefault="qualified"` places local `item` in `urn:cos`, matching `tns:item`.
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
    // Assert: recursive `xs:choice` validation detects the `{urn:cos}item` type conflict.
    assert_sde_contains(
        choice_conflict,
        "Multiple elements with name 'item', with different types, appear in the model group",
        "P0-10 choice nested conflict via ref",
    );

    // Identical types across nested sequences in a sequence must succeed.
    // Case 3: Both occurrences of `x` resolve to `xs:string`, satisfying `cos-element-consistent`.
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
    // Assert: consistent nested same-QName elements compile cleanly.
    // Both `x` declarations share `(None, "x")` and type `xs:string`, so no conflict is raised.
    assert!(SchemaCompiler::compat().compile_str(valid_same).is_ok());
}

/// P0-19: Verifies that a root schema document's top-level `<dfdl:format>`
/// annotation never leaks across schema document boundaries into imported
/// components whose own schema document omits a `<dfdl:format>` annotation.
///
/// # Invariants Verified
///
/// - When an importing root schema specifies `encoding="ISO-8859-1"` and
///   `byteOrder="littleEndian"` in its document `<dfdl:format>`, those defaults
///   apply only within the importing document.
/// - Components declared inside an imported schema (`no_fmt_imp.dfdl.xsd`) that
///   has no document `<dfdl:format>` receive standard compiler defaults (`UTF-8`
///   and `BigEndian`) rather than inheriting the importer's document format.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL schema files and `xs:import` isolation)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:format` defaults per schema document)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping rules for properties across schema documents)
#[test]
fn test_wave_s2_p0_19_root_format_does_not_leak_to_imports() {
    // Arrange: register an imported schema defining `impParent` and `impLeaf` without any `<dfdl:format>`.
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
    // Root schema sets `encoding="ISO-8859-1"` and `byteOrder="littleEndian"` and references `imp:impParent`.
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
    // Act: lower the schema starting at `root` and look up the imported child term `impLeaf`.
    // Document formats are tracked per source document so `importer`'s format stays local.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str_with_resolver_and_root(importer, resolver, Some("root"))
        .unwrap();
    // Find `impLeaf` among lowered HIR terms to check its effective resolved properties.
    let imp_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "impLeaf")
        .unwrap();
    // Assert: `impLeaf` retains compiler defaults (`Utf8`, `BigEndian`) rather than importer settings.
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

/// P0-20: Verifies that unresolved `dfdl:ref` targets and circular
/// `<dfdl:defineFormat>` reference chains inside any document-level
/// `<dfdl:format>` annotation (including imported schemas that are not directly
/// referenced by the root element) propagate as Schema Definition Errors rather
/// than being silently ignored.
///
/// # Compiler Mechanism
///
/// Document-level `<dfdl:format>` annotations are resolved eagerly for every
/// loaded schema document—even format-only imports that declare no global
/// elements—so invalid `dfdl:ref` chains cannot hide behind lazy element
/// lowering.
///
/// # Invariants Verified
///
/// - An imported component-bearing document whose `<dfdl:format ref="imp:NonExistentFormat"/>`
///   points to an undefined named format fails with `"NonExistentFormat not found"`.
/// - An imported document whose `<dfdl:format ref="imp:A"/>` traverses a mutual
///   `defineFormat` cycle (`A -> B -> A`) fails with `"Circular dfdl:defineFormat"`,
///   even when no element from that imported document is instantiated.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:format` and `ref` attribute resolution)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:defineFormat` chaining)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
#[test]
fn test_wave_s2_p0_20_doc_format_unresolved_and_circular_ref_raise_sde() {
    // Case 1: Imported schema has a global element and a doc `<dfdl:format ref="imp:NonExistentFormat"/>`.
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
    // Host schema imports `bad_imp.dfdl.xsd` while `root` itself is a plain `xs:string`.
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:imp="urn:badfmt">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:badfmt" schemaLocation="bad_imp.dfdl.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: unresolved `doc_format` ref raises SDE during compilation.
    assert_sde_with_resolver_contains(
        main,
        resolver,
        Some("root"),
        "NonExistentFormat not found",
        "P0-20 unresolved doc_format ref on component-bearing import",
    );

    // Circular defineFormat referenced from an imported document's <dfdl:format> also fails.
    // Case 2: Format-only imported document defines `A -> B -> A` cycle referenced by `<dfdl:format ref="imp:A"/>`.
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
    // Act & Assert: importing `cyc_imp.dfdl.xsd` triggers cycle detection on `defineFormat`.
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

/// P0-21: Verifies that `GroupRef` property combining checks for duplicate
/// specification across *all* DFDL properties (rather than a legacy 9-key
/// subset), preserves properties resolved through the global `<xs:group>`'s
/// own `dfdl:ref`, and respects inner-wins document-format precedence.
///
/// # Invariants Verified
///
/// - Specifying `dfdl:alignment` on both `<xs:group ref="tns:G">` (`2`) and the
///   referenced global group's `<xs:sequence>` (`4`) raises an SDE naming
///   `alignment`.
/// - When the global group's sequence references a named format via
///   `dfdl:ref="tns:SemiFmt"` (setting `separator=";"`), lowering `<xs:group ref="tns:G"/>`
///   preserves `separator=";"` on the resulting `TermKind::Sequence`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Property combining and overlap prohibition)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping rules for group references and `dfdl:ref`)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and group references)
#[test]
fn test_wave_s2_p0_21_group_ref_full_overlap_and_ref_preservation() {
    // Overlap on `alignment` (outside legacy 9-key list) must raise SDE.
    // Case 1: Global sequence sets `dfdl:alignment="4"` and group reference overrides with `dfdl:alignment="2"`.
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
    // Assert: full property-key overlap detection rejects the duplicate `alignment` property.
    assert_sde_contains(
        overlap_non_legacy,
        "alignment",
        "P0-21 GroupRef overlap on alignment",
    );

    // Global group's own dfdl:ref resolved property (separator=";") must be preserved across GroupRef.
    // Case 2: Global sequence uses `dfdl:ref="tns:SemiFmt"` to supply `separator=";"` for its children.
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
    // Act: compile to HIR and inspect the lowered sequence's resolved `separator` property.
    // Match `TermKind::Sequence(_)` to inspect the expanded group sequence's `PropertyStore`.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str(grp_with_ref)
        .unwrap();
    let seq_sep = compiled.terms().iter().find_map(|t| match t.kind {
        TermKind::Sequence(_) => t.properties.separator_str(),
        _ => None,
    });
    // Assert: `separator=";"` from `SemiFmt` survived `GroupRef` property merging.
    // Previously, `GroupRef` merging risked dropping resolved `dfdl:ref` properties on global groups.
    assert_eq!(
        seq_sep,
        Some(";"),
        "GroupRef must preserve global group's dfdl:ref properties"
    );
}

/// P0-22: Verifies that declaring `dfdl:length` on both an `<xs:element>` and
/// its referenced named `<xs:simpleType>` raises a Schema Definition Error
/// rather than being masked by treating `dfdl:length` as an XSD facet.
///
/// # Invariants Verified
///
/// - DFDL format properties (`dfdl:length`) follow single-assignment combining
///   rules across an element declaration and its named `xs:simpleType`, so
///   re-specifying `dfdl:length` on both (`5` on `Len5`, `6` on `root`) fails
///   with an SDE referencing `length`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Non-overlapping property combining on schema components)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping rules between element and simpleType)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:length` and `dfdl:lengthKind`)
#[test]
fn test_wave_s2_p0_22_dfdl_length_overlap_element_and_simple_type_raises_sde() {
    // Arrange: `Len5` sets `dfdl:length="5"` and element `root` also specifies `dfdl:length="6"`.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:len" targetNamespace="urn:len">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="explicit"/>
        <xs:simpleType name="Len5" dfdl:length="5">
            <xs:restriction base="xs:string"/>
        </xs:simpleType>
        <xs:element name="root" type="tns:Len5" dfdl:length="6"/>
    </xs:schema>"#;
    // Act & Assert: compiler rejects overlapping `dfdl:length` across element and simpleType.
    assert_sde_contains(
        schema,
        "length",
        "P0-22 dfdl:length overlap with simpleType",
    );
}

/// P1-5: Verifies strict validation of `<xs:include>` and `<xs:import>`
/// attributes in accordance with DFDL 1.0 / XML Schema 1.0 schema composition
/// rules.
///
/// # Invariants Verified
///
/// - `<xs:include>` without a `schemaLocation` attribute fails with an SDE
///   mentioning `schemaLocation`.
/// - `<xs:include>` carrying a `namespace` attribute (invalid in XSD) fails
///   with an SDE mentioning `namespace`.
/// - `<xs:import namespace=""/>` with an empty namespace string is rejected
///   (`"cannot be empty"`).
/// - A no-namespace schema containing `<xs:import schemaLocation="other.xsd"/>`
///   without a `namespace` attribute violates XSD `src-import.1.2` and fails
///   with an SDE mentioning `no-namespace`.
/// - `<xs:import>` targeting the enclosing schema's own `targetNamespace` (even
///   without `schemaLocation`) fails with `"own targetNamespace"`.
/// - `<xs:import>` specifying a non-built-in `schemaLocation` that cannot be
///   resolved fails with `"Failed to import schema"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL schema files, `xs:include`, and `xs:import`)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`src-include` and `src-import.1.2` constraints)
#[test]
fn test_wave_s2_p1_5_include_and_import_attribute_validation() {
    // xs:include without schemaLocation
    // Case 1: Missing required `schemaLocation` on `<xs:include/>`.
    let inc_no_loc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:include/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: missing `schemaLocation` fails with SDE naming `schemaLocation`.
    assert_sde_contains(
        inc_no_loc,
        "schemaLocation",
        "P1-5 include missing schemaLocation",
    );

    // xs:include with namespace attribute
    // Case 2: Forbidden `namespace` attribute on `<xs:include>`.
    let inc_with_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:include namespace="urn:other" schemaLocation="a.xsd"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: `<xs:include>` cannot switch namespaces; only `xs:import` carries `namespace`.
    assert_sde_contains(inc_with_ns, "namespace", "P1-5 include with namespace");

    // xs:import with empty namespace=""
    // Case 3: Empty `namespace=""` on `<xs:import>` is illegal per XML Namespaces/XSD.
    let imp_empty_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:host">
        <xs:import namespace=""/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: empty-string namespace attribute is rejected before attempting resolution.
    assert_sde_contains(
        imp_empty_ns,
        "cannot be empty",
        "P1-5 import empty namespace",
    );

    // src-import.1.2: no-namespace schema importing without namespace attribute
    // Case 4: Enclosing schema has no `targetNamespace`, so `<xs:import>` must provide `namespace`.
    let imp_no_ns_to_no_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:import schemaLocation="other.xsd"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: XSD `src-import.1.2` requires `xs:include` for same-no-namespace composition.
    assert_sde_contains(imp_no_ns_to_no_ns, "no-namespace", "P1-5 src-import.1.2");

    // xs:import specifying own targetNamespace even without schemaLocation
    // Case 5: Self-import (`namespace == targetNamespace`) must use `xs:include` instead.
    let imp_own_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:self">
        <xs:import namespace="urn:self"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: importing one's own `targetNamespace` is rejected even when `schemaLocation` is omitted.
    assert_sde_contains(
        imp_own_ns,
        "own targetNamespace",
        "P1-5 import own targetNamespace",
    );

    // xs:import with unresolvable non-builtin schemaLocation
    // Case 6: Missing external `schemaLocation` file fails instead of silently skipping.
    let imp_missing_loc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:import namespace="urn:missing" schemaLocation="does_not_exist.dfdl.xsd"/>
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert: unresolvable `schemaLocation` for non-builtin namespaces raises SDE.
    assert_sde_contains(
        imp_missing_loc,
        "Failed to import schema",
        "P1-5 unresolvable import location",
    );
}

/// P1-6: Verifies that duplicate global definitions declared across two
/// *distinct* schema files — even when their ASTs are structurally identical —
/// record conflicts and raise Schema Definition Errors rather than being
/// deduplicated as a diamond include of the same file.
///
/// # Compiler Mechanism
///
/// Diamond includes of the *same* resolved file/URI are idempotent in XSD,
/// whereas two *different* source files defining the same global QName in the
/// same target namespace represent a true duplicate definition error regardless
/// of structural equivalence.
///
/// # Invariants Verified
///
/// - Identical global `<xs:element name="dupEl" type="xs:string"/>` in two
///   separate included files (`f1.dfdl.xsd` and `f2.dfdl.xsd`) fails with
///   `"More than one definition for name: dupEl"`.
/// - Identical `<dfdl:defineVariable name="sharedV" type="xs:int"/>` across
///   `v1.dfdl.xsd` and `v2.dfdl.xsd` fails with
///   `"More than one definition for variable sharedV"`.
/// - Identical `<dfdl:defineEscapeScheme name="esc">` across `e1.dfdl.xsd` and
///   the including main schema fails with
///   `"More than one definition for escapeScheme esc"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Multiple file inclusion and component uniqueness)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:defineEscapeScheme` naming uniqueness)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:defineVariable` naming uniqueness)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
#[test]
fn test_wave_s2_p1_6_duplicate_definitions_across_distinct_files() {
    // 1. Identical global element in two distinct included files -> SDE.
    // Arrange: `f1.dfdl.xsd` and `f2.dfdl.xsd` both define `{urn:dup}dupEl` with identical types.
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
    // Act & Assert: including both distinct files raises duplicate global element SDE.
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
    // Arrange: `v1.dfdl.xsd` and `v2.dfdl.xsd` both define `{urn:dup}sharedV`.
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
    // Act & Assert: including both files reports duplicate `defineVariable` conflict.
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
    // Arrange: `e1.dfdl.xsd` defines `{urn:dup}esc`, and the host schema redefines `{urn:dup}esc`.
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
    // Act & Assert: duplicate escapeScheme definition across distinct files fails with SDE.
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

/// P1-9: Verifies strict XML QName namespace resolution, lexical prefix
/// shadowing, explicit `target_root` QName syntax (`{}local` vs. `pfx:local`),
/// and `<dfdl:defineVariable>` namespace ownership under a default XML Schema
/// namespace (`xmlns="http://www.w3.org/2001/XMLSchema"`).
///
/// # Invariants Verified
///
/// - Undeclared namespace prefixes (`ghost:*`) are rejected with
///   `"Undeclared namespace prefix 'ghost'"` across `<xs:element ref>`,
///   `<xs:group ref>`, `dfdl:hiddenGroupRef`, and `<dfdl:setVariable ref>`.
/// - An inner `xmlns:p="urn:inner"` binding on `<xs:element>` shadows the outer
///   `xmlns:p="urn:outer"` binding for both `type="p:InnerType"` and
///   element-local QName resolution.
/// - `target_root` handles Clark-style `{}localOnly` (empty namespace) and
///   prefixed `b:shared` (`urn:nsb`), while rejecting `{}shared` when `shared`
///   only exists in `urn:nsb`.
/// - `<dfdl:defineVariable name="myVar">` in a schema whose default `xmlns` is
///   `http://www.w3.org/2001/XMLSchema` still binds the variable into
///   `targetNamespace` (`urn:varhost`) rather than the XSD namespace.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:defineVariable` target namespace binding)
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:setVariable` `ref` QName resolution)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (`dfdl:hiddenGroupRef` QName resolution)
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Lexical `xmlns` prefix scoping)
#[test]
fn test_wave_s2_p1_9_strict_qname_scoping_and_shadowing() {
    // 1. Undeclared prefixes rejected on element/@ref, group/@ref, hiddenGroupRef, setVariable/@ref.
    // Subcase 1a: Undeclared `ghost` prefix on `<xs:element ref="ghost:item"/>`.
    let undecl_elem_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element ref="ghost:item"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_sde_contains(
        undecl_elem_ref,
        "Undeclared namespace prefix 'ghost'",
        "P1-9 element ref",
    );

    // Subcase 1b: Undeclared `ghost` prefix on `<xs:group ref="ghost:grp"/>`.
    let undecl_group_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:group ref="ghost:grp"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_sde_contains(
        undecl_group_ref,
        "Undeclared namespace prefix 'ghost'",
        "P1-9 group ref",
    );

    // Subcase 1c: Undeclared `ghost` prefix on `dfdl:hiddenGroupRef="ghost:hgrp"`.
    let undecl_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root"><xs:complexType>
            <xs:sequence dfdl:hiddenGroupRef="ghost:hgrp"/>
        </xs:complexType></xs:element>
    </xs:schema>"#;
    assert_sde_contains(
        undecl_hgr,
        "Undeclared namespace prefix 'ghost'",
        "P1-9 hiddenGroupRef",
    );

    // Subcase 1d: Undeclared `ghost` prefix on `<dfdl:setVariable ref="ghost:v"/>`.
    let undecl_set_var = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="ghost:v" value="1"/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    assert_sde_contains(
        undecl_set_var,
        "Undeclared namespace prefix 'ghost'",
        "P1-9 setVariable ref",
    );

    // 2. Inner shadowed xmlns prefix (`xmlns:p="urn:inner"` shadowing `xmlns:p="urn:outer"`).
    // Arrange: `inner.dfdl.xsd` defines `{urn:inner}InnerType` restricting `xs:int`.
    let mut shadow_res = MapResolver::new();
    shadow_res.add(
        "inner.dfdl.xsd",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            targetNamespace="urn:inner">
            <xs:simpleType name="InnerType"><xs:restriction base="xs:int"/></xs:simpleType>
        </xs:schema>"#,
    );
    // Element `root` rebinds `xmlns:p="urn:inner"` locally, overriding root `xmlns:p="urn:outer"`.
    let shadow_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:p="urn:outer"
        targetNamespace="urn:outer">
        <dfdl:format representation="text" encoding="UTF-8" byteOrder="bigEndian" lengthKind="delimited"/>
        <xs:import namespace="urn:inner" schemaLocation="inner.dfdl.xsd"/>
        <xs:element name="root" xmlns:p="urn:inner" type="p:InnerType"/>
    </xs:schema>"#;
    // Act & Assert: `p:InnerType` resolves to `urn:inner`'s `xs:int` restriction, while `p:root` selects `{urn:outer}root`.
    // Notice `p` on `target_root` uses the root `<xs:schema>` binding (`urn:outer`), whereas `type="p:InnerType"` uses the element's shadowed `xmlns:p`.
    let compiled_shadow = SchemaCompiler::compat()
        .compile_hir_str_with_resolver_and_root(shadow_schema, shadow_res, Some("p:root"))
        .unwrap();
    // Inspect the root term's lowered IR type to confirm `p:InnerType` (`xs:int`) was resolved.
    let root_term = compiled_shadow.terms().first().unwrap();
    assert!(matches!(
        root_term.kind,
        TermKind::Element(ref e) if e.type_ir == CompiledType::Simple(DfdlSimpleType::Int)
    ));

    // 3. target_root with {}local and pfx:local when imported schema has another targetNamespace element.
    // Arrange: no-namespace host defines `localOnly`, and imports `{urn:nsb}shared`.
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
    // Assert: `{}localOnly` and `b:shared` resolve cleanly, whereas `{}shared` fails namespace matching.
    // Clark notation `{}localOnly` explicitly requires an empty namespace URI (`None`).
    assert!(SchemaCompiler::compat()
        .compile_str_with_resolver_and_root(root_main, root_res.clone(), Some("{}localOnly"))
        .is_ok());
    // Prefixed `b:shared` maps `b` via the root schema's `xmlns:b="urn:nsb"` declaration.
    assert!(SchemaCompiler::compat()
        .compile_str_with_resolver_and_root(root_main, root_res.clone(), Some("b:shared"))
        .is_ok());
    // `{}shared` must fail rather than falling back to local-name-only matching against `{urn:nsb}shared`.
    assert!(
        SchemaCompiler::compat()
            .compile_str_with_resolver_and_root(root_main, root_res, Some("{}shared"))
            .is_err(),
        "empty-namespace target_root must not match urn:nsb element"
    );

    // 4. defineVariable in schema with default xmlns="http://www.w3.org/2001/XMLSchema" scopes to targetNamespace.
    // Arrange: unprefixed XSD elements use default `xmlns`, while `myVar` must still reside in `urn:varhost`.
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
    // Act & Assert: compile and verify `VariableMap` records `{urn:varhost}myVar`.
    let compiled_var = SchemaCompiler::compat()
        .compile_str(default_xsd_var)
        .unwrap();
    assert!(
        compiled_var
            .instantiate_variable_map()
            .variables
            .iter()
            .any(|v| v.name.namespace.as_deref() == Some("urn:varhost")
                && v.name.local_name == "myVar"),
        "defineVariable must use targetNamespace even with xmlns=XMLSchema"
    );
}

/// P1-16: Verifies that `dfdl:setVariable` and `dfdl:newVariableInstance`
/// enforce namespace-aware variable distinctness across combined schema
/// components (`element ref` + global `element`, `element` + `simpleType`, and
/// `group ref` + global `group`), while permitting variables that share a local
/// name across distinct namespaces.
///
/// # Compiler Mechanism
///
/// During HIR lowering, statement annotations attached at a reference site and
/// on the referenced definition (or type) execute in the same component scope.
/// Distinctness must therefore be evaluated over the combined list using full
/// expanded QNames `(namespace, local_name)` rather than local names alone.
///
/// # Invariants Verified
///
/// - Setting the same variable (`tns:v`) on both `<xs:element ref="tns:g"/>`
///   and the referenced global `<xs:element name="g">` raises an SDE containing
///   `"Variables set by setVariable must be distinct"`.
/// - Setting `tns:v` on both `<xs:element name="root" type="tns:ST"/>` and
///   `<xs:simpleType name="ST">` raises the same `setVariable` distinctness SDE.
/// - Declaring `<dfdl:newVariableInstance ref="tns:v">` on both
///   `<xs:group ref="tns:G"/>` and the global group's `<xs:sequence>` raises an
///   SDE containing `"newVariableInstances must all be distinct"`.
/// - Setting both `tns:v` (`{urn:mainv}v`) and `ov:v` (`{urn:otherv}v`) on the
///   same element succeeds because QNames differ by namespace URI.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (`dfdl:newVariableInstance` distinctness rules)
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:setVariable` distinctness across combined components)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Definition Errors)
#[test]
fn test_wave_s2_p1_16_cross_component_variable_distinctness() {
    // 1. Element ref + global element setting the same variable -> SDE.
    // Arrange: both global `g` and `<xs:element ref="tns:g"/>` execute `<dfdl:setVariable ref="tns:v"/>`.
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
    // Act & Assert: combining element ref and global element detects the duplicate `setVariable`.
    // Also confirms `compile_str_with_root` locates `tns:root` and evaluates combined variable statements.
    let err_elem_ref_dup = SchemaCompiler::compat()
        .compile_str_with_root(elem_ref_dup, Some("tns:root"))
        .unwrap_err();
    // Verify the exact DFDL SDE diagnostic message for duplicate `setVariable` assignments.
    assert!(
        alloc::format!("{}", err_elem_ref_dup)
            .contains("Variables set by setVariable must be distinct"),
        "P1-16 elemRef+global: got {}",
        err_elem_ref_dup
    );

    // 2. Element + simpleType setting the same variable -> SDE.
    // Arrange: `root` sets `tns:v` and its type `tns:ST` also sets `tns:v`.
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
    // Assert: element + simpleType variable combination rejects duplicate `setVariable`.
    assert_sde_contains(
        elem_st_dup,
        "Variables set by setVariable must be distinct",
        "P1-16 elem+simpleType",
    );

    // 3. Group ref + global group declaring newVariableInstance on same variable -> SDE.
    // Arrange: both `<xs:group ref="tns:G"/>` and `<xs:group name="G">` create a `newVariableInstance` for `tns:v`.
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
    // Assert: group ref + global group rejects duplicate `newVariableInstance` declarations.
    assert_sde_contains(
        grp_nvi_dup,
        "newVariableInstances must all be distinct",
        "P1-16 groupRef+group nvi",
    );

    // 4. Same local variable name in TWO distinct namespaces on the same element must succeed.
    // Arrange: `other_v.dfdl.xsd` defines `{urn:otherv}v` while host defines `{urn:mainv}v`.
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
    // Act & Assert: namespace-aware QName comparison allows `{urn:mainv}v` and `{urn:otherv}v` together.
    assert!(
        SchemaCompiler::compat()
            .compile_str_with_resolver(distinct_ns_vars, ns_res)
            .is_ok(),
        "same local variable name in distinct namespaces must be allowed"
    );
}

/// P1-17: Verifies that a global element declaration's document-level
/// `<dfdl:format>` takes precedence over the referencing document's
/// `<dfdl:format>` when resolved through `<xs:element ref>`, and that
/// `<dfdl:format>` rejects `dfdl:inputValueCalc` and `dfdl:outputValueCalc`.
///
/// # Compiler Mechanism
///
/// Per DFDL 1.0 property scoping, a global element declaration brings the
/// document-level default format from its *declaring* schema file, overriding
/// the caller document's `<dfdl:format>` across `<xs:element ref>`. Meanwhile,
/// computed-value properties (`inputValueCalc` / `outputValueCalc`) are
/// element-only properties and are forbidden on `<dfdl:format>`.
///
/// # Invariants Verified
///
/// - When `global_decl.dfdl.xsd` specifies `encoding="US-ASCII"` in its
///   document `<dfdl:format>` and the referencing document specifies
///   `encoding="UTF-8"`, lowering `<xs:element ref="gd:globalStr"/>` produces a
///   term with `EncodingKind::Ascii` (declaration's document format wins over
///   reference site's document format).
/// - Placing `inputValueCalc="{ 'x' }"` inside a `<dfdl:format>` annotation
///   (even inside an imported schema) is rejected as an SDE stating
///   `"inputValueCalc/outputValueCalc is not allowed in dfdl:format"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:format` defaults and excluded properties)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Document-level format scoping across `element ref`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` / `dfdl:outputValueCalc` element-only placement)
#[test]
fn test_wave_s2_p1_17_global_doc_format_precedence_and_calc_rejection() {
    // Case 1: Imported `global_decl.dfdl.xsd` sets `encoding="US-ASCII"` on its document `<dfdl:format>`.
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
    // Referencing document sets `encoding="UTF-8"` and pulls in `gd:globalStr` via `<xs:element ref>`.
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
    // Act: lower to HIR starting at `root` and locate the lowered `globalStr` term.
    // Lowering resolves `gd:globalStr` against `global_decl.dfdl.xsd`'s `doc_formats` scope.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str_with_resolver_and_root(referencing, resolver, Some("root"))
        .unwrap();
    // Find `globalStr` in the flat lowered term table to verify its effective encoding.
    let global_ref_term = compiled
        .terms()
        .iter()
        .find(|t| t.name.local_name == "globalStr")
        .unwrap();
    // Assert: `globalStr` uses `EncodingKind::Ascii` from its declaring document.
    // Per DFDL 1.0 §8.1, the declaring schema document's `<dfdl:format>` takes precedence over the caller's.
    assert_eq!(
        global_ref_term.properties.encoding,
        dfdl_core::encoding::EncodingKind::Ascii,
        "global declaration's doc format must take precedence over referencing doc's format"
    );

    // Imported document <dfdl:format> specifying inputValueCalc must be rejected as SDE.
    // Case 2: `ivc_fmt.dfdl.xsd` places `inputValueCalc` directly on `<dfdl:format>`.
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
    // Assert: value-calc properties on `<dfdl:format>` are unconditionally rejected as SDE.
    assert_sde_with_resolver_contains(
        host_ivc,
        ivc_resolver,
        Some("root"),
        "inputValueCalc/outputValueCalc is not allowed in dfdl:format",
        "P1-17 inputValueCalc in doc_format",
    );
}
