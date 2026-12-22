//! Wave S4 DFDL compiler conformance test suite (`P2-1` through `P2-11`).
//!
//! Exercises schema-compilation invariants, Schema Definition Error (SDE) and
//! Schema Definition Warning (SDW) diagnostics, resolver caching, format
//! property scoping, model-group lowering, and representation validation rules
//! enforced by `SchemaCompiler`.
//!
//! # Architecture Role
//!
//! This module sits in the `compiler::tests` unit/integration test layer of
//! `dfdl-schema`. Each test compiles minimal self-contained DFDL schemas against
//! standard baseline format properties (`FMT`) and verifies either:
//! - rejection with `DFDLErrorKind::SchemaDefinition` and expected diagnostic text,
//! - emission of non-fatal warnings without spurious noise, or
//! - exact lowered IR properties on `CompiledSchema`, `CompiledElement`,
//!   `CompiledSequence`, and `TermKind`.
//!
//! # Key Invariants Covered
//!
//! - Structural XML Schema and `xs:NCName` checks on elements, types, and groups.
//! - Cache-key isolation by `(base_uri, location)` in `CachingResolver`.
//! - Whitespace preservation in `<dfdl:property>` elements and namespace
//!   inheritance in `<dfdl:defineFormat>` / `<dfdl:format>` resolution.
//! - Non-inheritance of `dfdl:separator` across nested unseparated sequences,
//!   alongside delimiter-vs-child encoding compatibility checks.
//! - Accurate lowering of `<xs:group>` wrappers (`Sequence` vs `Choice`),
//!   `occursCountKind` / `occursStopValue` checks on zero/unbounded arrays,
//!   and un-shadowed binary integer minimum-bit-length diagnostics.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (Schema Definition Errors and Warnings)
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL XML Schema subset)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL annotations and `defineFormat`)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Property syntax forms)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property scoping rules)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, delimiters, and `lengthKind`)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple types: text and binary numbers)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and occurrence validation)

use super::*;
use crate::resolver::{CachingResolver, MapResolver, SchemaResolver};

/// Standard XML Schema (`xs`) and DFDL 1.0 (`dfdl`) namespace attribute header.
///
/// Embedded into synthetic `<xs:schema>` test wrappers so every conformance
/// schema binds canonical prefixes without repeating namespace URIs.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
const HDR: &str =
    r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/""#;

/// Baseline `<dfdl:format>` declaration providing complete default properties.
///
/// Supplies explicit defaults for byte order, bit order, alignment, UTF-8 text
/// encoding, delimited length framing, number/boolean/calendar formatting, and
/// sequence occurrence policies so conformance tests isolate the single rule
/// under test without failing on unrelated missing format defaults.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
const FMT: &str = r#"<dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" encoding="UTF-8" representation="text" lengthKind="delimited" lengthUnits="bytes" textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardZeroRep="" textPadKind="none" textTrimKind="none" emptyValueDelimiterPolicy="none" initiatedContent="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" sequenceKind="ordered" occursCountKind="implicit" ignoreCase="no" nilKind="literalValue" nilValueDelimiterPolicy="none" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0" calendarPatternKind="implicit" calendarTimeZone="UTC"/>"#;

/// Compiles `body` wrapped in a standard DFDL schema with baseline format defaults.
///
/// Uses `SchemaCompiler::compile_hir_str` so the caller receives a fully
/// lowered `CompiledSchema` suitable for inspecting IR terms, properties, and
/// compiler-level flags.
///
/// # Arguments
///
/// - `body`: Inner XML Schema declarations (`<xs:element>`, `<xs:group>`,
///   `<xs:simpleType>`, etc.) placed directly inside `<xs:schema>` after `FMT`.
///
/// # Returns
///
/// `Ok(CompiledSchema)` when parsing, HIR lowering, and validation succeed.
///
/// # Errors
///
/// Returns `DFDLError` (`SchemaDefinition` or parse/resolution failure) if the
/// generated schema violates DFDL or XML Schema rules.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
/// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094)
fn compile_std(body: &str) -> DFDLResult<CompiledSchema> {
    // Wrap the fragment with canonical namespace declarations and baseline defaults.
    // Using `compile_hir_str` lowers the HIR into IR terms (`CompiledSchema`) so
    // callers can assert on resolved properties, flags, and model-group shapes.
    let doc = alloc::format!("<xs:schema {HDR}>\n{FMT}\n{body}\n</xs:schema>");
    SchemaCompiler::compat().compile_hir_str(&doc)
}

/// Asserts that `schema` fails compilation with `SchemaDefinition` containing `expected`.
///
/// Compiles a complete XML schema document via `SchemaCompiler::compile_str`
/// and checks both the error kind and substring match on the formatted message.
///
/// # Arguments
///
/// - `schema`: Full `<xs:schema>` XML document text expected to be invalid.
/// - `expected`: Substring required in the formatted `DFDLError` display text;
///   pass `""` to assert only `DFDLErrorKind::SchemaDefinition` without checking text.
/// - `label`: Diagnostic context prefix included in assertion failure messages.
///
/// # Panics
///
/// Panics if compilation succeeds, if the returned `DFDLErrorKind` is not
/// `SchemaDefinition`, or if `expected` is non-empty and absent from the error.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
fn assert_sde(schema: &str, expected: &str, label: &str) {
    // Compile the standalone schema document through the default compiler pipeline.
    let res = SchemaCompiler::compat().compile_str(schema);
    // Reject schemas that unexpectedly pass validation.
    assert!(res.is_err(), "{label}: expected SDE, got Ok");
    if let Err(err) = res {
        // Confirm the error classifies strictly as a Schema Definition Error (SDE),
        // rather than a parse, I/O, or unimplemented runtime error.
        assert_eq!(
            err.kind,
            DFDLErrorKind::SchemaDefinition,
            "{label}: {err:?}"
        );
        let msg = alloc::format!("{err}");
        // Verify the diagnostic text identifies the specific conformance rule when requested.
        assert!(
            expected.is_empty() || msg.contains(expected),
            "{label}: expected '{expected}' in '{msg}'"
        );
    }
}

/// Returns the root element IR of a compiled schema after asserting presence.
///
/// Looks up `compiled.root_element_id()` in the compiled term table and
/// validates that it lowers to `TermKind::Element`.
///
/// # Arguments
///
/// - `compiled`: Successfully compiled `CompiledSchema` to inspect.
/// - `label`: Diagnostic context prefix included in assertion messages.
///
/// # Returns
///
/// `Some(&CompiledElement)` pointing to the root element IR, or `None` only
/// after an assertion failure in non-panicking builds.
///
/// # Panics
///
/// Panics if the root `NodeId` is absent from `compiled` or is not an element.
fn unwrap_root_element<'a>(
    compiled: &'a CompiledSchema,
    label: &str,
) -> Option<&'a CompiledElement> {
    // Fetch the root term from the compiled IR arena.
    let root_term = compiled.get_term(compiled.root_element_id());
    assert!(root_term.is_some(), "{label}: root term missing");
    if let Some(term) = root_term {
        // Narrow to the Element variant; root terms must always be elements.
        if let TermKind::Element(ref elem_ir) = term.kind {
            return Some(elem_ir);
        }
        // Fail explicitly if the root NodeId unexpectedly lowered to Sequence or Choice.
        assert!(
            matches!(term.kind, TermKind::Element(_)),
            "{label}: root not Element"
        );
    }
    None
}

/// Returns the `CompiledSequence` term for `id` after asserting presence and variant.
///
/// Used by conformance tests that inspect complex-type sequence bodies and
/// nested model-group lowering in `CompiledSchema`.
///
/// # Arguments
///
/// - `compiled`: Compiled schema containing the term arena.
/// - `id`: `NodeId` referencing the expected sequence term.
/// - `label`: Diagnostic context prefix included in assertion messages.
///
/// # Returns
///
/// `Some(&CompiledSequence)` when `id` resolves to `TermKind::Sequence`.
///
/// # Panics
///
/// Panics if `id` is missing from `compiled` or resolves to a non-sequence term.
fn get_seq<'a>(
    compiled: &'a CompiledSchema,
    id: NodeId,
    label: &str,
) -> Option<&'a CompiledSequence> {
    // Resolve the term node by ID and verify its presence.
    let term = compiled.get_term(id);
    assert!(term.is_some(), "{label}: sequence term missing");
    if let Some(t) = term {
        // Confirm the lowered term represents a sequence model group.
        if let TermKind::Sequence(ref seq) = t.kind {
            return Some(seq);
        }
        // Surface the actual `TermKind` if lowering reclassified the group (e.g., to Choice).
        assert!(
            matches!(t.kind, TermKind::Sequence(_)),
            "{label}: expected Sequence, got {:?}",
            t.kind
        );
    }
    None
}

/// P2-1: Validates `xs:element` `ref` attribute conflicts, `type` + inline type overlap,
/// global occurrence/form restrictions, `nillable`/`form`/`elementFormDefault` domains,
/// and `xs:NCName` checks across named schema components.
///
/// Exercises five interrelated XML Schema / DFDL structural constraints:
/// 1. Local element references (`ref="..."`) cannot coexist with `name`, `type`,
///    `nillable`, `default`, `fixed`, `form`, or an inline type child.
/// 2. Named elements cannot carry both a `type` attribute and an inline type.
/// 3. Global `<xs:element>` declarations forbid `minOccurs`, `maxOccurs`, and `form`.
/// 4. Boolean `nillable="1"` normalizes to `true`, while non-XML-Schema boolean
///    tokens (`"yes"`), invalid `form` values (`"both"`), and invalid
///    `elementFormDefault` values (`"maybe"`) raise SDEs.
/// 5. Invalid `xs:NCName` values (leading digits or qualified colons) are
///    rejected on `xs:element`, `xs:simpleType`, `xs:complexType`, and `xs:group`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XML Schema components allowed in DFDL)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Global vs local element declarations)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:boolean` lexical space, `xs:NCName`)
#[test]
fn test_wave_s4_p2_1_element_structural_attributes_and_ncnames() {
    // Every disallowed attribute paired with `ref` must raise a SchemaDefinition error.
    // Per XML Schema Part 1, a local element reference cannot redefine identity,
    // type, nillability, value constraints, or qualification form.
    for attr in [
        r#"name="dup""#,
        r#"type="xs:string""#,
        r#"nillable="true""#,
        r#"default="x""#,
        r#"fixed="x""#,
        r#"form="qualified""#,
    ] {
        // Arrange: local <xs:element ref="target"> carrying one forbidden attribute.
        let schema = alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="target" type="xs:string"/>
            <xs:element name="root"><xs:complexType><xs:sequence>
              <xs:element ref="target" {attr}/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        );
        // Assert: compiler rejects the `ref` + conflicting attribute combination.
        assert_sde(&schema, "cannot appear", &alloc::format!("P2-1 ref+{attr}"));
    }

    // `ref` combined with an inline type definition must also be rejected,
    // because an element reference reuses the referenced global element's type.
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

    // `type` combined with an inline type definition must be rejected,
    // as XML Schema forbids specifying both an external type QName and a local child type.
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

    // Global elements cannot specify `minOccurs`, `maxOccurs`, or `form`;
    // occurrence bounds and qualification form apply only to local particle declarations.
    for global_attr in [
        r#"minOccurs="1""#,
        r#"maxOccurs="1""#,
        r#"form="qualified""#,
    ] {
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

    // `nillable="1"` parses as boolean `true` on compiled elements (XML Schema xs:boolean lexical space).
    let res_nillable = compile_std(
        r#"<xs:element name="root" type="xs:string" nillable="1" dfdl:nilValue="NIL"/>"#,
    );
    assert!(
        res_nillable.is_ok(),
        "P2-1 nillable=1 failed: {res_nillable:?}"
    );
    if let Ok(compiled) = res_nillable {
        // Inspect the lowered root element IR to confirm `is_nillable` reflects `"1"`.
        if let Some(elem_ir) = unwrap_root_element(&compiled, "P2-1") {
            assert!(
                elem_ir.is_nillable,
                "P2-1 expected nillable='1' to set is_nillable=true"
            );
        }
    }

    // Invalid `nillable` literal (`"yes"` is DFDL yes/no, not XML Schema xs:boolean).
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}<xs:element name="r" type="xs:string" nillable="yes"/></xs:schema>"#
        ),
        "Invalid boolean value",
        "P2-1 invalid nillable",
    );
    // Reject non-{"qualified","unqualified"} values on local element `form`.
    // XML Schema restricts `form` to `"qualified"` or `"unqualified"`.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}<xs:element name="r"><xs:complexType><xs:sequence>
              <xs:element name="c" type="xs:string" form="both"/>
            </xs:sequence></xs:complexType></xs:element></xs:schema>"#
        ),
        "Invalid form",
        "P2-1 invalid form",
    );
    // Reject non-{"qualified","unqualified"} values on <xs:schema elementFormDefault>.
    // XML Schema restricts `elementFormDefault` to `"qualified"` or `"unqualified"`.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} elementFormDefault="maybe">{FMT}<xs:element name="r" type="xs:string"/></xs:schema>"#
        ),
        "Invalid elementFormDefault",
        "P2-1 invalid elementFormDefault",
    );

    // Invalid XML NCNames on top-level/local element, simpleType, complexType, and group.
    // `"1bad"` violates XML NameStartChar (leading digit); `"tns:bad"` contains a colon
    // which is forbidden in non-colonized names (NCName).
    for bad in ["1bad", "tns:bad"] {
        // Global element name must be an NCName (no leading digit, no colon).
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR} xmlns:tns="urn:t">{FMT}<xs:element name="{bad}" type="xs:string"/></xs:schema>"#
            ),
            "Invalid NCName",
            &alloc::format!("P2-1 element NCName {bad}"),
        );
        // Global simpleType name must be an NCName.
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR} xmlns:tns="urn:t">{FMT}
                <xs:simpleType name="{bad}"><xs:restriction base="xs:string"/></xs:simpleType>
                <xs:element name="r" type="xs:string"/></xs:schema>"#
            ),
            "Invalid NCName",
            &alloc::format!("P2-1 simpleType NCName {bad}"),
        );
        // Global complexType name must be an NCName.
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR} xmlns:tns="urn:t">{FMT}
                <xs:complexType name="{bad}"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
                <xs:element name="r" type="xs:string"/></xs:schema>"#
            ),
            "Invalid NCName",
            &alloc::format!("P2-1 complexType NCName {bad}"),
        );
        // Global group definition name must be an NCName.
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
///
/// Covers model-group definition invariants and annotation hygiene:
/// - A global `<xs:group name="...">` must contain exactly one `<xs:sequence>`
///   or `<xs:choice>` child (not zero, not two, and not a direct `<xs:group ref>`).
/// - Standard XML Schema `<xs:annotation><xs:documentation>` inside `<xs:group>`
///   and `<xs:complexType>` must be accepted silently with zero warnings.
/// - `<xs:restriction>` without a `base` attribute must fail compilation for
///   both named and anonymous inline `<xs:simpleType>` definitions.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Supported model groups and simpleType restriction)
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (Annotations and documentation handling)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[test]
fn test_wave_s4_p2_2_group_defs_docs_and_missing_restriction_base() {
    // Empty <xs:group name> must raise SDE when referenced by a complexType particle.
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

    // Multiple model groups inside <xs:group name> must raise SDE; a named group wraps a single group.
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

    // Direct <xs:group ref> child inside <xs:group name> must raise SDE; group refs must sit inside sequence/choice.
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
    // Annotations without `<xs:appinfo source="http://www.ogf.org/dfdl/">` are standard
    // schema documentation and must pass silently without "ignored annotation" SDWs.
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
    // Act: compile with full warning collection enabled.
    let (res, warnings) = SchemaCompiler::compat().compile_str_with_resolver_root_and_warnings(
        &doc_schema,
        MapResolver::new(),
        None,
    );
    // Assert: schema compiles cleanly and produces zero warnings.
    assert!(
        res.is_ok(),
        "P2-2 documentation-only annotations should compile: {res:?}"
    );
    assert!(
        warnings.is_empty(),
        "P2-2 pure documentation should produce zero warnings, got: {warnings:?}"
    );

    // Missing `base` on named <xs:restriction> must raise SDE when referenced by an element.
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
    // Missing `base` on inline <xs:restriction> must also raise SDE.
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
///
/// Prevents cross-directory schema shadowing when two imported/included schemas in
/// different subdirectories each reference a relative sibling file with the same
/// filename (e.g., `"leaf.xsd"` resolved from `"dirA/main.xsd"` vs `"dirB/main.xsd"`).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`xs:import` / `xs:include` `schemaLocation` resolution)
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
#[test]
fn test_wave_s4_p2_3_caching_resolver_base_uri_keyed() {
    /// Minimal directory-aware mock `SchemaResolver` returning distinct payloads per `base_uri`.
    struct MockDirResolver;
    impl SchemaResolver for MockDirResolver {
        /// Resolves `location` relative to `base_uri` for `"dirA/main.xsd"` and `"dirB/main.xsd"`.
        ///
        /// # Arguments
        ///
        /// - `location`: Relative schema path requested by the compiler.
        /// - `base_uri`: Optional URI of the importing/including schema document.
        ///
        /// # Returns
        ///
        /// `Some(String)` containing a directory-distinct marker payload, or `None`
        /// for unknown `(base_uri, location)` pairs.
        fn resolve_schema(&mut self, location: &str, base_uri: Option<&str>) -> Option<String> {
            // Distinguish identical relative `location` strings by their `base_uri` directory.
            match (base_uri, location) {
                (Some("dirA/main.xsd"), "leaf.xsd") => Some(String::from("FROM_DIR_A")),
                (Some("dirB/main.xsd"), "leaf.xsd") => Some(String::from("FROM_DIR_B")),
                _ => None,
            }
        }
    }

    // Arrange: wrap the mock resolver in CachingResolver and query the same relative location twice.
    let mut caching = CachingResolver::new(MockDirResolver);
    // First lookup populates the cache entry for ("dirA/main.xsd", "leaf.xsd").
    let first = caching.resolve_schema("leaf.xsd", Some("dirA/main.xsd"));
    // Second lookup must miss the dirA entry and delegate for ("dirB/main.xsd", "leaf.xsd").
    let second = caching.resolve_schema("leaf.xsd", Some("dirB/main.xsd"));
    // Assert: each directory receives its own payload rather than a stale cached entry from dirA.
    assert_eq!(first.as_deref(), Some("FROM_DIR_A"));
    assert_eq!(second.as_deref(), Some("FROM_DIR_B"));
    assert_ne!(
        first, second,
        "P2-3 CachingResolver must key cache entries by (base_uri, location)"
    );
}

/// P2-4: Verifies `<dfdl:property>` preserves exact newline characters (no whitespace trimming)
/// and `<dfdl:defineFormat>` inherits ancestor namespaces while rejecting unknown attributes.
///
/// Validates three annotation-parsing guarantees:
/// 1. Element-form `<dfdl:property name="terminator">&#x0A;</dfdl:property>` preserves
///    literal whitespace/newline characters rather than trimming text nodes.
/// 2. `<dfdl:defineFormat>` permits only its defined attributes (`name`) and
///    raises an SDE on unrecognized attributes.
/// 3. Namespace prefix bindings declared on `<xs:schema>` remain in scope
///    when resolving `ref` QNames inside `<dfdl:defineFormat>` chains.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (`dfdl:defineFormat` and `dfdl:format`)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Element syntax `<dfdl:property>`)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Whitespace preservation in property elements)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
#[test]
fn test_wave_s4_p2_4_property_whitespace_and_define_format_integrity() {
    // Literal newline (&#x0A;) inside <dfdl:property name="terminator"> must survive verbatim.
    // Element-form property values in DFDL allow literal whitespace delimiters such as LF.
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
            // Confirm the parsed terminator string is strictly `"\n"` and not `Some("")` or `None`.
            assert_eq!(
                rt.properties.terminator_str(),
                Some("\n"),
                "P2-4 expected &#x0A; terminator to be preserved"
            );
        }
    }

    // Invalid attribute on <dfdl:defineFormat> must be rejected; only `name` is valid on defineFormat.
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

    // Ancestor schema prefix bindings (`xmlns:f="urn:nsfmt"`) must be visible inside <dfdl:defineFormat> format refs.
    // Specifically, `f:BaseFmt` and `f:DerivedFmt` resolve against the enclosing `<xs:schema>` namespace map
    // even when `<dfdl:defineFormat>` sits nested inside `<xs:annotation><xs:appinfo>`.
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
    // Assert: chained `f:DerivedFmt` -> `f:BaseFmt` resolution succeeds via inherited prefix map.
    assert!(
        SchemaCompiler::compat()
            .compile_str(ancestor_ns_schema)
            .is_ok(),
        "P2-4 expected ancestor prefix inside defineFormat ref to resolve"
    );
}

/// P2-5: Verifies `unqualifiedPathStepPolicy` and `allowExpressionResultCoercion` inherited via
/// `<dfdl:format ref="..."/>` take effect, and nested unseparated sequences drop outer separators.
///
/// Covers two property-scoping guarantees:
/// 1. Daffodil extension flags (`daf:unqualifiedPathStepPolicy`,
///    `daf:allowExpressionResultCoercion`) defined inside a named
///    `<dfdl:defineFormat>` and activated via top-level `<dfdl:format ref="..."/>`
///    propagate onto the compiled schema configuration.
/// 2. Per DFDL scoping rules, `dfdl:separator` applies only to the sequence on
///    which it is directly specified (or via default format) and does NOT cascade
///    down into a nested unseparated `<xs:sequence>`.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping of default properties)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Non-inherited sequence properties)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:separator` scoping on sequences)
#[test]
fn test_wave_s4_p2_5_resolved_global_format_flags_and_unseparated_separator() {
    // Arrange: define a named format setting Daffodil extension flags and reference it globally,
    // plus an outer separated sequence containing an inner unseparated sequence.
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

    // Act: compile to HIR/IR so resolved schema flags and sequence terms are observable.
    let res = SchemaCompiler::compat().compile_hir_str(schema_xml);
    assert!(res.is_ok(), "P2-5 failed to compile: {res:?}");
    if let Ok(compiled) = res {
        // Assert: both extension flags from `CfgFmt` propagated to the compiled schema.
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
            // Root element `r` has an anonymous <xs:complexType>, so its `type_ir` must be Complex.
            assert!(
                matches!(root_el.type_ir, CompiledType::Complex(_)),
                "P2-5 root not complex"
            );
            if let CompiledType::Complex(outer_seq_id) = root_el.type_ir {
                // Fetch the outer <xs:sequence dfdl:separator=","> term.
                let outer_seq_term = compiled.get_term(outer_seq_id);
                assert!(outer_seq_term.is_some(), "P2-5 outer seq missing");
                if let Some(ost) = outer_seq_term {
                    // Verify outer sequence retains its explicit comma separator.
                    assert_eq!(ost.properties.separator_str(), Some(","));
                }
                if let Some(outer_seq) = get_seq(&compiled, outer_seq_id, "P2-5 outer") {
                    // Member index 0 is `outerA`; member index 1 is the nested unseparated <xs:sequence>.
                    let inner_member = outer_seq.members.get(1);
                    assert!(inner_member.is_some(), "P2-5 inner seq member missing");
                    if let Some(&inner_seq_id) = inner_member {
                        // Fetch the inner sequence term and confirm its separator was not inherited.
                        let inner_term = compiled.get_term(inner_seq_id);
                        assert!(inner_term.is_some(), "P2-5 inner seq term missing");
                        if let Some(it) = inner_term {
                            // Confirm inner sequence has `separator == None`.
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
///
/// Unlike XML Schema `xs:boolean` attributes (`nillable`), DFDL enumeration
/// properties of type `YesNoEnum` accept strictly `"yes"` or `"no"` and must
/// reject `"true"` and `"false"` with a facet-validation SDE.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`dfdl:documentFinalTerminatorCanBeMissing`)
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL property value types)
#[test]
fn test_wave_s4_p2_6_document_final_terminator_enum() {
    // Valid DFDL yes/no enumeration literals must compile on terminated root elements.
    for valid in ["yes", "no"] {
        // Test each accepted enumeration value in isolation.
        assert!(
            compile_std(&alloc::format!(
                r#"<xs:element name="r" type="xs:string" dfdl:terminator=";" dfdl:documentFinalTerminatorCanBeMissing="{valid}"/>"#
            ))
            .is_ok(),
            "P2-6 expected '{valid}' to be accepted"
        );
    }
    // XML Schema boolean literals ("true"/"false") must fail facet validation for `yesNo`.
    for invalid in ["true", "false"] {
        // Assert the diagnostic names both the `[yes, no]` enumeration and property key.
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

/// P2-7: Verifies `lengthKind="endOfParent"` compiles cleanly (`AUD-F07`) and enclosing sequence
/// separator/terminator encoding compatibility checks (including nested unseparated wrappers).
///
/// Covers two framing/encoding rules:
/// 1. `dfdl:lengthKind="endOfParent"` compiles cleanly per GFD.240 §12.3.7.
/// 2. Delimiters (`dfdl:terminator` and `dfdl:separator`) on an enclosing sequence
///    are decoded/encoded in the surrounding character set, so any child element
///    (even wrapped inside an unseparated inner `<xs:sequence>`) with a
///    conflicting `dfdl:encoding` triggers an encoding-mismatch SDE.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`dfdl:lengthKind="endOfParent"`)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiter encoding compatibility)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:encoding` property)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Separated sequences)
#[test]
fn test_wave_s4_p2_7_end_of_parent_and_delimiter_encoding() {
    // Normative `lengthKind="endOfParent"` compiles cleanly (no Daffodil NYI shim).
    let ok_eop = SchemaCompiler::compat().compile_str(&alloc::format!(
        r#"<xs:schema {HDR}>{FMT}
        <xs:element name="r" type="xs:string" dfdl:lengthKind="endOfParent"/>
        </xs:schema>"#
    ));
    assert!(
        ok_eop.is_ok(),
        "P2-7/AUD-F07 endOfParent should compile cleanly: {:?}",
        ok_eop.err()
    );

    // Direct child with UTF-16BE encoding inside a UTF-8 terminated sequence must raise SDE,
    // because the sequence terminator cannot be unambiguously scanned across mixed encodings.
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

    // Child inside nested unseparated sequence inside UTF-8 separated sequence must raise SDE;
    // the enclosing separator still scans boundaries between wrapped inner sequence items.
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
///
/// An empty complex sequence has zero content children; DFDL permits it only
/// when framing delimiters (`initiator` or `terminator` on either the parent
/// element or the sequence itself) define a concrete physical representation.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence groups and empty sequence restriction)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiators and terminators)
#[test]
fn test_wave_s4_p2_8_empty_complex_sequence_with_delimiters() {
    // Empty sequence inside element carrying initiator and terminator is valid framing.
    assert!(
        compile_std(
            r#"<xs:element name="delimEmpty" dfdl:initiator="[" dfdl:terminator="]">
                <xs:complexType><xs:sequence/></xs:complexType>
            </xs:element>"#
        )
        .is_ok(),
        "P2-8 empty complex sequence with delimiters should compile"
    );

    // Empty sequence carrying its own `dfdl:terminator` is likewise valid.
    assert!(
        compile_std(
            r#"<xs:element name="seqTermEmpty">
                <xs:complexType><xs:sequence dfdl:terminator=";"/></xs:complexType>
            </xs:element>"#
        )
        .is_ok(),
        "P2-8 empty sequence carrying dfdl:terminator should compile"
    );

    // Completely undelimited empty sequence violates DFDL-14-007R and must raise SDE.
    // Without content or delimiters, an empty sequence has no discernible wire representation.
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
///
/// Guards against an over-eager compiler classification heuristic that flattened
/// single-choice `<xs:sequence>` groups into bare `Choice` terms, ensuring
/// sequence-level framing semantics are preserved when `<xs:sequence>` is present.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Named model group definitions)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence model groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice model groups)
#[test]
fn test_wave_s4_p2_9_group_single_choice_sequence_not_reclassified() {
    // Case 1: <xs:group><xs:sequence><xs:choice>...</xs:choice></xs:sequence></xs:group>
    // must keep the <xs:sequence> layer as `TermKind::Sequence`.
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
    assert!(
        res_seq_choice.is_ok(),
        "P2-9 seq-wrapping-choice failed: {res_seq_choice:?}"
    );
    if let Ok(compiled_sc) = res_seq_choice {
        if let Some(root_el) = unwrap_root_element(&compiled_sc, "P2-9 seq") {
            // Root element `root` uses an anonymous complexType wrapping the group ref.
            assert!(
                matches!(root_el.type_ir, CompiledType::Complex(_)),
                "P2-9 root not complex"
            );
            if let CompiledType::Complex(seq_id) = root_el.type_ir {
                // Complex type lowers an outer synthetic wrapper sequence whose member 0 is the group body.
                if let Some(outer_wrapper) = get_seq(&compiled_sc, seq_id, "P2-9 seq wrapper") {
                    let first_mem = outer_wrapper.members.first();
                    assert!(first_mem.is_some(), "P2-9 seq inner member missing");
                    if let Some(&sc_inner_id) = first_mem {
                        // Look up the group's root term inside the complexType sequence.
                        let inner_term = compiled_sc.get_term(sc_inner_id);
                        assert!(inner_term.is_some(), "P2-9 seq inner term missing");
                        if let Some(it) = inner_term {
                            // Verify the group's <xs:sequence> wrapper was NOT collapsed into Choice.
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
    // Case 2 confirms direct choice groups remain `TermKind::Choice` without a spurious sequence.
    let res_direct_choice = compile_std(
        r#"<xs:group name="directChoice">
          <xs:choice>
            <xs:element name="a" type="xs:int"/>
            <xs:element name="b" type="xs:string"/>
          </xs:choice>
        </xs:group>
        <xs:element name="root"><xs:complexType><xs:group ref="directChoice"/></xs:complexType></xs:element>"#,
    );
    assert!(
        res_direct_choice.is_ok(),
        "P2-9 direct choice failed: {res_direct_choice:?}"
    );
    if let Ok(compiled_dc) = res_direct_choice {
        if let Some(dc_el) = unwrap_root_element(&compiled_dc, "P2-9 direct") {
            // Root element `root` again uses an anonymous complexType wrapping the group ref.
            assert!(
                matches!(dc_el.type_ir, CompiledType::Complex(_)),
                "P2-9 direct root not complex"
            );
            if let CompiledType::Complex(dc_id) = dc_el.type_ir {
                // Complex type lowers an outer wrapper sequence whose first member is the direct Choice.
                if let Some(dc_wrapper) = get_seq(&compiled_dc, dc_id, "P2-9 direct wrapper") {
                    let first_mem = dc_wrapper.members.first();
                    assert!(
                        first_mem.is_some(),
                        "P2-9 direct choice inner member missing"
                    );
                    if let Some(&inner_id) = first_mem {
                        // Look up the direct group's root term inside the wrapper sequence.
                        let inner_term = compiled_dc.get_term(inner_id);
                        assert!(
                            inner_term.is_some(),
                            "P2-9 direct choice inner term missing"
                        );
                        if let Some(it) = inner_term {
                            // Verify direct <xs:group><xs:choice> lowers directly to `TermKind::Choice`.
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
///
/// Ensures that:
/// 1. Zero-occurrence array declarations (`minOccurs="0" maxOccurs="0"`) are
///    still treated as arrays for `occursCountKind="expression"` validation,
///    requiring `dfdl:occursCount`.
/// 2. Whitespace-delimited literal tokens in `dfdl:occursStopValue` are
///    validated against the target element's `simpleType` (rejecting `"STOP"`
///    on `xs:int` while accepting valid integer tokens `"-1 999"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `minOccurs`/`maxOccurs`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="expression"` and `occursStopValue`)
#[test]
fn test_wave_s4_p2_10_zero_max_occurs_and_stop_value_token_validation() {
    // `minOccurs="0" maxOccurs="0"` with `occursCountKind="expression"` still requires `dfdl:occursCount`.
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

    // Non-numeric token `"STOP"` in `dfdl:occursStopValue` is invalid for an `xs:int` array.
    // Each whitespace-separated stop token is parsed against the element's simpleType.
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

    // Space-separated signed integer tokens `"-1 999"` are valid `xs:int` stop values.
    // Multiple stop values are encoded as a whitespace-separated list in DFDL 1.0 §16.1.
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
///
/// Covers bit-width and representation-compatibility checks:
/// - Static 0-bit unsigned binary integers report `minimum length is 1 bit(s)`.
/// - Static 0-byte signed binary integers report `minimum length is 2 bit(s)`.
/// - Static 1-bit signed binary integers emit a Schema Definition Warning (SDW)
///   under default settings, and escalate to an SDE when
///   `SchemaCompiler::disallow_signed_integer_length_1bit` is `true`.
/// - Consolidated `dfdlx:objectKind="chars"` and `dfdl:textNumberRep="zoned"` on
///   `xs:float` checks remain active without duplicate/shadowed failures.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary number representations and bit lengths)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers and `textNumberRep="zoned"`)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:length` and `dfdl:lengthUnits`)
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045) (SDE vs SDW diagnostic severity)
#[test]
fn test_wave_s4_p2_11_unshadowed_binary_int_zero_and_dedup_checks() {
    // 0-bit static unsigned integer must report the un-shadowed unsigned minimum-length error.
    // Unsigned binary integers require at least 1 magnitude bit; this check must not be
    // masked by a generic zero-length check.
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

    // 0-bit (0-byte) static signed integer must report the signed minimum-length error (2 bits).
    // Two's-complement signed binary integers require at least 1 sign bit + 1 value bit.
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
    // A 1-bit two's-complement field can only represent {0, -1}, so DFDL warns by default
    // and escalates to SDE when `disallow_signed_integer_length_1bit` is enabled.
    let one_bit_signed = alloc::format!(
        r#"<xs:schema {HDR}>{FMT}
        <xs:element name="s1" type="xs:int" dfdl:representation="binary"
          dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bits"/>
        </xs:schema>"#
    );
    // Act (default compiler): compile and capture non-fatal warnings.
    let (res_warn, warnings) = SchemaCompiler::compat()
        .compile_str_with_resolver_root_and_warnings(&one_bit_signed, MapResolver::new(), None);
    // Assert: compilation succeeds with a warning noting the 2-bit signed minimum.
    assert!(
        res_warn.is_ok(),
        "P2-11 expected 1-bit signed int warning mode to compile"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("signed binary integer: minimum length is 2 bit(s)")),
        "P2-11 expected 1-bit signed integer warning, got: {warnings:?}"
    );

    // Act (strict compiler): enable `disallow_signed_integer_length_1bit` to escalate SDW to SDE.
    let mut strict_compiler = SchemaCompiler::compat();
    strict_compiler.disallow_signed_integer_length_1bit = true;
    // Assert: 1-bit signed integer now fails compilation outright instead of warning.
    assert!(
        strict_compiler.compile_str(&one_bit_signed).is_err(),
        "P2-11 strict 1-bit signed int should fail"
    );

    // Consolidated `objectKind` check rejects unsupported `dfdlx:objectKind="chars"` on hexBinary;
    // only `bytes` (or default) is supported for binary hexBinary elements.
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
    // Consolidated `textNumberRep="zoned"` check rejects floating-point `xs:float` elements;
    // zoned decimal representation is restricted to integer and decimal numeric types.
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
