//! Unit tests for DFDL, XPath 2.0, XML Schema, math, extension, and UDF expression functions.
//!
//! # Architecture Role
//! Submodule of `crate::expr::eval::tests` exercising the expression function dispatcher
//! (`eval_fn_call`) and full AST evaluator (`eval_expr`) across every supported function
//! namespace, as well as `FunctionRegistry` precedence, context isolation, and end-to-end
//! `ParserEngine` / `UnparserEngine` / static schema validation integration.
//!
//! # Namespace Dispatch & Arity Model
//! Built-in functions are routed by resolved XML namespace URI (`FnNamespace`) rather than
//! hardcoded lexical prefixes:
//! - `FN_NS` (`http://www.w3.org/2005/xpath-functions`): XPath 2.0 core functions (`fn:`),
//!   also serving as the fallback namespace for unprefixed calls when no default-namespace
//!   UDF matches.
//! - `XSD_NS` (`http://www.w3.org/2001/XMLSchema`): XML Schema constructors and casts (`xs:` / `xsd:`).
//! - `DFDL_NS` (`http://www.ogf.org/dfdl/dfdl-1.0/`): DFDL 1.0 built-in functions and predefined
//!   variables (`dfdl:`).
//! - `DFDLX_NS` (`http://www.ogf.org/dfdl/dfdl-1.0/extensions`) and legacy `DAFFODIL_EXT_NS`
//!   (`urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext`): Daffodil extension functions (`dfdlx:` / `daf:`).
//! - `MATH_NS` (`http://www.w3.org/2005/xpath-functions/math`): XPath math functions (`math:`).
//! - Custom / TDML UDF URIs: resolved via `FunctionRegistry` (`UserDefinedFunction` before
//!   `FunctionNamespaceProvider`) or built-in TDML compatibility shims when no isolated registry
//!   overrides them.
//!
//! # Key Invariants Tested
//! - **Namespace classification & strictness**: Prefix resolution via `in_scope_namespaces`,
//!   `FnNamespace::from_uri`, rejection of unprefixed/mismatched built-ins (such as `fn:trace`,
//!   `fn:replace`, and `dfdl:replace`), and rejection of cross-namespace lookups (such as
//!   `fn:roundHalfToEven` vs `dfdlx:round-half-to-even`).
//! - **XPath 2.0 EBV vs XML Schema lexical casting**: `fn:boolean` / `fn:not` / `if (...)` apply
//!   Effective Boolean Value rules (non-empty strings including `"false"` are truthy; `HexBinary`
//!   is rejected; empty sequences from absent optional elements yield `false`), whereas
//!   `xs:boolean` parses XML lexical booleans.
//! - **Numeric & Decimal precision**: Exact `xs:decimal` arithmetic without IEEE-754 drift,
//!   overflow rejection beyond 38 digits on arithmetic while preserving exact comparison,
//!   full `i64` precision in `dfdl:checkRange*` beyond `2^53`, banker's rounding
//!   (`fn:round-half-to-even`), `xs:float` / `xs:short` / `xs:byte` subtype preservation, and
//!   `div 0` / `mod 0` runtime `Parse` error generation.
//! - **Bitwise & bitstream extensions**: Matching signedness requirements on `dfdlx:bitAnd` /
//!   `bitOr` / `bitXor`, concrete width preservation on `dfdlx:bitNot` / shifts, 1-based LSB
//!   bit indexing in `dfdl:testBit`, 8-bit packing in `dfdl:setBits`, and 512-bit window / `u128`
//!   promotion in `dfdlx:lookAhead`.
//! - **User-defined function (UDF) registry**: Per-function registration precedence over
//!   namespace providers, later-provider override order, default-namespace resolution without
//!   shadowing XPath built-ins, `ExprContext` registry isolation, and `ParserEngine` /
//!   `UnparserEngine` / HIR static validation wiring.
//!
//! # Type Coercion & Error Semantics Tested
//! - **No implicit string-to-number coercion**: XPath arithmetic (`+`) and numeric value
//!   comparisons (`eq`) reject string operands with `DFDLErrorKind::SchemaDefinition`, and
//!   functions such as `dfdl:checkRangeInclusive`, `dfdl:testBit`, and `dfdlx:lookAhead` reject
//!   non-numeric/non-integer arguments rather than parsing strings silently.
//! - **Calendar timezone rules**: `xs:dateTime` equality normalizes UTC designator `Z` and
//!   `+00:00` to the same instant, `fn:dateTime(date, time)` requires compatible timezones,
//!   `xs:dateTime` -> `xs:date` preserves explicit offsets, and `xs:date` -> `xs:dateTime`
//!   appends `T00:00:00`.
//! - **Compile-time vs runtime diagnostics**: Malformed expressions in properties
//!   (`escapeCharacter`) yield `ExpressionError`; unbound prefixes, prohibited built-ins, and
//!   arity mismatches yield `SchemaDefinition`; runtime `div 0` / `mod 0` yield `Parse`.
//!
//! # Test Suite Inventory
//! - `test_eval_context_builder_methods`: `ExprContext` builder chaining and empty-infoset lookup.
//! - `test_eval_builtin_all_primitives_and_interop_funcs`: Scala/Java UDF shims, `fn:compare`,
//!   `fn:true`/`false`, `dfdl:occursIndex`, `dfdlx:currentPosition`, and `fn:count`.
//! - `test_bitwise_all_variants`: `dfdlx:bitAnd`/`bitOr`/`bitXor`/`bitNot`/`leftShift`/`rightShift`.
//! - `test_replace_function_and_errors`: `fn:replace`/`dfdl:replace` rejection vs Java string UDF.
//! - `test_hexbinary_constructor_variants`: `xs:hexBinary` vs `dfdl:hexBinary` integer/string rules.
//! - `test_check_range_inclusive_exclusive`: Closed vs open range predicates and type enforcement.
//! - `test_round_half_to_even_precision_and_ties`: Banker's rounding ties, scales, and `NaN`.
//! - `test_date_time_components_parsing_and_extraction`: Date/time component extractors and errors.
//! - `test_lookahead_evaluation_branches`: `dfdlx:lookAhead` callback, `u128` promotion, 512-bit cap.
//! - `test_trace_and_unsupported_function`: `dfdlx:trace` pass-through vs `fn:trace` SDE.
//! - `test_exists_unwraps_trace_complex_path`: `fn:exists` unwrapping `dfdlx:trace` on complex paths.
//! - `test_wave4a_dfdl_and_math_functions`: `math:pow`, timezones, entities, `testBit`, `setBits`, raw bits.
//! - `test_wave4_constructors_rounding_and_ebv`: `local-name`, casts, `hexBinary` buckets, `Float` RHTE, EBV.
//! - `test_wave_c3_operators_ebv_namespaces_and_builtins`: Wave C3 spec-parity suite (13 invariants).
//! - `test_wave_c4b_exact_decimal_range_testbit_div0_and_zero_arg_string`: Wave C4B precision/error suite.
//! - `test_wave_pu29_functions_entities_and_arity`: `%WSP*` entity scans and arity SDE bounds.
//! - `test_wave1_p0_escaped_brace_property_not_double_parsed`: Escaped `{{` property protection.
//! - `test_wave4b_expr_casts_escape_validation_and_ebv`: Wave 4B TDML cast, escape, and EBV parity.
//! - `test_namespace_classification_and_aliased_prefixes`: `FnNamespace` and aliased prefix routing.
//! - `test_strict_cross_namespace_rejection_and_compare_regression`: Cross-NS SDE & Java `compare`.
//! - `test_function_registry_traits_precedence_and_isolation`: `FunctionRegistry` traits & precedence.
//! - `test_engines_with_function_registry_and_static_aliased_validation`: Parser/Unparser/HIR integration.
//!
//! # Normative References
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Literal Braces and Entities)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Predefined DFDL Variables)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Value Properties)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Constructors and Type Casts)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions)
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) (Constructor Functions)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Standard XPath Functions)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (DFDL Functions)
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226) (Math Functions)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (DFDL Extension Functions)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Built-in Specifications & Expressions)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)

use super::*;

    /// Verifies builder pattern methods on `ExprContext` and element lookup on an empty infoset.
    ///
    /// Exercises chaining of `with_unqualified_path_step_policy`, `with_occurs_index`, and
    /// `for_unparsing` on a freshly constructed `ExprContext` with no attached document, ensuring
    /// defaults are overridden cleanly and `find_element` returns `None` rather than panicking.
    ///
    /// # Preconditions
    /// - Constructs an `ExprContext` with `document = None`, `current_path = /`, and empty
    ///   variable bindings so path resolution exercises the empty-infoset fallback branch.
    ///
    /// # Assertions
    /// - `occurs_index` updates from default `1` to `3` (1-based array occurrence index).
    /// - `is_parsing` flips from `true` to `false` via `for_unparsing()` (disabling parse-only hooks).
    /// - `unqualified_path_step_policy` updates from `NoNamespace` to `PreferDefaultNamespace`.
    /// - `find_element(&path)` on an empty document safely yields `None` instead of erroring.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    #[test]
    fn test_eval_context_builder_methods() {
        use crate::types::UnqualifiedPathStepPolicy;

        // Arrange: create a root path and configure an unparsing context with explicit policy and occurs index.
        let path = InfosetPath::root();
        // Chain builder methods in order: path-step policy -> 1-based array index -> unparse mode.
        let ctx = ExprContext::new(None, &path, &[])
            .with_unqualified_path_step_policy(UnqualifiedPathStepPolicy::PreferDefaultNamespace)
            .with_occurs_index(3)
            .for_unparsing();

        // Assert: 1-based array occurrence index was set to 3 (matching `dfdl:occursIndex()`).
        assert_eq!(ctx.occurs_index, 3);
        // Assert: `for_unparsing()` switched mode from parse to unparse (`is_parsing == false`).
        assert!(!ctx.is_parsing);
        // Assert: unqualified path step policy reflects `PreferDefaultNamespace`.
        assert_eq!(
            ctx.unqualified_path_step_policy,
            UnqualifiedPathStepPolicy::PreferDefaultNamespace
        );
        // Assert: resolving a path when `document` is `None` returns `None` without error.
        assert!(ctx.find_element(&path).is_none());
    }

    /// Verifies primitive, boxed, and interoperability functions in `eval_fn_call`, along with
    /// core XPath/DFDL built-ins (`compare`, `true`, `false`, `occursIndex`, `currentPosition`, `count`).
    ///
    /// Exercises Scala/Java TDML UDF compatibility shims (`prim*`, `boxed*`, `javaBigDecimalFunc`,
    /// `javaBigIntegerFunc`, `sayHello`, `addBoxed`, `addPrimitive`), verifies 1-based bit/byte
    /// positioning in `dfdlx:currentPosition`, and checks scalar vs arity-error `fn:count` rules.
    ///
    /// # Test Matrix
    /// - **Scala advanced UDFs (`http://example.com/scala/audfs`)**: `Byte`, `Short`, `Long`,
    ///   `Double`, `Float`, `Boolean`, byte-array pass-through, and `BigDecimal`/`BigInteger`.
    /// - **Scala simple & interop UDFs (`scala/sudfs`, `scala/iudfs`)**: `sayHello`, `addBoxed`,
    ///   `addPrimitive` (with string coercion and invalid boolean rejection).
    /// - **XPath built-ins (`fn:`)**: `compare` (`-1`/`0`/`1`), `true`/`false`, `count`.
    /// - **DFDL / DFDLX built-ins**: `dfdl:occursIndex` (1-based) and `dfdlx:currentPosition`
    ///   (0-arg default `0`, 1-based `"bits"` / `"bytes"` conversion, invalid `"characters"` unit error).
    ///
    /// # Invariants & Edge Cases
    /// - **Integer narrowing/widening**: `primByteFunc`/`boxedByteFunc` narrow to `i8`,
    ///   `primShortFunc`/`boxedShortFunc` narrow to `i16`, and `primLongFunc`/`boxedLongFunc` widen
    ///   to `i64`; values are passed as `DfdlValue::Int` to confirm cross-width coercion.
    /// - **Float & boolean coercion**: `primDoubleFunc`/`primFloatFunc` parse lexical decimals,
    ///   while `primBooleanFunc`/`boxedBooleanFunc` map numeric `1`/`0` to `true`/`false`.
    /// - **Arity vs type errors**: `addPrimitive(true, 5)` fails type coercion (`Boolean` is not
    ///   numeric), whereas `fn:count()` with 0 args fails static/runtime arity (`SchemaDefinition`).
    /// - **1-based position math**: `dfdlx:currentPosition("bits")` returns `bit_pos + 1`,
    ///   `dfdlx:currentPosition("bytes")` returns `(bit_pos / 8) + 1`, and 0-arg returns raw `0`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_eval_builtin_all_primitives_and_interop_funcs() {
        // Arrange: configure an in-array context at 1-based occurs index 7 and QName builders for each UDF/builtin namespace.
        let path = InfosetPath::root();
        // Mark `in_array = true` so `dfdl:occursIndex()` reads `occurs_index = 7` instead of failing outside an array.
        let ctx = ExprContext::new(None, &path, &[])
            .with_occurs_index(7)
            .with_in_array(true);
        // Namespace helper for Scala advanced UDF test fixtures (`sgau:` -> `http://example.com/scala/audfs`).
        let audf = |local: &str| {
            QName::with_namespace("http://example.com/scala/audfs", local, Some("sgau"))
        };
        // Namespace helper for Scala simple UDF test fixtures (`sgsu:` -> `http://example.com/scala/sudfs`).
        let sudf = |local: &str| {
            QName::with_namespace("http://example.com/scala/sudfs", local, Some("sgsu"))
        };
        // Namespace helper for Scala interop UDF test fixtures (`udf:` -> `http://example.com/scala/iudfs`).
        let udf = |local: &str| {
            QName::with_namespace("http://example.com/scala/iudfs", local, Some("udf"))
        };
        // Standard DFDL and DFDLX namespace QName builders resolved via default prefixes.
        let dfdl = |local: &str| QName::new(local, Some(String::from("dfdl")), None);
        let dfdlx = |local: &str| QName::new(local, Some(String::from("dfdlx")), None);

        // --- Section 1: Scala Advanced UDF Primitive & Boxed Type Shims ---
        // Primitive 8-bit `primByteFunc` narrows `Int(120)` (within `-128..=127`) to `DfdlValue::Byte(120)`.
        // Confirms TDML Scala `Byte` UDF signature compatibility.
        assert_eq!(
            eval_fn_call(&audf("primByteFunc"), &[DfdlValue::Int(120)], &ctx).unwrap(),
            DfdlValue::Byte(120)
        );
        // Boxed 8-bit `boxedByteFunc` narrows `Int(121)` to `DfdlValue::Byte(121)`.
        // Ensures `java.lang.Byte` boxed UDFs behave identically to primitive `scala.Byte`.
        assert_eq!(
            eval_fn_call(&audf("boxedByteFunc"), &[DfdlValue::Int(121)], &ctx).unwrap(),
            DfdlValue::Byte(121)
        );
        // Byte-array interop fixture accepts and returns string-encoded byte payloads unchanged.
        // Verifies `Array[Byte]` TDML UDF shim round-trips string data cleanly.
        assert_eq!(
            eval_fn_call(
                &audf("primByteArrayFunc"),
                &[DfdlValue::String(String::from("data"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::String(String::from("data"))
        );
        // Primitive 16-bit `primShortFunc` narrows `Int(300)` (within `-32768..=32767`) to `DfdlValue::Short(300)`.
        // Confirms TDML Scala `Short` primitive return type mapping.
        assert_eq!(
            eval_fn_call(&audf("primShortFunc"), &[DfdlValue::Int(300)], &ctx).unwrap(),
            DfdlValue::Short(300)
        );
        // Boxed 16-bit `boxedShortFunc` narrows `Int(301)` to `DfdlValue::Short(301)`.
        // Confirms `java.lang.Short` boxed UDFs match `scala.Short`.
        assert_eq!(
            eval_fn_call(&audf("boxedShortFunc"), &[DfdlValue::Int(301)], &ctx).unwrap(),
            DfdlValue::Short(301)
        );
        // Primitive 64-bit `primLongFunc` widens 32-bit `Int(500)` to `DfdlValue::Long(500)`.
        // Exercises implicit widening from `Int` argument to `Long` UDF parameter.
        assert_eq!(
            eval_fn_call(&audf("primLongFunc"), &[DfdlValue::Int(500)], &ctx).unwrap(),
            DfdlValue::Long(500)
        );
        // Boxed 64-bit `boxedLongFunc` widens 32-bit `Int(501)` to `DfdlValue::Long(501)`.
        // Exercises `java.lang.Long` boxed return type preservation.
        assert_eq!(
            eval_fn_call(&audf("boxedLongFunc"), &[DfdlValue::Int(501)], &ctx).unwrap(),
            DfdlValue::Long(501)
        );

        // `primDoubleFunc` parses lexical decimal string `"98.765"` into IEEE-754 `f64`.
        // Confirms string-to-double coercion for primitive `Double` UDF parameters.
        assert_eq!(
            eval_fn_call(
                &audf("primDoubleFunc"),
                &[DfdlValue::String(String::from("98.765"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Double(98.765)
        );
        // `boxedDoubleFunc` promotes integer `42` to `DfdlValue::Double(42.0)`.
        // Verifies numeric `Int -> Double` promotion for boxed `java.lang.Double` UDFs.
        assert_eq!(
            eval_fn_call(&audf("boxedDoubleFunc"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Double(42.0)
        );
        // `primFloatFunc` parses lexical decimal string `"2.5"` into IEEE-754 `f32`.
        // Ensures 32-bit float variant (`DfdlValue::Float`) is preserved rather than promoted to `Double`.
        assert_eq!(
            eval_fn_call(
                &audf("primFloatFunc"),
                &[DfdlValue::String(String::from("2.5"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Float(2.5)
        );
        // `boxedFloatFunc` promotes integer `10` to `DfdlValue::Float(10.0)`.
        // Confirms `java.lang.Float` boxed UDF return preserves `DfdlValue::Float`.
        assert_eq!(
            eval_fn_call(&audf("boxedFloatFunc"), &[DfdlValue::Int(10)], &ctx).unwrap(),
            DfdlValue::Float(10.0)
        );
        // Numeric `1` coerces to `Boolean(true)` in `primBooleanFunc`.
        // Mirrors Scala/Java boolean UDF coercion rules for integer `1`.
        assert_eq!(
            eval_fn_call(&audf("primBooleanFunc"), &[DfdlValue::Int(1)], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Numeric `0` coerces to `Boolean(false)` in `boxedBooleanFunc`.
        // Mirrors `java.lang.Boolean` UDF coercion rules for integer `0`.
        assert_eq!(
            eval_fn_call(&audf("boxedBooleanFunc"), &[DfdlValue::Int(0)], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // --- Section 2: Java BigDecimal / BigInteger & Simple Interop UDFs ---
        // Java `BigDecimal` interop UDF validates and normalizes `"123.456"` to `DfdlValue::Decimal`.
        // Preserves exact decimal representation as canonical string without float conversion.
        assert_eq!(
            eval_fn_call(
                &audf("javaBigDecimalFunc"),
                &[DfdlValue::String(String::from("123.456"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("123.456"))
        );
        // Java `BigInteger` interop UDF normalizes `"999999"` to `DfdlValue::Decimal`.
        // DFDL represents arbitrary-precision `xs:integer` values via `DfdlValue::Decimal`.
        assert_eq!(
            eval_fn_call(
                &audf("javaBigIntegerFunc"),
                &[DfdlValue::String(String::from("999999"))],
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("999999"))
        );

        // Zero-argument `sayHello` UDF returns the fixed `"Hello"` greeting.
        // Verifies zero-arity dispatch for `http://example.com/scala/sudfs`.
        assert_eq!(
            eval_fn_call(&sudf("sayHello"), &[], &ctx).unwrap(),
            DfdlValue::String(String::from("Hello"))
        );
        // `addBoxed` sums two boxed `Int` operands (`10 + 20 = 30`).
        // Verifies two-argument `http://example.com/scala/iudfs` boxed integer addition.
        assert_eq!(
            eval_fn_call(
                &udf("addBoxed"),
                &[DfdlValue::Int(10), DfdlValue::Int(20)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(30)
        );
        // `addPrimitive` parses numeric string arguments into integers before summing (`"15" + 5 = 20`).
        // Also exercises mixed `String` + `Long` coercion down to `DfdlValue::Int`.
        assert_eq!(
            eval_fn_call(
                &udf("addPrimitive"),
                &[DfdlValue::String(String::from("15")), DfdlValue::Long(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(20)
        );
        // Non-numeric boolean input cannot coerce to an integer operand and must error.
        // Ensures `Boolean(true)` is never implicitly converted to `1` in integer UDFs.
        assert!(eval_fn_call(
            &udf("addPrimitive"),
            &[DfdlValue::Boolean(true), DfdlValue::Int(5)],
            &ctx
        )
        .is_err());

        // --- Section 3: Standard XPath & DFDL Built-ins ---
        // XPath `fn:compare("a", "b")` returns `-1` when the first codepoint sequence precedes the second.
        // Uses Unicode codepoint ordering (`U+0061 < U+0062`).
        assert_eq!(
            eval_fn_call(
                &QName::local("compare"),
                &[
                    DfdlValue::String(String::from("a")),
                    DfdlValue::String(String::from("b"))
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(-1)
        );
        // XPath `fn:compare("a", "a")` returns `0` for codepoint equality.
        // Returns `DfdlValue::Int(0)` rather than `Long(0)` for compatibility with XPath integer expectations.
        assert_eq!(
            eval_fn_call(
                &QName::local("compare"),
                &[
                    DfdlValue::String(String::from("a")),
                    DfdlValue::String(String::from("a"))
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(0)
        );
        // XPath `fn:compare("b", "a")` returns `1` when the first codepoint sequence follows the second.
        // Uses Unicode codepoint ordering (`U+0062 > U+0061`).
        assert_eq!(
            eval_fn_call(
                &QName::local("compare"),
                &[
                    DfdlValue::String(String::from("b")),
                    DfdlValue::String(String::from("a"))
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(1)
        );

        // XPath zero-argument boolean constant constructor `fn:true()` returns `Boolean(true)`.
        // Required in XPath because bare `true` is parsed as an element step `./true`.
        assert_eq!(
            eval_fn_call(&QName::local("true"), &[], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // XPath zero-argument boolean constant constructor `fn:false()` returns `Boolean(false)`.
        // Required in XPath because bare `false` is parsed as an element step `./false`.
        assert_eq!(
            eval_fn_call(&QName::local("false"), &[], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // `dfdl:occursIndex()` reflects the 1-based array index (`7`) from `ExprContext`.
        // DFDL §18.5.3 specifies 1-based indexing for array elements.
        assert_eq!(
            eval_fn_call(&dfdl("occursIndex"), &[], &ctx).unwrap(),
            DfdlValue::Long(7)
        );
        // Zero-arg `dfdlx:currentPosition()` returns the raw 0-based bit offset (`0` on default context).
        assert_eq!(
            eval_fn_call(&dfdlx("currentPosition"), &[], &ctx).unwrap(),
            DfdlValue::Long(0)
        );
        // With an explicit unit (`"bits"` or `"bytes"`), `currentPosition` converts 0-based bit offset to 1-based position:
        // bit 0 -> bit 1 / byte 1; bit 1 -> bit 2 / byte 1; bit 9 -> bit 10 / byte 2.
        for (pos, exp_bits, exp_bytes) in [(0usize, 1i64, 1i64), (1, 2, 1), (9, 10, 2)] {
            // Configure a context positioned at `pos` bits from start of stream.
            let pos_ctx = ExprContext::new(None, &path, &[]).with_current_bit_pos(pos);
            // Assert `"bits"` unit returns `pos + 1` (1-based bit address).
            assert_eq!(
                eval_fn_call(
                    &dfdlx("currentPosition"),
                    &[DfdlValue::String("bits".into())],
                    &pos_ctx
                )
                .unwrap(),
                DfdlValue::Long(exp_bits)
            );
            // Assert `"bytes"` unit returns `(pos / 8) + 1` (1-based byte address).
            assert_eq!(
                eval_fn_call(
                    &dfdlx("currentPosition"),
                    &[DfdlValue::String("bytes".into())],
                    &pos_ctx
                )
                .unwrap(),
                DfdlValue::Long(exp_bytes)
            );
        }
        // Unsupported unit `"characters"` must be rejected by `dfdlx:currentPosition`.
        // Character length varies by encoding, so Daffodil restricts `currentPosition` to `"bits"`/`"bytes"`.
        let pos_ctx = ExprContext::new(None, &path, &[]).with_current_bit_pos(0);
        assert!(eval_fn_call(
            &dfdlx("currentPosition"),
            &[DfdlValue::String("characters".into())],
            &pos_ctx
        )
        .is_err());

        // `fn:count('')`: a single empty-string item is still a 1-element sequence (`Long(1)`).
        // Empty string is an atomic value, not an empty sequence.
        assert_eq!(
            eval_fn_call(
                &QName::local("count"),
                &[DfdlValue::String(String::new())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(1)
        );
        // Zero-arg `fn:count()` violates XPath arity `(1, 1)` and returns `SchemaDefinition`.
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[], &ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `fn:count(42)` returns `Long(1)` for a single integer item.
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[DfdlValue::Int(42)], &ctx).unwrap(),
            DfdlValue::Long(1)
        );
        // Verify repeated 0-arg `fn:count()` consistently returns a Schema Definition Error.
        assert_eq!(
            eval_fn_call(&QName::local("count"), &[], &ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies bitwise extension operations (`bitAnd`, `bitOr`, `bitXor`, `bitNot`, `leftShift`,
    /// `rightShift`) across signed/unsigned integer subtypes and signedness/shift-count constraints.
    ///
    /// Confirms that binary bitwise operations return `xs:long` or `xs:unsignedLong` when signedness
    /// matches and raise `DFDLErrorKind::SchemaDefinition` on mixed signed/unsigned pairs, while
    /// unary `bitNot` and shifts preserve the concrete operand width (`8`, `16`, `32`, or `64` bits)
    /// and reject negative shift counts.
    ///
    /// # Type & Width Semantics
    /// - Binary operations (`bitAnd`, `bitOr`, `bitXor`): require matching signedness across both
    ///   operands (widening signed operands to `Long`, unsigned operands to `UnsignedLong`).
    /// - Unary `bitNot`: flips all bits within the operand's exact bit width (8/16/32/64-bit)
    ///   without promoting signedness or width.
    /// - Shifts (`leftShift`, `rightShift`): preserve the left operand's concrete type and reject
    ///   shift counts `` `< 0` ``.
    ///
    /// # Test Matrix
    /// - `dfdlx:bitAnd` / `bitOr` / `bitXor`: signed `Long` pairs, unsigned `UnsignedLong` pairs,
    ///   and mixed signed/unsigned pair SDE rejection.
    /// - `dfdlx:bitNot`: bitwise complement across all 8 integer subtypes (`Byte`, `Short`, `Int`,
    ///   `Long`, `UnsignedByte`, `UnsignedShort`, `UnsignedInt`, `UnsignedLong`).
    /// - `dfdlx:leftShift` / `rightShift`: subtype preservation (`Short`, `UnsignedShort`,
    ///   `UnsignedInt`, `UnsignedLong`) and negative shift count rejection (`shift < 0`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_bitwise_all_variants() {
        // Arrange: create an empty evaluation context and `dfdlx:` QName helper.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdlx = |local: &str| QName::new(local, Some(String::from("dfdlx")), None);

        // `dfdlx:bitAnd` on two signed `Long` operands (`0b1100 & 0b1010 = 0b1000`).
        // Matching signedness preserves `DfdlValue::Long`.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitAnd"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b1000)
        );
        // `dfdlx:bitAnd` on two `UnsignedLong` operands preserves `UnsignedLong` return type.
        // Unsigned mask `0b1100 & 0b1010` yields `UnsignedLong(0b1000)`.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitAnd"),
                &[
                    DfdlValue::UnsignedLong(0b1100),
                    DfdlValue::UnsignedLong(0b1010)
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0b1000)
        );
        // Mixing `Long` (signed) and `UnsignedLong` (unsigned) in `bitAnd` must produce a Schema Definition Error.
        // DFDL extension bitwise ops prohibit implicit signed/unsigned coercion.
        let err_and = eval_fn_call(
            &dfdlx("bitAnd"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_and.kind, DFDLErrorKind::SchemaDefinition);

        // `dfdlx:bitOr` on two signed `Long` operands (`0b1100 | 0b1010 = 0b1110`).
        // Matching signedness yields `DfdlValue::Long`.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitOr"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b1110)
        );
        // `dfdlx:bitOr` on two `UnsignedLong` operands preserves `UnsignedLong`.
        // Unsigned union `0b1100 | 0b1010` yields `UnsignedLong(0b1110)`.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitOr"),
                &[
                    DfdlValue::UnsignedLong(0b1100),
                    DfdlValue::UnsignedLong(0b1010)
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0b1110)
        );
        // Mixed signed/unsigned operands in `bitOr` must fail with `SchemaDefinition`.
        // Prevents ambiguous sign-extension or unsigned widening during bitwise OR.
        let err_or = eval_fn_call(
            &dfdlx("bitOr"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_or.kind, DFDLErrorKind::SchemaDefinition);

        // `dfdlx:bitXor` on two signed `Long` operands (`0b1100 ^ 0b1010 = 0b0110`).
        // Matching signedness returns `DfdlValue::Long`.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitXor"),
                &[DfdlValue::Long(0b1100), DfdlValue::Long(0b1010)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(0b0110)
        );
        // `dfdlx:bitXor` on two `UnsignedLong` operands preserves `UnsignedLong`.
        // Matching unsignedness returns `DfdlValue::UnsignedLong`.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitXor"),
                &[
                    DfdlValue::UnsignedLong(0b1100),
                    DfdlValue::UnsignedLong(0b1010)
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0b0110)
        );
        // Mixed signed/unsigned operands in `bitXor` must fail with `SchemaDefinition`.
        // Mirrors the same strict signedness-equality check as `bitAnd` and `bitOr`.
        let err_xor = eval_fn_call(
            &dfdlx("bitXor"),
            &[DfdlValue::Long(0b1100), DfdlValue::UnsignedLong(0b1010)],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_xor.kind, DFDLErrorKind::SchemaDefinition);

        // `dfdlx:bitNot` on 8-bit signed `Byte(0x0F)` yields two's-complement `-16` (`0xF0_i8`).
        // Preserves 8-bit signed width without widening to 64-bit.
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Byte(0x0F)], &ctx).unwrap(),
            DfdlValue::Byte(-16)
        );
        // `dfdlx:bitNot` on 16-bit signed `Short(0x00FF)` yields `!0x00FF_i16` (`-256`).
        // Preserves 16-bit signed width.
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Short(0x00FF)], &ctx).unwrap(),
            DfdlValue::Short(!0x00FF)
        );
        // `dfdlx:bitNot` on 32-bit signed `Int(0x0000_FFFF)` yields `!0x0000_FFFF_i32` (`-65536`).
        // Preserves 32-bit signed width.
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::Int(0x0000_FFFF)], &ctx).unwrap(),
            DfdlValue::Int(!0x0000_FFFF)
        );
        // `dfdlx:bitNot` on 64-bit signed `Long(0x0000_0000_FFFF_FFFF)` yields `!0x0000_0000_FFFF_FFFF_i64`.
        // Preserves 64-bit signed width.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitNot"),
                &[DfdlValue::Long(0x0000_0000_FFFF_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(!0x0000_0000_FFFF_FFFF)
        );
        // Unsigned 8-bit `UnsignedByte(0x0F)` inverts to `0xF0` (`240`) within `u8`.
        // Does not sign-extend upper bits.
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::UnsignedByte(0x0F)], &ctx).unwrap(),
            DfdlValue::UnsignedByte(0xF0)
        );
        // Unsigned 16-bit `UnsignedShort(0x00FF)` inverts to `0xFF00` within `u16`.
        // Preserves 16-bit unsigned domain.
        assert_eq!(
            eval_fn_call(&dfdlx("bitNot"), &[DfdlValue::UnsignedShort(0x00FF)], &ctx).unwrap(),
            DfdlValue::UnsignedShort(0xFF00)
        );
        // Unsigned 32-bit `UnsignedInt(0x0000_FFFF)` inverts to `0xFFFF_0000` within `u32`.
        // Preserves 32-bit unsigned domain.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitNot"),
                &[DfdlValue::UnsignedInt(0x0000_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(0xFFFF_0000)
        );
        // Unsigned 64-bit `UnsignedLong(0x0000_0000_FFFF_FFFF)` inverts to `0xFFFF_FFFF_0000_0000` within `u64`.
        // Preserves 64-bit unsigned domain.
        assert_eq!(
            eval_fn_call(
                &dfdlx("bitNot"),
                &[DfdlValue::UnsignedLong(0x0000_0000_FFFF_FFFF)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(0xFFFF_FFFF_0000_0000)
        );

        // `dfdlx:leftShift` preserves `Short` subtype (`1 << 3 = 8` in 16-bit signed width).
        // Shift amount (`Int(3)`) does not widen the left operand's type.
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::Short(1), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(8)
        );
        // `dfdlx:leftShift` preserves `UnsignedShort` subtype (`1 << 3 = 8` in 16-bit unsigned width).
        // Shift amount (`Int(3)`) stays within `[0, 15]`.
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::UnsignedShort(1), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(8)
        );
        // `dfdlx:leftShift` preserves `UnsignedInt` subtype (`1 << 4 = 16` in 32-bit unsigned width).
        // Signed shift count `Int(4)` is valid for unsigned left operand.
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::UnsignedInt(1), DfdlValue::Int(4)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(16)
        );
        // `dfdlx:leftShift` preserves `UnsignedLong` subtype (`1 << 5 = 32` in 64-bit unsigned width).
        // Confirms 64-bit unsigned shift does not narrow or change signedness.
        assert_eq!(
            eval_fn_call(
                &dfdlx("leftShift"),
                &[DfdlValue::UnsignedLong(1), DfdlValue::Int(5)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(32)
        );

        // `dfdlx:rightShift` preserves `Short` subtype (`16 >> 2 = 4`, arithmetic right shift).
        // Preserves 16-bit signed type on positive value.
        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::Short(16), DfdlValue::Int(2)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Short(4)
        );
        // `dfdlx:rightShift` preserves `UnsignedShort` subtype (`16 >> 2 = 4`, logical right shift).
        // Zero-fills high bits in 16-bit unsigned width.
        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::UnsignedShort(16), DfdlValue::Int(2)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedShort(4)
        );
        // `dfdlx:rightShift` preserves `UnsignedInt` subtype (`32 >> 3 = 4`).
        // Zero-fills high bits in 32-bit unsigned width.
        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::UnsignedInt(32), DfdlValue::Int(3)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedInt(4)
        );
        // `dfdlx:rightShift` preserves `UnsignedLong` subtype (`64 >> 4 = 4`).
        // Zero-fills high bits in 64-bit unsigned width.
        assert_eq!(
            eval_fn_call(
                &dfdlx("rightShift"),
                &[DfdlValue::UnsignedLong(64), DfdlValue::Int(4)],
                &ctx
            )
            .unwrap(),
            DfdlValue::UnsignedLong(4)
        );

        // Negative shift counts are out of domain (`[0, bit_width - 1]`) for `leftShift` and must fail.
        // Guards against undefined/panicking negative shifts.
        assert!(eval_fn_call(
            &dfdlx("leftShift"),
            &[DfdlValue::Int(1), DfdlValue::Int(-1)],
            &ctx
        )
        .is_err());
        // Negative shift counts are out of domain (`[0, bit_width - 1]`) for `rightShift` and must fail.
        // Guards against undefined/panicking negative shifts.
        assert!(eval_fn_call(
            &dfdlx("rightShift"),
            &[DfdlValue::Int(1), DfdlValue::Int(-1)],
            &ctx
        )
        .is_err());
    }

    /// Verifies `replace` function namespace gating, Java UDF string replacement, and arity errors.
    ///
    /// DFDL 1.0 §18.5 excludes `fn:replace` from the required XPath subset; therefore `fn:replace`,
    /// `dfdl:replace`, and unbound prefixes must all raise `DFDLErrorKind::SchemaDefinition`, while
    /// the TDML Java UDF `urn:example:com:javaudfs:stringfunctions` `replace` succeeds with 3 args.
    ///
    /// # Test Matrix
    /// - `fn:replace`: rejected as unsupported in DFDL XPath subset (`SchemaDefinition`).
    /// - `str:replace` (`urn:example:com:javaudfs:stringfunctions`): replaces all occurrences of `"a"`
    ///   with `"o"` in `"banana"` to yield `"bonono"`.
    /// - `dfdl:replace`: rejected as non-existent in DFDL standard namespace (`SchemaDefinition`).
    /// - `custom:replace`: rejected on unbound prefix resolution (`SchemaDefinition`).
    /// - `str:replace` with 2 args: rejected for missing 3rd replacement argument (`SchemaDefinition`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_replace_function_and_errors() {
        // Arrange: build a bare context without custom namespace bindings.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // `fn:replace` is outside the DFDL XPath 2.0 subset and must fail with `SchemaDefinition`.
        // Even with valid 3-argument regex replacement inputs, DFDL prohibits `fn:replace`.
        let qn_fn = QName::new("replace", Some(String::from("fn")), None);
        assert_eq!(
            eval_fn_call(
                &qn_fn,
                &[
                    DfdlValue::String(String::from("banana")),
                    DfdlValue::String(String::from("a")),
                    DfdlValue::String(String::from("o")),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // The TDML Java `stringfunctions` UDF performs literal substring replacement (`"banana"` -> `"bonono"`).
        // Construct pre-resolved QName for `urn:example:com:javaudfs:stringfunctions:replace`.
        let qn_udf = QName::with_namespace(
            "urn:example:com:javaudfs:stringfunctions",
            "replace",
            Some("str"),
        );
        // Act & Assert: 3-arg UDF call replaces every `"a"` with `"o"` to produce `"bonono"`.
        let res_rep = eval_fn_call(
            &qn_udf,
            &[
                DfdlValue::String(String::from("banana")),
                DfdlValue::String(String::from("a")),
                DfdlValue::String(String::from("o")),
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(res_rep, DfdlValue::String(String::from("bonono")));

        // `dfdl:replace` is not a standard DFDL 1.0 function and must fail with `SchemaDefinition`.
        let qn_dfdl = QName::new("replace", Some(String::from("dfdl")), None);
        // Verify calling `replace` in `DFDL_NS` raises `SchemaDefinition` rather than aliasing the UDF.
        let err_dfdl = eval_fn_call(
            &qn_dfdl,
            &[
                DfdlValue::String(String::from("abc")),
                DfdlValue::String(String::from("b")),
                DfdlValue::String(String::from("z")),
            ],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_dfdl.kind, DFDLErrorKind::SchemaDefinition);

        // Unbound prefix `custom:` fails namespace resolution with `SchemaDefinition`.
        let qn_invalid = QName::new("replace", Some(String::from("custom")), None);
        // Assert unresolved prefix produces `SchemaDefinition` before function dispatch.
        let err_pfx =
            eval_fn_call(&qn_invalid, &[DfdlValue::String(String::from("abc"))], &ctx).unwrap_err();
        assert_eq!(err_pfx.kind, DFDLErrorKind::SchemaDefinition);

        // Calling the 3-argument `str:replace` UDF with fewer than 3 arguments raises `SchemaDefinition`.
        // Verify 2 arguments `(input, target)` fails arity validation cleanly.
        let err_argc = eval_fn_call(
            &qn_udf,
            &[
                DfdlValue::String(String::from("abc")),
                DfdlValue::String(String::from("b")),
            ],
            &ctx,
        )
        .unwrap_err();
        assert_eq!(err_argc.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies `xs:hexBinary` and `dfdl:hexBinary` constructors across `HexBinary`, integer
    /// subtypes, and hexadecimal lexical strings.
    ///
    /// Confirms identity pass-through for `HexBinary`, big-endian byte encoding for `dfdl:hexBinary`
    /// on integers (`Byte`, `UnsignedByte`, `Short`, `UnsignedShort`, `Int`), rejection of integer
    /// arguments by `xs:hexBinary`, and rejection of odd-length or non-hexadecimal strings.
    ///
    /// # Test Matrix
    /// - Identity pass-through: `xs:hexBinary(hex)` and `dfdl:hexBinary(hex)` preserve bytes.
    /// - `dfdl:hexBinary` integer encoding: big-endian 1-byte (`Byte`, `UnsignedByte`), 2-byte
    ///   (`Short`, `UnsignedShort`), and 4-byte (`Int`) output.
    /// - `xs:hexBinary` integer rejection: integer operands are prohibited per DFDL §18.2 / XML Schema.
    /// - Hexadecimal string decoding: even-length lowercase `"deadbeef"` succeeds; odd-length
    ///   `"abc"` and non-hex `"abz"` fail lexical validation.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_hexbinary_constructor_variants() {
        // Arrange: create empty context and QNames for `dfdl:hexBinary` and `xs:hexBinary`.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdl_hb = QName::new("hexBinary", Some(String::from("dfdl")), None);
        let xs_hb = QName::new("hexBinary", Some(String::from("xs")), None);

        // Identity pass-through: `xs:hexBinary` returns an existing `HexBinary` byte vector unchanged.
        let orig_hex = DfdlValue::HexBinary(alloc::vec![0x12, 0x34]);
        assert_eq!(
            eval_fn_call(&xs_hb, core::slice::from_ref(&orig_hex), &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );
        // Identity pass-through: `dfdl:hexBinary` likewise returns `HexBinary` unchanged.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[orig_hex], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );

        // `dfdl:hexBinary` encodes signed 8-bit `Byte(0x42)` into 1 big-endian byte `[0x42]`.
        // Preserves single-byte width for `xs:byte`.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Byte(0x42)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x42])
        );
        // `dfdl:hexBinary` encodes unsigned 8-bit `UnsignedByte(0x99)` into 1 byte `[0x99]`.
        // High bit set (`0x99 = 153`) remains a single unsigned byte without sign-extension.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::UnsignedByte(0x99)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x99])
        );
        // `dfdl:hexBinary` encodes signed 16-bit `Short(0x1234)` into big-endian `[0x12, 0x34]`.
        // Most significant byte precedes least significant byte per DFDL §18.5.3.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Short(0x1234)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34])
        );
        // `dfdl:hexBinary` encodes unsigned 16-bit `UnsignedShort(0xABCD)` into big-endian `[0xAB, 0xCD]`.
        // High bit set (`0xABCD`) stays 2 bytes rather than expanding to 4 bytes.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::UnsignedShort(0xABCD)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xAB, 0xCD])
        );
        // `dfdl:hexBinary` encodes signed 32-bit `Int(0x12345678)` into 4 big-endian bytes.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Int(0x12345678)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x12, 0x34, 0x56, 0x78])
        );
        // `xs:hexBinary` forbids integer operands per DFDL §18.2 and XML Schema lexical rules.
        // Only `dfdl:hexBinary` accepts numeric types; `xs:hexBinary` requires hex strings or `HexBinary`.
        assert!(eval_fn_call(&xs_hb, &[DfdlValue::Byte(0x42)], &ctx).is_err());

        // Even-length lowercase hex string `"deadbeef"` decodes into raw octets `[0xDE, 0xAD, 0xBE, 0xEF]`.
        // Case-insensitive hex parsing handles `'a'..='f'` and `'A'..='F'` identically.
        assert_eq!(
            eval_fn_call(&xs_hb, &[DfdlValue::String(String::from("deadbeef"))], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xDE, 0xAD, 0xBE, 0xEF])
        );

        // Odd-length hex string `"abc"` (3 nibbles) fails XML Schema `xs:hexBinary` even-digit constraint.
        assert!(eval_fn_call(&xs_hb, &[DfdlValue::String(String::from("abc"))], &ctx).is_err());
        // Non-hexadecimal character `'z'` in `"abz"` fails lexical validation.
        assert!(eval_fn_call(&xs_hb, &[DfdlValue::String(String::from("abz"))], &ctx).is_err());
    }

    /// Verifies DFDL range-checking predicates `dfdl:checkRangeInclusive` and
    /// `dfdl:checkRangeExclusive` across interior, boundary, out-of-range, and non-numeric inputs.
    ///
    /// Confirms closed interval `` `[min, max]` `` semantics for `checkRangeInclusive`, open interval
    /// `` `(min, max)` `` semantics for `checkRangeExclusive`, and rejection of non-numeric strings.
    ///
    /// # Preconditions & Semantics
    /// - Arguments are `(value, min, max)`, all required to be numeric types (no implicit
    ///   string-to-number coercion per DFDL §18.5.3).
    /// - `checkRangeInclusive(v, lo, hi)` evaluates `` `lo <= v && v <= hi` ``.
    /// - `checkRangeExclusive(v, lo, hi)` evaluates `` `lo < v && v < hi` ``.
    ///
    /// # Test Matrix
    /// - `dfdl:checkRangeInclusive(val, min, max)`: returns `true` for interior (`5`), lower
    ///   endpoint (`1`), and upper endpoint (`10`); returns `false` below `min` (`0`).
    /// - `dfdl:checkRangeExclusive(val, min, max)`: returns `true` for strict interior (`5`);
    ///   returns `false` on both lower (`1`) and upper (`10`) endpoints.
    /// - Type enforcement: string candidate `"5"` does not implicitly coerce and raises an error.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[test]
    fn test_check_range_inclusive_exclusive() {
        // Arrange: bare evaluation context.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // `dfdl:checkRangeInclusive`: strict interior value `5` in `[1, 10]` returns `true`.
        let qn_inc = QName::new("checkRangeInclusive", Some(String::from("dfdl")), None);
        // Assert: `1 <= 5 <= 10` evaluates to `Boolean(true)`.
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(5), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Lower endpoint equality (`1 == 1`) is included under closed-interval `[1, 10]` semantics.
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(1), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Upper endpoint equality (`10 == 10`) is included under closed-interval `[1, 10]` semantics.
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(10), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Out-of-range value `0 < 1` returns `Boolean(false)`.
        assert_eq!(
            eval_fn_call(
                &qn_inc,
                &[DfdlValue::Int(0), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // `dfdl:checkRangeExclusive`: strict interior value `5` in `(1, 10)` returns `true`.
        let qn_exc = QName::new("checkRangeExclusive", Some(String::from("dfdl")), None);
        // Assert: `1 < 5 < 10` evaluates to `Boolean(true)`.
        assert_eq!(
            eval_fn_call(
                &qn_exc,
                &[DfdlValue::Int(5), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Lower endpoint equality (`1 == 1`) is excluded under open-interval `(1, 10)` semantics.
        assert_eq!(
            eval_fn_call(
                &qn_exc,
                &[DfdlValue::Int(1), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        // Upper endpoint equality (`10 == 10`) is excluded under open-interval `(1, 10)` semantics.
        assert_eq!(
            eval_fn_call(
                &qn_exc,
                &[DfdlValue::Int(10), DfdlValue::Int(1), DfdlValue::Int(10)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // String-typed candidate value `"5"` cannot coerce implicitly to numeric and must error.
        assert!(eval_fn_call(
            &qn_inc,
            &[
                DfdlValue::String(String::from("5")),
                DfdlValue::Int(1),
                DfdlValue::Int(10)
            ],
            &ctx
        )
        .is_err());
    }

    /// Verifies `fn:round-half-to-even` banker's rounding across ties, positive/negative decimal
    /// precisions, and IEEE-754 `NaN` propagation.
    ///
    /// Confirms midpoint values (`2.5`, `3.5`) round to the nearest even integer (`2.0`, `4.0`),
    /// positive precision scales fractional digits, negative precision rounds tens/powers of ten,
    /// and `Double(NaN)` propagates without error.
    ///
    /// # Test Matrix
    /// - 1-arg ties at precision 0: `2.5` rounds to even `2.0`, `3.5` rounds to even `4.0`.
    /// - 2-arg positive precision (`2`): `2.555` rounds to `2.56`.
    /// - 2-arg negative precision (`-1`): `35.0` rounds to nearest even ten (`40.0`).
    /// - Special float value: `f64::NAN` propagates as `DfdlValue::Double(NaN)`.
    ///
    /// # Rounding Semantics
    /// - Precision `p = 0` (omitted): rounds to nearest integer, breaking `.5` ties toward the
    ///   even integer (`2.5` -> `2.0`, `3.5` -> `4.0`).
    /// - Positive precision `` `p > 0` ``: scales by `` `10^p` `` before banker's rounding (`2.555` -> `2.56`).
    /// - Negative precision `` `p < 0` ``: rounds to nearest multiple of `` `10^(-p)` `` (`35.0` -> `40.0`).
    /// - IEEE-754 `NaN` returns `NaN` unchanged rather than erroring.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_round_half_to_even_precision_and_ties() {
        // Arrange: bare context and unprefixed `round-half-to-even` QName (defaults to `fn:`).
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        let qn = QName::local("round-half-to-even");

        // Midpoint tie with even floor: `2.5` rounds down to even `2.0`.
        // Halfway between `2` and `3`, banker's rounding selects even `2.0`.
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(2.5)], &ctx).unwrap(),
            DfdlValue::Double(2.0)
        );
        // Midpoint tie with odd floor: `3.5` rounds up to even `4.0`.
        // Halfway between `3` and `4`, banker's rounding selects even `4.0`.
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(3.5)], &ctx).unwrap(),
            DfdlValue::Double(4.0)
        );

        // Positive precision `2` scales by `10^2` and rounds `2.555` up to the even hundredth `2.56`.
        // Scaled value `255.5` is equidistant from `255` and `256`, selecting even `256`.
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(2.555), DfdlValue::Int(2)], &ctx).unwrap(),
            DfdlValue::Double(2.56)
        );

        // Negative precision `-1` rounds `35.0` to the nearest even multiple of `10` (`40.0`).
        // Scaled value `3.5` selects even `4`, yielding `4 * 10 = 40.0`.
        assert_eq!(
            eval_fn_call(&qn, &[DfdlValue::Double(35.0), DfdlValue::Int(-1)], &ctx).unwrap(),
            DfdlValue::Double(40.0)
        );

        // IEEE-754 `NaN` must remain `Double(NaN)` per XPath F&O §6.4.5 rules.
        // Pattern-matches result because `NaN != NaN` under `PartialEq`.
        match eval_fn_call(&qn, &[DfdlValue::Double(f64::NAN)], &ctx).unwrap() {
            DfdlValue::Double(v) => assert!(v.is_nan()),
            other => panic!("expected Double(NaN), got {:?}", other),
        }
    }

    /// Verifies XPath date/time component extraction functions and lexical format error handling.
    ///
    /// Exercises `day-from-dateTime`, `hours-from-dateTime`, `minutes-from-dateTime`,
    /// `seconds-from-dateTime`, `minutes-from-time`, and `seconds-from-time`, verifying integral
    /// `xs:long` components vs `xs:decimal` seconds (preserving fractional `.5`) and invalid
    /// lexical rejection for `year-from-date` and `hours-from-time`.
    ///
    /// # Test Matrix
    /// - `xs:dateTime("2026-10-07T14:30:45.50")`: day `7`, hour `14`, minute `30` (`Long`),
    ///   and seconds `"45.5"` (`Decimal` with trailing fractional zero normalized away).
    /// - `xs:time("08:15:30")`: minute `15` (`Long`), seconds `"30"` (`Decimal`).
    /// - Malformed lexical strings (`"bad-date"`, `"bad-time"`): return errors cleanly.
    ///
    /// # Return Type Rules
    /// - Year, month, day, hours, and minutes extractors return `xs:integer` (`DfdlValue::Long`).
    /// - Seconds extractors (`seconds-from-dateTime`, `seconds-from-time`) return `xs:decimal`
    ///   (`DfdlValue::Decimal`), preserving fractional digits while stripping trailing zeros
    ///   (`.50` -> `"45.5"`).
    /// - Invalid ISO-8601 date/time strings fail lexical parsing instead of returning zero defaults.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_date_time_components_parsing_and_extraction() {
        // Arrange: bare context and valid ISO-8601 `xs:dateTime` value with fractional seconds.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        let dt_str = DfdlValue::DateTime("2026-10-07T14:30:45.50".into());

        // `fn:day-from-dateTime` returns `xs:integer` (`DfdlValue::Long(7)`).
        // Extracts the day-of-month component `07` from `"2026-10-07T14:30:45.50"`.
        assert_eq!(
            eval_fn_call(
                &QName::local("day-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(7)
        );
        // `fn:hours-from-dateTime` returns `DfdlValue::Long(14)`.
        // Extracts 24-hour clock hour `14` from `"2026-10-07T14:30:45.50"`.
        assert_eq!(
            eval_fn_call(
                &QName::local("hours-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(14)
        );
        // `fn:minutes-from-dateTime` returns `DfdlValue::Long(30)`.
        // Extracts minute component `30` from `"2026-10-07T14:30:45.50"`.
        assert_eq!(
            eval_fn_call(
                &QName::local("minutes-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(30)
        );
        // `fn:seconds-from-dateTime` returns `xs:decimal`; trailing `.50` zero is stripped to `"45.5"`.
        // Canonical decimal formatting drops trailing fractional zeros while preserving exact `.5`.
        assert_eq!(
            eval_fn_call(
                &QName::local("seconds-from-dateTime"),
                core::slice::from_ref(&dt_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("45.5"))
        );

        // `fn:minutes-from-time` extracts `Long(15)` from `xs:time("08:15:30")`.
        let tm_str = DfdlValue::Time("08:15:30".into());
        assert_eq!(
            eval_fn_call(
                &QName::local("minutes-from-time"),
                core::slice::from_ref(&tm_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Long(15)
        );
        // `fn:seconds-from-time` returns `Decimal("30")` per XPath 2.0 return type signature.
        // Note: whole-number seconds still return `Decimal` rather than `Long`.
        assert_eq!(
            eval_fn_call(
                &QName::local("seconds-from-time"),
                core::slice::from_ref(&tm_str),
                &ctx
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("30"))
        );

        // Malformed `xs:date` (`"bad-date"`) must return an error rather than a default year.
        assert!(eval_fn_call(
            &QName::local("year-from-date"),
            &[DfdlValue::Date("bad-date".into())],
            &ctx
        )
        .is_err());
        // Malformed `xs:time` (`"bad-time"`) must return an error rather than a default hour.
        assert!(eval_fn_call(
            &QName::local("hours-from-time"),
            &[DfdlValue::Time("bad-time".into())],
            &ctx
        )
        .is_err());
    }

    /// Verifies `dfdlx:lookAhead` evaluation branches: missing callback, argument type validation,
    /// `u64` vs `Decimal` (`` `> u64::MAX` ``) output promotion, and the 512-bit lookahead limit.
    ///
    /// Confirms `DFDLErrorKind::SchemaDefinition` when no lookahead callback is attached, when
    /// offsets/sizes are non-integer, or when `` `bitOffset + bitSize > 512` ``, and validates lossless
    /// `UnsignedLong` vs `Decimal` representation of `u128` lookahead results.
    ///
    /// # Test Matrix
    /// - Missing `lookahead` callback on `ExprContext`: returns `SchemaDefinition`.
    /// - Non-integer `bitOffset` (`"abc"`): returns `SchemaDefinition` (no implicit string coercion).
    /// - Callback returning `42` (`` `<= u64::MAX` ``): returns `DfdlValue::UnsignedLong(42)`.
    /// - Callback returning `` `(u64::MAX as u128) + 10` ``: promotes to `DfdlValue::Decimal`.
    /// - Lookahead window `500 + 20 = 520` bits: exceeds 512-bit maximum and returns `SchemaDefinition`.
    ///
    /// # Bitstream & Promotion Rules
    /// - `dfdlx:lookAhead($bitOffset, $bitSize)` reads up to 512 bits ahead from the current parse
    ///   bit position via the `ExprContext::lookahead` callback.
    /// - Both `$bitOffset` and `$bitSize` must be integer types and satisfy
    ///   `` `bitOffset + bitSize <= 512` ``.
    /// - Values fitting in `u64` return `DfdlValue::UnsignedLong`; larger `u128` payloads promote
    ///   losslessly to `DfdlValue::Decimal`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_lookahead_evaluation_branches() {
        // Arrange: root path and `dfdlx:lookAhead` QName.
        let path = InfosetPath::root();
        let dfdlx_la = QName::new("lookAhead", Some(String::from("dfdlx")), None);

        // Missing lookahead callback (e.g., outside parser bitstream context) must fail with `SchemaDefinition`.
        // Lookahead is illegal during unparsing or standalone expression evaluation without a bitstream reader.
        let ctx_no_la = ExprContext::new(None, &path, &[]);
        let err_no_la = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::Int(0), DfdlValue::Int(8)],
            &ctx_no_la,
        )
        .unwrap_err();
        assert_eq!(err_no_la.kind, DFDLErrorKind::SchemaDefinition);

        // Non-integer `bitOffset` string `"abc"` must fail with `SchemaDefinition` rather than coercing.
        // Attach a dummy callback so validation reaches argument type checking.
        let cb_dummy = |_off: usize, _bits: usize| -> DFDLResult<u128> { Ok(0) };
        let ctx_dummy =
            ExprContext::new(None, &path, &[]).with_lookahead(Some(&cb_dummy));
        let err_non_int = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::String(String::from("abc")), DfdlValue::Int(8)],
            &ctx_dummy,
        )
        .unwrap_err();
        assert_eq!(err_non_int.kind, DFDLErrorKind::SchemaDefinition);

        // Callback result `<= u64::MAX` (`42`) fits in `DfdlValue::UnsignedLong(42)`.
        // Avoids unnecessary `Decimal` heap allocation for standard `<= 64`-bit lookahead reads.
        let cb_small = |_off: usize, _bits: usize| -> DFDLResult<u128> { Ok(42) };
        let ctx_small =
            ExprContext::new(None, &path, &[]).with_lookahead(Some(&cb_small));
        assert_eq!(
            eval_fn_call(&dfdlx_la, &[DfdlValue::Int(0), DfdlValue::Int(8)], &ctx_small).unwrap(),
            DfdlValue::UnsignedLong(42)
        );

        // Callback result `> u64::MAX` (`u64::MAX + 10`) promotes to `DfdlValue::Decimal` to preserve full `u128` precision.
        // Verifies exact base-10 stringification (`18446744073709551615 + 10 = 18446744073709551625`).
        let cb_large =
            |_off: usize, _bits: usize| -> DFDLResult<u128> { Ok((u64::MAX as u128) + 10) };
        let ctx_large =
            ExprContext::new(None, &path, &[]).with_lookahead(Some(&cb_large));
        match eval_fn_call(&dfdlx_la, &[DfdlValue::Int(0), DfdlValue::Int(8)], &ctx_large).unwrap()
        {
            DfdlValue::Decimal(s) => assert!(s.contains("18446744073709551625")),
            other => panic!("Expected Decimal, got {:?}", other),
        }

        // Combined lookahead window `500 + 20 = 520` bits exceeds the 512-bit ceiling and yields `SchemaDefinition`.
        // Enforces Daffodil's bounded lookahead buffer guarantee.
        let err_dist = eval_fn_call(
            &dfdlx_la,
            &[DfdlValue::Int(500), DfdlValue::Int(20)],
            &ctx_small,
        )
        .unwrap_err();
        assert_eq!(err_dist.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies `dfdlx:trace` pass-through behavior and rejection of `fn:trace`, unprefixed
    /// `trace`, and unrecognized function names.
    ///
    /// Confirms that `dfdlx:trace` returns its first argument unchanged, while XPath `fn:trace`
    /// (excluded from DFDL 1.0 §18.5) and unknown function QNames produce
    /// `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Test Matrix
    /// - `dfdlx:trace(123)`: passes through `Int(123)` unchanged.
    /// - Unprefixed `trace(123)`: defaults to `FN_NS`, rejected with `SchemaDefinition`.
    /// - Explicit `fn:trace(123)`: explicitly rejected as outside DFDL subset (`SchemaDefinition`).
    /// - Unknown `nonExistentFunction()`: fails with `SchemaDefinition`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_trace_and_unsupported_function() {
        // Arrange: bare evaluation context.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // `dfdlx:trace` is a debugging pass-through that returns its value argument unmodified.
        let qn_trace = QName::new("trace", Some(String::from("dfdlx")), None);
        assert_eq!(
            eval_fn_call(&qn_trace, &[DfdlValue::Int(123)], &ctx).unwrap(),
            DfdlValue::Int(123)
        );

        // Unprefixed `trace` resolves to `fn:trace`, which is prohibited in DFDL expressions (`SchemaDefinition`).
        assert_eq!(
            eval_fn_call(&QName::local("trace"), &[DfdlValue::Int(123)], &ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // Explicit `fn:trace` is equally disallowed by DFDL §18.5 (`SchemaDefinition`).
        let qn_fn_trace = QName::new("trace", Some(String::from("fn")), None);
        let err_trace = eval_fn_call(&qn_fn_trace, &[DfdlValue::Int(123)], &ctx).unwrap_err();
        assert_eq!(err_trace.kind, DFDLErrorKind::SchemaDefinition);

        // Unknown local function name produces `DFDLErrorKind::SchemaDefinition`.
        let qn_unknown = QName::local("nonExistentFunction");
        let err_unknown = eval_fn_call(&qn_unknown, &[], &ctx).unwrap_err();
        assert_eq!(err_unknown.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies that `fn:exists` unwraps `dfdlx:trace` special-form wrappers when inspecting
    /// relative complex-element sibling paths.
    ///
    /// Constructs an infoset tree `/root/{child/leaf, cur}` and evaluates `fn:exists` from `/root/cur`
    /// over `dfdlx:trace(../child, 'traced')` (present complex element yielding `true`) and
    /// `dfdlx:trace(../missing, 'traced')` (absent sibling yielding `false`), ensuring path existence
    /// checks inspect the underlying AST path rather than failing to evaluate a complex element.
    ///
    /// # Path Inspection & Unwrapping Rules
    /// - Evaluating a complex element directly as a value fails because complex elements carry no
    ///   atomic value; `fn:exists` must inspect the AST argument before evaluation.
    /// - When the argument is `dfdlx:trace(inner_path, label)`, `fn:exists` unwraps the trace
    ///   wrapper and checks infoset node presence on `inner_path` (`../child` vs `../missing`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[test]
    fn test_exists_unwraps_trace_complex_path() {
        // Arrange: build `/root` containing complex `child` (with empty simple `leaf`) and sibling `cur`.
        let mut root = InfosetElement::complex(QName::local("root"));
        // Populate `child` with a child `leaf` so `../child` is a non-empty complex subtree.
        let mut child = InfosetElement::complex(QName::local("child"));
        child
            .try_add_child(InfosetNode::Element(InfosetElement::simple(
                QName::local("leaf"),
                ElementState::Empty,
            )))
            .unwrap();
        root.try_add_child(InfosetNode::Element(child)).unwrap();
        // Sibling `cur` serves as the evaluation context node (`..` resolves to `/root`).
        let cur = InfosetElement::complex(QName::local("cur"));
        root.try_add_child(InfosetNode::Element(cur)).unwrap();

        // Bind document and evaluate relative expressions from `/root/cur`.
        let mut doc = InfosetDocument::new();
        doc.root = Some(root);
        let cur_path = InfosetPath::parse("/root/cur");
        let mut ctx = ExprContext::new(Some(&doc), &cur_path, &[]);

        // Act & Assert: `fn:exists` unwraps `dfdlx:trace` and finds complex sibling `../child` (`true`).
        // Without AST unwrapping, `dfdlx:trace(../child, ...)` would try to atomize complex `child` and fail.
        let hit_ast = crate::expr::parse_expr("fn:exists(dfdlx:trace(../child, 'traced'))").unwrap();
        assert_eq!(eval_expr(&hit_ast, &mut ctx).unwrap(), DfdlValue::Boolean(true));

        // Act & Assert: `fn:exists` unwraps `dfdlx:trace` and reports absent sibling `../missing` (`false`).
        let miss_ast = crate::expr::parse_expr("fn:exists(dfdlx:trace(../missing, 'traced'))").unwrap();
        assert_eq!(eval_expr(&miss_ast, &mut ctx).unwrap(), DfdlValue::Boolean(false));
    }

    /// Verifies Wave 4A functions: `math:pow`, `dfdl:timeZoneFrom*`, `dfdl:containsDFDLEntities`,
    /// `dfdl:testBit`, `dfdl:setBits`, `dfdlx:doubleFromRawLong`/`doubleToRawLong`, `fn:dateTime(d, t)`,
    /// and `dfdl:byte` hex-literal constructors.
    ///
    /// Covers IEEE-754 / XPath `math:pow` edge cases (`pow(1, NaN) == 1`, `pow(NaN, 0) == 1`,
    /// signed zero negative odd exponent yielding `-inf`), 1-based LSB bit indexing in `testBit`/`setBits`,
    /// lossless `f64` raw-bit round-tripping, and DFDL `xNN` hex integer literal sign bounds.
    ///
    /// # Test Matrix
    /// - `math:pow`: positive/negative/fractional exponents, `1^NaN = 1`, `NaN^0 = 1`, `(-1)^inf = 1`,
    ///   `(-2)^0.5 = NaN`, `(-0.0)^(-3) = -inf`, `(+0.0)^(-2) = +inf`.
    /// - `dfdl:timeZoneFromDateTime` / `timeZoneFromDate`: `"+00:00"` extraction vs `""` for unzoned.
    /// - `dfdl:containsDFDLEntities`: detects `%NL;` while ignoring `%%` and trailing `%`.
    /// - `dfdl:testBit` / `dfdl:setBits`: 1-based LSB bit indexing, bit-0 error, 8-bit flag packing.
    /// - `dfdlx:doubleToRawLong` / `doubleFromRawLong`: lossless IEEE-754 64-bit representation.
    /// - `fn:dateTime(date, time)`: composes ISO date and time into `xs:dateTime`.
    /// - `dfdl:byte`: trims whitespace around `x7F` (`127`) and rejects signed overflow (`xD0`).
    ///
    /// # IEEE-754 & Bitwise Rules
    /// - `math:pow` follows IEEE-754 / XPath 3.0 `op:numeric` exceptions (`1^NaN = 1`, `NaN^0 = 1`,
    ///   `(-1)^+inf = 1`, signed zero parity for negative odd vs even exponents).
    /// - `dfdl:testBit($val, $bitPos)` indexes bits 1-based starting from the LSB (`bitPos = 1`),
    ///   rejecting `0` or out-of-range positions.
    /// - `dfdl:setBits(b1..b8)` packs 8 bit flags (`b1` as LSB `2^0`, `b8` as MSB `2^7`) into an
    ///   `xs:unsignedByte`.
    /// - `dfdl:byte("  x7F")` trims whitespace and parses `x`-prefixed hex literals within signed
    ///   `i8` bounds (`-128..=127`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_wave4a_dfdl_and_math_functions() {
        // Arrange: bare context and namespace QName helpers for `math:`, `dfdl:`, and `dfdlx:`.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let math_q = |local: &str| QName::new(local, Some(String::from("math")), None);
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);
        let dfdlx_q = |local: &str| QName::new(local, Some(String::from("dfdlx")), None);

        // Helper wrapping `math:pow` evaluation and extracting the `f64` payload.
        let pow = |b: f64, e: f64| -> f64 {
            match eval_fn_call(
                &math_q("pow"),
                &[DfdlValue::Double(b), DfdlValue::Double(e)],
                &ctx,
            )
            .unwrap()
            {
                DfdlValue::Double(v) => v,
                _ => 0.0,
            }
        };
        // Positive integer exponent: `2^3 == 8`.
        assert_eq!(pow(2.0, 3.0), 8.0);
        // Negative integer exponent: `2^-1 == 0.5`.
        assert_eq!(pow(2.0, -1.0), 0.5);
        // Fractional exponent: `4^0.5 == 2.0` within floating-point epsilon (`1e-12`).
        assert!((pow(4.0, 0.5) - 2.0).abs() < 1e-12);
        // IEEE-754 / XPath F&O 3.0 special rules: `1^NaN == 1`, `NaN^0 == 1`, `(-1)^+inf == 1`.
        // Verify `1.0^NaN` evaluates to `1.0` rather than propagating `NaN`.
        assert_eq!(pow(1.0, f64::NAN), 1.0);
        // Verify `NaN^0.0` evaluates to `1.0` per IEEE-754 `pow(x, +-0) = 1`.
        assert_eq!(pow(f64::NAN, 0.0), 1.0);
        // Verify `(-1.0)^(+inf)` evaluates to `1.0` per IEEE-754 / XPath `math:pow`.
        assert_eq!(pow(-1.0, f64::INFINITY), 1.0);
        // Negative base with odd integer exponent `-2^3 == -8`.
        assert_eq!(pow(-2.0, 3.0), -8.0);
        // Negative base with non-integer exponent `(-2)^0.5` produces `NaN` in reals.
        assert!(pow(-2.0, 0.5).is_nan());
        // Signed negative zero raised to negative odd integer yields `-infinity` (preserves sign bit).
        assert_eq!(pow(-0.0, -3.0), f64::NEG_INFINITY);
        // Zero raised to negative even integer yields `+infinity`.
        assert_eq!(pow(0.0, -2.0), f64::INFINITY);

        // `dfdl:timeZoneFromDateTime` extracts `"+00:00"` when an explicit offset is present.
        // DFDL §18.5.3 returns timezone offsets in ISO `+-HH:MM` format.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("timeZoneFromDateTime"),
                &[DfdlValue::DateTime("2014-01-01T00:02:30+00:00".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::String("+00:00".into())
        );
        // `dfdl:timeZoneFromDate` yields empty string `""` when no timezone qualifier exists.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("timeZoneFromDate"),
                &[DfdlValue::Date("2014-01-01".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::String(String::new())
        );

        // `dfdl:containsDFDLEntities` detects unescaped `%NL;` inside `"TEST%NL;TEST"`.
        // Used to verify whether a string literal requires DFDL entity decoding.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("containsDFDLEntities"),
                &[DfdlValue::String("TEST%NL;TEST".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // Escaped `%%` and an incomplete trailing `%` do not constitute DFDL entities (`false`).
        assert_eq!(
            eval_fn_call(
                &dfdl_q("containsDFDLEntities"),
                &[DfdlValue::String("%%plain%".into())],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // `dfdl:testBit` uses 1-based LSB-first indexing: for `5` (`0b101`), bit 1 (`2^0` place) is `true`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("testBit"),
                &[DfdlValue::Byte(5), DfdlValue::Int(1)],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
        // For `5` (`0b101`), bit 2 (`2^1` place) is `false`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("testBit"),
                &[DfdlValue::Byte(5), DfdlValue::Int(2)],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        // Bit position `0` is invalid because DFDL bit positions are 1-based (`[1..width]`).
        assert!(eval_fn_call(
            &dfdl_q("testBit"),
            &[DfdlValue::Byte(5), DfdlValue::Int(0)],
            &ctx,
        )
        .is_err());
        // `dfdl:setBits` packs 8 LSB-first bit flags `[1, 1, 0, 1, 0, 0, 0, 0]` into `UnsignedByte`:
        // bit 1 (1) + bit 2 (2) + bit 4 (8) = `0b0000_1011 = 11`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("setBits"),
                &[
                    // Bit 1 (LSB, weight 1): set.
                    DfdlValue::Int(1),
                    // Bit 2 (weight 2): set.
                    DfdlValue::Int(1),
                    // Bit 3 (weight 4): clear.
                    DfdlValue::Int(0),
                    // Bit 4 (weight 8): set.
                    DfdlValue::Int(1),
                    // Bits 5..=8 (upper nibble): clear.
                    DfdlValue::Int(0),
                    DfdlValue::Int(0),
                    DfdlValue::Int(0),
                    DfdlValue::Int(0),
                ],
                &ctx,
            )
            .unwrap(),
            DfdlValue::UnsignedByte(11)
        );

        // `dfdlx:doubleToRawLong` extracts raw IEEE-754 64-bit pattern (`0x3FF8_0000_0000_0000` for `1.5`).
        let bits_val = eval_fn_call(
            &dfdlx_q("doubleToRawLong"),
            &[DfdlValue::Double(1.5)],
            &ctx,
        )
        .unwrap();
        // `dfdlx:doubleFromRawLong` reconstructs the exact `f64` value (`1.5`) from its raw bit pattern.
        assert_eq!(
            eval_fn_call(&dfdlx_q("doubleFromRawLong"), &[bits_val], &ctx).unwrap(),
            DfdlValue::Double(1.5)
        );

        // `fn:dateTime(date, time)` combines compatible `xs:date` and `xs:time` values into `xs:dateTime`.
        // Joins `"1996-03-31"` and `"04:55:30"` with `'T'` separator.
        assert_eq!(
            eval_fn_call(
                &QName::local("dateTime"),
                &[
                    DfdlValue::Date("1996-03-31".into()),
                    DfdlValue::Time("04:55:30".into()),
                ],
                &ctx,
            )
            .unwrap(),
            DfdlValue::DateTime("1996-03-31T04:55:30".into())
        );

        // `dfdl:byte` parses `xNN` hex literals after trimming leading whitespace (`"  x7F"` -> `Byte(127)`).
        // DFDL §18.5.3 extends integer constructors with `x`-prefixed hexadecimal literals.
        let qn_dfdl_byte = QName::new("byte", Some(String::from("dfdl")), None);
        assert_eq!(
            eval_fn_call(&qn_dfdl_byte, &[DfdlValue::String("  x7F".into())], &ctx).unwrap(),
            DfdlValue::Byte(127)
        );
        // Signed `dfdl:byte` rejects `"xD0"` (`208 > i8::MAX`) rather than wrapping to `-48`.
        assert!(
            eval_fn_call(&qn_dfdl_byte, &[DfdlValue::String("xD0".into())], &ctx).is_err()
        );
    }

    /// Verifies Wave 4 constructor casts, `dfdl:hexBinary` width bucketing, `f32` banker's
    /// rounding, calendar cross-casting, `fn:not` EBV, and `fn:concat` float formatting.
    ///
    /// Covers `fn:local-name` / `fn:namespace-uri` on path expressions, `xs:integer` truncation vs
    /// `xs:nonNegativeInteger` validation, `dfdl:long`/`dfdl:unsignedLong` 64-bit overflow bounds,
    /// `dfdl:hexBinary` minimal signed two's-complement buckets and `` `> 128` ``-bit `Decimal` values,
    /// `f32` decimal fidelity in `fn:round-half-to-even`, and `fn:concat` `.0` whole-float formatting.
    ///
    /// # Test Matrix
    /// - Node inspection: `fn:local-name(/ex:root/ex:item)` yields `"item"`; `fn:namespace-uri`
    ///   yields `"http://example.com"`.
    /// - Integer constructors: `xs:integer` truncates toward zero; `xs:nonNegativeInteger(-5)` fails.
    /// - 64-bit overflow bounds: `dfdl:long(i64::MAX + 1)` and `dfdl:unsignedLong(u64::MAX + 1)` error.
    /// - `dfdl:hexBinary`: hex string, minimal signed 16-bit (`-2084` -> `0xF7DC`), promotion to
    ///   32-bit (`32768 > i16::MAX`), and arbitrary-precision `> 128`-bit `Decimal`.
    /// - `f32` rounding: avoids binary float midpoint drift on `3.455`, `3.00865`, `3.000065`.
    /// - Calendar cross-casts: `xs:date` <-> `xs:time` fail; `dateTime` -> `date` keeps TZ;
    ///   `date` -> `dateTime` appends `T00:00:00`.
    /// - EBV & stringification: `fn:not("false") == false`, `fn:not(hexBinary)` errors, and
    ///   `fn:concat(-5000.0, "Z") == "-5000.0Z"`.
    ///
    /// # Width Bucketing & Casting Rules
    /// - `dfdl:hexBinary` on signed integers selects the smallest standard signed width (`1`, `2`,
    ///   `4`, or `8` bytes) unless an explicit sized subtype (`Short`, `Int`) is supplied, and falls
    ///   back to arbitrary-precision big-endian division for large `Decimal` integers (`> u64::MAX`).
    /// - `fn:round-half-to-even` on `DfdlValue::Float` rounds using decimal-exact string parsing
    ///   so `f32` representation noise does not invert `.5` midpoint ties.
    /// - `xs:date` / `xs:time` are disjoint and cannot cross-cast, whereas `xs:dateTime` projects
    ///   to `xs:date` (keeping timezone) and `xs:date` promotes to `xs:dateTime` at `T00:00:00`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[test]
    fn test_wave4_constructors_rounding_and_ebv() {
        // Arrange: build an infoset `/ex:root/ex:item` bound to `http://example.com`.
        let mut doc = InfosetDocument::new();
        // Root complex element `ex:root` in namespace `http://example.com`.
        let mut root_elem = InfosetElement::complex(QName::with_namespace(
            "http://example.com",
            "root",
            Some("ex"),
        ));
        // Child simple element `ex:item` holding `Int(7)` in the same namespace.
        root_elem
            .try_add_child(crate::infoset::InfosetNode::Element(
                InfosetElement::simple(
                    QName::with_namespace("http://example.com", "item", Some("ex")),
                    ElementState::Value(DfdlValue::Int(7)),
                ),
            ))
            .unwrap();
        // Attach root and bind paths `/ex:root` (evaluation origin) and `/ex:root/ex:item` (target).
        doc.root = Some(root_elem);
        let root_path = InfosetPath::parse("/ex:root");
        let item_path = InfosetPath::parse("/ex:root/ex:item");
        let ctx = ExprContext::new(Some(&doc), &root_path, &[]);

        // `fn:local-name` extracts the unqualified local name `"item"` from the resolved infoset node.
        // Evaluates via `ExprAst::FnCall` so path resolution operates on the AST node rather than a pre-atomized value.
        // Strips the `ex:` prefix and returns only the local part `"item"`.
        assert_eq!(
            eval_expr(
                &ExprAst::FnCall {
                    name: QName::local("local-name"),
                    args: alloc::vec![ExprAst::Path(item_path.clone())],
                },
                &mut ExprContext::new(Some(&doc), &root_path, &[]),
            )
            .unwrap(),
            DfdlValue::String(String::from("item"))
        );
        // `fn:namespace-uri` extracts `"http://example.com"` from the resolved infoset node's QName.
        // Confirms namespace URI metadata is preserved on `InfosetElement` nodes during tree lookup.
        assert_eq!(
            eval_expr(
                &ExprAst::FnCall {
                    name: QName::local("namespace-uri"),
                    args: alloc::vec![ExprAst::Path(item_path)],
                },
                &mut ExprContext::new(Some(&doc), &root_path, &[]),
            )
            .unwrap(),
            DfdlValue::String(String::from("http://example.com"))
        );

        // Helpers for `xs:` XML Schema constructors and `dfdl:hexBinary`.
        let xs_q = |local: &str| QName::new(local, Some(String::from("xs")), None);
        let dfdl_hb = QName::new("hexBinary", Some(String::from("dfdl")), None);

        // `xs:integer` truncates positive `Float(45.4)` toward zero to `Decimal("45")`.
        // Note `xs:integer` maps to arbitrary-precision `DfdlValue::Decimal` rather than `i64`.
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::Float(45.4)], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("45"))
        );
        // `xs:integer` truncates negative lexical string `"-184.7"` toward zero (not floor `-185`) to `"-184"`.
        // Matches XPath 2.0 `xs:integer(xs:decimal(...))` truncation semantics.
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::String("-184.7".into())], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("-184"))
        );
        // `xs:integer` truncates negative `Decimal("-184.7")` toward zero to `Decimal("-184")`.
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::Decimal("-184.7".into())], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("-184"))
        );
        // Non-numeric lexical string `"forty-eight"` fails `xs:integer` validation.
        assert!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::String("forty-eight".into())], &ctx)
                .is_err()
        );
        // `xs:nonNegativeInteger` rejects negative values (`-5 < 0`) per XML Schema facet `minInclusive=0`.
        assert!(
            eval_fn_call(&xs_q("nonNegativeInteger"), &[DfdlValue::Int(-5)], &ctx).is_err()
        );

        // `dfdl:long` rejects `i64::MAX + 1` (`9223372036854775808`) on 64-bit signed overflow.
        let qn_dfdl_long = QName::new("long", Some(String::from("dfdl")), None);
        let qn_dfdl_ulong = QName::new("unsignedLong", Some(String::from("dfdl")), None);
        // Confirm `i64::MAX + 1` errors rather than saturating or wrapping.
        // String `"9223372036854775808"` is exactly `2^63`.
        assert!(eval_fn_call(
            &qn_dfdl_long,
            &[DfdlValue::Decimal("9223372036854775808".into())],
            &ctx
        )
        .is_err());
        // `dfdl:unsignedLong` rejects `u64::MAX + 1` (`18446744073709551616`) on 64-bit unsigned overflow.
        // String `"18446744073709551616"` is exactly `2^64`.
        assert!(eval_fn_call(
            &qn_dfdl_ulong,
            &[DfdlValue::Decimal("18446744073709551616".into())],
            &ctx
        )
        .is_err());

        // `dfdl:hexBinary` decodes `"0208"` directly into big-endian bytes `[0x02, 0x08]`.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::String("0208".into())], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x02, 0x08])
        );
        // `-2084` fits in signed 16-bit two's complement (`0xF7DC`), yielding 2 bytes rather than 4-byte `i32`.
        // Two's complement: `65536 - 2084 = 63452 = 0xF7DC`.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Int(-2084)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xF7, 0xDC])
        );
        // `32768` exceeds `i16::MAX` (`32767`), so it promotes to the 32-bit bucket (`0x00008000`).
        // Signed 16-bit max is `0x7FFF`, forcing 4-byte big-endian encoding.
        assert_eq!(
            eval_fn_call(&dfdl_hb, &[DfdlValue::Int(32768)], &ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x00, 0x00, 0x80, 0x00])
        );
        // `200000000000000000000` (`2e20 > u64::MAX`) encodes into 9 big-endian bytes via arbitrary-precision division.
        // Verifies `dfdl:hexBinary` handles arbitrary-width positive `xs:integer` / `Decimal` inputs.
        assert_eq!(
            eval_fn_call(
                &dfdl_hb,
                &[DfdlValue::Decimal("200000000000000000000".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x0A, 0xD7, 0x8E, 0xBC, 0x5A, 0xC6, 0x20, 0x00, 0x00])
        );

        // `fn:round-half-to-even` preserves `Float` type and rounds decimal representations rather than noisy `f32` bits:
        // `3.455_f32` (whose binary representation is slightly above `3.455`) rounds to even `3.46` at scale 2.
        let rhte = QName::local("round-half-to-even");
        assert_eq!(
            eval_fn_call(&rhte, &[DfdlValue::Float(3.455), DfdlValue::Int(2)], &ctx).unwrap(),
            DfdlValue::Float(3.46)
        );
        // `3.00865_f32` rounds down to even `3.0086` at scale 4 without `f32` binary tie distortion.
        assert_eq!(
            eval_fn_call(&rhte, &[DfdlValue::Float(3.00865), DfdlValue::Int(4)], &ctx).unwrap(),
            DfdlValue::Float(3.0086)
        );
        // `3.000065_f32` rounds down to even `3.00006` at scale 5.
        assert_eq!(
            eval_fn_call(&rhte, &[DfdlValue::Float(3.000065), DfdlValue::Int(5)], &ctx).unwrap(),
            DfdlValue::Float(3.00006)
        );

        // `xs:time` cannot cast to `xs:date` (lacks year/month/day components).
        // Per XPath 2.0 casting matrix, `xs:time -> xs:date` is disallowed (`XPTY0004` / SDE).
        assert!(eval_fn_call(&xs_q("date"), &[DfdlValue::Time("12:00:00".into())], &ctx).is_err());
        // `xs:date` cannot cast to `xs:time` (lacks hour/minute/second components).
        // Per XPath 2.0 casting matrix, `xs:date -> xs:time` is disallowed.
        assert!(eval_fn_call(&xs_q("time"), &[DfdlValue::Date("2014-10-23".into())], &ctx).is_err());
        // `xs:dateTime` -> `xs:date` drops time-of-day while preserving the `-05:00` timezone offset.
        // Result `"2014-10-23-05:00"` retains the original `-05:00` offset suffix.
        assert_eq!(
            eval_fn_call(
                &xs_q("date"),
                &[DfdlValue::DateTime("2014-10-23T08:00:00-05:00".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::Date("2014-10-23-05:00".into())
        );
        // `xs:date` -> `xs:dateTime` promotes midnight `T00:00:00` per XML Schema casting rules.
        // Unzoned `xs:date` remains unzoned after promotion to `xs:dateTime`.
        assert_eq!(
            eval_fn_call(
                &xs_q("dateTime"),
                &[DfdlValue::Date("2014-10-23".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::DateTime("2014-10-23T00:00:00".into())
        );

        // `fn:not` applies XPath 2.0 EBV: non-empty string `"false"` is truthy, so `not("false") == false`.
        // Unlike `xs:boolean`, XPath Effective Boolean Value checks string emptiness (`len > 0`), not content.
        assert_eq!(
            eval_fn_call(&QName::local("not"), &[DfdlValue::String("false".into())], &ctx)
                .unwrap(),
            DfdlValue::Boolean(false)
        );
        // `xs:hexBinary` has no Effective Boolean Value in XPath 2.0 and must fail (`FORG0006`).
        // Ensures binary blobs cannot silently act as booleans in conditional expressions.
        assert!(eval_fn_call(
            &QName::local("not"),
            &[DfdlValue::HexBinary(alloc::vec![0xEF, 0xB2])],
            &ctx
        )
        .is_err());
        // `fn:concat` preserves `.0` when formatting whole `Float(-5000.0)` before concatenating `"Z"`.
        // Confirms XPath stringification of floating-point values retains trailing `.0` where expected.
        assert_eq!(
            eval_fn_call(
                &QName::local("concat"),
                &[DfdlValue::Float(-5000.0), DfdlValue::String("Z".into())],
                &ctx
            )
            .unwrap(),
            DfdlValue::String(String::from("-5000.0Z"))
        );
    }

    /// Verifies Wave C3 XPath 2.0 / DFDL 1.0 §18 & §23 operator, EBV, namespace, constructor,
    /// rounding, calendar, entity, predefined variable, and UDF semantics.
    ///
    /// Covers 13 core spec compliance invariants: exact `Decimal` addition (`0.1 + 0.2 eq 0.3`),
    /// conditional EBV on `'false'`, strict string/number separation, `xs:float` preservation,
    /// `fn:boolean` vs `xs:boolean`, `dfdl:hexBinary` vs `xs:hexBinary`, 64-bit float upper-bound
    /// guard in `xs:long`, `fn:abs` subtype/widening semantics, `fn:round-half-to-even` on `Int`,
    /// calendar timezone normalization (`Z == +00:00`), `dfdl:decodeDFDLEntities` `%ES;` rejection,
    /// DFDL §7.4 variable namespace gating, and UDF namespace isolation.
    ///
    /// # Test Matrix (13 Invariants)
    /// 1. Exact decimal arithmetic (`0.1 + 0.2 eq 0.3`).
    /// 2. Conditional Effective Boolean Value (`if ('false')` is truthy).
    /// 3. No implicit string-to-number coercion in `+` or `eq`.
    /// 4. `xs:float` subtype preservation across binary `+`.
    /// 5. `fn:boolean('false')` (EBV `true`) vs `xs:boolean('false')` (lexical `false`).
    /// 6. `dfdl:hexBinary(u64::MAX)` (8 `0xFF` bytes) vs `xs:hexBinary(1)` error.
    /// 7. `xs:long(2^63 as Double)` overflow rejection (no saturation to `i64::MAX`).
    /// 8. `fn:abs` subtype preservation (`Short`, `Byte`, `Decimal`) and `i32::MIN` widening to `Long`.
    /// 9. `fn:round-half-to-even(25, -1)` preserves `Int` and rounds to `20`.
    /// 10. Calendar timezone equivalence (`Z == +00:00`), `fn:dateTime` UTC combination, and invalid
    ///     date/time/offset rejection.
    /// 11. `dfdl:decodeDFDLEntities("%ES;")` rejection.
    /// 12. DFDL §7.4 predefined variable `$dfdl:byteOrder` namespace URI enforcement.
    /// 13. Rejection of unregistered UDF namespace URIs with `SchemaDefinition`.
    ///
    /// # Spec Parity Notes
    /// - Tests full AST evaluation (`eval_expr`) alongside direct function dispatch (`eval_fn_call`)
    ///   so operator precedence, decimal literal parsing, and variable resolution are exercised
    ///   end-to-end.
    /// - Confirms DFDL §7.4 predefined variables (`$dfdl:byteOrder`) are gated strictly by
    ///   `DFDL_NS` (`http://www.ogf.org/dfdl/dfdl-1.0/`).
    /// - Confirms `fn:abs(i32::MIN)` widens to `Long` instead of panicking or wrapping negative.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_wave_c3_operators_ebv_namespaces_and_builtins() {
        // Arrange: mutable bare context for AST expression and function-call checks.
        let path = InfosetPath::root();
        let mut ctx = ExprContext::new(None, &path, &[]);

        // 1. Exact `xs:decimal` addition & equality avoids binary IEEE-754 drift (`0.1 + 0.2 == 0.3`).
        // Unquoted decimal literals in XPath 2.0 are `xs:decimal`, not `xs:double`.
        // Binary floats would produce `0.30000000000000004 != 0.3`, so exact decimal math is verified.
        let ast_dec_eq = crate::expr::parse_expr("0.1 + 0.2 eq 0.3").unwrap();
        assert_eq!(
            eval_expr(&ast_dec_eq, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );

        // 2. XPath 2.0 Effective Boolean Value in `if`: any non-empty string (even `'false'`) is truthy.
        // Verifies `if (...)` uses `fn:boolean` EBV semantics rather than `xs:boolean` lexical parsing.
        // Expected branch result is `then 1` (`Long(1)`), not `else 2`.
        let ast_if_ebv = crate::expr::parse_expr("if ('false') then 1 else 2").unwrap();
        assert_eq!(
            eval_expr(&ast_if_ebv, &mut ctx).unwrap(),
            DfdlValue::Long(1)
        );

        // 3a. No implicit string-to-numeric coercion in `+` (`'1' + 2` must fail with `SchemaDefinition`).
        // DFDL §18 enforces strict static/runtime typing between `xs:string` and numeric types.
        let ast_str_add = crate::expr::parse_expr("'1' + 2").unwrap();
        assert_eq!(
            eval_expr(&ast_str_add, &mut ctx).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );
        // 3b. No implicit coercion in value comparison `eq` between `xs:integer` and `xs:string`.
        // Prevents JavaScript-style `"1" == 1` type confusion in DFDL expressions.
        let ast_str_eq = crate::expr::parse_expr("1 eq '1'").unwrap();
        assert!(eval_expr(&ast_str_eq, &mut ctx).is_err());

        // 4. `xs:float` arithmetic preserves `Float` rather than widening silently to `Double`.
        // Matches XPath 2.0 `op:numeric-add` type promotion (`xs:float + xs:float -> xs:float`).
        // Ensures `1.0f32 + 2.0f32` returns `DfdlValue::Float(3.0)` instead of `Double(3.0)`.
        let ast_float_add = crate::expr::parse_expr("xs:float(1.0) + xs:float(2.0)").unwrap();
        assert_eq!(
            eval_expr(&ast_float_add, &mut ctx).unwrap(),
            DfdlValue::Float(3.0)
        );

        // 5. `fn:boolean` applies XPath 2.0 EBV (`"false"` yields `true`) whereas `xs:boolean` parses lexical XML (`"false"` yields `false`).
        let fn_q = |l: &str| QName::new(l, Some(String::from("fn")), None);
        let xs_q = |l: &str| QName::new(l, Some(String::from("xs")), None);
        let dfdl_q = |l: &str| QName::new(l, Some(String::from("dfdl")), None);
        // Assert `fn:boolean("false") == true` (non-empty string EBV).
        // Any string with `len > 0` has EBV `true`.
        assert_eq!(
            eval_fn_call(&fn_q("boolean"), &[DfdlValue::String("false".into())], &ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Assert `xs:boolean("false") == false` (XML Schema lexical boolean cast).
        // Only `"true"`/`"1"` yield `true` and `"false"`/`"0"` yield `false`.
        assert_eq!(
            eval_fn_call(&xs_q("boolean"), &[DfdlValue::String("false".into())], &ctx).unwrap(),
            DfdlValue::Boolean(false)
        );

        // 6a. `dfdl:hexBinary` encodes `u64::MAX` into 8 big-endian `0xFF` bytes.
        // Verifies unsigned 64-bit maximum value encodes without overflow or truncation.
        assert_eq!(
            eval_fn_call(&dfdl_q("hexBinary"), &[DfdlValue::UnsignedLong(u64::MAX)], &ctx)
                .unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xFF; 8])
        );
        // 6b. `xs:hexBinary` rejects integer inputs (`Int(1)`).
        // Integer-to-hexBinary conversion is strictly a DFDL extension (`dfdl:hexBinary`).
        assert!(eval_fn_call(&xs_q("hexBinary"), &[DfdlValue::Int(1)], &ctx).is_err());

        // 7. `2^63` as `Double` (`9223372036854775808.0 > i64::MAX`) must error instead of saturating to `i64::MAX`.
        // Rust's `f64 as i64` saturates out-of-range floats, so explicit bounds checking is required.
        assert!(eval_fn_call(
            &xs_q("long"),
            &[DfdlValue::Double(9_223_372_036_854_775_808.0)],
            &ctx
        )
        .is_err());

        // 8a. `fn:abs` preserves `Short` subtype (`-5` yields `Short(5)`).
        // Avoids widening `i16` to `i64` on non-minimal values.
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Short(-5)], &ctx).unwrap(),
            DfdlValue::Short(5)
        );
        // 8b. `fn:abs` preserves `Byte` subtype (`-4` yields `Byte(4)`).
        // Avoids widening `i8` to `i64` on non-minimal values.
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Byte(-4)], &ctx).unwrap(),
            DfdlValue::Byte(4)
        );
        // 8c. `fn:abs` preserves `Decimal` subtype (`"-1.25"` yields `"1.25"`).
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Decimal("-1.25".into())], &ctx).unwrap(),
            DfdlValue::Decimal(String::from("1.25"))
        );
        // 8d. `i32::MIN.abs()` cannot fit in `i32` (`2147483648`), so it promotes cleanly to `Long`.
        // Prevents checked-negation panic or two's-complement wrap on `i32::MIN`.
        assert_eq!(
            eval_fn_call(&fn_q("abs"), &[DfdlValue::Int(i32::MIN)], &ctx).unwrap(),
            DfdlValue::Long(i64::from(i32::MIN).abs())
        );

        // 9. `fn:round-half-to-even` with negative precision `-1` preserves `Int` and rounds `25` to even `20`.
        // Midpoint `25` lies halfway between `20` and `30`, selecting even tens digit `20`.
        assert_eq!(
            eval_fn_call(
                &fn_q("round-half-to-even"),
                &[DfdlValue::Int(25), DfdlValue::Int(-1)],
                &ctx
            )
            .unwrap(),
            DfdlValue::Int(20)
        );

        // 10a. Calendar timezone normalization treats `Z` and `+00:00` as equal instants.
        // XPath `op:dateTime-equal` compares normalized UTC instants rather than raw strings.
        let ast_dt_eq = crate::expr::parse_expr(
            "xs:dateTime('2025-01-01T00:00:00Z') eq xs:dateTime('2025-01-01T00:00:00+00:00')",
        )
        .unwrap();
        assert_eq!(
            eval_expr(&ast_dt_eq, &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // 10b. Combining `xs:date('...Z')` and `xs:time('...+00:00')` succeeds because both denote UTC.
        // Both timezones normalize to offset `0` minutes, satisfying XPath `fn:dateTime` TZ compatibility.
        assert_eq!(
            eval_fn_call(
                &fn_q("dateTime"),
                &[
                    DfdlValue::Date("2025-01-01Z".into()),
                    DfdlValue::Time("00:00:00+00:00".into())
                ],
                &ctx
            )
            .unwrap(),
            DfdlValue::DateTime("2025-01-01T00:00:00Z".into())
        );
        // 10c. Impossible calendar date/time/offset (`2025-02-31T24:59:60+99:99`) fails validation.
        // Rejects Feb 31, hour 24 with non-zero minutes, second 60, and out-of-range `+99:99` offset.
        assert!(eval_fn_call(
            &xs_q("dateTime"),
            &[DfdlValue::String("2025-02-31T24:59:60+99:99".into())],
            &ctx
        )
        .is_err());

        // 11. `dfdl:decodeDFDLEntities` rejects `%ES;` because empty-string entity has no character representation.
        // DFDL §18.5.3 prohibits `%ES;` in `decodeDFDLEntities` (unlike `encodeDFDLEntities`).
        assert!(eval_fn_call(
            &dfdl_q("decodeDFDLEntities"),
            &[DfdlValue::String("%ES;".into())],
            &ctx
        )
        .is_err());

        // 12. Standard DFDL §7.4 variables (`$dfdl:byteOrder`) require the DFDL namespace URI;
        // user-prefixed or unprefixed `$byteOrder` lookups must fail.
        let ns_bindings = [
            // Non-DFDL custom binding used to verify `$user:byteOrder` fails.
            (String::from("user"), String::from("urn:custom:user")),
            // Standard DFDL 1.0 URI binding enabling `$dfdl:byteOrder`.
            (
                String::from("dfdl"),
                String::from("http://www.ogf.org/dfdl/dfdl-1.0/"),
            ),
        ];
        // Configure in-scope namespace map with both `user:` and `dfdl:` bindings.
        let mut ns_ctx = ExprContext::new(None, &path, &[]);
        ns_ctx.in_scope_namespaces = &ns_bindings;
        // `$user:byteOrder` must fail because `urn:custom:user` is not the DFDL 1.0 URI.
        // Ensures predefined variable dispatch keys on URI, not local variable name alone.
        assert!(eval_expr(
            &ExprAst::Variable(QName::new("byteOrder", Some(String::from("user")), None)),
            &mut ns_ctx
        )
        .is_err());
        // Unprefixed `$byteOrder` must fail because predefined variables live in `DFDL_NS`.
        assert!(eval_expr(&ExprAst::Variable(QName::local("byteOrder")), &mut ns_ctx).is_err());
        // `$dfdl:byteOrder` resolves to the context default `"bigEndian"`.
        // Confirms predefined variable fallback reads default `ByteOrder` on `ExprContext`.
        assert_eq!(
            eval_expr(
                &ExprAst::Variable(QName::new("byteOrder", Some(String::from("dfdl")), None)),
                &mut ns_ctx
            )
            .unwrap(),
            DfdlValue::String(String::from("bigEndian"))
        );

        // 13. UDF shims only dispatch for registered/permitted namespaces and reject unknown URIs with `SchemaDefinition`.
        // Prevents arbitrary unregistered namespaces from falling back to global test shims.
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace("http://example.com/unknown", "sayHello", Some("udf")),
                &[],
                &ctx
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies Wave C4B precision and error semantics: `` `> 38` ``-digit decimal overflow vs exact
    /// comparison, `` `> 53` ``-bit `dfdl:checkRange*`, strict `dfdl:testBit` args, `div 0`/`mod 0`
    /// `ParseError`, and zero-argument `fn:string()` / `fn:string-length()`.
    ///
    /// # Test Matrix
    /// - Zero-arg `fn:string()` / `fn:string-length()`: coerce the current context item `.` (`"hello"`).
    /// - 40-digit `xs:decimal` arithmetic vs comparison: `eval_add` rejects `` `> 38` ``-digit overflow
    ///   without silent `f64` fallback, whereas `eval_cmp` performs exact lexical/big-decimal ordering.
    /// - `dfdl:checkRangeInclusive` / `checkRangeExclusive`: distinguishes `i64::MAX - 1` from `i64::MAX`
    ///   and `i64::MAX - 2` (would lose precision under `f64`).
    /// - `dfdl:testBit`: rejects negative signed `Byte(-1)` and non-integer `String("1")` position.
    /// - `eval_div` / `eval_mod` by zero: raises runtime `DFDLErrorKind::Parse` (not `SchemaDefinition`).
    ///
    /// # Precision & Error Guards
    /// - `xs:decimal` arithmetic enforces a 38-digit precision ceiling instead of silently losing
    ///   significance in `f64`, while relational comparisons (`eval_cmp`) stay exact for arbitrary
    ///   digit counts.
    /// - `dfdl:checkRangeInclusive` / `checkRangeExclusive` compare `i64::MAX - 1` vs `i64::MAX`
    ///   without `f64` 53-bit significand rounding.
    /// - Division and modulo by zero produce `DFDLErrorKind::Parse` (recoverable during parser
    ///   branching/discriminators) rather than fatal `SchemaDefinition`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_wave_c4b_exact_decimal_range_testbit_div0_and_zero_arg_string() {
        use crate::infoset::state::ElementState;
        use crate::infoset::tree::InfosetElement;
        use crate::infoset::InfosetDocument;

        // Arrange: build a single-element infoset `/root = "hello"` and explicit `fn:`/`dfdl:` QNames.
        let path = InfosetPath::parse("/root");
        let empty_doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("root"),
            ElementState::Value(DfdlValue::String("hello".into())),
        ));
        let ctx = ExprContext::new(Some(&empty_doc), &path, &[]);
        let fn_q = |l: &str| QName::with_namespace("http://www.w3.org/2005/xpath-functions", l, Some("fn"));
        let dfdl_q = |l: &str| QName::with_namespace("http://www.ogf.org/dfdl/dfdl-1.0/", l, Some("dfdl"));

        // Zero-arg `fn:string()` reads the current context item `.` (`"hello"`).
        // Mirrors XPath 2.0 `fn:string()` default argument `.` behavior.
        assert_eq!(
            eval_fn_call(&fn_q("string"), &[], &ctx).unwrap(),
            DfdlValue::String("hello".into())
        );
        // Zero-arg `fn:string-length()` measures character count of `.` (`5`).
        // Runtime evaluator permits 0-arg coercion of `.` even though static DFDL §18.5.2 requires 1 arg.
        assert_eq!(
            eval_fn_call(&fn_q("string-length"), &[], &ctx).unwrap(),
            DfdlValue::Long(5)
        );

        // `> 38`-digit decimal arithmetic (`eval_add`) errors instead of silently degrading to `f64`.
        // Prevents loss of low-order digits in financial/scientific decimal expressions.
        // Construct two 40-digit `xs:decimal` values differing only in the units place.
        let big40 = DfdlValue::Decimal("1000000000000000000000000000000000000001".into());
        let big40_plus1 = DfdlValue::Decimal("1000000000000000000000000000000000000002".into());
        // Adding `1` to a 40-digit decimal exceeds 38-digit arithmetic capacity and must fail.
        assert!(crate::expr::eval::operators::eval_add(big40.clone(), DfdlValue::Int(1)).is_err());
        // Exact comparison (`eval_cmp`) preserves 40-digit precision (`...001 < ...002`).
        // String-based normalized decimal ordering handles arbitrary digit lengths cleanly.
        assert_eq!(
            crate::expr::eval::operators::eval_cmp(
                "<",
                big40,
                big40_plus1,
                |o| o == core::cmp::Ordering::Less
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );

        // `dfdl:checkRangeInclusive` / `checkRangeExclusive` preserve full 64-bit integer precision above `2^53`:
        // `i64::MAX - 1` is distinguishable from `i64::MAX` (would collapse under `f64` conversion).
        let max64 = DfdlValue::Long(i64::MAX);
        let below64 = DfdlValue::Long(i64::MAX - 1);
        // Assert: `checkRangeInclusive(i64::MAX - 1, i64::MAX, i64::MAX)` is `false`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("checkRangeInclusive"),
                &[below64.clone(), max64.clone(), max64.clone()],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );
        // `i64::MAX - 1` lies strictly inside `(i64::MAX - 2, i64::MAX)`.
        // Under naive `f64` comparison, all three 63-bit integers would compare equal and return `false`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("checkRangeExclusive"),
                &[below64, DfdlValue::Long(i64::MAX - 2), max64],
                &ctx
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );

        // `dfdl:testBit` rejects negative signed `Byte(-1)` data.
        // Signed data values for bit testing must be non-negative per DFDL §18.5.3.
        // Two's-complement negative bytes have ambiguous bit-length semantics.
        assert!(eval_fn_call(&dfdl_q("testBit"), &[DfdlValue::Byte(-1), DfdlValue::Int(1)], &ctx).is_err());
        // `dfdl:testBit` rejects non-integer `String("1")` `$bitPos` instead of coercing.
        // Prevents silent string-to-integer parsing on bit index arguments.
        assert!(eval_fn_call(&dfdl_q("testBit"), &[DfdlValue::UnsignedByte(1), DfdlValue::String("1".into())], &ctx).is_err());

        // Integer division by zero raises a runtime `DFDLErrorKind::Parse` error.
        // Runtime arithmetic errors trigger backtracking/parse failure rather than schema-definition aborts.
        // Matches XPath `FOAR0001` mapped to DFDL Processing Error.
        assert_eq!(
            crate::expr::eval::operators::eval_div(DfdlValue::Int(1), DfdlValue::Int(0))
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
        // Modulo by zero raises a runtime `DFDLErrorKind::Parse` error.
        // Matches XPath `FOAR0001` mapped to DFDL Processing Error.
        assert_eq!(
            crate::expr::eval::operators::eval_mod(DfdlValue::Int(1), DfdlValue::Int(0))
                .unwrap_err()
                .kind,
            DFDLErrorKind::Parse
        );
    }

    /// Verifies Wave PU29 entity detection (`%WSP;`, `%WSP*;`, `%WSP+;`) and static/runtime
    /// arity bounds across `fn:true`, `fn:false`, `fn:abs`, `fn:substring`, `xs:dateTime`, and
    /// `fn:dateTime`.
    ///
    /// Confirms escaped `%%WSP;` is not flagged as a DFDL entity and all arity violations produce
    /// `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Test Matrix
    /// - `dfdl:containsDFDLEntities`: returns `true` for `%WSP;`, `%WSP*;`, `%WSP+;` and `false` for
    ///   escaped `%%WSP;`.
    /// - Arity enforcement (`SchemaDefinition`): `fn:true(1)`, `fn:false(1)`, `fn:abs(-5, "extra")`,
    ///   `fn:substring("abc", 1, 2, 9)`, `xs:dateTime(date, time)` (2 args instead of 1), and
    ///   `fn:dateTime(str)` (1 arg instead of 2).
    ///
    /// # Entity & Arity Rules
    /// - DFDL character class entities `%WSP;`, `%WSP*;`, and `%WSP+;` match whitespace runs in
    ///   delimiters/literals, whereas `%%WSP;` escapes the `%` character into literal `"%WSP;"`.
    /// - Both lower-bound and upper-bound arity violations (`0`-arg functions given `1`, `1`-arg
    ///   given `2`, `2..=3`-arg given `4`, and `xs:dateTime/1` vs `fn:dateTime/2`) raise
    ///   `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_wave_pu29_functions_entities_and_arity() {
        // Arrange: bare evaluation context and standard `dfdl:`/`fn:`/`xs:` QName helpers.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);
        let fn_q = |local: &str| QName::new(local, Some(String::from("fn")), None);
        let xs_q = |local: &str| QName::new(local, Some(String::from("xs")), None);

        // `dfdl:containsDFDLEntities` must match whitespace character class entities `%WSP;`, `%WSP*;`, `%WSP+;`.
        // Note `*` and `+` suffixes inside entity delimiters represent zero-or-more and one-or-more whitespace.
        for ent in ["%WSP;", "%WSP*;", "%WSP+;"] {
            // Assert each whitespace entity triggers `Boolean(true)`.
            assert_eq!(
                eval_fn_call(
                    &dfdl_q("containsDFDLEntities"),
                    &[DfdlValue::String(String::from(ent))],
                    &ctx,
                )
                .unwrap(),
                DfdlValue::Boolean(true),
                "expected true for {}",
                ent
            );
        }
        // Double-percent `%%` escapes the `%`, so `%%WSP;` is literal text rather than an entity.
        // Scanner consumes `%%` as an escaped literal `%` followed by plain text `"WSP;"`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("containsDFDLEntities"),
                &[DfdlValue::String(String::from("%%WSP;"))],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(false)
        );

        // `fn:true` expects 0 arguments; passing 1 raises `SchemaDefinition`.
        // Prevents extra arguments from being silently ignored by 0-arity constructors.
        assert_eq!(
            eval_fn_call(&fn_q("true"), &[DfdlValue::Int(1)], &ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `fn:false` expects 0 arguments; passing 1 raises `SchemaDefinition`.
        assert_eq!(
            eval_fn_call(&fn_q("false"), &[DfdlValue::Int(1)], &ctx)
                .unwrap_err()
                .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `fn:abs` expects exactly 1 argument; passing 2 raises `SchemaDefinition`.
        assert_eq!(
            eval_fn_call(
                &fn_q("abs"),
                &[DfdlValue::Int(-5), DfdlValue::String(String::from("extra"))],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `fn:substring` accepts 2 or 3 arguments; passing 4 raises `SchemaDefinition`.
        // Enforces upper arity bound `(2, 3)` on XPath `fn:substring`.
        assert_eq!(
            eval_fn_call(
                &fn_q("substring"),
                &[
                    DfdlValue::String(String::from("abc")),
                    DfdlValue::Int(1),
                    DfdlValue::Int(2),
                    DfdlValue::Int(9),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `xs:dateTime` takes 1 argument (2-arg form belongs to `fn:dateTime`).
        // Confirms namespace-scoped arity checking distinguishes `xs:dateTime/1` from `fn:dateTime/2`.
        assert_eq!(
            eval_fn_call(
                &xs_q("dateTime"),
                &[
                    DfdlValue::Date("2024-01-01".into()),
                    DfdlValue::Time("00:00:00".into()),
                ],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `fn:dateTime` takes 2 arguments (1-arg constructor belongs to `xs:dateTime`).
        // Confirms namespace-scoped arity checking rejects 1-arg `fn:dateTime(str)`.
        assert_eq!(
            eval_fn_call(
                &fn_q("dateTime"),
                &[DfdlValue::String(String::from("2024-01-01T00:00:00"))],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies that `dfdl:property('initiator')` returns escaped `{{` literal property values
    /// verbatim without re-parsing them as dynamic XPath `{...}` expressions.
    ///
    /// Tests constant properties parsed from `"{{TAG}"` and `"{{["` (ensuring no spurious
    /// `UnterminatedExpression` SDE), while confirming true dynamic `"{ 'dyn' }"` still evaluates.
    ///
    /// # Test Matrix
    /// - `"{{TAG}"`: `DfdlProp::parse_str` stores `Constant("{TAG}")`; `dfdl:property` returns `"{TAG}"`.
    /// - `"{{["`: `DfdlProp::parse_str` stores `Constant("{[")`; `dfdl:property` returns `"{["` without
    ///   triggering `UnterminatedExpression`.
    /// - `"{ 'dyn' }"`: unescaped `{...}` evaluates dynamically to `"dyn"`.
    ///
    /// # Escaping Rules
    /// - DFDL §6.3.2 specifies that `{{` at the start of a property string escapes a literal `{`
    ///   rather than introducing an XPath `{...}` expression.
    /// - `DfdlProp::parse_str` materializes such properties as `DfdlProp::Constant`, so
    ///   `dfdl:property('initiator')` returns the literal string without re-evaluating it as AST.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
    #[test]
    fn test_wave1_p0_escaped_brace_property_not_double_parsed() {
        use crate::schema::ir::{DfdlProp, ResolvedProperties};

        // Arrange: root path and `dfdl:` QName helper.
        let path = InfosetPath::root();
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);

        // 1. `dfdl:initiator="{{TAG}"` -> `DfdlProp::Constant("{TAG}")` must not re-parse `{TAG}` as XPath.
        // Double opening brace `{{` in DFDL §6.3.2 unescapes to a single literal `{`.
        let props_tag = ResolvedProperties {
            initiator_prop: Some(DfdlProp::parse_str("{{TAG}").unwrap()),
            ..Default::default()
        };
        // Attach resolved properties to `ExprContext` so `dfdl:property('initiator')` reads them.
        let mut ctx_tag = ExprContext::new(None, &path, &[]);
        ctx_tag.current_props = Some(&props_tag);
        // Assert: `dfdl:property('initiator')` yields literal `"{TAG}"`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("property"),
                &[DfdlValue::String(String::from("initiator"))],
                &ctx_tag,
            )
            .unwrap(),
            DfdlValue::String(String::from("{TAG}"))
        );

        // 2. `dfdl:initiator="{{["` -> `DfdlProp::Constant("{[")` must not raise `UnterminatedExpression` SDE.
        // Ensures unmatched `{` after `{{` unescaping is never treated as an open expression delimiter.
        let props_open = ResolvedProperties {
            initiator_prop: Some(DfdlProp::parse_str("{{[").unwrap()),
            ..Default::default()
        };
        // Attach resolved properties to context for property lookup.
        let mut ctx_open = ExprContext::new(None, &path, &[]);
        ctx_open.current_props = Some(&props_open);
        // Assert: `dfdl:property('initiator')` yields literal `"{["` cleanly.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("property"),
                &[DfdlValue::String(String::from("initiator"))],
                &ctx_open,
            )
            .unwrap(),
            DfdlValue::String(String::from("{["))
        );

        // 3. Dynamic `dfdl:initiator="{ 'dyn' }"` continues to evaluate its embedded expression.
        // Single `{` starts a runtime DFDL expression evaluated each time `dfdl:property` inspects it.
        let props_dyn = ResolvedProperties {
            initiator_prop: Some(DfdlProp::parse_str("{ 'dyn' }").unwrap()),
            ..Default::default()
        };
        // Attach dynamic property context.
        let mut ctx_dyn = ExprContext::new(None, &path, &[]);
        ctx_dyn.current_props = Some(&props_dyn);
        // Assert: `dfdl:property('initiator')` evaluates `{ 'dyn' }` to `"dyn"`.
        assert_eq!(
            eval_fn_call(
                &dfdl_q("property"),
                &[DfdlValue::String(String::from("initiator"))],
                &ctx_dyn,
            )
            .unwrap(),
            DfdlValue::String(String::from("dyn"))
        );
    }

    /// Verifies Wave 4B TDML parity for `xs:integer`/`xs:nonNegativeInteger` casts,
    /// `dfdl:hexBinary` width rules, compile-time `PropertyStore` expression/namespace validation,
    /// and absent optional-element EBV across `fn:boolean`, `fn:not`, `if`, `and`, and `or`.
    ///
    /// # Test Matrix
    /// - P1-33: `xs:nonNegativeInteger("12.99")` rejects fractional string whereas `xs:integer`
    ///   truncates both `"12.99"` and `12.99` to `"12"`.
    /// - P1-35: `dfdl:hexBinary(Short(20))` -> `[0x00, 0x14]`; `dfdl:hexBinary(Long(-2084))` -> `[0xF7, 0xDC]`.
    /// - P1-37: `PropertyStore::to_resolved_properties` catches malformed `escapeCharacter` syntax
    ///   (`ExpressionError`) and unbound `binaryFloatRep` prefix (`SchemaDefinition`).
    /// - P1-38: Absent optional element `opt` has empty-sequence EBV (`false`), verified in
    ///   `fn:boolean(opt)`, `fn:not(opt)`, `if (opt)`, `opt and flag`, and `opt or flag`.
    ///
    /// # Spec Rationale
    /// - **P1-33**: XML Schema `xs:nonNegativeInteger` rejects lexical decimals with fractional
    ///   components (`"12.99"`), whereas `xs:integer` truncates both strings and doubles toward zero.
    /// - **P1-35**: `dfdl:hexBinary` serializes `xs:short(20)` using its fixed 2-byte width and
    ///   `xs:long(-2084)` using the minimal two's-complement width (`2` bytes) rather than `8` bytes.
    /// - **P1-37**: `PropertyStore::to_resolved_properties` validates DFDL expression syntax and
    ///   in-scope namespace prefixes at schema compilation time.
    /// - **P1-38**: Absent optional elements yield an empty sequence whose XPath EBV is `false`
    ///   across `fn:boolean`, `fn:not`, `if`, `and`, and `or`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_wave4b_expr_casts_escape_validation_and_ebv() {
        use crate::expr::parser::parse_expr;
        use crate::expr::properties::PropertyStore;
        use crate::infoset::{ElementState, InfosetDocument, InfosetElement, InfosetNode};

        // Arrange: empty context for cast checks and `xs:`/`dfdl:` QName helpers.
        let path = InfosetPath::parse("/root");
        let empty_ctx = ExprContext::new(None, &path, &[]);
        let xs_q = |local: &str| QName::new(local, Some(String::from("xs")), None);
        let dfdl_q = |local: &str| QName::new(local, Some(String::from("dfdl")), None);

        // P1-33 / TDML parity: `xs:nonNegativeInteger('12.99')` rejects fractional lexical strings.
        // XML Schema integer-derived types forbid decimal points in string literals.
        assert!(eval_fn_call(
            &xs_q("nonNegativeInteger"),
            &[DfdlValue::String(String::from("12.99"))],
            &empty_ctx,
        )
        .is_err());
        // `xs:integer("12.99")` truncates fractional lexical digits toward zero (`"12"`).
        // DFDL / XPath casting from numeric-like decimal strings to `xs:integer` drops the fraction.
        assert_eq!(
            eval_fn_call(
                &xs_q("integer"),
                &[DfdlValue::String(String::from("12.99"))],
                &empty_ctx,
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        // `xs:integer(12.99)` truncates `Double(12.99)` toward zero (`"12"`).
        assert_eq!(
            eval_fn_call(&xs_q("integer"), &[DfdlValue::Double(12.99)], &empty_ctx).unwrap(),
            DfdlValue::Decimal(String::from("12"))
        );
        // `xs:integer("42")` preserves exact integer lexical input as `Decimal("42")`.
        assert_eq!(
            eval_fn_call(
                &xs_q("integer"),
                &[DfdlValue::String(String::from("42"))],
                &empty_ctx,
            )
            .unwrap(),
            DfdlValue::Decimal(String::from("42"))
        );

        // P1-35 / TDML parity: `dfdl:hexBinary` keeps 2 bytes `[0x00, 0x14]` for `xs:short(20)`.
        // Explicit `Short` preserves its 16-bit representation even though `20` fits in 1 byte.
        assert_eq!(
            eval_fn_call(&dfdl_q("hexBinary"), &[DfdlValue::Short(20)], &empty_ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0x00, 0x14])
        );
        // `dfdl:hexBinary(xs:long(-2084))` uses minimal 2-byte two's-complement bucket `[0xF7, 0xDC]`.
        // Note `Long` selects the smallest signed 1/2/4/8-byte bucket containing `-2084`.
        assert_eq!(
            eval_fn_call(&dfdl_q("hexBinary"), &[DfdlValue::Long(-2084)], &empty_ctx).unwrap(),
            DfdlValue::HexBinary(alloc::vec![0xF7, 0xDC])
        );

        // P1-37: Compile-time `escapeCharacter` syntax check raises `ExpressionError` during property resolution.
        // Construct a `PropertyStore` with valid `escapeKind` and syntactically invalid `escapeCharacter`.
        let mut bad_esc = PropertyStore::new();
        // Select `escapeCharacter` scheme so `escapeCharacter` property is parsed as a DFDL expression.
        bad_esc.set_property("escapeKind", "escapeCharacter").unwrap();
        // Malformed expression `{ 1 + }` triggers parser failure when resolving properties.
        bad_esc.set_property("escapeCharacter", "{ 1 + }").unwrap();
        // Assert property resolution catches the incomplete `+` expression as `ExpressionError`.
        assert_eq!(
            bad_esc.to_resolved_properties(None).unwrap_err().kind,
            DFDLErrorKind::ExpressionError
        );

        // Compile-time `binaryFloatRep` expression with unbound prefix `bad:` raises `SchemaDefinition`.
        // Bind `ex:` only so `bad:x` triggers namespace resolution failure during property resolution.
        let mut bad_bfr = PropertyStore::new();
        bad_bfr.set_in_scope_namespaces(alloc::vec![(
            String::from("ex"),
            String::from("http://example.com"),
        )]);
        // Enable binary representation so `binaryFloatRep` property is evaluated.
        bad_bfr.set_property("representation", "binary").unwrap();
        // Reference undeclared `bad:` prefix inside a valid `{ bad:x }` expression.
        bad_bfr.set_property("binaryFloatRep", "{ bad:x }").unwrap();
        // Assert unresolved namespace prefix `bad:` yields `SchemaDefinition`.
        assert_eq!(
            bad_bfr.to_resolved_properties(None).unwrap_err().kind,
            DFDLErrorKind::SchemaDefinition
        );

        // P1-38: Build `/root/flag = true` with optional `opt` absent from the infoset.
        // Create root complex element and attach present boolean child `flag`.
        let mut root = InfosetElement::complex(QName::local("root"));
        root.try_add_child(InfosetNode::Element(InfosetElement::simple(
            QName::local("flag"),
            ElementState::Value(DfdlValue::Boolean(true)),
        )))
        .unwrap();
        // Wrap `/root` in `InfosetDocument` and evaluate from `/root`.
        let doc = InfosetDocument::with_root(root);
        let mut ctx = ExprContext::new(Some(&doc), &path, &[]);
        // Absent `opt` yields empty sequence whose XPath EBV (`fn:boolean`) is `false`.
        // Confirms optional element checks do not fail with missing-element errors inside `fn:boolean`.
        assert_eq!(
            eval_expr(&parse_expr("fn:boolean(opt)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // `fn:not(opt)` inverts empty-sequence EBV to `true`.
        // Commonly used in DFDL discriminators/asserts (`fn:not(opt)`).
        assert_eq!(
            eval_expr(&parse_expr("fn:not(opt)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
        // Conditional `if (opt)` takes the `else` branch (`2`) when `opt` is absent.
        // Evaluates condition via EBV without raising an infoset lookup error.
        assert_eq!(
            eval_expr(&parse_expr("if (opt) then 1 else 2").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(2)
        );
        // Logical `opt and flag` evaluates to `false` without erroring on missing `opt`.
        // Short-circuits on false EBV of `opt`.
        assert_eq!(
            eval_expr(&parse_expr("opt and flag").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(false)
        );
        // Logical `opt or flag` evaluates to `true` via present `flag = true`.
        // Left operand EBV is `false`, so evaluation proceeds to right operand `flag`.
        assert_eq!(
            eval_expr(&parse_expr("opt or flag").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    /// Verifies `FnNamespace::from_uri` classification and expression dispatch through arbitrary
    /// aliased XML namespace prefixes (`f:`, `x:`, `d:`, `ext:`, `m:`).
    ///
    /// Confirms that function dispatch depends on the bound namespace URI rather than hardcoded
    /// prefix names, and that unbound prefixes fail with `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Test Matrix
    /// - `FnNamespace::from_uri`: maps `FN_NS`, `XSD_NS`, `DFDL_NS`, `DFDLX_NS`, `DAFFODIL_EXT_NS`,
    ///   `MATH_NS`, and custom URIs to the expected variants.
    /// - Aliased prefix evaluation: `f:string-length`, `x:int`, `d:decodeDFDLEntities`,
    ///   `ext:bitAnd`, and `m:pow`.
    /// - Undeclared prefix `unknown:foo(1)`: raises `SchemaDefinition`.
    ///
    /// # Namespace Resolution Contract
    /// - Prefix lookup consults `ExprContext::in_scope_namespaces` before classifying the resolved
    ///   URI via `FnNamespace::from_uri`.
    /// - Legacy Apache Daffodil extension URI `DAFFODIL_EXT_NS` (`urn:ogf:dfdl:2013:imp:...`)
    ///   normalizes to `FnNamespace::Dfdlx` alongside `DFDLX_NS`.
    /// - Undeclared lexical prefixes (such as `unknown:`) produce `FnNamespace::Unresolved` and
    ///   raise `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    #[test]
    fn test_namespace_classification_and_aliased_prefixes() {
        use crate::expr::eval::functions::{
            FnNamespace, DAFFODIL_EXT_NS, DFDLX_NS, DFDL_NS, FN_NS, MATH_NS, XSD_NS,
        };
        use crate::expr::parse_expr;

        // Verify URI-to-enum mapping for standard, legacy Daffodil extension, and custom URIs.
        // Standard XPath 2.0 functions URI maps to `FnNamespace::Fn`.
        assert_eq!(FnNamespace::from_uri(FN_NS), FnNamespace::Fn);
        // W3C XML Schema URI maps to `FnNamespace::Xsd`.
        assert_eq!(FnNamespace::from_uri(XSD_NS), FnNamespace::Xsd);
        // OGF DFDL 1.0 URI maps to `FnNamespace::Dfdl`.
        assert_eq!(FnNamespace::from_uri(DFDL_NS), FnNamespace::Dfdl);
        // Both `DFDLX_NS` and legacy `DAFFODIL_EXT_NS` (`daf:`) normalize to `FnNamespace::Dfdlx`.
        assert_eq!(FnNamespace::from_uri(DFDLX_NS), FnNamespace::Dfdlx);
        assert_eq!(FnNamespace::from_uri(DAFFODIL_EXT_NS), FnNamespace::Dfdlx);
        // XPath math namespace URI maps to `FnNamespace::Math`.
        assert_eq!(FnNamespace::from_uri(MATH_NS), FnNamespace::Math);
        // Unrecognized URIs borrow directly into `FnNamespace::Custom(&str)`.
        assert_eq!(
            FnNamespace::from_uri("urn:example:custom"),
            FnNamespace::Custom("urn:example:custom")
        );

        // Bind non-standard aliases (`f`, `x`, `d`, `ext`, `m`) to standard URIs in `ExprContext`.
        let aliased_ns = alloc::vec![
            // `f:` aliases standard XPath 2.0 functions (`FN_NS`).
            (String::from("f"), String::from(FN_NS)),
            // `x:` aliases W3C XML Schema constructors (`XSD_NS`).
            (String::from("x"), String::from(XSD_NS)),
            // `d:` aliases DFDL 1.0 standard functions (`DFDL_NS`).
            (String::from("d"), String::from(DFDL_NS)),
            // `ext:` aliases legacy Apache Daffodil extension functions (`DAFFODIL_EXT_NS`).
            (String::from("ext"), String::from(DAFFODIL_EXT_NS)),
            // `m:` aliases XPath math functions (`MATH_NS`).
            (String::from("m"), String::from(MATH_NS)),
        ];
        // Configure evaluation context with aliased namespace bindings at root path.
        let path = InfosetPath::root();
        let mut ctx = ExprContext::new(None, &path, &[]).with_namespaces(&aliased_ns);

        // Assert `f:` alias routes `f:string-length('hello')` to `FN_NS` (`Long(5)`).
        // Confirms XPath string functions do not hardcode the `"fn"` prefix string.
        assert_eq!(
            eval_expr(&parse_expr("f:string-length('hello')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(5)
        );
        // Assert `x:` alias routes `x:int('42')` to `XSD_NS` (`Int(42)`).
        // Confirms XML Schema constructor casts work under arbitrary namespace prefixes.
        assert_eq!(
            eval_expr(&parse_expr("x:int('42')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Int(42)
        );
        // Assert `d:` alias routes `d:decodeDFDLEntities('a%SP;b')` to `DFDL_NS` (`"a b"`).
        // Confirms DFDL standard functions resolve via `http://www.ogf.org/dfdl/dfdl-1.0/`.
        assert_eq!(
            eval_expr(&parse_expr("d:decodeDFDLEntities('a%SP;b')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("a b"))
        );
        // Assert `ext:` alias (`DAFFODIL_EXT_NS`) routes `ext:bitAnd(12, 10)` to `DFDLX` (`Long(8)`).
        // Confirms legacy `urn:ogf:dfdl:2013:imp:daffodil.apache.org:2018:ext` alias support.
        assert_eq!(
            eval_expr(&parse_expr("ext:bitAnd(12, 10)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Long(8)
        );
        // Assert `m:` alias routes `m:pow(2, 5)` to `MATH_NS` (`Double(32.0)`).
        // Confirms XPath math functions resolve via `http://www.w3.org/2005/xpath-functions/math`.
        assert_eq!(
            eval_expr(&parse_expr("m:pow(2, 5)").unwrap(), &mut ctx).unwrap(),
            DfdlValue::Double(32.0)
        );

        // Unbound prefix `unknown:` must fail namespace lookup with `DFDLErrorKind::SchemaDefinition`.
        // Prevents undeclared prefixes from falling back to `Custom` or `Fn`.
        let err_unres = eval_expr(&parse_expr("unknown:foo(1)").unwrap(), &mut ctx).unwrap_err();
        assert_eq!(err_unres.kind, DFDLErrorKind::SchemaDefinition);
    }

    /// Verifies strict cross-namespace rejection and regression protection for pre-resolved
    /// Java UDF `compare()` dispatch.
    ///
    /// Ensures `fn:roundHalfToEven` (dfdlx camelCase in `fn:`), `dfdlx:round-half-to-even`
    /// (XPath kebab-case in `dfdlx:`), and `sayHello` under the wrong Scala UDF namespace all fail
    /// with `SchemaDefinition`, while pre-resolved `urn:example:com:javaudfs:stringfunctions`
    /// `compare()` still routes to the Java UDF even when `in_scope_namespaces` is empty.
    ///
    /// # Test Matrix
    /// - `fn:roundHalfToEven`: `dfdlx`-only local name rejected under `fn:` (`SchemaDefinition`).
    /// - `dfdlx:round-half-to-even`: `fn`-only local name rejected under `dfdlx:` (`SchemaDefinition`).
    /// - `i:sayHello` (`scala/iudfs`): `sudfs`-only UDF rejected under `iudfs` (`SchemaDefinition`).
    /// - `str:compare` (`urn:example:com:javaudfs:stringfunctions`): returns `Boolean(true)` for
    ///   equal strings without requiring `in_scope_namespaces` entries.
    ///
    /// # Dispatch Strictness Guarantees
    /// - Built-in function tables are keyed strictly by `(FnNamespace, local_name)` so `dfdlx:`
    ///   camelCase symbols never leak into `fn:` and `fn:` kebab-case symbols never leak into `dfdlx:`.
    /// - TDML UDF shims check exact `(namespace_uri, local_name)` pairs so `sayHello` under
    ///   `scala/iudfs` fails even though it exists under `scala/sudfs`.
    /// - Pre-resolved `QName::with_namespace` skips prefix table lookup, allowing programmatic ASTs
    ///   to invoke `javaudfs:stringfunctions:compare` with empty `in_scope_namespaces`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    #[test]
    fn test_strict_cross_namespace_rejection_and_compare_regression() {
        // Arrange: bare evaluation context with empty `in_scope_namespaces`.
        let path = InfosetPath::root();
        let ctx = ExprContext::new(None, &path, &[]);

        // `roundHalfToEven` belongs only to `dfdlx:`; calling it under `fn:` must fail with `SchemaDefinition`.
        // Prevents permissive cross-namespace aliasing between camelCase DFDLX and kebab-case XPath names.
        // Verifies `DFDLErrorKind::SchemaDefinition` is returned.
        assert_eq!(
            eval_fn_call(
                &QName::new("roundHalfToEven", Some(String::from("fn")), None),
                &[DfdlValue::Double(2.5)],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
        // `round-half-to-even` belongs only to `fn:`; calling it under `dfdlx:` must fail with `SchemaDefinition`.
        // Ensures `dfdlx:` does not mirror `fn:` functions that do not belong to `DFDLX_NS`.
        // Verifies `DFDLErrorKind::SchemaDefinition` is returned.
        assert_eq!(
            eval_fn_call(
                &QName::new("round-half-to-even", Some(String::from("dfdlx")), None),
                &[DfdlValue::Double(2.5)],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // `sayHello` is only registered in `scala/sudfs`, never in `scala/iudfs` (`SchemaDefinition`).
        // Guards against dispatch switching purely on local function name without checking namespace URI.
        // Verifies `DFDLErrorKind::SchemaDefinition` is returned.
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace("http://example.com/scala/iudfs", "sayHello", Some("i")),
                &[],
                &ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );

        // Pre-resolved `QName` for `javaudfs:stringfunctions` `compare()` returns `Boolean(true)` on equal strings.
        // Verifies `QName::namespace` bypasses empty `in_scope_namespaces` during direct UDF invocation.
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace(
                    "urn:example:com:javaudfs:stringfunctions",
                    "compare",
                    Some("str"),
                ),
                &[DfdlValue::String(String::from("abc")), DfdlValue::String(String::from("abc"))],
                &ctx,
            )
            .unwrap(),
            DfdlValue::Boolean(true)
        );
    }

    /// Verifies `FunctionRegistry` trait dispatch (`UserDefinedFunction` and
    /// `FunctionNamespaceProvider`), registration precedence, default-namespace UDF invocation,
    /// arity validation, and per-context registry isolation.
    ///
    /// Confirms that:
    /// 1. Individual `UserDefinedFunction` registrations override `FunctionNamespaceProvider`
    ///    handlers for the same `(namespace, local_name)`.
    /// 2. Later `register_namespace` providers override earlier providers in the same URI.
    /// 3. Binding a default namespace `""` lets unprefixed custom UDF calls resolve without
    ///    shadowing standard XPath built-ins (`concat`).
    /// 4. Attaching an empty `FunctionRegistry` via `with_function_registry` isolates the
    ///    context from global/TDML test UDFs.
    ///
    /// # Precedence & Isolation Design
    /// - **Tier 1 (highest)**: `FunctionRegistry::register_function` (`UserDefinedFunction`).
    /// - **Tier 2**: `FunctionRegistry::register_namespace` (`FunctionNamespaceProvider`) scanned in
    ///   reverse registration order so later providers override earlier ones.
    /// - **Tier 3**: Unprefixed calls check the active default namespace (`""`) in the registry
    ///   before falling back to `FN_NS` built-ins (`concat`).
    /// - **Isolation**: Providing an explicit `FunctionRegistry` disables implicit fallback to
    ///   global TDML test UDF shims.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    #[test]
    fn test_function_registry_traits_precedence_and_isolation() {
        use alloc::sync::Arc;
        use crate::expr::{parse_expr, FunctionNamespaceProvider, FunctionRegistry, UserDefinedFunction};

        /// Test UDF implementing `UserDefinedFunction` that echoes its single argument prefixed
        /// by an instance tag under `urn:test:custom-ext`.
        ///
        /// Stores an identifier tag (`self.0`) so assertions can verify which registered handler won
        /// precedence resolution.
        struct UpperEchoFn(&'static str);
        impl UserDefinedFunction for UpperEchoFn {
            /// Returns the fixed extension namespace URI `urn:test:custom-ext`.
            ///
            /// # Returns
            /// Static namespace URI string slice matched by `FunctionRegistry` lookups.
            fn namespace(&self) -> &str {
                "urn:test:custom-ext"
            }
            /// Returns the registered local function name `"echo"`.
            ///
            /// # Returns
            /// Unqualified local name registered under `urn:test:custom-ext`.
            fn name(&self) -> &str {
                "echo"
            }
            /// Enforces an exact 1-argument arity `(1, 1)`.
            ///
            /// # Returns
            /// `Some((1, 1))` indicating minimum and maximum allowed argument counts.
            fn arity(&self) -> Option<(usize, usize)> {
                Some((1, 1))
            }
            /// Formats `"<tag>:<arg0>"` as a `DfdlValue::String`.
            ///
            /// # Arguments
            /// - `args`: Evaluated call arguments; expects `args[0]` to be present.
            /// - `_ctx`: Expression evaluation context (unused by this stateless fixture).
            ///
            /// # Errors
            /// Propagates index errors from `get_checked` if invoked directly without arity gating.
            fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
                // Extract required first argument via bounds-checked helper.
                let s = alloc::format!("{}:{}", self.0, crate::util::get_checked(args, 0)?);
                Ok(DfdlValue::String(s))
            }
        }

        /// Test namespace provider implementing `FunctionNamespaceProvider` for `"echo"` and
        /// `"tag"` under `urn:test:custom-ext` to exercise precedence ordering.
        ///
        /// Stores a provider label (`self.0`, e.g., `"first"` or `"second"`) emitted in return
        /// strings to distinguish override order.
        struct ProviderNs(&'static str);
        impl FunctionNamespaceProvider for ProviderNs {
            /// Returns the shared test extension namespace URI `urn:test:custom-ext`.
            ///
            /// # Returns
            /// Namespace URI handled by this provider instance.
            fn namespace(&self) -> &str {
                "urn:test:custom-ext"
            }
            /// Reports membership for `"echo"` and `"tag"` within this provider.
            ///
            /// # Arguments
            /// - `local_name`: Unqualified function name to query.
            ///
            /// # Returns
            /// `true` only for `"echo"` and `"tag"`.
            fn contains(&self, local_name: &str) -> bool {
                matches!(local_name, "echo" | "tag")
            }
            /// Returns `(1, 2)` arity bounds for `"tag"` and unconstrained `None` for `"echo"`.
            ///
            /// # Arguments
            /// - `local_name`: Unqualified function name to query.
            ///
            /// # Returns
            /// `Some((1, 2))` for `"tag"` and `None` otherwise.
            fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
                (local_name == "tag").then_some((1, 2))
            }
            /// Dispatches `"echo"` and `"tag"` calls, returning `None` for unrecognized names.
            ///
            /// # Arguments
            /// - `local_name`: Unqualified function name inside `urn:test:custom-ext`.
            /// - `args`: Evaluated argument slice.
            /// - `_ctx`: Expression evaluation context (unused).
            ///
            /// # Returns
            /// `Some(Ok(DfdlValue::String(...)))` for `"echo"` or `"tag"`, and `None` otherwise.
            fn call(
                &self,
                local_name: &str,
                args: &[DfdlValue],
                _ctx: &ExprContext<'_>,
            ) -> Option<DFDLResult<DfdlValue>> {
                match local_name {
                    // Format `"provider-<id>:<arg0>"` for `"echo"` (defaults to empty string if 0 args).
                    "echo" => Some(Ok(DfdlValue::String(alloc::format!(
                        "provider-{}:{}",
                        self.0,
                        args.first().map(|v| alloc::format!("{}", v)).unwrap_or_default()
                    )))),
                    // Format `"<id>:<argc>"` for `"tag"`, encoding provider label and argument count.
                    "tag" => Some(Ok(DfdlValue::String(alloc::format!(
                        "{}:{}",
                        self.0,
                        args.len()
                    )))),
                    // Return `None` so unknown local names fall through or raise `SchemaDefinition`.
                    _ => None,
                }
            }
        }

        // Arrange: register two namespace providers and one per-function override into a local registry.
        let mut reg = FunctionRegistry::new();
        // Register `"first"` provider first, then `"second"` provider for the same `urn:test:custom-ext` URI.
        reg.register_namespace(Arc::new(ProviderNs("first")));
        reg.register_namespace(Arc::new(ProviderNs("second")));
        // Register per-function `UpperEchoFn("fn-override")` which must outrank any namespace provider.
        reg.register_function(Arc::new(UpperEchoFn("fn-override")));

        // Bind both default (`""`) and prefixed (`"ce"`) namespaces to `urn:test:custom-ext`.
        let path = InfosetPath::root();
        // `""` sets the active default function namespace for unprefixed UDF calls like `tag(...)`.
        let ns_bindings = alloc::vec![
            (String::new(), String::from("urn:test:custom-ext")),
            (String::from("ce"), String::from("urn:test:custom-ext")),
        ];
        // Attach both namespace bindings and custom `FunctionRegistry` to the context.
        let mut ctx = ExprContext::new(None, &path, &[])
            .with_namespaces(&ns_bindings)
            .with_function_registry(&reg);

        // Per-function registration (`UpperEchoFn`) takes precedence over per-namespace providers.
        // Even though `"second"` handles `"echo"`, `UpperEchoFn` wins.
        assert_eq!(
            eval_expr(&parse_expr("ce:echo('world')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("fn-override:world"))
        );
        // Later `FunctionNamespaceProvider` (`"second"`) takes precedence over earlier (`"first"`).
        assert_eq!(
            eval_expr(&parse_expr("ce:tag('x', 'y')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("second:2"))
        );
        // Default-namespace unprefixed UDF call `tag('only-one')` resolves via `"" -> urn:test:custom-ext`.
        assert_eq!(
            eval_expr(&parse_expr("tag('only-one')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("second:1"))
        );
        // Standard unprefixed XPath `concat` still resolves when `""` is bound to a custom UDF namespace.
        // Confirms default-namespace UDF lookup falls back to `FN_NS` when no custom handler claims `concat`.
        assert_eq!(
            eval_expr(&parse_expr("concat('a', 'b')").unwrap(), &mut ctx).unwrap(),
            DfdlValue::String(String::from("ab"))
        );

        // Calling `ce:echo` with 2 arguments violates `(1, 1)` arity and fails with `SchemaDefinition`.
        let bad_arity = eval_expr(&parse_expr("ce:echo('a', 'b')").unwrap(), &mut ctx).unwrap_err();
        assert_eq!(bad_arity.kind, DFDLErrorKind::SchemaDefinition);

        // Context-scoped isolation: attaching an empty `FunctionRegistry` hides global/test UDFs.
        // Ensures schemas configured with an explicit registry do not inherit TDML/built-in test shims.
        let empty_reg = FunctionRegistry::new();
        let iso_ctx = ExprContext::new(None, &path, &[]).with_function_registry(&empty_reg);
        assert_eq!(
            eval_fn_call(
                &QName::with_namespace("http://example.com/scala/sudfs", "sayHello", Some("s")),
                &[],
                &iso_ctx,
            )
            .unwrap_err()
            .kind,
            DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies end-to-end `ParserEngine` (`inputValueCalc`), `UnparserEngine` (`outputValueCalc`),
    /// and static semantic arity validation (`validate_query_style_paths`) with custom
    /// `FunctionRegistry` instances and aliased XPath prefixes.
    ///
    /// Confirms that:
    /// 1. `ParserEngine::with_function_registry` evaluates `dfdl:inputValueCalc="{ custom:shout('hello') }"`
    ///    into `"HELLO"`.
    /// 2. `UnparserEngine::with_function_registry` evaluates `dfdl:outputValueCalc="{ custom:shout('ok') }"`
    ///    into `"OK"` bytes on the wire.
    /// 3. `validate_query_style_paths` statically rejects `myfn:abs(1, 2)` when `myfn:` is aliased
    ///    to `FN_NS` and surfaces `"myfn:abs"` in the `SchemaDefinition` diagnostic.
    ///
    /// # Integration Scenarios
    /// - **Parser `inputValueCalc`**: Evaluates `{ custom:shout('hello') }` against an empty
    ///   `SliceByteSource` (`0` bytes consumed) using `ParserEngine::with_function_registry`.
    /// - **Unparser `outputValueCalc`**: Overwrites placeholder infoset value `"xx"` with computed
    ///   `{ custom:shout('ok') }` (`b"OK"`) using `UnparserEngine::with_function_registry`.
    /// - **HIR static validation**: Calls `validate_query_style_paths` on `{ myfn:abs(1, 2) }`
    ///   with `myfn:` bound to `FN_NS`, verifying compile-time `SchemaDefinition` diagnostics
    ///   retain the user's lexical prefix `"myfn:abs"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    #[test]
    fn test_engines_with_function_registry_and_static_aliased_validation() {
        use alloc::sync::Arc;
        use crate::expr::{parse_expr, FunctionRegistry, UserDefinedFunction};
        use crate::infoset::{InfosetDocument, InfosetElement, ElementState};
        use crate::io::{BitOrder, BitReader, BitWriter, ByteOrder, SliceByteSource, VecByteSink};
        use crate::kernel::{ParserEngine, UnparserEngine};
        use crate::schema::builder::SchemaBuilder;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, DfdlProp, LengthKind, Representation,
            ResolvedProperties, TermKind,
        };

        /// Test UDF converting its single stringified argument to ASCII/Unicode uppercase.
        struct ShoutFn;
        impl UserDefinedFunction for ShoutFn {
            /// Returns the engine-integration test namespace `urn:test:engine-udfs`.
            ///
            /// # Returns
            /// Static namespace URI bound to the `custom:` prefix in test schemas.
            fn namespace(&self) -> &str {
                "urn:test:engine-udfs"
            }
            /// Returns the registered local function name `"shout"`.
            ///
            /// # Returns
            /// Unqualified local name `"shout"`.
            fn name(&self) -> &str {
                "shout"
            }
            /// Enforces an exact 1-argument arity `(1, 1)`.
            ///
            /// # Returns
            /// `Some((1, 1))` requiring a single operand.
            fn arity(&self) -> Option<(usize, usize)> {
                Some((1, 1))
            }
            /// Uppercases the string representation of `args[0]`.
            ///
            /// # Arguments
            /// - `args`: Evaluated call arguments; reads `args[0]`.
            /// - `_ctx`: Expression evaluation context (unused).
            ///
            /// # Errors
            /// Returns an error if `args[0]` is missing.
            fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
                // Format `args[0]` via `Display` and convert to uppercase.
                let s = alloc::format!("{}", crate::util::get_checked(args, 0)?);
                Ok(DfdlValue::String(s.to_uppercase()))
            }
        }

        // Arrange: build a `FunctionRegistry` with `ShoutFn` and reusable namespace bindings.
        let mut reg = FunctionRegistry::new();
        reg.register_function(Arc::new(ShoutFn));

        // Bind `custom:` to the UDF namespace and `xs:` to XML Schema for compiled schema terms.
        let ns_list = alloc::vec![
            (String::from("custom"), String::from("urn:test:engine-udfs")),
            (String::from("xs"), String::from(crate::expr::eval::functions::XSD_NS)),
        ];

        // 1. `ParserEngine::with_function_registry` evaluating `dfdl:inputValueCalc="{ custom:shout('hello') }"`.
        // Configure delimited text representation properties with the `inputValueCalc` expression.
        let mut pb = SchemaBuilder::new();
        let mut ivc_props = ResolvedProperties {
            // Inherit `custom:` and `xs:` namespace bindings onto `/root/msg`.
            in_scope_namespaces: ns_list.clone(),
            // Text representation avoids requiring binary numeric framing properties.
            representation: Representation::Text,
            // Delimited length kind suffices for a zero-byte `inputValueCalc` element.
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        // Parse `{ custom:shout('hello') }` into an AST-backed `DfdlProp`.
        let ivc_raw = "{ custom:shout('hello') }";
        ivc_props.input_value_calc_prop = Some(DfdlProp::expression(
            ivc_raw,
            parse_expr(ivc_raw).unwrap(),
        ));
        // Compile a single calculated string leaf `/root/msg` (`minOccurs=1, maxOccurs=1`) inside an inline sequence.
        let ivc_leaf = pb
            .add_term_with_props(
                QName::local("msg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("msg"),
                    // Simple string type matches `ShoutFn`'s `DfdlValue::String` return value.
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    // Required scalar element (`1..1`), non-nillable, no static default.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ivc_props,
            )
            .unwrap();
        // Wrap `/root/msg` in an anonymous sequence and attach to `/root`.
        let pseq = pb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ivc_leaf],
                }),
            )
            .unwrap();
        // Build the complex root element `/root` referencing sequence `pseq`.
        let proot = pb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex type wraps sequence `pseq`.
                    type_ir: CompiledType::Complex(pseq),
                    // Root element is a single required non-nillable occurrence.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Mark `/root` as schema root and lower to semantic IR.
        pb.set_root(proot);
        let pschema = pb.build_semantic().unwrap();

        // Parse against an empty byte slice since `inputValueCalc` consumes zero bitstream bytes.
        // Configure MSB-first / big-endian reader over empty input.
        let mut reader = BitReader::new(
            // Empty input source proves no wire bytes are consumed for `inputValueCalc`.
            SliceByteSource::new(&[]),
            // Standard DFDL default bit order (`MostSignificantBitFirst`).
            BitOrder::MostSignificantBitFirst,
            // Standard DFDL default byte order (`BigEndian`).
            ByteOrder::BigEndian,
        );
        // Attach `reg` to `ParserEngine` so `custom:shout` resolves during parse evaluation.
        let mut parser = ParserEngine::new(&pschema, &mut reader).with_function_registry(&reg);
        let doc = parser.parse_document().unwrap();
        // Assert: `/root/msg` received `"HELLO"` from `custom:shout('hello')`.
        let root_el = doc.root.as_ref().unwrap();
        let crate::infoset::InfosetNode::Element(msg_el) = &root_el.children[0];
        assert_eq!(msg_el.state, ElementState::Value(DfdlValue::String(String::from("HELLO"))));

        // 2. `UnparserEngine::with_function_registry` evaluating `dfdl:outputValueCalc="{ custom:shout('ok') }"`.
        // Configure explicit 2-byte text representation so `"OK"` serializes as 2 ASCII bytes.
        let mut ub = SchemaBuilder::new();
        let mut ovc_props = ResolvedProperties {
            in_scope_namespaces: ns_list,
            // Text representation encodes string characters directly into UTF-8/ASCII bytes.
            representation: Representation::Text,
            // Explicit 2-byte length ensures unparser writes exact `"OK"` bytes without delimiters.
            length_kind: LengthKind::Explicit,
            // Fixed 2-unit length matching `"OK"` byte width.
            length: Some(2),
            length_prop: Some(DfdlProp::constant(2)),
            ..Default::default()
        };
        // Parse `{ custom:shout('ok') }` into `output_value_calc_prop`.
        let ovc_raw = "{ custom:shout('ok') }";
        ovc_props.output_value_calc_prop = Some(DfdlProp::expression(
            ovc_raw,
            parse_expr(ovc_raw).unwrap(),
        ));
        // Compile a 2-byte explicit-length calculated element `/root/msg` for unparsing.
        let ovc_leaf = ub
            .add_term_with_props(
                QName::local("msg"),
                TermKind::Element(CompiledElement {
                    name: QName::local("msg"),
                    // Simple string element whose value is overwritten by `outputValueCalc`.
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
                    // Required scalar element (`1..1`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ovc_props,
            )
            .unwrap();
        // Wrap unparse leaf in a sequence under `/root` and lower to semantic schema.
        let useq = ub
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![ovc_leaf],
                }),
            )
            .unwrap();
        // Build the complex root element `/root` referencing sequence `useq`.
        let uroot = ub
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    // Complex root wrapping sequence `useq`.
                    type_ir: CompiledType::Complex(useq),
                    // Single root occurrence (`1..1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Finalize semantic schema for unparser execution.
        ub.set_root(uroot);
        let uschema = ub.build_semantic().unwrap();

        // Supply dummy infoset value `"xx"` which `outputValueCalc` overwrites with `"OK"`.
        let mut u_root_el = InfosetElement::complex(QName::local("root"));
        // Attach `/root/msg` child carrying placeholder `"xx"` to confirm OVC recomputation overrides it.
        u_root_el
            .try_add_child(crate::infoset::InfosetNode::Element(InfosetElement::simple(
                QName::local("msg"),
                ElementState::Value(DfdlValue::String(String::from("xx"))),
            )))
            .unwrap();
        let udoc = InfosetDocument::with_root(u_root_el);
        // Unparse into an in-memory sink with `UnparserEngine::with_function_registry`.
        let mut writer = BitWriter::new(
            // Growable byte vector sink capturing serialized wire output.
            VecByteSink::new(),
            // Standard DFDL MSB-first bit order.
            BitOrder::MostSignificantBitFirst,
            // Standard DFDL big-endian byte order.
            ByteOrder::BigEndian,
        );
        // Attach `reg` to `UnparserEngine` so `custom:shout('ok')` evaluates during unparsing.
        let mut unparser = UnparserEngine::new(&uschema, &mut writer).with_function_registry(&reg);
        unparser.unparse_document(&udoc).unwrap();
        // Assert: wire output equals `b"OK"` produced by `custom:shout('ok')`.
        let bytes = writer.into_sink().into_vec();
        assert_eq!(bytes, b"OK");

        // 3. Static schema validation catches arity mismatches on aliased XPath prefixes (`myfn:abs(1, 2)`).
        // Bind `myfn:` to `FN_NS` to verify arity table lookup uses URI rather than literal `"fn"`.
        let mut sb = SchemaBuilder::new();
        let mut bad_props = ResolvedProperties {
            in_scope_namespaces: alloc::vec![(
                String::from("myfn"),
                String::from(crate::expr::eval::functions::FN_NS),
            )],
            // Text delimited defaults allow HIR construction so static expression check runs.
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        // Attach invalid 2-arg `myfn:abs(1, 2)` expression to `input_value_calc_prop`.
        let bad_raw = "{ myfn:abs(1, 2) }";
        bad_props.input_value_calc_prop = Some(DfdlProp::expression(
            bad_raw,
            parse_expr(bad_raw).unwrap(),
        ));
        // Build single-root HIR and lower semantic model for static path/expression validation.
        let bad_root = sb
            .add_term_with_props(
                QName::local("bad"),
                TermKind::Element(CompiledElement {
                    name: QName::local("bad"),
                    // `Int` simple type accepts numeric `abs(...)` result statically, isolating the arity error.
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    // Required scalar root element (`1..1`), non-nillable.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bad_props,
            )
            .unwrap();
        // Finalize HIR and lower semantic state before running `validate_query_style_paths`.
        sb.set_root(bad_root);
        let bad_hir = sb.build().unwrap();
        let mut bad_semantic =
            crate::schema::semantic::SemanticLowerer::lower_ref(&bad_hir).unwrap();
        // Assert static validation rejects the 2-arg `abs` call and preserves the `myfn:abs` QName in the error.
        // Confirms static arity errors surface during HIR validation prior to runtime parsing.
        let val_err = bad_hir
            .validate_query_style_paths(&mut bad_semantic)
            .unwrap_err();
        assert_eq!(val_err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(val_err.message.as_str().contains("myfn:abs"));
    }

