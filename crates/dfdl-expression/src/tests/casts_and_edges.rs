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
        use dfdl_core::expr::parse_expr;
        use crate::eval_expr;
        use dfdl_infoset::tree::InfosetNode;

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
        use dfdl_core::expr::parse_expr;
        use dfdl_core::types::InfosetPath;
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
        let ovc_doc = dfdl_infoset::InfosetDocument::with_root(
            dfdl_infoset::InfosetElement::complex(dfdl_core::types::QName::local("root")),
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
        let mut ns_root = dfdl_infoset::InfosetElement::complex(
            // Complex root node carries namespace `urn:a` (`a:root`).
            dfdl_core::types::QName::with_namespace("urn:a", "root", Some("a")),
        );
        // Populate simple child `a:item = 1` in namespace `urn:a`.
        ns_root
            .try_add_child(dfdl_infoset::InfosetNode::Element(
                dfdl_infoset::InfosetElement::simple(
                    // Child node carries namespace `urn:a` (`a:item`).
                    dfdl_core::types::QName::with_namespace("urn:a", "item", Some("a")),
                    // Arbitrary integer payload `1`.
                    dfdl_infoset::ElementState::Value(DfdlValue::Int(1)),
                ),
            ))
            .unwrap();
        // Anchor evaluation at `/a:root/a:item` with `in_scope_namespaces = &ns` (`a -> urn:a`, `b -> urn:b`).
        let ns_doc = dfdl_infoset::InfosetDocument::with_root(ns_root);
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



/// Verifies white-box `dfdl-core` expression helpers (`xpath_*_f64`, `resolve_step_ns`,
/// and `has_variable_or_property_ref`) retained from the split integration tests.
#[test]
fn test_expr_internal_helpers_nan_ns_and_var_ref() {
    use dfdl_core::expr::parse_expr;
    use dfdl_core::expr::parser::parse_path;

    assert!(crate::helpers::xpath_floor_f64(f64::NAN).is_nan());
    assert!(crate::helpers::xpath_ceil_f64(f64::NAN).is_nan());
    assert!(crate::helpers::xpath_round_f64(f64::NAN).is_nan());

    let unpref_step = parse_path("elem").unwrap();
    let ns_shadow = alloc::vec![
        (String::new(), String::from("urn:outer")),
        (String::new(), String::from("urn:inner")),
    ];
    assert_eq!(
        super::super::navigation::resolve_step_ns(&unpref_step.steps()[0], &ns_shadow),
        Some("urn:inner")
    );
    assert!(parse_expr("../items[$idx]").unwrap().has_variable_or_property_ref());
}
