//! Unit tests for DFDL 1.0 and XPath 2.0 expression operators, coercions, and built-ins.
//!
//! # Architecture Role
//!
//! Exercises the core expression evaluation primitives exposed by `crate::expr::eval::operators`,
//! `crate::expr::eval::helpers`, `crate::expr::eval::functions`, `crate::expr::eval::navigation`,
//! and `crate::expr::eval::eval_expr` against isolated `DfdlValue`, `ExprAst`, and
//! `InfosetDocument` fixtures without requiring a full parser or unparser pipeline.
//!
//! # Key Invariants Verified
//!
//! - **XPath 2.0 numeric promotion**: binary `+`, `-`, `*`, `div`, `idiv`, and `mod` follow
//!   `integer -> Decimal -> Float -> Double` promotion rules, while `eval_binary` widens
//!   bounded integers (`Short`, `Byte`, `Unsigned*`) via `coerce_numeric`.
//! - **Exact base-10 and 64-bit unsigned arithmetic**: `xs:decimal` avoids IEEE 754 drift
//!   and handles 38-digit long division without `u128` overflow; `xs:unsignedLong` values
//!   above `i64::MAX` do not wrap to negative.
//! - **Strict division/modulo and overflow guards**: checked integer overflow raises errors;
//!   integer/decimal division or modulo by zero errors, whereas IEEE `Float`/`Double` modulo
//!   by zero yields `NaN` and `idiv` rejects `NaN` and infinite dividends.
//! - **Type-strict comparisons**: `xs:string` comparisons use lexical codepoint order rather
//!   than implicit numeric parsing, and `xs:dateTime`/`xs:date`/`xs:time` comparisons normalize
//!   explicit timezone offsets.
//! - **EBV, constructors, built-ins, and recursion safety**: verifies `value_to_bool`,
//!   `extract_date_str`, `xs:*`/`dfdl:*` constructors, XPath/DFDL built-ins, recursive
//!   `calc_elem_value_length`, `IfThenElse` Effective Boolean Value, and `MAX_EVAL_DEPTH`
//!   non-leaking error recovery.
//!
//! # Operator & Coercion Matrix
//!
//! ```text
//! eval_binary(op, L, R)
//!   ├── arithmetic (+,-,*,div,idiv,mod) ──► requires numeric simple_type (else SchemaDefinition)
//!   ├── coerce_numeric(L/R)              ──► Int/Short/Byte/UnsignedInt/Short/Byte -> Long
//!   │                                        (UnsignedLong, Float, Double, Decimal preserved)
//!   ├── integer div integer              ──► Decimal (normalized: "3", "2.5")
//!   ├── integer idiv integer             ──► Int (if both Int) or Long; NaN/Inf dividend errors
//!   └── Float/Double mod 0.0             ──► NaN (integer/Decimal mod 0 errors)
//! ```
//!
//! # Test Isolation & Fixtures
//!
//! - Direct `eval_*` entrypoints (`eval_add`, `eval_sub`, `eval_mul`, `eval_div`, `eval_idiv`,
//!   `eval_mod`, `eval_eq`, `eval_cmp`) test operator-level promotion and `TypeError`/`Parse`
//!   handling without `coerce_numeric` pre-widening.
//! - Context-free function and AST tests construct an empty `ExprContext` at `InfosetPath::root()`
//!   so evaluations never depend on parser/unparser engines or schema compilation.
//! - Note the distinction between the test helper `value_to_bool` (only `"true"` / `"1"` strings
//!   are truthy) and XPath 2.0 `eval_expr_ebv` used by `IfThenElse` (all non-empty strings are
//!   truthy).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) — Numeric simple types
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Calendar simple types
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) — DFDL entities
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — Expression language
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) — Operators and promotion
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — Built-in functions
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — Constructor functions
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — Core expression subset
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Operator semantics and Effective Boolean Value
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in simple datatypes

use super::*;

    /// Verifies binary arithmetic operations (`add`, `sub`, `mul`, `div`, `idiv`, `mod`) across numeric types.
    ///
    /// Exercises both direct operator entrypoints (`eval_add`, `eval_sub`, `eval_mul`, `eval_div`,
    /// `eval_idiv`, `eval_mod`) and `eval_binary` with `BinaryOp::Add` to validate numeric type
    /// promotion, checked integer overflow, division-by-zero handling, and IEEE 754 edge cases.
    ///
    /// # Promotion & Coercion Matrix
    ///
    /// ```text
    /// Int   + Int     -> Int       | Int   div Int    -> Decimal
    /// Int   + Long    -> Long      | Long  div Long   -> Decimal
    /// Long  + Decimal -> Decimal   | Dec   div Float  -> Float
    /// Dec   + Float   -> Float     | Float div Double -> Double
    /// Short/Byte/U*   -> Long (via eval_binary -> coerce_numeric)
    /// ```
    ///
    /// # Behavior Verified
    ///
    /// - Same-type and cross-type numeric promotion along `Int`/`Long` `->` `Decimal` `->` `Float` `->` `Double`.
    /// - `eval_binary` widens `Short`, `Byte`, `UnsignedLong`, `UnsignedInt`, `UnsignedShort`, and
    ///   `UnsignedByte` operands to `DfdlValue::Long` via `coerce_numeric` prior to addition.
    /// - Checked overflow on `i32::MAX`/`i32::MIN` and `i64::MAX`/`i64::MIN` raises an error.
    /// - Integer `div` produces `DfdlValue::Decimal` (e.g., `5 div 2 -> "2.5"`, `6 div 2 -> "3"`),
    ///   while `Float`/`Double` `div` preserves IEEE 754 floating-point results.
    /// - `idiv` truncates quotients toward zero into `Long`/`Int`, rejects `NaN`, infinite
    ///   dividends, and zero divisors, and returns `0` when dividing a finite value by `+Infinity`.
    /// - `mod` returns `NaN` for `Float`/`Double` modulo `0.0` while rejecting `0` for
    ///   integers/decimals (`DFDLErrorKind::Parse` with `IntegerDivByZero`).
    /// - Non-numeric (`String`) operands raise `DFDLErrorKind::TypeError` across direct arithmetic
    ///   evaluators.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Symmetrical promotion is verified in both `(A, B)` and `(B, A)` argument positions so
    ///   operator dispatch is commutative with respect to type widening.
    /// - Exact `Decimal` operations preserve base-10 precision and strip redundant trailing `.0`
    ///   digits on integral division results.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_eval_arithmetic_combinations() {
        use crate::expr::ast::BinaryOp;

        // Additions: same-width 32-bit signed integer addition (`xs:int + xs:int`)
        // preserves `Int` without promoting to `Long` when within `i32` range.
        assert_eq!(
            eval_add(DfdlValue::Int(5), DfdlValue::Int(10)).unwrap(),
            DfdlValue::Int(15)
        );
        // Same-width 64-bit signed integer addition (`xs:long + xs:long`)
        // preserves `Long` using checked `i64` arithmetic.
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Long(10)).unwrap(),
            DfdlValue::Long(15)
        );
        // Mixed `Int` + `Long` widens the narrower 32-bit left operand to `i64`
        // before performing checked addition.
        assert_eq!(
            eval_add(DfdlValue::Int(5), DfdlValue::Long(10)).unwrap(),
            DfdlValue::Long(15)
        );
        // Reverse operand order (`Long` + `Int`) promotes the right operand
        // symmetrically to `Long`, ensuring commutativity of result types.
        assert_eq!(
            eval_add(DfdlValue::Long(10), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(15)
        );
        // Pure IEEE 754 `Float` addition (`xs:float + xs:float`) preserves
        // single-precision `f32` semantics.
        assert_eq!(
            eval_add(DfdlValue::Float(1.0), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(3.5)
        );
        // Pure IEEE 754 `Double` addition (`xs:double + xs:double`) preserves
        // double-precision `f64` semantics.
        assert_eq!(
            eval_add(DfdlValue::Double(1.0), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(3.5)
        );
        // Mixed `Long` + `Double` promotes the integer operand to `f64`
        // per XPath 2.0 numeric type promotion (`xs:integer -> xs:double`).
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        // Reverse order (`Double` + `Long`) promotes the right integer operand
        // symmetrically to `Double`.
        assert_eq!(
            eval_add(DfdlValue::Double(2.5), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        // Mixed `Long` + `Float` promotes the integer operand to `f32`
        // per XPath 2.0 (`xs:integer -> xs:float`), without widening to `Double`.
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(7.5)
        );
        // Reverse order (`Float` + `Long`) promotes the right integer operand
        // symmetrically to `Float`.
        assert_eq!(
            eval_add(DfdlValue::Float(2.5), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Float(7.5)
        );
        // Exact `Decimal` addition aligns base-10 scales (`10.50 + 5.25 = 15.75`)
        // via `ExactDecimal` without binary floating-point rounding drift.
        assert_eq!(
            eval_add(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Decimal(String::from("5.25"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("15.75"))
        );
        // Mixed `Decimal` + `Long` promotes the integer operand into `ExactDecimal`
        // (`xs:integer -> xs:decimal`) and retains exact decimal precision.
        assert_eq!(
            eval_add(DfdlValue::Decimal(String::from("10.5")), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Decimal(String::from("15.5"))
        );
        // Reverse order (`Long` + `Decimal`) promotes the left integer operand
        // symmetrically to `Decimal`.
        assert_eq!(
            eval_add(DfdlValue::Long(5), DfdlValue::Decimal(String::from("10.5"))).unwrap(),
            DfdlValue::Decimal(String::from("15.5"))
        );
        // Mixed `Decimal` + `Double` promotes the exact decimal to `f64`
        // per XPath 2.0 (`xs:decimal -> xs:double`).
        assert_eq!(
            eval_add(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Double(2.0)
            )
            .unwrap(),
            DfdlValue::Double(12.5)
        );
        // Mixed `Decimal` + `Float` promotes the exact decimal to `f32`
        // per XPath 2.0 (`xs:decimal -> xs:float`).
        assert_eq!(
            eval_add(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Float(2.0)
            )
            .unwrap(),
            DfdlValue::Float(12.5)
        );
        // Reverse order (`Double` + `Decimal`) promotes the right decimal operand
        // symmetrically to `Double`.
        assert_eq!(
            eval_add(
                DfdlValue::Double(2.0),
                DfdlValue::Decimal(String::from("10.5"))
            )
            .unwrap(),
            DfdlValue::Double(12.5)
        );
        // Reverse order (`Float` + `Decimal`) promotes the right decimal operand
        // symmetrically to `Float`.
        assert_eq!(
            eval_add(
                DfdlValue::Float(2.0),
                DfdlValue::Decimal(String::from("10.5"))
            )
            .unwrap(),
            DfdlValue::Float(12.5)
        );
        // Checked addition overflow on `Int` (`i32::MAX + 1`) must fail via `checked_add`
        // rather than wrapping around to `i32::MIN`.
        assert!(eval_add(DfdlValue::Int(i32::MAX), DfdlValue::Int(1)).is_err());
        // Checked addition overflow on `Long` (`i64::MAX + 1`) must fail via `checked_add`
        // rather than wrapping around to `i64::MIN`.
        assert!(eval_add(DfdlValue::Long(i64::MAX), DfdlValue::Long(1)).is_err());
        // Mixed `Int` + `Long` overflow (`i32::MAX + i64::MAX`): `Int` promotes to `Long` first
        // and the combined sum exceeds `i64::MAX`, raising an overflow error.
        assert!(eval_add(DfdlValue::Int(i32::MAX), DfdlValue::Long(i64::MAX)).is_err());
        // Non-numeric `String` left operand is rejected with `DFDLErrorKind::TypeError`
        // (direct `eval_add` does not implicitly parse numeric strings).
        assert!(eval_add(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Arithmetic via `eval_binary` exercises `coerce_numeric` on `Short`, `Byte`, and `Unsigned*`.
        // Note: `eval_binary` pre-widens all 8/16/32-bit integer types to `Long` before dispatch.
        // `Short` operands widen to `DfdlValue::Long` before addition.
        assert_eq!(
            eval_binary(BinaryOp::Add, DfdlValue::Short(5), DfdlValue::Short(10)).unwrap(),
            DfdlValue::Long(15)
        );
        // `Byte` operands widen to `DfdlValue::Long` before addition.
        assert_eq!(
            eval_binary(BinaryOp::Add, DfdlValue::Byte(5), DfdlValue::Byte(10)).unwrap(),
            DfdlValue::Long(15)
        );
        // `UnsignedLong` values fitting in `i64` coerce to `DfdlValue::Long` inside `eval_add`
        // when paired in `eval_binary` if within signed bounds, yielding `Long(15)`.
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedLong(5),
                DfdlValue::UnsignedLong(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        // `UnsignedInt` operands widen to `DfdlValue::Long` via `coerce_numeric`
        // (all `u32` values fit losslessly in signed `i64`).
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedInt(5),
                DfdlValue::UnsignedInt(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        // `UnsignedShort` operands widen to `DfdlValue::Long` via `coerce_numeric`
        // (all `u16` values fit losslessly in signed `i64`).
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedShort(5),
                DfdlValue::UnsignedShort(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        // `UnsignedByte` operands widen to `DfdlValue::Long` via `coerce_numeric`
        // (all `u8` values fit losslessly in signed `i64`).
        assert_eq!(
            eval_binary(
                BinaryOp::Add,
                DfdlValue::UnsignedByte(5),
                DfdlValue::UnsignedByte(10)
            )
            .unwrap(),
            DfdlValue::Long(15)
        );

        // Subtractions: same-width 32-bit `Int` subtraction preserves `Int`
        // when operands do not require `Long` promotion.
        assert_eq!(
            eval_sub(DfdlValue::Int(10), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Int(5)
        );
        // Same-width 64-bit `Long` subtraction preserves `Long` using checked `i64`.
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Long(5)
        );
        // Mixed `Int` - `Long` promotes the 32-bit minuend to `Long`.
        assert_eq!(
            eval_sub(DfdlValue::Int(10), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Long(5)
        );
        // Mixed `Long` - `Int` promotes the 32-bit subtrahend to `Long`.
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(5)
        );
        // Pure IEEE 754 `Float` subtraction preserves single precision (`f32`).
        assert_eq!(
            eval_sub(DfdlValue::Float(5.0), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(2.5)
        );
        // Pure IEEE 754 `Double` subtraction preserves double precision (`f64`).
        assert_eq!(
            eval_sub(DfdlValue::Double(5.0), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(2.5)
        );
        // Mixed `Long` - `Double` promotes the integer minuend to `Double`.
        assert_eq!(
            eval_sub(DfdlValue::Long(5), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(2.5)
        );
        // Mixed `Double` - `Long` promotes the integer subtrahend to `Double`.
        assert_eq!(
            eval_sub(DfdlValue::Double(5.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Double(3.0)
        );
        // Mixed `Long` - `Float` promotes the integer minuend to `Float`.
        assert_eq!(
            eval_sub(DfdlValue::Long(5), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(2.5)
        );
        // Mixed `Float` - `Long` promotes the integer subtrahend to `Float`.
        assert_eq!(
            eval_sub(DfdlValue::Float(5.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Float(3.0)
        );
        // Exact `Decimal` subtraction aligns base-10 scales (`10.50 - 5.25 = 5.25`)
        // via `ExactDecimal` without rounding error.
        assert_eq!(
            eval_sub(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Decimal(String::from("5.25"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("5.25"))
        );
        // Mixed `Decimal` - `Long` promotes the integer subtrahend to `Decimal`.
        assert_eq!(
            eval_sub(DfdlValue::Decimal(String::from("10.5")), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Decimal(String::from("5.5"))
        );
        // Mixed `Long` - `Decimal` promotes the integer minuend to `Decimal`.
        assert_eq!(
            eval_sub(DfdlValue::Long(10), DfdlValue::Decimal(String::from("5.5"))).unwrap(),
            DfdlValue::Decimal(String::from("4.5"))
        );
        // Mixed `Decimal` - `Double` promotes the decimal minuend to `Double`.
        assert_eq!(
            eval_sub(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Double(2.0)
            )
            .unwrap(),
            DfdlValue::Double(8.5)
        );
        // Mixed `Decimal` - `Float` promotes the decimal minuend to `Float`.
        assert_eq!(
            eval_sub(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Float(2.0)
            )
            .unwrap(),
            DfdlValue::Float(8.5)
        );
        // Reverse order (`Double` - `Decimal`) promotes the decimal subtrahend to `Double`.
        assert_eq!(
            eval_sub(
                DfdlValue::Double(10.5),
                DfdlValue::Decimal(String::from("2.0"))
            )
            .unwrap(),
            DfdlValue::Double(8.5)
        );
        // Reverse order (`Float` - `Decimal`) promotes the decimal subtrahend to `Float`.
        assert_eq!(
            eval_sub(
                DfdlValue::Float(10.5),
                DfdlValue::Decimal(String::from("2.0"))
            )
            .unwrap(),
            DfdlValue::Float(8.5)
        );
        // Checked subtraction underflow on `Int` (`i32::MIN - 1`) must return an overflow error
        // instead of wrapping around to `i32::MAX`.
        assert!(eval_sub(DfdlValue::Int(i32::MIN), DfdlValue::Int(1)).is_err());
        // Checked subtraction underflow on `Long` (`i64::MIN - 1`) must return an overflow error
        // instead of wrapping around to `i64::MAX`.
        assert!(eval_sub(DfdlValue::Long(i64::MIN), DfdlValue::Long(1)).is_err());
        // Non-numeric `String` operand is rejected in `eval_sub` with `DFDLErrorKind::TypeError`.
        assert!(eval_sub(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Multiplications: same-width `Int` multiplication preserves `Int`
        // when the product fits within signed 32-bit bounds.
        assert_eq!(
            eval_mul(DfdlValue::Int(5), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Int(15)
        );
        // Same-width `Long` multiplication preserves `Long` using checked `i64`.
        assert_eq!(
            eval_mul(DfdlValue::Long(5), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(15)
        );
        // Mixed `Int` * `Long` promotes the 32-bit left operand to `Long`.
        assert_eq!(
            eval_mul(DfdlValue::Int(5), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(15)
        );
        // Mixed `Long` * `Int` promotes the 32-bit right operand to `Long`.
        assert_eq!(
            eval_mul(DfdlValue::Long(5), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Long(15)
        );
        // Pure IEEE 754 `Float` multiplication preserves single precision (`f32`).
        assert_eq!(
            eval_mul(DfdlValue::Float(2.0), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(6.0)
        );
        // Pure IEEE 754 `Double` multiplication preserves double precision (`f64`).
        assert_eq!(
            eval_mul(DfdlValue::Double(2.0), DfdlValue::Double(3.0)).unwrap(),
            DfdlValue::Double(6.0)
        );
        // Mixed `Long` * `Double` promotes the integer left operand to `Double`.
        assert_eq!(
            eval_mul(DfdlValue::Long(2), DfdlValue::Double(3.0)).unwrap(),
            DfdlValue::Double(6.0)
        );
        // Reverse order (`Double` * `Long`) promotes the right operand symmetrically to `Double`.
        assert_eq!(
            eval_mul(DfdlValue::Double(2.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Double(6.0)
        );
        // Mixed `Long` * `Float` promotes the integer left operand to `Float`.
        assert_eq!(
            eval_mul(DfdlValue::Long(2), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(6.0)
        );
        // Reverse order (`Float` * `Long`) promotes the right operand symmetrically to `Float`.
        assert_eq!(
            eval_mul(DfdlValue::Float(2.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Float(6.0)
        );
        // Exact `Decimal` multiplication (`2.5 * 3.0 = 7.50`) strips redundant
        // trailing fractional zeros to produce canonical `"7.5"`.
        assert_eq!(
            eval_mul(
                DfdlValue::Decimal(String::from("2.5")),
                DfdlValue::Decimal(String::from("3.0"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("7.5"))
        );
        // Mixed `Decimal` * `Long` promotes the integer operand to `Decimal`.
        assert_eq!(
            eval_mul(DfdlValue::Decimal(String::from("2.5")), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Decimal(String::from("7.5"))
        );
        // Reverse order (`Long` * `Decimal`) promotes symmetrically to `Decimal`.
        assert_eq!(
            eval_mul(DfdlValue::Long(3), DfdlValue::Decimal(String::from("2.5"))).unwrap(),
            DfdlValue::Decimal(String::from("7.5"))
        );
        // Mixed `Decimal` * `Double` promotes the decimal operand to `Double`.
        assert_eq!(
            eval_mul(
                DfdlValue::Decimal(String::from("2.5")),
                DfdlValue::Double(3.0)
            )
            .unwrap(),
            DfdlValue::Double(7.5)
        );
        // Mixed `Decimal` * `Float` promotes the decimal operand to `Float`.
        assert_eq!(
            eval_mul(
                DfdlValue::Decimal(String::from("2.5")),
                DfdlValue::Float(3.0)
            )
            .unwrap(),
            DfdlValue::Float(7.5)
        );
        // Checked multiplication overflow on `Int` (`i32::MAX * 2`) must return an error
        // rather than silently truncating or wrapping in two's complement.
        assert!(eval_mul(DfdlValue::Int(i32::MAX), DfdlValue::Int(2)).is_err());
        // Checked multiplication overflow on `Long` (`i64::MAX * 2`) must return an error
        // rather than wrapping around.
        assert!(eval_mul(DfdlValue::Long(i64::MAX), DfdlValue::Long(2)).is_err());
        // Mixed `Int` * `Long` overflow (`i32::MAX * i64::MAX`) promotes `Int` to `Long`,
        // exceeds `i64::MAX`, and fails checked multiplication.
        assert!(eval_mul(DfdlValue::Int(i32::MAX), DfdlValue::Long(i64::MAX)).is_err());
        // Non-numeric `String` operand is rejected in `eval_mul` with `DFDLErrorKind::TypeError`.
        assert!(eval_mul(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Regular division (`div`): pure `Double` division (`f64 / f64`)
        // preserves `Double` precision.
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Pure `Float` division (`f32 / f32`) preserves `Float` precision.
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // Mixed `Double` div `Float` promotes the `Float` divisor to `Double`
        // (`xs:float -> xs:double`).
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Mixed `Float` div `Double` promotes the `Float` dividend symmetrically to `Double`
        // (`xs:float -> xs:double`).
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Mixed `Long` div `Double` promotes the 64-bit integer dividend to `Double`
        // (`xs:integer -> xs:double`).
        assert_eq!(
            eval_div(DfdlValue::Long(10), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Mixed `Double` div `Long` promotes the 64-bit integer divisor to `Double`
        // (`xs:integer -> xs:double`).
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Mixed `Int` div `Double` promotes the 32-bit integer dividend to `Double`
        // (`xs:int -> xs:double`).
        assert_eq!(
            eval_div(DfdlValue::Int(10), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Mixed `Double` div `Int` promotes the 32-bit integer divisor to `Double`
        // (`xs:int -> xs:double`).
        assert_eq!(
            eval_div(DfdlValue::Double(10.0), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Mixed `Long` div `Float` promotes the 64-bit integer dividend to `Float`
        // (`xs:integer -> xs:float`).
        assert_eq!(
            eval_div(DfdlValue::Long(10), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // Mixed `Float` div `Long` promotes the 64-bit integer divisor to `Float`
        // (`xs:integer -> xs:float`).
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // Mixed `Int` div `Float` promotes the 32-bit integer dividend to `Float`
        // (`xs:int -> xs:float`).
        assert_eq!(
            eval_div(DfdlValue::Int(10), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // Mixed `Float` div `Int` promotes the 32-bit integer divisor to `Float`
        // (`xs:int -> xs:float`).
        assert_eq!(
            eval_div(DfdlValue::Float(10.0), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // Per XPath 2.0 F&O §6.2.4, `xs:integer div xs:integer` returns `xs:decimal`;
        // exact integer quotients normalize without trailing `.0` (`"3"`).
        assert_eq!(
            eval_div(DfdlValue::Long(6), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        // Non-integral `Long` quotient retains exact fractional digits (`"2.5"`).
        assert_eq!(
            eval_div(DfdlValue::Long(5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        // Exact `Int` div `Int` quotient promotes to `Decimal` and strips `.0` (`"3"`).
        assert_eq!(
            eval_div(DfdlValue::Int(6), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        // Non-integral `Int` div `Int` quotient returns `Decimal("2.5")`,
        // avoiding integer truncation (which is reserved for `idiv`).
        assert_eq!(
            eval_div(DfdlValue::Int(5), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        // Mixed `Int` div `Long` promotes `Int` to `Long` then divides into canonical `Decimal("3")`.
        assert_eq!(
            eval_div(DfdlValue::Int(6), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        // Mixed `Int` div `Long` fractional quotient returns exact `Decimal("2.5")`
        // without binary floating-point rounding.
        assert_eq!(
            eval_div(DfdlValue::Int(5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        // Mixed `Long` div `Int` promotes `Int` divisor to `Long` and returns `Decimal("3")`.
        assert_eq!(
            eval_div(DfdlValue::Long(6), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("3"))
        );
        // Mixed `Long` div `Int` fractional quotient returns exact `Decimal("2.5")`
        // symmetrically with `Int` div `Long`.
        assert_eq!(
            eval_div(DfdlValue::Long(5), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        // Division by integer or decimal zero must raise a processing error (`FOAR0001`).
        // Unlike IEEE 754 floats (which produce `±Infinity`), exact integers/decimals always fault.
        // `Long` divisor zero check (`10 div 0`) returns `IntegerDivByZero`:
        assert!(eval_div(DfdlValue::Long(10), DfdlValue::Long(0)).is_err());
        // `Int` divisor zero check (`10 div 0`) returns `IntegerDivByZero`:
        assert!(eval_div(DfdlValue::Int(10), DfdlValue::Int(0)).is_err());
        // Mixed `Int` div `Long(0)` check (zero after `Int -> Long` promotion):
        assert!(eval_div(DfdlValue::Int(10), DfdlValue::Long(0)).is_err());
        // Mixed `Long` div `Int(0)` check (zero after `Int -> Long` promotion):
        assert!(eval_div(DfdlValue::Long(10), DfdlValue::Int(0)).is_err());
        // `Decimal` dividend with `Long(0)` divisor check (integer promotes to `Decimal("0")`):
        assert!(eval_div(DfdlValue::Decimal(String::from("10")), DfdlValue::Long(0)).is_err());
        // `Long` dividend with `Decimal("0")` divisor check (dividend promotes to `Decimal`):
        assert!(eval_div(DfdlValue::Long(10), DfdlValue::Decimal(String::from("0"))).is_err());
        // Mixed `Decimal` div `Double` promotes the decimal dividend to `f64`
        // per XPath 2.0 (`xs:decimal -> xs:double`).
        assert_eq!(
            eval_div(
                DfdlValue::Decimal(String::from("10")),
                DfdlValue::Double(2.0)
            )
            .unwrap(),
            DfdlValue::Double(5.0)
        );
        // Mixed `Decimal` div `Float` promotes the decimal dividend to `f32`
        // per XPath 2.0 (`xs:decimal -> xs:float`).
        assert_eq!(
            eval_div(
                DfdlValue::Decimal(String::from("10")),
                DfdlValue::Float(2.0)
            )
            .unwrap(),
            DfdlValue::Float(5.0)
        );
        // Reverse order (`Double` div `Decimal`) promotes the decimal divisor to `Double`.
        assert_eq!(
            eval_div(
                DfdlValue::Double(10.0),
                DfdlValue::Decimal(String::from("2"))
            )
            .unwrap(),
            DfdlValue::Double(5.0)
        );
        // Reverse order (`Float` div `Decimal`) promotes the decimal divisor to `Float`.
        assert_eq!(
            eval_div(
                DfdlValue::Float(10.0),
                DfdlValue::Decimal(String::from("2"))
            )
            .unwrap(),
            DfdlValue::Float(5.0)
        );
        // Reject non-numeric `String` dividend in `div` with `DFDLErrorKind::TypeError`.
        assert!(eval_div(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Integer division (`idiv`): truncates toward zero per XPath 2.0 F&O §6.2.5;
        // `Long idiv Long` returns `DfdlValue::Long`.
        assert_eq!(
            eval_idiv(DfdlValue::Long(10), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(3)
        );
        // Same-width `Int idiv Int` preserves the 32-bit `Int` result type
        // (except overflow like `i32::MIN idiv -1`).
        assert_eq!(
            eval_idiv(DfdlValue::Int(10), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Int(3)
        );
        // `idiv` on `Double` operands truncates the floating-point quotient (`10.5 / 3.2 = 3.28125`)
        // toward zero into `Long(3)`.
        assert_eq!(
            eval_idiv(DfdlValue::Double(10.5), DfdlValue::Double(3.2)).unwrap(),
            DfdlValue::Long(3)
        );
        // Mixed `Decimal idiv Long` truncates the exact quotient (`10.5 / 3 = 3.5`)
        // toward zero into `Long(3)`.
        assert_eq!(
            eval_idiv(DfdlValue::Decimal(String::from("10.5")), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(3)
        );
        // Reverse order (`Long idiv Decimal`) promotes `10` to `Decimal` and truncates to `Long(3)`.
        assert_eq!(
            eval_idiv(DfdlValue::Long(10), DfdlValue::Decimal(String::from("3.0"))).unwrap(),
            DfdlValue::Long(3)
        );
        // Per XPath 2.0 `idiv`, `NaN` dividend raises an error (`FOAR0002`) because
        // `NaN` cannot be truncated to a finite integer.
        assert!(eval_idiv(DfdlValue::Double(f64::NAN), DfdlValue::Double(3.0)).is_err());
        // Infinite dividend in `idiv` raises an error (`FOAR0002`) because the quotient
        // is unbounded and cannot fit in an integer type.
        assert!(eval_idiv(DfdlValue::Double(f64::INFINITY), DfdlValue::Double(3.0)).is_err());
        // Finite dividend divided by `+Infinity` yields exact `Long(0)` per XPath 2.0 `idiv`
        // (`trunc(finite / +INF) == trunc(0.0) == 0`).
        assert_eq!(
            eval_idiv(DfdlValue::Double(3.0), DfdlValue::Double(f64::INFINITY)).unwrap(),
            DfdlValue::Long(0)
        );
        // Division by floating-point zero (`0.0`) in `idiv` raises an error (`FOAR0001`),
        // unlike IEEE `div` which yields `±Infinity`.
        assert!(eval_idiv(DfdlValue::Double(10.0), DfdlValue::Double(0.0)).is_err());
        // Division by decimal zero (`"0.0"`) in `idiv` raises an error (`IntegerDivByZero`).
        assert!(eval_idiv(
            DfdlValue::Decimal(String::from("10.0")),
            DfdlValue::Decimal(String::from("0.0"))
        )
        .is_err());
        // Division by integer zero (`0`) in `idiv` raises an error (`IntegerDivByZero`).
        assert!(eval_idiv(DfdlValue::Long(10), DfdlValue::Long(0)).is_err());
        // Non-numeric `String` operand is rejected in `eval_idiv` with `DFDLErrorKind::TypeError`.
        assert!(eval_idiv(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());

        // Modulo (`mod`): `Long mod Long` returns integer remainder in `Long`
        // (`10 - 3 * (10 idiv 3) = 1`).
        assert_eq!(
            eval_mod(DfdlValue::Long(10), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Long(1)
        );
        // Same-width `Int mod Int` preserves the 32-bit `Int` result type.
        assert_eq!(
            eval_mod(DfdlValue::Int(10), DfdlValue::Int(3)).unwrap(),
            DfdlValue::Int(1)
        );
        // IEEE 754 `Double mod Double` computes `10.5 % 3.0` and returns `Double(1.5)`.
        assert_eq!(
            eval_mod(DfdlValue::Double(10.5), DfdlValue::Double(3.0)).unwrap(),
            DfdlValue::Double(1.5)
        );
        // IEEE 754 `Float mod Float` computes `10.5f32 % 3.0f32` and returns `Float(1.5)`.
        assert_eq!(
            eval_mod(DfdlValue::Float(10.5), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(1.5)
        );
        // Exact `Decimal mod Decimal` computes base-10 remainder (`10.5 - 3 * 3.0 = 1.5`)
        // via `ExactDecimal` without binary floating-point inaccuracy.
        assert_eq!(
            eval_mod(
                DfdlValue::Decimal(String::from("10.5")),
                DfdlValue::Decimal(String::from("3.0"))
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("1.5"))
        );
        // IEEE 754 `Double` modulo `0.0` returns `NaN` rather than an error per XPath F&O §6.2.6.
        // We check `is_nan()` with `matches!` because `NaN != NaN` under `PartialEq`.
        assert!(matches!(
            eval_mod(DfdlValue::Double(10.5), DfdlValue::Double(0.0)),
            Ok(DfdlValue::Double(v)) if v.is_nan()
        ));
        // IEEE 754 `Float` modulo `0.0` likewise returns `NaN` (`v.is_nan()`).
        assert!(matches!(
            eval_mod(DfdlValue::Float(10.5), DfdlValue::Float(0.0)),
            Ok(DfdlValue::Float(v)) if v.is_nan()
        ));
        // Exact `Decimal` modulo by `"0.0"` must raise a division-by-zero error (`IntegerDivByZero`)
        // because `xs:decimal` has no `NaN` representation.
        assert!(eval_mod(
            DfdlValue::Decimal(String::from("10.5")),
            DfdlValue::Decimal(String::from("0.0"))
        )
        .is_err());
        // Integer modulo by `0` must raise a division-by-zero error (`IntegerDivByZero`).
        assert!(eval_mod(DfdlValue::Long(10), DfdlValue::Long(0)).is_err());
        // Non-numeric `String` operand is rejected in `eval_mod` with `DFDLErrorKind::TypeError`.
        assert!(eval_mod(DfdlValue::String(String::from("a")), DfdlValue::Int(1)).is_err());
    }

    /// Verifies relational comparisons (`lt`, `le`, `gt`, `ge`) across scalar types.
    ///
    /// Evaluates value-comparison ordering operators via `eval_binary` for `xs:string`, `xs:float`,
    /// `xs:double`, `xs:decimal`, and `xs:boolean` operands, returning `DfdlValue::Boolean`.
    ///
    /// # Behavior Verified
    ///
    /// - `String` ordering compares Unicode scalar values lexicographically (`"apple" < "banana"`).
    /// - `Float` and `Double` comparisons handle strict (`Lt`, `Gt`) and non-strict (`Le`, `Ge`)
    ///   inequalities accurately, including equality boundaries (`2.0 le 2.0`, `2.0 ge 2.0`).
    /// - `Decimal` comparisons compare exact base-10 magnitudes via `ExactDecimal` ordering
    ///   (`1.5 < 2.5`, `3.5 > 2.5`) without floating-point rounding.
    /// - `Boolean` ordering treats `false < true` per XPath 2.0 `op:boolean-less-than`.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Notice that `eval_binary` skips `coerce_numeric` when both operands are `DfdlValue::String`,
    ///   preserving pure codepoint ordering.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_eval_relational_comparisons() {
        use crate::expr::ast::BinaryOp;

        // String ordering: compares Unicode scalar values lexicographically (`"apple" < "banana"`),
        // independent of string length.
        assert_eq!(
            eval_binary(
                BinaryOp::Lt,
                DfdlValue::String(String::from("apple")),
                DfdlValue::String(String::from("banana"))
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Strict greater-than returns `false` when the left string precedes the right string
        // in codepoint order.
        assert_eq!(
            eval_binary(
                BinaryOp::Gt,
                DfdlValue::String(String::from("apple")),
                DfdlValue::String(String::from("banana"))
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // Float comparisons (`xs:float`): strict less-than (`1.0 lt 2.0`) evaluates to `true`.
        assert_eq!(
            eval_binary(BinaryOp::Lt, DfdlValue::Float(1.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-strict less-or-equal (`2.0 le 2.0`) holds at equality boundary.
        assert_eq!(
            eval_binary(BinaryOp::Le, DfdlValue::Float(2.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Strict greater-than (`3.0 gt 2.0`) evaluates to `true`.
        assert_eq!(
            eval_binary(BinaryOp::Gt, DfdlValue::Float(3.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-strict greater-or-equal (`2.0 ge 2.0`) holds at equality boundary.
        assert_eq!(
            eval_binary(BinaryOp::Ge, DfdlValue::Float(2.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Double comparisons (`xs:double`): strict less-than (`1.0 lt 2.0`) evaluates to `true`.
        assert_eq!(
            eval_binary(BinaryOp::Lt, DfdlValue::Double(1.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-strict less-or-equal (`2.0 le 2.0`) holds at equality boundary.
        assert_eq!(
            eval_binary(BinaryOp::Le, DfdlValue::Double(2.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Strict greater-than (`3.0 gt 2.0`) evaluates to `true`.
        assert_eq!(
            eval_binary(BinaryOp::Gt, DfdlValue::Double(3.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-strict greater-or-equal (`2.0 ge 2.0`) holds at equality boundary.
        assert_eq!(
            eval_binary(BinaryOp::Ge, DfdlValue::Double(2.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // Decimal comparisons (`xs:decimal`): exact base-10 less-than (`1.5 lt 2.5`)
        // compares scaled decimal representations directly.
        assert_eq!(
            eval_binary(
                BinaryOp::Lt,
                DfdlValue::Decimal(String::from("1.5")),
                DfdlValue::Decimal(String::from("2.5"))
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Exact base-10 greater-than (`3.5 gt 2.5`) compares scaled decimal representations
        // directly.
        assert_eq!(
            eval_binary(
                BinaryOp::Gt,
                DfdlValue::Decimal(String::from("3.5")),
                DfdlValue::Decimal(String::from("2.5"))
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );

        // Boolean comparisons (`xs:boolean`): `false` precedes `true` per XPath 2.0
        // `op:boolean-less-than`.
        assert_eq!(
            eval_binary(
                BinaryOp::Lt,
                DfdlValue::Boolean(false),
                DfdlValue::Boolean(true)
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Symmetric check: `true` orders strictly greater than `false` per XPath 2.0
        // `op:boolean-greater-than`.
        assert_eq!(
            eval_binary(
                BinaryOp::Gt,
                DfdlValue::Boolean(true),
                DfdlValue::Boolean(false)
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    /// Verifies the test helper `value_to_bool` across all scalar `DfdlValue` variants.
    ///
    /// Note that `value_to_bool` is a `#[cfg(test)]` helper whose string coercion checks
    /// `"true"` (ASCII case-insensitive) or `"1"`, whereas `IfThenElse` and `fn:boolean` use
    /// XPath 2.0 Effective Boolean Value (`eval_expr_ebv`), where any non-empty string is `true`.
    ///
    /// # Behavior Verified
    ///
    /// - `Boolean(false) -> false`, `Boolean(true) -> true`.
    /// - All signed (`Int`, `Long`, `Short`, `Byte`) and unsigned (`UnsignedLong`, `UnsignedInt`,
    ///   `UnsignedShort`, `UnsignedByte`) integer variants yield `false` for `0` and `true` for
    ///   any non-zero value.
    /// - `Float` and `Double` yield `false` for `0.0` and `NaN`, and `true` for non-zero finite values.
    /// - `String` yields `false` for `""` and `"false"`, and `true` for `"true"` and `"1"`.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Explicitly guards `f32::NAN` and `f64::NAN` against IEEE 754 `!= 0.0` returning `true`,
    ///   because `NaN != 0.0` evaluates to `true` in Rust without `!f.is_nan()`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_eval_boolean_test_all_variants() {
        // Native `xs:boolean` values pass through unchanged.
        // `false` -> `false`; `true` -> `true`.
        assert!(!value_to_bool(&DfdlValue::Boolean(false)));
        assert!(value_to_bool(&DfdlValue::Boolean(true)));
        // 32-bit `Int`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::Int(0)));
        assert!(value_to_bool(&DfdlValue::Int(42)));
        // 64-bit `Long`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::Long(0)));
        assert!(value_to_bool(&DfdlValue::Long(100)));
        // 16-bit `Short`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::Short(0)));
        assert!(value_to_bool(&DfdlValue::Short(5)));
        // 8-bit `Byte`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::Byte(0)));
        assert!(value_to_bool(&DfdlValue::Byte(1)));
        // 64-bit `UnsignedLong`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::UnsignedLong(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedLong(5)));
        // 32-bit `UnsignedInt`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::UnsignedInt(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedInt(5)));
        // 16-bit `UnsignedShort`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::UnsignedShort(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedShort(5)));
        // 8-bit `UnsignedByte`: zero is falsy, non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::UnsignedByte(0)));
        assert!(value_to_bool(&DfdlValue::UnsignedByte(5)));
        // IEEE 754 `Float`: `0.0` and `NaN` are falsy; finite non-zero is truthy.
        // (`!f.is_nan()` is critical because `NaN != 0.0` is `true` in IEEE 754).
        assert!(!value_to_bool(&DfdlValue::Float(0.0)));
        assert!(!value_to_bool(&DfdlValue::Float(f32::NAN)));
        assert!(value_to_bool(&DfdlValue::Float(1.5)));
        // IEEE 754 `Double`: `0.0` and `NaN` are falsy; finite non-zero is truthy.
        assert!(!value_to_bool(&DfdlValue::Double(0.0)));
        assert!(!value_to_bool(&DfdlValue::Double(f64::NAN)));
        assert!(value_to_bool(&DfdlValue::Double(2.5)));
        // Empty string is falsy in `value_to_bool`.
        assert!(!value_to_bool(&DfdlValue::String(String::new())));
        // `"true"` (ASCII case-insensitive) and `"1"` are truthy in `value_to_bool`.
        assert!(value_to_bool(&DfdlValue::String(String::from("true"))));
        // Numeric boolean lexical form `"1"` is also accepted as `true`.
        assert!(value_to_bool(&DfdlValue::String(String::from("1"))));
        // `"false"` is falsy in `value_to_bool` (unlike XPath EBV where non-empty strings are truthy).
        assert!(!value_to_bool(&DfdlValue::String(String::from("false"))));
    }

    /// Verifies calendar string extraction and strict variant checking in `extract_date_str`.
    ///
    /// Calendar component functions (`fn:year-from-date`, `fn:hours-from-time`, etc.) require an
    /// already-typed `DfdlValue::Date`, `DfdlValue::DateTime`, or `DfdlValue::Time` matching
    /// `target_kind`, rejecting raw strings and cross-variant calendar conversions.
    ///
    /// # Behavior Verified
    ///
    /// - Matching variant/kind pairs (`Date`/`"Date"`, `DateTime`/`"DateTime"`, `Time`/`"Time"`)
    ///   borrow and return the underlying ISO-8601 slice without allocation.
    /// - `DfdlValue::String` inputs are rejected with `DFDLErrorKind::SchemaDefinition` even when
    ///   lexically valid for the requested `target_kind`.
    /// - Cross-calendar conversions (`Date -> "Time"`, `DateTime -> "Date"`,
    ///   `Time -> "DateTime"`) fail with `DFDLErrorKind::SchemaDefinition`.
    /// - Non-calendar types (e.g., `DfdlValue::Int`) are rejected with `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Schema-typed calendar nodes stored as `String` in raw infosets are coerced during path
    ///   resolution when a schema is attached, never implicitly inside `extract_date_str`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_extract_date_str_all_branches() {
        // Direct matching `Date` variant borrows `&str` slice without cloning.
        assert_eq!(
            extract_date_str(&DfdlValue::Date("2026-10-07".into()), "Date").unwrap(),
            "2026-10-07"
        );
        // Direct matching `DateTime` variant borrows `&str` slice without cloning.
        assert_eq!(
            extract_date_str(
                &DfdlValue::DateTime("2026-10-07T12:00:00".into()),
                "DateTime"
            )
            .unwrap(),
            "2026-10-07T12:00:00"
        );
        // Direct matching `Time` variant borrows `&str` slice without cloning.
        assert_eq!(
            extract_date_str(&DfdlValue::Time("12:00:00".into()), "Time").unwrap(),
            "12:00:00"
        );

        // String inputs are rejected with `SchemaDefinition` even when formatted as valid
        // ISO-8601 `xs:date` (requires explicit `xs:date(...)` or schema typing).
        assert!(extract_date_str(&DfdlValue::String(String::from("2026-10-07")), "Date").is_err());
        // String inputs are rejected even when formatted as valid ISO-8601 `xs:time`.
        assert!(extract_date_str(&DfdlValue::String(String::from("12:00:00")), "Time").is_err());
        // String inputs are rejected even when formatted as valid ISO-8601 `xs:dateTime`.
        assert!(extract_date_str(
            &DfdlValue::String(String::from("2026-10-07T12:00:00")),
            "DateTime"
        )
        .is_err());

        // Cross-variant error: `Date` cannot be extracted when `"Time"` is expected
        // (DFDL forbids implicit `xs:date -> xs:time` coercion).
        assert!(extract_date_str(&DfdlValue::Date("2026-10-07".into()), "Time").is_err());
        // Cross-variant error: `DateTime` cannot be extracted when `"Date"` is expected.
        assert!(extract_date_str(
            &DfdlValue::DateTime("2026-10-07T12:00:00".into()),
            "Date"
        )
        .is_err());
        // Cross-variant error: `Time` cannot be extracted when `"DateTime"` is expected.
        assert!(extract_date_str(&DfdlValue::Time("12:00:00".into()), "DateTime").is_err());

        // String mismatch errors: `DateTime`-shaped `String` rejected when `"Date"` is expected
        // (hits the `DfdlValue::String` error arm before lexical parsing).
        assert!(extract_date_str(
            &DfdlValue::String(String::from("2026-10-07T12:00:00")),
            "Date"
        )
        .is_err());
        // `Time`-shaped `String` rejected when `"Date"` is expected.
        assert!(extract_date_str(&DfdlValue::String(String::from("12:00:00")), "Date").is_err());
        // `Date`-shaped `String` rejected when `"Time"` is expected.
        assert!(extract_date_str(&DfdlValue::String(String::from("2026-10-07")), "Time").is_err());
        // `Date`-shaped `String` rejected when `"DateTime"` is expected.
        assert!(
            extract_date_str(&DfdlValue::String(String::from("2026-10-07")), "DateTime").is_err()
        );
        // `Time`-shaped `String` rejected when `"DateTime"` is expected.
        assert!(
            extract_date_str(&DfdlValue::String(String::from("12:00:00")), "DateTime").is_err()
        );

        // Incompatible non-calendar scalar type (`Int`) fails via the catch-all arm
        // with `DFDLErrorKind::SchemaDefinition`.
        assert!(extract_date_str(&DfdlValue::Int(42), "Date").is_err());
    }

    /// Verifies XML Schema (`xs:*`), `dfdl:hexBinary`, and `string` constructor functions in `eval_fn_call`.
    ///
    /// Constructs a root `ExprContext` and calls `eval_fn_call` across every supported simple-type
    /// constructor to confirm lexical parsing and target `DfdlValue` variant construction.
    ///
    /// # Constructor Matrix Verified
    ///
    /// ```text
    /// xs:int / xs:long / xs:short / xs:byte                     -> Int / Long / Short / Byte
    /// xs:unsignedLong / unsignedInt / unsignedShort / Byte      -> Unsigned* variants
    /// xs:double / xs:float / xs:decimal                         -> Double / Float / Decimal
    /// xs:boolean / string / dfdl:hexBinary                      -> Boolean / String / HexBinary
    /// xs:dateTime / xs:date / xs:time                           -> DateTime / Date / Time
    /// ```
    ///
    /// # Behavior Verified
    ///
    /// - Signed integer constructors: `xs:int`, `xs:long`, `xs:short`, `xs:byte`.
    /// - Unsigned integer constructors: `xs:unsignedLong`, `xs:unsignedInt`, `xs:unsignedShort`,
    ///   `xs:unsignedByte`.
    /// - Floating-point and decimal constructors: `xs:double`, `xs:float`, `xs:decimal`.
    /// - Boolean and string constructors: `xs:boolean` (`"true"`/`"false"`) and unprefixed `string`.
    /// - Binary and calendar constructors: `dfdl:hexBinary`, `xs:dateTime`, `xs:date`, and `xs:time`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_eval_fn_call_constructors() {
        // Arrange: create a context-free root `ExprContext` and QName helper closures.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        // Build `xs:*` constructor QNames with prefix `"xs"`.
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);
        // Build `dfdl:*` constructor QNames with prefix `"dfdl"`.
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);

        // Signed 32-bit constructor `xs:int("123")` parses XML Schema `xs:int` lexical form
        // into `DfdlValue::Int(123)`.
        assert_eq!(
            eval_fn_call(
                &xs("int"),
                &[DfdlValue::String(String::from("123"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(123)
        );
        // Signed 64-bit constructor `xs:long("456")` parses XML Schema `xs:long` lexical form
        // into `DfdlValue::Long(456)`.
        assert_eq!(
            eval_fn_call(
                &xs("long"),
                &[DfdlValue::String(String::from("456"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(456)
        );
        // Signed 16-bit constructor `xs:short("12")` parses within `i16::MIN..=i16::MAX`
        // into `DfdlValue::Short(12)`.
        assert_eq!(
            eval_fn_call(
                &xs("short"),
                &[DfdlValue::String(String::from("12"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(12)
        );
        // Signed 8-bit constructor `xs:byte("7")` parses within `i8::MIN..=i8::MAX`
        // into `DfdlValue::Byte(7)`.
        assert_eq!(
            eval_fn_call(
                &xs("byte"),
                &[DfdlValue::String(String::from("7"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Byte(7)
        );
        // Unsigned 64-bit constructor `xs:unsignedLong("100")` parses within `0..=u64::MAX`
        // into `DfdlValue::UnsignedLong(100)`.
        assert_eq!(
            eval_fn_call(
                &xs("unsignedLong"),
                &[DfdlValue::String(String::from("100"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(100)
        );
        // Unsigned 32-bit constructor `xs:unsignedInt("50")` parses within `0..=u32::MAX`
        // into `DfdlValue::UnsignedInt(50)`.
        assert_eq!(
            eval_fn_call(
                &xs("unsignedInt"),
                &[DfdlValue::String(String::from("50"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(50)
        );
        // Unsigned 16-bit constructor `xs:unsignedShort("25")` parses within `0..=u16::MAX`
        // into `DfdlValue::UnsignedShort(25)`.
        assert_eq!(
            eval_fn_call(
                &xs("unsignedShort"),
                &[DfdlValue::String(String::from("25"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(25)
        );
        // Unsigned 8-bit constructor `xs:unsignedByte("10")` parses within `0..=u8::MAX`
        // into `DfdlValue::UnsignedByte(10)`.
        assert_eq!(
            eval_fn_call(
                &xs("unsignedByte"),
                &[DfdlValue::String(String::from("10"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedByte(10)
        );
        // IEEE 754 `binary64` constructor `xs:double("123.456")` parses decimal notation
        // into `DfdlValue::Double(123.456)`.
        assert_eq!(
            eval_fn_call(
                &xs("double"),
                &[DfdlValue::String(String::from("123.456"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(123.456)
        );
        // IEEE 754 `binary32` constructor `xs:float("1.5")` parses exact binary fraction
        // into `DfdlValue::Float(1.5)`.
        assert_eq!(
            eval_fn_call(
                &xs("float"),
                &[DfdlValue::String(String::from("1.5"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(1.5)
        );
        // Exact base-10 constructor `xs:decimal("99.9")` validates and preserves exact
        // decimal lexical representation without float conversion.
        assert_eq!(
            eval_fn_call(
                &xs("decimal"),
                &[DfdlValue::String(String::from("99.9"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("99.9"))
        );
        // `xs:boolean("true")` parses XML Schema boolean lexical literal `"true"` -> `true`.
        assert_eq!(
            eval_fn_call(
                &xs("boolean"),
                &[DfdlValue::String(String::from("true"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // `xs:boolean("false")` parses XML Schema boolean lexical literal `"false"` -> `false`.
        assert_eq!(
            eval_fn_call(
                &xs("boolean"),
                &[DfdlValue::String(String::from("false"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        // Unprefixed `string(42)` formats the integer operand to its canonical XPath
        // decimal string `"42"`.
        assert_eq!(
            eval_fn_call(&QName::local("string"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::String(String::from("42"))
        );
        // `dfdl:hexBinary("ABCD")` decodes uppercase hex digit pairs into raw octets
        // (`[0xAB, 0xCD]`) per DFDL 1.0 §18.6.
        assert_eq!(
            eval_fn_call(
                &dfdl("hexBinary"),
                &[DfdlValue::String(String::from("ABCD"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])
        );
        // `xs:dateTime` validates ISO-8601 date-time lexical syntax (`YYYY-MM-DDThh:mm:ss`)
        // and wraps the canonical string in `DfdlValue::DateTime`.
        assert_eq!(
            eval_fn_call(
                &xs("dateTime"),
                &[DfdlValue::String(String::from("2026-10-07T12:00:00"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::DateTime("2026-10-07T12:00:00".into())
        );
        // `xs:date` validates ISO-8601 calendar date syntax (`YYYY-MM-DD`)
        // and wraps the string in `DfdlValue::Date`.
        assert_eq!(
            eval_fn_call(
                &xs("date"),
                &[DfdlValue::String(String::from("2026-10-07"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Date("2026-10-07".into())
        );
        // `xs:time` validates ISO-8601 time-of-day syntax (`hh:mm:ss`)
        // and wraps the string in `DfdlValue::Time`.
        assert_eq!(
            eval_fn_call(
                &xs("time"),
                &[DfdlValue::String(String::from("12:00:00"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Time("12:00:00".into())
        );
    }

    /// Verifies built-in XPath 2.0 and DFDL 1.0 functions dispatched by `eval_fn_call`.
    ///
    /// Covers XPath string manipulation, numeric rounding/magnitude, existence/boolean negation,
    /// rejection of excluded regex `fn:matches`, and DFDL entity escaping/unescaping.
    ///
    /// # Behavior Verified
    ///
    /// - String functions: `string-length`, `upper-case`, `lower-case`, 1-based `substring`,
    ///   `substring-before`, `substring-after`, `contains`, `starts-with`, and `ends-with`.
    /// - Math functions: `abs`, `ceiling`, `floor`, and `round`.
    /// - Logic/sequence functions: `exists` returns `true` for a scalar value and raises
    ///   `DFDLErrorKind::SchemaDefinition` on empty arguments; `not` negates boolean operands.
    /// - Excluded functions: `fn:matches` is excluded from DFDL 1.0 §23 / §18.5 and raises
    ///   `DFDLErrorKind::SchemaDefinition`.
    /// - Entity functions: `dfdl:encodeDFDLEntities` escapes `%` as `%%` and
    ///   `dfdl:decodeDFDLEntities` restores `%%` to `%`.
    ///
    /// # Edge Cases & Indexing
    ///
    /// - `fn:substring` uses 1-based Unicode scalar indexing (`start = 3, len = 5` on
    ///   `"motorcycle"` selects `"torcy"`), matching XPath 2.0 F&O §7.4.3.
    /// - `fn:round(3.5)` rounds half toward `+Infinity` (`4.0`), matching XPath 2.0 F&O §6.4.4.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_eval_fn_call_builtins() {
        // Arrange: root evaluation context without infoset or variables.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // `fn:string-length("hello")` counts Unicode scalar characters (not UTF-8 bytes)
        // and returns `DfdlValue::Long(5)`.
        let res_len = eval_fn_call(
            &QName::local("string-length"),
            &[DfdlValue::String(String::from("hello"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_len, DfdlValue::Long(5));

        // `fn:upper-case("dfdl")` folds characters according to Unicode uppercase rules
        // into `"DFDL"`.
        let res_upper = eval_fn_call(
            &QName::local("upper-case"),
            &[DfdlValue::String(String::from("dfdl"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_upper, DfdlValue::String(String::from("DFDL")));

        // `fn:lower-case("DFDL")` folds characters according to Unicode lowercase rules
        // into `"dfdl"`.
        let res_lower = eval_fn_call(
            &QName::local("lower-case"),
            &[DfdlValue::String(String::from("DFDL"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_lower, DfdlValue::String(String::from("dfdl")));

        // `fn:substring("motorcycle", 3, 5)`: XPath positions are 1-based (`1 -> 'm'`, `3 -> 't'`),
        // extracting 5 characters (`"torcy"`).
        let res_sub = eval_fn_call(
            &QName::local("substring"),
            &[
                DfdlValue::String(String::from("motorcycle")),
                DfdlValue::Long(3),
                DfdlValue::Long(5),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub, DfdlValue::String(String::from("torcy")));

        // `fn:substring-before("tattoo", "atto")` returns the slice strictly before the first
        // occurrence of `"atto"` (`"t"`).
        let res_sub_bef = eval_fn_call(
            &QName::local("substring-before"),
            &[
                DfdlValue::String(String::from("tattoo")),
                DfdlValue::String(String::from("atto")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub_bef, DfdlValue::String(String::from("t")));

        // `fn:substring-after("tattoo", "tat")` returns the slice strictly after the first
        // occurrence of `"tat"` (`"too"`).
        let res_sub_aft = eval_fn_call(
            &QName::local("substring-after"),
            &[
                DfdlValue::String(String::from("tattoo")),
                DfdlValue::String(String::from("tat")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sub_aft, DfdlValue::String(String::from("too")));

        // `fn:contains("banana", "nan")` returns `true` when the second argument appears
        // anywhere inside the first string.
        let res_cont = eval_fn_call(
            &QName::local("contains"),
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("nan")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_cont, DfdlValue::Boolean(true));

        // `fn:starts-with("banana", "ban")` returns `true` when the first string begins
        // with the prefix `"ban"`.
        let res_sw = eval_fn_call(
            &QName::local("starts-with"),
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("ban")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_sw, DfdlValue::Boolean(true));

        // `fn:ends-with("banana", "na")` returns `true` when the first string ends
        // with the suffix `"na"`.
        let res_ew = eval_fn_call(
            &QName::local("ends-with"),
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("na")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_ew, DfdlValue::Boolean(true));

        // `fn:abs(-42)` returns absolute integer magnitude `Long(42)` preserving integer type.
        assert_eq!(
            eval_fn_call(&QName::local("abs"), &[DfdlValue::Long(-42)], &ctx).unwrap(),
            DfdlValue::Long(42)
        );
        // `fn:ceiling(3.2)` rounds toward `+Infinity` to the smallest integral `Double(4.0)`.
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(3.2)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );
        // `fn:floor(3.8)` rounds toward `-Infinity` to the largest integral `Double(3.0)`.
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(3.8)], &ctx).unwrap(),
            DfdlValue::Double(3.0)
        );
        // `fn:round(3.5)` rounds half toward `+Infinity` per XPath 2.0 F&O §6.4.4 (`4.0`).
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(3.5)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );

        // `fn:exists` returns `true` when given a non-empty evaluated scalar argument
        // (even if the string text is `"nonexistent"`).
        assert_eq!(
            eval_fn_call(
                &QName::local("exists"),
                &[DfdlValue::String(String::from("nonexistent"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Calling `fn:exists()` with zero arguments violates XPath arity and raises
        // `DFDLErrorKind::SchemaDefinition`.
        assert_eq!(
            eval_fn_call(&QName::local("exists"), &[], &ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `fn:not(true)` inverts boolean truth value to `false`.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not(false)` inverts boolean truth value to `true`.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(false)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // `fn:matches` is excluded from DFDL §23.5 / §18.5 (regular expressions are disallowed
        // in DFDL expressions) and must raise `DFDLErrorKind::SchemaDefinition`.
        assert_eq!(
            eval_fn_call(
                &QName::local("matches"),
                &[
                    DfdlValue::String(String::from("abracadabra")),
                    DfdlValue::String(String::from("cadabra")),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // Helper for `dfdl:*` namespace-prefixed entity functions.
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);
        // `dfdl:encodeDFDLEntities` escapes literal `%` characters as `%%` per DFDL 1.0 §6.3
        // so raw literal characters are not interpreted as entity syntax.
        let res_enc = eval_fn_call(
            &dfdl("encodeDFDLEntities"),
            &[DfdlValue::String(String::from("hello%world"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_enc, DfdlValue::String(String::from("hello%%world")));

        // `dfdl:decodeDFDLEntities` unescapes `%%` back to literal `%` (round-trip inverse
        // of `encodeDFDLEntities`).
        let res_dec = eval_fn_call(
            &dfdl("decodeDFDLEntities"),
            &[DfdlValue::String(String::from("hello%%world"))],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_dec, DfdlValue::String(String::from("hello%world")));
    }

    /// Verifies recursive byte-length calculation across simple and complex infoset nodes.
    ///
    /// Builds a two-child complex element (`parent` containing a 5-byte `String` `child1` and a
    /// 4-byte `Int` `child2`) and verifies `calc_elem_value_length` sums child bit lengths and
    /// divides by `8` to report whole bytes.
    ///
    /// # Fixture Layout
    ///
    /// ```text
    /// parent (complex)
    ///   ├── child1: String("12345") -> 40 bits (5 bytes)
    ///   └── child2: Int(42)         -> 32 bits (4 bytes)
    ///   total                       -> 72 bits (9 bytes)
    /// ```
    ///
    /// # Behavior Verified
    ///
    /// - Simple `String("12345")` element reports a value length of `5` bytes.
    /// - Complex `parent` element recursively aggregates `child1` (5 bytes) + `child2`
    ///   (`Int(42)` = 4 bytes) = `9` bytes when `schema` is `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
    #[test]
    fn test_calc_elem_value_length_recursive() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        use crate::types::QName;

        // Arrange: `child1` holds a 5-byte UTF-8 `String` ("12345" -> 40 bits / 5 bytes).
        let child1 = InfosetElement::simple(
            QName::local("child1"),
            ElementState::Value(DfdlValue::String(String::from("12345"))),
        );
        // `child2` holds a 32-bit `xs:int` (32 bits / 4 bytes in `calc_elem_value_length_bits`).
        let child2 = InfosetElement::simple(
            QName::local("child2"),
            ElementState::Value(DfdlValue::Int(42)),
        );

        // Attach both children under a complex `parent` element.
        let mut parent = InfosetElement::complex(QName::local("parent"));
        parent.children.push(InfosetNode::Element(child1.clone()));
        parent.children.push(InfosetNode::Element(child2));

        // Wrap `parent` in an `InfosetDocument` accounting for all 3 element nodes.
        let doc = InfosetDocument {
            root: Some(parent.clone()),
            total_nodes: 3,
        };

        // Construct an evaluation context rooted at the document.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(Some(&doc), &path, &[]);

        // Act & Assert: simple string `child1` reports 5 whole bytes (`40 bits / 8`).
        let vl_child = calc_elem_value_length(&child1, None, &path, Some(&ctx));
        assert_eq!(vl_child, 5);

        // Act & Assert: complex `parent` sums child value lengths (`5 + 4 = 9` bytes).
        let vl_parent = calc_elem_value_length(&parent, None, &path, Some(&ctx));
        assert_eq!(vl_parent, 9);
    }

    /// Verifies `eval_expr` recursion depth limits, variable lookup, and `IfThenElse` EBV dispatch.
    ///
    /// Exercises `ExprAst::Literal`, `ExprAst::Variable`, and `ExprAst::IfThenElse` against
    /// `eval_expr`, ensuring Effective Boolean Value (EBV) rules in XPath 2.0 §2.4.3 are honored
    /// across all scalar variants.
    ///
    /// # Behavior Verified
    ///
    /// - Entering `eval_expr` with `ctx.depth == MAX_EVAL_DEPTH` (`64`) raises
    ///   `DFDLErrorKind::ExpressionError` containing `"depth limit"`.
    /// - `ExprAst::Variable` resolves defined bindings (`my_var -> Int(99)`) and raises
    ///   `DFDLErrorKind::SchemaDefinition` for unbound variables (`unknown_var`).
    /// - `IfThenElse` evaluates conditions via `eval_expr_ebv`: `Boolean`, non-zero integers,
    ///   non-zero finite `Float`/`Double`, and any non-empty `String` (including `"false"` and
    ///   `"0"` per XPath 2.0 EBV) select `then_expr`; `0`, `0.0`, `NaN`, and `""` select `else_expr`.
    /// - Unsupported atomic types such as `HexBinary` raise `DFDLErrorKind::SchemaDefinition`
    ///   (`FORG0006`).
    ///
    /// # Edge Cases & Contrast with `value_to_bool`
    ///
    /// - Per XPath 2.0 §2.4.3, EBV of `xs:string` depends solely on string length (`len > 0`),
    ///   so `"false"` and `"0"` are truthy here even though `value_to_bool` treats them as falsy.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_eval_expr_ast_all_variants_and_depth_limit() {
        // Arrange: create `ExprContext` with a single bound variable `my_var = 99`.
        let path = InfosetPath::root();
        let var_val = ("my_var", DfdlValue::Int(99));
        let vars = [var_val];
        let mut ctx = ExprContext::new(None, &path, &vars);

        // Depth limit guard: saturating `ctx.depth` at `MAX_EVAL_DEPTH` (`64`) must fail
        // immediately before dispatching any AST arm.
        ctx.depth = MAX_EVAL_DEPTH;
        // Act: even a trivial literal fails when the depth ceiling is reached.
        let depth_err = eval_expr(&ExprAst::Literal(DfdlValue::Int(1)), &mut ctx).unwrap_err();
        // Assert: error kind is `ExpressionError`.
        assert_eq!(depth_err.kind, DFDLErrorKind::ExpressionError);
        // Verify error message explicitly identifies the recursion depth limit.
        assert!(depth_err.message.as_str().contains("depth limit"));
        // Reset recursion depth before continuing with AST variant checks.
        ctx.depth = 0;

        // Variable lookup: bound variable `my_var` resolves to `Int(99)`.
        let val_var = eval_expr(&ExprAst::Variable(QName::local("my_var")), &mut ctx).unwrap();
        assert_eq!(val_var, DfdlValue::Int(99));
        // Unbound variable `unknown_var` raises `DFDLErrorKind::SchemaDefinition`.
        let err_var =
            eval_expr(&ExprAst::Variable(QName::local("unknown_var")), &mut ctx).unwrap_err();
        assert_eq!(err_var.kind, DFDLErrorKind::SchemaDefinition);

        // Pre-build reusable `then` and `else` string literal branches for EBV tests.
        let then_lit = Box::new(ExprAst::Literal(DfdlValue::String(String::from("THEN"))));
        let else_lit = Box::new(ExprAst::Literal(DfdlValue::String(String::from("ELSE"))));

        // Helper evaluates `if (cond_val) then "THEN" else "ELSE"` and extracts the branch tag.
        let eval_cond = |cond_val: DfdlValue, c: &mut ExprContext| -> String {
            // Construct an `IfThenElse` AST node wrapping the literal condition.
            let ast = ExprAst::IfThenElse {
                cond: Box::new(ExprAst::Literal(cond_val)),
                then_expr: then_lit.clone(),
                else_expr: else_lit.clone(),
            };
            // Unwrap the chosen branch's string tag.
            match eval_expr(&ast, c).unwrap() {
                DfdlValue::String(s) => s,
                _ => String::new(),
            }
        };

        // Native `xs:boolean` EBV: `true` selects `THEN`, `false` selects `ELSE`.
        assert_eq!(eval_cond(DfdlValue::Boolean(true), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Boolean(false), &mut ctx), "ELSE");
        // 32-bit `Int` EBV: non-zero (`1`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::Int(1), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Int(0), &mut ctx), "ELSE");
        // 64-bit `Long` EBV: non-zero (`5`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::Long(5), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Long(0), &mut ctx), "ELSE");
        // 16-bit `Short` EBV: non-zero (`2`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::Short(2), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Short(0), &mut ctx), "ELSE");
        // 8-bit `Byte` EBV: non-zero (`3`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::Byte(3), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Byte(0), &mut ctx), "ELSE");
        // 64-bit `UnsignedLong` EBV: non-zero (`10`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::UnsignedLong(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedLong(0), &mut ctx), "ELSE");
        // 32-bit `UnsignedInt` EBV: non-zero (`10`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::UnsignedInt(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedInt(0), &mut ctx), "ELSE");
        // 16-bit `UnsignedShort` EBV: non-zero (`10`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::UnsignedShort(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedShort(0), &mut ctx), "ELSE");
        // 8-bit `UnsignedByte` EBV: non-zero (`10`) is truthy, `0` is falsy.
        assert_eq!(eval_cond(DfdlValue::UnsignedByte(10), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::UnsignedByte(0), &mut ctx), "ELSE");
        // IEEE 754 `Float` EBV: finite non-zero (`1.5`) is truthy; `0.0` and `NaN` are falsy.
        assert_eq!(eval_cond(DfdlValue::Float(1.5), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Float(0.0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Float(f32::NAN), &mut ctx), "ELSE");
        // IEEE 754 `Double` EBV: finite non-zero (`2.5`) is truthy; `0.0` and `NaN` are falsy.
        assert_eq!(eval_cond(DfdlValue::Double(2.5), &mut ctx), "THEN");
        assert_eq!(eval_cond(DfdlValue::Double(0.0), &mut ctx), "ELSE");
        assert_eq!(eval_cond(DfdlValue::Double(f64::NAN), &mut ctx), "ELSE");
        // String EBV per XPath 2.0 §2.4.3: `"true"` has `len > 0` so EBV is `true`.
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("true")), &mut ctx),
            "THEN"
        );
        // `"1"` has `len > 0` so EBV is `true`.
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("1")), &mut ctx),
            "THEN"
        );
        // Unlike `value_to_bool`, XPath 2.0 EBV treats `"false"` as truthy because `len > 0`.
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("false")), &mut ctx),
            "THEN"
        );
        // Similarly, `"0"` has length 1 and therefore has EBV `true`.
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("0")), &mut ctx),
            "THEN"
        );
        // Only the zero-length string `""` yields EBV `false`.
        assert_eq!(
            eval_cond(DfdlValue::String(String::new()), &mut ctx),
            "ELSE"
        );
        // Arbitrary non-empty text (`"nonempty"`) yields EBV `true`.
        assert_eq!(
            eval_cond(DfdlValue::String(String::from("nonempty")), &mut ctx),
            "THEN"
        );

        // Invalid condition type (`HexBinary` has no XPath EBV and must raise `SchemaDefinition` / `FORG0006`).
        let bad_ast = ExprAst::IfThenElse {
            cond: Box::new(ExprAst::Literal(DfdlValue::HexBinary(alloc::vec![0xAA]))),
            then_expr: then_lit,
            else_expr: else_lit,
        };
        // Assert: `eval_expr_ebv` rejects `HexBinary` with `SchemaDefinition`.
        let err_bad = eval_expr(&bad_ast, &mut ctx).unwrap_err();
        assert_eq!(err_bad.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies timezone-aware `eq`, `lt`, and `gt` comparisons for `xs:dateTime`, `xs:date`, and `xs:time`.
    ///
    /// Calendar operands with explicit timezone offsets must be normalized to UTC instants before
    /// comparison so equivalent instants compare equal and date-line rollovers are handled accurately.
    ///
    /// # Behavior Verified
    ///
    /// - `2014-02-27T12:00:00+02:00` equals `2014-02-27T10:00:00+00:00` (both normalize to
    ///   `10:00:00Z`) and precedes `2014-02-27T11:00:00Z`.
    /// - `xs:time` `12:00:00+05:00` (`07:00:00Z`) orders strictly before `10:00:00+00:00`
    ///   (`10:00:00Z`).
    /// - `xs:date` `2020-03-01+14:00` equals `2020-02-29-10:00` across leap-day midnight UTC
    ///   (both start at `2020-02-29T10:00:00Z`).
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Exercises `2020` leap-year February rollover (`2020-03-01` minus 14h = `2020-02-29 10:00Z`),
    ///   confirming calendar normalization uses true Gregorian leap-year arithmetic.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_timezone_aware_calendar_comparisons() {
        // `xs:dateTime`: normalize `+02:00`, `+00:00`, and `Z` offsets to UTC before comparing.
        // `2014-02-27T12:00:00+02:00` equals `2014-02-27T10:00:00Z`.
        let dt_a = DfdlValue::DateTime("2014-02-27T12:00:00+02:00".into());
        // `2014-02-27T10:00:00+00:00` represents the same `10:00:00Z` UTC instant.
        let dt_b = DfdlValue::DateTime("2014-02-27T10:00:00+00:00".into());
        // `2014-02-27T11:00:00Z` is one hour later in UTC.
        let dt_c = DfdlValue::DateTime("2014-02-27T11:00:00Z".into());
        // `12:00+02:00` and `10:00+00:00` both represent `10:00:00Z` and compare equal.
        assert!(eval_eq(&dt_a, &dt_b).unwrap());
        // `10:00:00Z` and `11:00:00Z` are distinct UTC instants.
        assert!(!eval_eq(&dt_a, &dt_c).unwrap());
        // `10:00:00Z` orders strictly before `11:00:00Z` (`lt`).
        assert_eq!(
            eval_cmp("lt", dt_a.clone(), dt_c.clone(), |o| o.is_lt()).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `11:00:00Z` orders strictly after `10:00:00Z` (`gt`).
        assert_eq!(
            eval_cmp("gt", dt_c, dt_b, |o| o.is_gt()).unwrap(),
            DfdlValue::Boolean(true)
        );

        // `xs:time`: `12:00+05:00` (07:00Z) orders strictly before `10:00+00:00` (10:00Z),
        // demonstrating that `+05:00` shifts local wall-clock time earlier in UTC.
        let t_a = DfdlValue::Time("12:00:00+05:00".into());
        let t_b = DfdlValue::Time("10:00:00+00:00".into());
        // Verify UTC-normalized `lt` comparison holds.
        assert_eq!(
            eval_cmp("lt", t_a, t_b, |o| o.is_lt()).unwrap(),
            DfdlValue::Boolean(true)
        );

        // `xs:date`: both normalize to `2020-02-29T10:00:00Z` starting instant across leap day
        // (`2020-03-01T00:00+14:00` == `2020-02-29T00:00-10:00` == `2020-02-29T10:00Z`).
        let d_a = DfdlValue::Date("2020-03-01+14:00".into());
        let d_b = DfdlValue::Date("2020-02-29-10:00".into());
        // Verify leap-day UTC rollover produces equality.
        assert!(eval_eq(&d_a, &d_b).unwrap());
    }

    /// Verifies that `xs:string` vs `xs:string` comparisons use lexical order, not numeric parsing.
    ///
    /// Numeric-looking string literals must be compared by Unicode codepoint sequence rather than
    /// implicitly coerced to numbers in `eval_binary`.
    ///
    /// # Behavior Verified
    ///
    /// - `"125" gt "4"` is `false` (lexically `'1' < '4'`, unlike numeric `125 > 4`).
    /// - `"100" lt "2"` is `true` (lexically `'1' < '2'`, unlike numeric `100 < 2`).
    /// - `"01" eq "1"` is `false` (distinct character sequences, unlike numeric equality).
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Confirms `eval_binary` preserves both `DfdlValue::String` operands verbatim instead of
    ///   performing untyped string-to-number promotion when both sides are strings.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_string_string_lexical_comparisons_not_numeric() {
        // Arrange: numeric-looking string pairs whose lexical order differs from numeric order.
        // Pair 1: `"125"` vs `"4"` (`'1' < '4'`, whereas `125 > 4`).
        let s125 = DfdlValue::String(String::from("125"));
        let s4 = DfdlValue::String(String::from("4"));
        // Pair 2: `"100"` vs `"2"` (`'1' < '2'`, whereas `100 > 2`).
        let s100 = DfdlValue::String(String::from("100"));
        let s2 = DfdlValue::String(String::from("2"));
        // Pair 3: `"01"` vs `"1"` (distinct character sequences, whereas `01 == 1`).
        let s01 = DfdlValue::String(String::from("01"));
        let s1 = DfdlValue::String(String::from("1"));

        // Act & Assert: `"125" gt "4"` is `false` because `'1'` precedes `'4'` lexicographically.
        assert_eq!(
            eval_binary(BinaryOp::Gt, s125, s4).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `"100" lt "2"` is `true` because `'1'` precedes `'2'` lexicographically.
        assert_eq!(
            eval_binary(BinaryOp::Lt, s100, s2).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `"01" eq "1"` is `false` because strings are compared by exact codepoint sequence.
        assert_eq!(
            eval_binary(BinaryOp::Eq, s01, s1).unwrap(),
            DfdlValue::Boolean(false)
        );
    }

    /// Verifies `xs:unsignedLong` arithmetic above `i64::MAX`, exact `xs:decimal`, and `div` return type.
    ///
    /// Guards against signed `i64` wraparound on large `u64` operands, binary floating-point drift on
    /// base-10 decimals, and integer truncation on the `div` operator.
    ///
    /// # Behavior Verified
    ///
    /// - `UnsignedLong(u64::MAX - 5) + UnsignedLong(5)` equals `UnsignedLong(u64::MAX)`, and
    ///   subtraction/comparison preserve full unsigned 64-bit magnitude without `as i64` wrapping.
    /// - `Decimal("0.1") + Decimal("0.2")` produces exact `Decimal("0.3")` rather than binary
    ///   floating-point `0.30000000000000004`.
    /// - `Int(5) div Int(2)` and `Long(5) div Long(2)` return `Decimal("2.5")` per XPath 2.0 F&O §6.2.4.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Verifies `coerce_numeric` leaves `DfdlValue::UnsignedLong` intact instead of truncating
    ///   values `> i64::MAX` into negative `DfdlValue::Long` values.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_wave2_unsigned_long_exact_decimal_and_int_div() {
        use crate::expr::ast::BinaryOp;

        // 1. `unsignedLong` values above `i64::MAX` must not wrap to negative during arithmetic or comparison.
        // `u64::MAX - 5` has its sign bit set and would become `-6` if coerced to `i64`.
        let near_max = DfdlValue::UnsignedLong(u64::MAX - 5);
        // Unsigned delta `5` added to `u64::MAX - 5` reaches the exact `u64::MAX` boundary.
        let five = DfdlValue::UnsignedLong(5);
        // Expected `u64::MAX` result (`18446744073709551615`).
        let max_val = DfdlValue::UnsignedLong(u64::MAX);
        // Direct `eval_add` preserves full 64-bit unsigned sum (`u64::MAX`).
        assert_eq!(eval_add(near_max.clone(), five.clone()).unwrap(), max_val);
        // `eval_binary(Sub, ...)` preserves `u64::MAX - 5` without signed `i64` coercion loss
        // because `coerce_numeric` leaves `UnsignedLong` unwrapped.
        assert_eq!(
            eval_binary(BinaryOp::Sub, max_val.clone(), five).unwrap(),
            near_max
        );
        // `u64::MAX > 1` holds under unsigned comparison (would fail if cast to `-1i64`).
        assert_eq!(
            eval_binary(BinaryOp::Gt, max_val, DfdlValue::UnsignedLong(1)).unwrap(),
            DfdlValue::Boolean(true)
        );

        // 2. `xs:decimal` arithmetic must remain exact base-10 decimal (no IEEE `f64` drift).
        // `0.1` and `0.2` are non-terminating in binary IEEE 754, so exact `0.3` proves base-10 math.
        let d01 = DfdlValue::Decimal(String::from("0.1"));
        let d02 = DfdlValue::Decimal(String::from("0.2"));
        // Verify exact `"0.3"` result from `ExactDecimal::checked_add`.
        assert_eq!(
            eval_add(d01, d02).unwrap(),
            DfdlValue::Decimal(String::from("0.3"))
        );

        // 3. `integer div integer` returns `xs:decimal` per XPath 2.0 F&O §6.2.4 (`Int` pair).
        // Exact decimal quotient retains `"2.5"` rather than truncating to `2`.
        assert_eq!(
            eval_div(DfdlValue::Int(5), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
        // `Long` pair `5 div 2` likewise yields `Decimal("2.5")` rather than `Long(2)`.
        assert_eq!(
            eval_div(DfdlValue::Long(5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal(String::from("2.5"))
        );
    }

    /// Verifies 38-digit `xs:decimal` long division does not overflow `u128` intermediates.
    ///
    /// Regression test for exact decimal division (`ExactDecimal::checked_div`) when a 38-digit
    /// numerator is iteratively scaled in long division without overflowing 128-bit registers
    /// (`u128::MAX` holds 38 decimal digits plus one partial 39th digit).
    ///
    /// # Behavior Verified
    ///
    /// - Dividing `99999999999999999999999999999999999999` (38 nines) by `3` produces exact
    ///   `33333333333333333333333333333333333333` with zero remainder and no arithmetic overflow.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Naive scaling by `10^18` before division would exceed `u128::MAX` (~3.4e38); long
    ///   division must compute digit-by-digit or quotient-chunked steps safely within `u128`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_wave_pu41_exact_decimal_div_38_digit() {
        // P2-17: 38-digit numerator scaled by 10^18 in long division must not overflow `u128`.
        // Construct the maximum 38-digit integer representable in standard decimal128 precision.
        let big = DfdlValue::Decimal(String::from("99999999999999999999999999999999999999"));
        // Exact integer divisor `3` exercises clean exact division without fractional remainder.
        let three = DfdlValue::Decimal(String::from("3"));
        // Act & Assert: exact quotient retains all 38 digits without precision loss or overflow.
        assert_eq!(
            eval_div(big, three).unwrap(),
            DfdlValue::Decimal(String::from("33333333333333333333333333333333333333"))
        );
    }

    /// Verifies that repeated evaluation errors do not leak `ctx.depth` across invocations.
    ///
    /// Evaluates `(1 idiv 0) + 1` 100 times (exceeding `MAX_EVAL_DEPTH = 64` if `ctx.depth` were
    /// leaked on unwind) and confirms a subsequent `1 + 2` evaluation still succeeds.
    ///
    /// # Behavior Verified
    ///
    /// - Each failing evaluation of `(1 idiv 0) + 1` restores `ctx.depth` on error return from
    ///   `eval_nested` even when an inner subexpression (`1 idiv 0`) aborts via `?`.
    /// - After 100 failures, `eval_expr` of `1 + 2` succeeds with `DfdlValue::Long(3)`.
    ///
    /// # Edge Cases & Invariants
    ///
    /// - Guards against `ctx.depth += 1` without a matching decrement (or RAII guard) on the
    ///   early-return error path in `eval_nested`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    #[test]
    fn test_wave_pu41_eval_expr_depth_no_leak_on_error() {
        use crate::expr::parse_expr;
        // P2-21: Repeated errors in nested subexpressions must not leak `ctx.depth`.
        // Arrange: create a mutable `ExprContext` rooted at `/root` with `depth == 0`.
        let cur = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(None, &cur, &[]);
        // Parse a nested expression whose inner `1 idiv 0` always fails inside `eval_nested`.
        let err_ast = parse_expr("(1 idiv 0) + 1").unwrap();
        // Loop 100 times (> `MAX_EVAL_DEPTH`) so any depth-counter leak triggers `ExpressionError`.
        for _ in 0..100 {
            // Confirm every iteration fails (expected division-by-zero error).
            assert!(eval_expr(&err_ast, &mut ctx).is_err());
        }
        // Act & Assert: subsequent valid expression evaluates normally with uncorrupted depth.
        let ok_ast = parse_expr("1 + 2").unwrap();
        assert_eq!(
            eval_expr(&ok_ast, &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
    }

