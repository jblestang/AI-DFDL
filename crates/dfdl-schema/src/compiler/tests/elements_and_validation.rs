//! Unit and integration tests for DFDL schema element compilation and validation.
//!
//! # Architecture Role
//!
//! This test module exercises `SchemaCompiler` end-to-end across XML parsing,
//! schema document inclusion/importing, QName resolution, property scoping,
//! HIR lowering, and Schema Definition Error (SDE) validation rules. It complements
//! the facet/chameleon and conformance test suites by focusing on:
//! - Escape-scheme definitions, QName resolution, and delimiter/separator conflicts.
//! - Occurrence counting (`dfdl:occursCountKind`, `dfdl:occursCount`, `dfdl:occursStopValue`).
//! - Hidden groups (`dfdl:hiddenGroupRef`), `dfdl:outputValueCalc`, and `dfdl:inputValueCalc`.
//! - Choice dispatch, range keys (`dfdlx:choiceBranchKeyRanges`), and UPA checks.
//! - Representation, `dfdl:lengthKind`, `dfdl:lengthUnits`, and `dfdl:prefixLengthType` rules.
//! - Variable annotations (`dfdl:defineVariable`, `dfdl:setVariable`, `dfdl:newVariableInstance`).
//! - Chameleon includes, scoped component diagnostics, warnings, and `LayerRegistry` isolation.
//!
//! # Key Invariants Verified
//!
//! - Invalid schema constructs fail deterministically with `DFDLErrorKind::SchemaDefinition`
//!   rather than silently falling back or panicking during lowering.
//! - Scoped component annotation errors are attached to their owning component and only
//!   surface when that component participates in compilation from the chosen root element.
//! - Explicit `SchemaCompiler` tunables (such as `UnqualifiedPathStepPolicy`,
//!   `allow_expression_result_coercion`, warning suppression, and `LayerRegistry`)
//!   override defaults cleanly without cross-test contamination.
//!
//! # Compilation Pipeline Context
//!
//! Each test drives one of the `SchemaCompiler` entry points:
//! - `compile_str` / `compile_str_with_root` / `compile_str_with_resolver`: full pipeline
//!   from XML reader tokenization through schema document collection, property scoping,
//!   HIR lowering, and schema/runtime-ready validation.
//! - `compile_hir_str` / `compile_hir_str_with_root`: lowers to `CompiledSchema` HIR so
//!   tests can directly inspect `TermKind`, `CompiledType`, `PropertyStore`, `VariableMap`,
//!   `PrefixLengthDescriptor`, and accumulated non-fatal compiler warnings.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Syntax of DFDL Schemas)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Annotations and Variables)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping Rules for Properties)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Escape Schemes)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups and Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Arrays and `occursCountKind`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)

use super::*;

/// Verifies `dfdl:defineEscapeScheme` definition, `dfdl:escapeSchemeRef` resolution,
/// and negative schema validation for incomplete definitions and invalid QName/NCName names.
///
/// Checks three scenarios:
/// 1. A top-level `<dfdl:defineEscapeScheme name="es1">` containing a `<dfdl:escapeScheme>`
///    child compiles cleanly when referenced via `dfdl:escapeSchemeRef="es1"`.
/// 2. An empty `<dfdl:defineEscapeScheme>` missing its required child `<dfdl:escapeScheme>`
///    fails with a Schema Definition Error reporting incomplete element content.
/// 3. A `<dfdl:defineEscapeScheme>` whose `name` attribute contains a colon (`foo:bar`)
///    is rejected because `name` must be an XML NCName.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
#[test]
fn test_define_escape_scheme_resolution_and_validation() {
    // Arrange: instantiate a default schema compiler for all three escape-scheme checks.
    let compiler = SchemaCompiler::compat();

    // Case 1: valid top-level defineEscapeScheme resolved via escapeSchemeRef on an element.
    let valid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="es1">
            <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters=""/>
        </dfdl:defineEscapeScheme>
        <xs:element name="field" type="xs:string" dfdl:escapeSchemeRef="es1"/>
    </xs:schema>"#;
    // Assert: compilation succeeds when both definition and reference are well-formed.
    assert!(compiler.compile_str(valid_schema).is_ok());

    // Case 2: defineEscapeScheme missing its mandatory child <dfdl:escapeScheme> must be rejected.
    let incomplete_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="incomplete"/>
        <xs:element name="field" type="xs:string"/>
    </xs:schema>"#;
    // Act: compile the incomplete definition.
    let res = compiler.compile_str(incomplete_schema);
    // Assert: fails with the expected incomplete-content diagnostic.
    assert!(res.is_err());
    // Inspect Display output to verify the specific missing-child diagnostic.
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(
        err.contains("content of element 'dfdl:defineEscapeScheme' is not complete"),
        "got: {}",
        err
    );

    // Case 3: defineEscapeScheme with a colon in its name violates XML NCName rules and must fail.
    let colon_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="foo:bar">
            <dfdl:escapeScheme escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="" extraEscapedCharacters=""/>
        </dfdl:defineEscapeScheme>
        <xs:element name="field" type="xs:string"/>
    </xs:schema>"#;
    // Act: compile the non-NCName definition.
    let res2 = compiler.compile_str(colon_schema);
    // Assert: fails with an NCName violation error.
    assert!(res2.is_err());
    // Confirm the error explicitly calls out NCName / colon prohibition.
    let err2 = alloc::format!("{}", res2.unwrap_err());
    assert!(
        err2.contains("must be an NCName and cannot contain a colon"),
        "got: {}",
        err2
    );
}

/// Verifies that `SchemaCompiler` applies `occursCountKind="expression"` validation only to
/// array elements, not scalar elements inheriting that default property.
///
/// In DFDL 1.0, `dfdl:occursCountKind` and `dfdl:occursCount` only govern array elements
/// (elements whose `maxOccurs` > 1 or `minOccurs` != `maxOccurs` when optional/repeating).
/// Inheriting `occursCountKind="expression"` globally on a scalar element must remain valid,
/// whereas an unbounded array inheriting it without `dfdl:occursCount` must fail with an SDE.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
#[test]
fn test_scalar_element_inheriting_occurs_count_kind_expression_accepted() {
    let compiler = SchemaCompiler::compat();

    // Case 1: scalar element inherits `occursCountKind="expression"` without `dfdl:occursCount` -> OK.
    let scalar_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" occursCountKind="expression"/>
        <xs:element name="scalarElem" type="xs:int"/>
    </xs:schema>"#;
    // Assert: scalar element compiles cleanly without `dfdl:occursCount`.
    assert!(compiler.compile_str(scalar_schema).is_ok());

    // Case 2: array element (`maxOccurs="unbounded"`) inheriting `occursCountKind="expression"`
    // must define `dfdl:occursCount` explicitly.
    let array_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" occursCountKind="expression"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arrElem" type="xs:int" minOccurs="1" maxOccurs="unbounded"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile the array schema lacking `dfdl:occursCount`.
    let res = compiler.compile_str(array_schema);
    // Assert: missing `dfdl:occursCount` on array raises an SDE.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(
        err.contains("requires dfdl:occursCount to be defined"),
        "got: {}",
        err
    );
}

/// Verifies that hidden group validation recurses into complex child elements
/// and accepts leaf elements defining `dfdl:outputValueCalc` or default values.
///
/// Hidden groups produce no infoset nodes during parsing and receive no infoset values
/// during unparsing, so every leaf element inside a hidden group must be derivable via
/// `dfdl:outputValueCalc` or a schema `default`/`fixed` value. Complex wrapper elements
/// satisfy this requirement recursively when their children do.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
#[test]
fn test_hidden_group_complex_elements_with_ovc() {
    let compiler = SchemaCompiler::compat();
    // Arrange: group `hg` wraps an inner complex element `complexLeaf` whose leaf `val`
    // supplies a constant `dfdl:outputValueCalc` expression.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="complexLeaf">
                    <xs:complexType>
                        <xs:sequence>
                            <xs:element name="val" type="xs:int" dfdl:outputValueCalc="{ 42 }"/>
                        </xs:sequence>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence dfdl:hiddenGroupRef="hg"/>
                    <xs:element name="data" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act & Assert: recursive unparseability check traverses `complexLeaf` -> `val` and succeeds.
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Verifies that choice branches can specify both discrete `dfdl:choiceBranchKey`
/// and continuous `dfdlx:choiceBranchKeyRanges` simultaneously on the same branch.
///
/// When `dfdl:choiceDispatchKey` is present on an `<xs:choice>`, each branch may combine
/// exact whitespace-separated keys with inclusive numeric key range pairs (`"10 20"`,
/// `"30 40"`), allowing a single branch to handle both sentinel codes and numeric bands.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
#[test]
fn test_choice_branch_both_key_and_ranges() {
    let compiler = SchemaCompiler::compat();
    // Arrange: choice dispatched on `./tag` with discrete key + range pair per branch.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="tag" type="xs:int"/>
                    <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                        <xs:element name="b1" type="xs:string" dfdl:choiceBranchKey="0" dfdlx:choiceBranchKeyRanges="10 20"/>
                        <xs:element name="b2" type="xs:string" dfdl:choiceBranchKey="1" dfdlx:choiceBranchKeyRanges="30 40"/>
                    </xs:choice>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act & Assert: combined key + range dispatch compiles without key-overlap or syntax conflict.
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Verifies `dfdl:textStandardExponentRep=""` is accepted as an explicit empty
/// exponent representation on floating-point text elements.
///
/// An empty exponent representation indicates that scientific-notation exponents are not
/// expected or emitted for this text number format, while retaining required standard
/// decimal, grouping, infinity, and NaN representations.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn test_empty_text_standard_exponent_rep_allowed() {
    // Arrange: float element with empty textStandardExponentRep on default format.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited" textStandardDecimalSeparator="." textStandardGroupingSeparator="," textStandardExponentRep="" textStandardInfinityRep="Inf" textStandardNaNRep="NaN"/>
        <xs:element name="f" type="xs:float"/>
    </xs:schema>"#;
    // Act & Assert: empty exponent rep compiles without triggering a missing-property error.
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Verifies that an `<xs:element>` declaration lacking both `name` and `ref` attributes
/// is rejected with a Schema Definition Error.
///
/// Every XML Schema element declaration must either introduce a named element (`name`)
/// or reference an existing global element declaration (`ref`).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
#[test]
fn test_element_missing_name_and_ref_rejected() {
    // Arrange: top-level <xs:element> specifies `type` without `name` or `ref`.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element type="xs:int"/>
    </xs:schema>"#;
    // Act: attempt compilation of malformed element declaration.
    let res = compiler.compile_str(schema_xml);
    // Assert: compilation fails naming the missing `'name'` attribute.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("'name'"));
}

/// Verifies that an `<xs:complexType>` lacking any model-group child (`<xs:sequence>`,
/// `<xs:choice>`, or `<xs:group>`) is rejected with a Schema Definition Error.
///
/// DFDL restricts complex types to contain a single model group (all-groups and mixed
/// content are disallowed), so an annotation-only `<xs:complexType>` is invalid.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
#[test]
fn test_complex_type_without_model_group_rejected() {
    // Arrange: complexType containing only <xs:annotation> and no sequence/choice/group.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="emptyComplex">
            <xs:complexType>
                <xs:annotation><xs:documentation>No model group</xs:documentation></xs:annotation>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: attempt compilation of complexType without a model group.
    let res = compiler.compile_str(schema_xml);
    // Assert: rejected with explicit complex-type model-group cardinality diagnostic.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("A complex type must have exactly one model-group"));
}

/// Verifies that an unordered `<xs:sequence>` (`dfdl:sequenceKind="unordered"`) with no
/// member terms is rejected with a Schema Definition Error.
///
/// Unordered sequences require at least one branch/member to match in any order during
/// parsing; an empty unordered sequence has no meaningful parse/unparse semantics.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
#[test]
fn test_unordered_sequence_empty_rejected() {
    // Arrange: empty unordered sequence with comma separator.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="emptyUnordered">
            <xs:complexType>
                <xs:sequence dfdl:sequenceKind="unordered" dfdl:separator=","/>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile schema with empty unordered sequence.
    let res = compiler.compile_str(schema_xml);
    // Assert: fails with SchemaDefinition error stating unordered sequences cannot be empty.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Unordered sequences must not be empty"));
}

/// Verifies that duplicate element branch names inside an `<xs:choice>` are rejected
/// under XML Schema Unique Particle Attribution (UPA) rules.
///
/// Unlike `<xs:sequence>`, where sibling elements may share names, `<xs:choice>` branches
/// must be uniquely distinguishable in the resulting infoset unless disambiguated.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
#[test]
fn test_choice_duplicate_branch_names_upa_rejected() {
    // Arrange: choice with two branches sharing local element name `dup`.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" byteOrder="bigEndian" lengthUnits="bytes" lengthKind="delimited"/>
        <xs:element name="upaRoot">
            <xs:complexType>
                <xs:choice>
                    <xs:element name="dup" type="xs:string"/>
                    <xs:element name="dup" type="xs:string"/>
                </xs:choice>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile ambiguous choice.
    let res = compiler.compile_str(schema_xml);
    // Assert: rejected with Unique Particle Attribution error.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Unique Particle Attribution"));
}

/// Verifies that standard binary numeric elements with `dfdl:lengthKind="delimited"`
/// are rejected (DFDL-12-160R).
///
/// Fixed-width binary integers (`binaryNumberRep="binary"`) have intrinsic bit/byte widths
/// and cannot be framed by text delimiters.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
#[test]
fn test_binary_delimited_numeric_rejected() {
    // Arrange: xs:int defaults to binaryNumberRep="binary", incompatible with lengthKind="delimited".
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes"/>
        <xs:element name="binInt" type="xs:int" dfdl:representation="binary" dfdl:lengthKind="delimited"/>
    </xs:schema>"#;
    // Act: compile binary delimited integer.
    let res = compiler.compile_str(schema_xml);
    // Assert: rejected with binary delimited error.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("Binary data elements cannot have lengthKind='delimited'"));
}

/// Verifies that calendar elements (`xs:time`) with `dfdl:representation="text"` cannot
/// use `dfdl:lengthKind="implicit"` (DFDL-12-067R).
///
/// Text calendar fields depend on `dfdl:calendarPattern` and have no single intrinsic XSD
/// byte/character length, so they must use `explicit`, `delimited`, `prefixed`, or `pattern`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[test]
fn test_calendar_text_implicit_length_rejected() {
    // Arrange: text xs:time has no fixed implicit byte/char length in DFDL.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes"/>
        <xs:element name="calTime" type="xs:time" dfdl:representation="text" dfdl:lengthKind="implicit"/>
    </xs:schema>"#;
    // Act: compile text calendar element with implicit lengthKind.
    let res = compiler.compile_str(schema_xml);
    // Assert: compilation fails rejecting lengthKind='implicit' on calendar text.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("cannot have lengthKind='implicit'"));
}

/// Verifies that `xs:string` elements with `dfdl:lengthKind="implicit"` require both
/// `xs:minLength` and `xs:maxLength` facets to be specified and equal (DFDL-5-063R).
///
/// Without matching `minLength` and `maxLength` (or `xs:length`), an implicit-length
/// string has no deterministic physical width.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[test]
fn test_string_implicit_length_without_facets_rejected() {
    // Arrange: bare xs:string without restricting facets using lengthKind="implicit".
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text"/>
        <xs:element name="strImp" type="xs:string" dfdl:lengthKind="implicit"/>
    </xs:schema>"#;
    // Act: compile unbounded implicit-length string.
    let res = compiler.compile_str(schema_xml);
    // Assert: rejected due to missing minLength/maxLength facets.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("both minLength and maxLength facets must be specified"));
}

/// Verifies that `dfdl:lengthKind="endOfParent"` compiles cleanly and that
/// `encodingErrorPolicy="error"` and `emptyValueDelimiterPolicy="none"` emit
/// zero spurious Daffodil-compatibility warnings under `escalate_warnings = true` (`AUD-F07`).
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
#[test]
fn test_end_of_parent_and_zero_false_warnings() {
    // 1. `lengthKind="endOfParent"` compiles cleanly under GFD.240 §12.3.7.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" encoding="US-ASCII"/>
        <xs:element name="eop" type="xs:string" dfdl:lengthKind="endOfParent"/>
    </xs:schema>"#;
    assert!(compiler.compile_str(schema_xml).is_ok());

    // 2. `encodingErrorPolicy="error"` and `emptyValueDelimiterPolicy="none"` produce 0 warnings.
    let mut strict_warn = SchemaCompiler::compat();
    strict_warn.escalate_warnings = true;
    strict_warn.warn_encoding_error_policy = true;
    let warn_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text"
                     encoding="US-ASCII" encodingErrorPolicy="error"
                     emptyValueDelimiterPolicy="none" initiator="(" terminator=")"/>
        <xs:element name="root" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    let compiled = strict_warn.compile_str(warn_xml);
    assert!(
        compiled.is_ok(),
        "expected zero false warnings under escalate_warnings=true, got: {:?}",
        compiled.err()
    );
}

/// Verifies that `dfdlx:objectKind="bytes"` (Daffodil blob extension on `xs:hexBinary` /
/// `xs:anyURI`) requires `dfdl:lengthKind="explicit"` or `"prefixed"`.
///
/// Streaming/deferred blob elements must know their byte length ahead of payload reads
/// and therefore cannot be delimited by trailing markers.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
#[test]
fn test_bytes_object_kind_non_explicit_rejected() {
    // Arrange: binary hexBinary blob element configured with delimited lengthKind.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="binary"/>
        <xs:element name="blobElem" type="xs:hexBinary" dfdlx:objectKind="bytes" dfdl:lengthKind="delimited"/>
    </xs:schema>"#;
    // Act: compile delimited blob element.
    let res = compiler.compile_str(schema_xml);
    // Assert: rejected because delimited blobs are unsupported.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("objectKind='bytes' must have dfdl:lengthKind='explicit'"));
}

/// Verifies that `dfdl:terminator` on an element with `dfdl:lengthKind="delimited"`
/// cannot contain the empty-string entity `%ES;`.
///
/// Allowing `%ES;` as a terminator for a delimited element creates a zero-width match
/// boundary that cannot unambiguously terminate variable-length delimited text.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
#[test]
fn test_delimited_terminator_containing_es_rejected() {
    // Arrange: delimited string element whose own terminator is `%ES;`.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text"/>
        <xs:element name="termElem" type="xs:string" dfdl:lengthKind="delimited" dfdl:terminator="%ES;"/>
    </xs:schema>"#;
    // Act: compile delimited element with %ES; terminator.
    let res = compiler.compile_str(schema_xml);
    // Assert: rejected as invalid delimited terminator.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("dfdl:terminator cannot contain own %ES; when lengthKind='delimited'"));
}

/// Verifies that `dfdl:textNumberPattern` containing the virtual decimal point `'V'`
/// is rejected on integer types (such as `xs:byte`) and restricted to decimal/float types.
///
/// The DFDL `V` pattern specifier implies an implicit fractional scaling factor, which is
/// only meaningful for `xs:decimal`, `xs:float`, and `xs:double` infoset values.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166)
#[test]
fn test_zoned_virtual_decimal_on_integer_rejected() {
    // Arrange: zoned xs:byte with virtual decimal pattern `+99V99`.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited" textNumberRep="zoned"/>
        <xs:element name="byteElem" type="xs:byte" dfdl:textNumberPattern="+99V99"/>
    </xs:schema>"#;
    // Act: compile zoned integer element with virtual decimal pattern.
    let res = compiler.compile_str(schema_xml);
    // Assert: compilation rejects 'V' on integer type xs:byte.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains(
        "virtual decimal point 'V' is only valid for types xs:decimal, xs:float, xs:double"
    ));
}

/// Verifies that `dfdl:occursCount="{ .. }"` referencing the parent complex element
/// is rejected because a complex element has no simple value convertible to `xs:unsignedLong`.
///
/// Even though `..` is a valid upward path expression, its static target type is the
/// enclosing complex element `root`, which cannot be atomized into an occurrence count.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
#[test]
fn test_occurs_count_expression_parent_complex_rejected() {
    // Arrange: array element whose occursCount expression evaluates `..` (complex `root`).
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="expression" dfdl:occursCount="{ .. }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile schema with complex-typed occursCount target.
    let res = compiler.compile_str(schema_xml);
    // Assert: type-check rejects complex node result where xs:unsignedLong is required.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("cannot be converted to xs:unsignedLong"));
}

/// Verifies that `dfdl:occursCount` with a downward relative path (`{ down/step }`)
/// is rejected because relative paths in `occursCount` must begin with an upward step.
///
/// Because an array's element occurrences do not yet exist as a context item when
/// `dfdl:occursCount` is evaluated, paths must be absolute or climb via `..` first.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
#[test]
fn test_occurs_count_expression_non_upward_relative_path_rejected() {
    // Arrange: array element with relative downward step `down/step` in occursCount.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="expression" dfdl:occursCount="{ down/step }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile schema with illegal downward path in occursCount.
    let res = compiler.compile_str(schema_xml);
    // Assert: compilation rejects downward path with path-origin error.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be absolute or begin with an upward step"));
}

/// Verifies that `occursCountKind="implicit"` with `maxOccurs="unbounded"` is rejected
/// when followed by a required element inside a positional separated sequence.
///
/// In a positional separated sequence (e.g., `dfdl:separatorSuppressionPolicy="trailingEmpty"`),
/// an unbounded implicit array before another required element would make positional
/// slot assignment ambiguous.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
#[test]
fn test_occurs_count_kind_implicit_unbounded_not_last_rejected() {
    // Arrange: comma-separated positional sequence with unbounded `arr` before required `required`.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorSuppressionPolicy="trailingEmpty">
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="implicit"/>
                    <xs:element name="required" type="xs:int" minOccurs="1"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile non-trailing unbounded implicit array in positional sequence.
    let res = compiler.compile_str(schema_xml);
    // Assert: compiler rejects non-trailing unbounded implicit array in positional sequence.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains(
        "occursCountKind='implicit' with unbounded maxOccurs only allowed for last element"
    ));
}

/// Verifies that an unseparated sequence permits an unbounded `occursCountKind="implicit"`
/// array before a required element when elements are bounded by their own terminators.
///
/// Because there is no sequence separator, the parser determines array termination by
/// attempting speculative child parses (bounded here by `dfdl:terminator=";"`) rather
/// than relying on positional separator slot alignment.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
#[test]
fn test_occurs_count_kind_implicit_unbounded_unseparated_allowed() {
    let compiler = SchemaCompiler::compat();
    // Arrange: unseparated sequence where `arr` and `required` carry distinct terminators.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="arr" type="xs:string" minOccurs="1" maxOccurs="unbounded" dfdl:occursCountKind="implicit" dfdl:terminator=";"/>
                    <xs:element name="required" type="xs:int" minOccurs="1" dfdl:terminator="."/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act & Assert: allowed because sequence is unseparated and non-positional.
    assert!(compiler.compile_str(schema_xml).is_ok());
}

/// Verifies separator/delimiter encoding compatibility checking on text delimited sequences.
///
/// Checks both the negative and positive edge cases:
/// - The last scalar element in an infix-separated sequence is not terminated by the
///   sequence's separator, so its encoding (`UTF-8`) may differ from the sequence's
///   encoding (`ISO-8859-1`).
/// - A non-last delimited element (`UTF-8`) whose scanning boundary depends on an infix
///   separator (`UTF-16BE`) must match the separator's encoding and is rejected otherwise.
///
/// # Why Encoding Alignment Is Enforced
///
/// Delimiter scanning for a `lengthKind="delimited"` element scans characters in the
/// element's own encoding; if an enclosing separator uses an incompatible byte width or
/// codepage (such as `UTF-16BE` vs `UTF-8`), separator detection during element scanning
/// would misread byte boundaries.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
#[test]
fn test_separator_delimiter_encoding_compatibility() {
    let compiler = SchemaCompiler::compat();
    // Case 1: last scalar UTF-8 element in an infix ISO-8859-1 separated sequence
    // is not scanned for the separator, so encoding mismatch is allowed.
    let ok_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited" encoding="ISO-8859-1"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
                    <xs:element name="head" type="xs:string"/>
                    <xs:element name="msg" type="xs:string" dfdl:encoding="UTF-8"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert 1: trailing scalar element compiles despite encoding difference from separator.
    assert!(compiler.compile_str(ok_xml).is_ok());

    // Case 2: non-last delimited simple element with UTF-8 encoding inside a UTF-16BE
    // infix-separated sequence is scanned for the separator and must be rejected.
    let bad_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited" encoding="UTF-16BE"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence dfdl:separator="," dfdl:separatorPosition="infix">
                    <xs:element name="first" type="xs:string" dfdl:encoding="UTF-8"/>
                    <xs:element name="second" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act & Assert 2: fails with separator/element encoding mismatch SDE.
    let err = compiler.compile_str(bad_xml).unwrap_err();
    assert!(
        alloc::format!("{}", err).contains("encoding of separator does not match element encoding")
    );
}

/// Verifies that `dfdl:inputValueCalc` rejects incompatible expression result types
/// (such as a decimal literal `2.5` assigned to `xs:int`) without an explicit cast.
///
/// DFDL expression type checking requires `inputValueCalc` results to match or safely
/// widen/coerce to the target element's simple type; narrowing decimal/double literals
/// to `xs:int` requires an explicit `xs:int(...)` cast.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
#[test]
fn test_input_value_calc_type_mismatch_rejected() {
    // Arrange: xs:int element computed via decimal expression `{ 2.5 }`.
    let compiler = SchemaCompiler::compat();
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="intElem" type="xs:int" dfdl:inputValueCalc="{ 2.5 }"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: attempt compilation without manual cast.
    let res = compiler.compile_str(schema_xml);
    // Assert: fails with SchemaDefinition requiring manual cast to Int.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("must be manually cast to Int"));
}

/// Verifies expression result coercion from `Int` to `xs:string` in `dfdl:inputValueCalc`
/// under both compiler-level and schema-level `allowExpressionResultCoercion` settings.
///
/// Exercises four combinations:
/// 1. Default compiler (`allow_expression_result_coercion = true`) -> succeeds.
/// 2. Strict compiler (`with_allow_expression_result_coercion(false)`) -> SDE.
/// 3. In-schema `daf:allowExpressionResultCoercion="false"` with default compiler -> SDE.
/// 4. In-schema `daf:allowExpressionResultCoercion="true"` with default compiler -> succeeds.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
#[test]
fn test_input_value_calc_coercion_to_string() {
    // Arrange: xs:string element assigned integer literal `{1}` via inputValueCalc.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="case-1" type="xs:string" dfdl:inputValueCalc="{1}"/>
    </xs:schema>"#;

    // Case 1: default compiler has `allow_expression_result_coercion = true` -> succeeds.
    let compiler_default = SchemaCompiler::compat();
    assert!(compiler_default.compile_str(schema_xml).is_ok());

    // Case 2: disabling coercion on the compiler rejects implicit Int -> String conversion.
    let compiler_strict = SchemaCompiler::compat().with_allow_expression_result_coercion(false);
    let res_strict = compiler_strict.compile_str(schema_xml);
    assert!(res_strict.is_err());
    let err = alloc::format!("{}", res_strict.unwrap_err());
    assert!(err.contains("Expression result type Int must be manually cast to String"));

    // Case 3: in-schema `daf:allowExpressionResultCoercion="false"` overrides default compiler.
    let schema_schema_strict = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:daf="urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"
            daf:allowExpressionResultCoercion="false"/>
        <xs:element name="case-1" type="xs:string" dfdl:inputValueCalc="{1}"/>
    </xs:schema>"#;
    let res_schema_strict = compiler_default.compile_str(schema_schema_strict);
    assert!(res_schema_strict.is_err());
    let err_schema_strict = alloc::format!("{}", res_schema_strict.unwrap_err());
    assert!(
        err_schema_strict.contains("Expression result type Int must be manually cast to String")
    );

    // Case 4: in-schema `daf:allowExpressionResultCoercion="true"` explicitly enables coercion.
    let schema_schema_lenient = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:daf="urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"
            daf:allowExpressionResultCoercion="true"/>
        <xs:element name="case-1" type="xs:string" dfdl:inputValueCalc="{1}"/>
    </xs:schema>"#;
    assert!(compiler_default.compile_str(schema_schema_lenient).is_ok());
}

/// Wraps global variable declarations and a model-group annotation inside a minimal
/// DFDL schema and compiles it with default `SchemaCompiler` settings.
///
/// # Arguments
///
/// - `globals`: Top-level XML fragments (e.g., `<dfdl:defineVariable>` declarations)
///   interpolated directly under `<xs:schema>`.
/// - `annotation`: DFDL appinfo body (e.g., `<dfdl:setVariable>` or `<dfdl:newVariableInstance>`)
///   placed on the root model group.
/// - `component`: Local XSD model-group tag name (e.g., `"sequence"` or `"choice"`).
///
/// # Returns
///
/// `Ok(())` when compilation succeeds, or `Err(String)` containing the formatted
/// compiler error message on failure.
fn compile_var_schema(globals: &str, annotation: &str, component: &str) -> Result<(), String> {
    // Construct a minimal text/delimited schema wrapping the caller's variable annotations.
    let xml = alloc::format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        {globals}
        <xs:element name="root">
          <xs:complexType>
            <xs:{component}>
              <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">{annotation}</xs:appinfo></xs:annotation>
              <xs:element name="a" type="xs:string"/>
            </xs:{component}>
          </xs:complexType>
        </xs:element>
    </xs:schema>"#
    );
    // Compile and map any DFDLError into its Display text for substring assertions.
    SchemaCompiler::compat()
        .compile_str(&xml)
        .map(|_| ())
        .map_err(|e| alloc::format!("{}", e))
}

/// Verifies that `dfdl:defineVariable` forbids specifying a default value simultaneously
/// via the `defaultValue` attribute and element text content, while permitting element-body
/// defaults alone.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
#[test]
fn test_define_variable_default_attr_and_body_rejected() {
    // Case 1: both attribute `defaultValue="x"` and element body `y` -> SDE.
    let g = r#"<dfdl:defineVariable name="v" type="xs:string" defaultValue="x">y</dfdl:defineVariable>"#;
    let err = compile_var_schema(g, "", "sequence").unwrap_err();
    assert!(err.contains("supplied both as attribute and element value"));
    // Case 2: element text body alone without `defaultValue` attribute -> valid.
    let ok = r#"<dfdl:defineVariable name="v" type="xs:string">y</dfdl:defineVariable>"#;
    assert!(compile_var_schema(ok, "", "sequence").is_ok());
}

/// Verifies that `dfdl:setVariable` rejects specifying both a `value` attribute and element
/// content, rejects duplicate `ref` targets at the same annotation point, and accepts a single
/// valid `setVariable`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090)
#[test]
fn test_set_variable_value_and_distinctness() {
    // Shared variable declaration referenced by all three annotation scenarios.
    let g = r#"<dfdl:defineVariable name="v" type="xs:string"/>"#;
    // Case 1: `value` attribute combined with element body is prohibited.
    let both = r#"<dfdl:setVariable ref="v" value="1">2</dfdl:setVariable>"#;
    assert!(compile_var_schema(g, both, "sequence")
        .unwrap_err()
        .contains("Cannot have both a value attribute and an element value"));
    // Case 2: two `setVariable` annotations targeting the same variable on one component fail.
    let dup = r#"<dfdl:setVariable ref="v" value="1"/><dfdl:setVariable ref="v" value="2"/>"#;
    assert!(compile_var_schema(g, dup, "sequence")
        .unwrap_err()
        .contains("must be distinct at the same location"));
    // Case 3: single `setVariable` on the sequence compiles cleanly.
    let one = r#"<dfdl:setVariable ref="v" value="1"/>"#;
    assert!(compile_var_schema(g, one, "sequence").is_ok());
}

/// Verifies that `dfdl:newVariableInstance` annotations on the same component must refer
/// to distinct variables.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
#[test]
fn test_new_variable_instance_distinct_and_placement() {
    // Shared variable declaration referenced by the sequence's newVariableInstance annotations.
    let g = r#"<dfdl:defineVariable name="v" type="xs:string"/>"#;
    // Case 1: duplicate `newVariableInstance` for `v` on the same sequence -> SDE.
    let dup = r#"<dfdl:newVariableInstance ref="v"/><dfdl:newVariableInstance ref="v"/>"#;
    assert!(compile_var_schema(g, dup, "sequence")
        .unwrap_err()
        .contains("must all be distinct"));
    // Case 2: single `newVariableInstance` with `defaultValue` -> valid.
    let one = r#"<dfdl:newVariableInstance ref="v" defaultValue="7"/>"#;
    assert!(compile_var_schema(g, one, "sequence").is_ok());
}

/// Compiles a minimal schema containing a `<dfdl:defineEscapeScheme name="es">` and a
/// root separated sequence whose child element references `es`.
///
/// # Arguments
///
/// - `scheme_attrs`: Raw XML attribute list inserted into `<dfdl:escapeScheme .../>`.
/// - `sep`: Value of `dfdl:separator` on the enclosing `<xs:sequence>`.
///
/// # Returns
///
/// `Ok(())` if the schema compiles, or `Err(String)` with the formatted error message.
fn compile_escape_schema(scheme_attrs: &str, sep: &str) -> Result<(), String> {
    // Build a minimal schema pairing the escape scheme under test with a separated sequence.
    let xml = alloc::format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <dfdl:defineEscapeScheme name="es"><dfdl:escapeScheme {scheme_attrs}/></dfdl:defineEscapeScheme>
        <xs:element name="root"><xs:complexType>
          <xs:sequence dfdl:separator="{sep}">
            <xs:element name="a" type="xs:string" dfdl:escapeSchemeRef="es"/>
          </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#
    );
    // Compile via default SchemaCompiler and stringify any error for substring matching.
    SchemaCompiler::compat()
        .compile_str(&xml)
        .map(|_| ())
        .map_err(|e| alloc::format!("{}", e))
}

/// Verifies that a sequence separator may not begin with the active `escapeCharacter`
/// or `escapeEscapeCharacter`, while non-conflicting separators and `escapeBlock` schemes
/// without a conflicting `escapeEscapeCharacter` are permitted.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
#[test]
fn test_escape_character_conflicts_with_separator() {
    // Case 1: separator `#` starts with escapeCharacter `#` -> SDE; `,` -> OK.
    let ec = r##"escapeKind="escapeCharacter" escapeCharacter="#" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded""##;
    assert!(compile_escape_schema(ec, "#")
        .unwrap_err()
        .contains("may not begin with"));
    assert!(compile_escape_schema(ec, ",").is_ok());
    // Case 2: separator `$;` starts with escapeEscapeCharacter `$` -> SDE.
    let ee = r#"escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="$" extraEscapedCharacters="" generateEscapeBlock="whenNeeded""#;
    assert!(compile_escape_schema(ee, "$;")
        .unwrap_err()
        .contains("escapeEscapeCharacter"));
    // Case 3: escapeBlock schemes do not define escapeCharacter and only conflict via escapeEscapeCharacter.
    let blk = r#"escapeKind="escapeBlock" escapeBlockStart="/*" escapeBlockEnd="*/" escapeEscapeCharacter="" extraEscapedCharacters="" generateEscapeBlock="whenNeeded""#;
    assert!(compile_escape_schema(blk, "#").is_ok());
}

/// Verifies validation of `dfdl:extraEscapedCharacters`: each whitespace-separated token
/// must denote a single character, rejecting multi-character tokens, raw byte entities
/// (`%#r...;`), and character-class entities (`%#WSP*;`), while accepting valid DFDL character
/// entities (`%SP;`, `%#126;`, `%#x21;`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
#[test]
fn test_extra_escaped_characters_validation() {
    // Helper closure building an escapeCharacter attribute list for a candidate `extraEscapedCharacters`.
    let mk = |v: &str| {
        alloc::format!(
            r#"escapeKind="escapeCharacter" escapeCharacter="/" escapeEscapeCharacter="\" extraEscapedCharacters="{v}" generateEscapeBlock="whenNeeded""#
        )
    };
    // Case 1: multi-character token `BB` fails single-character requirement.
    assert!(compile_escape_schema(&mk("A BB C"), ",")
        .unwrap_err()
        .contains("exactly 1 character"));
    // Case 2: raw byte entities (`%#r0A;`) are forbidden in extraEscapedCharacters.
    assert!(compile_escape_schema(&mk("%#r0A; ,"), ",")
        .unwrap_err()
        .contains("Byte Entity"));
    // Case 3: multi-character class entities (`%#WSP*;`) are rejected as invalid DFDL entities.
    assert!(compile_escape_schema(&mk("%#WSP*; ,"), ",")
        .unwrap_err()
        .contains("Invalid DFDL Entity"));
    // Case 4: valid single-character DFDL entities (`%SP;`, `%#126;`, `%#x21;`) and literals compile cleanly.
    assert!(compile_escape_schema(&mk("%SP; %#126; %#x21; , | ;"), ".").is_ok());
}

/// Verifies DFDL-12-039R: declaring `dfdl:lengthKind="explicit"` directly on an element
/// without `dfdl:length` is an SDE, whereas omitting `dfdl:length` when `lengthKind="delimited"`
/// is inherited from `<dfdl:format>` succeeds.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[test]
fn test_explicit_length_kind_requires_length() {
    // Helper closure rendering an `xs:string` element with varying DFDL length attributes.
    let mk = |attrs: &str| {
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
            <xs:element name="a" type="xs:string" {attrs}/>
        </xs:schema>"#
        )
    };
    // Case 1: missing `dfdl:length` on explicit-length element fails compilation.
    let err = SchemaCompiler::compat()
        .compile_str(&mk(r#"dfdl:lengthKind="explicit""#))
        .unwrap_err();
    assert!(alloc::format!("{}", err).contains("Property length is not defined"));
    // Case 2: supplying `dfdl:length="3"` satisfies the explicit length requirement.
    assert!(SchemaCompiler::compat()
        .compile_str(&mk(r#"dfdl:lengthKind="explicit" dfdl:length="3""#))
        .is_ok());
    // Case 3: inheriting `lengthKind="delimited"` from default format requires no `dfdl:length`.
    assert!(SchemaCompiler::compat().compile_str(&mk("")).is_ok());
}

/// Verifies DFDL §12.3 Table 23 rules for `dfdl:lengthKind="delimited"` on binary numbers:
/// `packed`, `ibm4690Packed`, and `bcd` representations are allowed with `delimited`,
/// whereas standard `binary` representation is rejected.
///
/// Packed/BCD encodings use variable-length nibble sequences with sign/digit terminators
/// or delimiters, whereas standard binary integers have fixed bit widths.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
#[test]
fn test_binary_delimited_representation_rules() {
    // Helper closure building a semicolon-terminated binary delimited numeric element.
    let mk = |type_name: &str, num_rep: &str| {
        alloc::format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="binary" lengthKind="delimited" initiator="" terminator=";" binaryPackedSignCodes="C D F C"/>
            <xs:element name="a" type="{type_name}" dfdl:binaryNumberRep="{num_rep}"/>
        </xs:schema>"#
        )
    };
    // Case 1: `packed` and `ibm4690Packed` are allowed with `lengthKind="delimited"` on `xs:int`.
    assert!(SchemaCompiler::compat()
        .compile_str(&mk("xs:int", "packed"))
        .is_ok());
    assert!(SchemaCompiler::compat()
        .compile_str(&mk("xs:int", "ibm4690Packed"))
        .is_ok());

    // Case 2: `bcd` is allowed with `lengthKind="delimited"` on unsigned integer or decimal types.
    assert!(SchemaCompiler::compat()
        .compile_str(&mk("xs:unsignedInt", "bcd"))
        .is_ok());

    // Case 3: standard two's-complement `binary` representation is disallowed with `delimited`.
    let err = SchemaCompiler::compat()
        .compile_str(&mk("xs:int", "binary"))
        .unwrap_err();
    assert!(alloc::format!("{}", err)
        .contains("Binary data elements cannot have lengthKind='delimited'"));
}

/// Verifies hidden choice group unparseability validation (DFDL §14.4.1 / §14.5):
/// a hidden `<xs:choice>` is valid if at least one branch can legally produce output
/// without infoset events (e.g., `default` or `dfdl:outputValueCalc`), while a hidden
/// choice with no unparseable branch is rejected with an SDE.
///
/// During unparsing, a hidden group receives no infoset input from the caller, so the
/// schema compiler must verify that at least one branch of a hidden choice can synthesize
/// output autonomously.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
#[test]
fn test_hidden_choice_validation() {
    // Case 1: hidden choice `c1` has `default` on `x` and `outputValueCalc` on `y` -> succeeds.
    let valid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:group name="c1">
            <xs:choice>
                <xs:element name="x" type="xs:string" default="hello"/>
                <xs:element name="y" type="xs:string" dfdl:outputValueCalc="{ 'world' }"/>
            </xs:choice>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence dfdl:hiddenGroupRef="c1"/>
                    <xs:element name="body" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Assert: hidden choice compiles cleanly when branches are self-synthesizing.
    assert!(SchemaCompiler::compat().compile_str(valid_schema).is_ok());

    // Case 2: neither branch of hidden choice `c2` has `default` or `outputValueCalc`.
    let invalid_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:group name="c2">
            <xs:choice>
                <xs:element name="x" type="xs:string"/>
                <xs:element name="y" type="xs:string"/>
            </xs:choice>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:sequence dfdl:hiddenGroupRef="c2"/>
                    <xs:element name="body" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act & Assert: compiler rejects un-unparseable hidden choice with an SDE.
    let err = SchemaCompiler::compat()
        .compile_str(invalid_schema)
        .unwrap_err();
    assert!(alloc::format!("{}", err).contains("hidden choice"));
}

/// Verifies that schemas defining identical `<dfdl:defineEscapeScheme>` local names in
/// different target namespaces are cleanly distinguished and resolved via QName prefixes.
///
/// Ensures no spurious `"More than one definition"` error occurs when an importing schema
/// and an imported schema both define `esc` in their respective namespaces.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
#[test]
fn test_multi_namespace_escape_scheme_qname_resolution() {
    // Imported schema in namespace http://example.com/ns1 defining escapeScheme 'esc' with '\'.
    let schema_ns1 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="http://example.com/ns1">
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="esc">
                    <dfdl:escapeScheme escapeCharacter="\" escapeKind="escapeCharacter"
                        escapeEscapeCharacter="\" extraEscapedCharacters="?" generateEscapeBlock="whenNeeded"/>
                </dfdl:defineEscapeScheme>
            </xs:appinfo>
        </xs:annotation>
    </xs:schema>"#;

    // Primary schema in namespace http://example.com/ns2 importing ns1 and defining its own
    // escapeScheme 'esc' with '/', referenced via `ns2:esc`.
    let schema_ns2 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:ns1="http://example.com/ns1"
        xmlns:ns2="http://example.com/ns2"
        targetNamespace="http://example.com/ns2">
        <xs:import namespace="http://example.com/ns1" schemaLocation="schema_ns1.xsd"/>
        <xs:annotation>
            <xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:defineEscapeScheme name="esc">
                    <dfdl:escapeScheme escapeCharacter="/" escapeKind="escapeCharacter"
                        escapeEscapeCharacter="/" extraEscapedCharacters="?" generateEscapeBlock="whenNeeded"/>
                </dfdl:defineEscapeScheme>
            </xs:appinfo>
        </xs:annotation>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="item" type="xs:string" dfdl:representation="text"
                        dfdl:lengthKind="delimited" dfdl:escapeSchemeRef="ns2:esc"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;

    // Arrange: in-memory resolver serving `schema_ns1.xsd` when requested by `<xs:import>`.
    let compiler = SchemaCompiler::compat();
    let resolver = |loc: &str| -> Option<String> {
        if loc == "schema_ns1.xsd" {
            Some(String::from(schema_ns1))
        } else {
            None
        }
    };

    // Act: compile primary schema referencing `ns2:esc` alongside imported `ns1:esc`.
    let res = compiler.compile_str_with_resolver(schema_ns2, resolver);
    // Assert: both escapeSchemes co-exist without QName collision.
    assert!(
        res.is_ok(),
        "Expected compilation to succeed: {:?}",
        res.err()
    );
}

/// Verifies that a top-level `<xs:element ref="a:base"/>` resolves its imported global
/// element declaration without triggering a duplicate-definition error.
///
/// When an importing schema exposes a top-level element reference pointing to an imported
/// global element (`{http://example.com/a}base`), the schema collector must treat the
/// top-level `ref` as an alias/root candidate rather than a conflicting re-declaration of
/// `base`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
#[test]
fn test_top_level_element_ref_deduplication() {
    // Imported schema defining global element `base` in namespace `http://example.com/a`.
    let schema_a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        targetNamespace="http://example.com/a">
        <xs:element name="base" type="xs:string" dfdl:representation="text" dfdl:lengthKind="delimited"/>
    </xs:schema>"#;

    // Primary schema importing schema_a and referencing `a:base` at top level.
    let schema_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:a="http://example.com/a"
        targetNamespace="http://example.com/base">
        <xs:import namespace="http://example.com/a" schemaLocation="schema_a.xsd"/>
        <xs:element ref="a:base"/>
    </xs:schema>"#;

    // Arrange: custom resolver serving `schema_a.xsd` for the `<xs:import>`.
    let compiler = SchemaCompiler::compat();
    let resolver = |loc: &str| -> Option<String> {
        if loc == "schema_a.xsd" {
            Some(String::from(schema_a))
        } else {
            None
        }
    };

    // Act: compile primary schema with `<xs:element ref="a:base"/>` as top-level entry.
    let res = compiler.compile_str_with_resolver(schema_base, resolver);
    // Assert: compilation succeeds without duplicate element error.
    assert!(
        res.is_ok(),
        "Expected compilation to succeed: {:?}",
        res.err()
    );
}

/// Verifies that annotation syntax errors on individual components are scoped to those
/// components and only raised when compiling a root element that reaches them.
///
/// Allows valid sibling root elements (`validElem`) in the same schema document to compile
/// cleanly while still rejecting `invalidElem` (which places `<dfdl:property>` directly
/// under `<xs:appinfo>` instead of inside `<dfdl:element>` or `<dfdl:format>`).
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
#[test]
fn test_scoped_component_annotation_error_raised_on_compile() {
    // Schema containing both a valid element (`validElem`) and an invalid sibling (`invalidElem`).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" lengthUnits="bytes" representation="text" lengthKind="delimited"/>
        <xs:element name="validElem" type="xs:int">
            <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:element lengthKind="delimited" textNumberRep="standard"/>
                </xs:appinfo>
            </xs:annotation>
        </xs:element>
        <xs:element name="invalidElem" type="xs:int">
            <xs:annotation>
                <xs:appinfo source="http://www.ogf.org/dfdl/">
                    <dfdl:property name="representation">text</dfdl:property>
                </xs:appinfo>
            </xs:annotation>
        </xs:element>
    </xs:schema>"#;

    let compiler = SchemaCompiler::compat();
    let dummy_resolver = |_: &str| -> Option<String> { None };

    // Act & Assert 1: compiling with `root = Some("validElem")` must ignore the unused
    // erroneous sibling `invalidElem` and succeed cleanly.
    let compiled_valid =
        compiler.compile_str_with_resolver_and_root(schema, dummy_resolver, Some("validElem"));
    assert!(
        compiled_valid.is_ok(),
        "Expected validElem compilation to succeed"
    );

    // Act & Assert 2: compiling with `root = Some("invalidElem")` must surface the
    // deferred misplaced `<dfdl:property>` Schema Definition Error.
    let compiled_invalid =
        compiler.compile_str_with_resolver_and_root(schema, dummy_resolver, Some("invalidElem"));
    assert!(
        compiled_invalid.is_err(),
        "Expected invalidElem compilation to fail"
    );
    // Format the error and confirm the exact diagnostic mentions `<dfdl:property>` under `xs:appinfo`.
    let err_msg = alloc::format!("{}", compiled_invalid.unwrap_err());
    assert!(
        err_msg.contains(
            "The dfdl:property annotation element is not allowed directly under xs:appinfo"
        ),
        "Unexpected error message: {}",
        err_msg
    );
}

/// Verifies DFDL property scoping across `<xs:include>`, `<dfdl:format>`, `<dfdl:element>`,
/// `<dfdl:simpleType>`, and `<xs:element ref="..."/>` references.
///
/// Exercises combining `DFDLGeneralFormat.dfdl.xsd` (via the built-in schema resolver) with
/// local `<dfdl:format ref="tns:GeneralFormat">` defaults, element-level
/// `representation="binary"`, simpleType-level `byteOrder="bigEndian"`, and fixed-occurrence
/// element references (`aaa` referencing `tns:aa` of simple type `tns:c`).
///
/// # Why This Matters
///
/// Under DFDL §8.1 scoping rules, properties declared on a global `<xs:simpleType>` (`c`),
/// a global `<xs:element>` (`aa`), and an element reference (`<xs:element ref="tns:aa"/>`)
/// combine into the effective property set for the referenced element, while the enclosing
/// complex element (`aaa`) keeps its own `dfdl:lengthKind="implicit"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
#[test]
fn test_debug_property_scoping_s3() {
    // Arrange: schema combining builtin GeneralFormat include with local format/type annotations.
    let s3 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
        xmlns:tns="http://example.com"
        targetNamespace="http://example.com">
    <xs:include schemaLocation="/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd"/>
    <dfdl:format ref="tns:GeneralFormat" initiator=""
      terminator="" encoding="utf-8" binaryNumberRep="binary"
      initiatedContent="no" />

    <xs:element name="a">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:element representation="binary" />
        </xs:appinfo>
      </xs:annotation>
      <xs:simpleType>
        <xs:annotation>
          <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:simpleType byteOrder="bigEndian" />
          </xs:appinfo>
        </xs:annotation>
        <xs:restriction base="xs:int" />
      </xs:simpleType>
    </xs:element>

    <xs:element name="aa" type="tns:c">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:element representation="binary" />
        </xs:appinfo>
      </xs:annotation>
    </xs:element>

    <xs:simpleType name="c">
      <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
          <dfdl:simpleType byteOrder="bigEndian" />
        </xs:appinfo>
      </xs:annotation>
      <xs:restriction base="xs:int" />
    </xs:simpleType>

    <xs:element name="aaa" dfdl:lengthKind="implicit">
      <xs:complexType>
        <xs:sequence dfdl:separator="">
          <xs:element ref="tns:aa" dfdl:occursCountKind="fixed"
            minOccurs="3" maxOccurs="3" />
        </xs:sequence>
      </xs:complexType>
    </xs:element>
  </xs:schema>"#;

    // Resolve `/org/apache/daffodil/xsd/DFDLGeneralFormat.dfdl.xsd` via built-in schemas.
    let resolver = |loc: &str| -> Option<String> {
        crate::resolver::resolve_builtin_schema(loc).map(String::from)
    };

    // Act: compile with explicit root `"aaa"` so `tns:aa` and `tns:c` scoping is exercised.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str_with_resolver_and_root(s3, resolver, Some("aaa"));
    // Assert: all scoped properties merge without conflict or missing-property errors.
    assert!(
        res.is_ok(),
        "Expected s3 compilation to succeed: {:?}",
        res.err()
    );
}

/// Verifies that an `<xs:element>` carrying `ref` cannot also declare `name` or `type`.
///
/// Per XML Schema Part 1 §3.3.3 and DFDL §5.2, an element reference refers to a global
/// element declaration and must not redefine `name` or `type` locally.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
#[test]
fn test_element_ref_cannot_have_name_and_type() {
    // Arrange: sequence member combines `name`, `type`, and `ref` on a single <xs:element>.
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="invalidElem" type="xs:string" ref="targetElem" />
      </xs:sequence>
    </xs:complexType>
  </xs:element>
  <xs:element name="targetElem" type="xs:string" />
</xs:schema>"#;

    // Act: compile the schema with conflicting local attributes on an element ref.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(schema);
    // Assert: rejected with `SchemaDefinition` error naming both `name` and `type`.
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    let msg = err.message.as_str();
    assert!(msg.contains("cannot appear"));
    assert!(msg.contains("name"));
    assert!(msg.contains("type"));
}

/// Verifies that `<xs:simpleType>` restricting an unrecognized XSD built-in type
/// (`xs:nonExistent`) fails with a `SchemaDefinition` error.
///
/// Ensures unknown base types in the XML Schema namespace do not silently default to
/// `xs:string` or panic during type resolution.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
#[test]
fn test_restriction_unknown_xsd_base_type() {
    // Arrange: simpleType `badType` restricts non-existent `xs:nonExistent`.
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:simpleType name="badType">
    <xs:restriction base="xs:nonExistent" />
  </xs:simpleType>
  <xs:element name="root" type="badType" />
</xs:schema>"#;

    // Act: compile the schema with the invalid restriction base.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(schema);
    // Assert: produces `SchemaDefinition` error naming `"Unknown base type"` and `nonExistent`.
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    let msg = err.message.as_str();
    assert!(msg.contains("Unknown base type"));
    assert!(msg.contains("nonExistent"));
}

/// Verifies that `dfdl:escapeSchemeRef=""` (empty string) compiles without error on both
/// `<dfdl:format>` and `<xs:element>` as an explicit opt-out of any escape scheme.
///
/// In DFDL 1.0, setting `escapeSchemeRef=""` turns off escape-scheme processing in the
/// current scope without resolving a QName.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160)
#[test]
fn test_empty_escape_scheme_ref_compiles() {
    // Arrange: schema explicitly setting `escapeSchemeRef=""` in format and on root element.
    let schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited" escapeSchemeRef=""/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root" type="xs:string" dfdl:escapeSchemeRef=""/>
</xs:schema>"#;

    // Act & Assert: empty string disables escape-scheme lookup and compiles cleanly.
    let compiler = SchemaCompiler::compat();
    let res = compiler.compile_str(schema);
    assert!(
        res.is_ok(),
        "Expected empty escapeSchemeRef to compile: {:?}",
        res.err()
    );
}

/// Verifies that `<dfdl:defineFormat>` definitions in a no-namespace (chameleon) included
/// schema adopt the including schema's `targetNamespace` and resolve via prefixed QNames.
///
/// In this test, `base_fmt.xsd` defines `GeneralFormat` without a `targetNamespace`,
/// and `main_xsd` (with `targetNamespace="http://example.com"` and prefix `ex`) includes
/// `base_fmt.xsd` and references `ex:GeneralFormat` and `ex:textual1`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
#[test]
fn test_prefixed_and_chameleon_format_ref_resolution() {
    // No-targetNamespace base format file (chameleon include target).
    let base_fmt_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="GeneralFormat">
        <dfdl:format representation="text" encoding="ASCII" lengthKind="delimited" emptyElementParsePolicy="treatAsEmpty"/>
      </dfdl:defineFormat>
    </xs:appinfo>
  </xs:annotation>
</xs:schema>"#;

    // Main schema with targetNamespace `http://example.com` resolving `ex:GeneralFormat`
    // and chaining `ex:textual1` as the default format.
    let main_xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:ex="http://example.com"
           targetNamespace="http://example.com">
  <xs:include schemaLocation="base_fmt.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="textual1">
        <dfdl:format ref="ex:GeneralFormat" textStringJustification="left"/>
      </dfdl:defineFormat>
      <dfdl:format ref="ex:textual1"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root" type="xs:string"/>
</xs:schema>"#;

    // Arrange: custom resolver serving `base_fmt.xsd`.
    let compiler = SchemaCompiler::compat();
    let resolver = |loc: &str| -> Option<String> {
        if loc == "base_fmt.xsd" {
            Some(String::from(base_fmt_xsd))
        } else {
            None
        }
    };

    // Act & Assert: chained chameleon format references resolve successfully.
    let res = compiler.compile_str_with_resolver(main_xsd, resolver);
    assert!(
        res.is_ok(),
        "Expected format ref to resolve successfully: {:?}",
        res.err()
    );
}

/// Verifies DFDL §12.3.1 Table 33: when `dfdl:representation="binary"`,
/// `dfdl:lengthUnits` can only be `'bytes'` or `'bits'`, never `'characters'`.
///
/// Binary representations operate on raw bit/byte offsets and cannot meaningfully interpret
/// character-count units, even when a character encoding is in scope.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
#[test]
fn test_binary_representation_with_characters_length_units_rejected() {
    // Arrange: binary xs:int declaring `lengthUnits="characters"`.
    let xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="characters" length="4"/>
        <xs:element name="root" type="xs:int"/>
    </xs:schema>"#;
    // Act: attempt compilation of binary element with character length units.
    let res = SchemaCompiler::compat().compile_str(xml);
    // Assert: fails with binary lengthUnits validation error.
    assert!(res.is_err());
    let err = res.unwrap_err();
    assert!(
        alloc::format!("{:?}", err)
            .contains("cannot be 'characters' when dfdl:representation is 'binary'"),
        "Unexpected error: {:?}",
        err
    );
}

/// Verifies DFDL §12.3.4: nested `dfdl:lengthKind="prefixed"` (`prefixLengthType`
/// itself having `lengthKind="prefixed"`) with nesting depth > 1 is rejected at compile time.
///
/// A `prefixLengthType` simple type may use `explicit`, `delimited`, `implicit`, etc.,
/// but chaining `prefixed` inside another `prefixed` length prefix is disallowed.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
#[test]
fn test_nested_prefixed_depth_validation() {
    // Arrange: depth-2 chain `root -> nest1 -> nest2 -> nest3` is allowed under Level 3
    // (bounded at MAX_PREFIX_LENGTH_NESTING_DEPTH = 8).
    let xml_ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:ex="http://example.com" targetNamespace="http://example.com">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="utf-8"/>
        <xs:simpleType name="nest3" dfdl:lengthKind="explicit" dfdl:length="2">
            <xs:restriction base="xs:integer"/>
        </xs:simpleType>
        <xs:simpleType name="nest2" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:nest3">
            <xs:restriction base="xs:integer"/>
        </xs:simpleType>
        <xs:simpleType name="nest1" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:nest2">
            <xs:restriction base="xs:integer"/>
        </xs:simpleType>
        <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:nest1"/>
    </xs:schema>"#;
    assert!(
        SchemaCompiler::compat().compile_str(xml_ok).is_ok(),
        "depth-2 nested prefixed chain should compile under MAX_PREFIX_LENGTH_NESTING_DEPTH=8"
    );

    // Arrange: chain exceeding MAX_PREFIX_LENGTH_NESTING_DEPTH = 8 must raise SDE.
    let mut types = alloc::string::String::from(
        r#"<xs:simpleType name="n0" dfdl:lengthKind="explicit" dfdl:length="2"><xs:restriction base="xs:integer"/></xs:simpleType>"#,
    );
    for i in 1..=9 {
        types.push_str(&alloc::format!(
            r#"<xs:simpleType name="n{i}" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:n{}"><xs:restriction base="xs:integer"/></xs:simpleType>"#,
            i - 1
        ));
    }
    let xml_deep = alloc::format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:ex="http://example.com" targetNamespace="http://example.com">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="utf-8"/>
            {types}
            <xs:element name="root" type="xs:string" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="ex:n9"/>
        </xs:schema>"#
    );
    let res_deep = SchemaCompiler::compat().compile_str(&xml_deep);
    assert!(
        res_deep.is_err(),
        "depth > 8 nested prefixed chain must raise SDE"
    );
    let err = res_deep.unwrap_err();
    let err_dbg = alloc::format!("{err:?}");
    assert!(
        err_dbg.contains("Nested dfdl:lengthKind")
            && err_dbg.contains("exceeds maximum nesting depth 8"),
        "Unexpected error: {err_dbg}"
    );
}

/// Verifies that `is_known_layer` recognizes built-in standard/extension layers and
/// registered test-suite layers while rejecting unknown or empty layer names.
///
/// Calls `dfdl_layers::init()` first to ensure built-in global layers are registered,
/// then probes byte-swapping, compression, Base64/IMF framing, AIS armoring, checksum,
/// boundary-mark, and TDML test layers alongside negative unregistered inputs.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[test]
fn test_is_known_layer_validation() {
    // Initialize built-in DFDL layer registry before checking known names.
    dfdl_layers::init();
    let compiler = SchemaCompiler::new();
    let is_known_layer = |name: &str| compiler.is_known_layer(name);

    // Group 1: standard Daffodil byte-order and framing extension layers.
    assert!(is_known_layer("fourByteSwap"));
    assert!(is_known_layer("twoByteSwap"));
    assert!(is_known_layer("byteSwap"));
    assert!(is_known_layer("gzip"));
    assert!(is_known_layer("base64_MIME"));
    assert!(is_known_layer("lineFolded_IMF"));
    assert!(is_known_layer("aisPayloadArmoring"));
    assert!(is_known_layer("ais:aisPayloadArmor"));
    assert!(is_known_layer("IPv4Checksum"));
    assert!(is_known_layer("checkDigit"));
    assert!(is_known_layer("bm:boundaryMark"));

    // Group 2: TDML/test-suite diagnostic layers used by conformance suites.
    assert!(is_known_layer("tl:stlBombOutLayer"));
    assert!(is_known_layer("tl:stlOk1"));
    assert!(is_known_layer("tl:stlOk2"));
    assert!(is_known_layer("tl:stlOk3"));
    assert!(is_known_layer("tl:stlOk4"));
    assert!(is_known_layer("tl:allTypesLayer"));

    // Group 3: unknown, unregistered, or empty layer identifiers must return `false`.
    assert!(!is_known_layer("stlBadNotInMETAINFServices"));
    assert!(!is_known_layer("nonExistentCustomLayer"));
    assert!(!is_known_layer(""));
    assert_eq!(
        super::DEFAULT_MAX_SCHEMA_BYTES,
        dfdl_core::limits::ResourceLimits::default().max_schema_bytes
    );
}

/// Verifies multi-level chameleon `<xs:include>` chains (`base.xsd` <- `mid.xsd` <- `schema_a`
/// and `schema_b`) across two separate target namespaces compiled sequentially by the same
/// `SchemaCompiler` instance.
///
/// Ensures that including a no-namespace schema hierarchy into `http://nsA.com` does not
/// pollute or collide with re-including the same files into `http://nsB.com`, and that
/// unqualified references (`ref="BaseFmt"`) inside intermediate chameleon schemas resolve
/// cleanly within each adopting namespace.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
/// - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070)
#[test]
fn test_nested_chameleon_includes_with_multiple_namespaces() {
    // Leaf chameleon schema defining `BaseFmt` with no targetNamespace.
    let chameleon_base = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="BaseFmt">
        <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="utf-8"/>
      </dfdl:defineFormat>
    </xs:appinfo>
  </xs:annotation>
</xs:schema>"#;

    // Middle chameleon schema including `base.xsd` and referencing unqualified `BaseFmt`.
    let chameleon_mid = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
  <xs:include schemaLocation="base.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:defineFormat name="MidFmt">
        <dfdl:format ref="BaseFmt" lengthKind="delimited"/>
      </dfdl:defineFormat>
    </xs:appinfo>
  </xs:annotation>
</xs:schema>"#;

    // First consumer schema adopting `mid.xsd` into `http://nsA.com`.
    let schema_a = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:nsA="http://nsA.com"
           targetNamespace="http://nsA.com">
  <xs:include schemaLocation="mid.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format ref="nsA:MidFmt"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="rootA" type="xs:string"/>
</xs:schema>"#;

    // Second consumer schema adopting the same `mid.xsd` into `http://nsB.com`.
    let schema_b = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:nsB="http://nsB.com"
           targetNamespace="http://nsB.com">
  <xs:include schemaLocation="mid.xsd"/>
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format ref="nsB:MidFmt"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="rootB" type="xs:string"/>
</xs:schema>"#;

    // Arrange: shared compiler and mutable in-memory schema resolver serving both includes.
    let compiler = SchemaCompiler::compat();
    let mut resolver = |loc: &str| -> Option<String> {
        match loc {
            "base.xsd" => Some(alloc::string::String::from(chameleon_base)),
            "mid.xsd" => Some(alloc::string::String::from(chameleon_mid)),
            _ => None,
        }
    };

    // Act & Assert 1: compile schema A into namespace `nsA`, verifying `nsA:MidFmt` -> `BaseFmt`.
    let compiled_a = compiler.compile_str_with_resolver(schema_a, &mut resolver);
    assert!(
        compiled_a.is_ok(),
        "Schema A compilation failed: {:?}",
        compiled_a.err()
    );

    // Act & Assert 2: compile schema B into namespace `nsB`. Chameleon base and mid must be
    // re-included cleanly into `nsB` without collision or missing `BaseFmt`.
    let compiled_b = compiler.compile_str_with_resolver(schema_b, &mut resolver);
    assert!(
        compiled_b.is_ok(),
        "Schema B compilation failed: {:?}",
        compiled_b.err()
    );
}

/// Verifies that `SchemaCompiler` builder methods, `XmlReaderLimits` propagation, and
/// explicit `UnqualifiedPathStepPolicy::NoNamespace` configuration behave consistently.
///
/// # Invariants Checked
///
/// - Builder methods mutate the corresponding compiler flags (`escalate_warnings`,
///   `unqualified_path_step_policy_explicit`, `max_hex_binary_length_in_bytes`,
///   `invalid_restriction_policy`) and preserve `XmlReaderLimits`.
/// - Explicitly selecting `UnqualifiedPathStepPolicy::NoNamespace` is never silently
///   overridden by a schema's `targetNamespace` during HIR lowering.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
#[test]
fn test_schema_compiler_tunables_and_builder_methods() {
    // Arrange: construct custom XML reader limits to verify propagation.
    let limits = XmlReaderLimits {
        max_depth: 32,
        max_attributes: 50,
        max_token_length: 4096,
        max_entity_expansion_bytes: 16384,
        strict_namespaces: true,
    };
    // Act: chain every compiler builder tunable onto `SchemaCompiler::with_limits`.
    let compiler = SchemaCompiler::compat_with_limits(limits)
        .with_escalate_warnings(true)
        .with_unqualified_path_step_policy(UnqualifiedPathStepPolicy::PreferDefaultNamespace)
        .with_max_hex_binary_length_in_bytes(Some(256))
        .with_invalid_restriction_policy(InvalidRestrictionPolicy::Error);

    // Assert: verify each tunable field and explicit-policy flag took effect.
    assert!(compiler.escalate_warnings);
    assert!(compiler.unqualified_path_step_policy_explicit);
    assert_eq!(
        compiler.unqualified_path_step_policy,
        UnqualifiedPathStepPolicy::PreferDefaultNamespace
    );
    assert_eq!(compiler.max_hex_binary_length_in_bytes, Some(256));
    assert_eq!(
        compiler.invalid_restriction_policy,
        InvalidRestrictionPolicy::Error
    );
    assert_eq!(compiler.limits.max_depth, 32);

    // Arrange 2: build a compiler with explicit NoNamespace policy and compile a namespaced schema.
    let explicit_no_ns_compiler = SchemaCompiler::compat()
        .with_unqualified_path_step_policy(UnqualifiedPathStepPolicy::NoNamespace);
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   targetNamespace="urn:test:ns"
                   xmlns:tns="urn:test:ns">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Act 2: lower the schema and verify targetNamespace did not override NoNamespace.
    let compiled = explicit_no_ns_compiler.compile_str(schema_xml).unwrap();
    assert_eq!(
        compiled.unqualified_path_step_policy(),
        UnqualifiedPathStepPolicy::NoNamespace
    );
}

/// Verifies that `dfdl:defineVariable` with `defaultValue` unescapes a leading `{{`
/// brace escape to a literal `{` instead of treating it as a DFDL expression.
///
/// Checks both `"{{"` -> `"{"` and `"{{}"` -> `"{}"` to confirm only the leading DFDL
/// expression escape marker is stripped while subsequent braces remain literal.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080)
#[test]
fn test_define_variable_unescapes_leading_double_brace() {
    // Arrange: variables whose `defaultValue` begins with escaped `{{`.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineVariable name="v1" type="xs:string" defaultValue="{{"/>
            <dfdl:defineVariable name="v2" type="xs:string" defaultValue="{{}"/>
        </xs:appinfo></xs:annotation>
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // Act: compile to HIR to inspect the populated `VariableMap`.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str(schema_xml)
        .unwrap();
    // Assert 1: `"{{"` unescapes to single literal `"{"`.
    assert_eq!(
        compiled.variable_map().get_variable("v1"),
        Some(&dfdl_core::infoset::DfdlValue::String(String::from("{")))
    );
    // Assert 2: `"{{}"` unescapes to literal `"{}"`.
    assert_eq!(
        compiled.variable_map().get_variable("v2"),
        Some(&dfdl_core::infoset::DfdlValue::String(String::from("{}")))
    );
}

/// Verifies that a top-level `<dfdl:format>` parses child `<dfdl:property name="..."/>`
/// elements and compiles expression-valued properties (such as `separator`) onto the HIR.
///
/// DFDL §7.1 allows any DFDL format property to be written in element form as
/// `<dfdl:property name="...">...</dfdl:property>` inside `<dfdl:format>`. Here the
/// expression `{ fn:concat("1", "2") }` must be inherited by the root sequence and lowered
/// into `DfdlProp::Expression`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
#[test]
fn test_top_level_dfdl_format_parses_child_property_elements() {
    // Arrange: top-level <dfdl:format> specifying `separator` via <dfdl:property> expression.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   xmlns:fn="http://www.w3.org/2005/xpath-functions">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited">
            <dfdl:property name="separator"> { fn:concat("1", "2") } </dfdl:property>
        </dfdl:format>
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="e" type="xs:int" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // Act: compile schema to HIR and resolve the complex root element's sequence `TermId`.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str(schema_xml)
        .unwrap();
    let root_term = compiled.get_term(compiled.root_element_id()).unwrap();
    let seq_id = match &root_term.kind {
        TermKind::Element(el) => match el.type_ir {
            CompiledType::Complex(id) => Some(id),
            _ => None,
        },
        _ => None,
    };
    // Retrieve the lowered sequence term and inspect its `separator_prop`.
    let seq_term = compiled.get_term(seq_id.unwrap()).unwrap();
    // Assert: sequence inherited `separator_prop` as a compiled `DfdlProp::Expression`.
    assert!(
        matches!(
            seq_term.properties.separator_prop,
            Some(DfdlProp::Expression(_))
        ),
        "expected compiled expression separator_prop, got {:?}",
        seq_term.properties.separator_prop
    );
}

/// Verifies that HIR lowering handles deeply nested complex elements (> 32 term levels)
/// without hitting fixed recursion caps or stack exhaustion.
///
/// Builds 20 nested `<xs:element>` / `<xs:complexType>` / `<xs:sequence>` layers (resulting in
/// 41 alternating element and sequence `TermId` hops in the compiled HIR) ending in a binary
/// `xs:int` leaf, then walks the compiled HIR down to the leaf to confirm full structural fidelity.
///
/// # Normative References
///
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
#[test]
fn test_deeply_nested_complex_lowering_above_32_levels() {
    // Arrange: programmatically generate 20 nested complex element/sequence wrappers.
    let mut xml = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="binary" binaryNumberRep="binary" lengthUnits="bytes" lengthKind="explicit" length="1"/>"#,
    );
    // Open 20 nested complex element -> sequence layers (`n0` through `n19`).
    for i in 0..20 {
        xml.push_str(&alloc::format!(
            r#"<xs:element name="n{}"><xs:complexType><xs:sequence>"#,
            i
        ));
    }
    // Place the single scalar `xs:int` leaf at depth 20 (40 HIR terms below root).
    xml.push_str(r#"<xs:element name="leaf" type="xs:int"/>"#);
    // Close all 20 nested complex wrapper tags in reverse order.
    for _ in 0..20 {
        xml.push_str("</xs:sequence></xs:complexType></xs:element>");
    }
    xml.push_str("</xs:schema>");

    // Act: lower the schema into HIR and walk from the root down all 20 layers.
    let compiled = SchemaCompiler::compat().compile_hir_str(&xml).unwrap();
    let mut cur_id = compiled.root_element_id();
    for _ in 0..20 {
        // Resolve the current element's complex type sequence `TermId`.
        let term = compiled.get_term(cur_id).unwrap();
        let seq_id = match &term.kind {
            TermKind::Element(e) => match e.type_ir {
                CompiledType::Complex(id) => Some(id),
                _ => None,
            },
            _ => None,
        }
        .unwrap();
        // Advance `cur_id` to the sequence's sole member element for the next iteration.
        let seq_term = compiled.get_term(seq_id).unwrap();
        cur_id = match &seq_term.kind {
            TermKind::Sequence(seq) => *seq.members.first().unwrap(),
            _ => cur_id,
        };
    }
    // Assert: final descended term is the `xs:int` leaf element.
    let leaf = compiled.get_term(cur_id).unwrap();
    assert!(matches!(
        leaf.kind,
        TermKind::Element(ref e) if e.type_ir == CompiledType::Simple(DfdlSimpleType::Int)
    ));
}

/// Verifies that a nillable complex element with an empty `<xs:sequence/>` compiles cleanly
/// even when an unreferenced sibling element contains a `dfdl:hiddenGroupRef` sequence.
///
/// Exercises two edge cases together:
/// 1. A complex element marked `nillable="true"` (`dfdl:nilKind="literalValue"`,
///    `dfdl:nilValue="%ES;"`) may contain an empty `<xs:sequence/>` as its model group.
/// 2. Sibling global elements (`unusedInvalidSibling`) that are not reachable from the
///    selected root element (`validRoot`) do not trigger spurious hidden-group errors during
///    root-scoped compilation.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
#[test]
fn test_deferred_hiddengroupref_and_nillable_empty_sequence() {
    // Arrange: `validRoot` (selected as first global element) is nillable with empty sequence;
    // `unusedInvalidSibling` holds an unreferenced hiddenGroupRef sequence.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:group name="hg">
            <xs:sequence>
                <xs:element name="h" type="xs:int" dfdl:outputValueCalc="{ 1 }"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="validRoot" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="%ES;">
            <xs:complexType><xs:sequence/></xs:complexType>
        </xs:element>
        <xs:element name="unusedInvalidSibling">
            <xs:complexType><xs:sequence dfdl:hiddenGroupRef="hg"/></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile schema defaulting to first global element (`validRoot`).
    let compiled = SchemaCompiler::compat().compile_str(schema_xml);
    // Assert: compilation succeeds without failing on the unreferenced sibling.
    assert!(compiled.is_ok(), "unexpected error: {:?}", compiled.err());
}

/// Verifies emission of schema compilation warnings (`attributeFormDefault`, ignored
/// `dfdl:binaryNumberRep` on text elements) and suppression via `with_suppressed_warnings(["all"])`.
///
/// Also verifies that suppressing warnings with `"all"` prevents `with_escalate_warnings(true)`
/// from turning suppressed warnings into compilation errors.
///
/// # Normative References
///
/// - [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045)
#[test]
fn test_schema_warnings_emission_and_suppression() {
    // Arrange: schema triggers `attributeFormDefault` and ignored `binaryNumberRep` warnings
    // because `representation="text"` ignores binary-only formatting properties.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
                   attributeFormDefault="unqualified">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="2"/>
        <xs:element name="root" type="xs:int" dfdl:binaryNumberRep="binary"/>
    </xs:schema>"#;
    // Act 1: compile with default warning behavior and verify both warning strings appear.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str(schema_xml)
        .unwrap();
    assert!(compiled
        .warnings()
        .iter()
        .any(|w| w.contains("attributeFormDefault")));
    assert!(compiled
        .warnings()
        .iter()
        .any(|w| w.contains("binaryNumberRep") && w.contains("ignored")));

    // Act 2: suppress all warnings by `"all"` while enabling `escalate_warnings`;
    // suppressed warnings must be dropped before escalation checks run.
    let suppressed = SchemaCompiler::compat()
        .with_suppressed_warnings(alloc::vec![alloc::string::String::from("all")])
        .with_escalate_warnings(true)
        .compile_str(schema_xml)
        .unwrap();
    // Assert: compiled output retains zero emitted warnings.
    assert!(suppressed.warnings().is_empty());
}

/// Verifies emission of `FacetsContradict` warnings (when `<xs:enumeration>` values violate
/// `minLength`/`maxLength`) and duplicate sequence member name warnings.
///
/// Note that contradicting facets and duplicate sibling names within a `<xs:sequence>`
/// emit non-fatal schema warnings (unlike `<xs:choice>` UPA violations, which are errors).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
#[test]
fn test_facets_contradict_and_duplicate_sequence_member_warnings() {
    // Arrange: `dup` enumerates `"a"` (< minLength 2) and `"abcd"` (> maxLength 3),
    // and appears twice in the same `<xs:sequence>`.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="explicit" length="1"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="dup">
                        <xs:simpleType>
                            <xs:restriction base="xs:string">
                                <xs:enumeration value="a"/>
                                <xs:enumeration value="abcd"/>
                                <xs:minLength value="2"/>
                                <xs:maxLength value="3"/>
                            </xs:restriction>
                        </xs:simpleType>
                    </xs:element>
                    <xs:element name="dup" type="xs:string"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile schema to HIR so all warnings are collected.
    let compiled = SchemaCompiler::compat()
        .compile_hir_str(schema_xml)
        .unwrap();
    // Assert 1: FacetsContradict warning emitted for enumeration `"a"` violating `minLength`.
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|w| w.contains("FacetsContradict")
                && w.contains("'a'")
                && w.contains("minLength")),
        "warnings: {:?}",
        compiled.warnings()
    );
    // Assert 2: FacetsContradict warning emitted for enumeration `"abcd"` violating `maxLength`.
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|w| w.contains("FacetsContradict")
                && w.contains("'abcd'")
                && w.contains("maxLength")),
        "warnings: {:?}",
        compiled.warnings()
    );
    // Assert 3: duplicate sequence sibling name warning emitted for `dup`.
    assert!(
        compiled
            .warnings()
            .iter()
            .any(|w| w.contains("Two or more members")
                && w.contains("same name")
                && w.contains("dup")),
        "warnings: {:?}",
        compiled.warnings()
    );
}

/// Verifies two delimiter/property-scoping rejections:
/// 1. Specifying `dfdl:separator` on both `<xs:group ref="g"/>` and the referenced `<xs:sequence>`
///    is rejected as a property overlap SDE.
/// 2. Using `%WSP*;` as a standalone `dfdl:terminator` is rejected because `%WSP*;` may match
///    zero characters.
///
/// Per DFDL property scoping rules, a group reference and the model group inside its
/// referenced `<xs:group>` definition are combined in the same scope and may not define
/// overlapping DFDL properties.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
#[test]
fn test_group_ref_property_overlap_and_standalone_wsp_star_rejected() {
    // Case 1: group ref (`dfdl:separator="||"`) and target sequence (`dfdl:separator=","`) overlap.
    let overlap_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:group name="g">
            <xs:sequence dfdl:separator=",">
                <xs:element name="a" type="xs:string"/>
            </xs:sequence>
        </xs:group>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:group ref="g" dfdl:separator="||"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act & Assert 1: fails with property Overlap error.
    let err = SchemaCompiler::compat()
        .compile_str(overlap_xml)
        .unwrap_err();
    assert!(
        err.message.as_str().contains("Overlap"),
        "unexpected: {}",
        err
    );

    // Case 2: standalone `%WSP*;` in `dfdl:terminator` can match empty and is disallowed.
    let wsp_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="root" type="xs:string" dfdl:terminator="%WSP*;"/>
    </xs:schema>"#;
    // Act & Assert 2: fails citing `%WSP*;` terminator restriction.
    let wsp_err = SchemaCompiler::compat().compile_str(wsp_xml).unwrap_err();
    assert!(
        wsp_err.message.as_str().contains("%WSP*;"),
        "unexpected: {}",
        wsp_err
    );
}

/// Ensures an explicit `target_root` that matches no declared global element returns a
/// `SchemaDefinition` error instead of silently falling back to the first top-level element.
///
/// Also checks that `Some("beta")` selects the second global element and `None` defaults
/// to the first global element (`alpha`).
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
#[test]
fn test_missing_explicit_root_returns_schema_definition_error() {
    // Arrange: schema declaring two top-level global elements `alpha` and `beta`.
    let schema_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                   xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format byteOrder="bigEndian" representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="alpha" type="xs:string"/>
        <xs:element name="beta" type="xs:string"/>
    </xs:schema>"#;

    // Case 1: unknown explicit root `"gamma"` must fail with `SchemaDefinition` naming `'gamma'`.
    let missing_res = SchemaCompiler::compat().compile_str_with_root(schema_xml, Some("gamma"));
    assert!(missing_res.is_err(), "expected missing explicit root error");
    // Verify the error kind and exact missing-root diagnostic message.
    if let Err(err) = missing_res {
        assert_eq!(err.kind, dfdl_core::error::DFDLErrorKind::SchemaDefinition);
        assert!(
            err.message
                .as_str()
                .contains("No global element found matching root 'gamma'"),
            "unexpected error: {}",
            err
        );
    }

    // Case 2: explicit match `"beta"` selects the requested second global element in HIR.
    let beta_res = SchemaCompiler::compat().compile_hir_str_with_root(schema_xml, Some("beta"));
    assert!(
        beta_res.is_ok(),
        "beta should compile: {:?}",
        beta_res.err()
    );
    // Inspect the HIR root element to verify `"beta"` was selected instead of `"alpha"`.
    if let Ok(compiled_beta) = beta_res {
        let beta_root = compiled_beta.get_term(compiled_beta.root_element_id());
        assert!(matches!(
            beta_root.map(|t| &t.kind),
            Some(dfdl_hir::ir::TermKind::Element(el)) if el.name.local_name == "beta"
        ));
    }

    // Case 3: default (`None`) continues to select the first top-level element (`alpha`).
    let default_res = SchemaCompiler::compat().compile_hir_str_with_root(schema_xml, None);
    assert!(
        default_res.is_ok(),
        "default root should compile: {:?}",
        default_res.err()
    );
    // Confirm the HIR root element defaults to `"alpha"` when no explicit root is specified.
    if let Ok(compiled_default) = default_res {
        let default_root = compiled_default.get_term(compiled_default.root_element_id());
        assert!(matches!(
            default_root.map(|t| &t.kind),
            Some(dfdl_hir::ir::TermKind::Element(el)) if el.name.local_name == "alpha"
        ));
    }
}

/// Verifies that `dfdl:occursCountKind="stopValue"` requires a non-empty
/// `dfdl:occursStopValue` property (DFDL §16.1.5).
///
/// Without at least one stop-value token, a `stopValue`-terminated array has no sentinel
/// condition to end repetition during parsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
#[test]
fn test_occurs_count_kind_stop_value_requires_non_empty_stop_value() {
    let compiler = SchemaCompiler::compat();
    // Arrange: unbounded array with `occursCountKind="stopValue"` omitting `occursStopValue`.
    let missing_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="item" type="xs:string" maxOccurs="unbounded"
                                dfdl:occursCountKind="stopValue" dfdl:terminator=","/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // Act: compile invalid stopValue array declaration.
    let res = compiler.compile_str(missing_xml);
    // Assert: fails with SchemaDefinition error.
    assert!(res.is_err());
    let err = res.err().map(|e| e.kind);
    assert_eq!(err, Some(dfdl_core::error::DFDLErrorKind::SchemaDefinition));
}

/// Verifies that invalid `dfdl:useNilForDefault` values (anything other than `"yes"` or
/// `"no"`) produce a `SchemaDefinition` error.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
#[test]
fn test_use_nil_for_default_invalid_rejected() {
    let compiler = SchemaCompiler::compat();
    // Arrange: nillable element with invalid boolean `dfdl:useNilForDefault="maybe"`.
    let bad_xml = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="item" type="xs:string" nillable="true" dfdl:nilValue="-" dfdl:useNilForDefault="maybe"/>
    </xs:schema>"#;
    // Act: compile nillable element with invalid `useNilForDefault`.
    let res = compiler.compile_str(bad_xml);
    // Assert: rejected with SchemaDefinition error.
    assert!(res.is_err());
    let err = res.err().map(|e| e.kind);
    assert_eq!(err, Some(dfdl_core::error::DFDLErrorKind::SchemaDefinition));
}

/// Verifies five P2 schema validation hardening rules in a combined regression test:
/// 1. `<dfdl:defineFormat ref="..."/>` is rejected (`ref` belongs on the child `<dfdl:format>`).
/// 2. Setting the same DFDL property as both an attribute and a child `<dfdl:property>` on
///    `<dfdl:format>` is rejected as a duplicate definition.
/// 3. `xs:hexBinary` with `dfdl:lengthKind="delimited"` and omitted encoding (which defaults
///    to `UTF-8` rather than single-byte `ISO-8859-1`) is rejected because delimited hexBinary
///    requires a fixed single-byte encoding.
/// 4. `<xs:choice dfdl:choiceLengthKind="explicit">` without `dfdl:choiceLength` is rejected.
/// 5. `PrefixLengthDescriptor.is_signed` is preserved as `true` when `dfdl:prefixLengthType`
///    references a user-defined simple type restricting `xs:long`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
#[test]
fn test_p2_schema_validation_hardening() {
    let compiler = SchemaCompiler::compat();

    // Case 1: <dfdl:defineFormat ref="..."/> is invalid; `ref` must appear on child <dfdl:format>.
    let define_fmt_ref = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:defineFormat name="F1"><dfdl:format representation="text"/></dfdl:defineFormat>
            <dfdl:defineFormat name="F2" ref="F1"><dfdl:format/></dfdl:defineFormat>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    // Assert: rejected with SDE.
    assert!(compiler.compile_str(define_fmt_ref).is_err());

    // Case 2: duplicate property specified both as attribute and child <dfdl:property> in <dfdl:format>.
    let dup_fmt_prop = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="text" separator=",">
                <dfdl:property name="separator">;</dfdl:property>
            </dfdl:format>
        </xs:appinfo></xs:annotation>
        <xs:element name="r" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="1"/>
    </xs:schema>"#;
    // Assert: conflicting separator definitions are rejected.
    assert!(compiler.compile_str(dup_fmt_prop).is_err());

    // Case 3: xs:hexBinary with lengthKind="delimited" and omitted encoding defaults to UTF-8
    // rather than ISO-8859-1, violating delimited hexBinary single-byte encoding rules.
    let hex_delim = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" lengthUnits="bytes"/>
        <xs:element name="r" type="xs:hexBinary" dfdl:lengthKind="delimited" dfdl:terminator=";"/>
    </xs:schema>"#;
    // Assert: rejected when ISO-8859-1 is not in effect.
    assert!(compiler.compile_str(hex_delim).is_err());

    // Case 4: choiceLengthKind="explicit" without dfdl:choiceLength on <xs:choice>.
    let choice_no_len = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="text" encoding="US-ASCII" lengthKind="delimited"/>
        <xs:element name="r"><xs:complexType><xs:choice dfdl:choiceLengthKind="explicit">
            <xs:element name="a" type="xs:string"/>
        </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    // Assert: rejected for missing explicit choiceLength.
    assert!(compiler.compile_str(choice_no_len).is_err());

    // Case 5: PrefixLengthDescriptor preserves `is_signed == true` for a user-defined simpleType
    // restricting `xs:long` (5-byte big-endian signed prefix length).
    let signed_plt = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
        <dfdl:format representation="binary" byteOrder="bigEndian" lengthUnits="bytes"/>
        <xs:simpleType name="myFiveByteSignedInt" dfdl:lengthKind="explicit" dfdl:length="5">
            <xs:restriction base="xs:long"/>
        </xs:simpleType>
        <xs:element name="r" type="xs:string" dfdl:encoding="US-ASCII" dfdl:lengthKind="prefixed" dfdl:prefixLengthType="myFiveByteSignedInt"/>
    </xs:schema>"#;
    // Act: compile to HIR to inspect the resolved `PrefixLengthDescriptor`.
    let compiled = compiler.compile_hir_str(signed_plt);
    assert!(
        compiled.is_ok(),
        "signed custom prefixLengthType failed: {:?}",
        compiled.err()
    );
    // Assert: verify `is_signed` propagated from `xs:long` base type onto root's prefix descriptor.
    if let Ok(sch) = compiled {
        if let Some(root) = sch.root_term() {
            let is_signed = root
                .properties
                .prefix_length_type
                .as_ref()
                .is_some_and(|d| d.is_signed);
            assert!(is_signed, "expected PrefixLengthDescriptor.is_signed == true for user-defined xs:long subtype");
        }
    }
}

/// Verifies `SchemaCompiler::with_layer_registry` custom layer registration and strict
/// registry isolation.
///
/// Confirms three behaviors:
/// 1. A custom `Layer` (`myCustomLayer`) registered in an explicit `LayerRegistry` allows a
///    schema referencing `dfdlx:layerTransform="myCustomLayer"` to compile.
/// 2. Compiling that same schema with an empty explicit `LayerRegistry` fails with an
///    `"Unsupported layer transform"` error.
/// 3. Built-in global layers (such as `twoByteSwap`) are also rejected when an empty
///    explicit `LayerRegistry` is attached, proving isolation from the global registry.
///
/// # Normative References
///
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
#[test]
fn test_schema_compiler_with_layer_registry_isolation_and_custom_layer() {
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use dfdl_core::error::DFDLResult;
    use dfdl_core::kernel::layer::{Layer, LayerRegistry, LayerUnparseContext};

    /// Minimal no-op test `Layer` implementation registered under `"myCustomLayer"`.
    ///
    /// Used to verify compile-time layer name resolution against an isolated
    /// `LayerRegistry` without executing runtime byte transforms.
    struct CustomLayer;
    impl Layer for CustomLayer {
        /// Returns the layer transform identifier matched by `dfdlx:layerTransform`.
        ///
        /// # Returns
        ///
        /// The static layer name `"myCustomLayer"`.
        fn name(&self) -> &'static str {
            "myCustomLayer"
        }

        /// No-op unparse transform used solely to satisfy the `Layer` trait for compile checks.
        ///
        /// # Arguments
        ///
        /// - `_buffer`: Output byte buffer (unused in compile-time tests).
        /// - `_ctx`: Layer unparse context carrying layer parameters/variables (unused).
        ///
        /// # Returns
        ///
        /// Always returns `Ok(())`.
        fn unparse_transform(
            &self,
            _buffer: &mut Vec<u8>,
            _ctx: &mut LayerUnparseContext<'_>,
        ) -> DFDLResult<()> {
            Ok(())
        }
    }

    // Arrange: schema referencing `dfdlx:layerTransform="myCustomLayer"`.
    let custom_schema = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
  <xs:annotation>
    <xs:appinfo source="http://www.ogf.org/dfdl/">
      <dfdl:format representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"/>
    </xs:appinfo>
  </xs:annotation>
  <xs:element name="root">
    <xs:complexType>
      <xs:sequence dfdlx:layerTransform="myCustomLayer">
        <xs:element name="a" type="xs:string" dfdl:length="2"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    // Register `CustomLayer` inside a dedicated `LayerRegistry` instance.
    let mut reg = LayerRegistry::new();
    reg.register(Arc::new(CustomLayer));

    // Case 1: compiles when `myCustomLayer` is supplied via explicit `with_layer_registry`.
    assert!(SchemaCompiler::compat()
        .with_layer_registry(&reg)
        .compile_str(custom_schema)
        .is_ok());

    // Case 2: fails when an empty explicit `LayerRegistry` is attached.
    let empty_reg = LayerRegistry::new();
    let custom_err = SchemaCompiler::compat()
        .with_layer_registry(&empty_reg)
        .compile_str(custom_schema)
        .unwrap_err();
    // Assert: missing custom layer triggers an `"Unsupported layer transform"` SDE.
    assert!(
        alloc::format!("{}", custom_err).contains("Unsupported layer transform"),
        "expected unsupported layer error, got: {}",
        custom_err
    );

    // Case 3: fails for built-in global layers (`twoByteSwap`) when an empty explicit
    // `LayerRegistry` is attached, confirming explicit registries do not fall back globally.
    let global_layer_schema = custom_schema.replace("myCustomLayer", "twoByteSwap");
    let iso_err = SchemaCompiler::compat()
        .with_layer_registry(&empty_reg)
        .compile_str(&global_layer_schema)
        .unwrap_err();
    // Assert: global layer is rejected when isolated by an empty explicit registry.
    assert!(
        alloc::format!("{}", iso_err).contains("Unsupported layer transform"),
        "expected isolated SchemaCompiler to reject un-registered global layer, got: {}",
        iso_err
    );
}
