//! Extended unit tests for DFDL 1.0 and XPath 2.0 expression evaluation edge cases.
//!
//! # Architecture Role
//!
//! Complements the core expression-evaluation unit tests (`functions`, `casts_and_edges`, and
//! `paths`) by exercising corner cases across the four primary evaluation entry points:
//! - `eval_expr` for full AST evaluation including binary logical operators, path predicates,
//!   variables, and nested function calls.
//! - `eval_fn_call` for direct function-dispatcher coverage across XPath 2.0 math/string/boolean
//!   functions, XML Schema constructors, DFDL functions, and TDML compatibility UDFs.
//! - `eval_prop_str_with_ctx` for dynamic DFDL property-string interpolation and `{{` literal
//!   brace escaping.
//! - `ExprContext::find_element` for absolute and relative infoset navigation.
//!
//! # Key Invariants Verified
//!
//! - **XPath 2.0 rounding and IEEE 754 special values**: `fn:ceiling`, `fn:floor`, and `fn:round`
//!   preserve signed `-0.0`, `+INF`, and `-INF`, avoid `i64` saturation for finite floats with
//!   magnitude `>= 2^52` (such as `1e20`), apply XPath 2.0 round-half-towards-`+INF` tie-breaking
//!   in `fn:round` (so `-1.5 -> -1.0` and `-2.5 -> -2.0`), and reject `NaN` with an evaluation
//!   error.
//! - **Strict XSD lexical casting and Effective Boolean Value (EBV)**: `xs:double` and `xs:float`
//!   reject lowercase `"nan"`, `"inf"`, and `"-inf"` lexical forms per XML Schema 1.0 Part 2;
//!   `xs:nonNegativeInteger` rejects fractional strings (`"12.5"`) as value errors rather than
//!   implementation limits; logical `and`/`or` coerce scalar numbers and strings via XPath 2.0 EBV
//!   while rejecting `xs:hexBinary` and `xs:date` regardless of operand position.
//! - **DFDL `valueLength` and circular-dependency guards**: `dfdl:valueLength` computes bit, byte,
//!   and character lengths across scalar values, `LengthKind::Prefixed` complex trees (including
//!   initiators/terminators and prefix length descriptors), `enclosing_lengths` overrides, implicit
//!   binary booleans (32 bits), `textBooleanTrueRep`, `UTF-16BE` text integers, `Packed` decimal
//!   (2 digits/byte + sign nibble), and `Bcd` (2 digits/byte), while rejecting enclosing parent
//!   queries (`..`), unknown self-lengths (`.`), missing arity, and circular `{ ../elemA }`
//!   property dependencies with `DFDLErrorKind::SchemaDefinition`.
//! - **Dynamic property resolution (`dfdl:property`)**: resolves static properties (`byteOrder`)
//!   and dynamic property expressions (`encoding` conditioned on `dfdl:occursIndex()`), rejects
//!   unknown property names as `SchemaDefinition`, and breaks self-referential `{ dfdl:property(...) }`
//!   cycles.
//! - **Unparsing OVC visibility and phase-aware errors**: `fn:exists`, `fn:empty`, `fn:count`, and
//!   0-arg `dfdl:checkConstraints()` observe unparser `ovc_values` even when no `InfosetDocument` is
//!   attached; runtime errors (division by zero, `NaN` rounding, invalid cast) classify as
//!   `DFDLErrorKind::Parse` vs `DFDLErrorKind::Unparse` based on context phase, whereas missing or
//!   out-of-bounds paths yield non-fatal `DFDLErrorKind::ExpressionError`, and invalid predicates
//!   (`ex:item['bad']`) propagate `SchemaDefinition` through `fn:not`, `fn:local-name`, and
//!   `fn:nilled`.
//! - **Variables, bit manipulation, and TDML UDFs**: standard DFDL variables require the `dfdl`
//!   namespace (`$dfdl:encoding`, `$dfdl:byteOrder`, `$dfdl:binaryFloatRep`, `$dfdl:outputNewLine`),
//!   `dfdl:testBit` and `dfdl:setBits` enforce 1-based LSB-first bit positions and `{0, 1}` bit
//!   arguments, and TDML Java/Scala UDF namespaces (`str:replace`, `udf:addBoxed`) remain supported
//!   while standard `fn:replace` / `fn:trace` stay excluded per DFDL 1.0 §23.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (DFDL variables)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (Prefixed length)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple type representations)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary and text number representation)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean representation)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression language)
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Operators and type promotion)
//! - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (Predicates and indexing)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path expressions)
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Standard XPath functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Numeric rounding and math)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (DFDL functions)
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (Constructor functions)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (Extension functions)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Unsupported XPath 2.0 functions)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//!
//! # Error Classification Contracts
//!
//! The evaluator distinguishes four DFDL error categories tested throughout this module:
//! - `DFDLErrorKind::SchemaDefinition`: static or schema-level violations (wrong function arity,
//!   undefined `dfdl:property(...)` name, circular `{ ../elemA }` or `{ dfdl:property(...) }`
//!   dependencies, non-numeric predicate literals such as `ex:item['bad']`, enclosing-parent
//!   `dfdl:valueLength(.., ...)`, or out-of-domain `dfdl:testBit`/`dfdl:setBits` arguments).
//!   These errors are fatal and always propagate through wrapper functions like `fn:not`.
//! - `DFDLErrorKind::Parse` / `DFDLErrorKind::Unparse`: runtime processing failures whose kind
//!   tracks whether `ExprContext` is configured for parsing (default) or unparsing
//!   (`ExprContext::for_unparsing()`), e.g., `10 idiv 0`, `10 mod 0`, `NaN` in `fn:ceiling`, and
//!   non-lexical `xs:int('abc')`.
//! - `DFDLErrorKind::ExpressionError` (non-fatal): missing child paths (`missingChild`) and
//!   out-of-bounds array subscripts (`ex:item[99]`), allowing parser choice/discriminator
//!   backtracking while still allowing `fn:not(missingChild)` to coerce empty sequences to `true`.
//!
//! # Test Suite Organization
//!
//! - `test_eval_extended_functions_and_branches`: 26 focused checks on math rounding, XSD casts,
//!   TDML UDFs, binary EBV validation, `find_element`, `valueLength` units/cycles, `checkConstraints`,
//!   `eval_prop_str_with_ctx`, and §7.4 `dfdl:` variables.
//! - `test_expr_eval_broad_edge_cases`: 9 cross-cutting checks on typed integer predicates, EBV
//!   coercion, scalar `valueLength`, `fn:substring` with `NaN`/`INF`/`-INF`, `checkRangeInclusive`,
//!   `xs:int(...)` promotions, `dfdlx:leftShift`, and `LengthKind::Prefixed` complex trees.
//! - `test_wave_pu5b_property_ovc_functions_and_errors`: 6 integrated checks covering `dfdl:property`,
//!   unparser `ovc_values` visibility, predicate normalization, representation-aware
//!   `calc_elem_value_length_bits`, phase-aware errors, and `testBit`/`setBits`.
//!
//! # Representation & Unit-Scaling Reference
//!
//! - **`dfdl:valueLength($node, $lengthUnits)`**:
//!   - `'bits'`: returns exact bit count (`byte_len * 8` for byte-aligned types; `32` for implicit
//!     binary `xs:boolean` per DFDL 1.0 §13.10).
//!   - `'bytes'`: returns octet count; for `BinaryNumberRep::Packed`, computes
//!     `ceil((digits + 1) / 2)` (1 trailing sign nibble), whereas `BinaryNumberRep::Bcd` omits
//!     the sign nibble (`ceil(digits / 2)`).
//!   - `'characters'`: returns scalar character count (`enclosing_lengths` with
//!     `LengthUnits::Characters` passes through directly; bit-measured `Utf8` entries divide by 8;
//!     string literals count Unicode scalar `chars().count()`).
//!   - `LengthKind::Prefixed` complex trees sum each child's prefix descriptor width, initiator
//!     bytes, payload bytes, and terminator bytes recursively.
//! - **Bit Manipulation (`dfdl:testBit` / `dfdl:setBits`)**:
//!   - `dfdl:testBit($byte, $bitPos)` validates `$byte` in `[0..=255]` (`xs:unsignedByte`) and
//!     1-based `$bitPos` in `[1..=8]` (LSB-first: `((byte >> (bitPos - 1)) & 1) != 0`).
//!   - `dfdl:setBits($b1, ..., $b8)` requires 8 integer bits in `{0, 1}`, packing argument `idx`
//!     (`0..=7`) into bit `1u8 << idx` to return `DfdlValue::UnsignedByte`.

// Import all expression evaluator entry points, AST types, infoset tree primitives, and error kinds.
use super::*;

    /// Verifies mathematical rounding functions, type conversions, path/length helpers, and logical error branches.
    ///
    /// Exercises 26 targeted scenarios across `eval_fn_call`, `eval_expr`, `eval_prop_str_with_ctx`,
    /// and `ExprContext::find_element`:
    /// 1. `fn:ceiling` on `Float`/`Double` (`3.2`, `NaN`, `+INF`).
    /// 2. `fn:floor` on `Float`/`Double` (`3.8`, `NaN`, `+INF`).
    /// 3. `fn:round` on `Float`, `Double`, and `Decimal`, covering `-3.6`, XPath 2.0
    ///    round-half-towards-`+INF` tie-breaking (`-1.5`, `-2.5`, `1.5`), `-0.0` sign preservation
    ///    for `-0.5`, non-saturation for `1e20` (`>= 2^52`), `NaN` rejection, and `+INF` passthrough.
    /// 4. `xs:double` and `xs:float` strict case-sensitive lexical casting (`"nan"`, `"inf"`,
    ///    `"-inf"` rejected) plus promotions from signed/unsigned integers and `xs:boolean`.
    /// 5. `xs:boolean` constructor across integer widths, floats, and invalid lexical strings.
    /// 6. `fn:not` EBV negation across zero scalars and non-empty string `"true"`.
    /// 7. TDML Java UDF `str:replace` (`urn:example:com:javaudfs:stringfunctions`).
    /// 8. TDML Scala UDF `udf:addBoxed` (`http://example.com/scala/iudfs`).
    /// 9. Binary `And`/`Or` EBV scalar coercion (`42`, `0`) and `HexBinary`/`Date` rejection in both
    ///    LHS and RHS operand positions.
    /// 10. `ExprContext::find_element` absolute path lookup for `/root/child`.
    /// 11. Unsupported `fn:trace` rejection per DFDL 1.0 §23.
    /// 12. `dfdl:valueLength` in `bits` for an implicit binary `xs:int` (32 bits).
    /// 13. `dfdl:valueLength` rejection on enclosing parent path `..`.
    /// 14. `dfdl:valueLength` in `characters` derived from bit-measured `enclosing_lengths`.
    /// 15. `dfdl:checkConstraints` vacuous `true` on an absolute `Nil` element.
    /// 16. `eval_prop_str_with_ctx` `{{` literal escape handling.
    /// 17. `fn:empty` returning `!exists` on an existing child element.
    /// 18. `fn:count` resolving parent traversal `../child`.
    /// 19. `dfdl:valueLength` 2-argument arity enforcement (`SchemaDefinition`) vs `'bytes'` success.
    /// 20. `fn:string` error on a non-existent relative path.
    /// 21. Full `eval_expr` AST dispatch for namespaced `fn:ceiling` and `fn:floor` on `NaN`/`INF`/`-INF`.
    /// 22. DFDL §7.4 `dfdl:` namespace enforcement for `$dfdl:encoding`, `$dfdl:byteOrder`,
    ///     `$dfdl:binaryFloatRep`, and `$dfdl:outputNewLine`.
    /// 23. `dfdl:valueLength` circular property dependency detection (`elemA -> elemB -> ../elemA`).
    /// 24. `dfdl:valueLength(., 'bytes')` unknown self-length error without infoset/recorded length.
    /// 25. `fn:count(.././item)` returning `0` on an empty document.
    /// 26. `dfdl:valueLength` direct passthrough when `enclosing_lengths` stores `LengthUnits::Characters`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    ///
    /// # Fixtures & Preconditions
    ///
    /// - Pure function tests run against a root-anchored `ExprContext` with no attached document.
    /// - Path, `valueLength`, `empty`, `count`, and `string` checks build a two-level
    ///   `InfosetDocument` (`/root/child = Int(99)`) and a single-node nilled `/nil_elem` document.
    /// - Circular-dependency and unknown self-length checks compile a single-element `SchemaBuilder`
    ///   schema where `elemB` defines `dfdl:length="{ ../elemA }"`.
    /// - Unit-scaling checks inject `enclosing_lengths` entries in both `LengthUnits::Bits` and
    ///   `LengthUnits::Characters`.
    #[test]
    fn test_eval_extended_functions_and_branches() {
        // Construct a root-anchored evaluation context with no attached infoset or variables.
        // Used for pure function-call tests that do not read infoset nodes or schema terms.
        // `InfosetPath::root()` sets `.` to `/` and leaves `ovc_values` and `schema` unset.
        let path = crate::types::InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // ---------------------------------------------------------------------
        // 1. `fn:ceiling` across `Float` and `Double` (`3.2`, `NaN`, `+INF`)
        // ---------------------------------------------------------------------
        // Finite positive fractional values round upward to the nearest integer in the same type.
        // `Float(3.2)` must return `Float(4.0)` rather than widening to `Double`.
        // Arrange: single `DfdlValue::Float(3.2)` argument; Act/Assert: exact `Float(4.0)`.
        // Exercises direct `eval_fn_call` dispatch using an unprefixed `QName::local("ceiling")`.
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Float(3.2)], &ctx).unwrap(),
            DfdlValue::Float(4.0)
        );
        // `Double(3.2)` rounds upward to `4.0` while preserving `DfdlValue::Double` precision.
        // Verifies binary64 dispatch matches binary32 rounding behavior.
        // Confirms fractional `.2` promotes to `.0` of the next integer in IEEE 754 binary64.
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(3.2)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );
        // DFDL treats `Float(NaN)` inputs to `fn:ceiling` as an evaluation error rather than returning NaN.
        // Unlike raw IEEE 754 `f32::ceil`, DFDL expressions forbid NaN results from rounding functions.
        // Guards against silently propagating `f32::NAN` out of `fn:ceiling`.
        assert!(eval_fn_call(
            &QName::local("ceiling"),
            &[DfdlValue::Float(f32::NAN)],
            &ctx
        )
        .is_err());
        // Likewise, `Double(NaN)` must fail evaluation under DFDL §18.5.2.
        // Confirms NaN rejection is symmetric across both IEEE 754 widths.
        // Guards against silently propagating `f64::NAN` out of `fn:ceiling`.
        assert!(eval_fn_call(
            &QName::local("ceiling"),
            &[DfdlValue::Double(f64::NAN)],
            &ctx
        )
        .is_err());
        // Positive infinity passes through `fn:ceiling` unchanged in `Float` representation.
        // Per XPath 2.0 §6.4.2, `+INF` has no larger integer and returns `+INF`.
        // Preserves `DfdlValue::Float(f32::INFINITY)` without failing finite-range checks.
        assert_eq!(
            eval_fn_call(
                &QName::local("ceiling"),
                &[DfdlValue::Float(f32::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        // Positive infinity also passes through `fn:ceiling` unchanged in `Double` representation.
        // Ensures `Double::INFINITY` is not rejected by finite-range checks.
        // Preserves `DfdlValue::Double(f64::INFINITY)` across binary64 dispatch.
        assert_eq!(
            eval_fn_call(
                &QName::local("ceiling"),
                &[DfdlValue::Double(f64::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        // ---------------------------------------------------------------------
        // 2. `fn:floor` across `Float` and `Double` (`3.8`, `NaN`, `+INF`)
        // ---------------------------------------------------------------------
        // Finite positive fractional `Float(3.8)` truncates downward toward negative infinity -> `Float(3.0)`.
        // Preserves `DfdlValue::Float` variant instead of promoting to `Double`.
        // Confirms `3.8` truncates downward rather than rounding to nearest `4.0`.
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Float(3.8)], &ctx).unwrap(),
            DfdlValue::Float(3.0)
        );
        // Finite `Double(3.8)` truncates downward while preserving `Double` width.
        // Confirms `3.8` maps to `3.0` rather than nearest-integer `4.0`.
        // Exercises the binary64 match arm in `fn:floor`.
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(3.8)], &ctx).unwrap(),
            DfdlValue::Double(3.0)
        );
        // `Float(NaN)` input to `fn:floor` fails rather than propagating IEEE 754 NaN into the infoset.
        // Ensures `floor` mirrors `ceiling` NaN rejection under DFDL §18.5.2.
        assert!(eval_fn_call(&QName::local("floor"), &[DfdlValue::Float(f32::NAN)], &ctx).is_err());
        // `Double(NaN)` input to `fn:floor` also fails with a runtime/evaluation error.
        // Confirms binary64 NaN never leaks into the infoset.
        assert!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(f64::NAN)], &ctx).is_err()
        );
        // Positive infinity is preserved by `fn:floor` for `Float` per XPath 2.0 §6.4.3.
        // Retains `DfdlValue::Float` variant instead of promoting to `Double`.
        assert_eq!(
            eval_fn_call(
                &QName::local("floor"),
                &[DfdlValue::Float(f32::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        // Positive infinity is preserved by `fn:floor` for `Double` per XPath 2.0 §6.4.3.
        // Confirms binary64 `+INF` passes through `fn:floor` unchanged.
        assert_eq!(
            eval_fn_call(
                &QName::local("floor"),
                &[DfdlValue::Double(f64::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        // ---------------------------------------------------------------------
        // 3. `fn:round` across `Float`, `Double`, and `Decimal`
        // ---------------------------------------------------------------------
        // Values strictly closer to the upper integer (`3.6`) round up while preserving `Float` vs `Double`.
        // `Float(3.6)` -> `Float(4.0)` (distance 0.4 to 4.0 vs 0.6 to 3.0).
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Float(3.6)], &ctx).unwrap(),
            DfdlValue::Float(4.0)
        );
        // `Double(3.6)` rounds to `Double(4.0)` while preserving `DfdlValue::Double`.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(3.6)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );
        // W3C XPath 2.0 §6.4.4: `-3.6` rounds to `-4.0` (closest integer: distance `0.4` vs `0.6`).
        // Verifies negative non-half values round toward the nearer integer (`-4.0`) in `Float`.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Float(-3.6)], &ctx).unwrap(),
            DfdlValue::Float(-4.0)
        );
        // `Double(-3.6)` similarly rounds to `Double(-4.0)`.
        // Confirms binary64 negative non-half rounding matches binary32.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-3.6)], &ctx).unwrap(),
            DfdlValue::Double(-4.0)
        );
        // XPath 2.0 tie-breaking: round half towards positive infinity (`floor(x + 0.5)` semantics).
        // Unlike Rust's `f64::round()` (which rounds half away from zero to `-2.0`), `-1.5` must yield `-1.0`.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-1.5)], &ctx).unwrap(),
            DfdlValue::Double(-1.0)
        );
        // Exact negative half `-2.5` likewise rounds toward `+INF` to `-2.0` (not `-3.0`).
        // Distinguishes XPath 2.0 tie-breaking from round-half-to-even as well as round-half-away-from-zero.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-2.5)], &ctx).unwrap(),
            DfdlValue::Double(-2.0)
        );
        // Exact positive half `1.5` rounds toward `+INF` to `2.0`.
        // Confirms positive ties still round upward to `2.0`.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(1.5)], &ctx).unwrap(),
            DfdlValue::Double(2.0)
        );
        // Preserves negative zero `-0.0` for inputs in `[-0.5, 0.0)` per XPath 2.0 §6.4.4.
        // Note: `DfdlValue::Double` equality or bit representation must retain `-0.0` sign bit.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(-0.5)], &ctx).unwrap(),
            DfdlValue::Double(-0.0)
        );
        // Large finite values `>= 2^52` (`1e20`) already represent exact integers in IEEE 754 binary64.
        // Ensures `round`, `floor`, and `ceiling` stay in the float domain instead of saturating via `i64::MAX`.
        assert_eq!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(1e20)], &ctx).unwrap(),
            DfdlValue::Double(1e20)
        );
        // `fn:floor(1e20)` returns `1e20` unchanged without `i64` clamping.
        // Guards against integer-cast shortcuts in `floor`.
        assert_eq!(
            eval_fn_call(&QName::local("floor"), &[DfdlValue::Double(1e20)], &ctx).unwrap(),
            DfdlValue::Double(1e20)
        );
        // `fn:ceiling(1e20)` returns `1e20` unchanged without `i64` clamping.
        // Guards against integer-cast shortcuts in `ceiling`.
        assert_eq!(
            eval_fn_call(&QName::local("ceiling"), &[DfdlValue::Double(1e20)], &ctx).unwrap(),
            DfdlValue::Double(1e20)
        );
        // `xs:decimal` rounding operates on lexical decimal strings without binary float imprecision.
        // Fractional tail `0.125 < 0.5` rounds down to `"0"`.
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Decimal("0.125".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal("0".into())
        );
        // Exact decimal half `"0.5"` rounds toward `+INF` to `"1"`.
        // Verifies lexical decimal rounding avoids binary float conversion errors.
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Decimal("0.5".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal("1".into())
        );
        // `Float(NaN)` fails `fn:round` instead of returning NaN.
        // DFDL disallows NaN outputs from rounding functions.
        assert!(eval_fn_call(&QName::local("round"), &[DfdlValue::Float(f32::NAN)], &ctx).is_err());
        // `Double(NaN)` fails `fn:round` instead of returning NaN.
        // Ensures binary64 NaN matches binary32 NaN error handling.
        assert!(
            eval_fn_call(&QName::local("round"), &[DfdlValue::Double(f64::NAN)], &ctx).is_err()
        );
        // `Float(+INF)` passes through `fn:round` unchanged.
        // Preserves `DfdlValue::Float` variant for infinite inputs.
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Float(f32::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(f32::INFINITY)
        );
        // `Double(+INF)` passes through `fn:round` unchanged.
        // Preserves `DfdlValue::Double` variant for infinite inputs.
        assert_eq!(
            eval_fn_call(
                &QName::local("round"),
                &[DfdlValue::Double(f64::INFINITY)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        // ---------------------------------------------------------------------
        // 4. `xs:double` and `xs:float` type casting error branches & promotions
        // ---------------------------------------------------------------------
        // XML Schema 1.0 Part 2 requires exact-case `"NaN"`, `"INF"`, and `"-INF"` lexical tokens.
        // Helper closure constructing `xs:<local>` constructor QNames.
        let xs = |l: &str| QName::new(l, Some(String::from("xs")), None);
        // Lowercase `"nan"` is rejected by `xs:double(...)` (Rust `str::parse::<f64>()` accepts it, XSD forbids it).
        // Case-sensitivity check per XML Schema 1.0 Part 2 §3.2.5.1.
        // Only exact `"NaN"` (capital N, lowercase a, capital N) is valid in `xs:double`.
        assert!(eval_fn_call(
            &xs("double"),
            &[DfdlValue::String("nan".into())],
            &ctx
        )
        .is_err());
        // Lowercase `"inf"` is rejected by `xs:double(...)` (only `"INF"` is valid in XSD).
        // Case-sensitivity check per XML Schema 1.0 Part 2 §3.2.5.1.
        // Guards against Rust `f64::from_str("inf")` accepting lowercase infinity.
        assert!(eval_fn_call(
            &xs("double"),
            &[DfdlValue::String("inf".into())],
            &ctx
        )
        .is_err());
        // `xs:decimal` cannot represent `"NaN"`, so casting a malformed `Decimal("NaN")` to `xs:double` errors.
        // Ensures invalid `Decimal` payloads cannot sneak through via string fallback.
        assert!(eval_fn_call(&xs("double"), &[DfdlValue::Decimal("NaN".into())], &ctx).is_err());
        // Identity cast on an existing `DfdlValue::Double` returns the value unchanged.
        // Verifies no-op passthrough for matching target type.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Double(1.0)], &ctx).unwrap(),
            DfdlValue::Double(1.0)
        );
        // Lowercase `"-inf"` is rejected for `xs:double` (must be `"-INF"`).
        // Guards against Rust `f64::from_str("-inf")` accepting lowercase negative infinity.
        assert!(eval_fn_call(&xs("double"), &[DfdlValue::String("-inf".into())], &ctx).is_err());
        // Lowercase `"nan"` is rejected for `xs:float` (must be `"NaN"`).
        // Ensures `xs:float` enforces the same strict XSD lexical casing as `xs:double`.
        assert!(eval_fn_call(&xs("float"), &[DfdlValue::String("nan".into())], &ctx).is_err());
        // Lowercase `"inf"` is rejected for `xs:float` (must be `"INF"`).
        // Guards against Rust `f32::from_str("inf")` accepting lowercase infinity.
        assert!(eval_fn_call(&xs("float"), &[DfdlValue::String("inf".into())], &ctx).is_err());
        // Lowercase `"-inf"` is rejected for `xs:float` (must be `"-INF"`).
        // Guards against Rust `f32::from_str("-inf")` accepting lowercase negative infinity.
        assert!(eval_fn_call(&xs("float"), &[DfdlValue::String("-inf".into())], &ctx).is_err());

        // Valid integer and boolean casts to `xs:double`
        // Signed 16-bit `Short(10)` promotes losslessly to `Double(10.0)`.
        // Exercises `DfdlValue::Short` arm in `xs:double` cast.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Short(10)], &ctx).unwrap(),
            DfdlValue::Double(10.0)
        );
        // Signed 8-bit `Byte(5)` promotes losslessly to `Double(5.0)`.
        // Exercises `DfdlValue::Byte` arm in `xs:double` cast.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Byte(5)], &ctx).unwrap(),
            DfdlValue::Double(5.0)
        );
        // Unsigned 64-bit `UnsignedLong(100)` converts to `Double(100.0)`.
        // Exercises `DfdlValue::UnsignedLong` arm in `xs:double` cast.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedLong(100)], &ctx).unwrap(),
            DfdlValue::Double(100.0)
        );
        // Unsigned 16-bit `UnsignedShort(50)` converts to `Double(50.0)`.
        // Exercises `DfdlValue::UnsignedShort` arm in `xs:double` cast.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedShort(50)], &ctx).unwrap(),
            DfdlValue::Double(50.0)
        );
        // Unsigned 8-bit `UnsignedByte(25)` converts to `Double(25.0)`.
        // Exercises `DfdlValue::UnsignedByte` arm in `xs:double` cast.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::UnsignedByte(25)], &ctx).unwrap(),
            DfdlValue::Double(25.0)
        );
        // XPath 2.0 casting from `xs:boolean` to `xs:double` maps `true -> 1.0`.
        // Matches XPath 2.0 §17.1.2 `xs:boolean` -> `xs:double` rule.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Double(1.0)
        );
        // XPath 2.0 casting from `xs:boolean` to `xs:double` maps `false -> 0.0`.
        // Matches XPath 2.0 §17.1.2 `xs:boolean` -> `xs:double` rule.
        assert_eq!(
            eval_fn_call(&xs("double"), &[DfdlValue::Boolean(false)], &ctx).unwrap(),
            DfdlValue::Double(0.0)
        );

        // Valid numeric and boolean casts to `xs:float`
        // Narrowing `Double(12.5)` to IEEE 754 binary32 yields `Float(12.5)`.
        // Exercises `DfdlValue::Double` narrowing arm in `xs:float` cast.
        // `12.5` is an exact dyadic fraction, so binary64 -> binary32 conversion is lossless.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Double(12.5)], &ctx).unwrap(),
            DfdlValue::Float(12.5)
        );
        // Signed 32-bit `Int(10)` promotes to `Float(10.0)`.
        // Exercises `DfdlValue::Int` arm in `xs:float` cast.
        // Confirms signed 32-bit integer promotion yields binary32 `10.0`.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Float(10.0)
        );
        // Signed 64-bit `Long(20)` converts to `Float(20.0)` without overflow.
        // Verifies `xs:float` handles 64-bit signed integers identically to 32-bit `Int`.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Long(20)], &ctx).unwrap(),
            DfdlValue::Float(20.0)
        );
        // Signed 16-bit `Short(15)` promotes losslessly to `Float(15.0)`.
        // Exercises the `DfdlValue::Short` match arm in `xs:float` constructor dispatch.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Short(15)], &ctx).unwrap(),
            DfdlValue::Float(15.0)
        );
        // Signed 8-bit `Byte(7)` promotes losslessly to `Float(7.0)`.
        // Exercises the `DfdlValue::Byte` match arm in `xs:float` constructor dispatch.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Byte(7)], &ctx).unwrap(),
            DfdlValue::Float(7.0)
        );
        // Unsigned 64-bit `UnsignedLong(30)` converts to `Float(30.0)`.
        // Confirms `u64` payloads do not fall through as unsupported in `xs:float`.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedLong(30)], &ctx).unwrap(),
            DfdlValue::Float(30.0)
        );
        // Unsigned 32-bit `UnsignedInt(40)` converts to `Float(40.0)`.
        // Confirms `u32` payloads convert cleanly to IEEE 754 binary32.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedInt(40)], &ctx).unwrap(),
            DfdlValue::Float(40.0)
        );
        // Unsigned 16-bit `UnsignedShort(50)` promotes losslessly to `Float(50.0)`.
        // Confirms `u16` payloads convert cleanly to IEEE 754 binary32.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedShort(50)], &ctx).unwrap(),
            DfdlValue::Float(50.0)
        );
        // Unsigned 8-bit `UnsignedByte(60)` promotes losslessly to `Float(60.0)`.
        // Confirms `u8` payloads convert cleanly to IEEE 754 binary32.
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::UnsignedByte(60)], &ctx).unwrap(),
            DfdlValue::Float(60.0)
        );
        // `Boolean(true)` casts to `Float(1.0)` under XPath 2.0 constructor rules.
        // Matches `xs:boolean -> xs:float` numeric mapping (`true => 1.0e0`).
        assert_eq!(
            eval_fn_call(&xs("float"), &[DfdlValue::Boolean(true)], &ctx).unwrap(),
            DfdlValue::Float(1.0)
        );

        // ---------------------------------------------------------------------
        // 5. `xs:boolean` constructor across numeric and lexical inputs
        // ---------------------------------------------------------------------
        // Non-zero numeric values cast to `true`, zero casts to `false`, and non-boolean strings fail.
        // `Int(1)` -> `Boolean(true)` (XPath 2.0 §17.1.1: numeric value != 0).
        // Confirms numeric `1` casts cleanly to boolean truth.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `Int(0)` -> `Boolean(false)` (zero maps to false for all numeric types).
        // Confirms numeric `0` casts cleanly to boolean falsehood.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::Int(0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // Signed 64-bit `Long(100)` casts to `Boolean(true)`.
        // Any non-zero signed integer is truthy under `xs:boolean(...)`.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::Long(100)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Signed 16-bit `Short(1)` casts to `Boolean(true)`.
        // Ensures narrow signed `i16` values participate in `xs:boolean` conversion.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::Short(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Signed 8-bit `Byte(1)` casts to `Boolean(true)`.
        // Ensures narrow signed `i8` values participate in `xs:boolean` conversion.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::Byte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 64-bit `UnsignedLong(1)` casts to `Boolean(true)`.
        // Ensures `u64` values map non-zero -> `true` in `xs:boolean`.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::UnsignedLong(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 32-bit `UnsignedInt(1)` casts to `Boolean(true)`.
        // Ensures `u32` values map non-zero -> `true` in `xs:boolean`.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::UnsignedInt(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 16-bit `UnsignedShort(1)` casts to `Boolean(true)`.
        // Ensures `u16` values map non-zero -> `true` in `xs:boolean`.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::UnsignedShort(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 8-bit `UnsignedByte(1)` casts to `Boolean(true)`.
        // Ensures `u8` values map non-zero -> `true` in `xs:boolean`.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::UnsignedByte(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-zero IEEE 754 `Float(1.0)` casts to `Boolean(true)`.
        // Exercises the binary32 float arm of `xs:boolean(...)`.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::Float(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-zero IEEE 754 `Double(1.0)` casts to `Boolean(true)`.
        // Exercises the binary64 double arm of `xs:boolean(...)`.
        assert_eq!(
            eval_fn_call(&xs("boolean"), &[DfdlValue::Double(1.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-lexical boolean string `"not_a_bool"` violates XML Schema `xs:boolean` (`true`/`false`/`1`/`0`).
        // Unlike EBV (`fn:not`), constructor `xs:boolean` validates lexical space strictly.
        assert!(eval_fn_call(&xs("boolean"), &[DfdlValue::String("not_a_bool".into())], &ctx).is_err());

        // ---------------------------------------------------------------------
        // 6. `fn:not` EBV negation across zero numeric and string inputs
        // ---------------------------------------------------------------------
        // `fn:not` negates the XPath 2.0 Effective Boolean Value (EBV): `false` yields `true`.
        // Base boolean negation case before exercising numeric zero coercions.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Boolean(false)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Signed 32-bit zero `Int(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::Int` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Int(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Signed 64-bit zero `Long(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::Long` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Long(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Signed 16-bit zero `Short(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::Short` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Short(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Signed 8-bit zero `Byte(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::Byte` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Byte(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 64-bit zero `UnsignedLong(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::UnsignedLong` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedLong(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 32-bit zero `UnsignedInt(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::UnsignedInt` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedInt(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 16-bit zero `UnsignedShort(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::UnsignedShort` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedShort(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Unsigned 8-bit zero `UnsignedByte(0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::UnsignedByte` in the EBV extraction path.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::UnsignedByte(0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Floating-point `Float(0.0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::Float` zero check in EBV extraction.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Float(0.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Floating-point `Double(0.0)` has EBV `false`, so `fn:not` returns `true`.
        // Exercises `DfdlValue::Double` zero check in EBV extraction.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::Double(0.0)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Any non-empty `xs:string` has EBV `true` (unlike `xs:boolean` lexical parsing), so `fn:not("true")` yields `false`.
        // Confirms `fn:not` applies XPath 2.0 string-length EBV semantics rather than boolean lexical parsing.
        assert_eq!(
            eval_fn_call(
                &QName::local("not"),
                &[DfdlValue::String("true".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // ---------------------------------------------------------------------
        // 7. `str:replace` UDF (TDML Java stringfunctions namespace)
        // ---------------------------------------------------------------------
        // Standard `fn:replace` is unsupported in DFDL §23.5, whereas Daffodil's TDML
        // `urn:example:com:javaudfs:stringfunctions` UDF replaces all `"a"` with `"o"` -> `"bonono"`.
        // Arrange: pass `(input="banana", target="a", replacement="o")` to the Java UDF QName.
        let rep_res = eval_fn_call(
            &QName::with_namespace("urn:example:com:javaudfs:stringfunctions", "replace", Some("str")),
            &[
                DfdlValue::String("banana".into()),
                DfdlValue::String("a".into()),
                DfdlValue::String("o".into()),
            ],
            &ctx,
        )
        .unwrap();
        // Assert: all three `"a"` occurrences are substituted, returning `"bonono"`.
        assert_eq!(rep_res, DfdlValue::String("bonono".into()));

        // ---------------------------------------------------------------------
        // 8. `udf:addBoxed` helper (TDML Scala iudfs namespace)
        // ---------------------------------------------------------------------
        // Compatibility UDF from Daffodil's Scala UDF test suite sums two boxed integers (`10 + 25 = 35`).
        // Act: dispatch `udf:addBoxed` with `Int(10)` and `Int(25)` in `http://example.com/scala/iudfs`.
        let add_b = eval_fn_call(
            &QName::with_namespace("http://example.com/scala/iudfs", "addBoxed", Some("udf")),
            &[DfdlValue::Int(10), DfdlValue::Int(25)],
            &ctx,
        )
        .unwrap();
        // Assert: returns boxed sum `DfdlValue::Int(35)`.
        assert_eq!(add_b, DfdlValue::Int(35));

        // ---------------------------------------------------------------------
        // 9. Logical `And` / `Or` XPath 2.0 EBV coercion and invalid-type errors
        // ---------------------------------------------------------------------
        // Non-zero `Int(42)` has EBV `true`, so `true and 42` evaluates to `Boolean(true)`.
        // Arrange: mutable root context `ctx2` with no infoset document, then build `true() and 42`.
        let mut ctx2 = ExprContext::new(None, &path, &[]);
        let and_num = ExprAst::Binary {
            op: BinaryOp::And,
            left: Box::new(ExprAst::Literal(DfdlValue::Boolean(true))),
            right: Box::new(ExprAst::Literal(DfdlValue::Int(42))),
        };
        // Assert: scalar RHS `42` coerces via EBV to `true`, yielding `Boolean(true)`.
        assert_eq!(eval_expr(&and_num, &mut ctx2).unwrap(), DfdlValue::Boolean(true));

        // Logical OR with `false` on the left evaluates the right operand: `Int(0)` has EBV `false`.
        // Construct AST for `false() or 0` and verify `Boolean(false)`.
        let or_zero = ExprAst::Binary {
            op: BinaryOp::Or,
            left: Box::new(ExprAst::Literal(DfdlValue::Boolean(false))),
            right: Box::new(ExprAst::Literal(DfdlValue::Int(0))),
        };
        assert_eq!(eval_expr(&or_zero, &mut ctx2).unwrap(), DfdlValue::Boolean(false));

        // XPath 2.0 EBV is undefined for `xs:hexBinary`; RHS `HexBinary([0xAA])` must error under `And`
        // because LHS `Boolean(true)` forces evaluation of the right operand.
        // Per XPath 2.0 §2.4.3, Effective Boolean Value only accepts booleans, strings, numbers, and node sequences.
        let and_bad1 = ExprAst::Binary {
            op: BinaryOp::And,
            left: Box::new(ExprAst::Literal(DfdlValue::Boolean(true))),
            right: Box::new(ExprAst::Literal(DfdlValue::HexBinary(alloc::vec![0xAA]))),
        };
        assert!(eval_expr(&and_bad1, &mut ctx2).is_err());

        // Verify LHS `HexBinary([0xAA])` is also rejected eagerly during `And` evaluation.
        // Ensures invalid-type EBV rejection does not depend on operand position.
        // Even with a valid boolean on the right, LHS `HexBinary` cannot produce a truth value.
        let and_bad2 = ExprAst::Binary {
            op: BinaryOp::And,
            left: Box::new(ExprAst::Literal(DfdlValue::HexBinary(alloc::vec![0xAA]))),
            right: Box::new(ExprAst::Literal(DfdlValue::Boolean(true))),
        };
        assert!(eval_expr(&and_bad2, &mut ctx2).is_err());

        // XPath 2.0 EBV is undefined for `xs:date`; RHS `Date("2025-01-01")` must error under `Or`
        // when LHS `Boolean(false)` forces evaluation of the right operand.
        // Calendar/date types have no XPath 2.0 Effective Boolean Value mapping.
        let or_bad1 = ExprAst::Binary {
            op: BinaryOp::Or,
            left: Box::new(ExprAst::Literal(DfdlValue::Boolean(false))),
            right: Box::new(ExprAst::Literal(DfdlValue::Date("2025-01-01".into()))),
        };
        assert!(eval_expr(&or_bad1, &mut ctx2).is_err());

        // Verify LHS `xs:date` fails EBV extraction even when paired with `Boolean(false)`.
        // Confirms `Or` evaluates and validates LHS EBV before checking whether RHS is needed.
        // Guards against short-circuiting or treating non-empty date strings as truthy.
        let or_bad2 = ExprAst::Binary {
            op: BinaryOp::Or,
            left: Box::new(ExprAst::Literal(DfdlValue::Date("2025-01-01".into()))),
            right: Box::new(ExprAst::Literal(DfdlValue::Boolean(false))),
        };
        assert!(eval_expr(&or_bad2, &mut ctx2).is_err());

        // ---------------------------------------------------------------------
        // 10. `ExprContext::find_element` absolute path lookup
        // ---------------------------------------------------------------------
        // Arrange: build a two-level infoset (`/root/child = Int(99)`) to verify direct absolute path lookup.
        // Create empty document, complex `root` node, and simple `child` node with `Int(99)`.
        let mut doc_find = InfosetDocument::new();
        let mut root_find = InfosetElement::complex(QName::local("root"));
        let child_find = InfosetElement::simple(
            QName::local("child"),
            ElementState::Value(DfdlValue::Int(99)),
        );
        // Attach `child` under `root` and install `root` on `doc_find`.
        root_find
            .try_add_child(InfosetNode::Element(child_find))
            .unwrap();
        doc_find.root = Some(root_find);

        // Act: construct absolute `InfosetPath` `/root/child` and invoke `ctx_find.find_element(&p_child)`.
        // Assert: element exists and holds `ElementState::Value(DfdlValue::Int(99))`.
        let p_child = InfosetPath::from_parts(alloc::vec!["root".into(), "child".into()], true);
        let ctx_find = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let found_elem = ctx_find.find_element(&p_child);
        assert!(found_elem.is_some());
        if let Some(el) = found_elem {
            assert_eq!(el.state, ElementState::Value(DfdlValue::Int(99)));
        }

        // ---------------------------------------------------------------------
        // 11. `fn:trace` unsupported-function error (DFDL 1.0 §23)
        // ---------------------------------------------------------------------
        // Standard XPath `fn:trace` is excluded from the DFDL 1.0 §23 expression subset; only `dfdlx:trace` is supported.
        // Arrange: construct a `fn:trace(1)` AST call using the standard XPath functions namespace.
        let ast_trace = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "trace",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Int(1))],
        };
        // Act: evaluate `fn:trace(1)` against an empty root context.
        // Assert: evaluator rejects the unsupported XPath 2.0 function by name.
        let err_trace = eval_expr(&ast_trace, &mut ctx2).unwrap_err();
        assert!(err_trace
            .message
            .as_str()
            .contains("Unsupported function: fn:trace"));

        // ---------------------------------------------------------------------
        // 12. `dfdl:valueLength` with `'bits'` units
        // ---------------------------------------------------------------------
        // Implicit binary `xs:int` occupies 4 bytes = 32 bits when queried with `'bits'` units.
        // Arrange: construct `dfdl:valueLength(/root/child, 'bits')` against `doc_find` (`/root/child = Int(99)`).
        let ast_vlen = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(p_child.clone()),
                ExprAst::Literal(DfdlValue::String("bits".into())),
            ],
        };
        // Act: evaluate in a context anchored at `/root/child` with `doc_find` attached.
        // Assert: `4 bytes * 8 bits/byte = 32` returned as `DfdlValue::Long(32)`.
        let mut ctx_vlen = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let res_vlen = eval_expr(&ast_vlen, &mut ctx_vlen).unwrap();
        assert_eq!(res_vlen, DfdlValue::Long(32)); // 4 bytes * 8 bits

        // ---------------------------------------------------------------------
        // 13. `dfdl:valueLength` enclosing element error (DFDL 1.0 §18.5.3)
        // ---------------------------------------------------------------------
        // Per DFDL §18.5.3, `dfdl:valueLength` cannot evaluate an enclosing parent element (`..`) whose parsing/unparsing is incomplete.
        // Arrange: build `dfdl:valueLength(.., 'bytes')` evaluated from `/root/child`.
        let mut ctx_enclosing = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let p_parent = InfosetPath::from_parts(alloc::vec!["..".into()], false);
        let ast_vlen_enc = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(p_parent),
                ExprAst::Literal(DfdlValue::String("bytes".into())),
            ],
        };
        // Act: evaluate the parent-length query from the child context.
        // Assert: fails with the enclosing-element diagnostic rather than summing partial sibling sizes.
        let err_enc = eval_expr(&ast_vlen_enc, &mut ctx_enclosing).unwrap_err();
        assert!(err_enc
            .message
            .as_str()
            .contains("Value Length cannot be computed for enclosing element"));

        // ---------------------------------------------------------------------
        // 14. `dfdl:valueLength` with `'characters'` units and `enclosing_lengths`
        // ---------------------------------------------------------------------
        // Supply an explicit `enclosing_lengths` entry (16 bits, UTF-8) and confirm conversion to 2 characters.
        // Arrange: attach `(name="child", len=16, units=Bits, encoding=Utf8)` on `ctx_chars`.
        let mut ctx_chars = ExprContext::new(Some(&doc_find), &p_child, &[]);
        let enc_lengths = [(
            alloc::string::String::from("child"),
            16, // 16 bits
            crate::schema::ir::LengthUnits::Bits,
            crate::encoding::EncodingKind::Utf8,
        )];
        ctx_chars.enclosing_lengths = &enc_lengths;
        // Request `'characters'` units for `/root/child`, dividing 16 recorded bits by 8 bits/char.
        let ast_vlen_chars = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(p_child.clone()),
                ExprAst::Literal(DfdlValue::String("characters".into())),
            ],
        };
        // Act/Assert: `16 bits / 8 bits per UTF-8 unit = 2` characters (`DfdlValue::Long(2)`).
        let res_chars = eval_expr(&ast_vlen_chars, &mut ctx_chars).unwrap();
        assert_eq!(res_chars, DfdlValue::Long(2)); // 16 bits / 8 bits per char = 2 chars

        // ---------------------------------------------------------------------
        // 15. `dfdl:checkConstraints` on an absolute `Nil` element
        // ---------------------------------------------------------------------
        // Nilled elements satisfy facet constraints vacuously (`true`) without inspecting value facets.
        // Arrange: create a single-node document `/nil_elem` in `ElementState::Nil`.
        let mut doc_nil = InfosetDocument::new();
        let nil_elem = InfosetElement::simple(QName::local("nil_elem"), ElementState::Nil);
        doc_nil.root = Some(nil_elem);
        // Build AST `dfdl:checkConstraints(/nil_elem)` against the root-anchored context.
        // Uses an absolute path (`is_absolute = true`) so lookup begins at `doc_nil.root`.
        let p_nil = InfosetPath::from_parts(alloc::vec!["nil_elem".into()], true); // absolute path /nil_elem
        let ast_cc_abs = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "checkConstraints",
                Some("dfdl"),
            ),
            args: alloc::vec![ExprAst::Path(p_nil)],
        };
        // Act: evaluate `dfdl:checkConstraints(/nil_elem)` from `/`.
        // Assert: nilled nodes always pass constraint validation (`Boolean(true)`).
        let p_curr = InfosetPath::root();
        let mut ctx_nil = ExprContext::new(Some(&doc_nil), &p_curr, &[]);
        let res_cc_nil = eval_expr(&ast_cc_abs, &mut ctx_nil).unwrap();
        assert_eq!(res_cc_nil, DfdlValue::Boolean(true));

        // ---------------------------------------------------------------------
        // 16. `eval_prop_str_with_ctx` with escaped `{{` literal brace
        // ---------------------------------------------------------------------
        // Per DFDL §18, a leading `{{` escapes a literal `{` instead of opening an expression block.
        // Verifies `eval_prop_str_with_ctx("{{hello", ...)` unescapes to `Some("{hello")`.
        // Ensures property-string parsing does not attempt to compile `hello` as an XPath expression.
        let res_curlies = eval_prop_str_with_ctx("{{hello", Some(&ctx_nil), &p_curr);
        assert_eq!(res_curlies, Some("{hello".into()));

        // ---------------------------------------------------------------------
        // 17. `fn:empty` returning `!exists`
        // ---------------------------------------------------------------------
        // Because `/root/child` exists in `doc_find`, `fn:empty(/root/child)` evaluates to `false`.
        // Confirms `fn:empty` delegates consistently to sequence-existence logic.
        let ast_empty = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "empty",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Path(p_child.clone())],
        };
        // Act/Assert: evaluating `fn:empty(/root/child)` against `doc_find` returns `Boolean(false)`.
        // A populated infoset element makes the sequence non-empty.
        let mut ctx_empty = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert_eq!(
            eval_expr(&ast_empty, &mut ctx_empty).unwrap(),
            DfdlValue::Boolean(false)
        );

        // ---------------------------------------------------------------------
        // 18. `fn:count` with parent step `..`
        // ---------------------------------------------------------------------
        // From `/root/child`, relative path `../child` traverses up to `/root` and back to `child` (count = 1).
        // Exercises parent step normalization inside `fn:count`.
        // Arrange: build relative path `../child` and wrap it in `fn:count(...)`.
        let p_count_parent =
            InfosetPath::from_parts(alloc::vec!["..".into(), "child".into()], false);
        let ast_count = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "count",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Path(p_count_parent)],
        };
        // Act/Assert: `fn:count(../child)` resolves the single `child` element under `/root` -> `Long(1)`.
        let mut ctx_count = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert_eq!(
            eval_expr(&ast_count, &mut ctx_count).unwrap(),
            DfdlValue::Long(1)
        );

        // ---------------------------------------------------------------------
        // 19. `dfdl:valueLength` 2-argument arity check vs `'bytes'` evaluation
        // ---------------------------------------------------------------------
        // Per DFDL §18.5.3, `dfdl:valueLength($node, $lengthUnits)` requires both arguments;
        // omitting the second `lengthUnits` argument must fail with `DFDLErrorKind::SchemaDefinition`.
        // Shared QName for `dfdl:valueLength` in `http://www.ogf.org/dfdl/dfdl-1.0/`.
        let vlen_qname = QName::with_namespace(
            "http://www.ogf.org/dfdl/dfdl-1.0/",
            "valueLength",
            Some("dfdl"),
        );
        // Arrange: 1-argument `dfdl:valueLength(/root/child)` without `'bits'`/`'bytes'`/`'characters'`.
        // Unlike some dialects, DFDL does not default the second argument to `'bytes'`.
        let ast_vlen_nounits = ExprAst::FnCall {
            name: vlen_qname.clone(),
            args: alloc::vec![ExprAst::Path(p_child.clone())],
        };
        // Act/Assert: missing second argument yields `DFDLErrorKind::SchemaDefinition`.
        // Confirms arity validation occurs prior to path/representation resolution.
        let mut ctx_vlen_nounits = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert_eq!(
            eval_expr(&ast_vlen_nounits, &mut ctx_vlen_nounits)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Supplying `'bytes'` as the second argument succeeds and yields `4` bytes for `xs:int`.
        // Reuses `ctx_vlen_nounits` to confirm no error state poisoned the context.
        // `xs:int` occupies 32 bits / 8 = 4 bytes in implicit binary representation.
        let ast_vlen_bytes = ExprAst::FnCall {
            name: vlen_qname,
            args: alloc::vec![
                ExprAst::Path(p_child.clone()),
                ExprAst::Literal(DfdlValue::String("bytes".into())),
            ],
        };
        assert_eq!(
            eval_expr(&ast_vlen_bytes, &mut ctx_vlen_nounits).unwrap(),
            DfdlValue::Long(4)
        );

        // ---------------------------------------------------------------------
        // 20. `fn:string` on a non-existent element returns `Err`
        // ---------------------------------------------------------------------
        // Unlike `fn:exists`/`fn:empty`, scalar `fn:string` requires a resolving path and errors when absent.
        // Arrange: build `fn:string(nonexistent)` relative to `/root/child`.
        // Verifies `fn:string` does not coerce missing nodes to `""` when called on an unresolved path.
        let p_missing = InfosetPath::from_parts(alloc::vec!["nonexistent".into()], false);
        let ast_str_missing = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "string",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Path(p_missing)],
        };
        // Act/Assert: evaluating `fn:string(nonexistent)` returns `Err`.
        // Confirms absent-node error propagation for scalar string extraction.
        let mut ctx_str_missing = ExprContext::new(Some(&doc_find), &p_child, &[]);
        assert!(eval_expr(&ast_str_missing, &mut ctx_str_missing).is_err());

        // ---------------------------------------------------------------------
        // 21. `fn:ceiling` and `fn:floor` with `NaN` and `Infinity` via full `eval_expr`
        // ---------------------------------------------------------------------
        // Verifies namespaced `fn:ceiling` and `fn:floor` through `eval_expr` AST dispatch
        // (complementing the direct `eval_fn_call` checks in sections 1 and 2).
        let mut ctx_math = ExprContext::new(None, &p_curr, &[]);

        // `fn:ceiling(Double(NaN))` returns an evaluation error under DFDL §18.5.2.
        // Verifies `eval_expr` propagates `eval_fn_call` math errors cleanly.
        let ast_ceil_nan = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "ceiling",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Double(f64::NAN))],
        };
        assert!(eval_expr(&ast_ceil_nan, &mut ctx_math).is_err());

        // `fn:ceiling(Double(+INF))` returns `Double(+INF)` without overflow or error.
        // Confirms namespaced `fn:ceiling` preserves positive infinity.
        let ast_ceil_inf = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "ceiling",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Double(f64::INFINITY))],
        };
        assert_eq!(
            eval_expr(&ast_ceil_inf, &mut ctx_math).unwrap(),
            DfdlValue::Double(f64::INFINITY)
        );

        // `fn:floor(Float(NaN))` returns an evaluation error under DFDL §18.5.2.
        // Verifies namespaced `fn:floor` rejects IEEE 754 NaN in `Float`.
        let ast_floor_nan = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "floor",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Float(f32::NAN))],
        };
        assert!(eval_expr(&ast_floor_nan, &mut ctx_math).is_err());

        // `fn:floor(Float(-INF))` returns `Float(-INF)` unchanged per XPath 2.0 §6.4.3.
        // Confirms negative infinity is preserved by `fn:floor` just like `+INF`.
        let ast_floor_inf = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.w3.org/2005/xpath-functions",
                "floor",
                Some("fn"),
            ),
            args: alloc::vec![ExprAst::Literal(DfdlValue::Float(f32::NEG_INFINITY))],
        };
        assert_eq!(
            eval_expr(&ast_floor_inf, &mut ctx_math).unwrap(),
            DfdlValue::Float(f32::NEG_INFINITY)
        );

        // ---------------------------------------------------------------------
        // 22. Standard DFDL §7.4 variables require `dfdl:` namespace prefix
        // ---------------------------------------------------------------------
        // Verify default values for `$dfdl:encoding`, `$dfdl:byteOrder`, `$dfdl:binaryFloatRep`, and `$dfdl:outputNewLine`.
        // Unprefixed references (`$encoding`, etc.) must not alias built-in DFDL variables.
        // Each tuple pairs the DFDL §7.4 local variable name with its specification default string.
        for (var_name, expected_val) in [
            ("encoding", "UTF-8"),
            ("byteOrder", "bigEndian"),
            ("binaryFloatRep", "ieee"),
            ("outputNewLine", "%LF;"),
        ] {
            // Unprefixed `$encoding` etc. must fail when not explicitly bound as user variables.
            // Prevents accidental shadowing/collision between user-defined variables and DFDL built-ins.
            let ast_local = ExprAst::Variable(QName::local(var_name));
            assert!(eval_expr(&ast_local, &mut ctx_math).is_err());

            // Prefixed `$dfdl:...` resolves to the built-in DFDL §7.4 default variable string.
            // Confirms default variable environment fallback when no explicit binding overrides it.
            let ast_var = ExprAst::Variable(QName::new(var_name, Some(String::from("dfdl")), None));
            let val = eval_expr(&ast_var, &mut ctx_math).unwrap();
            assert_eq!(val, DfdlValue::String(expected_val.into()));
        }

        // ---------------------------------------------------------------------
        // 23. `dfdl:valueLength` circular property dependency detection
        // ---------------------------------------------------------------------
        // Arrange: build a schema where `elemB`'s `dfdl:length` expression `{ ../elemA }` points back to `elemA`.
        // Note: `truncate_specified_length_string` mirrors typical fixed-length string resolution.
        // `DfdlProp::parse_with` compiles the `{ ../elemA }` property expression into `DfdlProp::Expression`.
        let mut b_circ = crate::schema::builder::SchemaBuilder::new();
        let circ_props = crate::schema::ir::ResolvedProperties {
            truncate_specified_length_string: true,
            length_prop: Some(
                crate::schema::ir::DfdlProp::parse_with("{ ../elemA }", |_| Ok(0)).unwrap(),
            ),
            ..Default::default()
        };
        // Define `elemB` as a simple `xs:string` carrying the cyclic `length_prop`.
        // Occurrence bounds `[1..1]` and `is_nillable = false` match a mandatory scalar element.
        let circ_elem = crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
            name: QName::local("elemB"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        });
        // Register `elemB` as the schema root and finalize `schema_circ`.
        // `build_semantic()` compiles the term arena into an immutable `CompiledSchema`.
        let circ_id = b_circ
            .add_term_with_props(QName::local("elemB"), circ_elem, circ_props)
            .unwrap();
        b_circ.set_root(circ_id);
        let schema_circ = b_circ.build_semantic().unwrap();

        // Act: construct `dfdl:valueLength(elemB, 'bytes')` evaluated from context `elemA`.
        // This creates the cycle `elemA -> elemB -> ../elemA` (detected by the `visited` / active-stack guard).
        let ast_vl_circ = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(InfosetPath::from_parts(alloc::vec!["elemB".into()], false)),
                ExprAst::Literal(DfdlValue::String("bytes".into())),
            ],
        };
        // Assert: attach `schema_circ` with `elemA` as current path and confirm the circular-dependency diagnostic.
        // Without cycle detection, evaluating `elemB`'s `length_prop` would recurse back to `elemA` indefinitely.
        let p_elema = InfosetPath::from_parts(alloc::vec!["elemA".into()], false);
        let mut ctx_circ =
            ExprContext::new(None, &p_elema, &[]).with_schema(&schema_circ);
        let err_circ = eval_expr(&ast_vl_circ, &mut ctx_circ).unwrap_err();
        assert!(err_circ
            .message
            .as_str()
            .contains("Circular reference / circular dependency"));

        // ---------------------------------------------------------------------
        // 24. `dfdl:valueLength` unknown self-length error
        // ---------------------------------------------------------------------
        // Querying `dfdl:valueLength(., 'bytes')` with no infoset value or recorded length fails as unknown self-length.
        // Arrange: build `dfdl:valueLength(., 'bytes')` with `.` pointing at `elemB`.
        // Distinguishes unknown self-length (no backing data) from circular-reference errors.
        let ast_vl_self = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(InfosetPath::parse(".")),
                ExprAst::Literal(DfdlValue::String("bytes".into())),
            ],
        };
        // Act/Assert: anchor context at `elemB` without an infoset document so neither runtime nor enclosing lengths exist.
        // Must report an explicit unknown-value-length error instead of returning `0`.
        let p_elemb = InfosetPath::from_parts(alloc::vec!["elemB".into()], false);
        let mut ctx_self =
            ExprContext::new(None, &p_elemb, &[]).with_schema(&schema_circ);
        let err_self = eval_expr(&ast_vl_self, &mut ctx_self).unwrap_err();
        assert!(err_self
            .message
            .as_str()
            .contains("Value length unknown: cannot evaluate dfdl:valueLength"));

        // ---------------------------------------------------------------------
        // 25. `fn:count` with combined `.` and `..` path steps
        // ---------------------------------------------------------------------
        // Relative path `.././item` against an empty document normalizes cleanly from `root/sub`
        // to `/root/item` and returns `Long(0)` rather than failing on `.` or `..` traversal.
        // Exercises mixed self-step (`.`) and parent-step (`..`) segments in a single relative path.
        let ast_count_parent = ExprAst::FnCall {
            name: QName::local("count"),
            args: alloc::vec![ExprAst::Path(InfosetPath::from_parts(
                alloc::vec!["..".into(), ".".into(), "item".into()],
                false
            ))],
        };
        // Anchor context at `root/sub` over an empty `InfosetDocument` and verify `count == 0`.
        let doc_count = crate::infoset::tree::InfosetDocument::new();
        let p_sub = InfosetPath::from_parts(alloc::vec!["root".into(), "sub".into()], false);
        let mut ctx_count = ExprContext::new(Some(&doc_count), &p_sub, &[]);
        assert_eq!(
            eval_expr(&ast_count_parent, &mut ctx_count).unwrap(),
            DfdlValue::Long(0)
        );

        // ---------------------------------------------------------------------
        // 26. `dfdl:valueLength` direct `'characters'` passthrough in `enclosing_lengths`
        // ---------------------------------------------------------------------
        // When `enclosing_lengths` already stores `LengthUnits::Characters`, the recorded count (`10`)
        // is returned directly without bit/byte re-scaling.
        // Contrasts with Section 14, where `LengthUnits::Bits` had to be divided by 8 for UTF-8.
        let ast_vl_chars = ExprAst::FnCall {
            name: QName::with_namespace(
                "http://www.ogf.org/dfdl/dfdl-1.0/",
                "valueLength",
                Some("dfdl"),
            ),
            args: alloc::vec![
                ExprAst::Path(InfosetPath::from_parts(alloc::vec!["target".into()], false)),
                ExprAst::Literal(DfdlValue::String("characters".into())),
            ],
        };
        // Attach `("target", 10, Characters, "UTF-8")` and verify `dfdl:valueLength(target, 'characters') == 10`.
        // Uses `with_enclosing_lengths` builder helper to register the enclosing element's recorded length.
        let p_root = InfosetPath::root();
        let enc_lengths = [(
            "target".into(),
            10usize,
            crate::schema::ir::LengthUnits::Characters,
            crate::encoding::EncodingKind::Utf8,
        )];
        let mut ctx_chars = ExprContext::new(None, &p_root, &[])
            .with_enclosing_lengths(&enc_lengths);
        assert_eq!(
            eval_expr(&ast_vl_chars, &mut ctx_chars).unwrap(),
            DfdlValue::Long(10)
        );
    }

    /// Verifies broad DFDL expression evaluation edge cases across predicates, lengths, and casts.
    ///
    /// Exercises nine cross-cutting areas via `parse_expr` and `eval_expr`:
    /// 1. 1-based array predicate indexing (`[2]`) across signed and unsigned integer subtypes
    ///    (`xs:byte`, `xs:short`, `xs:long`, `xs:unsignedByte`, `xs:unsignedShort`, `xs:unsignedInt`,
    ///    and `xs:unsignedLong`).
    /// 2. Binary `and`/`or` XPath 2.0 Effective Boolean Value (EBV) coercion on scalars vs
    ///    `xs:hexBinary` rejection.
    /// 3. `dfdl:valueLength` over scalar literals (`xs:hexBinary`, `xs:short`, `xs:unsignedShort`,
    ///    `xs:float`, multi-byte UTF-8 `'café'`, `xs:byte`, and `xs:long`).
    /// 4. `fn:substring` boundary semantics on IEEE 754 `NaN`, `+INF`, and `-INF` starting positions
    ///    (with and without explicit substring length).
    /// 5. `dfdl:checkRangeInclusive` across signed and unsigned integer widths.
    /// 6. `xs:int(...)` cross-width constructor conversions from signed/unsigned integer subtypes.
    /// 7. `dfdlx:leftShift` with unsigned operands and `fn:floor`/`fn:ceiling` on `xs:unsignedInt`
    ///    and `xs:short`.
    /// 8. Recursive `dfdl:valueLength` over a complex element whose children use `LengthKind::Prefixed`
    ///    (16-bit binary prefix + `[`/`]` initiators/terminators, and built-in `xs:int` prefix).
    /// 9. Zero-argument `dfdl:checkConstraints()` error when the current path has no element value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    ///
    /// # Fixtures & Preconditions
    ///
    /// - Predicate and EBV checks build `/root` with two `item` children (`"first"` and `"second"`).
    /// - Complex `dfdl:valueLength` constructs a `SchemaBuilder` model `complexRoot(seq(sub1, sub2))`
    ///   where `sub1` has a 16-bit binary prefix + `[`/`]` delimiters (8 bytes total) and `sub2`
    ///   has a 32-bit `xs:int` prefix (8 bytes total) -> 16 bytes overall.
    #[test]
    fn test_expr_eval_broad_edge_cases() {
        // ---------------------------------------------------------------------
        // 1. Predicate indexing with typed integers (`Byte`, `Short`, `Long`, `Unsigned*`)
        // ---------------------------------------------------------------------
        // Validates 1-based array occurrence indexing using every fixed-width integer subtype.
        // Arrange: build `/root` with two `item` children (`"first"` at index 1, `"second"` at index 2).
        // `InfosetElement::complex` creates a container element, while `simple` attaches scalar values.
        let mut doc = InfosetDocument::new();
        let mut root_elem = InfosetElement::complex(crate::types::QName::local("root"));
        // First occurrence (`item[1]` in 1-based XPath indexing): `"first"`.
        let item1 = InfosetElement::simple(
            crate::types::QName::local("item"),
            ElementState::Value(DfdlValue::String("first".into())),
        );
        // Second occurrence (`item[2]` in 1-based XPath indexing): `"second"`.
        let item2 = InfosetElement::simple(
            crate::types::QName::local("item"),
            ElementState::Value(DfdlValue::String("second".into())),
        );
        // Push siblings in document order (`[0]` -> 1-based `[1]`, `[1]` -> 1-based `[2]`).
        root_elem.children.push(InfosetNode::Element(item1));
        root_elem.children.push(InfosetNode::Element(item2));
        doc.root = Some(root_elem);

        // Anchor evaluation at `/root` so relative `item[...]` paths address the two `item` siblings.
        let p_root = InfosetPath::parse("/root");
        let mut ctx = ExprContext::new(Some(&doc), &p_root, &[]);

        // Act/Assert: test path expressions with predicate expressions evaluating to each integer subtype.
        // XPath 2.0 / DFDL §18.3 predicates are 1-based; every integer subtype value `2` selects `"second"`.
        // Covers signed (`byte`, `short`, `long`) and unsigned (`unsignedByte`..`unsignedLong`) indices.
        for pred_expr in [
            "item[xs:byte(2)]",
            "item[xs:short(2)]",
            "item[xs:long(2)]",
            "item[xs:unsignedByte(2)]",
            "item[xs:unsignedShort(2)]",
            "item[xs:unsignedInt(2)]",
            "item[xs:unsignedLong(2)]",
        ] {
            // Parse the textual XPath predicate and evaluate it against `/root`.
            let ast = crate::expr::parse_expr(pred_expr).unwrap();
            assert_eq!(
                eval_expr(&ast, &mut ctx).unwrap(),
                DfdlValue::String("second".into())
            );
        }

        // ---------------------------------------------------------------------
        // 2. Binary AND/OR XPath 2.0 EBV semantics (scalars coerce; `HexBinary` rejects)
        // ---------------------------------------------------------------------
        // Non-zero integer `1` coerces to EBV `true`, so `1 and fn:true()` returns `Boolean(true)`.
        // Exercises numeric LHS scalar EBV coercion in binary `And`.
        let ast_ebv_and = crate::expr::parse_expr("1 and fn:true()").unwrap();
        assert_eq!(
            eval_expr(&ast_ebv_and, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Non-empty string `'abc'` coerces to EBV `true`, so `fn:false() or 'abc'` returns `Boolean(true)`.
        // Exercises string RHS scalar EBV coercion in binary `Or`.
        let ast_ebv_or = crate::expr::parse_expr("fn:false() or 'abc'").unwrap();
        assert_eq!(
            eval_expr(&ast_ebv_or, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `xs:hexBinary` has no defined XPath 2.0 EBV and must error even when paired with `fn:true()`.
        // Confirms parsed ASTs enforce the same EBV domain restriction as manual `ExprAst::Binary`.
        let ast_bad_and = crate::expr::parse_expr("xs:hexBinary('AA') and fn:true()").unwrap();
        assert!(eval_expr(&ast_bad_and, &mut ctx).is_err());

        // ---------------------------------------------------------------------
        // 3. `dfdl:valueLength` on scalar literal variants (`bits`, `bytes`, `characters`)
        // ---------------------------------------------------------------------
        // Verifies byte, bit, and character length calculations across scalar types without an infoset node.
        // `xs:hexBinary('AABBCC')` holds 3 octets = 24 bits.
        // Confirms `dfdl:valueLength` counts raw byte payload * 8 for `HexBinary` literals.
        let ast_str_len =
            crate::expr::parse_expr("dfdl:valueLength(xs:hexBinary('AABBCC'), 'bits')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_len, &mut ctx).unwrap(),
            DfdlValue::Long(24)
        );

        // Implicit binary `xs:short` occupies 2 bytes (16 bits).
        // Exercises signed 16-bit integer width calculation in `'bytes'`.
        let ast_str_short =
            crate::expr::parse_expr("dfdl:valueLength(xs:short(1234), 'bytes')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_short, &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        // Implicit binary `xs:unsignedShort` occupies 2 bytes (16 bits).
        // Exercises unsigned 16-bit integer width calculation in `'bytes'`.
        let ast_str_ushort =
            crate::expr::parse_expr("dfdl:valueLength(xs:unsignedShort(1234), 'bytes')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_ushort, &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        // Implicit binary IEEE 754 `xs:float` occupies 4 bytes (32 bits).
        // Exercises single-precision float width calculation in `'bytes'`.
        let ast_str_float =
            crate::expr::parse_expr("dfdl:valueLength(xs:float(1.5), 'bytes')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_float, &mut ctx).unwrap(),
            DfdlValue::Long(4)
        );
        // `'café'` has 5 UTF-8 bytes (`é` is 2 bytes) but 4 Unicode scalar characters in `'characters'` units.
        // Confirms `'characters'` counts code points rather than raw UTF-8 code units.
        let ast_str_chars =
            crate::expr::parse_expr("dfdl:valueLength('café', 'characters')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_chars, &mut ctx).unwrap(),
            DfdlValue::Long(4)
        );

        // Implicit binary `xs:byte` occupies 1 byte (8 bits).
        // Exercises signed 8-bit integer width calculation in `'bytes'`.
        let ast_str_byte =
            crate::expr::parse_expr("dfdl:valueLength(xs:byte(42), 'bytes')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_byte, &mut ctx).unwrap(),
            DfdlValue::Long(1)
        );

        // Implicit binary `xs:long` occupies 8 bytes (64 bits).
        // Exercises signed 64-bit integer width calculation in `'bytes'`.
        let ast_str_long =
            crate::expr::parse_expr("dfdl:valueLength(xs:long(9999), 'bytes')").unwrap();
        assert_eq!(
            eval_expr(&ast_str_long, &mut ctx).unwrap(),
            DfdlValue::Long(8)
        );

        // ---------------------------------------------------------------------
        // 4. `fn:substring` with IEEE 754 special float values (`NaN`, `-INF`, `+INF`)
        // ---------------------------------------------------------------------
        // Per XPath 2.0 §7.5.4: `NaN` starting position yields the empty string `""`.
        // Note: XPath 2.0 `fn:substring` uses 1-based indexing and never errors on NaN/INF indices.
        let ast_sub_nan =
            crate::expr::parse_expr("fn:substring('hello', xs:float('NaN'))").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_nan, &mut ctx).unwrap(),
            DfdlValue::String(String::new())
        );
        // Starting at `+INF` exceeds any finite string length and returns `""`.
        // Even with a positive length `2.0`, the half-open interval `[+INF, +INF)` is empty.
        let ast_sub_posinf =
            crate::expr::parse_expr("fn:substring('hello', xs:float('INF'), 2.0)").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_posinf, &mut ctx).unwrap(),
            DfdlValue::String(String::new())
        );
        // With finite length `2.0`, `-INF + 2.0 = -INF` leaves no characters in `[1, -INF)` -> `""`.
        // Guards against saturating `-INF` to `0` or `1` before adding the length parameter.
        let ast_sub_neginf =
            crate::expr::parse_expr("fn:substring('hello', xs:float('-INF'), 2.0)").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_neginf, &mut ctx).unwrap(),
            DfdlValue::String(String::new())
        );
        // Without a length bound, `-INF` starts before index 1 and extends to the end -> `"hello"`.
        // Confirms unbounded `fn:substring` clamps only the lower bound to 1 while retaining all chars.
        let ast_sub_neginf_2 =
            crate::expr::parse_expr("fn:substring('hello', xs:float('-INF'))").unwrap();
        assert_eq!(
            eval_expr(&ast_sub_neginf_2, &mut ctx).unwrap(),
            DfdlValue::String("hello".into())
        );

        // ---------------------------------------------------------------------
        // 5. `dfdl:checkRangeInclusive` with mixed signed/unsigned numeric types
        // ---------------------------------------------------------------------
        // All integer subtypes representing `5` compare numerically within `[1, 10]` and return `true`.
        // Bounds are supplied as `xs:short(1)` and `xs:short(10)` to test heterogeneous integer comparison.
        for val_expr in [
            "xs:short(5)",
            "xs:byte(5)",
            "xs:unsignedLong(5)",
            "xs:unsignedInt(5)",
            "xs:unsignedShort(5)",
            "xs:unsignedByte(5)",
        ] {
            // Format and parse `dfdl:checkRangeInclusive(<val>, xs:short(1), xs:short(10))`.
            let expr_str = format!(
                "dfdl:checkRangeInclusive({}, xs:short(1), xs:short(10))",
                val_expr
            );
            let ast_range = crate::expr::parse_expr(&expr_str).unwrap();
            assert_eq!(
                eval_expr(&ast_range, &mut ctx).unwrap(),
                DfdlValue::Boolean(true)
            );
        }

        // ---------------------------------------------------------------------
        // 6. Type constructor edge cases (`xs:int(...)` from `xs:short`, `xs:byte`, `xs:unsigned*`)
        // ---------------------------------------------------------------------
        // Constructor `xs:int(...)` normalizes all narrower signed and unsigned integer types to `DfdlValue::Int(10)`.
        // `xs:short(10)` widens from 16-bit signed to 32-bit signed `Int(10)`.
        // Ensures `xs:int` accepts `DfdlValue::Short` via the integer constructor macro.
        let ast_conv1 = crate::expr::parse_expr("xs:int(xs:short(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv1, &mut ctx).unwrap(), DfdlValue::Int(10));
        // `xs:byte(10)` widens from 8-bit signed to 32-bit signed `Int(10)`.
        // Ensures `xs:int` accepts `DfdlValue::Byte` via the integer constructor macro.
        let ast_conv2 = crate::expr::parse_expr("xs:int(xs:byte(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv2, &mut ctx).unwrap(), DfdlValue::Int(10));
        // `xs:unsignedLong(10)` narrows within `i32` bounds to signed `Int(10)`.
        // Checks range-safe narrowing from `u64` to `i32`.
        let ast_conv3 = crate::expr::parse_expr("xs:int(xs:unsignedLong(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv3, &mut ctx).unwrap(), DfdlValue::Int(10));
        // `xs:unsignedInt(10)` converts within `i32` bounds to signed `Int(10)`.
        // Checks range-safe conversion from `u32` to `i32`.
        let ast_conv4 = crate::expr::parse_expr("xs:int(xs:unsignedInt(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv4, &mut ctx).unwrap(), DfdlValue::Int(10));
        // `xs:unsignedShort(10)` widens from 16-bit unsigned to 32-bit signed `Int(10)`.
        // Checks lossless widening from `u16` to `i32`.
        let ast_conv5 = crate::expr::parse_expr("xs:int(xs:unsignedShort(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv5, &mut ctx).unwrap(), DfdlValue::Int(10));
        // `xs:unsignedByte(10)` widens from 8-bit unsigned to 32-bit signed `Int(10)`.
        // Checks lossless widening from `u8` to `i32`.
        let ast_conv6 = crate::expr::parse_expr("xs:int(xs:unsignedByte(10))").unwrap();
        assert_eq!(eval_expr(&ast_conv6, &mut ctx).unwrap(), DfdlValue::Int(10));

        // ---------------------------------------------------------------------
        // 7. Value conversions in `dfdlx:leftShift`, `fn:floor`, and `fn:ceiling`
        // ---------------------------------------------------------------------
        // Bit shifts and rounding operations accepting unsigned types and signed subtypes.
        // `dfdlx:leftShift` shifts `UnsignedShort(10)` left by `UnsignedByte(2)` bits -> `UnsignedShort(40)`.
        // Preserves the left operand's `UnsignedShort` type while accepting any integer shift count.
        let ast_shift =
            crate::expr::parse_expr("dfdlx:leftShift(xs:unsignedShort(10), xs:unsignedByte(2))")
                .unwrap();
        assert_eq!(
            eval_expr(&ast_shift, &mut ctx).unwrap(),
            DfdlValue::UnsignedShort(40)
        );

        // `fn:floor` on integer subtype `xs:unsignedInt(42)` returns `UnsignedInt(42)` unchanged.
        // XPath 2.0 §6.4.3 requires `floor` on integer subtypes to preserve the static input type.
        let ast_floor = crate::expr::parse_expr("fn:floor(xs:unsignedInt(42))").unwrap();
        assert_eq!(
            eval_expr(&ast_floor, &mut ctx).unwrap(),
            DfdlValue::UnsignedInt(42)
        );

        // `fn:ceiling` on integer subtype `xs:short(17)` returns `Short(17)` unchanged.
        // XPath 2.0 §6.4.2 requires `ceiling` on integer subtypes to preserve the static input type.
        let ast_ceil = crate::expr::parse_expr("fn:ceiling(xs:short(17))").unwrap();
        assert_eq!(
            eval_expr(&ast_ceil, &mut ctx).unwrap(),
            DfdlValue::Short(17)
        );

        // ---------------------------------------------------------------------
        // 8. Complex element `dfdl:valueLength` with `LengthKind::Prefixed` child terms
        // ---------------------------------------------------------------------
        // Tests recursive `dfdl:valueLength` calculation across nested complex elements with prefix types and delimiters.
        // Arrange (infoset): construct `/complexRoot` containing `sub1 = "data"` (4 UTF-8 bytes) and `sub2 = "more"` (4 UTF-8 bytes).
        // Both child payloads are 4 ASCII characters (`4 * 8 = 32` bits each before framing/prefix bytes).
        let mut comp_elem = InfosetElement::complex(crate::types::QName::local("complexRoot"));
        let sub_child1 = InfosetElement::simple(
            crate::types::QName::local("sub1"),
            ElementState::Value(DfdlValue::String("data".into())),
        );
        let sub_child2 = InfosetElement::simple(
            crate::types::QName::local("sub2"),
            ElementState::Value(DfdlValue::String("more".into())),
        );
        // Append `sub1` and `sub2` in sequence order under `complexRoot`.
        comp_elem.children.push(InfosetNode::Element(sub_child1));
        comp_elem.children.push(InfosetNode::Element(sub_child2));

        // Arrange (schema properties):
        // `sub1` uses `LengthKind::Prefixed` with a 16-bit (2-byte) binary prefix,
        // plus a 1-byte `[` initiator and a 1-byte `]` terminator around the `"data"` payload.
        // Framing overhead for `sub1` = 2 (prefix) + 1 (init) + 1 (term) = 4 bytes.
        // `PrefixLengthDescriptor` specifies a 16-bit binary prefix field preceding `sub1`.
        let child1_props = crate::schema::ir::ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Prefixed,
            prefix_length_type: Some(alloc::boxed::Box::new(
                crate::schema::ir::PrefixLengthDescriptor {
                    name: String::from("prefix"),
                    representation: crate::schema::ir::Representation::Binary,
                    length: Some(16),
                    length_units: crate::schema::ir::LengthUnits::Bits,
                    ..Default::default()
                },
            )),
            initiator_prop: Some("[".into()),
            terminator_prop: Some("]".into()),
            ..Default::default()
        };

        // `sub2` uses a built-in `xs:int` (32-bit / 4-byte) prefix with no initiator/terminator.
        // `PrefixLengthDescriptor::for_builtin("xs:int")` expands to 4-byte binary big-endian width.
        // Total wire size for `sub2` = 4 (prefix) + 4 (`"more"`) = 8 bytes.
        let child2_props = crate::schema::ir::ResolvedProperties {
            length_kind: crate::schema::ir::LengthKind::Prefixed,
            prefix_length_type: Some(alloc::boxed::Box::new(
                crate::schema::ir::PrefixLengthDescriptor::for_builtin("xs:int"),
            )),
            ..Default::default()
        };

        // Compile the semantic schema for `complexRoot(seq(sub1, sub2))`.
        // Register `sub1` as a mandatory simple `xs:string` with `child1_props`.
        // `SchemaBuilder` assigns sequential `TermId` handles used to wire `CompiledSequence`.
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        let elem1 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("sub1"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::value::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Insert `sub1` term into the builder arena and capture its `TermId`.
        // `add_term_with_props` binds `child1_props` (16-bit prefix + `[`/`]`) directly to `sub1`.
        let id1 = builder
            .add_term_with_props(
                crate::types::QName::local("sub1"),
                crate::schema::ir::TermKind::Element(elem1),
                child1_props,
            )
            .unwrap();

        // Register `sub2` as a mandatory simple `xs:string` with `child2_props`.
        // Shares the same scalar `DfdlSimpleType::String` payload type as `sub1`.
        let elem2 = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("sub2"),
            type_ir: crate::schema::ir::CompiledType::Simple(
                crate::infoset::value::DfdlSimpleType::String,
            ),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Insert `sub2` term into the builder arena and capture its `TermId`.
        // `add_term_with_props` binds `child2_props` (32-bit `xs:int` prefix) to `sub2`.
        let id2 = builder
            .add_term_with_props(
                crate::types::QName::local("sub2"),
                crate::schema::ir::TermKind::Element(elem2),
                child2_props,
            )
            .unwrap();

        // Group `sub1` and `sub2` into the anonymous ordered content sequence of `complexRoot`.
        // Complex `valueLength` sums member contributions across this sequence in schema order.
        let seq_id = builder
            .add_term(
                crate::types::QName::local("seq"),
                crate::schema::ir::TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![id1, id2],
                }),
            )
            .unwrap();

        // Attach the sequence as `CompiledType::Complex(seq_id)` on `complexRoot` and finalize the schema.
        // `complexRoot` uses default properties so its length equals the sum of its children.
        let root_elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("complexRoot"),
            type_ir: crate::schema::ir::CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Register `complexRoot`, designate it as root, and build the semantic schema IR.
        // `build_semantic()` validates term references and resolves inherited defaults.
        let root_id = builder
            .add_term(
                crate::types::QName::local("complexRoot"),
                crate::schema::ir::TermKind::Element(root_elem),
            )
            .unwrap();
        builder.set_root(root_id);
        let sch = builder.build_semantic().unwrap();

        // Act: evaluate `dfdl:valueLength(/complexRoot, 'bytes')` against the infoset + compiled schema.
        // Attach `doc2` (holding `complexRoot`) and `sch` to `ctx2` anchored at `/`.
        // `with_schema(&sch)` is required so `dfdl:valueLength` can inspect `LengthKind::Prefixed` metadata.
        let p_comp = InfosetPath::root();
        let mut doc2 = InfosetDocument::new();
        doc2.root = Some(comp_elem);
        let mut ctx2 = ExprContext::new(Some(&doc2), &p_comp, &[]).with_schema(&sch);

        // Parse and evaluate the complex `dfdl:valueLength` query.
        // Recursively sums `sub1` and `sub2` lengths through `complexRoot`'s `CompiledSequence`.
        let ast_vl_comp =
            crate::expr::parse_expr("dfdl:valueLength(/complexRoot, 'bytes')").unwrap();
        let res_vl = eval_expr(&ast_vl_comp, &mut ctx2).unwrap();
        // Assert: sum of child representations equals 16 bytes:
        // sub1: 4 data + 2 prefix + 1 init + 1 term = 8
        // sub2: 4 data + 4 prefix = 8
        // total = 16
        assert_eq!(res_vl, DfdlValue::Long(16));

        // ---------------------------------------------------------------------
        // 9. `dfdl:checkConstraints()` self-referencing error
        // ---------------------------------------------------------------------
        // Zero-argument `dfdl:checkConstraints()` resolves `.`; when no backing element exists, it must error.
        // Anchor context at `/missingElem` with `doc = None` and confirm constraint lookup fails.
        // Exercises the error branch when `.` does not resolve to an infoset element or OVC entry.
        let mut p_empty = InfosetPath::root();
        p_empty.try_push("missingElem").unwrap();
        let mut ctx3 = ExprContext::new(None, &p_empty, &[]);
        let ast_cc = crate::expr::parse_expr("dfdl:checkConstraints()").unwrap();
        assert!(eval_expr(&ast_cc, &mut ctx3).is_err());
    }

    /// Verifies `dfdl:property`, OVC-visible function evaluation, `calc_elem_value_length_bits`,
    /// and phase-aware error classification.
    ///
    /// Covers six integrated verification groups:
    /// 1. `dfdl:property($propertyName)` lookup across static constants (`byteOrder`), dynamic
    ///    DFDL expressions (`encoding`), undefined property names, and self-referential circular
    ///    property dependencies (`DFDLErrorKind::SchemaDefinition`).
    /// 2. Unparsing Output Value Calculation (`ovc_values`) visibility in `fn:exists`, `fn:empty`,
    ///    `fn:count`, and zero-argument `dfdl:checkConstraints()`.
    /// 3. Predicate normalization with variable indices (`ex:item[$idx]`) across `fn:nilled`,
    ///    `fn:local-name`, `fn:namespace-uri`, `dfdlx:trace`, and `eval_prop_str_with_ctx`.
    /// 4. Representation-aware `dfdl:valueLength` (`calc_elem_value_length_bits`) for implicit
    ///    binary `xs:boolean` (4 bytes), text boolean `textBooleanTrueRep = "YES"` (3 bytes),
    ///    `UTF-16BE` text integer `"42"` (4 bytes), `Packed` decimal `1234` (3 bytes), and `Bcd`
    ///    `1234` (2 bytes).
    /// 5. Phase-aware error classification (`Parse` vs `Unparse`) on runtime division/`NaN`/cast
    ///    failures vs non-fatal `ExpressionError` for out-of-bounds or missing paths.
    /// 6. Invalid predicate `SchemaDefinition` propagation through `fn:not`, `fn:local-name`, and
    ///    `fn:nilled`, fractional `xs:nonNegativeInteger` rejection, and `dfdl:testBit`/`dfdl:setBits`
    ///    1-based LSB-first bit indexing and `{0, 1}` / `[0..=255]` bounds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172)
    /// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    ///
    /// # Fixtures & Preconditions
    ///
    /// - `dfdl:property` tests configure `ResolvedProperties` with static `LittleEndian` `byteOrder`,
    ///   conditional `encoding`, and self-referential `initiator`.
    /// - OVC visibility tests populate `ovc_values["/root/len"] = Int(15)` with `doc = None` and
    ///   `for_unparsing()` enabled.
    /// - Representation-length tests compile a 5-element unparsing schema `/lroot/lseq` covering
    ///   binary boolean, text boolean, `UTF-16BE` integer, `Packed` decimal, and `Bcd`.
    #[test]
    fn test_wave_pu5b_property_ovc_functions_and_errors() {
        use alloc::collections::BTreeMap;
        use crate::schema::ir::{
            BinaryNumberRep, CompiledElement, CompiledSequence, CompiledType, DfdlProp,
            LengthKind, Representation, ResolvedProperties, TermKind,
        };
        use crate::schema::builder::SchemaBuilder;

        // ---------------------------------------------------------------------
        // 1. `dfdl:property($propertyName)` static, dynamic, undefined, and circular guard
        // ---------------------------------------------------------------------
        // Import schema IR and builder types locally for this integration test.
        // Covers `BinaryNumberRep`, `CompiledElement`, `CompiledSequence`, `DfdlProp`, and `LengthKind`.
        // Arrange: configure static `byteOrder` and dynamic `encoding` conditioned on `dfdl:occursIndex()`.
        // `DfdlProp::constant(...)` returns a literal property value, while `DfdlProp::Expression`
        // evaluates an embedded DFDL expression against the active `ExprContext`.
        // Note: `encoding_prop` exercises conditional branching over `occursIndex` (`eq 2 -> UTF-8`).
        let props = ResolvedProperties {
            byte_order_prop: DfdlProp::constant(crate::io::traits::ByteOrder::LittleEndian),
            encoding_prop: DfdlProp::Expression(alloc::boxed::Box::new(
                crate::schema::ir::DfdlPropExpr {
                    raw: String::from("{ if (dfdl:occursIndex() eq 2) then 'UTF-8' else 'US-ASCII' }"),
                    ast: crate::expr::parse_expr(
                        "if (dfdl:occursIndex() eq 2) then 'UTF-8' else 'US-ASCII'",
                    )
                    .unwrap(),
                },
            )),
            ..Default::default()
        };
        // Anchor context at `/root` with `occursIndex == 2` and `current_props` attached.
        // `with_occurs_index(2)` drives the `then 'UTF-8'` branch in `encoding_prop`.
        // `with_current_props(&props)` supplies the enclosing schema element's resolved property set.
        let root_path = InfosetPath::parse("/root");
        let mut ctx_p = ExprContext::new(None, &root_path, &[])
            .with_occurs_index(2)
            .with_current_props(&props);
        // Act/Assert: static `byteOrder` resolves directly to `"littleEndian"`.
        // Confirms enum-backed constant properties serialize to canonical DFDL string names.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:property('byteOrder')").unwrap(), &mut ctx_p).unwrap(),
            DfdlValue::String(String::from("littleEndian"))
        );
        // Dynamic `encoding` evaluates its `if (dfdl:occursIndex() eq 2)` expression to `"UTF-8"`.
        // Verifies `dfdl:property` evaluates nested DFDL expressions with the caller's context.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:property('encoding')").unwrap(), &mut ctx_p).unwrap(),
            DfdlValue::String(String::from("UTF-8"))
        );
        // Undefined or unknown property name yields `DFDLErrorKind::SchemaDefinition`.
        // Guards against silent `""` fallback on misspelled DFDL property names.
        // Unwraps the `Err` and inspects `.kind` directly.
        let unk_err = eval_expr(
            &crate::expr::parse_expr("dfdl:property('noSuchProp')").unwrap(),
            &mut ctx_p,
        )
        .unwrap_err();
        assert_eq!(unk_err.kind, DFDLErrorKind::SchemaDefinition);

        // Self-referential dynamic property terminates with circular `SchemaDefinition` guard.
        // `initiator` evaluates `{ dfdl:property('initiator') }`, triggering the active-property recursion guard.
        // Tracks visited property names in `ExprContext` so direct or indirect self-references abort cleanly.
        let circ_props = ResolvedProperties {
            initiator_prop: Some(DfdlProp::Expression(alloc::boxed::Box::new(
                crate::schema::ir::DfdlPropExpr {
                    raw: String::from("{ dfdl:property('initiator') }"),
                    ast: crate::expr::parse_expr("dfdl:property('initiator')").unwrap(),
                },
            ))),
            ..Default::default()
        };
        // Querying `dfdl:property('initiator')` detects re-entry and fails with `SchemaDefinition`.
        // Prevents infinite recursion when a property expression references itself.
        // Asserts `circ_err.kind == SchemaDefinition` rather than stack overflow or generic parse error.
        let mut circ_ctx = ExprContext::new(None, &root_path, &[]).with_current_props(&circ_props);
        let circ_err = eval_expr(
            &crate::expr::parse_expr("dfdl:property('initiator')").unwrap(),
            &mut circ_ctx,
        )
        .unwrap_err();
        assert_eq!(circ_err.kind, DFDLErrorKind::SchemaDefinition);

        // ---------------------------------------------------------------------
        // 2. OVC visibility in `fn:exists`/`fn:empty`/`fn:count` and 0-arg `dfdl:checkConstraints()`
        // ---------------------------------------------------------------------
        // Arrange (schema): build `/root/len` with `minInclusive = 10` and `dfdl:outputValueCalc = "{ 15 }"`.
        // During unparsing, OVC elements may not yet be committed to the infoset tree and instead
        // live in `ExprContext::ovc_values` keyed by canonical infoset path.
        // `facets.min_inclusive = "10"` gives `dfdl:checkConstraints()` a concrete numeric lower bound.
        let mut b = SchemaBuilder::new();
        let mut ovc_props = ResolvedProperties::default();
        ovc_props.facets.min_inclusive = Some(String::from("10"));
        ovc_props.output_value_calc_prop = Some(DfdlProp::Expression(alloc::boxed::Box::new(
            crate::schema::ir::DfdlPropExpr {
                raw: String::from("{ 15 }"),
                ast: crate::expr::parse_expr("15").unwrap(),
            },
        )));
        // Register `len` as a scalar `xs:int` element carrying the facet and OVC property.
        // Single-occurrence mandatory bounds (`min_occurs = 1`, `max_occurs = Some(1)`) match a required field.
        let ovc_id = b
            .add_term_with_props(
                QName::local("len"),
                TermKind::Element(CompiledElement {
                    name: QName::local("len"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        // Wrap `len` inside the root sequence `seq` so `/root/len` resolves through schema lookup.
        // `CompiledSequence` binds `ovc_id` as the sole member of `root`.
        let seq_id = b
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ovc_id],
                }),
            )
            .unwrap();
        // Attach `seq` as the complex type of `root` and compile semantic schema `sch`.
        // Compiling `sch` enables `Schema::find_element_by_path("/root/len")` inside `checkConstraints()`.
        let r_id = b
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b.set_root(r_id);
        let sch = b.build_semantic().unwrap();

        // Arrange (context): populate `ovc_values` for `/root/len = 15` with no backing `InfosetDocument` (`None`).
        // Combining `with_schema(&sch)`, `with_ovc_values(...)`, and `for_unparsing()` isolates OVC lookup.
        // Anchoring `len_path` at `/root/len` allows zero-arg `dfdl:checkConstraints()` to resolve `.`.
        let mut ovc_map = BTreeMap::new();
        ovc_map.insert(String::from("/root/len"), DfdlValue::Int(15));
        let len_path = InfosetPath::parse("/root/len");
        let mut ovc_ctx = ExprContext::new(None, &len_path, &[])
            .with_schema(&sch)
            .with_ovc_values(Some(&ovc_map))
            .for_unparsing();
        // Act/Assert: during unparsing, `fn:exists(/root/len)` sees the buffered OVC entry and returns `true`.
        // Without OVC fallback, `doc = None` would cause `fn:exists` to return `false`.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("fn:exists(/root/len)").unwrap(), &mut ovc_ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:empty(/root/len)` is the logical complement of `fn:exists`, returning `false`.
        // Confirms OVC-backed existence propagates consistently to `fn:empty`.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("fn:empty(/root/len)").unwrap(), &mut ovc_ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:count(/root/len)` counts the OVC-populated scalar element as `Long(1)`.
        // Confirms OVC-backed elements contribute 1 occurrence to `fn:count`.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("fn:count(/root/len)").unwrap(), &mut ovc_ctx).unwrap(),
            DfdlValue::Long(1)
        );
        // Zero-arg `dfdl:checkConstraints()` validates `15 >= minInclusive(10)` against the OVC value -> `true`.
        // Confirms 0-arg `checkConstraints()` resolves `.` (`/root/len`) against `ovc_values` + `sch`.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:checkConstraints()").unwrap(), &mut ovc_ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // ---------------------------------------------------------------------
        // 3. `fn:local-name` / `fn:nilled` / `fn:namespace-uri` predicate normalization & `eval_prop_str_with_ctx`
        // ---------------------------------------------------------------------
        // Arrange: create `/root` with two `ex:item` siblings: index 1 is `"a"` and index 2 is `ElementState::Nil`.
        // Both siblings use namespace URI `"http://example.com/test"` with prefix `"ex"`.
        let ns_uri = "http://example.com/test";
        let mut r_elem = InfosetElement::complex(QName::local("root"));
        // First sibling (`ex:item[1]`): simple string value `"a"`.
        let arr1 = InfosetElement::simple(
            QName::with_namespace(ns_uri, "item", Some("ex")),
            ElementState::Value(DfdlValue::String(String::from("a"))),
        );
        // Second sibling (`ex:item[2]`): explicit `ElementState::Nil`.
        let arr2 = InfosetElement::simple(
            QName::with_namespace(ns_uri, "item", Some("ex")),
            ElementState::Nil,
        );
        r_elem.children.push(InfosetNode::Element(arr1));
        r_elem.children.push(InfosetNode::Element(arr2));
        let doc_arr = InfosetDocument::with_root(r_elem);
        // Bind namespace prefix `ex` and variable `$idx = 2`, set `occursIndex = 2`, and attach `ovc_map`.
        // `ctx_pred` models an unparsing context with active namespace bindings and array index variables.
        let ns_list = [(String::from("ex"), String::from(ns_uri))];
        let vars = [("idx", DfdlValue::Int(2))];
        let mut ctx_pred = ExprContext::new(Some(&doc_arr), &root_path, &vars)
            .with_occurs_index(2)
            .with_namespaces(&ns_list)
            .with_ovc_values(Some(&ovc_map))
            .for_unparsing();
        // Act/Assert: `dfdlx:trace(ex:item[$idx])` passes the nilled 2nd element through to `fn:nilled`, returning `true`.
        // Verifies `dfdlx:trace` preserves node identity/nil state rather than unwrapping or stripping metadata.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("fn:nilled(dfdlx:trace(ex:item[$idx]))").unwrap(), &mut ctx_pred).unwrap(),
            DfdlValue::Boolean(true)
        );
        // `fn:local-name(ex:item[$idx])` returns `"item"` for the normalized predicate path.
        // Confirms variable-indexed predicates (`[$idx]`) normalize cleanly before QName inspection.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("fn:local-name(ex:item[$idx])").unwrap(), &mut ctx_pred).unwrap(),
            DfdlValue::String(String::from("item"))
        );
        // `fn:namespace-uri(ex:item[$idx])` returns the bound `ex` namespace URI.
        // Confirms namespace resolution preserves the element's full expanded QName URI.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("fn:namespace-uri(ex:item[$idx])").unwrap(), &mut ctx_pred).unwrap(),
            DfdlValue::String(String::from(ns_uri))
        );
        // `eval_prop_str_with_ctx` preserves `occursIndex` and formats `{ dfdl:occursIndex() }` as `"2"`.
        // Verifies dynamic property string evaluation forwards `occurs_index` from the parent context.
        assert_eq!(
            super::eval_prop_str_with_ctx("{ dfdl:occursIndex() }", Some(&ctx_pred), &root_path).as_deref(),
            Some("2")
        );

        // ---------------------------------------------------------------------
        // 4. `calc_elem_value_length_bits` across binary boolean, UTF-16, `textBooleanTrueRep`, packed, and BCD
        // ---------------------------------------------------------------------
        // Arrange (schema): build a 5-element schema covering binary boolean, text boolean, UTF-16BE number, packed, and BCD.
        // Exercises representation-specific unparser value-length estimation before bitstream serialization.
        // `SchemaBuilder` collects all five test elements under a single complex sequence for `/lroot`.
        let mut b_len = SchemaBuilder::new();
        // Implicit binary `xs:boolean` defaults to 32 bits (4 bytes) per DFDL §13.10.
        // Uses `Representation::Binary` + `LengthKind::Implicit`.
        // Note: DFDL 1.0 §13.10 specifies implicit binary boolean length is 32 bits (4 bytes).
        let bool_bin_id = b_len
            .add_term_with_props(
                QName::local("binBool"),
                TermKind::Element(CompiledElement {
                    name: QName::local("binBool"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        // Text `xs:boolean` with `textBooleanTrueRep = "YES"` (3 UTF-8 bytes) and `falseRep = "NO"`.
        // Length depends on the configured rep string rather than `"true"`/`"false"`.
        // `boolean_mut()` initializes the lazy boolean sub-property struct inside `ResolvedProperties`.
        let mut bool_txt_props = ResolvedProperties {
            representation: Representation::Text,
            ..Default::default()
        };
        bool_txt_props.boolean_mut().text_boolean_true_rep_prop =
            Some(DfdlProp::constant(String::from("YES")));
        bool_txt_props.boolean_mut().text_boolean_false_rep_prop =
            Some(DfdlProp::constant(String::from("NO")));
        // Register `txtBool` with `bool_txt_props` in the length schema builder.
        // Uses default UTF-8 encoding so `"YES"` measures 3 octets (24 bits).
        let bool_txt_id = b_len
            .add_term_with_props(
                QName::local("txtBool"),
                TermKind::Element(CompiledElement {
                    name: QName::local("txtBool"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Boolean),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bool_txt_props,
            )
            .unwrap();
        // Text `xs:int` encoded in `UTF-16BE` (2 bytes per BMP character).
        // Tests that character count (`"42"` -> 2 chars) scales by encoding width (2 * 2 = 4 bytes).
        // Both `encoding` and `encoding_prop` are set to `Utf16Be` to mirror resolved schema IR.
        let utf16_num_id = b_len
            .add_term_with_props(
                QName::local("utf16Num"),
                TermKind::Element(CompiledElement {
                    name: QName::local("utf16Num"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: crate::encoding::EncodingKind::Utf16Be,
                    encoding_prop: DfdlProp::constant(crate::encoding::EncodingKind::Utf16Be),
                    ..Default::default()
                },
            )
            .unwrap();
        // Binary `xs:int` with `BinaryNumberRep::Packed` (2 digits/byte plus 1 trailing sign nibble).
        // With `LengthKind::Delimited`, byte length is derived from the integer's decimal digit count.
        // For `1234` (4 digits), `packed` requires `4 + 1 = 5` nibbles = 3 octets.
        let packed_id = b_len
            .add_term_with_props(
                QName::local("packedNum"),
                TermKind::Element(CompiledElement {
                    name: QName::local("packedNum"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    binary_number_rep: BinaryNumberRep::Packed,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Binary `xs:int` with `BinaryNumberRep::Bcd` (2 digits/byte with no sign nibble).
        // Unsigned BCD omits the trailing sign nibble, so 4 digits fit in exactly 2 bytes.
        // For `1234` (4 digits), `bcd` requires `4` nibbles = 2 octets.
        let bcd_id = b_len
            .add_term_with_props(
                QName::local("bcdNum"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bcdNum"),
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    binary_number_rep: BinaryNumberRep::Bcd,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        // Assemble all 5 elements under `/lroot/lseq` and finalize `len_sch`.
        // Sequence ordering defines the child terms belonging to `lroot`'s complex content model.
        // `len_seq` links all five representation-specific test terms in a single complex parent.
        let len_seq = b_len
            .add_term(
                QName::local("lseq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![bool_bin_id, bool_txt_id, utf16_num_id, packed_id, bcd_id],
                }),
            )
            .unwrap();
        // Root complex element `/lroot` wraps `lseq` as a mandatory single-occurrence element.
        // `set_root` + `build_semantic()` exposes `/lroot/*` to schema-driven `valueLength` lookups.
        let len_root = b_len
            .add_term(
                QName::local("lroot"),
                TermKind::Element(CompiledElement {
                    name: QName::local("lroot"),
                    type_ir: CompiledType::Complex(len_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        b_len.set_root(len_root);
        let len_sch = b_len.build_semantic().unwrap();
        // Arrange (infoset): populate `/lroot` with sample values for each representation:
        // `binBool=true`, `txtBool=true`, `utf16Num=42`, `packedNum=1234`, `bcdNum=1234`.
        // Each child uses `ElementState::Value` so unparsing `calc_elem_value_length_bits` reads live values.
        let mut ldoc_root = InfosetElement::complex(QName::local("lroot"));
        // 1) Binary boolean `true` -> implicit 32-bit integer representation.
        ldoc_root.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("binBool"),
            ElementState::Value(DfdlValue::Boolean(true)),
        )));
        // 2) Text boolean `true` -> maps to `textBooleanTrueRep = "YES"`.
        ldoc_root.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("txtBool"),
            ElementState::Value(DfdlValue::Boolean(true)),
        )));
        // 3) Text integer `42` -> 2 characters encoded in `UTF-16BE`.
        ldoc_root.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("utf16Num"),
            ElementState::Value(DfdlValue::Int(42)),
        )));
        // 4) Packed integer `1234` -> 4 decimal digits + 1 sign nibble.
        ldoc_root.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("packedNum"),
            ElementState::Value(DfdlValue::Int(1234)),
        )));
        // 5) BCD integer `1234` -> 4 decimal digits with no sign nibble.
        ldoc_root.children.push(InfosetNode::Element(InfosetElement::simple(
            QName::local("bcdNum"),
            ElementState::Value(DfdlValue::Int(1234)),
        )));
        // Create unparsing context anchored at `/lroot` with `len_sch` attached.
        // `for_unparsing()` enables value-driven length calculation via `calc_elem_value_length_bits`.
        let ldoc = InfosetDocument::with_root(ldoc_root);
        let lpath = InfosetPath::parse("/lroot");
        let mut lctx = ExprContext::new(Some(&ldoc), &lpath, &[])
            .with_schema(&len_sch)
            .for_unparsing();
        // Act/Assert:
        // Implicit binary boolean = 32 bits = 4 bytes.
        // Verifies `dfdl:valueLength` consults schema representation rather than treating `Boolean` as 1 byte.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:valueLength(binBool, 'bytes')").unwrap(), &mut lctx).unwrap(),
            DfdlValue::Long(4)
        );
        // Text boolean `true` formats as `"YES"` = 3 UTF-8 bytes.
        // Confirms `textBooleanTrueRep` overrides default `"true"` (4 bytes).
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:valueLength(txtBool, 'bytes')").unwrap(), &mut lctx).unwrap(),
            DfdlValue::Long(3)
        );
        // Text int `42` formats as 2 UTF-16BE characters = 4 bytes.
        // Confirms `EncodingKind::Utf16Be` scales `"42"` (`2 chars * 2 bytes/char = 4`).
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:valueLength(utf16Num, 'bytes')").unwrap(), &mut lctx).unwrap(),
            DfdlValue::Long(4)
        );
        // Packed `1234` = 4 digit nibbles + 1 sign nibble = 5 nibbles -> `ceil(5/2) = 3` bytes.
        // Confirms `BinaryNumberRep::Packed` includes the mandatory trailing sign nibble.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:valueLength(packedNum, 'bytes')").unwrap(), &mut lctx).unwrap(),
            DfdlValue::Long(3)
        );
        // Unsigned BCD `1234` = 4 digit nibbles -> `ceil(4/2) = 2` bytes.
        // Confirms `BinaryNumberRep::Bcd` packs 2 digits per byte without a sign nibble.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:valueLength(bcdNum, 'bytes')").unwrap(), &mut lctx).unwrap(),
            DfdlValue::Long(2)
        );

        // ---------------------------------------------------------------------
        // 5. Parse vs Unparse error classification & non-fatal runtime path errors
        // ---------------------------------------------------------------------
        // Same failing expression maps to `DFDLErrorKind::Parse` during parsing and `DFDLErrorKind::Unparse` during unparsing.
        // Build parallel parse (default) and unparse (`for_unparsing()`) contexts over the same infoset.
        // Namespace bindings (`ex`) allow testing `ex:item[99]` against `doc_arr`.
        let mut parse_ctx = ExprContext::new(Some(&doc_arr), &root_path, &[]).with_namespaces(&ns_list);
        let mut unparse_ctx = ExprContext::new(Some(&doc_arr), &root_path, &[])
            .with_namespaces(&ns_list)
            .for_unparsing();
        // Exercise integer div-by-zero, mod-by-zero, NaN ceiling, and malformed `xs:int('abc')`.
        // Each expression must switch its error kind strictly according to context phase.
        // Parse mode produces `Parse`; unparse mode produces `Unparse` for the exact same AST.
        for expr_src in ["10 idiv 0", "10 mod 0", "fn:ceiling(xs:double('NaN'))", "xs:int('abc')"] {
            let ast = crate::expr::parse_expr(expr_src).unwrap();
            assert_eq!(eval_expr(&ast, &mut parse_ctx).unwrap_err().kind, DFDLErrorKind::Parse);
            assert_eq!(eval_expr(&ast, &mut unparse_ctx).unwrap_err().kind, DFDLErrorKind::Unparse);
        }
        // Out-of-bounds array index (`[99]`) produces a non-fatal `ExpressionError` (enabling backtracking).
        // `is_fatal()` must return `false` so discriminators/choices can recover.
        // `doc_arr` only has 2 `ex:item` occurrences, so index 99 misses cleanly.
        let oob_err = eval_expr(&crate::expr::parse_expr("ex:item[99]").unwrap(), &mut parse_ctx).unwrap_err();
        assert_eq!(oob_err.kind, DFDLErrorKind::ExpressionError);
        assert!(!oob_err.is_fatal());
        // Missing child element path (`missingChild`) also yields a non-fatal `ExpressionError`.
        // Confirms missing child elements share the same recoverable error classification as OOB indices.
        let miss_err = eval_expr(&crate::expr::parse_expr("missingChild").unwrap(), &mut parse_ctx).unwrap_err();
        assert_eq!(miss_err.kind, DFDLErrorKind::ExpressionError);
        assert!(!miss_err.is_fatal());

        // ---------------------------------------------------------------------
        // 6. Predicate typing, error propagation, `nonNegativeInteger`, and `testBit`/`setBits`
        // ---------------------------------------------------------------------
        // Non-numeric string predicate `'bad'` fails statically as `DFDLErrorKind::SchemaDefinition`.
        // String predicates are invalid in DFDL §18.3 (only numeric position predicates are permitted).
        // Unlike `[99]`, `['bad']` is a fatal schema-definition error rather than a missing-node `ExpressionError`.
        let pred_err = eval_expr(&crate::expr::parse_expr("ex:item['bad']").unwrap(), &mut parse_ctx).unwrap_err();
        assert_eq!(pred_err.kind, DFDLErrorKind::SchemaDefinition);

        // `fn:not` on an absent path evaluates empty-sequence EBV (`false`) -> `true`.
        // Contrasts non-fatal `missingChild` (coerced to empty sequence) with fatal `SchemaDefinition` below.
        // Enables idiomatic DFDL assertions/discriminators like `fn:not(optionalChild)`.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("fn:not(missingChild)").unwrap(), &mut parse_ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Fatal `SchemaDefinition` predicate errors must propagate instead of collapsing to empty-sequence EBV.
        // Verified across `fn:not`, `fn:local-name`, and `fn:nilled`.
        // Ensures invalid schemas are never silently masked by XPath empty-sequence coercion.
        for prop_err_expr in ["fn:not(ex:item['bad'])", "fn:local-name(ex:item['bad'])", "fn:nilled(ex:item['bad'])"] {
            let err = eval_expr(&crate::expr::parse_expr(prop_err_expr).unwrap(), &mut parse_ctx).unwrap_err();
            assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        }
        // Arithmetic error (`10 idiv 0`) inside `fn:not` also propagates rather than returning `true`.
        // Guards against catch-all `Err(_) => Ok(Boolean(true))` shortcuts in `fn:not`.
        assert!(
            eval_expr(&crate::expr::parse_expr("fn:not(10 idiv 0)").unwrap(), &mut parse_ctx).is_err()
        );

        // Fractional lexical string `'12.5'` is rejected by `xs:nonNegativeInteger` as a cast/value error, not `ImplementationLimit`.
        // Ensures invalid fractional syntax is distinguished from numeric range overflow.
        // XML Schema `xs:nonNegativeInteger` derives from `xs:integer` and forbids decimal fractions.
        let nni_frac_err = eval_expr(
            &crate::expr::parse_expr("xs:nonNegativeInteger('12.5')").unwrap(),
            &mut parse_ctx,
        )
        .unwrap_err();
        assert_ne!(nni_frac_err.kind, DFDLErrorKind::ImplementationLimit);

        // `dfdl:testBit` uses 1-based LSB-first bit indexing (`1..=8` -> shift `pos - 1`): bit 1 (`0x01`) is set in `xs:byte(1)`.
        // Converts 1-based `1` to shift `0`, checking `(1u8 >> 0) & 1 != 0`.
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:testBit(xs:byte(1), 1)").unwrap(), &mut parse_ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Negative data value `-1` is outside `xs:unsignedByte` (`0..=255`) and errors.
        // Guards against two's-complement bit masking of negative signed inputs.
        assert!(
            eval_expr(&crate::expr::parse_expr("dfdl:testBit(-1, 1)").unwrap(), &mut parse_ctx).is_err()
        );
        // `dfdl:setBits` packs 8 LSB-first bit arguments (`idx = 0..=7` -> `1u8 << idx`): bits 0 and 7 yield `1 + 128 = 129`.
        // Returns `DfdlValue::UnsignedByte(0b1000_0001)` (`129`).
        assert_eq!(
            eval_expr(&crate::expr::parse_expr("dfdl:setBits(1, 0, 0, 0, 0, 0, 0, 1)").unwrap(), &mut parse_ctx).unwrap(),
            DfdlValue::UnsignedByte(129)
        );
        // Bit index `0` in `dfdl:testBit` violates 1-based `[1..=8]` bounds.
        // Ensures 0-based bit indexing is rejected as a `SchemaDefinition` error.
        assert!(
            eval_expr(&crate::expr::parse_expr("dfdl:testBit(xs:byte(1), 0)").unwrap(), &mut parse_ctx).is_err()
        );
        // Bit value `2` in `dfdl:setBits` violates the `{0, 1}` bit-argument domain.
        // Ensures non-binary bit flags fail validation rather than truncating with `& 1`.
        assert!(
            eval_expr(&crate::expr::parse_expr("dfdl:setBits(1, 0, 0, 0, 0, 0, 0, 2)").unwrap(), &mut parse_ctx).is_err()
        );
    }

