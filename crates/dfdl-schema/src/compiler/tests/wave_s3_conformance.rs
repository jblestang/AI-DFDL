//! Wave S3 DFDL 1.0 schema compiler conformance test suite.
//!
//! This module verifies static validation, Schema Definition Error (SDE) reporting,
//! and property-scoping conformance across Wave S3 work items (`P0-15`, `P0-23`..`P0-28`,
//! `P1-1`..`P1-4`, and `P1-18`..`P1-26`).
//!
//! # Architecture Role
//!
//! Tests exercise `SchemaCompiler` end-to-end through:
//! - `SchemaCompiler::compile_str` for standard single-document semantic validation
//!   producing `SemanticSchema` or failing with `DFDLErrorKind::SchemaDefinition`.
//! - `SchemaCompiler::compile_hir_str` (via `compile_std`) when assertions inspect the
//!   lowered `CompiledSchema` HIR terms, `CompiledType`, `DfdlValue`, or resolved
//!   component `properties`.
//! - `SchemaCompiler::compile_str_with_resolver_root_and_warnings` (directly and via
//!   `assert_resolver_sde`) for multi-file `xs:import` / `xs:include` graphs backed
//!   by an in-memory `MapResolver`.
//!
//! # Key Invariants Tested
//!
//! - **No silent property-count bypasses**: required representation properties (such
//!   as `byteOrder` and `representation`) are always checked regardless of how many
//!   global `<dfdl:format>` bindings exist or whether `outputValueCalc` is present.
//! - **Component-scoped applicability**: inherited properties on `<dfdl:format>` only
//!   trigger validation on components to which they actually apply.
//! - **AST-driven expression checking**: variable declarations, cycle detection,
//!   path scoping, and strict result coercion are validated on parsed expression ASTs.
//! - **Strict XSD subset and facet rules**: excluded XSD built-in types, disallowed
//!   XSD attributes, facet-type compatibility, and `xs:group` occurrence constraints
//!   are rejected deterministically.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (XML Schema Subset)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Properties, Scoping, and Expressions)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Framing, Alignment, and Encoding)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Length Kind and Prefixed Lengths)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Representations and Nillable)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups and Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups and Dispatching)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)

use super::*;
use crate::resolver::MapResolver;

/// Standard XML Schema and DFDL 1.0 namespace declarations reused across inline
/// test schemas (`xmlns:xs` and `xmlns:dfdl`).
///
/// Specifically binds:
/// - `xmlns:xs="http://www.w3.org/2001/XMLSchema"` for XSD structural and type elements.
/// - `xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"` for DFDL annotations and format
///   attributes.
///
/// # Normative References
///
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
const HDR: &str =
    r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/""#;

/// Baseline `<dfdl:format>` element supplying a complete default set of text/binary,
/// framing, delimiter, sequence, boolean, calendar, and nil properties so individual
/// test cases only override the specific properties under test.
///
/// Default property groups included here:
/// - **Framing & Alignment**: `byteOrder="bigEndian"`, `bitOrder="mostSignificantBitFirst"`,
///   `alignment="1"` (`bytes`), `leadingSkip="0"`, `trailingSkip="0"`.
/// - **Encoding & Length**: `encoding="UTF-8"`, `representation="text"`,
///   `lengthKind="delimited"`, `lengthUnits="bytes"`.
/// - **Text Numbers & Padding**: `textNumberRep="standard"`, decimal `"."`, grouping `","`,
///   `textStandardZeroRep=""`, `textPadKind="none"`, `textTrimKind="none"`.
/// - **Delimiters & Sequences**: `emptyValueDelimiterPolicy="none"`, `initiatedContent="no"`,
///   `separatorPosition="infix"`, `separatorSuppressionPolicy="anyEmpty"`,
///   `sequenceKind="ordered"`, `occursCountKind="implicit"`, `ignoreCase="no"`.
/// - **Nil & Binary/Calendar**: `nilKind="literalValue"`, `nilValueDelimiterPolicy="none"`,
///   `binaryNumberRep="binary"`, `binaryNumberCheckPolicy="lax"`, `binaryFloatRep="ieee"`,
///   `binaryBooleanTrueRep="1"`, `binaryBooleanFalseRep="0"`, `calendarPatternKind="implicit"`,
///   `calendarTimeZone="UTC"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
const FMT: &str = r#"<dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0" encoding="UTF-8" representation="text" lengthKind="delimited" lengthUnits="bytes" textNumberRep="standard" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardZeroRep="" textPadKind="none" textTrimKind="none" emptyValueDelimiterPolicy="none" initiatedContent="no" separatorPosition="infix" separatorSuppressionPolicy="anyEmpty" sequenceKind="ordered" occursCountKind="implicit" ignoreCase="no" nilKind="literalValue" nilValueDelimiterPolicy="none" binaryNumberRep="binary" binaryNumberCheckPolicy="lax" binaryFloatRep="ieee" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0" calendarPatternKind="implicit" calendarTimeZone="UTC"/>"#;

/// Wraps an XML Schema fragment `body` inside `<xs:schema {HDR}>` with the baseline
/// `<dfdl:format>` (`FMT`) and compiles it down to the crate-internal HIR
/// (`CompiledSchema`).
///
/// Use this helper for positive tests that either only verify successful compilation
/// or inspect lowered HIR term fields (`type_ir`, `default_value`, `properties`).
/// Compared with `SchemaCompiler::compile_str` (which produces `SemanticSchema`),
/// `compile_hir_str` stops after HIR lowering while still executing schema
/// definition checks.
///
/// # Arguments
///
/// - `body`: Inner XSD/DFDL declarations (`<xs:element>`, `<xs:simpleType>`,
///   `<xs:group>`, `<xs:annotation>`, etc.) placed directly beneath `<xs:schema>`.
///
/// # Returns
///
/// `DFDLResult<CompiledSchema>` containing the compiled HIR schema or a diagnostic
/// `DFDLError`.
///
/// # Errors
///
/// Propagates any XML parsing, resolution, or DFDL Schema Definition Error emitted
/// by `SchemaCompiler::compile_hir_str`.
///
/// # Examples
///
/// ```text
/// let compiled = compile_std(r#"<xs:element name="a" type="xs:string"/>"#)?;
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
fn compile_std(body: &str) -> DFDLResult<CompiledSchema> {
    // Construct a complete standalone schema document with standard namespaces and format.
    let doc = alloc::format!("<xs:schema {HDR}>\n{FMT}\n{body}\n</xs:schema>");
    // Compile directly to HIR so callers can inspect resolved terms if needed.
    SchemaCompiler::compat().compile_hir_str(&doc)
}

/// Compiles a complete `schema` XML string via `SchemaCompiler::compile_str` and
/// asserts that compilation fails with `DFDLErrorKind::SchemaDefinition` (SDE) whose
/// formatted message contains `expected`.
///
/// Passing the full `<xs:schema>` document (rather than wrapping like `compile_std`)
/// lets callers customize root `<xs:schema>` attributes (`targetNamespace`, `blockDefault`,
/// `xmlns:dfdlx`) and omit or pare down `<dfdl:format>` bindings.
///
/// # Arguments
///
/// - `schema`: Complete `<xs:schema>` document string expected to be invalid.
/// - `expected`: Required diagnostic substring; pass `""` when only the
///   `SchemaDefinition` error kind is asserted.
/// - `label`: Human-readable test case identifier included in assertion failure messages.
///
/// # Panics
///
/// Panics if compilation succeeds (`Ok`), returns a non-`SchemaDefinition` error kind,
/// or produces an SDE message that does not contain `expected`.
///
/// # Examples
///
/// ```text
/// assert_sde("<xs:schema ...>...</xs:schema>", "byteOrder", "missing byteOrder");
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
/// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094)
fn assert_sde(schema: &str, expected: &str, label: &str) {
    // Execute full front-end + semantic validation on the standalone schema.
    let res = SchemaCompiler::compat().compile_str(schema);
    // Reject schemas that unexpectedly compile without error.
    assert!(res.is_err(), "{label}: expected SDE, got Ok");
    // Unwrap the error now that failure is established.
    let err = res.unwrap_err();
    // Ensure the error is classified specifically as a Schema Definition Error.
    assert_eq!(
        err.kind,
        DFDLErrorKind::SchemaDefinition,
        "{label}: {err:?}"
    );
    // Format the diagnostic message for substring matching.
    let msg = alloc::format!("{err}");
    // Verify expected diagnostic text when a specific message fragment is specified.
    assert!(
        expected.is_empty() || msg.contains(expected),
        "{label}: expected '{expected}' in '{msg}'"
    );
}

/// Compiles a multi-file `schema` backed by an in-memory `MapResolver` and asserts
/// that compilation fails with `DFDLErrorKind::SchemaDefinition` matching `expected`.
///
/// # Arguments
///
/// - `schema`: Root `<xs:schema>` document containing `<xs:import>` or `<xs:include>`.
/// - `resolver`: In-memory `MapResolver` mapping `schemaLocation` paths to schema XML.
/// - `root`: Optional explicit root element name (`Some("name")`) or `None` to auto-select.
/// - `expected`: Required substring in the formatted SDE message (or `""` to skip text check).
/// - `label`: Human-readable test case label surfaced in panic diagnostics.
///
/// # Panics
///
/// Panics if compilation succeeds, fails with an error kind other than
/// `DFDLErrorKind::SchemaDefinition`, or omits `expected` from the error string.
///
/// # Examples
///
/// ```text
/// let mut resolver = MapResolver::new();
/// resolver.add("bad.xsd", "<not-xml/>");
/// assert_resolver_sde(root_schema, resolver, None, "", "bad include");
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
fn assert_resolver_sde(
    schema: &str,
    resolver: MapResolver,
    root: Option<&str>,
    expected: &str,
    label: &str,
) {
    // Run multi-file compilation while discarding non-fatal compiler warnings.
    let (res, _) = SchemaCompiler::compat()
        .compile_str_with_resolver_root_and_warnings(schema, resolver, root);
    // Multi-file negative tests must fail during import/include resolution or validation.
    assert!(res.is_err(), "{label}: expected SDE, got Ok");
    // Extract the compiler error for kind and message inspection.
    let err = res.unwrap_err();
    // Confirm SDE classification rather than an unrelated error kind.
    assert_eq!(
        err.kind,
        DFDLErrorKind::SchemaDefinition,
        "{label}: {err:?}"
    );
    // Format the diagnostic message using `Display`.
    let msg = alloc::format!("{err}");
    // Check optional diagnostic substring for specificity.
    assert!(
        expected.is_empty() || msg.contains(expected),
        "{label}: expected '{expected}' in '{msg}'"
    );
}

/// Conformance tests for Wave S3 items `P0-15`, `P0-23`, and `P0-26`: variable
/// scoping/cycles and AST-based DFDL expression validation.
///
/// Covers:
/// 1. Undeclared variable references inside `dfdl:inputValueCalc` raise an SDE.
/// 2. Cyclic `defaultValue` dependencies between `<dfdl:defineVariable>` declarations
///    raise an SDE.
/// 3. Valid XPath value comparisons (`eq`) and relative-path arithmetic (`1 + ../n`
///    for `dfdl:occursCount`) pass AST validation.
/// 4. Enabling `SchemaCompiler::disallow_expression_result_coercion` rejects a
///    `String` expression result assigned to an `xs:boolean` `inputValueCalc`.
/// 5. String literals inside expressions (e.g. `{ 'tag' }` inside a `<xs:group>`)
///    are not misclassified as ambiguous relative element paths.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`defineVariable`)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCount`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expressions)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression Evaluation & Variables)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[test]
fn test_wave_s3_p0_15_p0_23_p0_26_variables_and_expressions() {
    // P0-15: Undeclared variable `$tns:missing` in inputValueCalc must raise SDE.
    // Escaped braces `{{ ... }}` pass literal DFDL expression braces through `alloc::format!`.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:int" dfdl:inputValueCalc="{{ $tns:missing + 1 }}"/>
            </xs:schema>"#
        ),
        "",
        "P0-15 undeclared IVC var",
    );

    // P0-15: Mutual cycle `$tns:a -> $tns:b -> $tns:a` in defineVariable defaultValues must raise SDE.
    // Uses `targetNamespace="urn:v"` and `xmlns:tns="urn:v"` so QName variable references resolve to `tns`.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:v" xmlns:tns="urn:v">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              {FMT}
              <dfdl:defineVariable name="a" type="xs:int" defaultValue="{{ $tns:b }}"/>
              <dfdl:defineVariable name="b" type="xs:int" defaultValue="{{ $tns:a }}"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="root" type="xs:string"/>
            </xs:schema>"#
        ),
        "",
        "P0-15 cyclic defineVariable",
    );

    // P0-26: AST-based expression validation accepts valid XPath `eq` comparison on Boolean IVC
    // and integer arithmetic over sibling path `../n` on occursCount.
    // Note: `item` uses `occursCountKind="expression"` with `maxOccurs="unbounded"` (DFDL §16.1).
    assert!(compile_std(
        r#"<xs:element name="root">
          <xs:complexType><xs:sequence>
            <xs:element name="n" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="1"/>
            <xs:element name="flag" type="xs:boolean" dfdl:inputValueCalc="{ 'a' eq 'b' }"/>
            <xs:element name="item" type="xs:string" maxOccurs="unbounded"
              dfdl:occursCountKind="expression" dfdl:occursCount="{ 1 + ../n }"
              dfdl:lengthKind="explicit" dfdl:length="1"/>
          </xs:sequence></xs:complexType>
        </xs:element>"#
    )
    .is_ok());

    // P0-26: Arrange a compiler configured in strict mode where implicit expression result coercion is forbidden.
    let mut strict_compiler = SchemaCompiler::compat();
    strict_compiler.disallow_expression_result_coercion = true;
    // Act: Compile an xs:boolean element whose inputValueCalc returns a String literal `'true'`.
    let coerce_err = strict_compiler
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" encoding="UTF-8" representation="text" lengthKind="delimited"/>
            <xs:element name="root" type="xs:boolean" dfdl:inputValueCalc="{{ 'true' }}"/>
            </xs:schema>"#
        ))
        .unwrap_err();
    // Assert: Diagnostic must reference the expected Boolean target type.
    assert!(alloc::format!("{coerce_err}").contains("Boolean"));

    // P0-23: String literal `'tag'` inside a reusable `<xs:group>` must not be confused with
    // a path reference to sibling element `tag` in the enclosing complexType.
    // Ensures expression path extraction skips quoted string literals rather than scanning raw tokens.
    assert!(compile_std(
        r#"<xs:group name="G"><xs:sequence>
          <xs:element name="a" type="xs:string" dfdl:inputValueCalc="{ 'tag' }"/>
        </xs:sequence></xs:group>
        <xs:element name="root"><xs:complexType><xs:sequence>
          <xs:group ref="G"/>
          <xs:element name="tag" type="xs:string"/>
        </xs:sequence></xs:complexType></xs:element>"#
    )
    .is_ok());
}

/// Conformance tests for Wave S3 item `P0-24`: `dfdl:lengthKind="prefixed"` and
/// `dfdl:prefixLengthType` validation.
///
/// Covers:
/// 1. Missing `dfdl:prefixLengthType` when `dfdl:lengthKind="prefixed"` raises an SDE.
/// 2. Nesting prefixed length types 2+ levels deep (`root -> p1 -> p2 -> p3`) raises
///    an SDE, while 1 level of nesting (`root -> p1 -> p2` where `p2` is `explicit`)
///    is permitted.
/// 3. `dfdl:prefixIncludesPrefixLength="yes"` requires matching `dfdl:lengthUnits`
///    between the element and a built-in prefix type (e.g., `xs:int` defaults to
///    `bytes` while the element uses `bits`).
/// 4. Disallowed XSD built-in types such as `xs:positiveInteger` cannot be used as
///    `dfdl:prefixLengthType`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Types Subset)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (`lengthUnits`)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`)
#[test]
fn test_wave_s3_p0_24_prefix_length_validation() {
    // P0-24: `lengthKind="prefixed"` without `prefixLengthType` violates DFDL §12.3.4 -> SDE.
    // Every prefixed-length item must name the simpleType that encodes its leading length field.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed"/>
            </xs:schema>"#
        ),
        "prefixLengthType",
        "P0-24 missing prefixLengthType",
    );

    // Nested prefixed chain root(prefixed) -> p1(prefixed) -> p2(prefixed) -> p3(explicit)
    // exceeds the single-level prefix nesting allowance (DFDL §12.3.4) and must raise SDE:
    // both `root` and `p1` attempt to size themselves via a further `prefixed` simpleType.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:p" xmlns:tns="urn:p">{FMT}
            <xs:simpleType name="p3" dfdl:lengthKind="explicit" dfdl:length="1"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:simpleType name="p2" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p3"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p2"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p1"/>
            </xs:schema>"#
        ),
        "Nested",
        "P0-24 2-level nested prefixLengthType",
    );

    // One level of prefix nesting (root -> p1(prefixed) -> p2(explicit)) is valid because
    // the inner prefix length `p2` terminates with a fixed 1-byte explicit length.
    assert!(SchemaCompiler::compat()
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:p" xmlns:tns="urn:p">{FMT}
            <xs:simpleType name="p2" dfdl:lengthKind="explicit" dfdl:length="1"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:simpleType name="p1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p2"><xs:restriction base="xs:int"/></xs:simpleType>
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:p1"/>
            </xs:schema>"#
        ))
        .is_ok());

    // prefixIncludesPrefixLength="yes" with built-in xs:int prefix (inherits `lengthUnits="bytes"`
    // from FMT) vs element `lengthUnits="bits"` creates an incommensurable prefix-plus-content
    // unit mismatch -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed"
              dfdl:prefixLengthType="xs:int" dfdl:lengthUnits="bits"
              dfdl:prefixIncludesPrefixLength="yes"/>
            </xs:schema>"#
        ),
        "lengthUnits",
        "P0-24 built-in prefixIncludesPrefixLength units mismatch",
    );

    // xs:positiveInteger is excluded from the DFDL simple-type subset (DFDL §5.2) and
    // therefore rejected when referenced as prefixLengthType.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed"
              dfdl:prefixLengthType="xs:positiveInteger"/>
            </xs:schema>"#
        ),
        "",
        "P0-24 positiveInteger prefix",
    );
}

/// Conformance tests for Wave S3 items `P0-25` and `P0-27`: eliminating heuristic
/// `global_format.bindings().len()` bypasses and scoping inherited property checks
/// strictly to components where each property applies.
///
/// Covers:
/// 1. Binary elements still require `dfdl:byteOrder` even when `<dfdl:format>` defines
///    many (>= 6) unrelated bindings.
/// 2. Elements with `dfdl:outputValueCalc` still require `dfdl:representation` instead
///    of skipping representation-property validation.
/// 3. Format-level defaults for unrelated representations (zoned/hex text numbers,
///    packed binary sign codes, `useNilForDefault`, `lengthUnits="characters"`) do
///    not spuriously fail `xs:string` or IEEE binary `xs:float` elements.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Property Scoping & Applicability)
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`byteOrder`)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`representation`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`outputValueCalc`)
#[test]
fn test_wave_s3_p0_25_and_p0_27_inherited_applicability_and_no_bypass() {
    // P0-25: 7 global format bindings must not suppress missing binary byteOrder check.
    // Guards against regressions of legacy binding-count thresholds (>5) that skipped validation.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format encoding="UTF-8" alignment="1" alignmentUnits="bytes"
              leadingSkip="0" trailingSkip="0" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="root" type="xs:int" dfdl:representation="binary" dfdl:length="4"/>
            </xs:schema>"#
        ),
        "byteOrder",
        "P0-25 no >5 bindings bypass",
    );

    // P0-25: outputValueCalc elements are still unparsed and must specify representation.
    // Ensures OVC does not bypass required physical representation property checks.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" encoding="UTF-8" lengthKind="delimited"/>
            <xs:element name="root" type="xs:int" dfdl:outputValueCalc="{{ 1 }}"/>
            </xs:schema>"#
        ),
        "representation",
        "P0-25 OVC still requires representation",
    );

    // P0-27: Format-scoped zoned/V-pattern/base-16/packed/characters/useNilForDefault
    // properties apply only to compatible components and must NOT reject xs:string (`s`)
    // or IEEE binary xs:float (`f`) elements (DFDL §7.1 component applicability).
    assert!(SchemaCompiler::compat()
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
              encoding="UTF-8" representation="text" lengthKind="delimited"
              textNumberRep="zoned" textNumberPattern="'V'00" textStandardBase="16"
              textStandardDecimalSeparator="." textStandardGroupingSeparator=","
              useNilForDefault="yes" lengthUnits="characters"
              binaryNumberRep="packed" binaryPackedSignCodes="C D F C"/>
            <xs:element name="root">
              <xs:complexType><xs:sequence>
                <xs:element name="s" type="xs:string"/>
                <xs:element name="f" type="xs:float" dfdl:representation="binary"
                  dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bytes"
                  dfdl:binaryFloatRep="ieee"/>
              </xs:sequence></xs:complexType>
            </xs:element>
            </xs:schema>"#
        ))
        .is_ok());
}

/// Conformance tests for Wave S3 items `P0-28` and `P1-23`: representation, padding,
/// packed decimal, binary boolean, calendar, escape-scheme, and text float validation.
///
/// Covers:
/// 1. Unequal `textBooleanTrueRep` / `textBooleanFalseRep` lengths are allowed when
///    `dfdl:textPadKind="padChar"` pads values to `length="5"`.
/// 2. Identical `textBooleanTrueRep` and `textBooleanFalseRep` tokens raise an SDE.
/// 3. Packed binary numbers (`binaryNumberRep="packed"`) require valid, distinct
///    `binaryPackedSignCodes` (4 hex nibble/sign tokens).
/// 4. `binaryBooleanTrueRep` / `binaryBooleanFalseRep` must fit within the declared
///    binary bit width (`2` bits max unsigned value `3`, rejecting `9`).
/// 5. Packed binary calendars require a bit length divisible by `4` (BCD nibbles) and
///    a valid `dfdl:calendarTimeZone`.
/// 6. Escape schemes whose `escapeCharacter` entity (`%WSP;`) collides with a
///    delimiter (`initiator=" "`) raise an SDE.
/// 7. Text floats require `textStandardInfinityRep` and `textStandardNaNRep`, and
///    unquoted `'E'` in `textNumberPattern` requires `textStandardExponentRep`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Escape Schemes)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Numbers)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers & Packed Sign Codes)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Booleans)
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Binary Booleans)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (Calendars)
#[test]
fn test_wave_s3_p0_28_and_p1_23_repr_and_escape_validation() {
    // P0-28: Differing token lengths ("true"=4 bytes, "false"=5 bytes) are permitted when
    // `textPadKind="padChar"` pads the shorter token with `%SP;` up to explicit length 5.
    assert!(compile_std(
        r#"<xs:element name="b" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="5"
          dfdl:textPadKind="padChar" dfdl:textBooleanPadCharacter="%SP;"
          dfdl:textBooleanTrueRep="true" dfdl:textBooleanFalseRep="false"/>"#
    )
    .is_ok());

    // P0-28: Identical true/false boolean representations ("1" and "1") are ambiguous -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1"
              dfdl:textBooleanTrueRep="1" dfdl:textBooleanFalseRep="1"/>
            </xs:schema>"#
        ),
        "identical token",
        "P0-28 overlapping boolean reps",
    );

    // P1-23: Packed binary integer without binaryPackedSignCodes -> SDE.
    // `FMT` sets `binaryNumberRep="binary"`, so overriding to `"packed"` requires sign codes.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="p" type="xs:int" dfdl:representation="binary"
              dfdl:binaryNumberRep="packed" dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>"#
        ),
        "binaryPackedSignCodes",
        "P1-23 missing binaryPackedSignCodes",
    );
    // P1-23: Duplicate positive/negative sign nibble ("C C") in binaryPackedSignCodes -> SDE.
    // Positive and negative nibble codes must be disjoint so sign decoding is unambiguous.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="p" type="xs:int" dfdl:representation="binary"
              dfdl:binaryNumberRep="packed" dfdl:binaryPackedSignCodes="C C F C"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>"#
        ),
        "binaryPackedSignCodes",
        "P1-23 duplicate pos/neg sign codes",
    );

    // P1-23: Value 9 exceeds 2-bit unsigned maximum (2^2 - 1 = 3) for binaryBooleanTrueRep -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:boolean" dfdl:representation="binary"
              dfdl:lengthKind="explicit" dfdl:length="2" dfdl:lengthUnits="bits"
              dfdl:binaryBooleanTrueRep="9" dfdl:binaryBooleanFalseRep="0"/>
            </xs:schema>"#
        ),
        "",
        "P1-23 binaryBooleanTrueRep out of 2-bit range",
    );

    // P1-23: Packed binary calendar with 7 bits (not a multiple of 4-bit BCD digits) -> SDE.
    // Each packed BCD digit occupies one 4-bit nibble, so bit lengths must satisfy `bits % 4 == 0`.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="d" type="xs:dateTime" dfdl:representation="binary"
              dfdl:binaryCalendarRep="packed" dfdl:binaryPackedSignCodes="C D F C"
              dfdl:lengthKind="explicit" dfdl:length="7" dfdl:lengthUnits="bits"
              dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMddHHmmss"/>
            </xs:schema>"#
        ),
        "",
        "P1-23 packed calendar bit multiple of 4",
    );
    // P1-23: Unrecognized Olson/ICU time zone identifier (`INVALID_TZ`) in calendarTimeZone -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="d" type="xs:date" dfdl:calendarTimeZone="INVALID_TZ"
              dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMdd"/>
            </xs:schema>"#
        ),
        "calendarTimeZone",
        "P1-23 invalid calendarTimeZone",
    );

    // P1-23: Escape character `%WSP;` matches space initiator `" "` and creates an ambiguous
    // delimiter collision -> SDE. Entity expansion must occur before conflict comparison.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              {FMT}
              <dfdl:defineEscapeScheme name="es">
                <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="%WSP;"
                  escapeEscapeCharacter="" extraEscapedCharacters=""/>
              </dfdl:defineEscapeScheme>
            </xs:appinfo></xs:annotation>
            <xs:element name="s" type="xs:string" dfdl:escapeSchemeRef="es" dfdl:initiator=" "/>
            </xs:schema>"#
        ),
        "escape",
        "P1-23 entity escapeCharacter vs initiator conflict",
    );

    // P1-23: Text `xs:float` omits required `textStandardInfinityRep` and `textStandardNaNRep` -> SDE.
    // Floating-point text representations require explicit tokens for IEEE Inf/NaN values (DFDL §13.6).
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="f" type="xs:float" dfdl:textStandardExponentRep="E"/>
            </xs:schema>"#
        ),
        "textStandard",
        "P1-23 float missing inf/nan reps",
    );

    // P1-23: Unquoted exponent marker `E` in pattern `"0.0E0"` requires explicit
    // `textStandardExponentRep` on `xs:decimal` -> SDE (DFDL §13.6).
    // Quoted `'E'` would be literal text, whereas unquoted `E` triggers scientific notation.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="d" type="xs:decimal" dfdl:textNumberPattern="0.0E0"/>
            </xs:schema>"#
        ),
        "textStandardExponentRep",
        "P1-23 unquoted E without exponentRep",
    );
}

/// Conformance tests for Wave S3 items `P1-1` through `P1-4`: enforcement of the
/// DFDL 1.0 XML Schema subset.
///
/// Covers:
/// 1. `P1-1`: Built-in XSD simple types excluded from DFDL 1.0 (`xs:positiveInteger`,
///    `xs:nonPositiveInteger`, `xs:negativeInteger`, `xs:normalizedString`, `xs:token`,
///    `xs:language`, `xs:Name`, `xs:NCName`, `xs:anyURI`) raise an SDE, while
///    `xs:anyURI` annotated with Daffodil's `dfdlx:objectKind="bytes"` extension
///    is accepted.
/// 2. `P1-2`: Disallowed XSD attributes (`blockDefault` on `<xs:schema>`, `abstract`
///    on `<xs:complexType>`) raise an SDE.
/// 3. `P1-3`: Top-level and inline `<xs:union>` simple types resolve by their actual
///    member base type (`xs:string` / `xs:int`) rather than type-name heuristics.
/// 4. `P1-4`: `minOccurs` / `maxOccurs` attributes on `<xs:group ref="..."/>` are
///    forbidden by the DFDL XSD subset and raise an SDE.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XML Schema Subset Constructs)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Types Subset)
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Disallowed XSD Attributes)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_wave_s3_p1_1_to_p1_4_xsd_subset_enforcement() {
    // P1-1: Every XSD built-in type excluded by DFDL §5.2 must trigger an SDE.
    for bad_ty in [
        "xs:positiveInteger",
        "xs:nonPositiveInteger",
        "xs:negativeInteger",
        "xs:normalizedString",
        "xs:token",
        "xs:language",
        "xs:Name",
        "xs:NCName",
        "xs:anyURI",
    ] {
        // Test each disallowed type directly on a root element declaration.
        assert_sde(
            &alloc::format!(
                r#"<xs:schema {HDR}>{FMT}<xs:element name="x" type="{bad_ty}"/></xs:schema>"#
            ),
            "",
            bad_ty,
        );
    }

    // P1-1 extension: `xs:anyURI` WITH `dfdlx:objectKind="bytes"` IS valid (Daffodil BLOB extension).
    // Unlike standard `xs:anyURI`, Daffodil BLOBs store raw byte payloads on disk and expose a URI in the infoset.
    assert!(SchemaCompiler::compat()
        .compile_str(&alloc::format!(
            r#"<xs:schema {HDR} xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            {FMT}
            <xs:element name="blob" type="xs:anyURI" dfdlx:objectKind="bytes"
              dfdl:lengthKind="explicit" dfdl:length="4"/>
            </xs:schema>"#
        ))
        .is_ok());

    // P1-2: `blockDefault` on `<xs:schema>` is excluded from the DFDL XSD subset (DFDL §5.3) -> SDE.
    // DFDL does not support XSD type-derivation blocking or substitution groups.
    assert_sde(
        &alloc::format!(
            r##"<xs:schema {HDR} blockDefault="#all">{FMT}<xs:element name="x" type="xs:string"/></xs:schema>"##
        ),
        "",
        "P1-2 blockDefault on schema",
    );
    // P1-2: `abstract="true"` on `<xs:complexType>` is excluded from the DFDL XSD subset -> SDE.
    // All DFDL complexTypes must be concrete because `xsi:type` runtime polymorphism is disallowed.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:complexType name="CT" abstract="true"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
            <xs:element name="x" type="CT"/>
            </xs:schema>"#
        ),
        "",
        "P1-2 abstract on complexType",
    );

    // P1-3: Named `<xs:union>` intentionally named `MyIntNamedUnion` with member `xs:string`
    // must resolve to `DfdlSimpleType::String`, proving member inspection instead of name guessing.
    // Arrange & Act: compile the schema to HIR.
    let named_union_res = compile_std(
        r#"<xs:simpleType name="MyIntNamedUnion"><xs:union memberTypes="xs:string"/></xs:simpleType>
        <xs:element name="x" type="MyIntNamedUnion"/>"#,
    );
    // Assert compilation succeeds without false-positive SDE.
    assert!(
        named_union_res.is_ok(),
        "named xs:union compiles by member base: {:?}",
        named_union_res.err()
    );
    // Inspect the compiled HIR root element to verify its resolved simple type is String.
    if let Ok(named_union) = named_union_res {
        if let Some(nu_term) = named_union.get_term(named_union.root_element_id()) {
            if let TermKind::Element(ref el) = nu_term.kind {
                // Must match `xs:string`, not `xs:int` from the misleading "MyIntNamedUnion" name.
                assert_eq!(el.type_ir, CompiledType::Simple(DfdlSimpleType::String));
            }
        }
    }
    // P1-3: Anonymous inline `<xs:simpleType><xs:union>` must likewise compile cleanly.
    assert!(compile_std(
        r#"<xs:element name="x">
          <xs:simpleType><xs:union memberTypes="xs:int"/></xs:simpleType>
        </xs:element>"#
    )
    .is_ok());

    // P1-4: DFDL forbids `minOccurs` / `maxOccurs` attributes on `<xs:group ref="..."/>` -> SDE.
    // Group occurrences must instead be modeled on an enclosing `<xs:element>` or `<xs:sequence>`.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:group name="G"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:group>
            <xs:element name="root"><xs:complexType><xs:sequence>
              <xs:group ref="G" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "",
        "P1-4 group ref occurs",
    );
}

/// Conformance tests for Wave S3 items `P1-18` and `P1-19`: XSD restriction facet
/// validity and `@default` literal/type handling.
///
/// Covers:
/// 1. `P1-18`: `<xs:fractionDigits value="0"/>` is valid on `xs:int`, whereas
///    `<xs:fractionDigits value="2"/>` on `xs:integer` violates integer fixed-facet
///    semantics and raises an SDE.
/// 2. `P1-18`: Ordering facets (`<xs:minInclusive>`) are rejected on non-ordered types
///    such as `xs:string`.
/// 3. `P1-18`: Sibling `<xs:pattern>` facets in the same restriction union via logical
///    OR (`"A"` | `"B"`), so `default="B"` validates against the second pattern.
/// 4. `P1-19`: Leading/trailing whitespace is preserved verbatim on `xs:string` `@default`
///    values, brace-wrapped strings (`"{notAnExpr}"`) are treated as literals rather than
///    DFDL expressions, and invalid `xs:hexBinary` default literals raise an SDE.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple Type Facets)
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Default Values)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[test]
fn test_wave_s3_p1_18_and_p1_19_facets_and_defaults() {
    // P1-18: `fractionDigits="0"` preserves derived `xs:int` constraint cleanly because
    // integer types fix `fractionDigits` at `0` in XML Schema Part 2.
    assert!(compile_std(
        r#"<xs:element name="i"><xs:simpleType><xs:restriction base="xs:int">
          <xs:fractionDigits value="0"/>
        </xs:restriction></xs:simpleType></xs:element>"#
    )
    .is_ok());
    // P1-18: `fractionDigits="2"` cannot loosen `xs:integer`'s fixed `fractionDigits=0` -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="i"><xs:simpleType><xs:restriction base="xs:integer">
              <xs:fractionDigits value="2"/>
            </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        ),
        "fractionDigits",
        "P1-18 fractionDigits=2 on xs:integer",
    );

    // P1-18: Ordering facet `minInclusive` is inapplicable to `xs:string` -> SDE.
    // Strings lack a total numeric/chronological order in XSD Part 2 facet applicability rules.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s"><xs:simpleType><xs:restriction base="xs:string">
              <xs:minInclusive value="a"/>
            </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        ),
        "",
        "P1-18 ordering facet on string",
    );

    // P1-18: Multiple `<xs:pattern>` elements in one restriction combine via OR, so `"B"` passes.
    assert!(compile_std(
        r#"<xs:element name="p" default="B"><xs:simpleType><xs:restriction base="xs:string">
          <xs:pattern value="A"/>
          <xs:pattern value="B"/>
        </xs:restriction></xs:simpleType></xs:element>"#
    )
    .is_ok());

    // P1-19: `xs:string` defaults preserve surrounding spaces (`"  hi  "`) and treat
    // `"{notAnExpr}"` as a literal string rather than a DFDL expression (DFDL §9.4).
    // Arrange & Act: compile both default-valued elements to HIR.
    let compiled_res = compile_std(
        r#"<xs:element name="s" type="xs:string" default="  hi  "/>
        <xs:element name="lit" type="xs:string" default="{notAnExpr}"/>"#,
    );
    // Assert compilation succeeds without misinterpreting `"{notAnExpr}"` as an invalid expression.
    assert!(
        compiled_res.is_ok(),
        "string default compile: {:?}",
        compiled_res.err()
    );
    // Inspect the compiled HIR root element to confirm whitespace preservation in `default_value`.
    if let Ok(compiled) = compiled_res {
        if let Some(root) = compiled.get_term(compiled.root_element_id()) {
            if let TermKind::Element(ref el) = root.kind {
                // Exact leading/trailing spaces must survive XML attribute normalization.
                assert_eq!(
                    el.default_value,
                    Some(DfdlValue::String(String::from("  hi  ")))
                );
            }
        }
    }
    // P1-19: Non-hexadecimal default `"ZZZZ"` on 2-byte `xs:hexBinary` must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2" default="ZZZZ"/>
            </xs:schema>"#
        ),
        "",
        "P1-19 invalid hexBinary default",
    );
}

/// Conformance tests for Wave S3 items `P1-20`, `P1-21`, and `P1-22`: encoding/alignment/bitOrder
/// constraints, `xs:hexBinary` representation coercion, and `nillable` element rules.
///
/// Covers:
/// 1. `P1-20`: Unknown encodings (`UNKNOWN-ENC`), non-power-of-2 `alignment` in `bytes`
///    (`alignment="3"`), and `leastSignificantBitFirst` combined with multi-byte `UTF-16BE`
///    all raise an SDE.
/// 2. `P1-21`: `xs:hexBinary` is automatically coerced to `Representation::Binary` even
///    when inherited format specifies `representation="text"`; `lengthKind="pattern"` on
///    `xs:hexBinary` requires `ISO-8859-1`; text `xs:boolean` forbids `lengthKind="implicit"`.
/// 3. `P1-22`: `nillable="true"` validation rejects missing `dfdl:nilValue`, non-`%ES;`
///    `nilValue` on complex elements, `nilKind="literalCharacter"` on `delimited` elements,
///    and unparseable `nilKind="logicalValue"` tokens (e.g. `"notAnInt"` on `xs:int`).
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`bitOrder` / `byteOrder`)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encoding`)
/// - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (`alignment`)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Properties)
#[test]
fn test_wave_s3_p1_20_to_p1_22_encoding_hexbinary_and_nil() {
    // P1-20: Unsupported encoding name (`UNKNOWN-ENC`) must raise SDE during encoding lookup.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s" type="xs:string" dfdl:encoding="UNKNOWN-ENC"/>
            </xs:schema>"#
        ),
        "Unsupported encoding",
        "P1-20 unknown encoding",
    );
    // P1-20: `alignment="3"` with `alignmentUnits="bytes"` is not a power of 2 -> SDE.
    // DFDL §11.3 restricts byte alignments to powers of two (`1, 2, 4, 8, ...`).
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s" type="xs:string" dfdl:alignment="3" dfdl:alignmentUnits="bytes"/>
            </xs:schema>"#
        ),
        "power of 2",
        "P1-20 non-power-of-2 bytes alignment",
    );
    // P1-20: `leastSignificantBitFirst` is incompatible with multi-byte `UTF-16BE` -> SDE.
    // Per DFDL §11.1, LSBF bit order is only valid with single-byte or bit-packed encodings.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="s" type="xs:string" dfdl:encoding="UTF-16BE"
              dfdl:byteOrder="littleEndian" dfdl:bitOrder="leastSignificantBitFirst"/>
            </xs:schema>"#
        ),
        "leastSignificantBitFirst",
        "P1-20 LSBF with UTF-16BE",
    );

    // P1-21: xs:hexBinary defaults to binary representation even when FMT sets representation="text".
    // Arrange & Act: compile a 2-byte explicit-length hexBinary element under text defaults.
    let hb_res = compile_std(
        r#"<xs:element name="h" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2"/>"#,
    );
    assert!(
        hb_res.is_ok(),
        "hexBinary with text format: {:?}",
        hb_res.err()
    );
    // Verify HIR properties record Representation::Binary on the compiled term.
    if let Ok(hb) = hb_res {
        if let Some(t) = hb.get_term(hb.root_element_id()) {
            // Confirm text representation was overridden/coerced to Binary for hexBinary.
            assert_eq!(t.properties.representation, Representation::Binary);
        }
    }

    // P1-21: Pattern-length xs:hexBinary under UTF-8 (instead of ISO-8859-1) -> SDE.
    // Pattern matching over raw octets requires a 1:1 byte-to-char encoding (ISO-8859-1).
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="h" type="xs:hexBinary" dfdl:lengthKind="pattern" dfdl:lengthPattern=".."/>
            </xs:schema>"#
        ),
        "ISO-8859-1",
        "P1-21 hexBinary pattern encoding",
    );

    // P1-21: Text `xs:boolean` does not have an intrinsic implicit length -> SDE.
    // Explicit or delimited lengthKind is required unless the representation is binary.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="b" type="xs:boolean" dfdl:lengthKind="implicit"
              dfdl:textBooleanTrueRep="T" dfdl:textBooleanFalseRep="F"/>
            </xs:schema>"#
        ),
        "implicit",
        "P1-21 text boolean implicit",
    );

    // P1-22: `nillable="true"` without `dfdl:nilValue` -> SDE (omits `<dfdl:format>` nilValue too).
    // Note: intentionally uses a minimal `<dfdl:format>` rather than `FMT` so `nilValue` is absent.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>
            <dfdl:format byteOrder="bigEndian" encoding="UTF-8" representation="text" lengthKind="delimited"/>
            <xs:element name="x" type="xs:string" nillable="true"/>
            </xs:schema>"#
        ),
        "nilValue",
        "P1-22 missing nilValue",
    );
    // P1-22: Complex nillable elements only permit `%ES;` as `nilValue` -> SDE for `"NIL"`.
    // Non-empty literal nil tokens cannot be distinguished unambiguously from complex child content.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="c" nillable="true" dfdl:nilValue="NIL">
              <xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
            </xs:element>
            </xs:schema>"#
        ),
        "%ES;",
        "P1-22 complex nillable non-ES",
    );
    // P1-22: `nilKind="literalCharacter"` repeats a single fill character across a fixed
    // field width and is therefore invalid on `lengthKind="delimited"` -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="x" type="xs:string" nillable="true"
              dfdl:nilKind="literalCharacter" dfdl:nilValue="-"/>
            </xs:schema>"#
        ),
        "literalCharacter",
        "P1-22 literalCharacter on delimited",
    );
    // P1-22: `nilKind="logicalValue"` validates `nilValue` against the element's XSD simple type
    // (`xs:int` rejects `"notAnInt"`) -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="x" type="xs:int" nillable="true"
              dfdl:nilKind="logicalValue" dfdl:nilValue="notAnInt"/>
            </xs:schema>"#
        ),
        "",
        "P1-22 logicalValue type check",
    );
}

/// Conformance tests for Wave S3 items `P1-24`, `P1-25`, and `P1-26`: model group rules,
/// cross-namespace type/UPA resolution, and `dfdlx:repType` enumeration semantics.
///
/// Covers:
/// 1. `P1-24` (`initiatedContent="yes"`): rejects initiators containing `%ES;` (empty
///    string match) while permitting `inputValueCalc` siblings without initiators.
/// 2. `P1-24` (`choiceDispatchKey`): empty string `""` disables key dispatch so
///    `initiatedContent="yes"` is accepted, whereas a non-expression string raises an SDE;
///    `dfdl:choiceBranchKey` inherited through `dfdl:ref` is honored.
/// 3. `P1-24` (`sequenceKind="unordered"`): empty unordered sequences (even via `dfdl:ref`)
///    and `inputValueCalc` members inside unordered sequences raise an SDE.
/// 4. `P1-24` (`hiddenGroupRef` & mixed encodings): `<dfdl:assert>` directly on a
///    `hiddenGroupRef` sequence raises an SDE; unseparated sequences mixing text and
///    binary children compile cleanly.
/// 5. `P1-25`: Cross-namespace `<xs:simpleType>` restrictions with identical local names
///    (`t:Code` restricting `b:Code`) validate enumeration subsets properly.
/// 6. `P1-24` (UPA): `<xs:choice>` branches referencing `<xs:element>` declarations with
///    the same local name (`x`) from distinct target namespaces satisfy Unique Particle
///    Attribution.
/// 7. `P1-26` (`dfdlx:repType`): unresolved `repType` raises an SDE, while a valid
///    `repType` transfers `representation`, `byteOrder`, and `encoding` to the
///    enumerated element.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`sequenceKind="unordered"`)
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (`hiddenGroupRef`)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (`initiatedContent`)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (`choiceDispatchKey` / `choiceBranchKey`)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (UPA & `xs:import`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facet Restrictions)
#[test]
fn test_wave_s3_p1_24_to_p1_26_groups_subsets_and_reptype() {
    // P1-24: Under `initiatedContent="yes"`, an initiator list containing `%ES;` can match
    // zero characters and defeats unambiguous initiation -> SDE (DFDL §14.5).
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:sequence dfdl:initiatedContent="yes">
                <xs:element name="a" type="xs:string" dfdl:initiator="A %ES;"/>
              </xs:sequence>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "initiatedContent",
        "P1-24 A %ES; initiator rejected",
    );
    // P1-24: `inputValueCalc` elements are not parsed from the bitstream and therefore do not
    // require an initiator inside an `initiatedContent="yes"` sequence.
    // Meanwhile `a` provides a non-empty initiator `"A:"` and `emptyValueDelimiterPolicy="initiator"`.
    assert!(compile_std(
        r#"<xs:element name="r"><xs:complexType>
          <xs:sequence dfdl:initiatedContent="yes">
            <xs:element name="a" type="xs:string" dfdl:initiator="A:" dfdl:emptyValueDelimiterPolicy="initiator"/>
            <xs:element name="c" type="xs:string" dfdl:inputValueCalc="{ ../a }"/>
          </xs:sequence>
        </xs:complexType></xs:element>"#
    )
    .is_ok());

    // P1-24: `choiceDispatchKey=""` is treated as unset, allowing `initiatedContent="yes"` on the choice.
    // Each branch element (`a`, `b`) has a distinct initiator (`A:`, `B:`) for discrimination.
    assert!(compile_std(
        r#"<xs:element name="r"><xs:complexType>
          <xs:choice dfdl:choiceDispatchKey="" dfdl:initiatedContent="yes">
            <xs:element name="a" type="xs:string" dfdl:initiator="A:" dfdl:emptyValueDelimiterPolicy="initiator"/>
            <xs:element name="b" type="xs:string" dfdl:initiator="B:" dfdl:emptyValueDelimiterPolicy="initiator"/>
          </xs:choice>
        </xs:complexType></xs:element>"#
    )
    .is_ok());
    // P1-24: Non-expression literal `"notAnExpr"` in `choiceDispatchKey` -> SDE.
    // DFDL §15.1 requires `choiceDispatchKey` to be a valid `{ ... }` DFDL expression.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:choice dfdl:choiceDispatchKey="notAnExpr">
                <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="1"/>
              </xs:choice>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "choiceDispatchKey",
        "P1-24 non-expr choiceDispatchKey",
    );

    // P1-24: `choiceBranchKey` resolved via `dfdl:ref="br1"` satisfies direct-dispatch branch
    // validation (`choiceDispatchKey="{ ./k }"`), proving format refs resolve before branch checks.
    assert!(compile_std(
        r#"<xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:defineFormat name="br1"><dfdl:format choiceBranchKey="k1"/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="k" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="2"/>
          <xs:choice dfdl:choiceDispatchKey="{ ./k }">
            <xs:element name="a" type="xs:string" dfdl:ref="br1"/>
          </xs:choice>
        </xs:sequence></xs:complexType></xs:element>"#
    )
    .is_ok());
    // P1-24: Empty unordered sequence (with `sequenceKind="unordered"` inherited via `dfdl:ref`)
    // violates DFDL §14.2.1 because unordered sequences require at least one child particle -> SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
              <dfdl:defineFormat name="unord"><dfdl:format sequenceKind="unordered"/></dfdl:defineFormat>
            </xs:appinfo></xs:annotation>
            <xs:element name="r" dfdl:lengthKind="explicit" dfdl:length="0"><xs:complexType>
              <xs:sequence dfdl:ref="unord"/>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "Unordered",
        "P1-24 empty unordered via ref",
    );

    // P1-24: Unordered sequences cannot contain `inputValueCalc` elements -> SDE.
    // Unordered parsing dispatches children from the bitstream, which IVC elements never consume.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:element name="r"><xs:complexType>
              <xs:sequence dfdl:sequenceKind="unordered">
                <xs:element name="a" type="xs:int" dfdl:inputValueCalc="{{ 42 }}"/>
              </xs:sequence>
            </xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "inputValueCalc",
        "P1-24 IVC inside unordered sequence",
    );

    // P1-24: A sequence with `dfdl:hiddenGroupRef` cannot carry direct DFDL statements (`<dfdl:assert>`).
    // Statements must reside inside the referenced group `G` rather than on the reference wrapper.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}>{FMT}
            <xs:group name="G"><xs:sequence><xs:element name="h" type="xs:int" dfdl:outputValueCalc="{{ 1 }}"/></xs:sequence></xs:group>
            <xs:element name="r"><xs:complexType><xs:sequence>
              <xs:sequence dfdl:hiddenGroupRef="G">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                  <dfdl:assert>{{ true() }}</dfdl:assert>
                </xs:appinfo></xs:annotation>
              </xs:sequence>
              <xs:element name="v" type="xs:int"/>
            </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        ),
        "hiddenGroupRef",
        "P1-24 assert on hiddenGroupRef",
    );
    // P1-24: Unseparated sequence mixing delimited text (`s`, terminated by `,`) and
    // 4-byte ISO-8859-1 binary (`n`) elements is valid because `s` is self-delimited.
    assert!(compile_std(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:element name="s" type="xs:string" dfdl:terminator=","/>
          <xs:element name="n" type="xs:int" dfdl:representation="binary"
            dfdl:encoding="ISO-8859-1" dfdl:lengthKind="explicit" dfdl:length="4"/>
        </xs:sequence></xs:complexType></xs:element>"#
    )
    .is_ok());

    // P1-25: Register base namespace schema defining `b:Code` with enumerations {A, B}.
    // Arrange: build an in-memory multi-file schema map.
    let mut resolver = MapResolver::new();
    resolver.add(
        "base.dfdl.xsd",
        alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:base" xmlns:b="urn:base">
            <xs:simpleType name="Code"><xs:restriction base="xs:string">
              <xs:enumeration value="A"/><xs:enumeration value="B"/>
            </xs:restriction></xs:simpleType>
            </xs:schema>"#
        ),
    );
    // Restrict `b:Code` in `urn:top` with same local name `Code` and strict subset {A}.
    let main_schema = alloc::format!(
        r#"<xs:schema {HDR} targetNamespace="urn:top" xmlns:t="urn:top" xmlns:b="urn:base">
        <xs:import namespace="urn:base" schemaLocation="base.dfdl.xsd"/>
        {FMT}
        <xs:simpleType name="Code"><xs:restriction base="b:Code">
          <xs:enumeration value="A"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="r" type="t:Code"/>
        </xs:schema>"#
    );
    // Act & Assert: Cross-namespace qualified QName lookup must resolve `b:Code` without self-cycle confusion.
    let (res, _) = SchemaCompiler::compat().compile_str_with_resolver_root_and_warnings(
        &main_schema,
        resolver,
        None,
    );
    assert!(
        res.is_ok(),
        "P1-25 cross-NS enum subset err: {:?}",
        res.err()
    );

    // P1-24: Register two distinct namespaces each exporting a global `<xs:element name="x">`.
    // Arrange: populate resolver with `a.dfdl.xsd` (urn:a) and `b.dfdl.xsd` (urn:b).
    let mut upa_res = MapResolver::new();
    upa_res.add(
        "a.dfdl.xsd",
        alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:a"><xs:element name="x" type="xs:string"/></xs:schema>"#
        ),
    );
    upa_res.add(
        "b.dfdl.xsd",
        alloc::format!(
            r#"<xs:schema {HDR} targetNamespace="urn:b"><xs:element name="x" type="xs:int"/></xs:schema>"#
        ),
    );
    // Choice referencing `a:x` and `b:x` is UPA-valid because their target namespaces differ.
    let upa_main = alloc::format!(
        r#"<xs:schema {HDR} targetNamespace="urn:m" xmlns:a="urn:a" xmlns:b="urn:b">
        <xs:import namespace="urn:a" schemaLocation="a.dfdl.xsd"/>
        <xs:import namespace="urn:b" schemaLocation="b.dfdl.xsd"/>
        {FMT}
        <xs:element name="r"><xs:complexType><xs:choice>
          <xs:element ref="a:x" dfdl:initiator="A:"/>
          <xs:element ref="b:x" dfdl:initiator="B:"/>
        </xs:choice></xs:complexType></xs:element>
        </xs:schema>"#
    );
    // Act & Assert: UPA checker must key choice particles by `(namespace, local_name)`.
    let (upa_compiled, _) = SchemaCompiler::compat()
        .compile_str_with_resolver_root_and_warnings(&upa_main, upa_res, None);
    assert!(
        upa_compiled.is_ok(),
        "P1-24 cross-NS choice UPA err: {:?}",
        upa_compiled.err()
    );

    // P1-26: Referencing a non-existent `dfdlx:repType="NoSuchRep"` must raise SDE.
    assert_sde(
        &alloc::format!(
            r#"<xs:schema {HDR} xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">{FMT}
            <xs:simpleType name="E" dfdlx:repType="NoSuchRep"><xs:restriction base="xs:string">
              <xs:enumeration value="ONE" dfdlx:repValues="1"/>
            </xs:restriction></xs:simpleType>
            <xs:element name="r" type="E"/>
            </xs:schema>"#
        ),
        "Unresolved dfdlx:repType",
        "P1-26 unresolved repType",
    );

    // P1-26: Compile an enumeration backed by binary little-endian ISO-8859-1 `RepByte`.
    // Arrange & Act: compile to HIR so physical properties on `r` can be inspected.
    let rep_res = SchemaCompiler::compat().compile_hir_str(&alloc::format!(
        r#"<xs:schema {HDR} xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst" encoding="UTF-8"
              representation="text" lengthKind="delimited" textNumberRep="standard"
              textStandardDecimalSeparator="." textStandardGroupingSeparator=","/>
            <xs:simpleType name="RepByte" dfdl:representation="binary" dfdl:byteOrder="littleEndian"
              dfdl:encoding="ISO-8859-1" dfdl:lengthKind="explicit" dfdl:length="1">
              <xs:restriction base="xs:unsignedByte"/>
            </xs:simpleType>
            <xs:simpleType name="Kind" dfdlx:repType="RepByte"><xs:restriction base="xs:string">
              <xs:enumeration value="FIRST" dfdlx:repValues="1"/>
            </xs:restriction></xs:simpleType>
            <xs:element name="r" type="Kind"/>
            </xs:schema>"#
    ));
    assert!(rep_res.is_ok(), "valid repType: {:?}", rep_res.err());
    // Assert: Confirm the logical element `r` inherits physical representation properties from `RepByte`.
    if let Ok(rep_ok) = rep_res {
        if let Some(t) = rep_ok.get_term(rep_ok.root_element_id()) {
            let rep_props = &t.properties;
            // Overrides schema-level `representation="text"`, `byteOrder="bigEndian"`, `encoding="UTF-8"`.
            assert_eq!(rep_props.representation, Representation::Binary);
            assert_eq!(
                rep_props.byte_order,
                dfdl_core::io::traits::ByteOrder::LittleEndian
            );
            assert_eq!(
                rep_props.encoding,
                dfdl_core::encoding::EncodingKind::Iso8859_1
            );
        }
    }

    // Exercise `assert_resolver_sde` directly on a malformed `<xs:include>` target (`<not-xml/>`)
    // to verify resolver-backed XML/SDE reporting and keep the helper covered.
    let mut dummy = MapResolver::new();
    dummy.add("x.xsd", "<not-xml/>");
    // Unclosed `<not-xml/>` fails XML parsing or schema inclusion with an SDE.
    assert_resolver_sde(
        &alloc::format!(
            r#"<xs:schema {HDR}><xs:include schemaLocation="x.xsd"/><xs:element name="r" type="xs:string"/></xs:schema>"#
        ),
        dummy,
        None,
        "",
        "resolver helper smoke",
    );
}
