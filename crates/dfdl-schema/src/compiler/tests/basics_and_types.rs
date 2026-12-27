//! Unit and compiler integration tests for foundational DFDL schema parsing,
//! type resolution, property scoping, expression compilation, and Schema
//! Definition Error (SDE) validation.
//!
//! # Architecture Role
//!
//! This test module exercises the full front-end compilation pipeline of
//! `SchemaCompiler` (from XML document parsing via `XmlReader` through AST
//! lowering to HIR/SIR and runtime `ParserEngine` execution on selected
//! regression cases). It focuses on core DFDL 1.0 schema rules that govern
//! types, framing, representations, expressions, and structural constraints.
//!
//! # Test Coverage
//!
//! - **Default values & expressions**: Literal and `{ ... }` expression
//!   evaluation for `xs:int`, `xs:string`, and `xs:boolean` with variable maps.
//! - **Schema & namespace resolution**: Global/local declarations, `xs:group`
//!   references, custom `dfdl` namespace prefixes, `xs:import` / `xs:include`
//!   `targetNamespace` consistency, and multi-file `simpleType` restriction
//!   chains.
//! - **XSD 1.0 subset & facets**: Rejection of unsupported XSD constructs
//!   (`mixed="true"`, `xs:attribute`, `xs:list`, `xs:all`), invalid facets
//!   (`totalDigits="0"`, unequal `minLength`/`maxLength` on `implicit` length,
//!   `NaN` bounds, integer facet overflow), and circular `simpleType` / `group`
//!   cycles.
//! - **Representation & formatting properties**: Validation of `representation`,
//!   `parseUnparsePolicy`, `fillByte`, `textNumberRep="zoned"`,
//!   `textStandardDecimalSeparator`, `textStandardExponentRep`,
//!   `textStandardBase`, `binaryNumberRep="bcd"`, `binaryCalendarRep`,
//!   `calendarPattern`, and `escapeScheme` / `terminator` conflicts.
//! - **Framing, choices & assertions**: `lengthKind` and `prefixLengthType`
//!   bit-length bounds, `allow_signed_integer_length_1bit` tunable,
//!   `initiatedContent`, `occursCountKind`, `choiceDispatchKey` /
//!   `choiceBranchKey` / `dfdlx:choiceBranchKeyRanges`, `hiddenGroupRef`
//!   short/long forms, `dfdl:assert` / `dfdl:discriminator` forms, and
//!   `dfdl:inputValueCalc` / `dfdl:outputValueCalc` constraints.
//! - **Path & provenance invariants**: Query-style path rejection, `fn:count`
//!   cardinality checks, `dfdl:defineVariable` / `dfdl:newVariableInstance`
//!   placement, lexical namespace preservation across imported `defineFormat`
//!   definitions, and permutation invariance of shared-group static checks.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components and XSD Subset)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL Syntax Basics, QNames, and Literals)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Annotations and Short/Long Forms)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property Scoping Rules)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, and Length Properties)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Properties: Text, Binary, and Calendar)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups and Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups and Dispatch Keys)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values: `inputValueCalc` and `outputValueCalc`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language and Path Navigation)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Path Expressions and Query-Style Path Restrictions)

use super::*;

/// Verifies `parse_default_value` for static literals, DFDL `{ ... }` expressions,
/// parenthesized/arithmetic subexpressions, and variable lookups.
///
/// Tests cover `xs:int`, `xs:string`, and `xs:boolean` values both with `None`
/// and with a populated `VariableMap` containing a `$base` integer variable.
///
/// # Behavior Verified
///
/// - Unbraced literals (`"42"`, `"hello"`, `"true"`) parse directly via XSD
///   simple-type lexical parsing without invoking the expression evaluator.
/// - Braced expressions (`"{ 42 }"`, `"{ (42) }"`, `"{ 10 + 32 }"`,
///   `"{ 'hello' }"`, `"{ true }"`, `"{ $base + 23 }"`) strip `{ ... }`,
///   compile the inner DFDL/XPath expression, and evaluate it against the
///   target `DfdlSimpleType` and optional `VariableMap`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals and Expressions)
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default Values for Simple Elements)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (DFDL Expression Syntax and Variable References)
#[test]
fn test_parse_default_value_expressions_and_literals() {
    // Plain integer literal without braces.
    assert_eq!(
        parse_default_value("42", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    // Constant integer expression enclosed in DFDL braces.
    assert_eq!(
        parse_default_value("{ 42 }", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    // Parenthesized integer literal inside expression braces.
    assert_eq!(
        parse_default_value("{ (42) }", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    // Constant arithmetic expression evaluated to an integer.
    assert_eq!(
        parse_default_value("{ 10 + 32 }", DfdlSimpleType::Int, None),
        Some(DfdlValue::Int(42))
    );
    // Single-quoted XPath string literal inside expression braces.
    assert_eq!(
        parse_default_value("{ 'hello' }", DfdlSimpleType::String, None),
        Some(DfdlValue::String(String::from("hello")))
    );
    // Unbraced literal string value.
    assert_eq!(
        parse_default_value("hello", DfdlSimpleType::String, None),
        Some(DfdlValue::String(String::from("hello")))
    );
    // Unbraced boolean literal value.
    assert_eq!(
        parse_default_value("true", DfdlSimpleType::Boolean, None),
        Some(DfdlValue::Boolean(true))
    );
    // Braced boolean expression value must use `fn:true()` (bare `{ true }` is a path per XPath 2.0).
    assert_eq!(
        parse_default_value("{ true }", DfdlSimpleType::Boolean, None),
        None
    );
    assert_eq!(
        parse_default_value("{ fn:true() }", DfdlSimpleType::Boolean, None),
        Some(DfdlValue::Boolean(true))
    );

    // Arrange a VariableMap with a local integer variable `$base = 100`.
    let mut vmap = VariableMap::new();
    vmap.define_variable(
        dfdl_core::types::QName::local("base"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(100)),
    );
    // Act & Assert: evaluate `$base + 23` with `Some(&vmap)` -> `Int(123)`.
    assert_eq!(
        parse_default_value("{ $base + 23 }", DfdlSimpleType::Int, Some(&vmap)),
        Some(DfdlValue::Int(123))
    );
}

/// Verifies raw schema document parsing when a global `<element>` contains a
/// `<group ref="ex:setVars"/>` carrying `<dfdl:setVariable>` alongside nested
/// `<sequence>` and `<element>` declarations.
///
/// Confirms `parse_schema_document_internal` records exactly one top-level
/// global element (`TwoByteSwapTest`) without treating nested elements
/// (`Block`, `Data`) or named `<group>` definitions (`setVars`) as top-level
/// root elements.
///
/// # Scope Note
///
/// This test stops after the AST parsing phase (`parse_schema_document_internal`)
/// rather than lowering to HIR/SIR because it uses an unprefixed `setVariable`
/// ref (`requireLengthInWholeWords`) and focuses purely on XML-to-AST structure
/// extraction with `XmlReader::with_limits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL Schema Structure and Global Components)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (`dfdl:setVariable` Statement Annotation)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups and Model Group References)
#[test]
fn test_compile_schema_with_group_ref_and_root() {
    // Fixture defines a targetNamespace `ex`, a named group `setVars` with a
    // `dfdl:setVariable` annotation, and a global root element `TwoByteSwapTest`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:ex="http://example.com"
        targetNamespace="http://example.com">
  <group name="setVars">
    <sequence>
      <annotation><appinfo source="http://www.ogf.org/dfdl/">
        <dfdl:setVariable ref="requireLengthInWholeWords" value="yes"/>
      </appinfo></annotation>
    </sequence>
  </group>

  <element name="TwoByteSwapTest">
    <complexType>
      <sequence>
        <group ref="ex:setVars"/>
        <sequence>
          <element name="Block">
            <complexType>
              <sequence>
                <element name="Data" minOccurs="1" maxOccurs="30" type="xs:short"/>
              </sequence>
            </complexType>
          </element>
        </sequence>
      </sequence>
    </complexType>
  </element>
</schema>"#;

    // Parse the XSD document directly into an `XsdSchema` AST using a no-op import resolver.
    let compiler = SchemaCompiler::compat();
    let mut reader = XmlReader::with_limits(xml, compiler.limits);
    let mut resolver = |_loc: &str| -> Option<String> { None };
    let mut visited = Vec::new();
    let mut total_bytes = xml.len();
    let mut doc_state = super::super::schema_doc::SchemaDocState {
        visited: &mut visited,
        total_schema_bytes: &mut total_bytes,
    };
    // Act: parse XML tokens into `XsdSchema` with default compiler limits.
    let xsd_schema = compiler
        .parse_schema_document_internal(
            &mut reader,
            &mut resolver,
            &mut doc_state,
            Some(xml),
            None,
            None,
        )
        .unwrap();
    // Assert: only the global `TwoByteSwapTest` declaration appears as a top-level element.
    assert_eq!(xsd_schema.top_level_elements.len(), 1);
    assert_eq!(
        xsd_schema
            .top_level_elements
            .first()
            .map(|e| e.name.local_name.as_str()),
        Some("TwoByteSwapTest")
    );
}

/// Verifies that duplicate `dfdl:choiceBranchKey` values across sibling branches
/// of a dispatched `<xs:choice>` trigger a Schema Definition Error.
///
/// Each branch key in a `dfdl:choiceDispatchKey` choice must uniquely identify
/// at most one branch; assigning `"A"` to both `branch1` and `branch2` is
/// ambiguous and must fail compilation.
///
/// # Expected Outcome
///
/// `SchemaCompiler::compile_str` returns `Err(...)` during choice dispatch
/// table validation because key `"A"` maps to multiple branches.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey` Uniqueness)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceDispatchKey` Resolution)
#[test]
fn test_choice_branch_key_duplicate_error() {
    // Both `branch1` and `branch2` declare `dfdl:choiceBranchKey="A"`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root">
    <complexType>
      <choice dfdl:choiceDispatchKey="{ 'A' }">
        <element name="branch1" type="xs:int" dfdl:choiceBranchKey="A"/>
        <element name="branch2" type="xs:string" dfdl:choiceBranchKey="A"/>
      </choice>
    </complexType>
  </element>
</schema>"#;
    // Arrange compiler and attempt to compile schema with duplicate key `"A"`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: duplicate `choiceBranchKey` produces a compilation error.
    assert!(res.is_err(), "Expected error on duplicate choiceBranchKey");
}

/// Verifies that `dfdl:textNumberRep="zoned"` is rejected on non-numeric types
/// such as `xs:string`.
///
/// Zoned decimal representation is only applicable to numeric simple types;
/// specifying it on a string element with `representation="text"` must produce
/// a compile-time SDE.
///
/// # Expected Outcome
///
/// Compilation fails even though `lengthKind="explicit"` and `length="5"` are
/// otherwise valid for an `xs:string`, because `textNumberRep="zoned"` is
/// incompatible with string types.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties Specific to Number with Text Representation)
/// - [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167) (`dfdl:textNumberRep` Zoned Decimal Rules)
#[test]
fn test_zoned_text_number_rep_non_numeric_error() {
    // `xs:string` element illegally sets `dfdl:textNumberRep="zoned"`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5" dfdl:representation="text" dfdl:textNumberRep="zoned"/>
</schema>"#;
    // Act: compile the schema with `textNumberRep="zoned"` on `xs:string`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: schema compilation fails for non-numeric zoned text representation.
    assert!(
        res.is_err(),
        "Expected error on textNumberRep='zoned' for xs:string"
    );
}

/// Verifies that invalid enumeration values for `dfdl:parseUnparsePolicy` are
/// rejected during schema compilation.
///
/// Only `"parseOnly"` and `"both"` are valid `dfdl:parseUnparsePolicy` enum
/// values; `"invalidPolicy"` must fail property parsing.
///
/// # Expected Outcome
///
/// `SchemaCompiler::compile_str` rejects the unrecognized enumeration token
/// during property parsing rather than silently defaulting to `"both"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Properties Common to Both Content and Framing)
#[test]
fn test_invalid_parse_unparse_policy_error() {
    // Element sets unrecognized `dfdl:parseUnparsePolicy="invalidPolicy"`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:parseUnparsePolicy="invalidPolicy"/>
</schema>"#;
    // Act: compile schema with invalid `parseUnparsePolicy`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: property validation rejects the unknown `parseUnparsePolicy` value.
    assert!(res.is_err(), "Expected error on invalid parseUnparsePolicy");
}

/// Verifies that `dfdl:fillByte` rejects multi-character string literals that do
/// not resolve to a single byte or character entity.
///
/// DFDL requires `dfdl:fillByte` to specify a single byte (via a single-byte
/// entity such as `%#r20;` or a single ASCII/UTF-8 character); arbitrary strings
/// like `"tooLongString"` must produce a compilation error.
///
/// # Expected Outcome
///
/// Compilation fails when parsing `dfdl:fillByte="tooLongString"` on the
/// explicit-length `xs:string` element.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Byte Entities and String Literals)
/// - [DFDL 1.0 §12.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570147) (`dfdl:fillByte` Property Semantics)
#[test]
fn test_invalid_fill_byte_error() {
    // Element uses invalid multi-character literal `dfdl:fillByte="tooLongString"`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:fillByte="tooLongString"/>
</schema>"#;
    // Act: compile schema with multi-character `fillByte`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: `fillByte` parser rejects multi-character strings.
    assert!(res.is_err(), "Expected error on multi-character fillByte");
}

/// Tests that `dfdl:inputValueCalc` specified on a root element declaration
/// compiles cleanly to allow expression evaluations per Daffodil test suite patterns.
///
/// Although DFDL 1.0 restricts `inputValueCalc` on root elements in strict mode,
/// the compiler permits it on global root declarations to support standalone
/// expression evaluation tests (e.g., `dfdl:inputValueCalc="{ 42 }"`).
///
/// # Expected Outcome
///
/// `SchemaCompiler::compile_str` returns `Ok(...)` without requiring any
/// `representation` or `lengthKind` properties because calculated elements do
/// not consume physical data from the input stream.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values: `dfdl:inputValueCalc`)
#[test]
fn test_input_value_calc_on_global_element_allowed() {
    // Global root element `root` computes its integer value via `inputValueCalc`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" type="xs:int" dfdl:inputValueCalc="{ 42 }"/>
</schema>"#;
    // Act: compile schema whose global root element defines `inputValueCalc`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: compilation succeeds when `inputValueCalc` is placed on the root element.
    assert!(
        res.is_ok(),
        "inputValueCalc is permitted on root element declarations for expression testing"
    );
}

/// Verifies that specifying both `dfdl:inputValueCalc` and `dfdl:outputValueCalc`
/// on the same element declaration is rejected as a Schema Definition Error.
///
/// An element may compute its value on parse (`inputValueCalc`) or on unparse
/// (`outputValueCalc`), but DFDL forbids defining both properties simultaneously
/// on a single element.
///
/// # Expected Outcome
///
/// `SchemaCompiler::compile_str` returns `Err(...)` because `sub` cannot be
/// simultaneously parse-computed and unparse-computed.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Mutual Exclusion of `inputValueCalc` and `outputValueCalc`)
#[test]
fn test_input_value_calc_and_output_value_calc_both_specified_error() {
    // Child element `sub` defines both `inputValueCalc` and `outputValueCalc`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="container">
    <complexType>
      <sequence>
        <element name="sub" type="xs:int" dfdl:inputValueCalc="{ 42 }" dfdl:outputValueCalc="{ 42 }"/>
      </sequence>
    </complexType>
  </element>
</schema>"#;
    // Act: compile schema with both `inputValueCalc` and `outputValueCalc` on `sub`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: compilation fails when both calculated-value properties are present.
    assert!(
        res.is_err(),
        "Expected error on both inputValueCalc and outputValueCalc"
    );
}

/// Verifies that an unknown `dfdlx:layerTransform` identifier is rejected during
/// schema compilation.
///
/// Daffodil extension layers (`dfdlx:layerTransform`) must reference a registered
/// built-in or plugin layer transform; unsupported names like
/// `"unsupportedCustomLayer"` must produce an SDE.
///
/// # Expected Outcome
///
/// `SchemaCompiler::compile_str` returns `Err(...)` during layer transform
/// lookup/validation.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer Extension Properties and Registered Transforms)
#[test]
fn test_unsupported_layer_transform_error() {
    // Root element requests an unregistered `dfdlx:layerTransform` value.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="4" dfdlx:layerTransform="unsupportedCustomLayer"/>
</schema>"#;
    // Act: compile schema with unregistered `dfdlx:layerTransform`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: compilation fails for the unknown layer transform name.
    assert!(res.is_err(), "Expected error on unsupported layerTransform");
}

/// A 1-bit signed binary int compiles by default and is rejected when the tunable disallows it.
///
/// Exercises the `allow_signed_integer_length_1bit` compiler tunable on a 1-bit
/// `xs:int` element (`dfdl:lengthUnits="bits"`, `dfdl:length="{ 1 }"`):
/// - Default compiler (`allow_signed_integer_length_1bit = true`): accepted.
/// - Strict compiler (`with_allow_signed_integer_length_1bit(false)`): rejected,
///   since standard two's-complement signed integers normally require at least
///   2 bits (sign bit + 1 magnitude bit).
///
/// # Expected Outcome
///
/// Compilation succeeds when `allow_signed_integer_length_1bit` is `true`
/// (default), and fails with a bit-length bounds error when set to `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integer Bit-Length Bounds)
#[test]
fn test_signed_integer_length_1bit_tunable() {
    // 1-bit signed `xs:int` element in binary big-endian representation.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="root" type="xs:int" dfdl:length="{ 1 }"/>
        </xs:schema>"#;
    // Default compiler configuration allows 1-bit signed binary integers.
    let allowed = SchemaCompiler::compat().compile_str(xml);
    assert!(
        allowed.is_ok(),
        "1-bit signed int allowed by default: {allowed:?}"
    );
    // Disabling the tunable enforces minimum 2-bit width for signed binary integers.
    let denied = SchemaCompiler::compat()
        .with_allow_signed_integer_length_1bit(false)
        .compile_str(xml);
    assert!(
        denied.is_err(),
        "1-bit signed int rejected when tunable is false"
    );
}

/// Verifies that an XSD `<totalDigits value="0"/>` facet restriction is rejected.
///
/// Per XML Schema 1.0 Part 2, `totalDigits` must be a `positiveInteger` (`>= 1`);
/// a zero value violates XSD facet validity and must trigger an SDE.
///
/// # Expected Outcome
///
/// Compilation rejects `totalDigits="0"` during XSD facet validation.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Supported Simple Type Restriction Facets)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`totalDigits` Constraining Facet)
#[test]
fn test_invalid_total_digits_facet_error() {
    // Inline `<simpleType>` restricts `xs:int` with invalid `totalDigits="0"`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root">
    <simpleType>
      <restriction base="xs:int">
        <totalDigits value="0"/>
      </restriction>
    </simpleType>
  </element>
</schema>"#;
    // Act & Assert: compile with `totalDigits="0"` and confirm failure.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    assert!(res.is_err(), "Expected error on totalDigits=0");
}

/// Verifies that `dfdl:lengthKind="implicit"` on an `xs:string` restriction
/// with unequal `minLength` and `maxLength` facets triggers a Schema Definition
/// Error.
///
/// For `xs:string` (or `xs:hexBinary`) with `lengthKind="implicit"`, the fixed
/// implicit length is only well-defined when `minLength` equals `maxLength`.
/// Having `minLength="5"` and `maxLength="10"` leaves the length ambiguous.
///
/// # Expected Outcome
///
/// Compilation rejects the schema because `minLength` (5) != `maxLength` (10)
/// leaves the implicit text string length undetermined.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind="implicit"` for Strings and HexBinary)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`minLength` and `maxLength` Facets)
#[test]
fn test_implicit_length_unequal_min_max_length_facet_error() {
    // Text `xs:string` restriction has `minLength=5` != `maxLength=10` under `lengthKind="implicit"`.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <element name="root" dfdl:representation="text" dfdl:lengthKind="implicit">
    <simpleType>
      <restriction base="xs:string">
        <minLength value="5"/>
        <maxLength value="10"/>
      </restriction>
    </simpleType>
  </element>
</schema>"#;
    // Act & Assert: compile and confirm SDE for `minLength != maxLength`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    assert!(
        res.is_err(),
        "Expected error when lengthKind='implicit' and minLength != maxLength"
    );
}

/// Verifies that omitting the required `dfdl:representation` property on a
/// simple element produces an explicit missing-property SDE.
///
/// Even when other formatting properties (`byteOrder`, `alignment`, `lengthKind`,
/// `binaryNumberRep`, `fillByte`) are present in the default `<dfdl:format>`,
/// `dfdl:representation` (`"text"` or `"binary"`) has no DFDL default and must be
/// supplied in scope.
///
/// # Expected Outcome
///
/// Compilation fails with a missing-property SDE naming `representation`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:representation` Property and Mandatory Scope)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping Rules)
#[test]
fn test_missing_representation_property_error() {
    // Default `<dfdl:format>` omits `representation`; element `root` (`xs:int`) inherits no representation.
    let xml = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <annotation>
    <appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;"/>
    </appinfo>
  </annotation>
  <element name="root" type="xs:int"/>
</schema>"#;
    // Act: compile schema lacking `representation` in default format and element scope.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: error message specifically identifies `representation` as undefined.
    assert!(
        res.is_err(),
        "Expected error when representation is missing"
    );
    let err_msg = alloc::format!("{}", res.unwrap_err());
    assert!(err_msg.contains("Property representation is not defined"));
}

/// Verifies that literal whitespace inside DFDL string-literal properties on
/// `<dfdl:escapeScheme>` (such as `escapeBlockStart="[ start ]"` and
/// `escapeBlockEnd="[ end ]"`) is rejected.
///
/// DFDL string literals forbid unescaped literal XML whitespace characters;
/// spaces must be encoded using DFDL character entities such as `%SP;` or `%WSP;`.
///
/// # Expected Outcome
///
/// Compilation fails during escape-scheme literal validation even before
/// `e1` references the scheme, because top-level `defineEscapeScheme` entries
/// are eagerly validated.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals: Whitespace Prohibition)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:defineEscapeScheme` Annotation)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`dfdl:escapeScheme` Properties)
#[test]
fn test_escape_scheme_literal_whitespace_error() {
    // `escapeBlockStart` and `escapeBlockEnd` contain literal ASCII space characters.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:defineEscapeScheme name="table1">
      <dfdl:escapeScheme escapeKind="escapeBlock" escapeBlockStart="[ start ]" escapeBlockEnd="[ end ]"
        escapeEscapeCharacter="%%" extraEscapedCharacters="?" generateEscapeBlock="whenNeeded"/>
    </dfdl:defineEscapeScheme>
    <xs:element name="e1" type="xs:string" />
</xs:schema>"#;
    // Act: compile schema containing unescaped spaces in escape scheme delimiters.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: compiler rejects literal whitespace in escape scheme delimiter strings.
    assert!(
        res.is_err(),
        "Expected error on literal whitespace in escapeScheme, got: {:?}",
        res
    );
}

/// Verifies that `dfdl:textStandardDecimalSeparator` is required for `xs:float`
/// elements using `representation="text"` and `textNumberRep="standard"`.
///
/// Floating-point text numbers require a decimal separator character when
/// formatted with standard ICU/DFDL number patterns (even if no pattern is
/// explicitly specified, or when parsing standard floating-point syntax).
///
/// # Expected Outcome
///
/// Compilation fails with `"Property textStandardDecimalSeparator is not defined"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties Specific to Number with Text Representation)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardDecimalSeparator` Requirement)
#[test]
fn test_missing_text_standard_decimal_separator_error() {
    // `xs:float` with `textNumberRep="standard"` defines `textStandardExponentRep` but omits `textStandardDecimalSeparator`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;" representation="text" textNumberRep="standard" textStandardExponentRep="E"/>
    <xs:element name="myFloat" type="xs:float"/>
</xs:schema>"#;
    // Act: compile text `xs:float` schema missing `textStandardDecimalSeparator`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE names `textStandardDecimalSeparator` as undefined.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Property textStandardDecimalSeparator is not defined"));
}

/// Verifies that `dfdl:textStandardExponentRep` is required for `xs:double`
/// elements using `representation="text"` and `textNumberRep="standard"`.
///
/// Floating-point text types (`xs:float`, `xs:double`) require an exponent
/// indicator string (e.g., `"E"`) in scope when `textNumberRep="standard"`.
///
/// # Expected Outcome
///
/// Compilation fails with `"Property textStandardExponentRep is not defined."`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties Specific to Number with Text Representation)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardExponentRep` Requirement)
#[test]
fn test_missing_text_standard_exponent_rep_error() {
    // `xs:double` with `textNumberRep="standard"` defines `textStandardDecimalSeparator` but omits `textStandardExponentRep`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;" representation="text" textNumberRep="standard" textStandardDecimalSeparator="."/>
    <xs:element name="myDouble" type="xs:double"/>
</xs:schema>"#;
    // Act: compile text `xs:double` schema missing `textStandardExponentRep`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE names `textStandardExponentRep` as undefined.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Property textStandardExponentRep is not defined."));
}

/// Verifies that a sequence with `dfdl:initiatedContent="yes"` rejects a child
/// element whose `dfdl:initiator` is empty (`%ES;`).
///
/// Under `initiatedContent="yes"`, every branch or child term must begin with a
/// non-empty initiator so the parser can commit to the component as soon as its
/// initiator matches. `%ES;` evaluates to a zero-length string and violates this
/// invariant.
///
/// # Expected Outcome
///
/// Compilation fails with a diagnostic referencing both `initiatedContent` and
/// the zero-length initiator condition.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (`dfdl:initiatedContent` Points of Uncertainty)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (`%ES;` Empty String Entity)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Framing with `initiatedContent`)
#[test]
fn test_initiated_content_zero_length_initiator_error() {
    // Sequence enables `initiatedContent="yes"`, while child sets `dfdl:initiator="%ES;"`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" binaryNumberRep="binary" fillByte="%#r20;" representation="text"/>
    <xs:element name="root">
        <xs:complexType>
            <xs:sequence dfdl:initiatedContent="yes">
                <xs:element name="child" type="xs:string" dfdl:initiator="%ES;"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Act: compile sequence with `initiatedContent="yes"` and `%ES;` child initiator.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE mentions `initiatedContent` and the zero-length initiator constraint.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("initiatedContent"));
    assert!(err.contains("zero"));
}

/// Verifies that `dfdl:binaryNumberRep="bcd"` is rejected on signed integer
/// types such as `xs:int`.
///
/// Binary Coded Decimal (`bcd`) encodes unsigned decimal digits (0–9 per nibble)
/// without a sign nibble; DFDL restricts `binaryNumberRep="bcd"` to unsigned
/// integer types or `xs:nonNegativeInteger` / `xs:decimal` (as permitted), and
/// forbids signed fixed-width integer types like `xs:int`.
///
/// # Expected Outcome
///
/// Compilation fails with `"not an allowed type for bcd"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Properties Specific to Number with Binary Representation)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryNumberRep="bcd"` Allowed Simple Types)
#[test]
fn test_bcd_signed_integer_type_error() {
    // Signed `xs:int` element illegally specifies `binaryNumberRep="bcd"`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="explicit" length="4" binaryNumberRep="bcd" representation="binary"/>
    <xs:element name="myInt" type="xs:int"/>
</xs:schema>"#;
    // Act: compile `xs:int` with `binaryNumberRep="bcd"`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE reports that `xs:int` is not an allowed type for `bcd`.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("not an allowed type for bcd"));
}

/// Verifies that `dfdl:lengthKind="implicit"` is rejected for packed/BCD binary
/// numeric formats (`binaryNumberRep="bcd"`).
///
/// Unlike two's-complement binary integers (`xs:int` = 32 bits, `xs:short` = 16
/// bits), BCD and packed decimal formats have variable nibble counts and do not
/// define an implicit byte/bit width; an explicit or delimited length is
/// required.
///
/// # Expected Outcome
///
/// Compilation fails with `"lengthKind='implicit' is not allowed with packed binary formats"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind="implicit"` Restrictions)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (`dfdl:binaryNumberRep` Packed/BCD Formats)
#[test]
fn test_packed_implicit_length_error() {
    // Unsigned integer with `binaryNumberRep="bcd"` and `lengthKind="implicit"`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="implicit" binaryNumberRep="bcd" representation="binary"/>
    <xs:element name="myUInt" type="xs:unsignedInt"/>
</xs:schema>"#;
    // Act: compile `xs:unsignedInt` with `binaryNumberRep="bcd"` and `lengthKind="implicit"`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE states `lengthKind='implicit'` is disallowed with packed binary formats.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("lengthKind='implicit' is not allowed with packed binary formats"));
}

/// Verifies that `binaryNumberRep="bcd"` with `lengthUnits="bits"` rejects
/// explicit bit lengths that are not a multiple of 4 bits (one BCD nibble).
///
/// Each BCD digit occupies exactly 4 bits; an explicit length of 7 bits leaves
/// a partial nibble and must fail validation.
///
/// # Expected Outcome
///
/// Compilation fails with `"must be a multiple of 4"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (BCD Nibble Bit-Length Alignment)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthKind="explicit"` and `dfdl:lengthUnits="bits"`)
#[test]
fn test_packed_bit_length_multiple_of_four_error() {
    // 7-bit `xs:unsignedInt` with `binaryNumberRep="bcd"` is not a multiple of 4 bits.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" length="7" binaryNumberRep="bcd" representation="binary"/>
    <xs:element name="myUInt" type="xs:unsignedInt"/>
</xs:schema>"#;
    // Act: compile 7-bit `bcd` element.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE requires bit length to be a multiple of 4.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be a multiple of 4"));
}

/// Verifies that `dfdl:calendarPattern` rejects more than 9 fractional second
/// digits (`S`) on `xs:time` elements.
///
/// ICU/DFDL calendar formatting supports up to nanosecond precision (9 `S`
/// pattern letters); 10 `S` characters (`SSSSSSSSSS`) exceeds this bound and
/// must raise a Schema Definition Error.
///
/// # Expected Outcome
///
/// Compilation fails with `"More than 9 fractional seconds unsupported in dfdl:calendarPattern for xs:time"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties Specific to Calendar Types)
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (`dfdl:calendarPattern` Fractional Seconds Limit)
#[test]
fn test_calendar_pattern_fractional_seconds_excess_error() {
    // `dfdl:calendarPattern="hh:mm:ss.SSSSSSSSSS"` has 10 fractional second symbols.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myTime" type="xs:time" dfdl:calendarPattern="hh:mm:ss.SSSSSSSSSS"/>
</xs:schema>"#;
    // Act: compile `xs:time` with 10 fractional second pattern symbols.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE specifically flags the >9 fractional seconds limit on `xs:time`.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains(
        "More than 9 fractional seconds unsupported in dfdl:calendarPattern for xs:time"
    ));
}

/// Verifies that an element annotation cannot contain both a `<dfdl:assert>`
/// and a `<dfdl:discriminator>` statement simultaneously.
///
/// In DFDL 1.0, at most one `<dfdl:discriminator>` may appear on a component and
/// it is mutually exclusive with `<dfdl:assert>` on the same schema component.
///
/// # Expected Outcome
///
/// Compilation fails with a message referencing `"both"`, `"discriminator"`,
/// and `"assert"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (DFDL Assert and Discriminator Statements)
/// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (`dfdl:discriminator` Placement and Exclusivity Rules)
#[test]
fn test_both_discriminator_and_assert_error() {
    // Element `myElem` attaches both `<dfdl:assert>` and `<dfdl:discriminator>`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myElem" type="xs:string">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:assert test="{ fn:true() }"/>
                <dfdl:discriminator test="{ fn:true() }"/>
            </xs:appinfo>
        </xs:annotation>
    </xs:element>
</xs:schema>"#;
    // Act: compile element with both `<dfdl:assert>` and `<dfdl:discriminator>`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE rejects combining `discriminator` and `assert` on the same element.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("both"));
    assert!(err.contains("discriminator"));
    assert!(err.contains("assert"));
}

/// Verifies that attaching more than one `<dfdl:discriminator>` to a single
/// schema component produces a Schema Definition Error.
///
/// DFDL allows multiple `<dfdl:assert>` annotations on one component, but
/// strictly limits `<dfdl:discriminator>` to at most one per component.
///
/// # Expected Outcome
///
/// Compilation fails with `"more than one discriminator"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570093) (`dfdl:discriminator` Single-Instance Constraint)
#[test]
fn test_multiple_discriminator_error() {
    // Element `myElem` attaches two `<dfdl:discriminator>` annotations.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myElem" type="xs:string">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:discriminator test="{ fn:true() }"/>
                <dfdl:discriminator test="{ fn:true() }"/>
            </xs:appinfo>
        </xs:annotation>
    </xs:element>
</xs:schema>"#;
    // Act: compile element with two `<dfdl:discriminator>` annotations.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE reports the duplicate discriminator violation.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("more than one discriminator"));
}

/// Verifies that an optional element (`minOccurs="0"`) cannot be a direct
/// branch of an `<xs:choice>`.
///
/// DFDL requires every direct child branch of a choice group to be scalar and
/// non-optional (`minOccurs == 1` and `maxOccurs == 1`); optionality inside a
/// branch must be wrapped in a sequence or handled via a separate empty branch.
///
/// # Expected Outcome
///
/// Compilation fails with `"must be non-optional"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups: Branch Cardinality Constraints)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL Schema Component Restrictions on `<xs:choice>`)
#[test]
fn test_choice_branch_min_occurs_zero_rejected() {
    // `branch1` inside `<xs:choice>` specifies `minOccurs="0"`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myChoice">
        <xs:complexType>
            <xs:choice>
                <xs:element name="branch1" type="xs:string" minOccurs="0"/>
                <xs:element name="branch2" type="xs:int"/>
            </xs:choice>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Act: compile choice with optional `minOccurs="0"` branch.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: compiler rejects optional choice branches with a non-optional diagnostic.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be non-optional"));
}

/// Verifies that `dfdl:occursCountKind="fixed"` requires `minOccurs` and
/// `maxOccurs` to be equal.
///
/// When `occursCountKind="fixed"`, the array has a fixed occurrence count equal
/// to `maxOccurs` (and `minOccurs == maxOccurs`); declaring `minOccurs="1"` and
/// `maxOccurs="5"` is inconsistent and must raise an SDE.
///
/// # Expected Outcome
///
/// Compilation fails with a message citing `occursCountKind='fixed'`.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind="fixed"` Cardinality Invariant)
#[test]
fn test_occurs_count_kind_fixed_mismatch_error() {
    // Element `myElem` mixes `minOccurs="1"`, `maxOccurs="5"`, and `occursCountKind="fixed"`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="root">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="myElem" type="xs:string" minOccurs="1" maxOccurs="5" dfdl:occursCountKind="fixed"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
    // Act: compile array element with `minOccurs="1"`, `maxOccurs="5"`, `occursCountKind="fixed"`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE references `occursCountKind='fixed'` cardinality mismatch.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("occursCountKind='fixed'"));
}

/// Verifies that floating-point range facets (`minInclusive`, `maxInclusive`,
/// `minExclusive`, `maxExclusive`) reject `NaN` bounds.
///
/// In IEEE-754 and XML Schema value spaces, `NaN` is unordered with respect to
/// all numeric values, making any `NaN` range bound meaningless and invalid.
///
/// # Expected Outcome
///
/// Compilation fails with `"cannot be NaN"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Type Facets)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:float` Order Relation and Range Facets)
#[test]
fn test_nan_range_facet_error() {
    // `xs:float` restriction attempts to set `<xs:minInclusive value="NaN"/>`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myFloat">
        <xs:simpleType>
            <xs:restriction base="xs:float">
                <xs:minInclusive value="NaN"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:element>
</xs:schema>"#;
    // Act: compile `xs:float` restriction with `minInclusive="NaN"`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: compiler rejects `NaN` as a range facet value.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("cannot be NaN"));
}

/// Verifies that integer range facet bounds exceeding the base type's numeric
/// range (e.g., `maxInclusive="500"` on `xs:byte`, whose range is `[-128, 127]`)
/// are rejected at compile time.
///
/// # Expected Outcome
///
/// Compilation fails with `"does not fit in type"` because `500` exceeds `i8::MAX` (`127`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Supported Simple Types and Range Facets)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:byte` Value Space `[-128..127]`)
#[test]
fn test_integer_facet_overflow_error() {
    // `xs:byte` restriction specifies `maxInclusive="500"`, overflowing signed 8-bit bounds.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:element name="myByte">
        <xs:simpleType>
            <xs:restriction base="xs:byte">
                <xs:maxInclusive value="500"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:element>
</xs:schema>"#;
    // Act: compile `xs:byte` restriction with `maxInclusive="500"`.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(xml);
    // Assert: SDE reports that 500 does not fit in `xs:byte`.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("does not fit in type"));
}

/// Verifies that user-defined `<xs:simpleType>` definitions in a custom
/// namespace resolve by full QName rather than colliding with built-in XSD
/// type local names.
///
/// Here `custom:string` restricts `xs:int`; `myNumber` with `type="custom:string"`
/// must lower to `CompiledType::Simple(DfdlSimpleType::Int)` instead of
/// `DfdlSimpleType::String`.
///
/// # Expected Outcome
///
/// HIR lowering produces a root `TermKind::Element` with
/// `type_ir == CompiledType::Simple(DfdlSimpleType::Int)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QName Resolution)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (User-Defined Simple Types)
#[test]
fn test_custom_namespace_type_resolution() {
    // Custom namespace `custom` defines a simpleType named `string` restricting `xs:int`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:custom="http://example.com/custom">
    <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
    <xs:simpleType name="string">
        <xs:restriction base="xs:int"/>
    </xs:simpleType>
    <xs:element name="myNumber" type="custom:string"/>
</xs:schema>"#;
    // Act: compile to HIR to inspect the resolved `Element::type_ir` without SIR lowering.
    let compiler = SchemaCompiler::compat();
    let schema = compiler.compile_hir_str(xml);
    // Assert: `myNumber` resolves to `DfdlSimpleType::Int` via `custom:string`, not `xs:string`.
    assert!(matches!(
        schema.as_ref().ok().and_then(|s| s.root_term()),
        Some(term) if matches!(&term.kind, TermKind::Element(elem) if elem.type_ir == CompiledType::Simple(DfdlSimpleType::Int))
    ));
}

/// Verifies compiler validation rules for dispatched `<xs:choice>` groups
/// (`dfdl:choiceDispatchKey`, `dfdl:choiceBranchKey`, and
/// `dfdlx:choiceBranchKeyRanges`).
///
/// Covers five distinct Schema Definition Error conditions:
/// 1. Combining `dfdl:choiceDispatchKey` with `dfdl:initiatedContent="yes"`.
/// 2. Omitting `choiceBranchKey`/`choiceBranchKeyRanges` on a branch of a
///    dispatched choice.
/// 3. Placing `dfdl:choiceBranchKey` on a global `<xs:element>` declaration.
/// 4. Providing an odd number of whitespace-separated tokens in
///    `dfdlx:choiceBranchKeyRanges` (ranges must be `[min, max]` pairs).
/// 5. Mixing `dfdl:choiceBranchKey` and `dfdlx:choiceBranchKeyRanges` across
///    siblings or overlapping key specifications.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey` Placement and Completeness)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceDispatchKey` Exclusivity with `initiatedContent`)
#[test]
fn test_choice_dispatch_key_compiler_validation() {
    let compiler = SchemaCompiler::compat();

    // 1. Conflict with initiatedContent="yes": dispatch-key choices cannot also
    //    rely on initiatedContent branch discrimination.
    let xml_init = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }" dfdl:initiatedContent="yes">
                        <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="1" dfdl:initiator="a:"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: compile with `choiceDispatchKey` + `initiatedContent="yes"`.
    let err_init = alloc::format!("{}", compiler.compile_str(xml_init).unwrap_err());
    assert!(err_init.contains("choiceDispatchKey is defined with initiatedContent='yes'"));

    // 2. Missing branch key on one of the branches: branch `b` lacks a key or range.
    let xml_missing = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }">
                        <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="1"/>
                        <xs:element name="b" type="xs:string"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: compile choice where branch `b` has no branch key or range.
    let err_missing = alloc::format!("{}", compiler.compile_str(xml_missing).unwrap_err());
    assert!(err_missing.contains("choiceBranchKey or choiceBranchKeyRanges defined"));

    // 3. choiceBranchKey defined on global element: branch keys are only valid
    //    on local choice branches (or references inside a choice).
    let xml_global = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="globalElem" type="xs:string" dfdl:choiceBranchKey="1"/>
        </xs:schema>"#;
    // Act & Assert: global element declaration cannot carry `choiceBranchKey`.
    let err_global = alloc::format!("{}", compiler.compile_str(xml_global).unwrap_err());
    assert!(err_global.contains("cannot be defined on a global element declaration"));

    // 4. choiceBranchKeyRanges odd number of values: `"1 10 20"` has 3 tokens,
    //    violating the required `(low, high)` pair format.
    let xml_odd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }">
                        <xs:element name="a" type="xs:string" dfdlx:choiceBranchKeyRanges="1 10 20"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: diagnostic requires an even number of range boundary values.
    let err_odd = alloc::format!("{}", compiler.compile_str(xml_odd).unwrap_err());
    assert!(err_odd.contains("even number of values"));

    // 5. choiceBranchKey conflict with choiceBranchKeyRanges: branch `a` uses
    //    discrete key `5` while branch `b` uses range `1..10`, which also covers `5`.
    let xml_conflict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="root">
                <xs:complexType>
                    <xs:choice dfdl:choiceDispatchKey="{ ./branch }">
                        <xs:element name="a" type="xs:string" dfdl:choiceBranchKey="5"/>
                        <xs:element name="b" type="xs:string" dfdlx:choiceBranchKeyRanges="1 10"/>
                    </xs:choice>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: compiler detects overlapping discrete and ranged branch keys.
    let err_conflict = alloc::format!("{}", compiler.compile_str(xml_conflict).unwrap_err());
    assert!(err_conflict.contains("conflicts with"));
}

/// Verifies that `<dfdl:assert>` (and `<dfdl:discriminator>`) rejects ambiguous
/// or redundant combinations of `test`, `testPattern`, and element body text.
///
/// Covers all three invalid pairwise combinations:
/// 1. Both `test="..."` attribute and body expression text.
/// 2. Both `testPattern="..."` attribute and body pattern text.
/// 3. Both `test="..."` and `testPattern="..."` attributes together.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570091) (Assertion and Discriminator Test Forms)
/// - [DFDL 1.0 §7.7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570092) (`dfdl:assert` `test` vs `testPattern` Mutual Exclusion)
#[test]
fn test_assert_and_discriminator_multiple_forms_rejection() {
    let compiler = SchemaCompiler::compat();

    // 1. Both test attribute and body expression on assert must be rejected.
    let xml_both_test_and_body = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="e1" type="xs:int">
                <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:assert test="{ xs:int(.) eq 42 }">{ xs:int(.) eq 42 }</dfdl:assert>
                    </xs:appinfo>
                </xs:annotation>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: SDE forbids combining `test` attribute and body expression.
    let err1 = alloc::format!(
        "{}",
        compiler.compile_str(xml_both_test_and_body).unwrap_err()
    );
    assert!(err1.contains("You may not specify both test attribute and a body expression"));

    // 2. Both testPattern attribute and body expression on assert must be rejected.
    let xml_both_pattern_and_body = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="e2" type="xs:int">
                <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:assert testKind="pattern" testPattern="\d\d">\d\d</dfdl:assert>
                    </xs:appinfo>
                </xs:annotation>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: SDE forbids combining `testPattern` attribute and body content.
    let err2 = alloc::format!(
        "{}",
        compiler.compile_str(xml_both_pattern_and_body).unwrap_err()
    );
    assert!(err2.contains("You may not specify both testPattern attribute and a body expression"));

    // 3. Both test and testPattern attributes on assert must be rejected.
    let xml_both_test_and_pattern = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" lengthKind="delimited" representation="text"/>
            <xs:element name="e3" type="xs:int">
                <xs:annotation>
                    <xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:assert test="{ xs:int(.) eq 42 }" testPattern="\d\d"/>
                    </xs:appinfo>
                </xs:annotation>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: SDE forbids combining `test` and `testPattern` attributes.
    let err3 = alloc::format!(
        "{}",
        compiler.compile_str(xml_both_test_and_pattern).unwrap_err()
    );
    assert!(err3.contains("You may not specify both test and testPattern attributes"));
}

/// Verifies static bit-length bound enforcement for binary numbers.
///
/// Checks four bounds cases:
/// 1. `xs:unsignedInt` with `length="{ 0 }"` bits (minimum is 1 bit).
/// 2. `xs:int` with `length="{ 1 }"` bit when `allow_signed_integer_length_1bit`
///    is disabled (minimum is 2 bits).
/// 3. `xs:unsignedInt` with `length="64"` bits (maximum for `xs:unsignedInt` is 32 bits).
/// 4. `xs:float` with dynamic expression `length="{ 32 }"` (binary IEEE-754 floats
///    require fixed static length, not runtime expressions).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integer Bit-Width Bounds)
/// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floating-Point Length Constraints)
#[test]
fn test_binary_integer_bit_length_bounds_rejection() {
    let compiler = SchemaCompiler::compat();

    // 1. Unsigned binary integer length 0 (below 1-bit minimum).
    let xml_unsigned_zero = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="spare1" type="xs:unsignedInt" dfdl:length="{ 0 }"/>
        </xs:schema>"#;
    // Act & Assert: diagnostic mentions unsigned binary integer 1-bit minimum and 0 out of range.
    let err1 = alloc::format!("{}", compiler.compile_str(xml_unsigned_zero).unwrap_err());
    assert!(err1.contains("unsigned binary integer"));
    assert!(err1.contains("1 bit(s)"));
    assert!(err1.contains("0 out of range"));

    // 2. Signed binary integer length 1 (below 2-bit minimum when strict).
    let xml_signed_one = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="spare3" type="xs:int" dfdl:length="{ 1 }"/>
        </xs:schema>"#;
    // With the allowSignedIntegerLength1Bit tunable disabled, 1-bit signed is rejected.
    let strict = SchemaCompiler::compat().with_allow_signed_integer_length_1bit(false);
    let err2 = alloc::format!("{}", strict.compile_str(xml_signed_one).unwrap_err());
    assert!(err2.contains("signed binary integer"));
    assert!(err2.contains("2 bit(s)"));
    assert!(err2.contains("1 out of range"));

    // 3. Unsigned binary int length 64 (exceeds 32-bit `xs:unsignedInt` maximum).
    let xml_unsigned_64 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="spare4" type="xs:unsignedInt" dfdl:length="64"/>
        </xs:schema>"#;
    // Act & Assert: diagnostic cites `[1..32]` bounds and offending element name `'spare4'`.
    let err3 = alloc::format!("{}", compiler.compile_str(xml_unsigned_64).unwrap_err());
    assert!(err3.contains("out of range"));
    assert!(err3.contains("between 1 and 32"));
    assert!(err3.contains("on element 'spare4'"));

    // 4. Binary float with dynamic length expression `{ 32 }` is forbidden.
    let xml_float_expr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bits" lengthKind="explicit" representation="binary"/>
            <xs:element name="dynFloat" type="xs:float" dfdl:length="{ 32 }"/>
        </xs:schema>"#;
    // Act & Assert: SDE forbids runtime-specified lengths on binary floating-point numbers.
    let err4 = alloc::format!("{}", compiler.compile_str(xml_float_expr).unwrap_err());
    assert!(err4.contains("Floating point binary numbers may not have runtime-specified lengths"));
}

/// Verifies structural and unparse-value constraints on `dfdl:hiddenGroupRef`
/// sequences.
///
/// Checks four DFDL schema rules for hidden groups:
/// 1. `hiddenGroupRef=""` (empty string QName) is rejected.
/// 2. A `<xs:sequence dfdl:hiddenGroupRef="...">` cannot contain child model
///    group items.
/// 3. A `<xs:complexType>` cannot use a `hiddenGroupRef` sequence directly as
///    its top-level model group (it must be nested inside an outer sequence).
/// 4. Elements inside the referenced hidden group must either be defaultable
///    (`default`/`fixed` or `minOccurs="0"`) or define `dfdl:outputValueCalc` so
///    unparsing can materialize their values without infoset presence.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups and `dfdl:hiddenGroupRef` Constraints)
#[test]
fn test_hidden_group_schema_constraints() {
    let compiler = SchemaCompiler::compat();

    // 1. Empty `hiddenGroupRef=""` must fail QName parsing.
    let xml_empty_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence>
                        <xs:sequence dfdl:hiddenGroupRef=""/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: diagnostic mentions empty string QName for `hiddenGroupRef`.
    let err1 = alloc::format!("{}", compiler.compile_str(xml_empty_hgr).unwrap_err());
    assert!(err1.contains("Cannot be empty string QName for hiddenGroupRef"));

    // 2. Sequence with `hiddenGroupRef` cannot have child elements.
    let xml_hgr_children = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:group name="hg">
                <xs:sequence>
                    <xs:element name="f" type="xs:int" dfdl:outputValueCalc="{ 42 }"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence>
                        <xs:sequence dfdl:hiddenGroupRef="hg">
                            <xs:element name="illegal" type="xs:int"/>
                        </xs:sequence>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: SDE forbids child components inside a `hiddenGroupRef` sequence.
    let err2 = alloc::format!("{}", compiler.compile_str(xml_hgr_children).unwrap_err());
    assert!(err2.contains("A sequence with hiddenGroupRef cannot have children"));

    // 3. Complex type cannot have sequence with `hiddenGroupRef` as its direct model group.
    let xml_ct_hgr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:group name="hg">
                <xs:sequence>
                    <xs:element name="f" type="xs:int" dfdl:outputValueCalc="{ 42 }"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence dfdl:hiddenGroupRef="hg"/>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: SDE forbids using a `hiddenGroupRef` sequence as complexType's model group.
    let err3 = alloc::format!("{}", compiler.compile_str(xml_ct_hgr).unwrap_err());
    assert!(err3.contains(
        "A complex type cannot have a sequence with a hiddenGroupRef as its model group"
    ));

    // 4. Element in hidden group must be defaultable or have `outputValueCalc`.
    let xml_no_ovc_hg = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format lengthKind="delimited"/>
            <xs:group name="hg">
                <xs:sequence>
                    <xs:element name="f" type="xs:int"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="e">
                <xs:complexType>
                    <xs:sequence>
                        <xs:sequence dfdl:hiddenGroupRef="hg"/>
                        <xs:element name="g" type="xs:int"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
    // Act & Assert: SDE rejects non-defaultable hidden element `f` lacking `outputValueCalc`.
    let err4 = alloc::format!("{}", compiler.compile_str(xml_no_ovc_hg).unwrap_err());
    assert!(err4.contains(
        "Element 'f' in hidden group must be defaultable or define dfdl:outputValueCalc"
    ));
}

/// Verifies static rejection of query-style paths (unindexed array path steps)
/// and their permitted exceptions.
///
/// Covers three cases:
/// 1. Referencing an array element (`/root/items`) without a `[index]` predicate
///    in `inputValueCalc` is rejected as an unsupported query-style path.
/// 2. Adding a 1-based XPath index predicate (`/root/items[1]`) resolves to a
///    scalar node and compiles cleanly.
/// 3. Passing an unindexed array path directly to `fn:count(/root/items)` is
///    explicitly allowed because `fn:count` operates on node sequences.
///
/// # Expected Outcome
///
/// Unindexed `/root/items` produces `"Query-style paths not supported"`, while
/// `/root/items[1]` and `fn:count(/root/items)` both compile cleanly.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions: `fn:count`)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Path Expressions and Disallowed Query-Style Paths)
#[test]
fn test_query_style_paths_rejected() {
    let compiler = SchemaCompiler::compat();

    // 1. Array path step without index predicate is rejected as a query-style path (§23).
    let xml_query_path = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="items" type="xs:string" minOccurs="1" maxOccurs="10"/>
                    <xs:element name="target" type="xs:string" dfdl:inputValueCalc="{ /root/items }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert SDE reports unsupported query-style path on `/root/items`.
    let err = alloc::format!("{}", compiler.compile_str(xml_query_path).unwrap_err());
    assert!(
        err.contains("Query-style paths not supported"),
        "Expected query-style path error, got: {}",
        err
    );

    // 2. Array path step with 1-based index predicate `[1]` is allowed.
    let xml_indexed_path = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="items" type="xs:string" minOccurs="1" maxOccurs="10"/>
                    <xs:element name="target" type="xs:string" dfdl:inputValueCalc="{ /root/items[1] }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert indexed path `/root/items[1]` compiles cleanly.
    assert!(compiler.compile_str(xml_indexed_path).is_ok());

    // 3. Unindexed array path inside `fn:count(...)` is allowed as a standard DFDL exception.
    let xml_count_path = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="items" type="xs:string" minOccurs="1" maxOccurs="10"/>
                    <xs:element name="target" type="xs:int" dfdl:inputValueCalc="{ fn:count(/root/items) }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert `fn:count(/root/items)` compiles cleanly.
    assert!(compiler.compile_str(xml_count_path).is_ok());
}

/// Verifies that bit-length bounds checking applies to simple types referenced
/// via `dfdl:prefixLengthType` and includes prefix-type context in diagnostics.
///
/// A 64-bit `xs:int` `prefixLengthType` exceeds the `[1..32]` bit range of
/// `xs:int` and must fail with a message naming both `prefixLengthType 'plt'`
/// and `element 'elem'`, whereas a 16-bit `xs:int` `prefixLengthType` compiles.
///
/// # Expected Outcome
///
/// 64-bit `xs:int` prefix type fails with contextual bounds diagnostic; 16-bit
/// `xs:int` prefix type compiles cleanly.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"` and `dfdl:prefixLengthType`)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Binary Integer Bit-Width Bounds)
#[test]
fn test_prefix_length_type_bounds_rejected() {
    let compiler = SchemaCompiler::compat();

    // `prefixLengthType` `plt` specifies 64 bits for `xs:int`, exceeding the 32-bit maximum.
    let xml_invalid = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:simpleType name="plt" dfdl:representation="binary" dfdl:lengthUnits="bits" dfdl:length="64">
            <xs:restriction base="xs:int"/>
        </xs:simpleType>
        <xs:element name="elem" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="plt"/>
    </xs:schema>"#;
    // Assert SDE includes bit length 64, range `[1..32]`, and both `plt` and `elem` context.
    let err = alloc::format!("{}", compiler.compile_str(xml_invalid).unwrap_err());
    assert!(
        err.contains("Length in bits 64 out of range")
            && err.contains("between 1 and 32")
            && err.contains("prefixLengthType 'plt' on element 'elem'"),
        "Expected bit length error with element context, got: {}",
        err
    );

    // Valid `prefixLengthType` with 16 bits for `xs:int` compiles cleanly.
    let xml_valid = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:simpleType name="pltValid" dfdl:representation="binary" dfdl:lengthUnits="bits" dfdl:length="16">
            <xs:restriction base="xs:int"/>
        </xs:simpleType>
        <xs:element name="elem" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="pltValid"/>
    </xs:schema>"#;
    // Assert 16-bit `xs:int` prefix length type is accepted.
    assert!(compiler.compile_str(xml_valid).is_ok());
}

/// Verifies `dfdl:textStandardBase` restrictions across numeric simple types.
///
/// DFDL permits non-decimal radices (2, 8, 16) only on integer types; decimal
/// and floating-point types (`xs:float`, `xs:double`, `xs:decimal`) must use
/// base 10:
/// 1. `xs:float` with `textStandardBase="16"` -> rejected.
/// 2. `xs:double` with `textStandardBase="2"` -> rejected.
/// 3. `xs:decimal` with `textStandardBase="8"` -> rejected.
/// 4. `xs:integer` with `textStandardBase="16"` -> allowed.
/// 5. `xs:nonNegativeInteger` with `textStandardBase="2"` -> allowed.
///
/// # Expected Outcome
///
/// Non-base-10 radices fail for `xs:float`, `xs:double`, and `xs:decimal`, and
/// succeed for `xs:integer` (base 16) and `xs:nonNegativeInteger` (base 2).
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Properties Specific to Number with Text Representation)
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textStandardBase` Allowed Simple Types)
#[test]
fn test_text_standard_base_rejection() {
    let compiler = SchemaCompiler::compat();

    // 1. `xs:float` with `textStandardBase="16"` must be rejected.
    let xml_float_base16 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
        <xs:element name="elem" type="xs:float" dfdl:textStandardBase="16"/>
    </xs:schema>"#;
    // Assert diagnostic explicitly states `textStandardBase="16"` is disallowed for `xs:float`.
    let err = alloc::format!("{}", compiler.compile_str(xml_float_base16).unwrap_err());
    assert!(
        err.contains("dfdl:textStandardBase=\"16\" is not allowed for xs:float"),
        "got: {}",
        err
    );

    // 2. `xs:double` with `textStandardBase="2"` must be rejected.
    let xml_double_base2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
        <xs:element name="elem" type="xs:double" dfdl:textStandardBase="2"/>
    </xs:schema>"#;
    // Assert diagnostic explicitly states `textStandardBase="2"` is disallowed for `xs:double`.
    let err2 = alloc::format!("{}", compiler.compile_str(xml_double_base2).unwrap_err());
    assert!(
        err2.contains("dfdl:textStandardBase=\"2\" is not allowed for xs:double"),
        "got: {}",
        err2
    );

    // 3. `xs:decimal` with `textStandardBase="8"` must be rejected.
    let xml_decimal_base8 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="elem" type="xs:decimal" dfdl:textStandardBase="8"/>
    </xs:schema>"#;
    // Assert diagnostic explicitly states `textStandardBase="8"` is disallowed for `xs:decimal`.
    let err3 = alloc::format!("{}", compiler.compile_str(xml_decimal_base8).unwrap_err());
    assert!(
        err3.contains("dfdl:textStandardBase=\"8\" is not allowed for xs:decimal"),
        "got: {}",
        err3
    );

    // 4. `xs:integer` with `textStandardBase="16"` is allowed.
    let xml_integer_base16 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="elem" type="xs:integer" dfdl:textStandardBase="16"/>
    </xs:schema>"#;
    // Assert hexadecimal text `xs:integer` compiles cleanly.
    assert!(compiler.compile_str(xml_integer_base16).is_ok());

    // 5. `xs:nonNegativeInteger` with `textStandardBase="2"` is allowed.
    let xml_non_neg_base2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="elem" type="xs:nonNegativeInteger" dfdl:textStandardBase="2"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_non_neg_base2).is_ok());
}

/// Verifies `dfdl:binaryCalendarRep` type compatibility, BCD bit-length alignment,
/// and `dfdl:calendarPattern` character restrictions for binary calendar types.
///
/// Covers four SDE conditions:
/// 1. `binaryCalendarRep="binaryMilliseconds"` on `xs:date` -> disallowed.
/// 2. `binaryCalendarRep="binaryMilliseconds"` on `xs:time` -> disallowed.
/// 3. `binaryCalendarRep="bcd"` with explicit 7-bit length -> must be a
///    multiple of 4 bits (one BCD nibble per digit).
/// 4. `binaryCalendarRep="bcd"` with separator `'-'` in `calendarPattern` ->
///    BCD calendar patterns only encode digits, not literal punctuation.
///
/// # Expected Outcome
///
/// All four invalid binary calendar configurations fail compilation with
/// type-, bit-alignment-, or pattern-specific SDE messages.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Properties Specific to Calendar Types)
/// - [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175) (`dfdl:binaryCalendarRep` Type and Pattern Rules)
#[test]
fn test_binary_calendar_rep_validation() {
    let compiler = SchemaCompiler::compat();

    // 1. `binaryMilliseconds` is disallowed on `xs:date` (no time-of-day/epoch instant semantics).
    let xml_date_millis = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:element name="elem" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="64" dfdl:binaryCalendarRep="binaryMilliseconds"/>
    </xs:schema>"#;
    // Assert diagnostic rejects `binaryMilliseconds` on `xs:date`.
    let err = alloc::format!("{}", compiler.compile_str(xml_date_millis).unwrap_err());
    assert!(
        err.contains("binaryCalendarRep='binaryMilliseconds' is not allowed"),
        "got: {}",
        err
    );

    // 2. `binaryMilliseconds` is disallowed on `xs:time` (requires `xs:dateTime`).
    let xml_time_millis = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:element name="elem" type="xs:time" dfdl:lengthKind="explicit" dfdl:length="64" dfdl:binaryCalendarRep="binaryMilliseconds"/>
    </xs:schema>"#;
    // Assert diagnostic rejects `binaryMilliseconds` on `xs:time`.
    let err2 = alloc::format!("{}", compiler.compile_str(xml_time_millis).unwrap_err());
    assert!(
        err2.contains("binaryCalendarRep='binaryMilliseconds' is not allowed"),
        "got: {}",
        err2
    );

    // 3. BCD `xs:date` with 7-bit explicit length fails 4-bit nibble alignment check.
    let xml_bcd_bad_len = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bits"/>
        <xs:element name="elem" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="7" dfdl:lengthUnits="bits" dfdl:binaryCalendarRep="bcd" dfdl:calendarPattern="MMddyy" dfdl:calendarPatternKind="explicit"/>
    </xs:schema>"#;
    // Assert SDE requires bit length to be a multiple of 4.
    let err3 = alloc::format!("{}", compiler.compile_str(xml_bcd_bad_len).unwrap_err());
    assert!(err3.contains("must be a multiple of 4"), "got: {}", err3);

    // 4. BCD `xs:date` with `'-'` punctuation in `calendarPattern="MM-dd-yy"` is rejected.
    let xml_bcd_bad_pat = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bytes"/>
        <xs:element name="elem" type="xs:date" dfdl:lengthKind="explicit" dfdl:length="3" dfdl:lengthUnits="bytes" dfdl:binaryCalendarRep="bcd" dfdl:calendarPattern="MM-dd-yy" dfdl:calendarPatternKind="explicit"/>
    </xs:schema>"#;
    // Assert SDE reports disallowed `'-'` character in BCD `dfdl:calendarPattern`.
    let err4 = alloc::format!("{}", compiler.compile_str(xml_bcd_bad_pat).unwrap_err());
    assert!(
        err4.contains("Character '-' not allowed in dfdl:calendarPattern"),
        "got: {}",
        err4
    );
}

/// Verifies XSD `default` value constraint validation against the element's
/// XML Schema lexical space.
///
/// Even if DFDL physical representation properties like `textBooleanTrueRep`
/// are configured, XSD `default="..."` (and `fixed="..."`) attributes are
/// validated against the canonical XML Schema lexical space (`true`, `false`,
/// `1`, `0` for `xs:boolean`; base-10 integer syntax for `xs:int`).
///
/// # Expected Outcome
///
/// `"FALSE"` on `xs:boolean` and `"abc"` on `xs:int` fail with `"Invalid value
/// constraint value"`, while `"1"` and `"false"` on `xs:boolean` succeed.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Element Default Values and XSD Lexical Validation)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:boolean` and `xs:int` Lexical Spaces)
#[test]
fn test_invalid_default_value_constraint() {
    let compiler = SchemaCompiler::compat();

    // 1. Invalid boolean default `"FALSE"` (XSD boolean lexical space is case-sensitive `true`, `false`, `1`, `0`).
    let xml_bool_bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textBooleanTrueRep="true 1" textBooleanFalseRep="false 0"/>
        <xs:element name="b" type="xs:boolean" default="FALSE"/>
    </xs:schema>"#;
    // Assert SDE flags `"FALSE"` as an invalid value constraint.
    let err1 = alloc::format!("{}", compiler.compile_str(xml_bool_bad).unwrap_err());
    assert!(
        err1.contains("Invalid value constraint value"),
        "got: {}",
        err1
    );

    // 2. Valid boolean defaults `"1"` and `"false"` conform to XSD lexical space and compile.
    let xml_bool_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textBooleanTrueRep="true 1" textBooleanFalseRep="false 0"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="b1" type="xs:boolean" default="1"/>
                    <xs:element name="b2" type="xs:boolean" default="false"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert valid `xs:boolean` defaults compile cleanly.
    assert!(compiler.compile_str(xml_bool_ok).is_ok());

    // 3. Invalid integer default `"abc"` is rejected at compile time.
    let xml_int_bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardExponentRep="E"/>
        <xs:element name="n" type="xs:int" default="abc"/>
    </xs:schema>"#;
    // Assert SDE flags non-numeric integer default `"abc"`.
    let err2 = alloc::format!("{}", compiler.compile_str(xml_int_bad).unwrap_err());
    assert!(
        err2.contains("Invalid value constraint value"),
        "got: {}",
        err2
    );
}

/// Verifies calendar timezone pattern support on `xs:date` and static DFDL
/// expression checks for `fn:count` and function arity.
///
/// Covers three compiler checks:
/// 1. `xs:date` with explicit `calendarPattern="MMMM-dd-yyZ"` allows timezone
///    specifiers (`Z`).
/// 2. `fn:count(../x)` rejects a required scalar sibling (`minOccurs=1, maxOccurs=1`)
///    because `fn:count` requires an array or optional element, while accepting
///    an optional element (`minOccurs="0" maxOccurs="1"`).
/// 3. `fn:contains('abc')` (1 argument instead of 2) fails static arity checking.
///
/// # Expected Outcome
///
/// Timezone-bearing `xs:date` and `fn:count` on `[0..1]` optional elements
/// compile cleanly; `fn:count` on a required scalar and 1-arg `fn:contains`
/// are rejected statically.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174) (`dfdl:calendarPattern` and Timezone Specifiers)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions: Arity and `fn:count`)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Static Type/Cardinality Rules for Path Expressions)
#[test]
fn test_wave4_date_pattern_tz_and_static_expr_checks() {
    let compiler = SchemaCompiler::compat();

    // 1. `xs:date` `calendarPattern` allows timezone specifiers such as `'Z'`.
    let xml_date_tz = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="d" type="xs:date" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="MMMM-dd-yyZ"/>
    </xs:schema>"#;
    // Assert timezone-bearing `xs:date` pattern compiles cleanly.
    assert!(compiler.compile_str(xml_date_tz).is_ok());

    // 2. `fn:count(../x)` rejects a required scalar (`minOccurs=1, maxOccurs=1`)...
    let xml_count_scalar = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="r" dfdl:lengthKind="implicit">
            <xs:complexType><xs:sequence>
                <xs:element name="x" type="xs:int"/>
                <xs:element name="c" type="xs:int" dfdl:inputValueCalc="{ fn:count(../x) }"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert required scalar argument to `fn:count` fails static validation.
    assert!(compiler.compile_str(xml_count_scalar).is_err());

    // ...and allows an optional element (`minOccurs="0" maxOccurs="1"`).
    let xml_count_optional = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="r" dfdl:lengthKind="implicit">
            <xs:complexType><xs:sequence>
                <xs:element name="x" type="xs:int" minOccurs="0" maxOccurs="1"/>
                <xs:element name="c" type="xs:int" dfdl:inputValueCalc="{ fn:count(../x) }"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(xml_count_optional).is_ok());

    // 3. Static arity rejection on `fn:contains`: requires 2 arguments, given 1.
    let xml_bad_arity = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="b" type="xs:boolean" dfdl:inputValueCalc="{ fn:contains('abc') }"/>
    </xs:schema>"#;
    // Assert 1-arg `fn:contains` fails at compile time.
    assert!(compiler.compile_str(xml_bad_arity).is_err());
}

/// Verifies cycle detection for mutually recursive `<xs:simpleType>`
/// restrictions and `<xs:group>` references.
///
/// Both `A -> B -> A` simpleType restriction chains and `G1 -> G2 -> G1` group
/// reference chains must terminate cleanly with an explicit Schema Definition
/// Error rather than causing infinite recursion, stack overflow, or silent
/// truncation.
///
/// # Expected Outcome
///
/// Both circular schemas fail promptly with explicit cycle diagnostics
/// (`"Circular simpleType restriction"` and `"Circular group reference"`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Type Restriction Chains)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Acyclic Model Group References)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Circular Type and Group Definition Prohibition)
#[test]
fn test_circular_simple_type_and_group_ref_rejected() {
    let compiler = SchemaCompiler::compat();

    // Mutual `simpleType` restriction cycle (`A -> B -> A`) must return an SDE instead of looping.
    let circular_st_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:simpleType name="A">
            <xs:restriction base="B"/>
        </xs:simpleType>
        <xs:simpleType name="B">
            <xs:restriction base="A"/>
        </xs:simpleType>
        <xs:element name="root" type="A"/>
    </xs:schema>"#;
    // Assert diagnostic identifies `"Circular simpleType restriction"`.
    let st_err = compiler.compile_str(circular_st_xml).unwrap_err();
    assert!(
        alloc::format!("{}", st_err).contains("Circular simpleType restriction"),
        "unexpected error: {}",
        st_err
    );

    // Mutual `xs:group` reference cycle (`G1 -> G2 -> G1`) must return an SDE instead of truncating.
    let circular_grp_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="implicit"/>
        <xs:group name="G1">
            <xs:sequence>
                <xs:group ref="G2"/>
            </xs:sequence>
        </xs:group>
        <xs:group name="G2">
            <xs:sequence>
                <xs:group ref="G1"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:group ref="G1"/>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert diagnostic identifies `"Circular group reference"`.
    let grp_err = compiler.compile_str(circular_grp_xml).unwrap_err();
    assert!(
        alloc::format!("{}", grp_err).contains("Circular group reference"),
        "unexpected error: {}",
        grp_err
    );
}

/// Verifies long-form annotation syntax for `hiddenGroupRef` and non-standard
/// XML namespace prefixes bound to the official DFDL 1.0 namespace URI.
///
/// Tests four behaviors:
/// 1. Long-form `<dfdl:sequence hiddenGroupRef="hg"/>` inside
///    `<xs:annotation><xs:appinfo>` produces a hidden group member
///    (`properties.is_hidden == true`) in the lowered HIR.
/// 2. Element-form `<dfdl:property name="hiddenGroupRef">hg</dfdl:property>`
///    inside `<dfdl:sequence>` compiles identically to short/long attribute forms.
/// 3. A `<xs:sequence>` carrying long-form `hiddenGroupRef` still rejects child
///    elements.
/// 4. Binding an arbitrary prefix (`xmlns:d="http://www.ogf.org/dfdl/dfdl-1.0/"`)
///    resolves `<d:format>` and `d:length="4"` identically to `dfdl:`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (DFDL Namespace URI and Arbitrary Prefix Binding)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Short, Attribute, and Element Annotation Forms)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (`hiddenGroupRef` Hidden Group Rules)
#[test]
fn test_long_form_hidden_group_ref_and_custom_dfdl_prefix() {
    let compiler = SchemaCompiler::compat();

    // P0-9: Long-form `<dfdl:sequence hiddenGroupRef="hg"/>` inside `<xs:annotation>`.
    let long_form_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="skip" type="xs:string" dfdl:length="2" dfdl:outputValueCalc="{ 'ab' }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="">
                    <xs:sequence>
                        <xs:annotation>
                            <xs:appinfo source="http://www.ogf.org/dfdl/">
                                <dfdl:sequence hiddenGroupRef="hg"/>
                            </xs:appinfo>
                        </xs:annotation>
                    </xs:sequence>
                    <xs:element name="val" type="xs:string" dfdl:length="3"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Compile to HIR and inspect the lowered tree structure:
    // root Element -> Complex(Sequence) -> first member must carry `is_hidden = true`.
    let compiled = compiler.compile_hir_str(long_form_ok).unwrap();
    let root_id = compiled.root_element_id();
    let root_term = compiled.get_term(root_id).unwrap();
    // Unwrap root element's complex type sequence and inspect its first member.
    if let dfdl_hir::ir::TermKind::Element(e) = &root_term.kind {
        if let dfdl_hir::ir::CompiledType::Complex(seq_id) = e.type_ir {
            if let dfdl_hir::ir::TermKind::Sequence(seq) = &compiled.get_term(seq_id).unwrap().kind
            {
                let first_id = seq.members.first().copied().unwrap();
                let first = compiled.get_term(first_id).unwrap();
                // Assert the lowered hidden group sequence member is marked hidden.
                assert!(
                    first.properties.is_hidden,
                    "long-form hiddenGroupRef sequence must produce a hidden group member"
                );
            }
        }
    }

    // Element-form `<dfdl:property name="hiddenGroupRef">hg</dfdl:property>` inside `<dfdl:sequence>`.
    let long_form_prop_tag = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="skip" type="xs:string" dfdl:length="2" dfdl:outputValueCalc="{ 'ab' }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="">
                    <xs:sequence>
                        <xs:annotation>
                            <xs:appinfo source="http://www.ogf.org/dfdl/">
                                <dfdl:sequence>
                                    <dfdl:property name="hiddenGroupRef">hg</dfdl:property>
                                </dfdl:sequence>
                            </xs:appinfo>
                        </xs:annotation>
                    </xs:sequence>
                    <xs:element name="val" type="xs:string" dfdl:length="3"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert `<dfdl:property name="hiddenGroupRef">` compiles cleanly.
    let prop_res = compiler.compile_str(long_form_prop_tag);
    assert!(
        prop_res.is_ok(),
        "<dfdl:property name='hiddenGroupRef'> long form should compile: {:?}",
        prop_res.err()
    );

    // Long-form `hiddenGroupRef` sequence with an illegal `<xs:element name="bad">` child.
    let long_form_with_children = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="skip" type="xs:string" dfdl:length="2" dfdl:outputValueCalc="{ 'ab' }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="">
                    <xs:sequence>
                        <xs:annotation>
                            <xs:appinfo source="http://www.ogf.org/dfdl/">
                                <dfdl:sequence hiddenGroupRef="hg"/>
                            </xs:appinfo>
                        </xs:annotation>
                        <xs:element name="bad" type="xs:string" dfdl:length="2"/>
                    </xs:sequence>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert children remain forbidden even when `hiddenGroupRef` uses long form.
    let err = compiler.compile_str(long_form_with_children).unwrap_err();
    assert!(
        alloc::format!("{}", err).contains("cannot have children"),
        "unexpected error: {}",
        err
    );

    // P0-10: Custom prefix `d:` mapped to official DFDL URI must be recognized identically to `dfdl:`.
    let custom_prefix_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:d="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <d:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
            </xs:appinfo>
        </xs:annotation>
        <xs:element name="root" type="xs:string" d:length="4"/>
    </xs:schema>"#;
    // Verify HIR root element receives `length = 4` and `Representation::Text` from `d:`.
    let compiled_custom = compiler.compile_hir_str(custom_prefix_xml).unwrap();
    let custom_root = compiled_custom
        .get_term(compiled_custom.root_element_id())
        .unwrap();
    assert_eq!(custom_root.properties.length, Some(4));
    assert_eq!(
        custom_root.properties.representation,
        dfdl_sir::types::Representation::Text
    );
}

/// Verifies `<dfdl:group>` annotation placement, `dfdl:ref` overlap detection
/// across references and targets, and `dfdl:choiceBranchKey` placement rules.
///
/// Covers five checks:
/// 1. `<dfdl:group initiator="[" terminator="]"/>` is valid on `<xs:group ref="...">`.
/// 2. `<dfdl:group>` on `<xs:element>` is rejected as invalid annotation placement.
/// 3. Defining `dfdl:ref` on both `<xs:element ref="item"/>` and the target
///    global `<xs:element name="item"/>` is rejected as an overlapping `ref` conflict.
/// 4. Defining `dfdl:ref` on both `<xs:group ref="g"/>` and the target `<xs:group>`'s
///    model group `<xs:sequence>` is rejected as an overlapping `ref` conflict.
/// 5. Placing `dfdl:choiceBranchKey` on a `<xs:choice>` that is the direct model
///    group of a global `<xs:group>` (rather than a branch inside a choice) is rejected.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (DFDL Annotation Placement)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`<dfdl:group>` Annotation and `dfdl:ref`)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Combination and `dfdl:ref` Overlap Rules)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey` Placement)
#[test]
fn test_p1_group_annotation_and_ref_overlap_and_choice_branch_key() {
    let compiler = SchemaCompiler::compat();

    // P1-10: `<dfdl:group>` allowed on `<xs:group ref="...">`.
    let group_ann_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:group name="pair">
            <xs:sequence>
                <xs:element name="x" type="xs:string"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType><xs:sequence>
                <xs:group ref="pair">
                    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                        <dfdl:group initiator="[" terminator="]"/>
                    </xs:appinfo></xs:annotation>
                </xs:group>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert HIR compilation succeeds and produces a complex root element.
    let compiled = compiler.compile_hir_str(group_ann_ok).unwrap();
    assert!(matches!(
        &compiled.get_term(compiled.root_element_id()).unwrap().kind,
        dfdl_hir::ir::TermKind::Element(e)
            if matches!(e.type_ir, dfdl_hir::ir::CompiledType::Complex(_))
    ));

    // P1-10: `<dfdl:group>` rejected when placed on `<xs:element>`.
    let group_on_elem = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:group initiator="["/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    // Assert compiler rejects `<dfdl:group>` annotation on an element.
    assert!(compiler.compile_str(group_on_elem).is_err());

    // P1-11: `dfdl:ref` overlap between `<xs:element ref="item" dfdl:ref="f2"/>` and target `<xs:element name="item" dfdl:ref="f1"/>`.
    let elem_ref_overlap = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineFormat name="f1"><dfdl:format initiator="["/></dfdl:defineFormat>
            <dfdl:defineFormat name="f2"><dfdl:format initiator="("/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element ref="item" dfdl:ref="f2"/>
        </xs:sequence></xs:complexType></xs:element>
        <xs:element name="item" type="xs:string" dfdl:ref="f1"/>
    </xs:schema>"#;
    // Assert compiler rejects overlapping `dfdl:ref` across element ref and declaration.
    assert!(compiler.compile_str(elem_ref_overlap).is_err());

    // P1-11: `dfdl:ref` overlap between `<xs:group ref="g" dfdl:ref="f2"/>` and `<xs:sequence dfdl:ref="f1">`.
    let group_ref_overlap = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineFormat name="f1"><dfdl:format separator=","/></dfdl:defineFormat>
            <dfdl:defineFormat name="f2"><dfdl:format separator=";"/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:group name="g"><xs:sequence dfdl:ref="f1">
            <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:group>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:group ref="g" dfdl:ref="f2"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // Assert compiler rejects overlapping `dfdl:ref` across group ref and its sequence.
    assert!(compiler.compile_str(group_ref_overlap).is_err());

    // P1-11: `choiceBranchKey` forbidden on `<xs:choice>` child of a global `<xs:group>`.
    let choice_branch_key_in_group = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:group name="cg"><xs:choice dfdl:choiceBranchKey="k">
            <xs:element name="a" type="xs:string"/>
        </xs:choice></xs:group>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:group ref="cg"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // Assert compiler rejects `choiceBranchKey` directly on the group's choice model group.
    assert!(compiler.compile_str(choice_branch_key_in_group).is_err());
}

/// Verifies cross-schema simpleType prefix scoping, optional `[0..1]`
/// `occursCountKind` validation, and terminator/escapeCharacter conflict detection.
///
/// Covers three compiler behaviors:
/// 1. **SimpleType base QName scoping across imports**: `main_schema` (`b:MidStr`)
///    imports `mid_schema` (`nsA:BaseStr`), which imports `base_schema` (`BaseStr`);
///    each schema uses distinct prefixes, verifying `simpleType.effective_props`
///    preserves the declaring schema's namespace bindings.
/// 2. **Optional `[0..1]` `occursCountKind` rules**: Rejects `fixed`, `expression`,
///    and unknown values like `bogusKind` on optional elements (`minOccurs="0" maxOccurs="1"`).
/// 3. **Terminator vs `escapeCharacter` collision**: Rejects `dfdl:terminator="!"`
///    when the active `dfdl:escapeScheme` uses `escapeCharacter="!"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Type Restriction Chains Across Imports)
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (QName Resolution and Lexical Namespace Scoping)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Character vs Delimiter Conflict Rules)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind` for Optional Elements)
#[test]
fn test_p1_simpletype_prefix_scoping_and_occurs_count_kind_and_escape_conflict() {
    let compiler = SchemaCompiler::compat();

    // P1-12: Multi-hop imported `simpleType` chain (`main -> b.xsd -> a.xsd`) with distinct prefixes.
    let base_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="urn:nsA">
        <xs:simpleType name="BaseStr">
            <xs:restriction base="xs:string"/>
        </xs:simpleType>
    </xs:schema>"#;
    let mid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:nsA="urn:nsA"
        targetNamespace="urn:nsB">
        <xs:import namespace="urn:nsA" schemaLocation="a.xsd"/>
        <xs:simpleType name="MidStr">
            <xs:restriction base="nsA:BaseStr">
                <xs:minLength value="2"/>
            </xs:restriction>
        </xs:simpleType>
    </xs:schema>"#;
    let main_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:b="urn:nsB"
        targetNamespace="urn:main">
        <xs:import namespace="urn:nsB" schemaLocation="b.xsd"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="b:MidStr" dfdl:length="4"/>
    </xs:schema>"#;
    // Act: resolve `a.xsd` and `b.xsd` via in-memory resolver during compilation.
    let mut resolver = |loc: &str| -> Option<String> {
        match loc {
            "a.xsd" => Some(String::from(base_schema)),
            "b.xsd" => Some(String::from(mid_schema)),
            _ => None,
        }
    };
    // Assert: transitive restriction chain resolves across all three namespaces.
    assert!(compiler
        .compile_str_with_resolver(main_schema, &mut resolver)
        .is_ok());

    // P1-13: Optional `(0..1)` element rejects `occursCountKind="fixed"`, `"expression"`, and unknown values.
    // Iterate over each disallowed or invalid `occursCountKind` attribute variant.
    for ock_attr in [
        r#"dfdl:occursCountKind="fixed""#,
        r#"dfdl:occursCountKind="expression""#,
        r#"dfdl:occursCountKind="bogusKind""#,
    ] {
        // Construct a minimal schema with an optional element (`0..1`) using `ock_attr`.
        let opt_xml = alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
                </xs:appinfo></xs:annotation>
                <xs:element name="root"><xs:complexType><xs:sequence>
                    <xs:element name="opt" type="xs:string" minOccurs="0" maxOccurs="1" {ock_attr}/>
                </xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#
        );
        // Assert: each invalid `occursCountKind` variant triggers an SDE.
        assert!(
            compiler.compile_str(&opt_xml).is_err(),
            "expected err for {ock_attr}"
        );
    }

    // P1-14: Element `terminator="!"` conflicts with `escapeCharacter="!"` in active escape scheme.
    let term_escape_conflict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineEscapeScheme name="es"><dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="!" escapeEscapeCharacter="!!"/></dfdl:defineEscapeScheme>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string" dfdl:terminator="!" dfdl:escapeSchemeRef="es"/>
    </xs:schema>"#;
    // Assert compiler rejects ambiguous delimiter/escapeCharacter overlap.
    assert!(compiler.compile_str(term_escape_conflict).is_err());
}

/// Verifies XSD 1.0 subset exclusions, `import`/`include` targetNamespace rules,
/// variable annotation placement/merging, and multi-level `prefixLengthType`
/// annotation validation.
///
/// Covers four major compliance areas:
/// 1. **XSD 1.0 subset exclusions**: Rejects `<xs:complexType mixed="true">`,
///    `<xs:attribute>`, `<xs:list>`, and `<xs:all>`.
/// 2. **`xs:include` / `xs:import` targetNamespace integrity**: `<xs:include>`
///    rejects schemas with a different `targetNamespace`, and `<xs:import>` rejects
///    chameleon/no-namespace schemas when `namespace="urn:other"` is declared.
/// 3. **DFDL variable placement & QName merge**: Rejects duplicate
///    `<dfdl:defineVariable>` names in the same namespace, `<dfdl:defineVariable>`
///    on an element, and `<dfdl:newVariableInstance>` on `<xs:schema>`; verifies
///    `XsdSchema::merge` retains two variables with identical `local_name` (`v`)
///    in different namespaces (`urn:one` vs `urn:two`).
/// 4. **Multi-level `prefixLengthType` chain**: Allows `LenSub -> LenBase -> xs:unsignedShort`,
///    while rejecting `<dfdl:assert>` placed on `LenBase` when used as a `prefixLengthType`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (DFDL XSD 1.0 Subset Exclusions and `include`/`import`)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:defineVariable` Placement and Uniqueness)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (`dfdl:newVariableInstance` Placement)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:prefixLengthType` Restrictions)
#[test]
fn test_p1_xsd_subset_import_include_variables_and_prefix_length() {
    let compiler = SchemaCompiler::compat();

    // P1-15: XSD 1.0 subset exclusions (`mixed="true"`, `xs:attribute`, `xs:list`, `xs:all`).
    let xsd_exclusions = [
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:element name="root"><xs:complexType mixed="true"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:element name="root"><xs:complexType><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence><xs:attribute name="x" type="xs:string"/></xs:complexType></xs:element>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:simpleType name="lst"><xs:list itemType="xs:string"/></xs:simpleType>
            <xs:element name="root" type="lst"/>
        </xs:schema>"#,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:element name="root"><xs:complexType><xs:all><xs:element name="a" type="xs:string"/></xs:all></xs:complexType></xs:element>
        </xs:schema>"#,
    ];
    // Assert: every excluded XSD feature returns a compile-time SDE.
    for bad in xsd_exclusions {
        assert!(compiler.compile_str(bad).is_err());
    }

    // P1-15: `<xs:include>` into `urn:main` from `urn:other` must fail TNS check.
    // Arrange a target schema whose `targetNamespace` (`urn:other`) differs from `urn:main`.
    let other_ns_doc =
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other"/>"#;
    let bad_include = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:main">
        <xs:include schemaLocation="other.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Act & Assert: `xs:include` requires identical or no-namespace target; mismatch must fail.
    let mut res_other = |loc: &str| -> Option<String> {
        if loc == "other.xsd" {
            Some(String::from(other_ns_doc))
        } else {
            None
        }
    };
    assert!(compiler
        .compile_str_with_resolver(bad_include, &mut res_other)
        .is_err());

    // `<xs:import namespace="urn:other">` of a schema without `targetNamespace` must fail.
    let no_ns_doc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    let bad_import = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:main">
        <xs:import namespace="urn:other" schemaLocation="no_ns.xsd"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Act & Assert: `xs:import` must verify the imported document's `targetNamespace` matches `namespace`.
    let mut res_no_ns = |loc: &str| -> Option<String> {
        if loc == "no_ns.xsd" {
            Some(String::from(no_ns_doc))
        } else {
            None
        }
    };
    assert!(compiler
        .compile_str_with_resolver(bad_import, &mut res_no_ns)
        .is_err());

    // P1-16: Variable placement & duplicate `defineVariable` checks.
    // Case A: Duplicate `dfdl:defineVariable name="v"` in the same schema namespace.
    let dup_var = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineVariable name="v" type="xs:int"/>
            <dfdl:defineVariable name="v" type="xs:int"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert duplicate variable definition fails compilation.
    assert!(compiler.compile_str(dup_var).is_err());

    // Case B: `<dfdl:defineVariable>` illegally placed on an `<xs:element>` annotation.
    let def_var_on_elem = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineVariable name="v" type="xs:int"/>
            </xs:appinfo></xs:annotation>
        </xs:element>
    </xs:schema>"#;
    // Assert `defineVariable` is rejected outside `<xs:schema>` top-level annotation.
    assert!(compiler.compile_str(def_var_on_elem).is_err());

    // Case C: `<dfdl:newVariableInstance>` illegally placed at top-level `<xs:schema>` scope.
    let nvi_on_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
            <dfdl:defineVariable name="v" type="xs:int"/>
            <dfdl:newVariableInstance ref="v"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Assert `newVariableInstance` is rejected at schema top level (valid only on sequence/choice/group/element).
    assert!(compiler.compile_str(nvi_on_schema).is_err());

    // P1-16: Cross-namespace variables with identical `local_name` (`v`) must both survive `XsdSchema::merge`.
    // Arrange two `XsdSchema` ASTs, each defining `v` in a distinct namespace (`urn:one` vs `urn:two`).
    let mut s1 = crate::xsd_ast::XsdSchema::default();
    let mut s2 = crate::xsd_ast::XsdSchema::default();
    s1.push_defined_variable(crate::xsd_ast::DfdlVariableDef {
        name: dfdl_core::types::QName::with_namespace("urn:one", "v", None),
        var_type: DfdlSimpleType::Int,
        default_value: Some(String::from("1")),
        direction: dfdl_core::expr::variables::VariableDirection::Both,
        external: false,
        namespaces: Vec::new(),
    });
    s2.push_defined_variable(crate::xsd_ast::DfdlVariableDef {
        name: dfdl_core::types::QName::with_namespace("urn:two", "v", None),
        var_type: DfdlSimpleType::String,
        default_value: Some(String::from("two")),
        direction: dfdl_core::expr::variables::VariableDirection::Both,
        external: false,
        namespaces: Vec::new(),
    });
    // Act & Assert: merging `s2` into `s1` succeeds and keeps both distinct QNames.
    s1.merge(s2).unwrap();
    assert_eq!(s1.defined_variables.len(), 2);

    // P1-17: Multi-level `prefixLengthType` chain (`LenSub -> LenBase`) succeeds when valid...
    let plt_chain_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:plt"
        targetNamespace="urn:plt">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary" alignment="1" lengthUnits="bytes" encoding="US-ASCII"/>
        </xs:appinfo></xs:annotation>
        <xs:simpleType name="LenBase" dfdl:lengthKind="explicit" dfdl:length="2">
            <xs:restriction base="xs:unsignedShort"/>
        </xs:simpleType>
        <xs:simpleType name="LenSub">
            <xs:restriction base="tns:LenBase"/>
        </xs:simpleType>
        <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:LenSub"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(plt_chain_ok).is_ok());

    // ...and fails when `LenBase` carries a forbidden `<dfdl:assert>` statement annotation.
    let plt_chain_assert_err = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="urn:plt"
        targetNamespace="urn:plt">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary" alignment="1" lengthUnits="bytes" encoding="US-ASCII"/>
        </xs:appinfo></xs:annotation>
        <xs:simpleType name="LenBase" dfdl:lengthKind="explicit" dfdl:length="2">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:assert test="{ . gt 0 }"/>
            </xs:appinfo></xs:annotation>
            <xs:restriction base="xs:unsignedShort"/>
        </xs:simpleType>
        <xs:simpleType name="LenSub">
            <xs:restriction base="tns:LenBase"/>
        </xs:simpleType>
        <xs:element name="root" type="xs:string" dfdl:representation="text" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="tns:LenSub"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(plt_chain_assert_err).is_err());
}

/// Verifies HIR lexical namespace provenance preservation when an imported
/// `<dfdl:defineFormat>` defines an expression using a prefix that collides
/// with a different namespace binding in the importing schema.
///
/// `fmtlib.dfdl.xsd` binds `xmlns:p="urn:ns1"` on `<xs:schema>` and overrides
/// `xmlns:p="urn:fmtlib"` locally on `<dfdl:format length="{ $p:v }"/>`, while
/// `main_xsd` binds `xmlns:p="urn:other_ns"`. After lowering to HIR,
/// `root.properties.binding_namespaces("length")` must still map `"p"` to
/// `"urn:fmtlib"` rather than leaking either `urn:ns1` or `urn:other_ns`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Lexical Namespace Scope of QNames in Expressions)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:defineFormat` Property Provenance)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Format Reference Scoping Rules)
#[test]
fn test_hir03_imported_define_format_prefix_collision_preserves_provenance() {
    // Imported schema overrides `p -> urn:fmtlib` on `<dfdl:format>` inside `LenFmt`.
    let imported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:p="urn:ns1"
        targetNamespace="urn:fmtlib">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:int" defaultValue="4"/>
            <dfdl:defineFormat name="LenFmt">
                <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"
                             xmlns:p="urn:fmtlib" length="{ $p:v }"/>
            </dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
    </xs:schema>"#;

    let main_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:f="urn:fmtlib"
        xmlns:p="urn:other_ns"
        targetNamespace="urn:main"
        elementFormDefault="qualified">
        <xs:import namespace="urn:fmtlib" schemaLocation="fmtlib.dfdl.xsd"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" alignment="1"
                         alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         lengthUnits="bytes"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string" dfdl:ref="f:LenFmt"/>
    </xs:schema>"#;

    // Resolve `fmtlib.dfdl.xsd`, compile to HIR, and verify `binding_namespaces("length")`
    // preserves `("p", "urn:fmtlib")` despite `main_xsd` binding `p -> urn:other_ns`.
    let resolver = |loc: &str| {
        if loc.ends_with("fmtlib.dfdl.xsd") {
            Some(String::from(imported_xsd))
        } else {
            None
        }
    };
    // Act: compile to HIR with explicit root element `"root"`.
    let compiled = SchemaCompiler::compat().compile_hir_str_with_resolver_and_root(
        main_xsd,
        resolver,
        Some("root"),
    );
    assert!(
        compiled.is_ok(),
        "imported defineFormat prefix collision compile failed: {:?}",
        compiled.err()
    );
    // Inspect the HIR root element's resolved `"length"` property namespace bindings.
    if let Ok(schema) = compiled {
        if let Some(root) = schema.root_term() {
            let len_ns = root.properties.binding_namespaces("length");
            // Assert lexical binding `p -> urn:fmtlib` survived format expansion.
            assert!(
                len_ns.iter().any(|(pfx, uri)| pfx == "p" && uri == "urn:fmtlib"),
                "expected preserved lexical namespace p->urn:fmtlib on length binding, got {len_ns:?}"
            );
        } else {
            // Unreachable when compile succeeded; keeps failure message explicit if root is missing.
            assert!(schema.root_term().is_some());
        }
    }
}

/// End-to-end SIR compilation and `ParserEngine` runtime test verifying that an
/// imported `defineFormat` expression (`length="{ $p:v }"`) evaluates `$p:v`
/// against the imported schema's lexical namespace (`urn:fmtlib`, value `3`),
/// rather than the importing schema's colliding prefix (`urn:other_ns`) or
/// local `$v` (`7`).
///
/// Checks both SIR expression-plan metadata (`expr_entry(len_eid).ns_env.is_some()`)
/// and runtime parsing of the 3-byte input `b"abc"` (which would fail or overread
/// if resolved to `7`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespace Resolution of Variable QNames)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:defineFormat` Lexical Scoping)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Namespaced `dfdl:defineVariable` Isolation)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Runtime Variable Evaluation)
#[test]
fn test_sir03_imported_define_format_prefix_collision_runtime_parse() {
    // Imported schema defines `urn:fmtlib#v = 3` and `LenFmt` with `length="{ $p:v }"`.
    let imported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:p="urn:fmtlib"
        targetNamespace="urn:fmtlib">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:int" defaultValue="3"/>
            <dfdl:defineFormat name="LenFmt">
                <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit"
                             xmlns:p="urn:fmtlib" length="{ $p:v }"/>
            </dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
    </xs:schema>"#;

    let main_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:f="urn:fmtlib"
        xmlns:p="urn:other_ns"
        targetNamespace="urn:main"
        elementFormDefault="qualified">
        <xs:import namespace="urn:fmtlib" schemaLocation="fmtlib.dfdl.xsd"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:int" defaultValue="7"/>
            <dfdl:format representation="text" encoding="US-ASCII" alignment="1"
                         alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         lengthUnits="bytes" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="root" type="xs:string" dfdl:ref="f:LenFmt"/>
    </xs:schema>"#;

    // Compile full SIR schema with resolver and verify expression entry retains `ns_env`.
    let resolver = |loc: &str| {
        if loc.ends_with("fmtlib.dfdl.xsd") {
            Some(String::from(imported_xsd))
        } else {
            None
        }
    };
    // Act (compile): lower to runtime SIR with explicit root `"root"`.
    let compiled = SchemaCompiler::compat().compile_str_with_resolver_and_root(
        main_xsd,
        resolver,
        Some("root"),
    );
    assert!(compiled.is_ok(), "compile failed: {:?}", compiled.err());
    if let Ok(schema) = compiled {
        // Verify SIR expression plan for root contains a compiled length expression with `ns_env`.
        let ep_opt = schema.expr_plan(schema.root_element_id());
        assert!(ep_opt.is_some());
        if let Some(ep) = ep_opt {
            assert!(ep.length_expr.is_some());
            if let Some(len_eid) = ep.length_expr {
                let entry = schema.expr_entry(len_eid);
                assert!(entry.is_some());
                // `ns_env` must be populated so runtime variable lookup uses `urn:fmtlib`.
                assert!(entry.and_then(|e| e.ns_env.as_ref()).is_some());
            }
        }
        // Act (parse): parse 3 ASCII bytes `"abc"` using `ParserEngine` to confirm `$p:v` evaluates to 3.
        let src = dfdl_core::io::SliceByteSource::new(b"abc");
        let mut reader = dfdl_core::io::BitReader::new(
            src,
            dfdl_core::io::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::ByteOrder::BigEndian,
        );
        let mut parser = dfdl_parser::ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document();
        assert!(doc.is_ok(), "parse failed: {:?}", doc.err());
        if let Ok(doc) = doc {
            // Extract parsed root string value from the infoset document.
            let parsed_str = doc.root.as_ref().and_then(|r| match r.state {
                dfdl_core::infoset::ElementState::Value(dfdl_core::infoset::DfdlValue::String(
                    ref s,
                )) => Some(s.as_str()),
                _ => None,
            });
            // Assert parsed root value equals `"abc"` (3 bytes), not 7 bytes.
            assert_eq!(
                parsed_str,
                Some("abc"),
                "imported $p:v (=3) must be evaluated in fmtlib's lexical namespace, not main's $p:v (=7)"
            );
        }
    }
}

/// Verifies that static path validation on shared `<xs:group>` definitions is
/// order-independent (permutation invariant) across all expansion sites.
///
/// When a single named `<xs:group>` is referenced in multiple contexts, lowering
/// must validate expressions against every call site rather than memoizing the
/// first context seen:
/// 1. **Past-root navigation (`{ ../../x }`)**: `SharedG` is valid inside
///    `deep/SharedG` (2 levels down) but navigates past the root inside
///    `root/SharedG` (1 level down). Must fail regardless of whether the
///    shallow or deep reference appears first in the schema.
/// 2. **Ambiguous scalar vs array path (`{ ../item }`)**: `CountG` sees a
///    scalar sibling `item` in `scalarWrap` and an unbounded array `item` in
///    `arrayWrap`. Must fail with an ambiguity SDE in both declaration orders.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Shared Model Group Definitions)
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (Relative Path Resolution Per Group Expansion Context)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Static Path Validation: Past-Root & Array Ambiguity)
#[test]
fn test_sir04_shared_group_multi_context_permutation_invariance() {
    // 1. Past-root navigation present only in the shallow context must fail in BOTH orders.
    // Helper closure builds the schema with either shallow-first or deep-first reference order.
    let make_past_root_xsd = |shallow_first: bool| -> String {
        // Arrange the two group reference sites in the requested order.
        let body = if shallow_first {
            // Shallow reference directly under `root` precedes nested `deep` reference.
            r#"
            <xs:group ref="tns:SharedG"/>
            <xs:element name="deep">
                <xs:complexType><xs:sequence><xs:group ref="tns:SharedG"/></xs:sequence></xs:complexType>
            </xs:element>"#
        } else {
            // Nested `deep` reference (valid `{ ../../x }`) precedes shallow reference (past-root).
            r#"
            <xs:element name="deep">
                <xs:complexType><xs:sequence><xs:group ref="tns:SharedG"/></xs:sequence></xs:complexType>
            </xs:element>
            <xs:group ref="tns:SharedG"/>"#
        };
        // Interpolate the ordered reference sites into a complete binary schema with `SharedG`.
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                xmlns:tns="urn:sir04"
                targetNamespace="urn:sir04">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                                 alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                                 lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"/>
                </xs:appinfo></xs:annotation>
                <xs:group name="SharedG">
                    <xs:sequence>
                        <xs:element name="probe" type="xs:int" dfdl:inputValueCalc="{{ ../../x }}"/>
                    </xs:sequence>
                </xs:group>
                <xs:element name="root">
                    <xs:complexType><xs:sequence>
                        <xs:element name="x" type="xs:int"/>
                        {body}
                    </xs:sequence></xs:complexType>
                </xs:element>
            </xs:schema>"#
        )
    };

    // Assert both `shallow_first = true` and `shallow_first = false` fail compilation.
    for shallow_first in [true, false] {
        let res = SchemaCompiler::compat()
            .compile_str_with_root(&make_past_root_xsd(shallow_first), Some("root"));
        assert!(
            res.is_err(),
            "shallow_first={shallow_first}: past-root path in one shared group context must be rejected regardless of order"
        );
    }

    // 2. Ambiguous scalar vs array sibling (`item`) across shared group contexts must fail in BOTH orders.
    // Helper closure builds the schema with either `scalarWrap` first or `arrayWrap` first.
    let make_query_xsd = |scalar_first: bool| -> String {
        // Arrange the scalar-sibling and array-sibling wrapper elements in the requested order.
        let order = if scalar_first {
            // Scalar `item` wrapper appears before unbounded array `item` wrapper.
            r#"
            <xs:element name="scalarWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>
            <xs:element name="arrayWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="parsed"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>"#
        } else {
            // Unbounded array `item` wrapper appears before scalar `item` wrapper.
            r#"
            <xs:element name="arrayWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int" minOccurs="0" maxOccurs="unbounded" dfdl:occursCountKind="parsed"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>
            <xs:element name="scalarWrap">
                <xs:complexType><xs:sequence>
                    <xs:element name="item" type="xs:int"/>
                    <xs:group ref="tns:CountG"/>
                </xs:sequence></xs:complexType>
            </xs:element>"#
        };
        // Interpolate the ordered wrapper elements into a schema sharing `CountG`.
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                xmlns:tns="urn:sir04q"
                targetNamespace="urn:sir04q">
                <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:format representation="binary" byteOrder="bigEndian" binaryNumberRep="binary"
                                 alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                                 lengthUnits="bytes" lengthKind="implicit" encoding="US-ASCII"/>
                </xs:appinfo></xs:annotation>
                <xs:group name="CountG">
                    <xs:sequence>
                        <xs:element name="v" type="xs:int" dfdl:inputValueCalc="{{ ../item }}"/>
                    </xs:sequence>
                </xs:group>
                <xs:element name="root">
                    <xs:complexType><xs:sequence>{order}</xs:sequence></xs:complexType>
                </xs:element>
            </xs:schema>"#
        )
    };

    // Assert both `scalar_first = true` and `scalar_first = false` fail with an `"ambiguous"` SDE.
    for scalar_first in [true, false] {
        // Act: compile schema with `"root"` as entry point.
        let res = SchemaCompiler::compat()
            .compile_str_with_root(&make_query_xsd(scalar_first), Some("root"));
        assert!(
            res.is_err(),
            "scalar_first={scalar_first}: ambiguous array vs scalar step in shared group must fail in BOTH orders"
        );
        // Inspect diagnostic text to ensure failure is specifically due to step ambiguity.
        if let Err(err) = res {
            let msg = alloc::format!("{err}");
            assert!(
                msg.contains("ambiguous"),
                "scalar_first={scalar_first}: expected ambiguity SDE, got {msg}"
            );
        }
    }
}

/// Verifies typed encoding compatibility checks for sequence delimiter scanning:
/// EBCDIC aliases (`IBM037` and `CP037`) match canonically, whereas distinct
/// single-byte encodings (`CP1252` and `ISO-8859-1`) are rejected.
#[test]
fn test_sequence_delimiter_encoding_compatibility() {
    let compiler = SchemaCompiler::compat();

    // Canonical EBCDIC aliases `IBM037` and `CP037` share the same encoding.
    let ebcdic_alias_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="IBM037" lengthKind="delimited"/>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:encoding="CP037">
                    <xs:element name="a" type="xs:string" dfdl:encoding="IBM037"/>
                    <xs:element name="b" type="xs:string" dfdl:encoding="IBM037"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(ebcdic_alias_ok).is_ok());

    // Distinct 8-bit encodings (`CP1252` vs `ISO-8859-1`) must not silently match.
    let cp1252_vs_latin1_err = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="ISO-8859-1" lengthKind="delimited"/>
        <xs:element name="root" dfdl:lengthKind="implicit">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:encoding="ISO-8859-1">
                    <xs:element name="a" type="xs:string" dfdl:encoding="CP1252"/>
                    <xs:element name="b" type="xs:string" dfdl:encoding="ISO-8859-1"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let err = compiler.compile_str(cp1252_vs_latin1_err).unwrap_err();
    assert!(
        alloc::format!("{err}").contains("encoding of separator does not match element encoding"),
        "unexpected error: {err}"
    );
}

/// Regression tests covering all `AUD-018` schema annotation, property validation,
/// and imported `defineVariable` namespace-scope fixes.
#[test]
#[allow(clippy::expect_used)]
fn test_aud018_schema_validation_and_variable_namespaces() {
    let compiler = SchemaCompiler::compat();

    // 1. Invalid XSD attribute (`minOccurs`) on `<dfdl:format>` must fail with SDE.
    let bad_fmt_attr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format minOccurs="5" byteOrder="bigEndian"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    assert_eq!(
        compiler.compile_str(bad_fmt_attr).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 2. Nested `<dfdl:defineFormat>` must fail with SDE.
    let nested_df = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineFormat name="outer">
                <dfdl:defineFormat name="inner"><dfdl:format byteOrder="bigEndian"/></dfdl:defineFormat>
                <dfdl:format byteOrder="bigEndian"/>
            </dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    assert_eq!(
        compiler.compile_str(nested_df).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 3. Local `xmlns:p` on `<dfdl:defineFormat>` / `<dfdl:format>` resolves `ref` QName.
    let local_ns_df = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            targetNamespace="urn:fmt">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineFormat name="base">
                <dfdl:format representation="binary" byteOrder="bigEndian" lengthKind="implicit" lengthUnits="bytes"/>
            </dfdl:defineFormat>
            <dfdl:defineFormat name="derived" xmlns:p="urn:fmt">
                <dfdl:format ref="p:base"/>
            </dfdl:defineFormat>
            <dfdl:format ref="f:derived" xmlns:f="urn:fmt"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:unsignedByte"/>
    </xs:schema>"#;
    let res_local = compiler.compile_str(local_ns_df);
    assert!(
        res_local.is_ok(),
        "local_ns_df failed: {:?}",
        res_local.err()
    );

    // 4. `<dfdl:setVariable>` / `<dfdl:newVariableInstance>` on `xs:complexType` must fail with SDE.
    let setvar_ct = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v" type="xs:int" defaultValue="0"/>
            <dfdl:format representation="text" lengthKind="delimited"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r"><xs:complexType>
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:setVariable ref="v" value="{ 1 }"/>
            </xs:appinfo></xs:annotation>
            <xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>
        </xs:complexType></xs:element>
    </xs:schema>"#;
    assert_eq!(
        compiler.compile_str(setvar_ct).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 5. Bare `<dfdl:assert>` directly under `<xs:sequence>` (without annotation/appinfo) must fail with SDE.
    let bare_seq = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" lengthKind="delimited"/>
        <xs:element name="r"><xs:complexType><xs:sequence>
            <dfdl:assert test="{ fn:true() }"/>
            <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_eq!(
        compiler.compile_str(bare_seq).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 6. LSBF with omitted `byteOrder` defaults effective byteOrder to `LittleEndian` (DFDL §11.3)
    //    on non-binary-simple components (e.g. text/complex), while binary simple elements still
    //    enforce mandatory explicit `byteOrder`.
    let lsbf_omitted_bo = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" encoding="US-ASCII" bitOrder="leastSignificantBitFirst" alignment="1" alignmentUnits="bytes" lengthKind="explicit" lengthUnits="characters"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string" dfdl:length="1"/>
    </xs:schema>"#;
    let lsbf_sch = compiler.compile_str(lsbf_omitted_bo).expect("compile lsbf");
    let root_term = lsbf_sch
        .semantic_term(lsbf_sch.root_element_id())
        .expect("root term");
    assert_eq!(
        root_term.framing.byte_order,
        dfdl_core::io::ByteOrder::LittleEndian
    );
    let lsbf_bin_omitted_bo = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" bitOrder="leastSignificantBitFirst" alignment="1" alignmentUnits="bits" lengthKind="explicit" lengthUnits="bits"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:unsignedByte" dfdl:length="8"/>
    </xs:schema>"#;
    assert_eq!(
        compiler.compile_str(lsbf_bin_omitted_bo).unwrap_err().kind,
        DFDLErrorKind::SchemaDefinition
    );

    // 7. Namespaced `dfdl:defineVariable` default expression in an imported schema resolves prefix.
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            xmlns:fn="http://www.w3.org/2005/xpath-functions"
            xmlns:imp="urn:imp"
            targetNamespace="urn:imp">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="seed" type="xs:int" defaultValue="21"/>
            <dfdl:defineVariable name="doubled" type="xs:int" defaultValue="{ $imp:seed + 21 }"/>
        </xs:appinfo></xs:annotation>
    </xs:schema>"#;
    let main_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
            xmlns:imp="urn:imp"
            targetNamespace="urn:main">
        <xs:import namespace="urn:imp" schemaLocation="imp.dfdl.xsd"/>
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" alignment="1" lengthKind="explicit" lengthUnits="bytes"/>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:int" dfdl:inputValueCalc="{ $imp:doubled }"/>
    </xs:schema>"#;
    let imp_sch = compiler
        .compile_str_with_resolver(main_xsd, |loc: &str| {
            (loc == "imp.dfdl.xsd").then(|| String::from(imported))
        })
        .expect("compile imported var default");
    let vmap = imp_sch.instantiate_variable_map();
    let idx = vmap
        .find_var_index_by_qname(&dfdl_core::types::QName::with_namespace(
            "urn:imp", "doubled", None,
        ))
        .expect("doubled var defined");
    assert_eq!(
        vmap.variables
            .get(idx)
            .and_then(|v| v.default_value.clone()),
        Some(dfdl_core::infoset::DfdlValue::Int(42))
    );
}

/// Verifies `AUD-03`: `max_schema_bytes` is enforced cumulatively across `<xs:include>` / `<xs:import>`.
#[test]
fn test_aud03_cumulative_max_schema_bytes_enforced_on_include() {
    let root_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:include schemaLocation="part.dfdl.xsd"/>
        <xs:element name="r" type="xs:int" dfdl:representation="binary"/>
    </xs:schema>"#;
    let part_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <!-- padding comment to push cumulative byte count past limit -->
    </xs:schema>"#;
    // Permit root alone, reject root + included document.
    let compiler = SchemaCompiler::compat().with_max_schema_bytes(root_xsd.len() + 10);
    let err = compiler
        .compile_str_with_resolver(root_xsd, |loc: &str| {
            (loc == "part.dfdl.xsd").then(|| String::from(part_xsd))
        })
        .unwrap_err();
    assert_eq!(
        err.kind,
        dfdl_core::error::DFDLErrorKind::ImplementationLimit
    );
}

/// Regression tests for Category B silent-fallback remediations (`SF-05`, `SF-06`, `SF-07`, `SF-13`).
#[test]
fn test_category_b_no_silent_validation_fallbacks() {
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::{ErrorClass, SdeKind};

    let compiler = SchemaCompiler::compat();

    // SF-05: invalid xs:pattern syntax fails at compile time with `SdeKind::InvalidRegex`.
    let bad_pat_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" lengthKind="delimited"/>
        <xs:element name="e">
            <xs:simpleType>
                <xs:restriction base="xs:string">
                    <xs:pattern value="[unclosed"/>
                </xs:restriction>
            </xs:simpleType>
        </xs:element>
    </xs:schema>"#;
    let err = compiler.compile_str(bad_pat_xsd).unwrap_err();
    assert_eq!(
        err.class(),
        ErrorClass::SchemaDefinition(SdeKind::InvalidRegex)
    );

    // SF-05: DisallowedConstruct (`(?=\d+)`) stays deferred to runtime facet validation.
    let lookahead_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" lengthKind="delimited"/>
        <xs:element name="e">
            <xs:simpleType>
                <xs:restriction base="xs:string">
                    <xs:pattern value="(?=\d+)abc"/>
                </xs:restriction>
            </xs:simpleType>
        </xs:element>
    </xs:schema>"#;
    assert!(compiler.compile_str(lookahead_xsd).is_ok());

    // SF-06: `try_for_builtin` rejects unknown built-in prefix types.
    let plt_err =
        dfdl_sir::common::PrefixLengthDescriptor::try_for_builtin("xs:bogus").unwrap_err();
    assert_eq!(
        plt_err.class(),
        ErrorClass::SchemaDefinition(SdeKind::InvalidPropertyValue)
    );

    // SF-06: invalid static encoding on a named `prefixLengthType` fails with SDE.
    let bad_plt_enc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" lengthUnits="bytes"/>
        <xs:simpleType name="pltEnc" dfdl:representation="text" dfdl:encoding="NO-SUCH-ENC" dfdl:lengthKind="explicit" dfdl:length="2">
            <xs:restriction base="xs:unsignedShort"/>
        </xs:simpleType>
        <xs:element name="elem" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="pltEnc"/>
    </xs:schema>"#;
    let enc_err = compiler.compile_str(bad_plt_enc).unwrap_err();
    assert_eq!(enc_err.kind, DFDLErrorKind::SchemaDefinition);

    // SF-07: `validate_expression_namespaces` propagates malformed expression syntax.
    let ns = alloc::vec![(
        String::from("dfdl"),
        String::from("http://www.ogf.org/dfdl/dfdl-1.0/")
    )];
    let syn_err = dfdl_core::expr::validate_expression_namespaces("{ 1 + }", &ns).unwrap_err();
    assert_eq!(syn_err.kind, DFDLErrorKind::SchemaDefinition);
    assert_eq!(
        syn_err.class(),
        ErrorClass::SchemaDefinition(SdeKind::ExpressionSyntax)
    );

    // SF-13: non-numeric `minLength` facet fails at compile time with `InvalidFacetRestriction`.
    let bad_facet_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" lengthKind="delimited"/>
        <xs:element name="e">
            <xs:simpleType>
                <xs:restriction base="xs:string">
                    <xs:minLength value="abc"/>
                </xs:restriction>
            </xs:simpleType>
        </xs:element>
    </xs:schema>"#;
    let facet_err = compiler.compile_str(bad_facet_xsd).unwrap_err();
    assert_eq!(
        facet_err.class(),
        ErrorClass::SchemaDefinition(SdeKind::InvalidFacetRestriction)
    );
}

/// Regression tests for Category D silent-fallback remediations (`SF-10`, `SF-11`, `SF-15`).
#[test]
fn test_category_d_fallible_encoding_oom_and_property_store() {
    use dfdl_core::encoding::{
        try_decode_text_bytes_with_offsets_and_utf16_width, try_encode_text_string, EncodingKind,
    };

    // SF-10: fallible encoding/decoding APIs round-trip cleanly across byte and UTF-16 codecs.
    let encoded = try_encode_text_string("hello", EncodingKind::Utf8).unwrap();
    assert_eq!(encoded, b"hello");
    let (decoded, offsets) =
        try_decode_text_bytes_with_offsets_and_utf16_width(&encoded, EncodingKind::Utf8, true)
            .unwrap();
    assert_eq!(decoded, "hello");
    assert_eq!(offsets, alloc::vec![0, 1, 2, 3, 4, 5]);
    // Fixed-width UTF-16BE preserves unpaired surrogates via PUA without erroring.
    let u16_fixed = try_decode_text_bytes_with_offsets_and_utf16_width(
        &[0xD8, 0x00],
        EncodingKind::Utf16Be,
        false,
    )
    .unwrap();
    assert_eq!(u16_fixed.1, alloc::vec![0, 2]);

    // SF-11: fallible union member addition, XML namespace snapshot, and millisecond truncation.
    let mut store = PropertyStore::new();
    store.try_add_union_member(PropertyStore::new()).unwrap();
    assert_eq!(store.union_members().len(), 1);
    let reader = dfdl_xml::XmlReader::new(r#"<root xmlns:p="urn:p"/>"#);
    let _ = reader.try_current_element_namespace_bindings().unwrap();
    assert_eq!(
        dfdl_core::infoset::iso_calendar::try_truncate_iso_datetime_to_millis(
            "2024-01-01T12:00:00.123456Z"
        )
        .unwrap(),
        "2024-01-01T12:00:00.123Z"
    );

    // SF-15: `set_property` enforces `max_bindings_limit` and propagates `ImplementationLimit`.
    let mut bounded = PropertyStore::new();
    bounded.meta_mut().max_bindings_limit = Some(1);
    bounded.set_property("encoding", "UTF-8").unwrap();
    let limit_err = bounded.set_property("byteOrder", "bigEndian").unwrap_err();
    assert_eq!(
        limit_err.kind,
        dfdl_core::error::DFDLErrorKind::ImplementationLimit
    );
}
