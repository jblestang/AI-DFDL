//! Unit tests for parser element coercion and `stringAsXml` validation.
//!
//! # Purpose
//! Verifies two cross-cutting parser element invariants in isolation from bitstream I/O:
//! 1. Streaming well-formed XML validation (`validate_string_as_xml`) for elements carrying
//!    `dfdlx:runtimeProperties="stringAsXml=true"`.
//! 2. DFDL expression type naming, `allowExpressionResultCoercion` compatibility checks,
//!    and `dfdl:inputValueCalc` (IVC) value coercion plus facet/range validation.
//!
//! # Architecture Role
//! Exercises `pub(in crate::element)` and `pub(crate)` helpers re-exported
//! through `crate::element` (wrapping `dfdl_kernel::shared::coercion` and
//! `checks::xml_validate`) without requiring full schema compilation or parser engine setup.
//!
//! # Key Invariants Tested
//! - XML validation enforces balanced local tag names, well-formed attributes, and XML 1.0
//!   predefined or numeric entities while rejecting undeclared general entities.
//! - Every `DfdlValue` and `DfdlSimpleType` variant maps to a non-empty diagnostic type name.
//! - IVC coercion enforces strict XSD 1.0 / XPath 2.0 lexical spaces, truncates decimals and
//!   finite floats toward zero before integer range checks, and rejects non-finite numbers
//!   (`NaN`, out-of-range values) and cross-family mismatches.
//!
//! # Normative References
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — DFDL simple types
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type promotion and coercion
//! - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — String properties (`stringAsXml`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — Well-formed XML documents and entities
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in datatype lexical spaces
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Constructor and casting semantics

use super::*;
use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
use dfdl_hir::ir::ResolvedProperties;

/// Verifies that `validate_string_as_xml` accepts a well-formed namespaced XML payload.
///
/// Exercises prefix-qualified root tags (`<p:root xmlns:p="...">`), nested child elements
/// with quoted attributes, and the predefined XML 1.0 `&amp;` entity in character data.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — Well-formed documents and predefined entities
/// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) — String representation properties
#[test]
fn test_validate_string_as_xml_valid() {
    // Arrange: well-formed namespaced XML fragment with attributes and `&amp;` entity.
    let xml =
        "<p:root xmlns:p=\"urn:payload\"><field foo=\"bar\">hello &amp; world</field></p:root>";
    // Assert: single-pass streaming validation succeeds with no diagnostics.
    assert!(validate_string_as_xml(xml, 128).is_ok());
}

/// Verifies that `validate_string_as_xml` rejects an unterminated attribute literal.
///
/// Confirms that missing the closing quote on `foo="...` surfaces a `Parse` error
/// prefixed with `"XML parsing error"`.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — Attribute value lexical grammar
#[test]
fn test_validate_string_as_xml_unclosed_attr() {
    // Arrange: `<field>` start tag whose `foo` attribute omits its closing double quote.
    let xml = "<field foo=\"unclosed attr>invalid xml</field>";
    // Act: run streaming XML validator.
    let res = validate_string_as_xml(xml, 128);
    // Assert: fails with a parse diagnostic mentioning `"XML parsing error"`.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(err.contains("XML parsing error"));
}

/// Verifies that `validate_string_as_xml` rejects undeclared named general entities.
///
/// Because `stringAsXml` does not load external DTDs, only the five XML 1.0 predefined
/// entities (`amp`, `lt`, `gt`, `quot`, `apos`) and numeric character references are valid.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — Predefined and declared general entities
#[test]
fn test_validate_string_as_xml_undeclared_entity() {
    // Arrange: element text referencing an undeclared `&name;` entity without a DTD.
    let xml = "<p:root xmlns:p=\"urn:test\"><field>&name;</field></p:root>";
    // Act: run streaming XML validator.
    let res = validate_string_as_xml(xml, 128);
    // Assert: entity scanner reports an undeclared entity error.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(
        err.to_ascii_lowercase().contains("entity") && err.contains("name"),
        "unexpected error: {err}"
    );
}

/// Verifies that `validate_string_as_xml` rejects improperly nested closing tags.
///
/// Confirms that closing `<field>` with `</wrong>` fails with a parse diagnostic.
///
/// # Normative References
/// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) — Element start/end tag matching
#[test]
fn test_validate_string_as_xml_mismatched_tag() {
    // Arrange: `<field>` closed by a mismatched `</wrong>` end tag inside `<root>`.
    let xml = "<root><field>value</wrong></root>";
    // Act: run streaming XML validator.
    let res = validate_string_as_xml(xml, 128);
    // Assert: tag stack check fails with a mismatched closing tag error.
    assert!(res.is_err());
    let err = alloc::format!("{}", res.unwrap_err());
    assert!(
        err.to_ascii_lowercase().contains("mismatch") || err.contains("expected"),
        "unexpected error: {err}"
    );
}

/// Verifies `AUD-B03` protections: `<!DOCTYPE>`, multiple roots, mismatched prefixes,
/// duplicate attributes, and `max_depth` (`ImplementationLimit` / `LimitKind::XmlLimit`).
#[test]
fn test_validate_string_as_xml_aud_b03_hardening() {
    assert!(validate_string_as_xml("<!DOCTYPE a><a/>", 128).is_err());
    assert!(validate_string_as_xml("<a/><b/>", 128).is_err());
    assert!(
        validate_string_as_xml("<p:a xmlns:p=\"urn:1\" xmlns:q=\"urn:1\"></q:a>", 128).is_err()
    );
    assert!(validate_string_as_xml("<a x=\"1\" x=\"2\"/>", 128).is_err());
    let err = validate_string_as_xml("<a><a><a></a></a></a>", 2).unwrap_err();
    assert_eq!(
        err.class(),
        dfdl_core::ErrorClass::ImplementationLimit(dfdl_core::LimitKind::XmlLimit)
    );
}

/// Verifies type-name mappings, expression coercion rules, and IVC value conversions.
///
/// Exercises four layers of DFDL value handling:
/// 1. Non-empty diagnostic names for every `DfdlValue` and `DfdlSimpleType` variant.
/// 2. `validate_expression_result_coercion` widening vs. disallowed implicit narrowing
///    when `dfdl:allowExpressionResultCoercion` is `false`.
/// 3. `coerce_and_validate_ivc_value` numeric, boolean, hexBinary, decimal, and string
///    conversions together with `minExclusive`/`minInclusive` and `xs:nonNegativeInteger` checks.
/// 4. Strict XSD 1.0 / XPath 2.0 lexical rules, truncation toward zero for floats and
///    decimals, and rejection of `NaN`, out-of-range floats, and invalid calendar strings.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple types
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Type coercion
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `dfdl:inputValueCalc`
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Lexical and value spaces
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Numeric truncation and casting rules
#[test]
fn test_ivc_coercion_and_type_names() {
    // 1. All DfdlValue and DfdlSimpleType variants formatting
    // Construct one representative value per `DfdlValue` variant to ensure exhaustive name coverage.
    let vals = [
        DfdlValue::String("s".into()),
        DfdlValue::Int(1),
        DfdlValue::Long(2),
        DfdlValue::Short(3),
        DfdlValue::Byte(4),
        DfdlValue::UnsignedLong(5),
        DfdlValue::UnsignedInt(6),
        DfdlValue::UnsignedShort(7),
        DfdlValue::UnsignedByte(8),
        DfdlValue::Boolean(true),
        DfdlValue::Float(1.0),
        DfdlValue::Double(2.0),
        DfdlValue::HexBinary(alloc::vec![0xAA]),
        DfdlValue::DateTime("2026-10-08T00:00:00".into()),
        DfdlValue::Date("2026-10-08".into()),
        DfdlValue::Time("00:00:00".into()),
        DfdlValue::Decimal("12.34".into()),
    ];
    // Enumerate all `DfdlSimpleType` variants that map to static schema type names.
    let types = [
        DfdlSimpleType::String,
        DfdlSimpleType::Int,
        DfdlSimpleType::Long,
        DfdlSimpleType::Short,
        DfdlSimpleType::Byte,
        DfdlSimpleType::UnsignedLong,
        DfdlSimpleType::UnsignedInt,
        DfdlSimpleType::UnsignedShort,
        DfdlSimpleType::UnsignedByte,
        DfdlSimpleType::Boolean,
        DfdlSimpleType::Float,
        DfdlSimpleType::Double,
        DfdlSimpleType::HexBinary,
        DfdlSimpleType::DateTime,
        DfdlSimpleType::Date,
        DfdlSimpleType::Time,
        DfdlSimpleType::Decimal,
    ];
    // Verify every `DfdlValue` variant returns a non-empty diagnostic name.
    for v in &vals {
        assert!(!dfdl_value_type_name(v).is_empty());
    }
    // Verify every `DfdlSimpleType` variant returns a non-empty diagnostic name.
    for t in &types {
        assert!(!dfdl_simple_type_name(t).is_empty());
    }

    // 2. validate_expression_result_coercion compatibility & errors
    // Same-type and signed integer widening (`Byte` -> `Short`/`Int`, `Short` -> `Int`,
    // `Int` -> `Long`, `Long` -> `Integer`, `UnsignedInt` -> `NonNegativeInteger`) are allowed;
    // `Double` -> `Decimal` and `String` -> `Int` require explicit XPath casts.
    assert!(validate_expression_result_coercion(&DfdlValue::Int(1), &DfdlSimpleType::Int).is_ok());
    assert!(validate_expression_result_coercion(&DfdlValue::Int(1), &DfdlSimpleType::Long).is_ok());
    assert!(
        validate_expression_result_coercion(&DfdlValue::Short(1), &DfdlSimpleType::Int).is_ok()
    );
    assert!(validate_expression_result_coercion(&DfdlValue::Byte(1), &DfdlSimpleType::Int).is_ok());
    assert!(
        validate_expression_result_coercion(&DfdlValue::Byte(1), &DfdlSimpleType::Short).is_ok()
    );
    assert!(
        validate_expression_result_coercion(&DfdlValue::Double(1.0), &DfdlSimpleType::Decimal)
            .is_err()
    );
    assert!(
        validate_expression_result_coercion(&DfdlValue::Long(1), &DfdlSimpleType::Integer).is_ok()
    );
    assert!(validate_expression_result_coercion(
        &DfdlValue::UnsignedInt(1),
        &DfdlSimpleType::NonNegativeInteger
    )
    .is_ok());
    assert!(validate_expression_result_coercion(
        &DfdlValue::String("x".into()),
        &DfdlSimpleType::Int
    )
    .is_err());

    // 3. coerce_and_validate_ivc_value conversions
    // Start with default facets (no `min_exclusive` / `min_inclusive` bounds).
    let mut props = ResolvedProperties::default();
    // Primitive `Int` promotes losslessly to `Double`, and `0`/`1` map to `Boolean`, while `5` fails.
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(42), &DfdlSimpleType::Double, &props)
            .unwrap(),
        DfdlValue::Double(42.0)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(0), &DfdlSimpleType::Boolean, &props)
            .unwrap(),
        DfdlValue::Boolean(false)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(1), &DfdlSimpleType::Boolean, &props)
            .unwrap(),
        DfdlValue::Boolean(true)
    );
    assert!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(5), &DfdlSimpleType::Boolean, &props)
            .is_err()
    );

    // Facet min_exclusive on Integer and non-negative enforcement on NonNegativeInteger
    // Setting `min_exclusive = "0"` models `xs:positiveInteger`, rejecting `0` and `-1`.
    props.facets.min_exclusive = Some("0".into());
    assert!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(0), &DfdlSimpleType::Integer, &props)
            .is_err()
    );
    assert!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(-1), &DfdlSimpleType::Integer, &props)
            .is_err()
    );

    // `NonNegativeInteger` rejects negative signed ints and negative floats regardless of facet state.
    props.facets.min_exclusive = None;
    props.facets.min_inclusive = Some("0".into());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Int(-5),
        &DfdlSimpleType::NonNegativeInteger,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Long(-5),
        &DfdlSimpleType::NonNegativeInteger,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Double(-5.0),
        &DfdlSimpleType::NonNegativeInteger,
        &props
    )
    .is_err());

    // HexBinary from hex string
    // Valid even-length hex digits decode to raw bytes; non-hex characters fail with a parse error.
    props.facets.min_inclusive = None;
    let hex_coerced = coerce_and_validate_ivc_value(
        &DfdlValue::String("ABCD".into()),
        &DfdlSimpleType::HexBinary,
        &props,
    )
    .unwrap();
    assert_eq!(hex_coerced, DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]));
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("XYZ".into()),
        &DfdlSimpleType::HexBinary,
        &props
    )
    .is_err());

    // Cross-float and string parsing
    // Verify `Float` <-> `Double` widening/narrowing and decimal-integer string parsing across all
    // signed (`Int`, `Long`, `Short`, `Byte`) and unsigned (`UnsignedLong`..`UnsignedByte`) targets.
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Float(1.5), &DfdlSimpleType::Double, &props)
            .unwrap(),
        DfdlValue::Double(1.5)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Double(2.5), &DfdlSimpleType::Float, &props)
            .unwrap(),
        DfdlValue::Float(2.5)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("100".into()),
            &DfdlSimpleType::Int,
            &props
        )
        .unwrap(),
        DfdlValue::Int(100)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("200".into()),
            &DfdlSimpleType::Long,
            &props
        )
        .unwrap(),
        DfdlValue::Long(200)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("300".into()),
            &DfdlSimpleType::Short,
            &props
        )
        .unwrap(),
        DfdlValue::Short(300)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("50".into()),
            &DfdlSimpleType::Byte,
            &props
        )
        .unwrap(),
        DfdlValue::Byte(50)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("1000".into()),
            &DfdlSimpleType::UnsignedLong,
            &props
        )
        .unwrap(),
        DfdlValue::UnsignedLong(1000)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("2000".into()),
            &DfdlSimpleType::UnsignedInt,
            &props
        )
        .unwrap(),
        DfdlValue::UnsignedInt(2000)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("3000".into()),
            &DfdlSimpleType::UnsignedShort,
            &props
        )
        .unwrap(),
        DfdlValue::UnsignedShort(3000)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("150".into()),
            &DfdlSimpleType::UnsignedByte,
            &props
        )
        .unwrap(),
        DfdlValue::UnsignedByte(150)
    );

    // Decimal to Float and Double
    // `Decimal` strings parse to IEEE-754 `f32` and `f64` values.
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Decimal("12.5".into()),
            &DfdlSimpleType::Float,
            &props
        )
        .unwrap(),
        DfdlValue::Float(12.5)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Decimal("12.5".into()),
            &DfdlSimpleType::Double,
            &props
        )
        .unwrap(),
        DfdlValue::Double(12.5)
    );

    // Long and Int to Decimal
    // Signed `Long` and `Int` format directly into canonical `Decimal` lexical strings.
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Long(123), &DfdlSimpleType::Decimal, &props)
            .unwrap(),
        DfdlValue::Decimal("123".into())
    );
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(456), &DfdlSimpleType::Decimal, &props)
            .unwrap(),
        DfdlValue::Decimal("456".into())
    );

    // UnsignedLong negative rejection
    // Negative lexical strings must be rejected for `xs:unsignedLong`.
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("-50".into()),
        &DfdlSimpleType::UnsignedLong,
        &props
    )
    .is_err());

    // Double/Float to signed and unsigned integer IVC coercion
    // Finite floats truncate toward zero; `2^63` fits in `UnsignedLong`, whereas negative,
    // overflowing (`1.0e20`), and `NaN` values must fail with range/parse errors.
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Double(10.0), &DfdlSimpleType::Int, &props)
            .unwrap(),
        DfdlValue::Int(10)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Float(7.5), &DfdlSimpleType::Short, &props)
            .unwrap(),
        DfdlValue::Short(7)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Double(9_223_372_036_854_775_808.0),
            &DfdlSimpleType::UnsignedLong,
            &props
        )
        .unwrap(),
        DfdlValue::UnsignedLong(9_223_372_036_854_775_808)
    );
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Double(-1.0),
        &DfdlSimpleType::UnsignedLong,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Double(1.0e20),
        &DfdlSimpleType::UnsignedLong,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Double(f64::NAN),
        &DfdlSimpleType::Int,
        &props
    )
    .is_err());

    // P2-10: Strict lexical & incompatible-variant checks in coerce_and_validate_ivc_value
    // `xs:decimal` forbids non-numeric characters and scientific notation (`12e3`); `xs:integer`
    // forbids double signs (`--5`); `NaN` cannot become `Decimal`; incompatible cross-family
    // conversions fail, while `HexBinary` formats as uppercase hex when coerced to `String`.
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("abc".into()),
        &DfdlSimpleType::Decimal,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("12e3".into()),
        &DfdlSimpleType::Decimal,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("--5".into()),
        &DfdlSimpleType::Integer,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Double(f64::NAN),
        &DfdlSimpleType::Decimal,
        &props
    )
    .is_err());
    assert!(
        coerce_and_validate_ivc_value(&DfdlValue::Boolean(true), &DfdlSimpleType::Int, &props)
            .is_err()
    );
    assert!(
        coerce_and_validate_ivc_value(&DfdlValue::Int(1), &DfdlSimpleType::Date, &props).is_err()
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::HexBinary(alloc::vec![0xCA, 0xFE]),
            &DfdlSimpleType::String,
            &props
        )
        .unwrap(),
        DfdlValue::String("CAFE".into())
    );

    // Wave PU19 P1-12: strict XSD / XPath 2.0 coercion rules.
    // Boolean rejects "+1", "01", "-0", Decimal("1"); accepts 0/1 ints and "true"/"false"/"1"/"0".
    // Enforce exact XSD `xs:boolean` lexical space (`true`, `false`, `1`, `0`) without numeric leniency.
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("+1".into()),
        &DfdlSimpleType::Boolean,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("01".into()),
        &DfdlSimpleType::Boolean,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("-0".into()),
        &DfdlSimpleType::Boolean,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Decimal("1".into()),
        &DfdlSimpleType::Boolean,
        &props
    )
    .is_err());
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("1".into()),
            &DfdlSimpleType::Boolean,
            &props
        )
        .unwrap(),
        DfdlValue::Boolean(true)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("false".into()),
            &DfdlSimpleType::Boolean,
            &props
        )
        .unwrap(),
        DfdlValue::Boolean(false)
    );

    // Decimal truncates toward zero to integer types.
    // Both positive (`1.9` -> `1`) and negative (`-1.9` -> `-1`, `-0.9` -> `0`) decimals truncate
    // toward zero before checking unsigned lower bounds (`-1.1` still rejected for `UnsignedInt`).
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Decimal("1.9".into()),
            &DfdlSimpleType::Int,
            &props
        )
        .unwrap(),
        DfdlValue::Int(1)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Decimal("-1.9".into()),
            &DfdlSimpleType::Int,
            &props
        )
        .unwrap(),
        DfdlValue::Int(-1)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Decimal("-0.9".into()),
            &DfdlSimpleType::UnsignedInt,
            &props
        )
        .unwrap(),
        DfdlValue::UnsignedInt(0)
    );
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Decimal("-1.1".into()),
        &DfdlSimpleType::UnsignedInt,
        &props
    )
    .is_err());

    // Strict String -> numeric & calendar checks.
    // Reject currency/thousands formatting (`$1,234`), hex prefixes (`0x10`), fractional text
    // for integers (`1.0`), and non-XSD infinity spellings (`Infinity`, `inf`), while accepting
    // uppercase XSD `INF`; also validate calendar month/day/hour bounds for `Date`, `Time`, `DateTime`.
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("$1,234".into()),
        &DfdlSimpleType::Int,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("0x10".into()),
        &DfdlSimpleType::Int,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("1.0".into()),
        &DfdlSimpleType::Int,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("Infinity".into()),
        &DfdlSimpleType::Double,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("inf".into()),
        &DfdlSimpleType::Float,
        &props
    )
    .is_err());
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::String("INF".into()),
            &DfdlSimpleType::Double,
            &props
        )
        .unwrap(),
        DfdlValue::Double(f64::INFINITY)
    );
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("2025-99-99".into()),
        &DfdlSimpleType::Date,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("25:00:00".into()),
        &DfdlSimpleType::Time,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("2025-13-01T00:00:00".into()),
        &DfdlSimpleType::DateTime,
        &props
    )
    .is_err());
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::String("2025-02-28".into()),
        &DfdlSimpleType::Date,
        &props
    )
    .is_ok());

    // Wave PU25 P2-3: float truncation toward zero before integer range checks.
    // Confirm `127.9` truncates to `127` (fitting `i8` max) and `-0.5` truncates to `0` (fitting `u8`),
    // whereas `-1.5` truncates to `-1` and is rejected by `UnsignedByte`.
    assert_eq!(
        coerce_and_validate_ivc_value(&DfdlValue::Double(127.9), &DfdlSimpleType::Byte, &props)
            .unwrap(),
        DfdlValue::Byte(127)
    );
    assert_eq!(
        coerce_and_validate_ivc_value(
            &DfdlValue::Double(-0.5),
            &DfdlSimpleType::UnsignedByte,
            &props
        )
        .unwrap(),
        DfdlValue::UnsignedByte(0)
    );
    assert!(coerce_and_validate_ivc_value(
        &DfdlValue::Double(-1.5),
        &DfdlSimpleType::UnsignedByte,
        &props
    )
    .is_err());
}
