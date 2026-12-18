//! Unit tests for DFDL 1.0 and XPath 2.0 arithmetic, functions, coercion, and edge cases.
//!
//! # Architecture Role
//!
//! Exercises the core expression evaluator functions exported by the parent `eval` module—including
//! `eval_expr`, `eval_fn_call`, `eval_unary`, `eval_binary`, `eval_div`, `eval_idiv`, `eval_mul`,
//! `eval_mod`, `eval_cmp`, `coerce_numeric`, `calc_elem_value_length`, and `resolve_path`—against
//! synthetic `ExprContext` and `InfosetDocument` fixtures.
//!
//! # Key Invariants Verified
//!
//! - **Exact base-10 arithmetic**: `xs:decimal` multiplication, division, and rounding (`floor`,
//!   `ceiling`, `round-half-to-even`) preserve exact decimal precision above 38 fractional digits
//!   and above `2^53` without IEEE 754 `f64` drift.
//! - **Strict type boundaries**: equality (`eq`) rejects cross-coercion between `xs:hexBinary` and
//!   `xs:string`, `coerce_numeric` refuses implicit string-to-number parsing, and bitwise/shift
//!   extensions reject decimal/floating operands or signedness mismatches.
//! - **Overflow-safe unary negation**: negating signed minimums (`i8::MIN`, `i16::MIN`, `i32::MIN`,
//!   `i64::MIN`) and `UnsignedLong` values promotes to the next wider signed integer or `xs:decimal`.
//! - **Division and NaN semantics**: integer division by zero and `NaN` arguments to `round`,
//!   `floor`, `ceiling`, or `idiv` raise evaluation errors, whereas IEEE 754 `xs:float`/`xs:double`
//!   division and modulo by zero yield `Infinity` and `NaN` respectively.
//! - **Range, entity, and value-length semantics**: validates constructor bounds, `dfdl` entity
//!   encoding/decoding rules, and text-number pattern formatting during `valueLength` calculation.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Numeric simple types)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Calendar simple types)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL string literals and entities)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number formatting)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression language)
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Operators and type promotion)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path expressions)
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Standard XPath functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Numeric rounding and math)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (DFDL functions)
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (Constructor functions)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (Extension functions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

use super::*;

    /// Verifies dispatch and evaluation of core DFDL, XPath, and `dfdlx` utility functions.
    ///
    /// Covers `dfdl:checkRangeInclusive`, `dfdl:checkRangeExclusive`, `dfdl:hexBinary`,
    /// unprefixed `round-half-to-even`, and `dfdlx:trace` through `eval_fn_call`.
    ///
    /// # Behavior Verified
    ///
    /// - Inclusive bounds treat `min <= val <= max` as valid (`5` in `[1, 10]`).
    /// - Exclusive bounds reject equality with the upper bound (`10` not in `(1, 10)`).
    /// - `dfdl:hexBinary` decodes uppercase hex digits into raw octets.
    /// - `round-half-to-even` applies banker's rounding (`2.5` rounds to even `2.0`).
    /// - `dfdlx:trace` evaluates and returns its first argument unmodified.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_eval_new_functions() {
        // Arrange: root evaluation context and QName builders for `dfdl:` and `dfdlx:`.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdl = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdl")), None);
        let dfdlx = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdlx")), None);

        // Act & Assert: `dfdl:checkRangeInclusive(5, 1, 10)` succeeds for interior value.
        // Evaluates inclusive bounds check `1 <= 5 <= 10` -> `true`.
        let res_inc = eval_fn_call(
            &dfdl("checkRangeInclusive"),
            &[DfdlValue::Int(5), DfdlValue::Int(1), DfdlValue::Int(10)],
            &ctx,
        )
        .expect("checkRangeInclusive evaluation failed");
        assert_eq!(res_inc, DfdlValue::Boolean(true));

        // Act & Assert: `dfdl:checkRangeExclusive(10, 1, 10)` returns false at upper boundary.
        // Evaluates strict bounds check `1 < 10 < 10` -> `false`.
        let res_exc = eval_fn_call(
            &dfdl("checkRangeExclusive"),
            &[DfdlValue::Int(10), DfdlValue::Int(1), DfdlValue::Int(10)],
            &ctx,
        )
        .expect("checkRangeExclusive evaluation failed");
        assert_eq!(res_exc, DfdlValue::Boolean(false));

        // Act & Assert: `dfdl:hexBinary("A1B2")` parses hex pairs into byte vector `[0xA1, 0xB2]`.
        // Note: `dfdl:hexBinary` decodes ASCII hex nibbles into raw binary octets.
        let res_hex = eval_fn_call(
            &dfdl("hexBinary"),
            &[DfdlValue::String(alloc::string::String::from("A1B2"))],
            &ctx,
        )
        .expect("hexBinary evaluation failed");
        assert_eq!(res_hex, DfdlValue::HexBinary(alloc::vec![0xA1, 0xB2]));

        // Act & Assert: unprefixed `round-half-to-even(2.5)` ties to even integer `2.0`.
        // Ties (`x.5`) round toward the nearest even integer (`2.0`, not `3.0`).
        let res_round = eval_fn_call(
            &QName::local("round-half-to-even"),
            &[DfdlValue::Double(2.5)],
            &ctx,
        )
        .expect("round-half-to-even evaluation failed");
        assert_eq!(res_round, DfdlValue::Double(2.0));

        // Act & Assert: `dfdlx:trace(42, "label")` acts as identity on the traced value.
        // Second argument is the diagnostic trace label; return value equals first argument.
        let res_trace = eval_fn_call(
            &dfdlx("trace"),
            &[
                DfdlValue::Int(42),
                DfdlValue::String(alloc::string::String::from("label")),
            ],
            &ctx,
        )
        .expect("trace evaluation failed");
        assert_eq!(res_trace, DfdlValue::Int(42));
    }

    /// Verifies that `eval_div` differentiates integer division by zero from IEEE 754 float division.
    ///
    /// In XPath 2.0 / DFDL, `div` on integer operands promotes to `xs:decimal`, which cannot
    /// represent `NaN` or `INF` and therefore fails on a zero divisor, whereas `xs:double` follows
    /// IEEE 754 and produces `+Infinity`.
    ///
    /// # Test Cases
    ///
    /// - `eval_div(Int(10), Int(0))`: returns `Err` mentioning `"integer division"` and `"NaN"`.
    /// - `eval_div(Double(10.0), Double(0.0))`: returns `Ok(Double(f64::INFINITY))`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_eval_division_by_zero_error() {
        // Arrange & Act: divide an integer by zero using the general `div` operator.
        // Assert: integer division by zero cannot yield NaN/INF and must return a descriptive error.
        let err_div = eval_div(DfdlValue::Int(10), DfdlValue::Int(0)).unwrap_err();
        assert!(err_div.message.to_string().contains("integer division"));
        assert!(err_div.message.to_string().contains("NaN"));

        // Arrange & Act: divide a positive `xs:double` by `0.0`.
        // Assert: IEEE 754 `xs:double` division of a positive finite number by `0.0` yields `+Infinity`.
        let dbl_inf = eval_div(DfdlValue::Double(10.0), DfdlValue::Double(0.0)).unwrap();
        assert_eq!(dbl_inf, DfdlValue::Double(f64::INFINITY));
    }

    /// Verifies XML Schema numeric constructor range checks and lexical format errors.
    ///
    /// Exercises `xs:short`, `xs:byte`, `xs:unsignedByte`, `xs:unsignedInt`, `xs:int`, and
    /// `xs:double` via `eval_fn_call` with both string and numeric inputs.
    ///
    /// # Edge Cases Covered
    ///
    /// - Inclusive maximum boundary for signed 16-bit integer (`32767`).
    /// - Signed underflow/overflow (`-32769` for `xs:short`, `128` for `xs:byte`, `5_000_000_000`
    ///   for `xs:int`).
    /// - Negative inputs rejected by unsigned constructors (`xs:unsignedByte("-1")`,
    ///   `xs:unsignedInt(-5)`).
    /// - Non-numeric lexical strings rejected by `xs:int` and `xs:double`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_constructor_function_range_and_errors() {
        // Arrange: root context and `xs:` namespace QName helper.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let xs = |l: &str| QName::new(l, Some(alloc::string::String::from("xs")), None);

        // Valid conversions: upper bound `i16::MAX` parses cleanly into `Short`.
        assert_eq!(
            eval_fn_call(
                &xs("short"),
                &[DfdlValue::String(alloc::string::String::from("32767"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(32767)
        );

        // Out of range errors: `xs:short` rejects values below `i16::MIN` (-32768).
        assert!(eval_fn_call(
            &xs("short"),
            &[DfdlValue::String(alloc::string::String::from("-32769"))],
            &ctx
        )
        .is_err());

        // `xs:byte` rejects values above `i8::MAX` (127).
        assert!(eval_fn_call(
            &xs("byte"),
            &[DfdlValue::String(alloc::string::String::from("128"))],
            &ctx
        )
        .is_err());

        // Unsigned constructors reject negative lexical strings (`"-1"`) and negative integers (`-5`).
        assert!(eval_fn_call(
            &xs("unsignedByte"),
            &[DfdlValue::String(alloc::string::String::from("-1"))],
            &ctx
        )
        .is_err());

        // `xs:unsignedInt` rejects negative numeric `Long(-5)` because minimum domain value is 0.
        assert!(eval_fn_call(&xs("unsignedInt"), &[DfdlValue::Long(-5)], &ctx).is_err());

        // Narrowing `xs:long` into `xs:int` fails when exceeding `i32::MAX` (2,147,483,647).
        assert!(eval_fn_call(
            &xs("int"),
            &[DfdlValue::Long(5_000_000_000)],
            &ctx
        )
        .is_err());

        // Invalid string formats: malformed integer lexical literal `"abc"` fails `xs:int` parsing.
        assert!(eval_fn_call(
            &xs("int"),
            &[DfdlValue::String(alloc::string::String::from("abc"))],
            &ctx
        )
        .is_err());

        // Non-numeric lexical literal `"not_a_number"` fails `xs:double` parsing.
        assert!(eval_fn_call(
            &xs("double"),
            &[DfdlValue::String(alloc::string::String::from(
                "not_a_number"
            ))],
            &ctx
        )
        .is_err());
    }

    /// Verifies signedness matching, widening, and type validation for `dfdlx` bitwise functions.
    ///
    /// Tests `dfdlx:bitOr` and `dfdlx:bitAnd` to confirm that compatible fixed-width integers widen
    /// to `xs:long` (signed) or `xs:unsignedLong` (unsigned), while mixed signedness or
    /// `xs:decimal` operands return type validation errors.
    ///
    /// # Test Cases
    ///
    /// - Signed widening: `bitOr(Byte(1), Short(256))` produces `Long(257)`.
    /// - Unsigned widening: `bitAnd(UnsignedInt(0xF0), UnsignedByte(0x33))` produces
    ///   `UnsignedLong(0x30)`.
    /// - Signedness mismatch: `bitOr(Long(1), UnsignedLong(1))` fails with signedness error.
    /// - Unbounded decimal rejection: `bitOr(Decimal("1"), Long(1))` fails expecting fixed-width
    ///   integer operands.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_bitwise_functions_validation() {
        // Arrange: root context and `dfdlx:` QName builder.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdlx")), None);

        // Matching signed integers (`Byte` | `Short`) widen to `Long`.
        let or_res = eval_fn_call(
            &dfdlx("bitOr"),
            &[DfdlValue::Byte(1), DfdlValue::Short(256)],
            &ctx,
        )
        .unwrap();
        assert_eq!(or_res, DfdlValue::Long(257));

        // Matching unsigned integers (`UnsignedInt` & `UnsignedByte`) widen to `UnsignedLong`.
        let and_res = eval_fn_call(
            &dfdlx("bitAnd"),
            &[DfdlValue::UnsignedInt(0xF0), DfdlValue::UnsignedByte(0x33)],
            &ctx,
        )
        .unwrap();
        assert_eq!(and_res, DfdlValue::UnsignedLong(0x30));

        // Signedness mismatch error: mixing `Long` and `UnsignedLong` is forbidden.
        let err = eval_fn_call(
            &dfdlx("bitOr"),
            &[DfdlValue::Long(1), DfdlValue::UnsignedLong(1)],
            &ctx,
        )
        .unwrap_err();
        assert!(err.to_string().contains("must match in signedness"));

        // Unbounded integer rejection: `xs:decimal` is not a fixed-width bitwise type.
        let err2 = eval_fn_call(
            &dfdlx("bitOr"),
            &[
                DfdlValue::Decimal(alloc::string::String::from("1")),
                DfdlValue::Long(1),
            ],
            &ctx,
        )
        .unwrap_err();
        assert!(err2.to_string().contains("xs:unsignedLong or xs:long"));
    }

    /// Verifies `dfdlx:bitNot` preserves the exact operand variant and bit width.
    ///
    /// Unlike binary `bitAnd`/`bitOr`, unary bitwise negation must not widen narrow subtypes
    /// (`UnsignedByte`, `UnsignedShort`, `UnsignedInt`, `Byte`, `Int`) to 64 bits because
    /// upper-bit inversion depends on the operand's declared width.
    ///
    /// # Test Cases
    ///
    /// - Unsigned 8/16/32/64-bit variants flip bits strictly within their bit width.
    /// - Signed 8/32/64-bit variants compute two's-complement bitwise inversion in the same type.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_bit_not_preserves_operand_width() {
        // Arrange: context and helper closure invoking `dfdlx:bitNot`.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |l: &str| QName::new(l, Some(alloc::string::String::from("dfdlx")), None);
        let not = |v: DfdlValue| eval_fn_call(&dfdlx("bitNot"), &[v], &ctx).unwrap();
        // Assert: 8-bit unsigned `0x01` inverts to `0xFE` (`254`).
        assert_eq!(
            not(DfdlValue::UnsignedByte(1)),
            DfdlValue::UnsignedByte(254)
        );
        // Assert: 16-bit unsigned `2` inverts to `65535 - 2 = 65533`.
        assert_eq!(
            not(DfdlValue::UnsignedShort(2)),
            DfdlValue::UnsignedShort(65533)
        );
        // Assert: 32-bit unsigned `2` inverts within `u32` width (`u32::MAX - 2`).
        assert_eq!(
            not(DfdlValue::UnsignedInt(2)),
            DfdlValue::UnsignedInt(u32::MAX - 2)
        );
        // Assert: 64-bit unsigned `0` inverts to `u64::MAX`.
        assert_eq!(
            not(DfdlValue::UnsignedLong(0)),
            DfdlValue::UnsignedLong(u64::MAX)
        );
        // Assert: signed two's-complement negation equals `-(x + 1)` in the same variant.
        // `Byte(1)` -> `-2`, `Int(3)` -> `-4`, `Long(0)` -> `-1`.
        assert_eq!(not(DfdlValue::Byte(1)), DfdlValue::Byte(-2));
        assert_eq!(not(DfdlValue::Int(3)), DfdlValue::Int(-4));
        assert_eq!(not(DfdlValue::Long(0)), DfdlValue::Long(-1));
    }

    /// Verifies that navigating above the infoset root via `..` produces an explicit error.
    ///
    /// Calls `resolve_path` with relative path `../foo` starting from `InfosetPath::root()`,
    /// ensuring the evaluator catches upward traversal past the root element rather than silently
    /// clamping or returning an empty node set.
    ///
    /// # Test Procedure
    ///
    /// - Builds an empty `InfosetDocument` and an `ExprContext` positioned at `/`.
    /// - Parses relative path `"../foo"` and calls `resolve_path`.
    /// - Asserts `Err` whose message contains `"past root element"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    #[test]
    fn test_path_past_root_error() {
        // Arrange: empty infoset document anchored at the root path.
        let path = crate::types::InfosetPath::root();
        let doc = crate::infoset::InfosetDocument::new();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Act: attempt to resolve `../foo` from `/` (stepping past the root element).
        let ipath = crate::types::InfosetPath::parse("../foo");
        let res = resolve_path(&ipath, &ctx);
        // Assert: evaluation fails with a diagnostic naming the past-root traversal.
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.to_string().contains("past root element"));
    }

    /// Verifies that `dfdlx:lookAhead` rejects negative `offset` and `bitLength` arguments.
    ///
    /// Both parameters of `dfdlx:lookAhead(offset, bitLength)` are typed as `xs:unsignedInt`;
    /// negative signed integers must fail range validation before attempting bitstream access.
    ///
    /// # Error Expectations
    ///
    /// Both `(-1, 8)` and `(0, -1)` must fail with an error mentioning `"out of range"` and
    /// `"xs:unsignedInt"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_lookahead_negative_arguments_rejection() {
        // Arrange: root document context and `dfdlx:lookAhead` QName.
        let path = crate::types::InfosetPath::root();
        let doc = crate::infoset::InfosetDocument::new();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);
        let dfdlx_la = QName::new("lookAhead", Some(alloc::string::String::from("dfdlx")), None);

        // 1. Negative offset (`-1`) violates `xs:unsignedInt` non-negative domain.
        let err1 = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::Int(-1), DfdlValue::Int(8)],
            &ctx,
        )
        .unwrap_err();
        // Assert: error reports range violation against `xs:unsignedInt`.
        assert!(err1.to_string().contains("out of range"));
        assert!(err1.to_string().contains("xs:unsignedInt"));

        // 2. Negative bitLength (`-1`) violates `xs:unsignedInt` non-negative domain.
        let err2 = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::Int(0), DfdlValue::Int(-1)],
            &ctx,
        )
        .unwrap_err();
        // Assert: error reports range violation against `xs:unsignedInt`.
        assert!(err2.to_string().contains("out of range"));
        assert!(err2.to_string().contains("xs:unsignedInt"));
    }

    /// Verifies `NaN` and `Infinity` handling in XPath rounding functions and `idiv`.
    ///
    /// In DFDL/Daffodil, passing `NaN` to `fn:round`, `fn:floor`, or `fn:ceiling` raises an error
    /// rather than returning `NaN`, and `idiv` rejects `NaN` or infinite dividends while evaluating
    /// division by `Infinity` to `0`.
    ///
    /// # Test Cases
    ///
    /// - `fn:round(Double(NAN))`, `fn:floor(Float(NAN))`, `fn:ceiling(Double(NAN))` -> `Err` with `"NaN"`.
    /// - `eval_idiv(Double(NAN), Double(2.0))` -> `Err` mentioning `"integer division"` and `"NaN"`.
    /// - `eval_idiv(Double(INFINITY), Double(2.0))` -> `Err` mentioning `"integer division"` and `"Infinity"`.
    /// - `eval_idiv(Double(5.0), Double(INFINITY))` -> `Ok(Long(0))`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[test]
    fn test_nan_and_infinity_arithmetic() {
        // Arrange: root infoset context for evaluating rounding functions.
        let path = crate::types::InfosetPath::root();
        let doc = crate::infoset::InfosetDocument::new();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Act & Assert: fn:round(NaN) raises Parse Error on `f64::NAN` in Daffodil/DFDL.
        let err_round =
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(f64::NAN)], &ctx).unwrap_err();
        assert!(err_round.to_string().contains("NaN"));

        // Act & Assert: fn:floor(NaN) raises Parse Error on `f32::NAN` (`xs:float`).
        let err_floor =
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Float(f32::NAN)], &ctx).unwrap_err();
        assert!(err_floor.to_string().contains("NaN"));

        // Act & Assert: fn:ceiling(NaN) raises Parse Error on `f64::NAN` (`xs:double`).
        let err_ceil = eval_fn_call(
            &QName::local("ceiling"),
            &[DfdlValue::Double(f64::NAN)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_ceil.to_string().contains("NaN"));

        // Act & Assert: idiv with NaN dividend cannot produce an integer quotient and fails.
        let err_idiv_nan =
            eval_idiv(DfdlValue::Double(f64::NAN), DfdlValue::Double(2.0)).unwrap_err();
        assert!(err_idiv_nan.to_string().contains("integer division"));
        assert!(err_idiv_nan.to_string().contains("NaN"));

        // Act & Assert: idiv with Infinity dividend cannot fit in an integer and fails.
        let err_idiv_inf =
            eval_idiv(DfdlValue::Double(f64::INFINITY), DfdlValue::Double(2.0)).unwrap_err();
        assert!(err_idiv_inf.to_string().contains("integer division"));
        assert!(err_idiv_inf.to_string().contains("Infinity"));

        // Act & Assert: idiv division of a finite dividend by Infinity yields `0` per XPath 2.0 `op:idiv`.
        let res_idiv_zero =
            eval_idiv(DfdlValue::Double(5.0), DfdlValue::Double(f64::INFINITY)).unwrap();
        assert_eq!(res_idiv_zero, DfdlValue::Long(0));
    }

    /// Verifies `substring-before`, `substring-after`, `xs:date`, and `fn:boolean` (EBV).
    ///
    /// Tests first-occurrence delimiter splitting (including missing-delimiter empty string
    /// return), ISO-8601 `xs:date` construction, and Effective Boolean Value coercion of integers.
    ///
    /// # Test Cases
    ///
    /// - `substring-before("192.168.1.1", ".")` -> `"192"`.
    /// - `substring-before("hello", "xyz")` -> `""` (not found).
    /// - `substring-after("192.168.1.1", ".")` -> `"168.1.1"`.
    /// - `xs:date("2026-10-03")` -> `DfdlValue::Date("2026-10-03")`.
    /// - `fn:boolean(Int(1))` -> `true`; `fn:boolean(Int(0))` -> `false`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    #[test]
    fn test_substring_before_after_and_constructors() {
        // Arrange: schema-less evaluation context.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // substring-before splits on the first `.` and returns the leading octet `"192"`.
        let res_sb = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String(String::from("192.168.1.1")),
                DfdlValue::String(String::from(".")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sb, DfdlValue::String(String::from("192")));

        // substring-before not found returns an empty string per XPath 2.0.
        let res_sb_none = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String(String::from("hello")),
                DfdlValue::String(String::from("xyz")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sb_none, DfdlValue::String(String::new()));

        // substring-after splits on the first `.` and preserves subsequent delimiters.
        let res_sa = eval_fn_call(
            &QName::local("substring-after"),
            &[
                DfdlValue::String(String::from("192.168.1.1")),
                DfdlValue::String(String::from(".")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sa, DfdlValue::String(String::from("168.1.1")));

        // Construct `xs:` QName helper for schema date constructor call.
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);
        // date constructor validates and stores canonical `YYYY-MM-DD` string.
        let res_date = eval_fn_call(
            &xs("date"),
            &[DfdlValue::String(String::from("2026-10-03"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_date, DfdlValue::Date("2026-10-03".into()));

        // boolean EBV function maps non-zero integer `1` to `true`.
        let res_b1 = eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(1)], &ctx).unwrap();
        assert_eq!(res_b1, DfdlValue::Boolean(true));
        // boolean EBV function maps zero integer `0` to `false`.
        let res_b0 = eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(0)], &ctx).unwrap();
        assert_eq!(res_b0, DfdlValue::Boolean(false));
    }

    /// Verifies `calc_elem_value_length` when a text-numeric element holds a `String` value.
    ///
    /// When an element declared with `DfdlSimpleType::Float`, `Representation::Text`,
    /// `text_number_pattern = "'$'#0.0"`, and `text_standard_decimal_separator = "Z"` stores
    /// `DfdlValue::String("5.0")`, value-length calculation must coerce `"5.0"` to numeric
    /// and format it according to the element's text-number properties (`"$5Z0"`, 4 bytes).
    ///
    /// # Test Fixture
    ///
    /// - Element `/z` of simple type `xs:float` with `TextNumberRep::Standard`.
    /// - `text_number_pattern = Some("'$'#0.0")`, `text_standard_decimal_separator_prop = "Z"`.
    /// - Value stored in infoset: `DfdlValue::String("5.0")`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[test]
    fn test_calc_elem_value_length_text_numeric_coercion() {
        // Arrange: element `z` carrying unparsed/string representation `"5.0"`.
        let elem = InfosetElement::simple(
            QName::local("z"),
            ElementState::Value(DfdlValue::String(String::from("5.0"))),
        );

        // Configure text standard number properties with currency prefix `$` and separator `Z`.
        // `'$'` emits a literal dollar sign prefix; `#0.0` formats at least one integer and fractional digit.
        let mut props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            text_number_rep: crate::schema::ir::TextNumberRep::Standard,
            ..Default::default()
        };
        props.text_number_extras_mut().text_number_pattern = Some(String::from("'$'#0.0"));
        props.text_number_extras_mut().text_standard_decimal_separator_prop = "Z".into();

        // Build a single-element compiled term typed as `xs:float` with 1..1 cardinality.
        let term = crate::schema::ir::CompiledTerm {
            id: crate::schema::NodeId(0),
            name: QName::local("z"),
            kind: crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                name: QName::local("z"),
                type_ir: crate::schema::ir::CompiledType::Simple(
                    crate::infoset::DfdlSimpleType::Float,
                ),
                min_occurs: 1,
                max_occurs: Some(1),
                default_value: None,
                is_nillable: false,
            }),
            properties: alloc::sync::Arc::new(props),
        };

        // Construct HIR schema rooted at NodeId(0) and lower it to semantic schema IR.
        let hir = crate::schema::ir::CompiledSchema::new_for_test(
            crate::schema::NodeId(0),
            alloc::vec![term],
            Default::default(),
        );
        let schema = crate::schema::semantic::SemanticLowerer::lower_for_test(&hir);

        // Act: compute unparsed value length in bytes for `/z` (no explicit charset override).
        let path = InfosetPath::parse("/z");
        let len = calc_elem_value_length(&elem, Some(&schema), &path, None);
        // Assert: formatted text `"$5Z0"` has 4 ASCII bytes.
        assert_eq!(len, 4);
    }

    /// Verifies `dfdl:decodeDFDLEntities` and `dfdl:encodeDFDLEntities` round-tripping and constraints.
    ///
    /// Confirms that single-character entities (`%NEL;`, `%LF;`) decode to their corresponding
    /// control characters (`U+0085`, `\n`), while multi-character or zero-character class entities
    /// such as `%NL;` and `%ES;` are rejected by `dfdl:decodeDFDLEntities`. Also verifies the
    /// inverse encoding via `dfdl:encodeDFDLEntities`.
    ///
    /// # Test Cases
    ///
    /// - `decodeDFDLEntities("%NEL;%LF;")` -> `"\u{0085}\n"`.
    /// - `decodeDFDLEntities("%NL;")` -> `Err` (ambiguous newline class entity disallowed).
    /// - `encodeDFDLEntities("\u{0085}\n")` -> `"%NEL;%LF;"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[test]
    fn test_decode_and_encode_dfdl_entities_eval() {
        // Arrange: schema-less evaluation context and `dfdl:` QName builder.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);

        // Act & Assert: decodeDFDLEntities allows single-char entities (%SP;, %LF;, %NEL;) and %%.
        // `%NEL;` maps to Unicode Next Line (`U+0085`); `%LF;` maps to `\n` (`U+000A`).
        let decoded = eval_fn_call(
            &dfdl("decodeDFDLEntities"),
            &[DfdlValue::String("%NEL;%LF;".to_string())],
            &ctx,
        )
        .unwrap();
        assert_eq!(decoded, DfdlValue::String("\u{0085}\n".to_string()));

        // Act & Assert: multi/zero-char entity %NL; or %ES; is rejected in dfdl:decodeDFDLEntities.
        assert!(eval_fn_call(
            &dfdl("decodeDFDLEntities"),
            &[DfdlValue::String("%NL;".to_string())],
            &ctx,
        )
        .is_err());

        // Act & Assert: encodeDFDLEntities translates control characters back into DFDL character entities.
        let encoded = eval_fn_call(
            &dfdl("encodeDFDLEntities"),
            &[DfdlValue::String("\u{0085}\n".to_string())],
            &ctx,
        )
        .unwrap();
        assert_eq!(encoded, DfdlValue::String("%NEL;%LF;".to_string()));
    }

    /// Verifies `dfdlx:leftShift` and `dfdlx:rightShift` behavior, bit-width bounds, and types.
    ///
    /// Confirms that valid shift amounts preserve the first argument's integer variant
    /// (`Int`, `UnsignedByte`), shift counts `>= bit_width` fail with the bit width in the error,
    /// and non-integer operands (`Float`) are rejected.
    ///
    /// # Test Cases
    ///
    /// - Valid 32-bit signed shifts: `4 << 2 == 16`, `16 >> 2 == 4`.
    /// - Valid 8-bit unsigned shift: `UnsignedByte(4) << 2 == UnsignedByte(16)`.
    /// - Out-of-bounds shift counts: `Byte(2) << 8` and `Int(2) >> 32` fail reporting width `8`/`32`.
    /// - Invalid operand type: `Float(1.0) << 1` fails expecting `xs:unsignedLong or xs:long`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_left_and_right_shift_operations() {
        // Arrange: root context and `dfdlx:` QName helper.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |l: &str| QName::new(l, Some(String::from("dfdlx")), None);

        // Left shift on 32-bit signed `Int` preserves `DfdlValue::Int` variant (`4 << 2 = 16`).
        let res_ls_int = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Int(4), DfdlValue::Int(2)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ls_int, DfdlValue::Int(16));

        // Right shift on 32-bit signed `Int` preserves `DfdlValue::Int` variant (`16 >> 2 = 4`).
        let res_rs_int = eval_fn_call(
            &dfdlx("rightShift"),
            &[DfdlValue::Int(16), DfdlValue::Int(2)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_rs_int, DfdlValue::Int(4));

        // UnsignedByte shifts preserve 8-bit unsigned subtype (`4 << 2 = 16`).
        let res_ls_ub = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::UnsignedByte(4), DfdlValue::Int(2)],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ls_ub, DfdlValue::UnsignedByte(16));

        // Out of bounds shift amount rejected with bit width in message: `8` exceeds `Byte` width.
        let err_ls_byte = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Byte(2), DfdlValue::Int(8)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_ls_byte.message.to_string().contains("8"));

        // Out of bounds shift amount `32` exceeds `Int` (32-bit) maximum shift of 31.
        let err_rs_int = eval_fn_call(
            &dfdlx("rightShift"),
            &[DfdlValue::Int(2), DfdlValue::Int(32)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_rs_int.message.to_string().contains("32"));

        // Non-integer operand (`xs:float`) rejected as invalid for fixed-width bitwise shift.
        let err_float = eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Float(1.0), DfdlValue::Int(1)],
            &ctx,
        )
        .unwrap_err();
        assert!(err_float
            .message
            .to_string()
            .contains("xs:unsignedLong or xs:long"));
    }

    /// Verifies exact `xs:decimal` multiplication/division and IEEE 754 float division by zero.
    ///
    /// Confirms that `45 / 1600` in decimal arithmetic produces the exact terminating decimal
    /// `"0.028125"` rather than an approximate binary float, while `xs:double` and `xs:float`
    /// division by `0.0` return `+Infinity`.
    ///
    /// # Test Cases
    ///
    /// - `Decimal("9") * Decimal("5")` -> `Decimal("45")`.
    /// - `Decimal("45") / Long(1600)` -> `Decimal("0.028125")` (6 decimal places, exact base-10).
    /// - `Double(5.0) / Double(0.0)` -> `Double(f64::INFINITY)`.
    /// - `Float(5.0) / Float(0.0)` -> `Float(f32::INFINITY)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_decimal_arithmetic_precision() {
        // Decimal mul keeps exact integer-valued decimal result `"45"`.
        let mul_res = eval_mul(
            DfdlValue::Decimal("9".to_string()),
            DfdlValue::Decimal("5".to_string()),
        )
        .unwrap();
        assert_eq!(mul_res, DfdlValue::Decimal("45".to_string()));

        // Decimal div promotes `Long(1600)` to `Decimal` and evaluates `45 / 1600` exactly.
        let div_res =
            eval_div(DfdlValue::Decimal("45".to_string()), DfdlValue::Long(1600)).unwrap();
        assert_eq!(div_res, DfdlValue::Decimal("0.028125".to_string()));

        // Float division by zero produces IEEE 754 `+Infinity`, not an error, for `Double`.
        let dbl_div_zero = eval_div(DfdlValue::Double(5.0), DfdlValue::Double(0.0)).unwrap();
        assert_eq!(dbl_div_zero, DfdlValue::Double(f64::INFINITY));

        // Float division by zero produces IEEE 754 `+Infinity` for 32-bit `Float`.
        let flt_div_zero = eval_div(DfdlValue::Float(5.0), DfdlValue::Float(0.0)).unwrap();
        assert_eq!(flt_div_zero, DfdlValue::Float(f32::INFINITY));
    }

    /// Verifies XPath 2.0 value-comparison ordering (`lt`, `ge`, `le`) on `xs:boolean` operands.
    ///
    /// Confirms that `eval_cmp` enforces `false < true` total ordering across strict and
    /// non-strict comparison predicates.
    ///
    /// # Test Cases
    ///
    /// - `false lt true` -> `true`.
    /// - `true lt false` -> `false`.
    /// - `true ge true` -> `true`.
    /// - `false le false` -> `true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_boolean_comparison_ordering() {
        // Strict less-than: `false < true` evaluates to `true`.
        assert_eq!(
            eval_cmp(
                "lt",
                DfdlValue::Boolean(false),
                DfdlValue::Boolean(true),
                |o| o.is_lt()
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Strict less-than: `true < false` evaluates to `false`.
        assert_eq!(
            eval_cmp(
                "lt",
                DfdlValue::Boolean(true),
                DfdlValue::Boolean(false),
                |o| o.is_lt()
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        // Reflexive greater-or-equal: `true >= true` evaluates to `true`.
        assert_eq!(
            eval_cmp(
                "ge",
                DfdlValue::Boolean(true),
                DfdlValue::Boolean(true),
                |o| o.is_ge()
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Reflexive less-or-equal: `false <= false` evaluates to `true`.
        assert_eq!(
            eval_cmp(
                "le",
                DfdlValue::Boolean(false),
                DfdlValue::Boolean(false),
                |o| o.is_le()
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    /// Verifies XPath 2.0 component extraction functions for `xs:date`, `xs:dateTime`, and `xs:time`.
    ///
    /// Exercises `year-from-date`, `month-from-date`, `day-from-date`, `year-from-dateTime`,
    /// `seconds-from-dateTime` (returning `xs:decimal` with fractional seconds), and
    /// `hours-from-time`, plus schema-definition rejection when passing `DateTime` to a `Date`
    /// extractor.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    #[test]
    fn test_date_time_extraction_functions() {
        // Arrange: schema-less evaluation context.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // Extract integer year (`2026`) from `xs:date("2026-10-05")`.
        let y_date = eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::Date("2026-10-05".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(y_date, DfdlValue::Long(2026));

        // Extract integer month (`10`) from `xs:date("2026-10-05")`.
        let m_date = eval_fn_call(
            &QName::local("month-from-date"),
            &[DfdlValue::Date("2026-10-05".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(m_date, DfdlValue::Long(10));

        // Extract integer day (`5`) from `xs:date("2026-10-05")`.
        let d_date = eval_fn_call(
            &QName::local("day-from-date"),
            &[DfdlValue::Date("2026-10-05".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(d_date, DfdlValue::Long(5));

        // Extract year (`1999`) from timezone-qualified `xs:dateTime`.
        let y_dt = eval_fn_call(
            &QName::local("year-from-dateTime"),
            &[DfdlValue::DateTime("1999-05-31T13:20:05.18-05:00".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(y_dt, DfdlValue::Long(1999));

        // Extract fractional seconds (`5.18`) as `xs:decimal` from `xs:dateTime`.
        let sec_dt = eval_fn_call(
            &QName::local("seconds-from-dateTime"),
            &[DfdlValue::DateTime("1999-05-31T13:20:05.18-05:00".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(sec_dt, DfdlValue::Decimal(String::from("5.18")));

        // Extract hour component from UTC `xs:time("13:20:00Z")`.
        let h_time = eval_fn_call(
            &QName::local("hours-from-time"),
            &[DfdlValue::Time("13:20:00Z".into())],
            &ctx,
        )
        .unwrap();
        assert_eq!(h_time, DfdlValue::Long(13));

        // Type misuse should return SchemaDefinition error (`DateTime` is not implicitly `Date`).
        let err_misuse = eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::DateTime("1999-05-31T13:20:00".into())],
            &ctx,
        )
        .unwrap_err();
        assert!(err_misuse
            .message
            .as_str()
            .contains("DateTime cannot be converted to Date"));
    }

    /// Verifies unary `+`, unary `-`, and unary `not` across all numeric, boolean, and error cases.
    ///
    /// # Edge Cases Covered
    ///
    /// - `UnaryOp::Plus`: preserves every numeric `DfdlValue` variant and rejects `String` with
    ///   `DFDLErrorKind::TypeError`.
    /// - `UnaryOp::Negate`: preserves signed types (`Int`, `Long`, `Short`, `Byte`) for normal
    ///   values, promotes unsigned types to signed equivalents (`UnsignedByte`/`UnsignedShort` ->
    ///   `Int`, `UnsignedInt` -> `Long`), handles `UnsignedLong` at `i64::MIN` boundary and
    ///   `u64::MAX` (`Decimal`), toggles `Decimal` sign, and widens signed `MIN` values to avoid
    ///   two's-complement overflow (`i8::MIN` -> `Short`, `i16::MIN` -> `Int`, `i32::MIN` ->
    ///   `Long`, `i64::MIN` -> `Decimal`).
    /// - `UnaryOp::Not`: inverts `Boolean` and rejects non-boolean `Int` with `TypeError`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_eval_unary_all_variants_and_errors() {
        // Signed integers preserve their exact variant under unary `+`.
        // `Int` -> `Int`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Int(10)).unwrap(),
            DfdlValue::Int(10)
        );
        // `Long` -> `Long`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(20)
        );
        // `Short` -> `Short`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Short(5)).unwrap(),
            DfdlValue::Short(5)
        );
        // `Byte` -> `Byte`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Byte(2)).unwrap(),
            DfdlValue::Byte(2)
        );
        // Unsigned integers preserve their exact unsigned variant under unary `+`.
        // `UnsignedLong` -> `UnsignedLong`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedLong(100)).unwrap(),
            DfdlValue::UnsignedLong(100)
        );
        // `UnsignedInt` -> `UnsignedInt`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedInt(50)).unwrap(),
            DfdlValue::UnsignedInt(50)
        );
        // `UnsignedShort` -> `UnsignedShort`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedShort(25)).unwrap(),
            DfdlValue::UnsignedShort(25)
        );
        // `UnsignedByte` -> `UnsignedByte`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::UnsignedByte(10)).unwrap(),
            DfdlValue::UnsignedByte(10)
        );
        // Floating-point and exact decimal variants are identity under unary `+`.
        // `Float` -> `Float`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Float(1.5)).unwrap(),
            DfdlValue::Float(1.5)
        );
        // `Double` -> `Double`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(2.5)
        );
        // `Decimal` -> `Decimal`
        assert_eq!(
            eval_unary(UnaryOp::Plus, DfdlValue::Decimal(String::from("42.5"))).unwrap(),
            DfdlValue::Decimal(String::from("42.5"))
        );

        // Invalid type for unary plus (`String`) raises `TypeError`.
        let err_plus =
            eval_unary(UnaryOp::Plus, DfdlValue::String(String::from("abc"))).unwrap_err();
        assert_eq!(err_plus.kind, DFDLErrorKind::TypeError);

        // Unary negate on signed scalar types preserves width when not at `MIN`.
        // `Int(10)` -> `Int(-10)`
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Int(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        // `Long(20)` -> `Long(-20)`
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(-20)
        );
        // `Short(5)` -> `Short(-5)`
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Short(5)).unwrap(),
            DfdlValue::Short(-5)
        );
        // `Byte(2)` -> `Byte(-2)`
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Byte(2)).unwrap(),
            DfdlValue::Byte(-2)
        );
        // Negating unsigned subtypes promotes to the smallest signed type holding `-u_max`.
        // `UnsignedInt` widens to `Long`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedInt(50)).unwrap(),
            DfdlValue::Long(-50)
        );
        // `UnsignedShort` widens to `Int`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedShort(25)).unwrap(),
            DfdlValue::Int(-25)
        );
        // `UnsignedByte` widens to `Int` (matching XPath/DFDL integer promotion).
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedByte(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        // IEEE floats flip the sign bit while keeping `Float` / `Double`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Float(1.5)).unwrap(),
            DfdlValue::Float(-1.5)
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(-2.5)
        );

        // UnsignedLong negation edge cases: i64::MIN boundary, small u64, and large u64
        // Values `<= i64::MAX` fit in `DfdlValue::Long`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedLong(100)).unwrap(),
            DfdlValue::Long(-100)
        );
        // `2^63` (`9_223_372_036_854_775_808`) negates exactly to `i64::MIN`.
        assert_eq!(
            eval_unary(
                UnaryOp::Negate,
                DfdlValue::UnsignedLong(9_223_372_036_854_775_808)
            )
            .unwrap(),
            DfdlValue::Long(i64::MIN)
        );
        // Values above `2^63` cannot fit in `i64` and promote to `xs:decimal`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedLong(u64::MAX)).unwrap(),
            DfdlValue::Decimal(alloc::format!("-{}", u64::MAX))
        );

        // Decimal negation (both positive and negative values) toggles leading `-`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Decimal(String::from("10.5"))).unwrap(),
            DfdlValue::Decimal(String::from("-10.5"))
        );
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Decimal(String::from("-10.5"))).unwrap(),
            DfdlValue::Decimal(String::from("10.5"))
        );

        // Negation of signed MIN values widens instead of overflowing (P2-38).
        // `i32::MIN` widens to `Long(2147483648)`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Int(i32::MIN)).unwrap(),
            DfdlValue::Long(i64::from(i32::MIN).wrapping_neg())
        );
        // `i64::MIN` exceeds `i64::MAX` when negated and widens to `Decimal("9223372036854775808")`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Long(i64::MIN)).unwrap(),
            DfdlValue::Decimal(String::from("9223372036854775808"))
        );
        // `i16::MIN` widens to `Int(32768)`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Short(i16::MIN)).unwrap(),
            DfdlValue::Int(i32::from(i16::MIN).wrapping_neg())
        );
        // `i8::MIN` widens to `Short(128)`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Byte(i8::MIN)).unwrap(),
            DfdlValue::Short(i16::from(i8::MIN).wrapping_neg())
        );

        // Invalid type for unary negate (`Boolean`) raises `TypeError`.
        let err_neg = eval_unary(UnaryOp::Negate, DfdlValue::Boolean(true)).unwrap_err();
        assert_eq!(err_neg.kind, DFDLErrorKind::TypeError);

        // Unary not operator operates strictly on booleans and rejects integers.
        assert_eq!(
            eval_unary(UnaryOp::Not, DfdlValue::Boolean(true)).unwrap(),
            DfdlValue::Boolean(false)
        );
        assert_eq!(
            eval_unary(UnaryOp::Not, DfdlValue::Boolean(false)).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Numeric `1` is not implicitly coerced to boolean by `UnaryOp::Not`.
        let err_not = eval_unary(UnaryOp::Not, DfdlValue::Int(1)).unwrap_err();
        assert_eq!(err_not.kind, DFDLErrorKind::TypeError);
    }

    /// Verifies `coerce_numeric` promotion across integer, float, and string `DfdlValue` variants.
    ///
    /// Confirms that narrow signed and unsigned subtypes (`Int`, `Short`, `Byte`, `UnsignedInt`,
    /// `UnsignedShort`, `UnsignedByte`) normalize to `Long`, while `UnsignedLong` and `Float`
    /// retain their types and `String` values are returned untouched (no implicit string-to-number
    /// coercion).
    ///
    /// # Promotion Table
    ///
    /// - `Int` / `Short` / `Byte` -> `Long`
    /// - `UnsignedInt` / `UnsignedShort` / `UnsignedByte` -> `Long`
    /// - `UnsignedLong` -> `UnsignedLong` (avoids signed `i64` overflow for values above `i64::MAX`)
    /// - `Float` -> `Float` (preserves 32-bit IEEE semantics)
    /// - `String` -> `String` (no implicit string-to-number coercion)
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    #[test]
    fn test_coerce_numeric_all_variants() {
        // Signed subtypes promote to `DfdlValue::Long`.
        assert_eq!(coerce_numeric(DfdlValue::Int(5)), DfdlValue::Long(5));
        assert_eq!(coerce_numeric(DfdlValue::Short(5)), DfdlValue::Long(5));
        assert_eq!(coerce_numeric(DfdlValue::Byte(5)), DfdlValue::Long(5));
        // Unsigned subtypes narrower than 64 bits promote to `DfdlValue::Long`.
        // `UnsignedInt(5)` -> `Long(5)`
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedInt(5)),
            DfdlValue::Long(5)
        );
        // `UnsignedShort(5)` -> `Long(5)`
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedShort(5)),
            DfdlValue::Long(5)
        );
        // `UnsignedByte(5)` -> `Long(5)`
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedByte(5)),
            DfdlValue::Long(5)
        );
        // `UnsignedLong` retains 64-bit unsigned representation without lossy cast to `i64`.
        assert_eq!(
            coerce_numeric(DfdlValue::UnsignedLong(5)),
            DfdlValue::UnsignedLong(5)
        );
        // `Float` retains 32-bit IEEE representation without widening to `Double`.
        assert_eq!(
            coerce_numeric(DfdlValue::Float(1.5)),
            DfdlValue::Float(1.5)
        );
        // Strings (even integer-formatted `"100"`) are never implicitly parsed into numbers.
        assert_eq!(
            coerce_numeric(DfdlValue::String(String::from("100"))),
            DfdlValue::String(String::from("100"))
        );
        // Decimal-formatted string `"2.5"` remains `DfdlValue::String`.
        assert_eq!(
            coerce_numeric(DfdlValue::String(String::from("2.5"))),
            DfdlValue::String(String::from("2.5"))
        );
        // Non-numeric string `"not_num"` passes through unchanged without error.
        assert_eq!(
            coerce_numeric(DfdlValue::String(String::from("not_num"))),
            DfdlValue::String(String::from("not_num"))
        );
    }

    /// Verifies high-scale `xs:decimal` formatting above 38 fractional digits and float `mod 0.0`.
    ///
    /// Multiplying `10^-20` by itself yields `10^-40` (40 fractional digits), testing that canonical
    /// decimal formatting neither overflows `i128` scale limits nor emits scientific notation.
    /// Also verifies that IEEE 754 `Double`/`Float` modulo `0.0` or `-0.0` returns `NaN`.
    ///
    /// # Test Cases
    ///
    /// - `Decimal("10^-20") * Decimal("10^-20")` -> `Decimal("0.0000000000000000000000000000000000000001")`.
    /// - `Double(5.0) mod Double(0.0)` -> `Double(NaN)`.
    /// - `Float(5.0) mod Float(-0.0)` -> `Float(NaN)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_exact_decimal_scale_above_38_canonical_formatting() {
        // Arrange & Act: multiply `10^-20 * 10^-20` to produce scale 40 (> 38) with exact canonical digits.
        let tiny = DfdlValue::Decimal(String::from("0.00000000000000000001"));
        let res = eval_binary(BinaryOp::Mul, tiny.clone(), tiny).unwrap();
        // Assert: leading fractional zeros are preserved without scientific notation (`1E-40`).
        assert_eq!(
            res,
            DfdlValue::Decimal(String::from("0.0000000000000000000000000000000000000001"))
        );

        // P1-9: IEEE float/double mod 0.0 returns NaN instead of raising an integer divide-by-zero error.
        match eval_binary(BinaryOp::Mod, DfdlValue::Double(5.0), DfdlValue::Double(0.0)).unwrap() {
            DfdlValue::Double(v) => assert!(v.is_nan()),
            other => panic!("expected NaN Double, got {:?}", other),
        }
        // Negative zero divisor `-0.0` on `Float` also produces `NaN`.
        match eval_mod(DfdlValue::Float(5.0), DfdlValue::Float(-0.0)).unwrap() {
            DfdlValue::Float(v) => assert!(v.is_nan()),
            other => panic!("expected NaN Float, got {:?}", other),
        }
    }

    /// Verifies strict `hexBinary` vs `string` equality rejection and exact `xs:decimal` rounding.
    ///
    /// Covers two regression invariants:
    /// 1. Comparing `xs:hexBinary` to `xs:string` with `=` must raise `DFDLErrorKind::SchemaDefinition`
    ///    instead of performing implicit hex-string coercion.
    /// 2. `fn:round-half-to-even`, `fn:ceiling`, and `fn:floor` evaluated through `eval_expr` must
    ///    round `xs:decimal` inputs in base-10 without binary `f64` representation errors (including
    ///    values above `2^53` such as `9007199254740993.1` and canonical trailing-zero stripping).
    ///
    /// # Test Cases
    ///
    /// - `HexBinary([0xAB, 0xCD]) eq String("ABCD")` -> `Err(SchemaDefinition)`.
    /// - `fn:round-half-to-even(xs:decimal('1.005'), 2)` -> `Decimal("1")`.
    /// - `fn:round-half-to-even(xs:decimal('1.015'), 2)` -> `Decimal("1.02")`.
    /// - `fn:ceiling(xs:decimal('9007199254740993.1'))` -> `Decimal("9007199254740994")`.
    /// - `fn:floor(xs:decimal('-9007199254740993.1'))` -> `Decimal("-9007199254740994")`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    #[test]
    fn test_wave_pu11_eq_hexbinary_and_exact_rounding() {
        // P0-28: hexBinary == string is a TypeError/SchemaDefinition (must NOT cross-coerce).
        let eq_err = eval_binary(
            BinaryOp::Eq,
            DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD]),
            DfdlValue::String(String::from("ABCD")),
        )
        .unwrap_err();
        assert_eq!(eq_err.kind, DFDLErrorKind::SchemaDefinition);

        // P0-30: Exact base-10 rounding for xs:decimal and IEEE floats without f64 drift.
        // Arrange: minimal infoset rooted at `/root` for full expression parser + evaluator roundtrip.
        let doc = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        let path = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]);
        // `1.005` rounds half-to-even to `1.00`, canonically formatted without trailing zeros as `"1"`.
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:round-half-to-even(xs:decimal('1.005'), 2)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("1"))
        );
        // `1.015` rounds half-to-even up to `"1.02"`.
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:round-half-to-even(xs:decimal('1.015'), 2)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("1.02"))
        );
        // `9007199254740993.1` exceeds `f64` 53-bit significand precision; ceiling must yield `...994`.
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:ceiling(xs:decimal('9007199254740993.1'))").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("9007199254740994"))
        );
        // `-9007199254740993.1` exceeds `f64` precision; floor must round away from zero to `...-994`.
        assert_eq!(
            eval_expr(
                &crate::expr::parse_expr("fn:floor(xs:decimal('-9007199254740993.1'))").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("-9007199254740994"))
        );
    }

