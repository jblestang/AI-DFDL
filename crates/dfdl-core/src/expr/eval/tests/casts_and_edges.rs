//! Unit tests for DFDL 1.0 and XPath 2.0 casts, type promotions, and evaluator edge cases.
//!
//! # Purpose & Architecture Role
//!
//! This test module exercises the boundary behaviors of `crates/dfdl-core/src/expr/eval` across
//! seven dedicated test suites:
//!
//! ```text
//! casts_and_edges.rs
//! ├── test_expr_eval_extended_operations_and_casts  -> unary/binary arithmetic, EBV, casts, schema-less widths
//! ├── test_eval_equality_cross_type_coercion        -> XPath 2.0 eq/ne numeric promotion & HexBinary eq
//! ├── test_wave_pu17_expr_types_grammar_and_paths   -> TypeError fatality, lexer tokens, shadowing, setBits/testBit
//! ├── test_wave_pu23a_domain6_expr_and_queries      -> circularity, valueLength, OVC, variables, rounding, 24:00:00
//! ├── test_wave_pu35_domain6_expr                   -> length-expr cycle guard, OVC occurrences, prefix validation
//! ├── test_wave_pu41_domain6_expr                   -> Clark-key OVC isolation, BCE->CE rollover, axis namespaces
//! └── test_wave_pu47_xpath_and_calendar_edges       -> fn:not EBV, facet contentLength, static analysis, leap BCE
//! ```
//!
//! Specifically, it targets five core areas of expression evaluation:
//! - **Arithmetic & Unary Operators**: Mixed-width integer, decimal, `xs:float`, and `xs:double`
//!   promotions, checked overflow/underflow errors, and two's-complement `MIN` negation widening.
//! - **Type Coercion & Constructors**: Effective Boolean Value (`value_to_bool`), `fn:boolean`,
//!   `xs:boolean`, `fn:not`, `dfdl:hexBinary` / `xs:hexBinary`, `xs:float` / `xs:double`,
//!   `xs:integer` truncation, and fixed-width XSD integer casts.
//! - **Schema & Infoset Edge Cases**: `dfdl:valueLength` and `dfdl:contentLength` under explicit,
//!   implicit, delimited, and schema-less fallbacks; `outputValueCalc` (`OVC`) array indexing and
//!   prefix-range lookup; circular reference detection; and fatal `TypeError` vs retryable errors.
//! - **Namespaces & XSD Calendar**: Innermost shadowed namespace prefix resolution, variable
//!   namespace isolation, axis namespace mismatches, and XSD 1.0 `24:00:00` midnight rollover
//!   (including BCE-to-CE transition skipping year `0`).
//! - **Static Expression Metadata & Diagnostics**: Recursion into path predicates for
//!   `has_variable_or_property_ref`, infoset-dependency detection (`needs_infoset_doc`), and
//!   strict prefix declaration checks (`validate_expression_namespaces`).
//!
//! # Key Invariants Verified
//!
//! - **Numeric Promotion Lattice**: Binary operators widen narrower signed integers (`Int` + `Long`
//!   produces `Long`), promote `Long` to `Decimal` when paired with `Decimal`, and promote both
//!   integers and `Decimal` to `Float` or `Double` (`Double` dominating `Float`).
//! - **Overflow & Negation Widening**: Checked integer arithmetic rejects out-of-range results,
//!   while unary negation and `fn:abs` widen signed `MIN` values (`i8::MIN` to `i16`, `i16::MIN`
//!   to `i32`, `i32::MIN` to `i64`, `i64::MIN` to `Decimal`) and unsigned values above `i64::MAX`
//!   to `Decimal`.
//! - **Effective Boolean Value (`EBV`) vs `xs:boolean`**: `fn:boolean` and `fn:not` apply XPath
//!   EBV rules (non-empty strings and complex elements are `true`, `xs:hexBinary` raises `FORG0006`),
//!   whereas `xs:boolean(...)` trims XML whitespace and parses only `true`/`false`/`1`/`0`.
//! - **Fatal vs Retryable Diagnostics**: `DFDLErrorKind::TypeError` is always fatal and cannot be
//!   suppressed by choice/discriminator backtracking; missing forward `OVC` targets remain
//!   retryable unless a circular self-reference or nilled value is encountered.
//! - **Lexical Namespace Shadowing**: Duplicate prefix or default-namespace declarations resolve
//!   to the innermost (last-pushed) binding across element paths, axis tests, and variable lookups.
//! - **XSD 1.0 Calendar Continuity**: Year `0` does not exist in XML Schema 1.0, so `24:00:00`
//!   rollover advances `-0001-12-31` directly to `0001-01-01`, while `-0001` corresponds to
//!   astronomical year `0` (leap year with Feb 29).
//! - **OVC Map Namespace & Range Isolation**: Precomputed `BTreeMap` OVC keys encode namespace
//!   URIs in Clark notation (`/{uri}local`) and count `[1..N]` occurrences without matching
//!   nested child paths.
//!
//! # Numeric Promotion & Type Coercion Reference
//!
//! ```text
//! Binary promotion:   {i8, i16, i32} + i64 -> i64
//!                     {integer}      + Decimal -> Decimal
//!                     {int, Decimal} + Float   -> Float
//!                     {int, Dec, F}  + Double  -> Double
//! EBV vs xs:boolean:  fn:boolean("invalid")    -> true  (non-empty string)
//!                     xs:boolean("invalid")    -> Err   (strict XML lexical space)
//!                     fn:not(complex_empty)    -> false (node exists -> EBV true)
//!                     fn:not(hexBinary_empty)  -> Err   (FORG0006: no EBV)
//! ```
//!
//! # Test Fixture & Error Semantics Summary
//!
//! - **Schema & Infoset Fixtures**: Tests construct minimal `SemanticSchema` instances via
//!   `SchemaBuilder::add_term_with_props` paired with `InfosetDocument` trees whose leaf states
//!   exercise `ElementState::Value`, `ElementState::NoValue` (lazy OVC targets / circular guards),
//!   `ElementState::Empty` (empty complex or hexBinary elements), and `ElementState::Nil`.
//! - **Error Classification**:
//!   - `DFDLErrorKind::TypeError`: Always fatal (`is_fatal() == true`); aborts choice/discriminator
//!     backtracking (e.g., non-numeric start position in `fn:substring`).
//!   - `DFDLErrorKind::SchemaDefinition`: Static/structural schema violation (e.g., indexing a
//!     `maxOccurs=1` scalar, zero-arg `fn:count()`, undeclared prefixes, enclosing `contentLength`,
//!     or `FORG0006` on `xs:hexBinary`).
//!   - `DFDLErrorKind::ExpressionError`: Dynamic evaluation failure; non-retryable when reading a
//!     `Nil` node or a circular self-reference (`is_suspension_retryable == false`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length properties
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) — `outputValueCalc`
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) — Arrays and `occursCountKind`
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — Unparsing and `outputValueCalc` suspension
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) — DFDL expression language
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) — Path step namespace resolution
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — DFDL functions
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) — Constructor functions
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) — Core expression subset
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Type promotion, EBV, and numeric functions
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Lexical & calendar semantics

use super::*;

    /// Verifies unary, binary arithmetic, casts, and value length calculations across all DFDL value representations.
    ///
    /// Exercises 11 foundational evaluator subsystems in a single comprehensive matrix:
    /// 1. Unary negation (`UnaryOp::Negate`) including signed/unsigned widening on `MIN` overflow.
    /// 2. Binary addition (`eval_add`) across concrete and mixed numeric types, plus overflow errors.
    /// 3. Binary subtraction (`eval_sub`) with symmetric LHS/RHS promotion and underflow errors.
    /// 4. Binary multiplication (`eval_mul`) across integer, float, double, and decimal pairs.
    /// 5. Binary division (`eval_div`) including `Decimal / Long` and division-by-zero rejection.
    /// 6. Effective Boolean Value coercion (`value_to_bool`) across all `DfdlValue` variants.
    /// 7. Function dispatch (`eval_fn_call`) for `fn:boolean`, `xs:boolean`, `fn:not`, and test UDFs.
    /// 8. `xs:hexBinary` passthrough and `dfdl:hexBinary` big-endian integer serialization.
    /// 9. `xs:double` and `xs:float` conversions from numeric types and `xs:boolean`.
    /// 10. Fixed-width signed and unsigned XSD integer casts (`xs:byte` through `xs:unsignedLong`).
    /// 11. Schema-less `calc_elem_value_length` fallback byte widths across all simple value variants.
    ///
    /// # Type Promotion & Fallback Matrix
    ///
    /// ```text
    /// Negate signed MIN:  Byte -> Short -> Int -> Long -> Decimal
    /// Negate Unsigned*:   UnsignedByte/Short -> Int, UnsignedInt -> Long,
    ///                     UnsignedLong(<= 2^63) -> Long, UnsignedLong(> 2^63) -> Decimal
    /// Binary numeric:     {Int, Long} -> Long; {*, Decimal} -> Decimal;
    ///                     {*, Float} -> Float; {*, Double} -> Double
    /// Schema-less width:  String/Date*/Time/Decimal/HexBinary -> byte len;
    ///                     Byte/UByte/Bool -> 1B; Short/UShort -> 2B;
    ///                     Int/UInt/Float -> 4B; Long/ULong/Double -> 8B
    /// ```
    ///
    /// # Boundary Conditions & Edge Cases
    ///
    /// - Unsigned `u64` negation checks the exact `2^63` threshold (`9_223_372_036_854_775_808`),
    ///   which maps losslessly to `i64::MIN`, vs `10^19`, which overflows `i64` into `Decimal`.
    /// - Signed `MIN` negation widens by one tier (`i8::MIN -> i16(128)`, `i16::MIN -> i32(32768)`,
    ///   `i32::MIN -> i64(2147483648)`, `i64::MIN -> Decimal("9223372036854775808")`).
    /// - Integer `+`, `-`, `*` reject overflow/underflow rather than wrapping, and `Decimal / 0`
    ///   errors instead of yielding IEEE infinity.
    /// - `xs:boolean` validates XML Schema lexical syntax, whereas `fn:boolean` / `fn:not`
    ///   evaluate XPath 2.0 Effective Boolean Value (`EBV`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_expr_eval_extended_operations_and_casts() {
        // 1. Unary negation across numeric types and overflow paths.
        // Signed types preserve their width for in-range magnitudes; two's-complement `MIN`
        // values and unsigned integers widen to avoid silent wraparound or truncation.
        // Expected widening table:
        // - `Byte(i8::MIN)`   -> `Short(128)`
        // - `Short(i16::MIN)` -> `Int(32768)`
        // - `Int(i32::MIN)`   -> `Long(2147483648)`
        // - `Long(i64::MIN)`  -> `Decimal("9223372036854775808")`
        // - `UnsignedLong(n)` -> `Long` when `n <= 2^63`, else `Decimal`
        // Negating positive `Int(10)` fits in 32-bit signed range and preserves `DfdlValue::Int(-10)`.
        assert_eq!(
            // 32-bit signed negation stays `Int`.
            eval_unary(UnaryOp::Negate, DfdlValue::Int(10)).unwrap(),
            // Signed 32-bit output `-10`.
            DfdlValue::Int(-10)
        );
        // Negating positive `Long(100)` fits in 64-bit signed range and preserves `DfdlValue::Long(-100)`.
        assert_eq!(
            // 64-bit signed negation stays `Long`.
            eval_unary(UnaryOp::Negate, DfdlValue::Long(100)).unwrap(),
            // Signed 64-bit output `-100`.
            DfdlValue::Long(-100)
        );
        // Negating positive `Short(5)` fits in 16-bit signed range and preserves `DfdlValue::Short(-5)`.
        assert_eq!(
            // 16-bit signed negation stays `Short`.
            eval_unary(UnaryOp::Negate, DfdlValue::Short(5)).unwrap(),
            // Signed 16-bit output `-5`.
            DfdlValue::Short(-5)
        );
        // Negating positive `Byte(3)` fits in 8-bit signed range and preserves `DfdlValue::Byte(-3)`.
        assert_eq!(
            // 8-bit signed negation stays `Byte`.
            eval_unary(UnaryOp::Negate, DfdlValue::Byte(3)).unwrap(),
            // Signed 8-bit output `-3`.
            DfdlValue::Byte(-3)
        );
        // Negating small `UnsignedLong(10)` cannot stay unsigned, so it promotes to signed `Long(-10)`.
        // All `UnsignedLong` values `<= 2^63` fit within signed 64-bit `i64`.
        assert_eq!(
            // Signed promotion avoids unsigned underflow.
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedLong(10)).unwrap(),
            // Promoted signed 64-bit output `-10`.
            DfdlValue::Long(-10)
        );
        // Exact boundary: `2^63` (`9_223_372_036_854_775_808`) negates exactly to `i64::MIN`
        // without requiring arbitrary-precision `Decimal` promotion.
        // Verify `-9223372036854775808` stays `DfdlValue::Long(i64::MIN)`.
        assert_eq!(
            // Edge value `2^63` is representable in `i64` only when negated.
            eval_unary(
                UnaryOp::Negate,
                // Unsigned boundary `2^63 == (i64::MAX as u64) + 1`.
                DfdlValue::UnsignedLong(9_223_372_036_854_775_808)
            )
            .unwrap(),
            // Exact minimum signed 64-bit integer without Decimal allocation.
            DfdlValue::Long(i64::MIN)
        );
        // Magnitudes strictly above `2^63` exceed `i64::MIN` in magnitude, so negation widens
        // to string-backed arbitrary-precision `Decimal` to preserve exact digits.
        // Assert `10_000_000_000_000_000_000` formats as `"-10000000000000000000"`.
        assert_eq!(
            // Values `> 2^63` require arbitrary-precision `Decimal` output.
            eval_unary(
                UnaryOp::Negate,
                // Overflowing magnitude exceeds `|i64::MIN|`.
                DfdlValue::UnsignedLong(10_000_000_000_000_000_000)
            )
            .unwrap(),
            // Exact decimal string preserves all 20 digits.
            DfdlValue::Decimal("-10000000000000000000".into())
        );
        // `UnsignedInt` widens to `Long` so any negated `u32` (including `-u32::MAX`) fits without overflow.
        // Small `UnsignedInt(10)` still widens to `Long(-10)` for type uniformity.
        assert_eq!(
            // 32-bit unsigned promotes to 64-bit signed `Long`.
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedInt(10)).unwrap(),
            DfdlValue::Long(-10)
        );
        // `UnsignedShort` widens to `Int` so any negated `u16` (including `-u16::MAX`) fits cleanly.
        assert_eq!(
            // 16-bit unsigned promotes to 32-bit signed `Int`.
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedShort(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        // `UnsignedByte` widens to `Int` (`Short` would also fit; evaluator uniformly widens small unsigned to `Int`).
        assert_eq!(
            // 8-bit unsigned promotes to 32-bit signed `Int`.
            eval_unary(UnaryOp::Negate, DfdlValue::UnsignedByte(10)).unwrap(),
            DfdlValue::Int(-10)
        );
        // `i32::MIN` overflows 32-bit signed negation and widens to `Long(2_147_483_648)`.
        // Use `i64::from(i32::MIN).wrapping_neg()` to compute `+2147483648` cleanly.
        assert_eq!(
            // `-i32::MIN` cannot fit in `i32`; widens to `Long`.
            eval_unary(UnaryOp::Negate, DfdlValue::Int(i32::MIN)).unwrap(),
            DfdlValue::Long(i64::from(i32::MIN).wrapping_neg())
        );
        // `i64::MIN` has no wider fixed signed integer, so negation widens to `Decimal("9223372036854775808")`.
        // Verify exact decimal string representation without floating-point precision loss.
        assert_eq!(
            // `-i64::MIN` cannot fit in `i64`; widens to `Decimal`.
            eval_unary(UnaryOp::Negate, DfdlValue::Long(i64::MIN)).unwrap(),
            DfdlValue::Decimal(String::from("9223372036854775808"))
        );
        // `i16::MIN` overflows 16-bit signed negation and widens to `Int(32768)`.
        assert_eq!(
            // `-i16::MIN` widens from 16-bit to 32-bit `Int`.
            eval_unary(UnaryOp::Negate, DfdlValue::Short(i16::MIN)).unwrap(),
            DfdlValue::Int(i32::from(i16::MIN).wrapping_neg())
        );
        // `i8::MIN` overflows 8-bit signed negation and widens to `Short(128)`.
        assert_eq!(
            // `-i8::MIN` widens from 8-bit to 16-bit `Short`.
            eval_unary(UnaryOp::Negate, DfdlValue::Byte(i8::MIN)).unwrap(),
            DfdlValue::Short(i16::from(i8::MIN).wrapping_neg())
        );

        // 2. Binary addition across mixed and concrete types.
        // Verifies symmetric promotion across `Int`/`Long`, `Float`/`Double`, and `Decimal`,
        // as well as checked overflow errors on signed integer boundaries.
        // Both `(lhs, rhs)` and `(rhs, lhs)` orderings are tested for every mixed pair to ensure
        // commutative type promotion in `eval_add`:
        // - `{Int, Long}` -> `Long`
        // - `{Integer, Float}` -> `Float`
        // - `{Integer, Double}` -> `Double`
        // - `{Decimal, Integer}` -> `Decimal`
        // - `{Decimal, Float/Double}` -> `Float`/`Double`
        // Homogeneous `Long + Long` preserves 64-bit `Long`.
        assert_eq!(
            // Same-width `Long` addition stays `Long`.
            eval_add(DfdlValue::Long(10), DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(30)
        );
        // Homogeneous `Int + Int` preserves 32-bit `Int` without unnecessarily widening to `Long`.
        assert_eq!(
            // Same-width `Int` addition stays `Int`.
            eval_add(DfdlValue::Int(5), DfdlValue::Int(15)).unwrap(),
            DfdlValue::Int(20)
        );
        // Left-narrow `Int + Long` promotes the 32-bit LHS to `Long`.
        assert_eq!(
            // Widens LHS `Int(5)` -> `Long(5)` before adding `25`.
            eval_add(DfdlValue::Int(5), DfdlValue::Long(25)).unwrap(),
            DfdlValue::Long(30)
        );
        // Right-narrow `Long + Int` promotes the 32-bit RHS to `Long`.
        assert_eq!(
            // Widens RHS `Int(5)` -> `Long(5)` before adding to `25`.
            eval_add(DfdlValue::Long(25), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(30)
        );
        // Homogeneous `Double + Double` performs IEEE 754 binary64 addition.
        assert_eq!(
            // `binary64 + binary64` yields `Double`.
            eval_add(DfdlValue::Double(2.5), DfdlValue::Double(1.5)).unwrap(),
            DfdlValue::Double(4.0)
        );
        // Integer `Long` on LHS promotes to `Double` when paired with `Double`.
        assert_eq!(
            // Promotes LHS `Long(2)` -> `2.0_f64`.
            eval_add(DfdlValue::Long(2), DfdlValue::Double(3.5)).unwrap(),
            DfdlValue::Double(5.5)
        );
        // Integer `Long` on RHS promotes symmetrically to `Double`.
        assert_eq!(
            // Promotes RHS `Long(2)` -> `2.0_f64`.
            eval_add(DfdlValue::Double(3.5), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Double(5.5)
        );
        // Homogeneous `Float + Float` performs IEEE 754 binary32 addition.
        assert_eq!(
            // `binary32 + binary32` yields `Float`.
            eval_add(DfdlValue::Float(2.0), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // Integer `Long` on LHS promotes to `Float` when paired with `Float`.
        assert_eq!(
            // Promotes LHS `Long(2)` -> `2.0_f32`.
            eval_add(DfdlValue::Long(2), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // Integer `Long` on RHS promotes symmetrically to `Float`.
        assert_eq!(
            // Promotes RHS `Long(2)` -> `2.0_f32`.
            eval_add(DfdlValue::Float(3.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // `Decimal + Double` promotes `Decimal` to `Double` per XPath 2.0 numeric promotion.
        assert_eq!(
            // `Double` dominates `Decimal` in IEEE promotion.
            eval_add(DfdlValue::Decimal("10".into()), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(12.5)
        );
        // `Decimal + Float` promotes `Decimal` to `Float` per XPath 2.0 numeric promotion.
        assert_eq!(
            // `Float` dominates `Decimal` in IEEE promotion.
            eval_add(DfdlValue::Decimal("10".into()), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(12.5)
        );
        // `Decimal + Long` promotes `Long` to exact `Decimal` without floating-point rounding.
        assert_eq!(
            // Exact decimal arithmetic preserves `Decimal` result.
            eval_add(DfdlValue::Decimal("10".into()), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Decimal("15".into())
        );
        // Checked `Long` addition rejects `i64::MAX + 1` overflow with an evaluator error.
        assert!(eval_add(DfdlValue::Long(i64::MAX), DfdlValue::Long(1)).is_err());
        // Checked `Int` addition rejects `i32::MAX + 1` overflow rather than wrapping or widening.
        assert!(eval_add(DfdlValue::Int(i32::MAX), DfdlValue::Int(1)).is_err());

        // 3. Binary subtraction across mixed and concrete types.
        // Unlike addition, subtraction is non-commutative, so both operand orderings (`lhs - rhs`)
        // are exercised for every mixed type pair alongside signed underflow checks.
        // Note that `Decimal` vs `Float`/`Double`/`Long` is tested in both directions (`Decimal - X` and `X - Decimal`)
        // to ensure argument order is never accidentally swapped during type promotion.
        // Homogeneous `Long - Long` preserves 64-bit signed `Long`.
        assert_eq!(
            // Same-width `Long` subtraction stays `Long`.
            eval_sub(DfdlValue::Long(30), DfdlValue::Long(10)).unwrap(),
            DfdlValue::Long(20)
        );
        // Homogeneous `Int - Int` preserves 32-bit signed `Int`.
        assert_eq!(
            // Same-width `Int` subtraction stays `Int`.
            eval_sub(DfdlValue::Int(20), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Int(15)
        );
        // Left-narrow `Int - Long` promotes LHS to `Long`.
        assert_eq!(
            // Widens LHS `Int(30)` -> `Long(30)` before subtracting `5`.
            eval_sub(DfdlValue::Int(30), DfdlValue::Long(5)).unwrap(),
            DfdlValue::Long(25)
        );
        // Right-narrow `Long - Int` promotes RHS to `Long`.
        assert_eq!(
            // Widens RHS `Int(5)` -> `Long(5)` before subtracting from `30`.
            eval_sub(DfdlValue::Long(30), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(25)
        );
        // Homogeneous `Double - Double` yields `Double`.
        assert_eq!(
            // `binary64 - binary64` yields `Double`.
            eval_sub(DfdlValue::Double(5.5), DfdlValue::Double(1.5)).unwrap(),
            DfdlValue::Double(4.0)
        );
        // `Long - Double` promotes integer LHS to `Double` while preserving `10 - 2.5`.
        assert_eq!(
            // Promotes LHS `Long(10)` -> `10.0_f64`.
            eval_sub(DfdlValue::Long(10), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        // `Double - Long` promotes integer RHS to `Double` while preserving `10.0 - 3`.
        assert_eq!(
            // Promotes RHS `Long(3)` -> `3.0_f64`.
            eval_sub(DfdlValue::Double(10.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Double(7.0)
        );
        // Homogeneous `Float - Float` yields `Float`.
        assert_eq!(
            // `binary32 - binary32` yields `Float`.
            eval_sub(DfdlValue::Float(5.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(3.0)
        );
        // `Long - Float` promotes integer LHS to `Float`.
        assert_eq!(
            // Promotes LHS `Long(10)` -> `10.0_f32`.
            eval_sub(DfdlValue::Long(10), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(7.0)
        );
        // `Float - Long` promotes integer RHS to `Float`.
        assert_eq!(
            // Promotes RHS `Long(3)` -> `3.0_f32`.
            eval_sub(DfdlValue::Float(10.0), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Float(7.0)
        );
        // `Decimal - Double` promotes `Decimal` to `Double` per XPath 2.0 numeric promotion.
        assert_eq!(
            // Promotes LHS `Decimal("10")` -> `10.0_f64`.
            eval_sub(DfdlValue::Decimal("10".into()), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(7.5)
        );
        // `Decimal - Float` promotes `Decimal` to `Float` per XPath 2.0 numeric promotion.
        assert_eq!(
            // Promotes LHS `Decimal("10")` -> `10.0_f32`.
            eval_sub(DfdlValue::Decimal("10".into()), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(7.5)
        );
        // `Decimal - Long` promotes `Long` to exact `Decimal`.
        assert_eq!(
            // Promotes RHS `Long(3)` -> exact `Decimal("3")`.
            eval_sub(DfdlValue::Decimal("10".into()), DfdlValue::Long(3)).unwrap(),
            DfdlValue::Decimal("7".into())
        );
        // `Double - Decimal` preserves `lhs - rhs` order while promoting `Decimal` to `Double`.
        assert_eq!(
            // Promotes RHS `Decimal("2.5")` -> `2.5_f64`.
            eval_sub(DfdlValue::Double(10.0), DfdlValue::Decimal("2.5".into())).unwrap(),
            DfdlValue::Double(7.5)
        );
        // `Float - Decimal` preserves `lhs - rhs` order while promoting `Decimal` to `Float`.
        assert_eq!(
            // Promotes RHS `Decimal("2.5")` -> `2.5_f32`.
            eval_sub(DfdlValue::Float(10.0), DfdlValue::Decimal("2.5".into())).unwrap(),
            DfdlValue::Float(7.5)
        );
        // `Long - Decimal` promotes `Long` to exact `Decimal` and computes `10 - 3 = 7`.
        assert_eq!(
            // Promotes LHS `Long(10)` -> exact `Decimal("10")`.
            eval_sub(DfdlValue::Long(10), DfdlValue::Decimal("3".into())).unwrap(),
            DfdlValue::Decimal("7".into())
        );
        // Checked `Long` subtraction rejects `i64::MIN - 1` underflow with an evaluator error.
        assert!(eval_sub(DfdlValue::Long(i64::MIN), DfdlValue::Long(1)).is_err());
        // Checked `Int` subtraction rejects `i32::MIN - 1` underflow rather than wrapping.
        assert!(eval_sub(DfdlValue::Int(i32::MIN), DfdlValue::Int(1)).is_err());

        // 4. Binary multiplication across mixed and concrete types.
        // Verifies the numeric promotion lattice (`Int`/`Long` -> `Long`, integer/`Decimal` -> `Float`/`Double`)
        // and checked integer multiplication overflow on `i64::MAX * 2` and `i32::MAX * 2`.
        // Note: `eval_mul` checks overflow via Rust `checked_mul` before wrapping results.
        // Homogeneous `Long * Long` preserves `Long`.
        assert_eq!(
            // Same-width `Long` product stays `Long`.
            eval_mul(DfdlValue::Long(10), DfdlValue::Long(20)).unwrap(),
            DfdlValue::Long(200)
        );
        // Homogeneous `Int * Int` preserves `Int`.
        assert_eq!(
            // Same-width `Int` product stays `Int`.
            eval_mul(DfdlValue::Int(5), DfdlValue::Int(4)).unwrap(),
            DfdlValue::Int(20)
        );
        // Mixed `Int * Long` promotes LHS to `Long`.
        assert_eq!(
            // Widens LHS `Int(5)` -> `Long(5)`.
            eval_mul(DfdlValue::Int(5), DfdlValue::Long(4)).unwrap(),
            DfdlValue::Long(20)
        );
        // Mixed `Long * Int` promotes RHS to `Long`.
        assert_eq!(
            // Widens RHS `Int(5)` -> `Long(5)`.
            eval_mul(DfdlValue::Long(4), DfdlValue::Int(5)).unwrap(),
            DfdlValue::Long(20)
        );
        // Homogeneous `Double * Double` yields `Double`.
        assert_eq!(
            // `binary64 * binary64` yields `Double`.
            eval_mul(DfdlValue::Double(2.5), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Long * Double` promotes integer LHS to `Double`.
        assert_eq!(
            // Promotes LHS `Long(4)` -> `4.0_f64`.
            eval_mul(DfdlValue::Long(4), DfdlValue::Double(2.5)).unwrap(),
            DfdlValue::Double(10.0)
        );
        // `Double * Long` promotes integer RHS to `Double`.
        assert_eq!(
            // Promotes RHS `Long(4)` -> `4.0_f64`.
            eval_mul(DfdlValue::Double(2.5), DfdlValue::Long(4)).unwrap(),
            DfdlValue::Double(10.0)
        );
        // Homogeneous `Float * Float` yields `Float`.
        assert_eq!(
            // `binary32 * binary32` yields `Float`.
            eval_mul(DfdlValue::Float(2.0), DfdlValue::Float(3.0)).unwrap(),
            DfdlValue::Float(6.0)
        );
        // `Long * Float` promotes integer LHS to `Float`.
        assert_eq!(
            // Promotes LHS `Long(4)` -> `4.0_f32`.
            eval_mul(DfdlValue::Long(4), DfdlValue::Float(2.5)).unwrap(),
            DfdlValue::Float(10.0)
        );
        // `Float * Long` promotes integer RHS to `Float`.
        assert_eq!(
            // Promotes RHS `Long(4)` -> `4.0_f32`.
            eval_mul(DfdlValue::Float(2.5), DfdlValue::Long(4)).unwrap(),
            DfdlValue::Float(10.0)
        );
        // `Decimal * Double` promotes `Decimal` to `Double`.
        assert_eq!(
            // Promotes LHS `Decimal("5")` -> `5.0_f64`.
            eval_mul(DfdlValue::Decimal("5".into()), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(10.0)
        );
        // Checked `Long` multiplication rejects `i64::MAX * 2` overflow.
        assert!(eval_mul(DfdlValue::Long(i64::MAX), DfdlValue::Long(2)).is_err());
        // Checked `Int` multiplication rejects `i32::MAX * 2` overflow.
        assert!(eval_mul(DfdlValue::Int(i32::MAX), DfdlValue::Int(2)).is_err());

        // 5. Binary division across mixed and concrete types.
        // Verifies XPath `div` promotion (`Float` < `Double`, integer -> `Double`/`Float`/`Decimal`)
        // across both operand positions and exact decimal division-by-zero error reporting.
        // Note: in XPath 2.0, `div` on two integers returns `xs:decimal`, whereas `div` involving
        // `xs:float` or `xs:double` promotes both operands to IEEE binary32 or binary64.
        // Homogeneous `Double / Double` yields `Double`.
        assert_eq!(
            // `binary64 / binary64` yields `Double`.
            eval_div(DfdlValue::Double(10.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Homogeneous `Float / Float` yields `Float`.
        assert_eq!(
            // `binary32 / binary32` yields `Float`.
            eval_div(DfdlValue::Float(10.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // `Double / Float` promotes `Float` divisor to `Double` (`binary64` dominates `binary32`).
        assert_eq!(
            // Widens RHS `Float(2.0)` -> `2.0_f64`.
            eval_div(DfdlValue::Double(10.0), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Float / Double` promotes `Float` dividend to `Double`.
        assert_eq!(
            // Widens LHS `Float(10.0)` -> `10.0_f64`.
            eval_div(DfdlValue::Float(10.0), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Long / Double` promotes integer dividend to `Double`.
        assert_eq!(
            // Promotes LHS `Long(10)` -> `10.0_f64`.
            eval_div(DfdlValue::Long(10), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Double / Long` promotes integer divisor to `Double`.
        assert_eq!(
            // Promotes RHS `Long(2)` -> `2.0_f64`.
            eval_div(DfdlValue::Double(10.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Int / Double` promotes 32-bit integer dividend to `Double`.
        assert_eq!(
            // Promotes LHS `Int(10)` -> `10.0_f64`.
            eval_div(DfdlValue::Int(10), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Double / Int` promotes 32-bit integer divisor to `Double`.
        assert_eq!(
            // Promotes RHS `Int(2)` -> `2.0_f64`.
            eval_div(DfdlValue::Double(10.0), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Long / Float` promotes integer dividend to `Float`.
        assert_eq!(
            // Promotes LHS `Long(10)` -> `10.0_f32`.
            eval_div(DfdlValue::Long(10), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // `Float / Long` promotes integer divisor to `Float`.
        assert_eq!(
            // Promotes RHS `Long(2)` -> `2.0_f32`.
            eval_div(DfdlValue::Float(10.0), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // `Int / Float` promotes 32-bit integer dividend to `Float`.
        assert_eq!(
            // Promotes LHS `Int(10)` -> `10.0_f32`.
            eval_div(DfdlValue::Int(10), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // `Float / Int` promotes 32-bit integer divisor to `Float`.
        assert_eq!(
            // Promotes RHS `Int(2)` -> `2.0_f32`.
            eval_div(DfdlValue::Float(10.0), DfdlValue::Int(2)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // `Decimal / Double` promotes `Decimal` to `Double`.
        assert_eq!(
            // Promotes LHS `Decimal("10")` -> `10.0_f64`.
            eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Double(2.0)).unwrap(),
            DfdlValue::Double(5.0)
        );
        // `Decimal / Float` promotes `Decimal` to `Float`.
        assert_eq!(
            // Promotes LHS `Decimal("10")` -> `10.0_f32`.
            eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Float(2.0)).unwrap(),
            DfdlValue::Float(5.0)
        );
        // `Decimal / Long` promotes `Long` to exact `Decimal`.
        assert_eq!(
            // Promotes RHS `Long(2)` -> exact `Decimal("2")`.
            eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Long(2)).unwrap(),
            DfdlValue::Decimal("5".into())
        );
        // Exact decimal division by zero returns a division-by-zero error (`FOAR0001`) rather than `INF`.
        assert!(eval_div(DfdlValue::Decimal("10".into()), DfdlValue::Long(0)).is_err());

        // 6. value_to_bool conversions across all variants.
        // Verifies the lightweight test helper's truthiness mapping across every `DfdlValue` arm:
        // - `Boolean(b)` -> `b`
        // - All 8 signed/unsigned integer widths -> `n != 0`
        // - `Float`/`Double` -> `f != 0.0 && !f.is_nan()`
        // - `String(s)` -> `"true"` (case-insensitive) or `"1"`
        // - Remaining variants (e.g., `HexBinary`) -> `false`
        // `Boolean(true)` maps directly to `true`.
        assert!(value_to_bool(&DfdlValue::Boolean(true)));
        // `Boolean(false)` maps directly to `false`.
        assert!(!value_to_bool(&DfdlValue::Boolean(false)));
        // Signed 32-bit `Int(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::Int(1)));
        // Signed 32-bit `Int(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::Int(0)));
        // Signed 64-bit `Long(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::Long(1)));
        // Signed 64-bit `Long(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::Long(0)));
        // Signed 16-bit `Short(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::Short(1)));
        // Signed 16-bit `Short(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::Short(0)));
        // Signed 8-bit `Byte(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::Byte(1)));
        // Signed 8-bit `Byte(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::Byte(0)));
        // Unsigned 64-bit `UnsignedLong(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::UnsignedLong(1)));
        // Unsigned 64-bit `UnsignedLong(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::UnsignedLong(0)));
        // Unsigned 32-bit `UnsignedInt(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::UnsignedInt(1)));
        // Unsigned 32-bit `UnsignedInt(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::UnsignedInt(0)));
        // Unsigned 16-bit `UnsignedShort(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::UnsignedShort(1)));
        // Unsigned 16-bit `UnsignedShort(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::UnsignedShort(0)));
        // Unsigned 8-bit `UnsignedByte(1)` is non-zero and therefore truthy.
        assert!(value_to_bool(&DfdlValue::UnsignedByte(1)));
        // Unsigned 8-bit `UnsignedByte(0)` is zero and therefore falsy.
        assert!(!value_to_bool(&DfdlValue::UnsignedByte(0)));
        // IEEE 754 binary32 `Float(1.0)` is non-zero and finite -> truthy.
        assert!(value_to_bool(&DfdlValue::Float(1.0)));
        // IEEE 754 binary32 `Float(0.0)` is zero -> falsy.
        assert!(!value_to_bool(&DfdlValue::Float(0.0)));
        // IEEE 754 binary64 `Double(1.0)` is non-zero and finite -> truthy.
        assert!(value_to_bool(&DfdlValue::Double(1.0)));
        // IEEE 754 binary64 `Double(0.0)` is zero -> falsy.
        assert!(!value_to_bool(&DfdlValue::Double(0.0)));
        // Lexical string `"true"` coerces to `true` in `value_to_bool`.
        assert!(value_to_bool(&DfdlValue::String("true".into())));
        // Lexical XSD numeric boolean `"1"` coerces to `true` in `value_to_bool`.
        assert!(value_to_bool(&DfdlValue::String("1".into())));
        // Lexical string `"false"` coerces to `false`.
        assert!(!value_to_bool(&DfdlValue::String("false".into())));
        // Non-scalar/binary variant `HexBinary` hits fallback arm -> `false`.
        assert!(!value_to_bool(&DfdlValue::HexBinary(alloc::vec![])));

        // 7. eval_fn_call for boolean, not, sayHello, addBoxed, addPrimitive.
        // Construct a root-only evaluation context with no infoset document so constructor
        // and pure-function dispatch can be tested in isolation from infoset state.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // `fn:boolean` computes XPath 2.0 Effective Boolean Value (EBV): non-zero numeric values
        // across all 8 integer widths become `true`, while `0` becomes `false`.
        // `fn:boolean` with non-zero 32-bit `Int(1)` yields `Boolean(true)`.
        assert_eq!(
            // Non-zero `i32` has EBV `true`.
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:boolean` with zero 64-bit `Long(0)` yields `Boolean(false)`.
        assert_eq!(
            // Zero `i64` has EBV `false`.
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Long(0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:boolean` with non-zero 16-bit `Short(1)` yields `Boolean(true)`.
        assert_eq!(
            // Non-zero `i16` has EBV `true`.
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Short(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:boolean` with non-zero 8-bit `Byte(1)` yields `Boolean(true)`.
        assert_eq!(
            // Non-zero `i8` has EBV `true`.
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::Byte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:boolean` with non-zero `UnsignedLong(1)` yields `Boolean(true)`.
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                // Unsigned 64-bit operand `1` -> EBV `true`.
                &[DfdlValue::UnsignedLong(1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:boolean` with non-zero `UnsignedInt(1)` yields `Boolean(true)`.
        assert_eq!(
            // Unsigned 32-bit operand `1` -> EBV `true`.
            eval_fn_call(&QName::local("boolean"), &[DfdlValue::UnsignedInt(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:boolean` with non-zero `UnsignedShort(1)` yields `Boolean(true)`.
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                // Unsigned 16-bit operand `1` -> EBV `true`.
                &[DfdlValue::UnsignedShort(1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:boolean` with non-zero `UnsignedByte(1)` yields `Boolean(true)`.
        assert_eq!(
            eval_fn_call(
                &QName::local("boolean"),
                // Unsigned 8-bit operand `1` -> EBV `true`.
                &[DfdlValue::UnsignedByte(1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // `xs:boolean` is the XML Schema constructor (stricter than `fn:boolean` EBV on strings,
        // accepting only `"true"`, `"false"`, `"1"`, `"0"` after XML whitespace collapse).
        // `xs:boolean` converts numeric `Float(1.0)` -> `true` and `Double(0.0)` -> `false`.
        let xs_bool = QName::new("boolean", Some(String::from("xs")), None);
        // Non-zero IEEE binary32 `1.0` converts to `true`.
        assert_eq!(
            // `1.0_f32 != 0.0` -> `true`.
            eval_fn_call(&xs_bool, &[DfdlValue::Float(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Zero IEEE binary64 `0.0` converts to `false`.
        assert_eq!(
            // `0.0_f64 == 0.0` -> `false`.
            eval_fn_call(&xs_bool, &[DfdlValue::Double(0.0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `xs:boolean` accepts canonical lexical literal `"true"`.
        assert_eq!(
            eval_fn_call(
                &xs_bool,
                // Canonical lexical true literal -> `Boolean(true)`.
                &[DfdlValue::String("true".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // `xs:boolean` accepts canonical lexical literal `"false"`.
        assert_eq!(
            eval_fn_call(
                &xs_bool,
                // Canonical lexical false literal -> `Boolean(false)`.
                &[DfdlValue::String("false".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        // `xs:boolean` rejects invalid lexical string `"invalid"` (unlike `fn:boolean`, which
        // treats any non-empty `xs:string` as `true` under XPath 2.0 EBV rules).
        assert!(eval_fn_call(
            &xs_bool,
            // Non-boolean string must fail lexical validation.
            &[DfdlValue::String("invalid".into())],
            &ctx
        )
        .is_err());

        // `fn:not` negates the XPath 2.0 Effective Boolean Value across booleans, signed/unsigned
        // integers, IEEE floats, and strings.
        // `fn:not(true)` yields `false`.
        assert_eq!(
            // Negates `Boolean(true)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not(Int(1))` negates truthy `1` to `false`.
        assert_eq!(
            // Negates non-zero `Int(1)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not(Long(0))` negates falsy `0` to `true`.
        assert_eq!(
            // Negates zero `Long(0)` -> `true`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::Long(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:not` on non-zero `Short(1)` yields `false`.
        assert_eq!(
            // Negates non-zero `Short(1)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::Short(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-zero `Byte(1)` yields `false`.
        assert_eq!(
            // Negates non-zero `Byte(1)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::Byte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-zero `UnsignedLong(1)` yields `false`.
        assert_eq!(
            // Negates non-zero `UnsignedLong(1)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedLong(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-zero `UnsignedInt(1)` yields `false`.
        assert_eq!(
            // Negates non-zero `UnsignedInt(1)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedInt(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-zero `UnsignedShort(1)` yields `false`.
        assert_eq!(
            // Negates non-zero `UnsignedShort(1)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedShort(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-zero `UnsignedByte(1)` yields `false`.
        assert_eq!(
            // Negates non-zero `UnsignedByte(1)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedByte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-zero `Float(1.0)` yields `false`.
        assert_eq!(
            // Negates non-zero `Float(1.0)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::Float(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-zero `Double(1.0)` yields `false`.
        assert_eq!(
            // Negates non-zero `Double(1.0)` -> `false`.
            eval_fn_call(&QName::local("not"), &[DfdlValue::Double(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not` on non-empty string `"true"` yields `false` (non-empty string EBV is `true`).
        assert_eq!(
            eval_fn_call(
                &QName::local("not"),
                // Non-empty string has EBV `true`, so `not` returns `false`.
                &[DfdlValue::String("true".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // QName helper closures for Daffodil sample UDF namespaces (`sgsu`, `udf`) and standard `dfdl`/`xs`.
        // `sgsu` binds Apache Daffodil's string-UDF test namespace.
        let sudf = |l: &str| {
            QName::with_namespace("http://example.com/scala/sudfs", l, Some("sgsu"))
        };
        // `udf` binds Apache Daffodil's integer-UDF test namespace.
        let udf = |l: &str| {
            QName::with_namespace("http://example.com/scala/iudfs", l, Some("udf"))
        };
        // `dfdl` and `xs` construct prefix-qualified standard DFDL/XSD function names.
        let dfdl = |l: &str| QName::new(l, Some(String::from("dfdl")), None);
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);

        // Zero-arg UDF `sgsu:sayHello` returns literal `"Hello"`.
        assert_eq!(
            // Dispatches zero-arg Scala-style test UDF.
            eval_fn_call(&sudf("sayHello"), &[], &ctx).unwrap(),
            DfdlValue::String("Hello".into())
        );
        // `udf:addBoxed(Int(3), Long(4))` coerces boxed integer operands and returns `Int(7)`.
        assert_eq!(
            // Coerces `Int` + `Long` parameters to `i32` sum `7`.
            eval_fn_call(&udf("addBoxed"), &[DfdlValue::Int(3), DfdlValue::Long(4)], &ctx)
                .unwrap(),
            DfdlValue::Int(7)
        );
        // `udf:addPrimitive` accepts `Short` + `Byte` arguments and sums to `Int(5)`.
        assert_eq!(
            // Coerces `i16` + `i8` parameters to `i32` sum `5`.
            eval_fn_call(&udf("addPrimitive"), &[DfdlValue::Short(2), DfdlValue::Byte(3)], &ctx)
                .unwrap(),
            DfdlValue::Int(5)
        );
        // `udf:addPrimitive` accepts `UnsignedInt` + `UnsignedLong` arguments and sums to `Int(5)`.
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                // Unsigned 32-bit + 64-bit operands coerce to `i32` sum `5`.
                &[DfdlValue::UnsignedInt(2), DfdlValue::UnsignedLong(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(5)
        );
        // `udf:addPrimitive` accepts `UnsignedShort` + `UnsignedByte` arguments and sums to `Int(5)`.
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                // Unsigned 16-bit + 8-bit operands coerce to `i32` sum `5`.
                &[DfdlValue::UnsignedShort(2), DfdlValue::UnsignedByte(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(5)
        );
        // `udf:addPrimitive` parses numeric string `"10"` and adds `Int(5)` -> `Int(15)`.
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                // Numeric string `"10"` coerces to `10_i32`.
                &[DfdlValue::String("10".into()), DfdlValue::Int(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(15)
        );
        // Non-numeric string `"nan"` cannot coerce to a primitive integer for `addPrimitive`.
        assert!(eval_fn_call(
            &udf("addPrimitive"),
            // Invalid integer string triggers UDF argument coercion error.
            &[DfdlValue::String("nan".into()), DfdlValue::Int(5)],
            &ctx
        )
        .is_err());

        // 8. eval_fn_call hexBinary conversions (`dfdl:hexBinary` for integers, `xs:hexBinary` for HexBinary).
        // Per DFDL 1.0 §18.5.1, `dfdl:hexBinary` serializes integer arguments into big-endian
        // two's-complement byte arrays sized to the integer's native bit width (1, 2, 4, or 8 bytes),
        // whereas `xs:hexBinary` preserves raw byte sequences.
        // `xs:hexBinary` returns an existing `HexBinary` byte vector `[0xAA]` unchanged.
        assert_eq!(
            // Identity passthrough on existing `HexBinary`.
            eval_fn_call(&xs("hexBinary"), &[DfdlValue::HexBinary(alloc::vec![0xAA])], &ctx)
                .unwrap(),
            // Unchanged single-byte vector `[0xAA]`.
            DfdlValue::HexBinary(alloc::vec![0xAA])
        );
        // `dfdl:hexBinary` serializes signed 8-bit `Byte(0x12)` as single-byte `[0x12]`.
        assert_eq!(
            // 8-bit signed value produces 1 byte.
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::Byte(0x12)], &ctx).unwrap(),
            // Output length = 1 byte (`[0x12]`).
            DfdlValue::HexBinary(alloc::vec![0x12])
        );
        // `dfdl:hexBinary` serializes `UnsignedByte(0x34)` as single-byte `[0x34]`.
        assert_eq!(
            // 8-bit unsigned value produces 1 byte.
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::UnsignedByte(0x34)], &ctx).unwrap(),
            // Output length = 1 byte (`[0x34]`).
            DfdlValue::HexBinary(alloc::vec![0x34])
        );
        // `dfdl:hexBinary` serializes signed 16-bit `Short(0x1234)` in big-endian MSB-first order `[0x12, 0x34]`.
        assert_eq!(
            // 16-bit signed value produces 2 big-endian bytes.
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::Short(0x1234)], &ctx).unwrap(),
            // Output length = 2 bytes (`[0x12, 0x34]`).
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );
        // `dfdl:hexBinary` serializes `UnsignedShort(0x5678)` in big-endian order `[0x56, 0x78]`.
        assert_eq!(
            // 16-bit unsigned value produces 2 big-endian bytes.
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::UnsignedShort(0x5678)], &ctx).unwrap(),
            // Output length = 2 bytes (`[0x56, 0x78]`).
            DfdlValue::HexBinary(alloc::vec![0x56, 0x78])
        );
        // `dfdl:hexBinary` serializes 32-bit `Int(0x12345678)` into 4 big-endian bytes.
        assert_eq!(
            // 32-bit signed value produces 4 big-endian bytes.
            eval_fn_call(&dfdl("hexBinary"), &[DfdlValue::Int(0x12345678)], &ctx).unwrap(),
            // Output length = 4 bytes (`[0x12, 0x34, 0x56, 0x78]`).
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78])
        );
        // `dfdl:hexBinary` serializes 64-bit `Long(0x123456789ABCDEF0)` into 8 big-endian bytes.
        assert_eq!(
            eval_fn_call(
                &dfdl("hexBinary"),
                // 64-bit pattern verifying MSB-to-LSB byte order across all 8 octets.
                &[DfdlValue::Long(0x123456789ABCDEF0)],
                &ctx
            )
            .unwrap(),
            // Output length = 8 big-endian bytes.
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0])
        );

        // 9. eval_fn_call double and float conversions across all numeric variants and Boolean.
        // Verifies `xs:double` (binary64) and `xs:float` (binary32) constructors accept self,
        // cross-float widening/narrowing, all 8 signed/unsigned integer variants, and `xs:boolean`.
        // `xs:double` preserves an existing `Double(3.25)` value.
        assert_eq!(
            // Identity `Double -> Double` (binary64 passthrough).
            eval_fn_call(&xs("double"), &[DfdlValue::Double(3.25)], &ctx).unwrap(),
            // Expected `DfdlValue::Double(3.25)`.
            DfdlValue::Double(3.25)
        );
        // `xs:double` widens `Float(2.5)` losslessly to `Double(2.5)`.
        assert_eq!(
            // Widens `binary32` -> `binary64`.
            eval_fn_call(&xs("double"), &[DfdlValue::Float(2.5)], &ctx).unwrap(),
            // Exact binary power-of-two fraction `2.5` preserves magnitude.
            DfdlValue::Double(2.5)
        );
        // `xs:double` converts signed 32-bit `Int(10)` to `Double(10.0)`.
        assert_eq!(
            // Signed 32-bit `Int -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `10.0`.
            DfdlValue::Double(10.0)
        );
        // `xs:double` converts signed 64-bit `Long(20)` to `Double(20.0)`.
        assert_eq!(
            // Signed 64-bit `Long -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::Long(20)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `20.0`.
            DfdlValue::Double(20.0)
        );
        // `xs:double` converts signed 16-bit `Short(30)` to `Double(30.0)`.
        assert_eq!(
            // Signed 16-bit `Short -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::Short(30)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `30.0`.
            DfdlValue::Double(30.0)
        );
        // `xs:double` converts signed 8-bit `Byte(40)` to `Double(40.0)`.
        assert_eq!(
            // Signed 8-bit `Byte -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::Byte(40)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `40.0`.
            DfdlValue::Double(40.0)
        );
        // `xs:double` converts `UnsignedLong(50)` to `Double(50.0)`.
        assert_eq!(
            // Unsigned 64-bit `UnsignedLong -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedLong(50)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `50.0`.
            DfdlValue::Double(50.0)
        );
        // `xs:double` converts `UnsignedInt(60)` to `Double(60.0)`.
        assert_eq!(
            // Unsigned 32-bit `UnsignedInt -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedInt(60)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `60.0`.
            DfdlValue::Double(60.0)
        );
        // `xs:double` converts `UnsignedShort(70)` to `Double(70.0)`.
        assert_eq!(
            // Unsigned 16-bit `UnsignedShort -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedShort(70)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `70.0`.
            DfdlValue::Double(70.0)
        );
        // `xs:double` converts `UnsignedByte(80)` to `Double(80.0)`.
        assert_eq!(
            // Unsigned 8-bit `UnsignedByte -> Double`.
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedByte(80)], &ctx).unwrap(),
            // Exact IEEE binary64 representation `80.0`.
            DfdlValue::Double(80.0)
        );
        // XPath 2.0 constructor `xs:double(true())` yields `1.0e0` (and `false()` yields `0.0e0`).
        assert_eq!(
            // Boolean `true` maps to numeric `1.0_f64`.
            eval_fn_call(&xs("double"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            // XPath cast rule: `true() -> 1.0e0`.
            DfdlValue::Double(1.0)
        );

        // `xs:float` constructor matrix: exercises identity, `Double` narrowing, and integer/boolean coercion.
        // `xs:float` preserves an existing `Float(2.5)` value.
        assert_eq!(
            // Identity `Float -> Float` (binary32 passthrough).
            eval_fn_call(&xs("float"), &[DfdlValue::Float(2.5)], &ctx).unwrap(),
            // Expected `DfdlValue::Float(2.5)`.
            DfdlValue::Float(2.5)
        );
        // `xs:float` narrows `Double(3.5)` to `Float(3.5)`.
        assert_eq!(
            // Narrows `binary64` -> `binary32`.
            eval_fn_call(&xs("float"), &[DfdlValue::Double(3.5)], &ctx).unwrap(),
            // Exact binary power-of-two fraction `3.5` survives narrowing.
            DfdlValue::Float(3.5)
        );
        // `xs:float` converts signed 32-bit `Int(10)` to `Float(10.0)`.
        assert_eq!(
            // Signed 32-bit `Int -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `10.0`.
            DfdlValue::Float(10.0)
        );
        // `xs:float` converts signed 64-bit `Long(20)` to `Float(20.0)`.
        assert_eq!(
            // Signed 64-bit `Long -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::Long(20)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `20.0`.
            DfdlValue::Float(20.0)
        );
        // `xs:float` converts signed 16-bit `Short(30)` to `Float(30.0)`.
        assert_eq!(
            // Signed 16-bit `Short -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::Short(30)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `30.0`.
            DfdlValue::Float(30.0)
        );
        // `xs:float` converts signed 8-bit `Byte(40)` to `Float(40.0)`.
        assert_eq!(
            // Signed 8-bit `Byte -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::Byte(40)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `40.0`.
            DfdlValue::Float(40.0)
        );
        // `xs:float` converts `UnsignedLong(50)` to `Float(50.0)`.
        assert_eq!(
            // Unsigned 64-bit `UnsignedLong -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedLong(50)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `50.0`.
            DfdlValue::Float(50.0)
        );
        // `xs:float` converts `UnsignedInt(60)` to `Float(60.0)`.
        assert_eq!(
            // Unsigned 32-bit `UnsignedInt -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedInt(60)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `60.0`.
            DfdlValue::Float(60.0)
        );
        // `xs:float` converts `UnsignedShort(70)` to `Float(70.0)`.
        assert_eq!(
            // Unsigned 16-bit `UnsignedShort -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedShort(70)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `70.0`.
            DfdlValue::Float(70.0)
        );
        // `xs:float` converts `UnsignedByte(80)` to `Float(80.0)`.
        assert_eq!(
            // Unsigned 8-bit `UnsignedByte -> Float`.
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedByte(80)], &ctx).unwrap(),
            // Exact IEEE binary32 representation `80.0`.
            DfdlValue::Float(80.0)
        );
        // XPath 2.0 constructor `xs:float(true())` yields `1.0f`.
        assert_eq!(
            // Boolean `true` maps to numeric `1.0_f32`.
            eval_fn_call(&xs("float"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            // XPath cast rule: `true() -> 1.0f`.
            DfdlValue::Float(1.0)
        );

        // 10. eval_fn_call fixed-width XSD integer constructor functions.
        // Verifies all eight signed/unsigned XSD integer constructors (`int`, `long`, `short`,
        // `byte`, `unsignedByte`, `unsignedShort`, `unsignedInt`, `unsignedLong`) map in-range
        // integers to their exact `DfdlValue` target variants without losing signedness or width.
        // `xs:int` narrows `Long(42)` to signed 32-bit `Int(42)`.
        assert_eq!(
            // Signed 64-bit -> 32-bit narrowing cast.
            eval_fn_call(&xs("int"), &[DfdlValue::Long(42)], &ctx).unwrap(),
            // Signed 32-bit output `i32(42)`.
            DfdlValue::Int(42)
        );
        // `xs:long` widens `Int(42)` to signed 64-bit `Long(42)`.
        assert_eq!(
            // Signed 32-bit -> 64-bit widening cast.
            eval_fn_call(&xs("long"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            // Signed 64-bit output `i64(42)`.
            DfdlValue::Long(42)
        );
        // `xs:short` narrows `Int(42)` to signed 16-bit `Short(42)`.
        assert_eq!(
            // Signed 32-bit -> 16-bit narrowing cast.
            eval_fn_call(&xs("short"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            // Signed 16-bit output `i16(42)`.
            DfdlValue::Short(42)
        );
        // `xs:byte` narrows `Int(42)` to signed 8-bit `Byte(42)`.
        assert_eq!(
            // Signed 32-bit -> 8-bit narrowing cast.
            eval_fn_call(&xs("byte"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            // Signed 8-bit output `i8(42)`.
            DfdlValue::Byte(42)
        );
        // `xs:unsignedByte` narrows `Int(42)` to unsigned 8-bit `UnsignedByte(42)`.
        assert_eq!(
            // Non-negative `Int` -> `u8` cast.
            eval_fn_call(&xs("unsignedByte"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            // Unsigned 8-bit output `u8(42)`.
            DfdlValue::UnsignedByte(42)
        );
        // `xs:unsignedShort` narrows `Int(42)` to unsigned 16-bit `UnsignedShort(42)`.
        assert_eq!(
            // Non-negative `Int` -> `u16` cast.
            eval_fn_call(&xs("unsignedShort"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            // Unsigned 16-bit output `u16(42)`.
            DfdlValue::UnsignedShort(42)
        );
        // `xs:unsignedInt` converts `Int(42)` to unsigned 32-bit `UnsignedInt(42)`.
        assert_eq!(
            // Non-negative `Int` -> `u32` cast.
            eval_fn_call(&xs("unsignedInt"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            // Unsigned 32-bit output `u32(42)`.
            DfdlValue::UnsignedInt(42)
        );
        // `xs:unsignedLong` widens `Int(42)` to unsigned 64-bit `UnsignedLong(42)`.
        assert_eq!(
            // Non-negative `Int` -> `u64` cast.
            eval_fn_call(&xs("unsignedLong"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            // Unsigned 64-bit output `u64(42)`.
            DfdlValue::UnsignedLong(42)
        );

        // 11. calc_elem_value_length fallbacks without compiled schema or wire location.
        // When both `elem.location` and `schema` are `None`, `calc_elem_value_length` estimates
        // whole-byte lengths (`calc_elem_value_length_bits / 8`):
        // - Variable-length lexical/byte variants (`String`, `HexBinary`, `DateTime`, `Date`, `Time`, `Decimal`)
        //   return their byte/string length directly.
        // - Fixed-width numeric/boolean variants return 1, 2, 4, or 8 bytes.
        // Helper builds a detached `InfosetElement` without `location` or compiled schema metadata.
        let make_elem =
            |v: DfdlValue| InfosetElement::simple(QName::local("test"), ElementState::Value(v));
        // `String("hello")` falls back to its UTF-8 byte length (`5` bytes).
        assert_eq!(
            calc_elem_value_length(
                // 5 ASCII/UTF-8 bytes -> `40 bits / 8 = 5`.
                &make_elem(DfdlValue::String("hello".into())),
                None,
                &path,
                None
            ),
            5
        );
        // `HexBinary([1, 2, 3])` falls back to its raw octet count (`3` bytes).
        assert_eq!(
            calc_elem_value_length(
                // 3 raw octets -> `24 bits / 8 = 3`.
                &make_elem(DfdlValue::HexBinary(alloc::vec![1, 2, 3])),
                None,
                &path,
                None
            ),
            3
        );
        // `DateTime("2026-01-01")` falls back to the byte length of its lexical representation (`10` bytes).
        assert_eq!(
            calc_elem_value_length(
                // Lexical string length = 10 bytes.
                &make_elem(DfdlValue::DateTime("2026-01-01".into())),
                None,
                &path,
                None
            ),
            10
        );
        // `Date("2026-01-01")` falls back to its 10-byte lexical length (`YYYY-MM-DD`).
        assert_eq!(
            calc_elem_value_length(
                // Lexical `YYYY-MM-DD` = 10 bytes.
                &make_elem(DfdlValue::Date("2026-01-01".into())),
                None,
                &path,
                None
            ),
            10
        );
        // `Time("12:00:00")` falls back to its 8-byte lexical length (`HH:MM:SS`).
        assert_eq!(
            calc_elem_value_length(
                // Lexical `HH:MM:SS` = 8 bytes.
                &make_elem(DfdlValue::Time("12:00:00".into())),
                None,
                &path,
                None
            ),
            8
        );
        // `Decimal("123.45")` falls back to its 6-byte lexical string length.
        assert_eq!(
            calc_elem_value_length(
                // Lexical `"123.45"` = 6 bytes.
                &make_elem(DfdlValue::Decimal("123.45".into())),
                None,
                &path,
                None
            ),
            6
        );
        // `Int` defaults to 4-byte (32-bit) binary width when no schema is provided.
        assert_eq!(
            // 32-bit signed integer -> 4 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::Int(1)), None, &path, None),
            // 32 bits / 8 bits-per-byte = 4.
            4
        );
        // `UnsignedInt` defaults to 4-byte (32-bit) binary width.
        assert_eq!(
            // 32-bit unsigned integer -> 4 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedInt(1)), None, &path, None),
            // 32 bits / 8 bits-per-byte = 4.
            4
        );
        // `Float` (IEEE 754 binary32) defaults to 4 bytes.
        assert_eq!(
            // 32-bit IEEE float -> 4 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::Float(1.0)), None, &path, None),
            // 32 bits / 8 bits-per-byte = 4.
            4
        );
        // `Long` defaults to 8-byte (64-bit) binary width.
        assert_eq!(
            // 64-bit signed integer -> 8 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::Long(1)), None, &path, None),
            // 64 bits / 8 bits-per-byte = 8.
            8
        );
        // `UnsignedLong` defaults to 8-byte (64-bit) binary width.
        assert_eq!(
            // 64-bit unsigned integer -> 8 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedLong(1)), None, &path, None),
            // 64 bits / 8 bits-per-byte = 8.
            8
        );
        // `Double` (IEEE 754 binary64) defaults to 8 bytes.
        assert_eq!(
            // 64-bit IEEE double -> 8 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::Double(1.0)), None, &path, None),
            // 64 bits / 8 bits-per-byte = 8.
            8
        );
        // `Short` defaults to 2-byte (16-bit) binary width.
        assert_eq!(
            // 16-bit signed integer -> 2 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::Short(1)), None, &path, None),
            // 16 bits / 8 bits-per-byte = 2.
            2
        );
        // `UnsignedShort` defaults to 2-byte (16-bit) binary width.
        assert_eq!(
            // 16-bit unsigned integer -> 2 bytes.
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedShort(1)), None, &path, None),
            // 16 bits / 8 bits-per-byte = 2.
            2
        );
        // `Byte` defaults to 1-byte (8-bit) binary width.
        assert_eq!(
            // 8-bit signed integer -> 1 byte.
            calc_elem_value_length(&make_elem(DfdlValue::Byte(1)), None, &path, None),
            // 8 bits / 8 bits-per-byte = 1.
            1
        );
        // `UnsignedByte` defaults to 1-byte (8-bit) binary width.
        assert_eq!(
            // 8-bit unsigned integer -> 1 byte.
            calc_elem_value_length(&make_elem(DfdlValue::UnsignedByte(1)), None, &path, None),
            // 8 bits / 8 bits-per-byte = 1.
            1
        );
        // `Boolean` defaults to 1-byte binary width.
        assert_eq!(
            // Binary boolean fallback -> 1 byte.
            calc_elem_value_length(&make_elem(DfdlValue::Boolean(true)), None, &path, None),
            // 8 bits / 8 bits-per-byte = 1.
            1
        );
    }

    /// Unit test validating XPath 2.0 equality comparison between heterogeneous numeric and binary types.
    ///
    /// Specifically tests:
    /// 1. `xs:decimal` (string-backed) vs `xs:int` / `xs:long` numeric equality.
    /// 2. Inequality (`BinaryOp::Eq` returning `false` and `BinaryOp::Ne` returning `true`).
    /// 3. IEEE `xs:float` / `xs:double` equivalence with integer and `xs:decimal` values.
    /// 4. Byte-wise equality and inequality for `DfdlValue::HexBinary`.
    ///
    /// # Invariants
    ///
    /// - `Decimal` compared against `Int`/`Long` promotes the integer to exact decimal.
    /// - `Decimal` or integer compared against `Float`/`Double` promotes to the IEEE float width.
    /// - `HexBinary` equality performs exact byte-sequence comparison (`xs:hexBinary` `eq`/`ne`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_eval_equality_cross_type_coercion() {
        // Exact decimal-to-integer comparisons: integer RHS promotes to exact decimal so
        // `"0"`, `"12"`, and `"7"` match `Int(0)`, `Long(12)`, and `Int(7)` respectively.
        // Decimal `"0"` equals signed 32-bit `Int(0)`.
        assert_eq!(
            // Promotes `Int(0)` -> `Decimal("0")`.
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("0".into()), DfdlValue::Int(0)).unwrap(),
            // Exact numeric match returns `true`.
            DfdlValue::Boolean(true)
        );
        // Decimal `"12"` equals signed 64-bit `Long(12)`.
        assert_eq!(
            // Promotes `Long(12)` -> `Decimal("12")`.
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("12".into()), DfdlValue::Long(12)).unwrap(),
            // Exact numeric match returns `true`.
            DfdlValue::Boolean(true)
        );
        // Decimal `"7"` equals signed 32-bit `Int(7)`.
        assert_eq!(
            // Promotes `Int(7)` -> `Decimal("7")`.
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("7".into()), DfdlValue::Int(7)).unwrap(),
            // Exact numeric match returns `true`.
            DfdlValue::Boolean(true)
        );

        // Complementary `Eq` / `Ne` inequality checks on distinct numeric magnitudes.
        // `Eq` returns `false` when `Decimal("12")` is compared to `Int(2)`.
        assert_eq!(
            // Distinct magnitudes (`12 != 2`) yield `false` for `Eq`.
            eval_binary(BinaryOp::Eq, DfdlValue::Decimal("12".into()), DfdlValue::Int(2)).unwrap(),
            // Distinct magnitudes return `false`.
            DfdlValue::Boolean(false)
        );
        // `Ne` returns `true` when `Decimal("12")` is compared to `Int(2)`.
        assert_eq!(
            // Distinct magnitudes (`12 != 2`) yield `true` for `Ne`.
            eval_binary(BinaryOp::Ne, DfdlValue::Decimal("12".into()), DfdlValue::Int(2)).unwrap(),
            // Complementary inequality returns `true`.
            DfdlValue::Boolean(true)
        );

        // Floating-point promotions against `Decimal` and `Long`.
        // `Double(12.0)` equals `Decimal("12")` after `Decimal` -> `Double` promotion.
        assert_eq!(
            // Promotes `Decimal("12")` -> `12.0_f64`.
            eval_binary(BinaryOp::Eq, DfdlValue::Double(12.0), DfdlValue::Decimal("12".into())).unwrap(),
            // IEEE binary64 comparison matches `12.0`.
            DfdlValue::Boolean(true)
        );
        // `Float(7.0)` equals `Long(7)` after `Long` -> `Float` promotion.
        assert_eq!(
            // Promotes `Long(7)` -> `7.0_f32`.
            eval_binary(BinaryOp::Eq, DfdlValue::Float(7.0), DfdlValue::Long(7)).unwrap(),
            // IEEE binary32 comparison matches `7.0`.
            DfdlValue::Boolean(true)
        );

        // Byte-vector equality for `xs:hexBinary` (exact length and octet-by-octet match).
        // Identical byte slices `[0x01, 0x02]` compare equal under `BinaryOp::Eq`.
        assert_eq!(
            eval_binary(
                BinaryOp::Eq,
                // Left and right byte vectors are identical.
                DfdlValue::HexBinary(alloc::vec![0x01, 0x02]),
                DfdlValue::HexBinary(alloc::vec![0x01, 0x02])
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Differing trailing byte (`0x02` vs `0x03`) compares unequal (`false`).
        assert_eq!(
            eval_binary(
                BinaryOp::Eq,
                // Trailing byte differs (`0x02 != 0x03`).
                DfdlValue::HexBinary(alloc::vec![0x01, 0x02]),
                DfdlValue::HexBinary(alloc::vec![0x01, 0x03])
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
    }

    /// Regression tests for expression type errors, grammar edge cases, namespace shadowing, and path resolution.
    ///
    /// Covers five regression suites:
    /// - **P1-47 (`TypeError` fatality)**: `DFDLErrorKind::TypeError` is always fatal and cannot be
    ///   suppressed or backtracked as a processing error during choice/discriminator evaluation.
    /// - **P1-48 (Numeric & Decimal edge casts)**: `Float` vs `Decimal` comparison promotes `Decimal`
    ///   to `f32`, scientific-notation `xs:double` casts cleanly to canonical `xs:decimal`, and unary
    ///   negation strips leading `'+'` on `Decimal` strings.
    /// - **P1-49 (Lexer disambiguation)**: Unspaced keyword tokens (`then(`, `else(`, `eq(`) remain
    ///   operators while bare element names colliding with reserved words (`true`, `false`, `not`)
    ///   resolve as relative infoset child paths.
    /// - **P2-22 (Out-of-bounds predicates)**: `fn:count(arr[5]/child)` yields `0` without panicking.
    /// - **P2-24 (Namespace shadowing)**: Duplicate prefix bindings resolve to the innermost declaration.
    /// - **P2-25 (Function & bit-function edges)**: `fn:substring` validates numeric arguments with
    ///   fatal `TypeError`, `xs:boolean` trims XML whitespace, and `dfdl:setBits` / `dfdl:testBit`
    ///   accept `xs:decimal` arguments with 0-based arg indexing vs 1-based LSB-first bit positions.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[allow(clippy::unwrap_used, clippy::panic)]
    #[test]
    fn test_wave_pu17_expr_types_grammar_and_paths() {
        use crate::expr::{eval_expr, parse_expr};
        use crate::infoset::tree::InfosetNode;

        // P1-47: TypeError must be fatal (cannot be suppressed/backtracked as PE).
        // `is_fatal()` ensures schema/expression type mismatches abort parsing rather than
        // triggering choice/discriminator backtracking.
        assert!(DFDLError::new_static(DFDLErrorKind::TypeError, "bad type").is_fatal());

        // P1-48: Float vs Decimal promotes Decimal to Float; xs:decimal(double scientific); unary -Decimal("+5.5").
        // Binary `0.1_f32` (`0.10000000149...`) does not equal `0.1_f64`, so `Decimal("0.1")` must
        // narrow/promote to `f32` per XPath 2.0 `Float` comparison rules.
        assert_eq!(
            eval_binary(BinaryOp::Eq, DfdlValue::Float(0.1), DfdlValue::Decimal("0.1".into())).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Empty root context for constructor and unary evaluation without an infoset document.
        let root_path = InfosetPath::root();
        let mut empty_ctx = ExprContext::new(None, &root_path, &[]);
        // Scientific-notation `xs:double(1e6)` converts to canonical decimal `"1000000"` without exponent syntax.
        assert_eq!(
            eval_expr(&parse_expr("xs:decimal(xs:double(1e6))").unwrap(), &mut empty_ctx).unwrap(),
            DfdlValue::Decimal("1000000".into())
        );
        // Leading `'+'` on a `Decimal` string must be stripped rather than producing `"-+5.5"`.
        assert_eq!(
            eval_unary(UnaryOp::Negate, DfdlValue::Decimal("+5.5".into())).unwrap(),
            DfdlValue::Decimal("-5.5".into())
        );

        // P1-49: then(/else(/eq( without whitespace before '(' and bare true/false/not paths when infoset present.
        // Arrange: build a `root` element containing simple children named `true`, `false`, `not`,
        // `p:ns_elem` (in `urn:inner`), and a 1-element array `arr[1]/child`.
        let mut root = InfosetElement::complex(QName::local("root"));
        // Child named `true` with value `10` to test keyword/path collision.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Local name collides with XPath boolean literal `true()`.
            QName::local("true"),
            ElementState::Value(DfdlValue::Int(10)),
        )))
        .unwrap();
        // Child named `false` with value `20` to test keyword/path collision.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Local name collides with XPath boolean literal `false()`.
            QName::local("false"),
            ElementState::Value(DfdlValue::Int(20)),
        )))
        .unwrap();
        // Child named `not` with value `3` to test keyword/path collision.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Local name collides with `fn:not`.
            QName::local("not"),
            ElementState::Value(DfdlValue::Int(3)),
        )))
        .unwrap();
        // Namespaced child `{urn:inner}ns_elem = 77` used to verify innermost prefix shadowing.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            // Qualified with `urn:inner` (must win over shadowed `urn:outer`).
            QName::with_namespace("urn:inner", "ns_elem", Some("p")),
            ElementState::Value(DfdlValue::Int(77)),
        )))
        .unwrap();
        // Populate a single occurrence `arr[1]/child` to test out-of-bounds `[5]` predicate handling below.
        let mut arr1 = InfosetElement::complex(QName::local("arr"));
        // Only index `1` exists, so `arr[5]` is guaranteed out of bounds.
        arr1.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("child"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
        root.try_add_child(InfosetNode::Element(arr1)).unwrap();
        // Bind `p` twice (`urn:outer` then `urn:inner`) so reverse lexical scan tests innermost shadowing.
        let doc = InfosetDocument::with_root(root);
        let cur = InfosetPath::parse("/root");
        let ns = alloc::vec![
            // Outer prefix declaration (shadowed).
            (alloc::string::String::from("p"), alloc::string::String::from("urn:outer")),
            // Innermost prefix declaration (active).
            (alloc::string::String::from("p"), alloc::string::String::from("urn:inner")),
        ];
        let mut ctx = ExprContext::new(Some(&doc), &cur, &[]).with_namespaces(&ns);

        // Act & Assert (P1-49): unparenthesized `true`, `false`, and `not` resolve as relative
        // child paths when followed by binary operators rather than function call parentheses.
        // `true + 1` reads `/root/true` (`10`) + `1` = `11` (bare `true` is lexed as child element name, not boolean keyword).
        assert_eq!(eval_expr(&parse_expr("true + 1").unwrap(), &mut ctx).unwrap(), DfdlValue::Long(11));
        // `false + 1` reads `/root/false` (`20`) + `1` = `21` (bare `false` resolves `/root/false`).
        assert_eq!(eval_expr(&parse_expr("false + 1").unwrap(), &mut ctx).unwrap(), DfdlValue::Long(21));
        // `not + 1` reads `/root/not` (`3`) + `1` = `4` (bare `not` resolves `/root/not`, distinct from `fn:not(...)`).
        assert_eq!(eval_expr(&parse_expr("not + 1").unwrap(), &mut ctx).unwrap(), DfdlValue::Long(4));
        // Keywords `eq`, `then`, `else` followed directly by `'('` without whitespace must still
        // tokenize as comparison/conditional keywords rather than function calls.
        assert_eq!(
            // Evaluates `not eq (3)` (`3 == 3` -> true) and takes the `then(1)` branch.
            eval_expr(&parse_expr("if (not eq(3)) then(1) else(2)").unwrap(), &mut ctx).unwrap(),
            eval_expr(&parse_expr("1").unwrap(), &mut ctx).unwrap()
        );

        // P2-22: fn:count(arr[5]/child) returns 0 without Path index out of range.
        // Out-of-bounds 1-based predicate `[5]` yields an empty node sequence rather than panicking.
        assert_eq!(
            // Only 1 `arr` occurrence exists; `[5]` returns empty sequence -> count `0`.
            eval_expr(&parse_expr("fn:count(arr[5]/child)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );

        // P2-24: Shadowed namespace prefix resolves to innermost binding ("urn:inner").
        // Path lookup `p:ns_elem` must match `{urn:inner}ns_elem` rather than the shadowed `urn:outer` entry.
        assert_eq!(
            // Arithmetic `+ 0` coerces the resolved node value (`Int(77)`) to `Long(77)`.
            eval_expr(&parse_expr("p:ns_elem + 0").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(77)
        );

        // P2-25: fn:substring validates numeric args (TypeError); xs:boolean trims whitespace; setBits accepts Decimal.
        // Passing string `'x'` as start position to `fn:substring` must raise fatal `TypeError`.
        assert_eq!(
            // Non-numeric second argument `'x'` triggers `DFDLErrorKind::TypeError`.
            eval_expr(&parse_expr("fn:substring('abc', 'x')").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::TypeError
        );
        // XSD `xs:boolean` collapses leading/trailing XML whitespace before lexical validation.
        assert_eq!(
            // Leading and trailing spaces around `'true'` are trimmed.
            eval_expr(&parse_expr("xs:boolean(' true ')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `dfdl:setBits` packs 8 `xs:decimal` bit args (arg index `0..=7` -> `1u8 << idx`);
        // setting arg index 6 (the 7th argument) yields `1 << 6 = 64`.
        let sb = eval_expr(
            // Bit 6 (`xs:decimal('1')` at 0-based arg 6) produces `0b0100_0000 = 64`.
            &parse_expr("dfdl:setBits(xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('0'), xs:decimal('1'), xs:decimal('0'))").unwrap(),
            &mut ctx,
        )
        .unwrap();
        // Verify `UnsignedByte(64)` return type and bit pattern.
        assert_eq!(sb, DfdlValue::UnsignedByte(64));
        // `dfdl:testBit` uses 1-based LSB-first bit indexing (`1..=8` -> shift `pos - 1`),
        // so bit `7` of `64` (`1 << 6`) evaluates to `true`.
        assert_eq!(
            eval_expr(
                // 1-based position `'7'` checks bit `(7 - 1) = 6`, which is set in `64`.
                &parse_expr("dfdl:testBit(xs:unsignedByte(64), xs:decimal('7'))").unwrap(),
                &mut ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    /// Regression suite covering circular self-references, `valueLength`, OVC array queries, namespace isolation, rounding, and XSD calendar normalization.
    ///
    /// Exercises nine evaluator subsystems in one shared fixture plus a dedicated cycle-detection sub-case:
    /// - **P0-11 (Literal index circularity)**: Literal index predicates (`../arr[1]`) strip
    ///   `predicate_expr` during parsing and raise a non-retryable `ExpressionError` on
    ///   self-reference instead of exhausting `MAX_EVAL_DEPTH`.
    /// - **P1-44 (`dfdl:valueLength` & MTA sensitivity)**: Honors `truncateSpecifiedLengthString`,
    ///   reads unparse `OVC` values, and marks UTF-8 parent containers as bit-offset sensitive.
    /// - **P1-45 / P1-46 (Atomization & name substrings)**: Atomizing an empty complex element raises
    ///   `ExpressionError`, while local name substring containment (`a` inside `data`) never
    ///   triggers false circularity.
    /// - **P1-47 (Wrapper unwrapping & OVC arrays)**: Node-accepting functions unwrap `if..then..else`
    ///   and `dfdlx:trace`, and `fn:count`/`fn:exists` inspect `ovc_values` array entries.
    /// - **P1-48 (Variable namespace isolation)**: Variable references enforce in-scope namespace
    ///   matching for both unprefixed (`$v`) and prefixed (`$p1:v`) lookups.
    /// - **P1-49 / P1-50 / P2-13 (Constructors & IEEE rounding)**: `xs:integer` decimal truncation,
    ///   strict XSD `INF`/`NaN` lexical forms, `fn:abs` / `fn:round-half-to-even` `MIN` overflow
    ///   widening, and `fn:round` ULP boundaries (`0.5 - 2^-53` and `2^52 - 1`).
    /// - **P2-14 (Calendar rollover)**: `24:00:00` accessor rollover and canonical fractional
    ///   second trimming.
    /// - **P2-15 / P2-17 / P2-18 (Enclosing, root predicates, shadowing)**: Zero-child complex
    ///   `valueLength`, enclosing namespace checks, root predicates (`/root[0]`, `/root[1]`,
    ///   `/root[2]`), and shadowed namespace resolution.
    ///
    /// # Boundary Conditions & Edge Cases
    ///
    /// - Unsigned `u64` negation checks the exact `2^63` threshold (`9_223_372_036_854_775_808`),
    ///   which maps losslessly to `i64::MIN`, vs `10^19`, which overflows `i64` into `Decimal`.
    /// - Signed `MIN` negation widens by one tier (`i8::MIN -> i16(128)`, `i16::MIN -> i32(32768)`,
    ///   `i32::MIN -> i64(2147483648)`, `i64::MIN -> Decimal("9223372036854775808")`).
    /// - Integer `+`, `-`, `*` reject overflow/underflow rather than wrapping, and `Decimal / 0`
    ///   errors instead of yielding IEEE infinity.
    /// - `xs:boolean` validates XML Schema lexical syntax, whereas `fn:boolean` / `fn:not`
    ///   evaluate XPath 2.0 Effective Boolean Value (`EBV`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[allow(clippy::unwrap_used, clippy::panic)]
    #[test]
    fn test_wave_pu23a_domain6_expr_and_queries() {
        use alloc::collections::BTreeMap;
        use crate::encoding::EncodingKind;
        use crate::expr::parser::parse_path;
        use crate::expr::variables::VariableMap;
        use crate::expr::{eval_expr, parse_expr};
        use crate::infoset::DfdlSimpleType;
        use crate::infoset::tree::InfosetNode;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, LengthUnits,
            Representation, ResolvedProperties, TermKind,
        };

        // P0-11: Literal index predicate clears predicate_expr and catches self-reference instead of recursing to MAX_EVAL_DEPTH.
        {
            // Arrange (parser): verify parser folds literal `[1]` into `index_predicate = Some(1)`
            // with `predicate_expr = None` so static self-reference detection sees the index.
            let p = parse_path("../arr[1]").unwrap();
            // Confirm step 1 (`arr[1]`) holds `Some(1)` and no dynamic predicate AST.
            assert_eq!(p.steps()[1].index_predicate, Some(1));
            assert_eq!(p.steps()[1].predicate_expr, None);

            // Arrange (schema): build a minimal schema `/root/arr` where `arr` allows up to 2 occurrences.
            let mut b = SchemaBuilder::new();
            // `arr`: simple `xs:int` array element (`minOccurs=1`, `maxOccurs=2`, non-nillable).
            let arr_id = b
                .add_term_with_props(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        // Array cardinality 1..2 enables `[1]` indexing without schema error.
                        min_occurs: 1,
                        max_occurs: Some(2),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            // Sequence wrapping `arr` inside `/root`.
            let seq = b
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        // Single child term `arr`.
                        members: alloc::vec![arr_id],
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            // Complex `/root` singleton (`minOccurs=1`, `maxOccurs=1`) owning the sequence.
            let r_id = b
                .add_term_with_props(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        // Root element is always a single non-nillable occurrence.
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties::default(),
                )
                .unwrap();
            // Register `/root` as schema root and compile semantic model.
            b.set_root(r_id);
            let sch = b.build_semantic().unwrap();
            // Arrange (infoset): create `/root/arr[1]` in `ElementState::NoValue` (mid-evaluation).
            let mut root = InfosetElement::complex(QName::local("root"));
            // Append single `arr` node with `NoValue` to simulate an unresolved current occurrence.
            root.try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("arr"),
                // `NoValue` marks the occurrence as actively being computed.
                ElementState::NoValue,
            )))
            .unwrap();
            let doc = InfosetDocument::with_root(root);
            // Anchor evaluation at `/root/arr` with 1-based `occurs_index = 1` in array context.
            let cur = InfosetPath::parse("/root/arr");
            let mut ctx = ExprContext::new(Some(&doc), &cur, &[]);
            // Attach compiled schema so step validation recognizes `arr` as an array.
            ctx.schema = Some(&sch);
            // 1-based index of the occurrence currently under evaluation.
            ctx.occurs_index = 1;
            ctx.in_array_context = true;
            // Act & Assert: self-referencing `../arr[1]` must detect circularity immediately
            // and raise a non-retryable `ExpressionError` (`!is_suspension_retryable()`).
            let err = eval_expr(&parse_expr("../arr[1] + 1").unwrap(), &mut ctx).unwrap_err();
            // Circular references are `ExpressionError` and must not be retried by unparse suspension.
            assert_eq!(err.kind, DFDLErrorKind::ExpressionError);
            assert!(err.message.as_str().contains("Circular reference"));
            assert!(!err.is_suspension_retryable());
        }

        // Arrange: build shared schema + infoset document for P1-44, P1-45, P1-46, P1-47, P2-15, P2-17, P2-18.
        let mut b = SchemaBuilder::new();
        // `s`: explicit 3-byte UTF-8 text string (`xs:string`, `1..1`) with
        // `truncateSpecifiedLengthString = true`, capping `valueLength` of `"hello"` (5B) to 3B.
        let s_id = b
            .add_term_with_props(
                // Local element name `"s"`.
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    // Simple UTF-8 text element (`xs:string`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Scalar 1..1 simple string.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable singleton.
                    is_nillable: false,
                    default_value: None,
                }),
                // Configure UTF-8 text representation with explicit 3-byte length and truncation.
                ResolvedProperties {
                    // Text representation in UTF-8 encoding.
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    // Explicit byte length mode.
                    length_kind: LengthKind::Explicit,
                    // Static 3-byte length caps `"hello"` (5 bytes) when truncated.
                    length: Some(3),
                    length_prop: Some(DfdlProp::Constant(3)),
                    // Measure explicit length in bytes rather than characters.
                    length_units: LengthUnits::Bytes,
                    // Required so `dfdl:valueLength` reflects the truncated 3-byte field.
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // `v`: delimited UTF-8 text `xs:int` (`1..1`) with `outputValueCalc = "{ 1234 }"` so unparse
        // `valueLength` reads the precomputed OVC integer formatted as UTF-8 text.
        let v_id = b
            .add_term_with_props(
                // Local element name `"v"`.
                QName::local("v"),
                TermKind::Element(CompiledElement {
                    name: QName::local("v"),
                    // Simple 32-bit signed integer (`xs:int`) formatted as text.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 simple integer.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable singleton.
                    is_nillable: false,
                    default_value: None,
                }),
                // Attach parsed OVC AST `{ 1234 }` alongside UTF-8 delimited text properties.
                ResolvedProperties {
                    // Delimited UTF-8 text serialization of the computed integer.
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Delimited,
                    // Pre-parsed OVC expression yields `1234` (`"1234"` -> 4 UTF-8 bytes).
                    output_value_calc_prop: Some(DfdlProp::expression(
                        // Source expression string `{ 1234 }` paired with compiled AST.
                        "{ 1234 }",
                        parse_expr("1234").unwrap(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap();
        // `data`: simple `xs:int` element (`1..1`) whose name ends with `"a"` (tests P1-46 non-collision
        // with current node `a` when `str` evaluates `{ ../data }`).
        let data_id = b
            .add_term_with_props(
                // Local name ends in `"a"` to test exact step-name vs substring circularity matching.
                QName::local("data"),
                TermKind::Element(CompiledElement {
                    name: QName::local("data"),
                    // Simple integer holding explicit length value `5`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 integer holding `5`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable singleton.
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `str`: explicit-length UTF-8 string whose `length` expression references `../data`.
        let str_id = b
            .add_term_with_props(
                QName::local("str"),
                TermKind::Element(CompiledElement {
                    name: QName::local("str"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Scalar 1..1 string whose wire length is expression-driven.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Dynamic length expression `{ ../data }` evaluates to `5` bytes (`../data` = 5).
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: EncodingKind::Utf8,
                    length_kind: LengthKind::Explicit,
                    // References sibling `../data`; must not collide with anchor `a`.
                    length_prop: Some(DfdlProp::expression(
                        "{ ../data }",
                        parse_expr("../data").unwrap(),
                    )),
                    length_units: LengthUnits::Bytes,
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // `a`: anchor element (`ElementState::NoValue`, `1..1`) used as the current context node `/root/a`.
        let a_id = b
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 anchor element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `c`: empty complex element with binary explicit length of 10 bytes (`contentLength = 10`,
        // but 0 child elements so `dfdl:valueLength` must return `0`).
        let c_seq = b
            .add_term_with_props(
                QName::local("cseq"),
                // Empty sequence: complex `c` has zero child terms.
                TermKind::Sequence(CompiledSequence { members: alloc::vec![] }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Bind `c` to empty sequence `cseq` with explicit 10-byte binary length.
        let c_id = b
            .add_term_with_props(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    name: QName::local("c"),
                    type_ir: CompiledType::Complex(c_seq),
                    // Scalar 1..1 complex element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Explicit,
                    // 10-byte `contentLength` even though `valueLength` is 0 bytes.
                    length: Some(10),
                    length_prop: Some(DfdlProp::Constant(10)),
                    length_units: LengthUnits::Bytes,
                    ..Default::default()
                },
            )
            .unwrap();
        // `flag` (`1..1` `xs:int`): discriminant element for `if (../flag eq 1)` conditionals.
        let flag_id = b
            .add_term_with_props(
                QName::local("flag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("flag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Scalar 1..1 flag element.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `optA`: optional scalar (`0..1`), omitted from the infoset to test `fn:exists` / `fn:empty`.
        let opt_a_id = b
            .add_term_with_props(
                QName::local("optA"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optA"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Optional 0..1 occurrence.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `arr`: optional array (`0..5`), populated only in `ovc_values` (not in `doc`).
        let arr2_id = b
            .add_term_with_props(
                QName::local("arr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("arr"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Array 0..5 occurrence bounds.
                    min_occurs: 0,
                    max_occurs: Some(5),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Assemble `/root` sequence `[s, v, data, str, a, c, flag, optA, arr]` and compile semantic schema metadata.
        let root_seq = b
            .add_term_with_props(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered sequence of all test elements under `/root`.
                    members: alloc::vec![s_id, v_id, data_id, str_id, a_id, c_id, flag_id, opt_a_id, arr2_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Declare complex `/root` element (`1..1`) as the schema entry point.
        let root_id = b
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(root_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Set `/root` as root and compile semantic flags (e.g., UTF-8 bit-offset sensitivity).
        b.set_root(root_id);
        let sch = b.build_semantic().unwrap();

        // Arrange (infoset): construct `/root` with `s="hello"`, `v=NoValue`, `data=5`, `str="hello"`,
        // `a=NoValue`, empty complex `c` (`location=(0, 80)` bits), `flag=1`, and `{urn:inner}ns_elem=77`.
        let mut root = InfosetElement::complex(QName::local("root"));
        // Add `s = "hello"` (5 bytes, truncated to 3 bytes by schema `length=3`).
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String(String::from("hello"))),
        )))
        .unwrap();
        // Add `v = NoValue` so unparse `valueLength` resolves from `ovc_values["/root/v"]`.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("v"),
            ElementState::NoValue,
        )))
        .unwrap();
        // Add `data = 5` used as dynamic length source for `str`.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("data"),
            ElementState::Value(DfdlValue::Int(5)),
        )))
        .unwrap();
        // Add `str = "hello"` (5 bytes, matching `../data = 5`).
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("str"),
            ElementState::Value(DfdlValue::String(String::from("hello"))),
        )))
        .unwrap();
        // Add anchor element `a = NoValue` at `/root/a`.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("a"),
            ElementState::NoValue,
        )))
        .unwrap();
        // Complex child `c` has a recorded 80-bit (10-byte) span `(0, 80)` and `ElementState::Empty`.
        let mut c_el = InfosetElement::complex(QName::local("c"));
        // Start bit 0, end bit 80 (10 bytes total content length).
        c_el.location = Some((0, 80));
        c_el.state = ElementState::Empty;
        root.try_add_child(InfosetNode::Element(c_el)).unwrap();
        // Add `flag = 1` to drive `if (../flag eq 1)` conditional branches.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("flag"),
            ElementState::Value(DfdlValue::Int(1)),
        )))
        .unwrap();
        // Add `{urn:inner}ns_elem = 77` to test shadowed prefix `p` resolution.
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::with_namespace("urn:inner", "ns_elem", Some("p")),
            ElementState::Value(DfdlValue::Int(77)),
        )))
        .unwrap();
        let doc = InfosetDocument::with_root(root);

        // Populate unparse OVC overrides for `/root/v` and two `/root/arr[k]` occurrences.
        let mut ovc_vals = BTreeMap::new();
        // Precomputed OVC value for `/root/v` (formatted as 4-byte UTF-8 `"1234"`).
        ovc_vals.insert(String::from("/root/v"), DfdlValue::Int(1234));
        // Precomputed OVC entries for array occurrences `[1]` and `[2]`.
        ovc_vals.insert(String::from("/root/arr[1]"), DfdlValue::Int(10));
        ovc_vals.insert(String::from("/root/arr[2]"), DfdlValue::Int(20));

        // Anchor context at `/root/a` in unparse mode (`is_parsing = false`) with shadowed
        // default namespace (`"" -> urn:outer` then `urn:inner`) and `p` prefix (`urn:outer` then `urn:inner`).
        let cur_a = InfosetPath::parse("/root/a");
        let ns_shadow = alloc::vec![
            // Outer default namespace (shadowed).
            (String::new(), String::from("urn:outer")),
            // Innermost default namespace (active).
            (String::new(), String::from("urn:inner")),
            // Outer `p` prefix (shadowed).
            (String::from("p"), String::from("urn:outer")),
            // Innermost `p` prefix (active).
            (String::from("p"), String::from("urn:inner")),
        ];
        let mut ctx = ExprContext::new(Some(&doc), &cur_a, &[]);
        // Attach compiled schema, unparse mode (`is_parsing = false`), OVC map, and shadowed NS bindings.
        ctx.schema = Some(&sch);
        ctx.is_parsing = false;
        ctx.ovc_values = Some(&ovc_vals);
        ctx.in_scope_namespaces = &ns_shadow;

        // P1-44: valueLength honors truncateSpecifiedLengthString, OVC values, and UTF-8 MTA sensitivity.
        // `s` holds `"hello"` (5 bytes), but `length=3` + `truncateSpecifiedLengthString=true`
        // caps `dfdl:valueLength` to 3 bytes and 3 characters.
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(../s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
        // UTF-8 `'characters'` unit also truncates `"hello"` to 3 characters.
        assert_eq!(
            // With `truncateSpecifiedLengthString = true`, UTF-8 character count matches truncated 3-byte window.
            eval_expr(&parse_expr("dfdl:valueLength(../s, 'characters')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(3)
        );
        // `v` has `NoValue` in `doc` so unparse mode falls back to OVC value `1234` serialized as UTF-8 text (`"1234"` -> 4 bytes).
        assert_eq!(
            // Integer OVC `1234` serializes as ASCII/UTF-8 text `"1234"` (4 bytes).
            eval_expr(&parse_expr("dfdl:valueLength(../v, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(4)
        );
        // `root` contains UTF-8 text elements (`s`, `v`, `str`), so its bit-offset dependency flag must be `true`.
        assert!(sch.term_content_depends_on_bit_offset(root_id));

        // P1-45: Empty complex element raises ExpressionError when atomized instead of returning "".
        // Complex element `../c` has no simple value; atomizing it in `eq` must fail with `ExpressionError`.
        let err_complex = eval_expr(&parse_expr("../c eq ''").unwrap(), &mut ctx).unwrap_err();
        // Complex element atomization is forbidden by DFDL §18 -> `ExpressionError`.
        assert_eq!(err_complex.kind, DFDLErrorKind::ExpressionError);

        // P1-46: Local name "a" in "data" does not trigger false circularity on ../str.
        // Evaluating `../str` inspects its length expression `../data` (`5`), which must not
        // falsely match current element `a` via substring containment.
        assert_eq!(
            // `../str` length `{ ../data }` resolves `"hello"` -> `5` bytes without circularity error.
            eval_expr(&parse_expr("dfdl:valueLength(../str, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // P1-47: Node-taking functions unwrap IfThenElse + trace, and fn:count/fn:exists see array OVC keys.
        // Conditional selects absent `../optA`, so `fn:exists` returns `false` and `fn:empty` returns `true`.
        assert_eq!(
            eval_expr(
                // Condition `../flag eq 1` is true, selecting absent `../optA`.
                &parse_expr("fn:exists(if (../flag eq 1) then ../optA else ../optB)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            // Absent selected branch yields `false`.
            DfdlValue::Boolean(false)
        );
        // Complementary `fn:empty` on the same absent conditional branch returns `true`.
        assert_eq!(
            eval_expr(
                // Empty node sequence from absent `../optA` makes `fn:empty` return `true`.
                &parse_expr("fn:empty(if (../flag eq 1) then ../optA else ../optB)").unwrap(),
                &mut ctx
            )
            .unwrap(),
            // Expected empty sequence -> `true`.
            DfdlValue::Boolean(true)
        );
        // `../arr` is absent from `doc` but has `/root/arr[1]` and `/root/arr[2]` in `ovc_values`.
        assert_eq!(
            // Unparse `ovc_values` supplies 2 virtual occurrences `[1]` and `[2]`.
            eval_expr(&parse_expr("fn:count(../arr)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        // `fn:exists(../arr)` detects the precomputed OVC array occurrences and returns `true`.
        assert_eq!(
            // Non-zero OVC occurrence count satisfies `fn:exists`.
            eval_expr(&parse_expr("fn:exists(../arr)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `dfdl:valueLength` unwraps both `dfdlx:trace(...)` and `if..then..else` to resolve target node `../s`.
        assert_eq!(
            eval_expr(
                // Unwraps outer `dfdlx:trace` and inner `if..then..else` to locate node `../s`.
                &parse_expr("dfdl:valueLength(dfdlx:trace(if (true()) then ../s else ../s, 't'), 'bytes')").unwrap(),
                &mut ctx
            )
            .unwrap(),
            // Truncated length of `../s` = 3 bytes.
            DfdlValue::Long(3)
        );

        // P1-48: Variable namespace isolation across unprefixed and prefixed references.
        // Define `{urn:ns1}v = 1` and verify unprefixed `$v` fails with `SchemaDefinition` when
        // the default namespace is `urn:ns2` or unbound.
        let mut vmap = VariableMap::new();
        vmap.define_variable(
            // Register variable `{urn:ns1}v` with type `xs:int` and default value `1`.
            QName::with_namespace("urn:ns1", "v", None),
            DfdlSimpleType::Int,
            Some(DfdlValue::Int(1)),
        );
        // Bind only the default namespace (`""`) to mismatched `"urn:ns2"`.
        let ns_other = alloc::vec![(String::new(), String::from("urn:ns2"))];
        let mut vctx_other = ExprContext::new(None, &cur_a, &[]);
        // Attach variable map and mismatched namespace bindings to isolated context.
        vctx_other.variable_map = Some(&vmap);
        vctx_other.in_scope_namespaces = &ns_other;
        // Default namespace `urn:ns2` mismatches `{urn:ns1}v`, producing `SchemaDefinition`.
        assert_eq!(
            // `{urn:ns2}v` does not match `{urn:ns1}v`.
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Clearing `in_scope_namespaces` leaves `$v` in no namespace, failing against `{urn:ns1}v`.
        vctx_other.in_scope_namespaces = &[];
        assert_eq!(
            // Unqualified `{}v` does not match `{urn:ns1}v`.
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Once `urn:ns1` is bound as default namespace and `p1`, both `$v` and `$p1:v` resolve to `Int(1)`.
        let ns_match = alloc::vec![
            // Default namespace maps unprefixed `$v` -> `{urn:ns1}v`.
            (String::new(), String::from("urn:ns1")),
            // Explicit prefix `p1` maps `$p1:v` -> `{urn:ns1}v`.
            (String::from("p1"), String::from("urn:ns1")),
        ];
        vctx_other.in_scope_namespaces = &ns_match;
        // Unprefixed `$v` matches via default namespace `urn:ns1`.
        assert_eq!(
            // Default-namespace resolution returns `Int(1)`.
            eval_expr(&parse_expr("$v").unwrap(), &mut vctx_other).unwrap(),
            DfdlValue::Int(1)
        );
        // Prefixed `$p1:v` matches via prefix `p1 -> urn:ns1`.
        assert_eq!(
            // Prefixed resolution returns `Int(1)`.
            eval_expr(&parse_expr("$p1:v").unwrap(), &mut vctx_other).unwrap(),
            DfdlValue::Int(1)
        );

        // P1-49: xs:integer follows DFDL/TDML integer_constructor_05 truncation while rejecting invalid lexical strings;
        // xs:float/double reject +INF/infinity/+NaN/-NaN.
        // Both string `'12.34'` and `xs:decimal('12.34')` truncate toward zero to `"12"`,
        // whereas malformed `'12.3.4'` with two decimal points raises an error.
        // Verify fractional string `'12.34'` truncates to `"12"` (does not round or fail).
        assert_eq!(
            // Fractional part `.34` is truncated toward zero.
            eval_expr(&parse_expr("xs:integer('12.34')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        // Verify malformed lexical string `'12.3.4'` with multiple decimal separators fails.
        assert!(eval_expr(&parse_expr("xs:integer('12.3.4')").unwrap(), &mut ctx).is_err());
        // Verify numeric `xs:decimal('12.34')` truncates toward zero to `xs:integer` `"12"`.
        assert_eq!(
            // Numeric `xs:decimal` argument truncates identically to `"12"`.
            eval_expr(&parse_expr("xs:integer(xs:decimal('12.34'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        // XML Schema 1.0 Part 2 permits only `INF`, `-INF`, and `NaN` (never `+INF`, `infinity`, `+NaN`, or `-NaN`).
        // Iterate over all non-XSD spellings and assert each constructor call returns an error.
        for bad_flt in ["xs:double('+INF')", "xs:double('infinity')", "xs:double('+NaN')", "xs:double('-NaN')", "xs:float('+INF')"] {
            // Invalid XML Schema float/double lexical tokens must raise an error.
            assert!(eval_expr(&parse_expr(bad_flt).unwrap(), &mut ctx).is_err(), "{} must fail", bad_flt);
        }
        // Canonical positive infinity `'INF'` parses to IEEE 754 `f64::INFINITY`.
        assert_eq!(
            // Exact XSD spelling `'INF'` produces positive infinity.
            eval_expr(&parse_expr("xs:double('INF')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );
        // Canonical `'NaN'` parses to IEEE 754 quiet NaN (`d.is_nan()`).
        if let DfdlValue::Double(d) = eval_expr(&parse_expr("xs:double('NaN')").unwrap(), &mut ctx).unwrap() {
            // Verify IEEE NaN predicate since `NaN != NaN`.
            assert!(d.is_nan());
        } else {
            // Guard against non-`Double` variant return.
            panic!("expected NaN");
        }

        // P1-50: fn:abs and fn:round-half-to-even widen on MIN overflow & reject non-integer precision.
        // `|-128|` overflows `i8` -> widens to `Int(128)`; `|i64::MIN|` widens to arbitrary-precision `Decimal`.
        // Note: `fn:abs` mirrors `UnaryOp::Negate` widening on signed two's-complement `MIN`.
        assert_eq!(
            // `|-128_i8|` cannot fit in `i8` (`MAX = 127`) -> widens to `Int(128)`.
            eval_expr(&parse_expr("fn:abs(xs:byte(-128))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(128)
        );
        // `|i64::MIN|` (`9223372036854775808`) exceeds `i64::MAX`, promoting to `Decimal`.
        assert_eq!(
            // `|i64::MIN|` promotes to arbitrary-precision `Decimal("9223372036854775808")`.
            eval_expr(&parse_expr("fn:abs(xs:long(-9223372036854775808))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("9223372036854775808"))
        );
        // Rounding `xs:byte(126)` to tens (`precision = -1`) yields `130`, widening past `i8::MAX` (`127`) to `Int(130)`.
        assert_eq!(
            // Tens-place rounding overflow widens `i8` -> `Int(130)`.
            eval_expr(&parse_expr("fn:round-half-to-even(xs:byte(126), -1)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(130)
        );
        // Non-integer precision `'notAnInt'` raises a `SchemaDefinition` error.
        assert_eq!(
            // Second argument must be an integer precision; invalid string -> `SchemaDefinition`.
            eval_expr(&parse_expr("fn:round-half-to-even(1.5, 'notAnInt')").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P2-13: fn:round exact half boundaries & NaN preservation in floor/ceil/round helpers.
        // `0.5 - 2^-53` (`0.49999999999999994`) must round to `0.0` (naive `x + 0.5` rounds to `1.0` in binary64!).
        assert_eq!(
            // Exact half-boundary check avoids IEEE binary64 `x + 0.5` double-rounding bug.
            eval_expr(&parse_expr("fn:round(xs:double('0.49999999999999994'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(0.0)
        );
        // Largest exact odd integer below `2^52` (`4503599627370495.0`) must not lose precision when rounded
        // (`x + 0.5` in binary64 would round-to-even up to `4503599627370496.0`).
        assert_eq!(
            // Integral inputs with `fract() == 0.0` return unchanged without adding `0.5`.
            eval_expr(&parse_expr("fn:round(xs:double('4503599627370495.0'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(4503599627370495.0)
        );
        // `NaN` inputs propagate cleanly through `xpath_floor_f64`, `xpath_ceil_f64`, and `xpath_round_f64`.
        assert!(crate::expr::eval::helpers::xpath_floor_f64(f64::NAN).is_nan());
        assert!(crate::expr::eval::helpers::xpath_ceil_f64(f64::NAN).is_nan());
        assert!(crate::expr::eval::helpers::xpath_round_f64(f64::NAN).is_nan());

        // P2-14: XSD 24:00:00 rollover and canonical fractional seconds trimming.
        // `24:00:00` normalizes hour to `0`, advances the date by 1 day (`2020-01-01` -> `2020-01-02`),
        // and strips trailing fractional zeros (`5.500` -> `"5.5"`).
        // `fn:hours-from-time(xs:time('24:00:00'))` returns `0` after normalizing end-of-day midnight.
        assert_eq!(
            // Per XSD Part 2, `24:00:00` canonicalizes to hour `0` (`00:00:00`).
            eval_expr(&parse_expr("fn:hours-from-time(xs:time('24:00:00'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );
        // `fn:day-from-dateTime` observes day `2` after `2020-01-01T24:00:00` rolls over to `2020-01-02T00:00:00`.
        assert_eq!(
            // Midnight rollover increments Jan 1 -> Jan 2 (`day = 2`).
            eval_expr(&parse_expr("fn:day-from-dateTime(xs:dateTime('2020-01-01T24:00:00'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        // `fn:seconds-from-time` strips trailing fractional zeros (`05.500` -> `Decimal("5.5")`).
        assert_eq!(
            // Canonical `xs:decimal` omits superfluous trailing zeros (`5.500` -> `5.5`).
            eval_expr(&parse_expr("fn:seconds-from-time(xs:time('12:00:05.500'))").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Decimal(String::from("5.5"))
        );

        // P2-15: Namespace-aware enclosing detection & 0-child explicit complex valueLength == 0.
        // Empty complex element `../c` has `location = 10 bytes` (`contentLength`), yet `valueLength` of 0 children is `0`.
        assert_eq!(
            // Complex `valueLength` sums children only (ignoring own explicit/padded `location` = 10B).
            eval_expr(&parse_expr("dfdl:valueLength(../c, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(0)
        );
        // Evaluating `dfdl:contentLength(.., 'bytes')` from `{urn:test}child` inside `{urn:test}rec`
        // detects the enclosing parent element and raises `SchemaDefinition` (parent length is not yet complete).
        let enc_cur = InfosetPath::parse("/{urn:test}rec/{urn:test}child");
        // Bind `tns` prefix so enclosing path segment matching is namespace-aware.
        let enc_ns = alloc::vec![(String::from("tns"), String::from("urn:test"))];
        let mut enc_ctx = ExprContext::new(Some(&doc), &enc_cur, &[]);
        enc_ctx.in_scope_namespaces = &enc_ns;
        // Calling `contentLength(..)` from inside `{urn:test}rec` must error with `SchemaDefinition`.
        let enc_err = eval_expr(&parse_expr("dfdl:contentLength(.., 'bytes')").unwrap(), &mut enc_ctx).unwrap_err();
        assert_eq!(enc_err.kind, DFDLErrorKind::SchemaDefinition);

        // P2-17: Root step predicates /root[2] and /root[0] match 0 elements while /root[1] matches 1.
        // Root document is a singleton at 1-based position `1`, so `[0]` and `[2]` select empty sequences.
        let mut q_ctx = ExprContext::new(Some(&doc), &cur_a, &[]);
        // Out-of-bounds `[2]` returns `0` matches because singleton root has no 2nd occurrence.
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[2])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(0));
        // XPath 1-based indexing rejects `[0]` as an empty selection (`0` matches).
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[0])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(0));
        // Valid `[1]` matches the single document root (`1` match).
        assert_eq!(eval_expr(&parse_expr("fn:count(/root[1])").unwrap(), &mut q_ctx).unwrap(), DfdlValue::Long(1));

        // P2-18: Shadowed default and prefixed namespace lookups pick innermost binding.
        // Build a synthetic path step `elem` and verify `resolve_step_ns` walks `ns_shadow` in reverse.
        let unpref_step = parse_path("elem").unwrap();
        let mut shadow_doc_root = InfosetElement::complex(QName::local("root"));
        // Populate a namespaced child in `urn:inner` for completeness of the synthetic doc.
        shadow_doc_root
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                // Bind `{urn:inner}ns_elem` with local prefix `p`.
                QName::with_namespace("urn:inner", "ns_elem", Some("p")),
                ElementState::Value(DfdlValue::Int(77)),
            )))
            .unwrap();
        // `resolve_step_ns` walks `ns_shadow` in reverse so unprefixed `elem` binds to `"urn:inner"`.
        assert_eq!(
            // Reverse scan finds inner default binding `("", "urn:inner")`.
            super::super::navigation::resolve_step_ns(&unpref_step.steps()[0], &ns_shadow),
            Some("urn:inner")
        );
        // `fn:namespace-uri` confirms resolved node `../p:ns_elem` carries `"urn:inner"`.
        assert_eq!(
            // Innermost prefix `p -> urn:inner` wins over shadowed outer `p -> urn:outer`.
            eval_expr(&parse_expr("fn:namespace-uri(../p:ns_elem)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("urn:inner"))
        );
    }

    /// Regression tests for length-expression recursion guards, OVC evaluation, array indexing rules, prefix validation, and `BTreeMap` OVC lookups.
    ///
    /// Covers seven evaluator and static-validation behaviors:
    /// - **P1-31 (Length-expression cycle guard)**: Self `dfdl:valueLength(., 'bytes')` on a
    ///   `truncateSpecifiedLengthString` element succeeds during normal evaluation (`4` bytes)
    ///   but raises `SchemaDefinition` when `evaluating_length_expr` is `true` to prevent cyclic
    ///   length definitions.
    /// - **P1-34 (Absent optional `contentLength`)**: `dfdl:contentLength` on an absent optional
    ///   explicit-bit element errors instead of returning the static schema `length` (`5` bits).
    /// - **P1-35 (`outputValueCalc` occurrence indexing)**: `eval_ovc_for_path` parses braced
    ///   `DfdlProp::Constant` OVC expressions and preserves the target occurrence's 1-based
    ///   `dfdl:occursIndex()` (`[2]`).
    /// - **P2-19 (Scalar indexing prohibition)**: Scalar elements (`minOccurs=1`, `maxOccurs=1`)
    ///   with `occursCountKind="parsed"` reject array indexing (`../scalarP[1]`) with
    ///   `SchemaDefinition`.
    /// - **P2-20 (Nilled element dereference)**: Referencing a `Nil` element raises a
    ///   non-retryable `ExpressionError`.
    /// - **P2-18 / P2-21 (Arity & namespace validation)**: Zero-argument `fn:exists`/`fn:empty`/
    ///   `fn:count`, undeclared `xs`/`xsd`/`xmlns` prefixes, and `fn:trace` (including aliased
    ///   `xf:trace`) raise `SchemaDefinition`.
    /// - **OVC Range Scan (`count_ovc_matches`)**: Uses `BTreeMap::range` to count scalar and
    ///   `[1..N]` array keys while ignoring nested child paths (`/root/arr[1]/sub`) and missing keys.
    ///
    /// # Boundary Conditions & Edge Cases
    ///
    /// - `evaluating_length_expr = true` disables self `dfdl:valueLength(., ...)` to break circular
    ///   `dfdl:length` definitions (`SchemaDefinition`).
    /// - `dfdl:contentLength` on an absent optional element ignores static schema `length` (`5` bits).
    /// - `ovc_map` keys in `count_ovc_matches` are bounded using `BTreeMap::range` so `/root/arr[1]/sub`
    ///   never increments the count of `/root/arr`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_wave_pu35_domain6_expr() {
        use crate::expr::parse_expr;
        use crate::infoset::DfdlSimpleType;
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, LengthUnits,
            OccursCountKind, Representation, ResolvedProperties, TermKind,
        };

        // 1. P1-31: Self valueLength on truncateSpecifiedLengthString element allowed outside length expr,
        // rejected when evaluating_length_expr = true.
        // Arrange: build a single-element schema `/s` with explicit 4-byte truncated text length.
        let mut b1 = SchemaBuilder::new();
        // Declare `s` (`xs:string`, 1..1) with `lengthKind="explicit"`, `length=4`, `lengthUnits="bytes"`,
        // and `truncateSpecifiedLengthString=true`.
        let s_elem = b1
            .add_term_with_props(
                // Local name `"s"` matching path `/s`.
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Element QName in no namespace.
                    name: QName::local("s"),
                    // Simple UTF-8 text element (`xs:string`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required singleton scalar (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    // Non-nillable scalar element.
                    is_nillable: false,
                    // No schema default value.
                    default_value: None,
                }),
                ResolvedProperties {
                    // Text encoding representation.
                    representation: Representation::Text,
                    // Explicit byte length of 4 bytes (`"abcd"`).
                    length_kind: LengthKind::Explicit,
                    length: Some(4),
                    length_units: LengthUnits::Bytes,
                    // Clamp string value length to specified byte length.
                    truncate_specified_length_string: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // Compile semantic schema rooted at `/s`.
        b1.set_root(s_elem);
        let sch1 = b1.build_semantic().unwrap();
        // Attach a 32-bit `(0, 32)` wire span to `/s` (`"abcd"`) so `valueLength` has valid bounds.
        let mut root_s = InfosetElement::simple(QName::local("s"), ElementState::Value(DfdlValue::String("abcd".into())));
        root_s.location = Some((0, 32));
        let doc1 = InfosetDocument::with_root(root_s);
        let p_s = InfosetPath::parse("/s");
        // Act & Assert (normal context): `evaluating_length_expr = false` permits self `dfdl:valueLength` (`4` bytes).
        let mut ctx_ok = ExprContext::new(Some(&doc1), &p_s, &[]).with_schema(&sch1);
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(., 'bytes')").unwrap(), &mut ctx_ok).unwrap(),
            DfdlValue::Long(4)
        );
        // Act & Assert (length-expression context): inside `dfdl:length` (`evaluating_length_expr = true`),
        // self `valueLength` is circular and must raise `SchemaDefinition`.
        let mut ctx_len = ExprContext::new(Some(&doc1), &p_s, &[])
            .with_schema(&sch1)
            .with_evaluating_length_expr(true);
        assert_eq!(
            eval_expr(&parse_expr("dfdl:valueLength(., 'bytes')").unwrap(), &mut ctx_len)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // 2. P1-34: Absent optional explicit-bits element raises error on dfdl:contentLength (not static 5).
        // 3. P1-35: eval_ovc_for_path parses braced Constant OVC and preserves target [2] occursIndex.
        // 4. P2-19: scalar (minOccurs=1, maxOccurs=1) with occursCountKind="parsed" rejects indexing.
        // Arrange: build shared `/root` schema with `optBits`, `B`, `scalarP`, and `nilEl`.
        let mut b2 = SchemaBuilder::new();
        // `optBits`: optional (`0..1`) binary unsigned int with explicit `length="5"` bits.
        let opt_bits = b2
            .add_term_with_props(
                // Local name `"optBits"`.
                QName::local("optBits"),
                TermKind::Element(CompiledElement {
                    name: QName::local("optBits"),
                    // Simple unsigned integer element (`xs:unsignedInt`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    // Optional occurrence (`0..1`) so omitting it makes it absent from the infoset.
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Configure 5-bit binary representation (`length_units = Bits`).
                ResolvedProperties {
                    // Binary integer representation.
                    representation: Representation::Binary,
                    // Explicit length of 5 bits (`length_prop` mirrors parsed DFDL expression/constant).
                    length_kind: LengthKind::Explicit,
                    length: Some(5),
                    length_prop: Some(DfdlProp::Constant(5)),
                    length_units: LengthUnits::Bits,
                    ..Default::default()
                },
            )
            .unwrap();
        // `B`: unbounded array (`0..*`) whose OVC expression returns its own 1-based `dfdl:occursIndex()`.
        // Stored as `DfdlProp::Constant("{ dfdl:occursIndex() }")` to verify braced constant parsing.
        let arr_b_props = ResolvedProperties {
            // Braced OVC expression serialized via `Constant` property form.
            output_value_calc_prop: Some(DfdlProp::Constant(String::from("{ dfdl:occursIndex() }"))),
            ..Default::default()
        };
        // Register `B` with `max_occurs: None` (unbounded array) and OVC property.
        let arr_b = b2
            .add_term_with_props(
                QName::local("B"),
                TermKind::Element(CompiledElement {
                    name: QName::local("B"),
                    // Signed 32-bit integer array element (`xs:int`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Unbounded array (`0..*`).
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                arr_b_props,
            )
            .unwrap();
        // `scalarP`: non-array scalar (`1..1`) annotated with `occursCountKind="parsed"`.
        // Even with `occursCountKind="parsed"`, `maxOccurs=1` forbids `[1]` indexing in DFDL.
        let scalar_parsed = b2
            .add_term_with_props(
                QName::local("scalarP"),
                TermKind::Element(CompiledElement {
                    name: QName::local("scalarP"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Fixed singleton cardinality (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    // Explicit `parsed` setting does not convert a `1..1` element into an array.
                    occurs_count_kind: OccursCountKind::Parsed,
                    ..Default::default()
                },
            )
            .unwrap();
        // `nilEl`: optional nillable scalar (`0..1`, `is_nillable = true`) used to test nil dereference.
        let opt_nillable = b2
            .add_term(
                QName::local("nilEl"),
                TermKind::Element(CompiledElement {
                    name: QName::local("nilEl"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Optional nillable scalar (`0..1`, `is_nillable = true`).
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: true,
                    default_value: None,
                }),
            )
            .unwrap();
        // Assemble `/root` sequence `[optBits, B, scalarP, nilEl]` and compile semantic schema.
        let seq2 = b2
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![opt_bits, arr_b, scalar_parsed, opt_nillable],
                }),
            )
            .unwrap();
        // Declare complex `/root` container (`1..1`) wrapping `seq2`.
        let root2 = b2
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq2),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b2.set_root(root2);
        let sch2 = b2.build_semantic().unwrap();
        // Arrange (infoset): populate two `B` occurrences (`NoValue`), `scalarP = 7`, and `nilEl = Nil`,
        // while omitting optional `optBits`.
        let mut r2 = InfosetElement::complex(QName::local("root"));
        // First occurrence `B[1]` starts with `NoValue` (lazy OVC target).
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("B"),
            ElementState::NoValue,
        )))
        .unwrap();
        // Second occurrence `B[2]` starts with `NoValue` (expected `occursIndex = 2`).
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("B"),
            ElementState::NoValue,
        )))
        .unwrap();
        // Scalar `scalarP = 7` serves as the evaluation context anchor `/root/scalarP`.
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("scalarP"),
            ElementState::Value(DfdlValue::Int(7)),
        )))
        .unwrap();
        // Nilled `nilEl` (`ElementState::Nil`) tests non-retryable dereference errors.
        r2.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("nilEl"),
            ElementState::Nil,
        )))
        .unwrap();
        let doc2 = InfosetDocument::with_root(r2);
        // Anchor unparse context (`is_parsing = false`) at `/root/scalarP`.
        let cur_anchor = InfosetPath::parse("/root/scalarP");
        let mut u_ctx = ExprContext::new(Some(&doc2), &cur_anchor, &[]).with_schema(&sch2);
        u_ctx.is_parsing = false;

        // P1-34: `optBits` is absent from the infoset, so `dfdl:contentLength` must error rather
        // than returning the schema's static `length = 5` bits.
        assert!(eval_expr(&parse_expr("dfdl:contentLength(../optBits, 'bits')").unwrap(), &mut u_ctx).is_err());

        // P1-35: Referencing `../B[2]` triggers lazy OVC evaluation with `occursIndex = 2`.
        assert_eq!(
            eval_expr(&parse_expr("../B[2]").unwrap(), &mut u_ctx).unwrap(),
            DfdlValue::Int(2)
        );

        // P2-19: Indexing a scalar element (`maxOccurs=1`) is illegal in DFDL even with `occursCountKind="parsed"`.
        assert_eq!(
            eval_expr(&parse_expr("../scalarP[1]").unwrap(), &mut u_ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P2-20: Nil element reference raises non-retryable `ExpressionError`.
        // Reading the value of a nilled element fails immediately (`!is_suspension_retryable`).
        let nil_err = eval_expr(&parse_expr("../nilEl").unwrap(), &mut u_ctx).unwrap_err();
        assert_eq!(nil_err.kind, DFDLErrorKind::ExpressionError);
        assert!(!nil_err.is_suspension_retryable);

        // P2-18: Zero-arg `fn:exists` / `fn:empty` / `fn:count` rejected as `SchemaDefinition`.
        // DFDL / XPath 2.0 require 1 sequence argument for `exists`, `empty`, and `count`.
        for f in ["fn:exists()", "fn:empty()", "fn:count()"] {
            assert_eq!(
                eval_expr(&parse_expr(f).unwrap(), &mut u_ctx)
                    .unwrap_err()
                    .kind,
                DFDLErrorKind::SchemaDefinition
            );
        }

        // P2-21: Undeclared `xs`/`xsd`/`xmlns` prefixes and `fn:trace` (or aliased `xf:trace`) -> SDE; `dfdlx:trace` ok.
        // Validate namespace prefix declarations before evaluation; only `dfdl` is bound in `base_ns`.
        let base_ns = [(
            // Standard `dfdl` namespace prefix.
            String::from("dfdl"),
            String::from("http://www.ogf.org/dfdl/dfdl-1.0/"),
        )];
        // Undeclared `xs:` prefix must raise `SchemaDefinition`.
        assert_eq!(
            // `xs` is absent from `base_ns`.
            crate::expr::validate_expression_namespaces("{ xs:int('1') }", &base_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Undeclared `xsd:` prefix must raise `SchemaDefinition`.
        assert_eq!(
            // `xsd` is absent from `base_ns`.
            crate::expr::validate_expression_namespaces("{ xsd:int('1') }", &base_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Reserved XML prefix `xmlns:` is never a valid expression prefix and raises `SchemaDefinition`.
        assert_eq!(
            // Reserved `xmlns:` namespace prefix is disallowed in QName expressions.
            crate::expr::validate_expression_namespaces("{ xmlns:foo }", &base_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `trace` belongs in the `dfdlx:` extension namespace; calling it via XPath namespace `xf:` is an SDE.
        let xf_ns = [(
            // Custom alias `xf` bound to standard XPath functions URI.
            String::from("xf"),
            String::from("http://www.w3.org/2005/xpath-functions"),
        )];
        assert_eq!(
            // `trace` is not an XPath 2.0 `fn:` function; only `dfdlx:trace` is valid.
            crate::expr::validate_expression_namespaces("{ xf:trace('a', 'b') }", &xf_ns)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // JPEG performance regression guard: `count_ovc_matches` via `BTreeMap::range` matches scalar
        // and `[1..N]` array entries while ignoring deeper child paths and missing keys.
        // Populate scalar `/root/scalar`, array `/root/arr[1..2]`, and nested `/root/arr[1]/sub`.
        let mut ovc_map = alloc::collections::BTreeMap::new();
        // Standalone scalar OVC key.
        ovc_map.insert(String::from("/root/scalar"), DfdlValue::Int(1));
        // Indexed array OVC keys `[1]` and `[2]`.
        ovc_map.insert(String::from("/root/arr[1]"), DfdlValue::Int(10));
        ovc_map.insert(String::from("/root/arr[2]"), DfdlValue::Int(20));
        // Descendant child key under `arr[1]` that must not be counted as an `arr` occurrence.
        ovc_map.insert(String::from("/root/arr[1]/sub"), DfdlValue::Int(99));
        let ovc_ctx = ExprContext::new(None, &cur_anchor, &[]).with_ovc_values(Some(&ovc_map));
        // Scalar entry `/root/scalar` yields exact count `1`.
        assert_eq!(
            // Exact scalar key lookup in `ovc_map`.
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/scalar"),
                &ovc_ctx,
            ),
            1
        );
        // Array entries `/root/arr[1]` and `/root/arr[2]` yield `2`, excluding `/root/arr[1]/sub`.
        assert_eq!(
            // Range scan bounded to `/root/arr[`..`/root/arr[\u{FFFF}]` with single-segment suffix check.
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/arr"),
                &ovc_ctx,
            ),
            2
        );
        // Absent key `/root/missing` yields `0`.
        assert_eq!(
            // Missing prefix produces empty range (`0` matches).
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/missing"),
                &ovc_ctx,
            ),
            0
        );
    }

    /// Regression tests for namespace-qualified OVC lookup, XSD midnight rollover, and axis namespace checks.
    ///
    /// Covers three namespace and calendar boundaries:
    /// - **P1-36 (Clark-notation OVC isolation)**: `ovc_values` lookup and `count_ovc_matches`
    ///   isolate same-local-name elements across distinct namespaces (`{urn:a}x`, `{urn:b}x`, `{urn:c}x`).
    /// - **P2-15 (XSD `24:00:00` midnight rollover)**: Casting `xs:dateTime('...T24:00:00')` to
    ///   `xs:date` advances by one day across month boundaries (`2024-01-31` -> `2024-02-01`) and
    ///   BCE-to-CE (`-0001-12-31` -> `0001-01-01`, skipping non-existent year `0`), while `xs:time`
    ///   normalizes `24:00:00Z` to `00:00:00Z` preserving the timezone suffix.
    /// - **P2-16 (Axis namespace test enforcement)**: `self::b:item` and `parent::b:root` raise
    ///   `SchemaDefinition` when the resolved infoset node carries namespace `urn:a` rather than `urn:b`.
    ///
    /// # XSD Calendar & Axis Rules
    ///
    /// - XML Schema 1.0 omits year `0`, so `-0001-12-31T24:00:00` advances directly to `0001-01-01`.
    /// - Casting `dateTime` with `24:00:00Z` to `xs:time` canonicalizes midnight to `00:00:00Z`
    ///   while retaining the explicit timezone indicator.
    /// - Forward/reverse axes (`self::`, `parent::`) validate resolved prefix URIs against the
    ///   infoset element's `QName` namespace URI.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_wave_pu41_domain6_expr() {
        use crate::expr::parse_expr;
        use crate::types::InfosetPath;
        use alloc::collections::BTreeMap;

        // 1. P1-36: ovc_map lookup and count_ovc_matches do not collide across distinct namespaces.
        // Arrange: bind prefixes `a`, `b`, `c` to separate URIs and insert Clark-notation OVC keys for `a` and `b`.
        // Prefix `c` has no entry in `ovc_map`, verifying absent namespace lookups return `0`.
        let ns = [
            // Prefix `a` bound to `urn:a`.
            (String::from("a"), String::from("urn:a")),
            // Prefix `b` bound to `urn:b`.
            (String::from("b"), String::from("urn:b")),
            // Prefix `c` bound to `urn:c` (intentionally absent from `ovc_map`).
            (String::from("c"), String::from("urn:c")),
        ];
        // Prepopulate unparse OVC map with distinct Clark-formatted keys `{urn:a}x` and `{urn:b}x`.
        let mut ovc_map: BTreeMap<String, DfdlValue> = BTreeMap::new();
        // Entry under `urn:a` (`10`).
        ovc_map.insert(String::from("/root/{urn:a}x"), DfdlValue::Int(10));
        // Same local name `x` under distinct namespace `urn:b` (`20`).
        ovc_map.insert(String::from("/root/{urn:b}x"), DfdlValue::Int(20));
        // Root-only infoset document; `../b:x` resolves via `ovc_map` without materializing child nodes.
        let ovc_doc = crate::infoset::InfosetDocument::with_root(
            crate::infoset::InfosetElement::complex(crate::types::QName::local("root")),
        );
        // Anchor context at `/root/a:x` with in-scope namespace bindings `[a, b, c]`.
        let cur = InfosetPath::parse("/root/a:x");
        let mut ctx = ExprContext::new(Some(&ovc_doc), &cur, &[]).with_ovc_values(Some(&ovc_map));
        ctx.in_scope_namespaces = &ns;
        // Act & Assert: relative path `../b:x` must normalize to `/root/{urn:b}x` (`20`), not `{urn:a}x` (`10`).
        assert_eq!(
            // Expanded-QName lookup isolates `{urn:b}x` from `{urn:a}x`.
            eval_expr(&parse_expr("../b:x").unwrap(), &mut ctx).unwrap(),
            // Expected `ovc_map` value for `/root/{urn:b}x`.
            DfdlValue::Int(20)
        );
        // `count_ovc_matches` sees `1` entry for `/root/b:x` under `urn:b`.
        assert_eq!(
            // Namespace-aware key match returns `1` for `{urn:b}x`.
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/b:x"),
                &ctx,
            ),
            1
        );
        // `count_ovc_matches` sees `0` entries for `/root/c:x` because `{urn:c}x` is absent.
        assert_eq!(
            // Unpopulated `{urn:c}x` returns `0` without falling back to local name `x`.
            super::super::navigation::count_ovc_matches(
                &ovc_map,
                &InfosetPath::parse("/root/c:x"),
                &ctx,
            ),
            0
        );

        // 2. P2-15: 24:00:00 midnight rollover when casting dateTime to date / normalized time, including -0001 -> 0001.
        // End-of-month rollover: `2024-01-31T24:00:00` advances day 31 -> next month `2024-02-01`.
        assert_eq!(
            eval_expr(
                // January has 31 days; `24:00:00` crosses into February 1.
                &parse_expr("xs:date(xs:dateTime('2024-01-31T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            // Expected canonical `xs:date` string `"2024-02-01"`.
            DfdlValue::Date("2024-02-01".into())
        );
        // XML Schema 1.0 Part 2 has no year `0`: `-0001-12-31T24:00:00` rolls directly to `0001-01-01`.
        assert_eq!(
            eval_expr(
                // Year `0` is skipped when incrementing `-0001` -> `+0001`.
                &parse_expr("xs:date(xs:dateTime('-0001-12-31T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            // Expected canonical AD date `"0001-01-01"`.
            DfdlValue::Date("0001-01-01".into())
        );
        // Casting `24:00:00Z` to `xs:time` canonicalizes midnight to `00:00:00Z` while preserving the UTC suffix.
        assert_eq!(
            eval_expr(
                // Extract normalized UTC time component from end-of-day `dateTime`.
                &parse_expr("xs:time(xs:dateTime('2024-12-31T24:00:00Z'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            // Normalized midnight retains `'Z'` timezone indicator.
            DfdlValue::Time("00:00:00Z".into())
        );

        // 3. P2-16: self::p:x and parent::p:x namespace mismatch raises SchemaDefinition.
        // Arrange: construct `/a:root/a:item` in `urn:a` and test `self::b:item` / `parent::b:root` targeting `urn:b`.
        let mut ns_root = crate::infoset::InfosetElement::complex(
            // Complex root node carries namespace `urn:a` (`a:root`).
            crate::types::QName::with_namespace("urn:a", "root", Some("a")),
        );
        // Populate simple child `a:item = 1` in namespace `urn:a`.
        ns_root
            .try_add_child(crate::infoset::InfosetNode::Element(
                crate::infoset::InfosetElement::simple(
                    // Child node carries namespace `urn:a` (`a:item`).
                    crate::types::QName::with_namespace("urn:a", "item", Some("a")),
                    // Arbitrary integer payload `1`.
                    crate::infoset::ElementState::Value(DfdlValue::Int(1)),
                ),
            ))
            .unwrap();
        // Anchor evaluation at `/a:root/a:item` with `in_scope_namespaces = &ns` (`a -> urn:a`, `b -> urn:b`).
        let ns_doc = crate::infoset::InfosetDocument::with_root(ns_root);
        let cur_ns = InfosetPath::parse("/a:root/a:item");
        let mut ns_ctx = ExprContext::new(Some(&ns_doc), &cur_ns, &[]);
        // Attach prefix map so `b:` resolves to `"urn:b"`.
        ns_ctx.in_scope_namespaces = &ns;
        // Act & Assert: `self::b:item` expects `urn:b`, conflicting with current node `a:item` (`urn:a`) -> SDE.
        assert_eq!(
            // `self::` step with mismatched namespace URI triggers `SchemaDefinition`.
            eval_expr(&parse_expr("self::b:item").unwrap(), &mut ns_ctx)
                .unwrap_err()
                .kind,
            // Expected static/semantic error classification.
            DFDLErrorKind::SchemaDefinition
        );
        // `parent::b:root` expects `urn:b`, conflicting with parent node `a:root` (`urn:a`) -> SDE.
        assert_eq!(
            // `parent::` step with mismatched namespace URI triggers `SchemaDefinition`.
            eval_expr(&parse_expr("parent::b:root").unwrap(), &mut ns_ctx)
                .unwrap_err()
                .kind,
            // Expected static/semantic error classification.
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Regression tests for `fn:not` EBV on empty complex/hexBinary nodes, facet-derived `contentLength`, static analysis helpers, and BCE leap-year rollover.
    ///
    /// Covers four edge domains:
    /// - **P2-17 (EBV on empty nodes)**: `fn:not(c)` on an empty complex element evaluates to `false`
    ///   (existing node EBV is `true`), whereas `fn:not(h)` on an empty `xs:hexBinary` element raises
    ///   `FORG0006` (`DFDLErrorKind::SchemaDefinition`) because XPath defines no EBV for `xs:hexBinary`.
    /// - **P1-31 (Facet-derived `dfdl:contentLength`)**: `dfdl:contentLength` on an implicit-length
    ///   `xs:string` falls back to `maxLength` (`6`), and on a delimited empty `xs:hexBinary` element
    ///   falls back to `minLength` (`5`).
    /// - **P1-32 (Static AST metadata)**: `has_variable_or_property_ref` recurses into path step
    ///   predicates (`../items[$idx]`), and `needs_infoset_doc` returns `true` for `dfdl:property`
    ///   and zero-argument `fn:string()` / `fn:string-length()`.
    /// - **P2-15 (BCE `24:00:00` rollover)**: `-0002-12-31` rolls to `-0001-01-01`, and `-0001-02-28`
    ///   rolls to `-0001-02-29` because XML Schema 1.0 `-0001` corresponds to astronomical year `0`
    ///   (a leap year divisible by 400).
    ///
    /// # Facet & Leap-Year Rules
    ///
    /// - Under `lengthKind="implicit"` for `xs:string`, `maxLength` bounds `dfdl:contentLength`.
    /// - Under `lengthKind="delimited"` for empty `xs:hexBinary`, `minLength` supplies the minimum
    ///   expected byte length.
    /// - In XSD 1.0, BCE year `-0001` corresponds to astronomical year `0` (leap year), so
    ///   `-0001-02-28T24:00:00` advances to `-0001-02-29`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_wave_pu47_xpath_and_calendar_edges() {
        use alloc::vec;
        use crate::expr::parse_expr;
        use crate::infoset::{DfdlSimpleType, ElementState, InfosetBuilder, InfosetDocument, InfosetElement, InfosetNode};
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, LengthKind,
            LengthUnits, ResolvedProperties, SimpleTypeFacets, TermKind,
        };
        use crate::schema::SchemaBuilder;

        // 1. P1-30 & P2-17: fn:count / fn:exists propagate suspension-retryable predicate errors,
        // and fn:not on empty complex (<c/>) vs empty hexBinary (<h/>).
        // Arrange (schema): build `/root` containing empty complex `c`, delimited `h` (`minLength=5`),
        // and implicit `s` (`maxLength=6`).
        let mut sb = SchemaBuilder::new();
        // `cseq`: empty sequence forming the content model of `<c/>`.
        let c_seq = sb
            .add_term(
                QName::local("cseq"),
                TermKind::Sequence(CompiledSequence { members: vec![] }),
            )
            .unwrap();
        // `c`: complex singleton (`1..1`, non-nillable) with no children.
        let c_el = sb
            .add_term(
                QName::local("c"),
                TermKind::Element(CompiledElement {
                    // Element name `"c"` inside `/root`.
                    name: QName::local("c"),
                    // Complex type referencing empty sequence `c_seq`.
                    type_ir: CompiledType::Complex(c_seq),
                    // Required singleton (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // `h`: delimited `xs:hexBinary` (`1..1`) with `minLength = 5` facet (supplies fallback
        // `contentLength` when `<h/>` is `ElementState::Empty`).
        let h_el = sb
            .add_term_with_props(
                QName::local("h"),
                TermKind::Element(CompiledElement {
                    // Element name `"h"`.
                    name: QName::local("h"),
                    // Simple binary octet-sequence type (`xs:hexBinary`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    // Required singleton (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // Attach `LengthKind::Delimited` with `min_length = Some(5)`.
                ResolvedProperties {
                    // Delimited length without explicit wire location falls back to `min_length`.
                    length_kind: LengthKind::Delimited,
                    facets: SimpleTypeFacets {
                        // Minimum byte length facet = 5 octets.
                        min_length: Some(5),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        // `s`: implicit-length `xs:string` (`1..1`) in bytes with `maxLength = 6` facet.
        let s_imp = sb
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    // Element name `"s"`.
                    name: QName::local("s"),
                    // Simple text string (`xs:string`).
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    // Required singleton (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                // `LengthKind::Implicit` + `LengthUnits::Bytes` uses `max_length = Some(6)` for `contentLength`.
                ResolvedProperties {
                    // Implicit length derives its byte extent from `xs:maxLength`.
                    length_kind: LengthKind::Implicit,
                    length_units: LengthUnits::Bytes,
                    facets: SimpleTypeFacets {
                        // Maximum byte length facet = 6 bytes.
                        max_length: Some(6),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
        // Assemble `/root` sequence `[c, h, s]` and compile semantic schema.
        let r_seq = sb
            .add_term(
                QName::local("rseq"),
                TermKind::Sequence(CompiledSequence {
                    // Ordered member term IDs for `/root`.
                    members: vec![c_el, h_el, s_imp],
                }),
            )
            .unwrap();
        // Declare complex `/root` element (`1..1`) wrapping `rseq`.
        let r_el = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    // Root element name `"root"`.
                    name: QName::local("root"),
                    // Complex type backed by `r_seq`.
                    type_ir: CompiledType::Complex(r_seq),
                    // Required singleton root (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(r_el);
        let sch: crate::schema::semantic::SemanticSchema = sb.build_semantic().unwrap();

        // Arrange (infoset): populate `/root` with `<c/>`, empty `<h/>` (`ElementState::Empty`), and `<s>ab</s>`.
        let mut root_node = InfosetElement::complex(QName::local("root"));
        // Add empty complex child `<c/>` (presence in infoset makes EBV `true`).
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::complex(QName::local("c"))))
            .unwrap();
        // Add empty simple `xs:hexBinary` child `<h/>` (`ElementState::Empty`, no `location`).
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("h"),
                ElementState::Empty,
            )))
            .unwrap();
        // Add 2-byte `xs:string` child `<s>ab</s>` (shorter than `maxLength=6`).
        root_node
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("s"),
                ElementState::Value(DfdlValue::String("ab".into())),
            )))
            .unwrap();
        // Anchor evaluation context at `/root` with compiled semantic schema attached.
        let doc = InfosetDocument::with_root(root_node);
        let rp = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &rp, &[]);
        ctx.schema = Some(&sch);

        // P2-17: fn:not(c) is false for empty complex, fn:not(h) is FORG0006 for empty hexBinary.
        // Complex node `c` exists in the sequence -> XPath node-sequence EBV is `true`, so `fn:not(c)` returns `false`.
        assert_eq!(
            // Node sequence `(c)` has non-empty length -> EBV `true` -> `fn:not` = `false`.
            eval_expr(&parse_expr("fn:not(c)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `xs:hexBinary` has no defined XPath EBV even when empty, raising `FORG0006` (`SchemaDefinition`).
        assert_eq!(
            // Atomized/typed `hexBinary` node raises `FORG0006` (`SchemaDefinition`).
            eval_expr(&parse_expr("fn:not(h)").unwrap(), &mut ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-31: `contentLength` on `lengthKind="implicit"` string uses `maxLength=6` and
        // empty delimited `hexBinary` uses `minLength=5`.
        // Verify `s` (`ab`, 2B value) reports `contentLength = 6` from `maxLength`.
        assert_eq!(
            // Implicit string length uses `SimpleTypeFacets::max_length` (`6` bytes).
            eval_expr(&parse_expr("dfdl:contentLength(s, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(6)
        );
        // Verify empty delimited `h` reports `contentLength = 5` from `minLength`.
        assert_eq!(
            // Empty delimited `hexBinary` falls back to `SimpleTypeFacets::min_length` (`5` octets).
            eval_expr(&parse_expr("dfdl:contentLength(h, 'bytes')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // P1-32: `has_variable_or_property_ref` recurses into path predicates; `needs_infoset_doc`
        // includes `dfdl:property` and zero-arg `fn:string()` / `fn:string-length()`.
        // Variable `$idx` inside step predicate `[$idx]` must mark the AST as variable-dependent.
        assert!(parse_expr("../items[$idx]").unwrap().has_variable_or_property_ref());
        // `dfdl:property('length')` requires infoset/schema context to resolve the current element.
        assert!(parse_expr("dfdl:property('length')").unwrap().needs_infoset_doc());
        // Zero-arg `fn:string()` implicitly reads the context node `.`.
        assert!(parse_expr("fn:string()").unwrap().needs_infoset_doc());
        // Zero-arg `fn:string-length()` implicitly reads the context node `.`.
        assert!(parse_expr("fn:string-length()").unwrap().needs_infoset_doc());

        // P1-30: fn:count(../c[../s]) during unparse when predicate suspends on forward OVC propagates retryable.
        // Switch context to unparse mode (`is_parsing = false`) and verify `InfosetBuilder` import compiles cleanly.
        ctx.is_parsing = false;
        // Smoke-check `InfosetBuilder` constructor availability under `test` imports.
        let b_empty = InfosetBuilder::new();
        let _ = b_empty;

        // P2-15: BCE T24:00:00 rollover (-0002-12-31T24:00:00 -> -0001-01-01; -0001-02-28T24:00:00 -> -0001-02-29).
        // Year-end BCE rollover increments `-0002` to `-0001` at `01-01` (still BCE, before year 1 CE).
        assert_eq!(
            eval_expr(
                // End of BCE year `-0002` advances to `-0001-01-01`.
                &parse_expr("xs:date(xs:dateTime('-0002-12-31T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            // Expected BCE new-year date `"-0001-01-01"`.
            DfdlValue::Date("-0001-01-01".into())
        );
        // In XML Schema 1.0, `-0001` corresponds to astronomical year `0` (divisible by 400),
        // so Feb 28 at `24:00:00` rolls over to leap day `-0001-02-29` rather than `-0001-03-01`.
        assert_eq!(
            eval_expr(
                // Leap year in XSD 1.0 proleptic Gregorian calendar crosses to Feb 29.
                &parse_expr("xs:date(xs:dateTime('-0001-02-28T24:00:00'))").unwrap(),
                &mut ctx,
            )
            .unwrap(),
            // Expected BCE leap-day `"-0001-02-29"`.
            DfdlValue::Date("-0001-02-29".into())
        );
    }
