//! Example User-Defined Functions (UDFs) registered for TDML conformance suites (`udfs.tdml`).
//!
//! # Architecture Role
//! Registers the sample Java and Scala UDF namespaces expected by Apache Daffodil's
//! `udfs.tdml` test suite into `dfdl_core`'s global `FunctionRegistry`. The TDML
//! suite runner invokes `init` before executing test cases so that schema expressions
//! referencing these extension functions resolve without JVM classloading.
//!
//! # Dispatch Modes & Invariants
//! - Exercises both `UserDefinedFunction` (per-function registration for `compare`,
//!   `replace`, and `sayHello`) and `FunctionNamespaceProvider` (namespace-wide
//!   registration for `ScalaIntUdfs` and `ScalaAllTypesUdfs`).
//! - Supports both prefixed QName calls (e.g. `jgsu:replace(...)`) and unprefixed
//!   calls resolved against an active XML default namespace (`xmlns="..."`).
//! - Registration is guarded by `INIT_ONCE` so repeated suite runs in the same process
//!   remain idempotent and lock-free after initialization.
//!
//! # Normative References
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) — DFDL expression language and function invocation
//! - [DFDL 1.0 §18.5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570223) — DFDL expression language syntax and namespaces
//! - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/) — User-Defined Function SPI contract
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — Test Data Markup Language runner semantics

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use std::sync::Once;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::get_checked;
use dfdl_core::infoset::DfdlValue;
use dfdl_expression::{
    set_default_function_init, ExprContext, FunctionNamespaceProvider, FunctionRegistry,
    UserDefinedFunction,
};

/// Namespace URI for Java-style string UDFs (`compare`, `replace`).
///
/// Conventionally bound to prefix `jgsu` or used as the default `xmlns` in `udfs.tdml`.
const JAVA_STR_NS: &str = "urn:example:com:javaudfs:stringfunctions";
/// Namespace URI for Scala zero-argument string UDFs (`sayHello`), prefix `sgsu`.
const SCALA_SUDFS_NS: &str = "http://example.com/scala/sudfs";
/// Namespace URI for Scala integer addition UDFs (`addBoxed`, `addPrimitive`), prefix `sgiu`.
const SCALA_IUDFS_NS: &str = "http://example.com/scala/iudfs";
/// Namespace URI for Scala primitive/boxed type-conversion UDFs, prefix `sgau`.
const SCALA_AUDFS_NS: &str = "http://example.com/scala/audfs";

/// Process-wide one-time initialization guard for `init`.
///
/// Ensures `set_default_function_init` is registered at most once even when multiple
/// TDML suites or test threads invoke `init` concurrently.
static INIT_ONCE: Once = Once::new();

/// Ensures the TDML example UDF providers are registered with `dfdl_core`.
///
/// Installs `register_tdml_udfs` as the lazy default initializer on `dfdl_core`'s
/// global `FunctionRegistry`. Deferring actual population until the first global
/// registry lookup avoids unnecessary allocations for schemas without UDFs.
///
/// # Normative References
/// - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
pub(super) fn init() {
    // Register the initializer callback once across all test threads.
    INIT_ONCE.call_once(|| {
        set_default_function_init(register_tdml_udfs);
    });
}

/// Populates a `FunctionRegistry` with all example UDFs required by `udfs.tdml`.
///
/// # Arguments
/// - `reg`: Mutable `FunctionRegistry` instance constructed lazily by `dfdl_core`
///   upon first access to the global fallback function registry.
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
fn register_tdml_udfs(reg: &mut FunctionRegistry) {
    // Register individual per-function UDFs (checked before namespace providers).
    reg.register_function(Arc::new(JavaCompareFn));
    reg.register_function(Arc::new(JavaReplaceFn));
    reg.register_function(Arc::new(SayHelloFn));
    // Register namespace-wide UDF providers for Scala integer and all-types suites.
    reg.register_namespace(Arc::new(ScalaIntUdfs));
    reg.register_namespace(Arc::new(ScalaAllTypesUdfs));
}

/// Stateless UDF implementing `urn:example:com:javaudfs:stringfunctions#compare`.
///
/// Models Daffodil's Java string comparison UDF, primarily exercised to verify
/// unprefixed function resolution when the default XML namespace is bound to
/// `JAVA_STR_NS`.
struct JavaCompareFn;

impl UserDefinedFunction for JavaCompareFn {
    /// Returns the XML namespace URI (`JAVA_STR_NS`) owning `compare`.
    fn namespace(&self) -> &str {
        JAVA_STR_NS
    }

    /// Returns the local function name `"compare"`.
    fn name(&self) -> &str {
        "compare"
    }

    /// Enforces exact 2-argument arity `(min=2, max=2)` before evaluation.
    fn arity(&self) -> Option<(usize, usize)> {
        Some((2, 2))
    }

    /// Compares two DFDL values for string-representation equality.
    ///
    /// # Arguments
    /// - `args`: Evaluated argument slice of length 2 (`[lhs, rhs]`).
    /// - `_ctx`: Expression evaluation context (unused by this pure function).
    ///
    /// # Returns
    /// `DfdlValue::Boolean(true)` if the `Display` string forms of both arguments match.
    ///
    /// # Errors
    /// Returns a `DFDLError` if fewer than 2 arguments are supplied (propagated from
    /// `get_checked`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        // Coerce both operands to their canonical DFDL string representations.
        let s1 = format!("{}", get_checked(args, 0)?);
        let s2 = format!("{}", get_checked(args, 1)?);
        // Return exact string equality as an `xs:boolean` value.
        Ok(DfdlValue::Boolean(s1 == s2))
    }
}

/// Stateless UDF implementing `urn:example:com:javaudfs:stringfunctions#replace`.
///
/// Models Daffodil's Java `String.replace(CharSequence, CharSequence)` UDF (`jgsu:replace`).
struct JavaReplaceFn;

impl UserDefinedFunction for JavaReplaceFn {
    /// Returns the XML namespace URI (`JAVA_STR_NS`) owning `replace`.
    fn namespace(&self) -> &str {
        JAVA_STR_NS
    }

    /// Returns the local function name `"replace"`.
    fn name(&self) -> &str {
        "replace"
    }

    /// Enforces exact 3-argument arity `(min=3, max=3)` before evaluation.
    fn arity(&self) -> Option<(usize, usize)> {
        Some((3, 3))
    }

    /// Replaces all literal occurrences of `pattern` in `target` with `replacement`.
    ///
    /// Unlike `fn:replace`, this performs literal substring substitution rather than
    /// regular-expression matching, matching Java's `String.replace`.
    ///
    /// # Arguments
    /// - `args`: Evaluated argument slice of length 3 (`[target, pattern, replacement]`).
    /// - `_ctx`: Expression evaluation context (unused).
    ///
    /// # Returns
    /// `DfdlValue::String` containing the substituted string.
    ///
    /// # Errors
    /// Returns a `DFDLError` if any of the 3 required arguments is missing.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        // Convert target, search literal, and replacement literal via `Display`.
        let target = format!("{}", get_checked(args, 0)?);
        let pattern = format!("{}", get_checked(args, 1)?);
        let replacement = format!("{}", get_checked(args, 2)?);
        // Perform literal non-overlapping left-to-right substring replacement.
        Ok(DfdlValue::String(target.replace(&pattern, &replacement)))
    }
}

/// Stateless zero-arity UDF implementing `http://example.com/scala/sudfs#sayHello`.
///
/// Used in `udfs.tdml` (`sgsu:sayHello()`) to verify that 0-argument user-defined
/// functions dispatch and return `xs:string` values properly.
struct SayHelloFn;

impl UserDefinedFunction for SayHelloFn {
    /// Returns the XML namespace URI (`SCALA_SUDFS_NS`) owning `sayHello`.
    fn namespace(&self) -> &str {
        SCALA_SUDFS_NS
    }

    /// Returns the local function name `"sayHello"`.
    fn name(&self) -> &str {
        "sayHello"
    }

    /// Enforces exact 0-argument arity `(min=0, max=0)` before evaluation.
    fn arity(&self) -> Option<(usize, usize)> {
        Some((0, 0))
    }

    /// Returns the constant greeting string `"Hello"`.
    ///
    /// # Arguments
    /// - `_args`: Empty evaluated argument slice (arity-checked to 0 elements).
    /// - `_ctx`: Expression evaluation context (unused).
    ///
    /// # Returns
    /// Always `Ok(DfdlValue::String("Hello"))`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    fn call(&self, _args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        // Emit the fixed greeting expected by the `no_args` TDML test case.
        Ok(DfdlValue::String(String::from("Hello")))
    }
}

/// Namespace-level provider serving `http://example.com/scala/iudfs` (`sgiu`).
///
/// Exposes both `addBoxed` and `addPrimitive`, which in JVM Daffodil test Scala
/// `Integer` vs `Int` parameter/return boxing, and in Rust share identical 32-bit
/// signed integer addition semantics.
struct ScalaIntUdfs;

impl FunctionNamespaceProvider for ScalaIntUdfs {
    /// Returns the XML namespace URI (`SCALA_IUDFS_NS`) served by this provider.
    fn namespace(&self) -> &str {
        SCALA_IUDFS_NS
    }

    /// Returns `true` if `local_name` is `"addBoxed"` or `"addPrimitive"`.
    ///
    /// # Arguments
    /// - `local_name`: Unprefixed local function name within `SCALA_IUDFS_NS`.
    fn contains(&self, local_name: &str) -> bool {
        matches!(local_name, "addBoxed" | "addPrimitive")
    }

    /// Returns `Some((2, 2))` for supported functions in this namespace, or `None` otherwise.
    ///
    /// # Arguments
    /// - `local_name`: Unprefixed local function name to query.
    fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
        self.contains(local_name).then_some((2, 2))
    }

    /// Evaluates `addBoxed` or `addPrimitive` by strictly parsing two integers and summing them.
    ///
    /// # Arguments
    /// - `local_name`: Local function name within `SCALA_IUDFS_NS`.
    /// - `args`: Evaluated argument slice of length 2.
    /// - `_ctx`: Expression evaluation context (unused).
    ///
    /// # Returns
    /// - `None` if `local_name` is not handled by this provider.
    /// - `Some(Ok(DfdlValue::Int(...)))` containing the sum truncated/cast to `i32` (`xs:int`).
    ///
    /// # Errors
    /// Inside `Some(...)`, returns `DFDLErrorKind::SchemaDefinition` if a string/decimal
    /// argument cannot be parsed as an integer, or `DFDLErrorKind::Parse` for non-numeric
    /// value types.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    fn call(
        &self,
        local_name: &str,
        args: &[DfdlValue],
        _ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        // Reject unknown local names so the registry can fall through or report undefined.
        if !self.contains(local_name) {
            return None;
        }
        Some((|| {
            // Fetch both operands with bounds checking.
            let arg1 = get_checked(args, 0)?;
            let arg2 = get_checked(args, 1)?;
            // Strictly convert both operands to `i64`, rejecting non-numeric strings.
            let n1 = parse_i64_strict(arg1)?;
            let n2 = parse_i64_strict(arg2)?;
            // Saturate at `i64` bounds to avoid panics, then narrow to `xs:int` (`i32`).
            Ok(DfdlValue::Int(n1.saturating_add(n2) as i32))
        })())
    }
}

/// Namespace-level provider serving `http://example.com/scala/audfs` (`sgau`).
///
/// Mirrors Daffodil's "all types" UDF suite, testing primitive and boxed JVM numeric,
/// boolean, byte-array, `BigDecimal`, and `BigInteger` parameter/return mappings across
/// DFDL schema types (`xs:byte`, `xs:short`, `xs:long`, `xs:double`, `xs:float`,
/// `xs:boolean`, `xs:decimal`, `xs:integer`, and `xs:hexBinary`).
struct ScalaAllTypesUdfs;

impl FunctionNamespaceProvider for ScalaAllTypesUdfs {
    /// Returns the XML namespace URI (`SCALA_AUDFS_NS`) served by this provider.
    fn namespace(&self) -> &str {
        SCALA_AUDFS_NS
    }

    /// Returns `true` if `local_name` matches one of the 15 supported all-types UDFs.
    ///
    /// # Arguments
    /// - `local_name`: Unprefixed local function name within `SCALA_AUDFS_NS`.
    fn contains(&self, local_name: &str) -> bool {
        matches!(
            local_name,
            "primByteFunc"
                | "boxedByteFunc"
                | "primByteArrayFunc"
                | "primShortFunc"
                | "boxedShortFunc"
                | "primLongFunc"
                | "boxedLongFunc"
                | "primDoubleFunc"
                | "boxedDoubleFunc"
                | "primFloatFunc"
                | "boxedFloatFunc"
                | "primBooleanFunc"
                | "boxedBooleanFunc"
                | "javaBigDecimalFunc"
                | "javaBigIntegerFunc"
        )
    }

    /// Returns `Some((1, 1))` for every recognized function in this namespace, else `None`.
    ///
    /// # Arguments
    /// - `local_name`: Unprefixed local function name to query.
    fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
        self.contains(local_name).then_some((1, 1))
    }

    /// Dispatches a 1-argument all-types UDF and coerces the argument to the target `DfdlValue`.
    ///
    /// # Arguments
    /// - `local_name`: Local function name within `SCALA_AUDFS_NS`.
    /// - `args`: Evaluated argument slice of length 1.
    /// - `_ctx`: Expression evaluation context (unused).
    ///
    /// # Returns
    /// - `None` if `local_name` is outside `Self::contains`.
    /// - `Some(Ok(DfdlValue))` holding the converted value in the expected XSD-backed variant.
    ///
    /// # Errors
    /// Inside `Some(...)`, returns `DFDLErrorKind::SchemaDefinition` if `args` is empty
    /// or if an unreachable unknown function name is encountered.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056)
    fn call(
        &self,
        local_name: &str,
        args: &[DfdlValue],
        _ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        // Return `None` immediately when the function name is not in this namespace.
        if !self.contains(local_name) {
            return None;
        }
        Some((|| {
            // Retrieve the single required argument.
            let arg = get_checked(args, 0)?;
            // Coerce the input argument into the `DfdlValue` variant matching the UDF signature.
            match local_name {
                // Narrow integer-coerced value to signed 8-bit `xs:byte` (`i8`).
                "primByteFunc" | "boxedByteFunc" => Ok(DfdlValue::Byte(value_to_i64(arg) as i8)),
                // Preserve hex-string/byte-array representation as `String` for `xs:hexBinary`.
                "primByteArrayFunc" => Ok(DfdlValue::String(format!("{}", arg))),
                // Narrow integer-coerced value to signed 16-bit `xs:short` (`i16`).
                "primShortFunc" | "boxedShortFunc" => {
                    Ok(DfdlValue::Short(value_to_i64(arg) as i16))
                }
                // Coerce input to signed 64-bit `xs:long` (`i64`).
                "primLongFunc" | "boxedLongFunc" => Ok(DfdlValue::Long(value_to_i64(arg))),
                // Coerce input to 64-bit IEEE 754 `xs:double` (`f64`).
                "primDoubleFunc" | "boxedDoubleFunc" => Ok(DfdlValue::Double(value_to_f64(arg))),
                // Coerce input to 32-bit IEEE 754 `xs:float` (`f32`).
                "primFloatFunc" | "boxedFloatFunc" => {
                    Ok(DfdlValue::Float(value_to_f64(arg) as f32))
                }
                // Coerce input to `xs:boolean`.
                "primBooleanFunc" | "boxedBooleanFunc" => {
                    Ok(DfdlValue::Boolean(value_to_bool(arg)))
                }
                // Preserve arbitrary-precision decimal/integer literals losslessly via string form.
                "javaBigDecimalFunc" | "javaBigIntegerFunc" => {
                    Ok(DfdlValue::Decimal(format!("{}", arg)))
                }
                // Defensive guard; unreachable because `self.contains(local_name)` already passed.
                _ => Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Unknown UDF function",
                )),
            }
        })())
    }
}

/// Strictly parses a `DfdlValue` into a signed 64-bit integer (`i64`) for `ScalaIntUdfs`.
///
/// Used by `addBoxed` and `addPrimitive` so that invalid string operands produce the
/// `SchemaDefinition` error expected by the `incorrect_arg_type` TDML test case.
///
/// # Arguments
/// - `val`: Reference to an evaluated `DfdlValue` operand.
///
/// # Returns
/// Parsed `i64` value for integer variants or trimmed integer-formatted strings/decimals.
/// Note that `DfdlValue::UnsignedLong` is bit-cast via `as i64`.
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition` when `val` is `String` or `Decimal` and cannot
///   be parsed as a base-10 `i64`.
/// - `DFDLErrorKind::Parse` when `val` is any other non-integer variant (e.g. `Boolean`,
///   `Float`, `Double`, or `Nil`).
///
/// # Normative References
/// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224)
fn parse_i64_strict(val: &DfdlValue) -> DFDLResult<i64> {
    match val {
        // Widen all signed and sub-64-bit unsigned integer variants losslessly into `i64`.
        DfdlValue::Int(n) => Ok(i64::from(*n)),
        DfdlValue::Long(n) => Ok(*n),
        DfdlValue::Short(n) => Ok(i64::from(*n)),
        DfdlValue::Byte(n) => Ok(i64::from(*n)),
        // Wrap `u64` values above `i64::MAX` via two's-complement bit cast.
        DfdlValue::UnsignedLong(n) => Ok(*n as i64),
        DfdlValue::UnsignedInt(n) => Ok(i64::from(*n)),
        DfdlValue::UnsignedShort(n) => Ok(i64::from(*n)),
        DfdlValue::UnsignedByte(n) => Ok(i64::from(*n)),
        // Trim whitespace and parse string/decimal literals; report SD error matching Daffodil.
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<i64>().map_err(|_| {
            DFDLError::sde(
                dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                &format!("Cannot convert '{}' from String type to numeric", s),
            )
        }),
        // Reject booleans, floating-point values, and complex/nil variants as type mismatches.
        _ => Err(DFDLError::parse_static(
            dfdl_core::ParseKind::InvalidBooleanLexical,
            "Type mismatch in add function",
        )),
    }
}

/// Lossily coerces a `DfdlValue` into a signed 64-bit integer (`i64`), defaulting to `0`.
///
/// Used by `ScalaAllTypesUdfs` integer-returning functions (`Byte`, `Short`, `Long`),
/// where caller test cases pass numeric literals or strings and no error return is modeled.
///
/// # Arguments
/// - `val`: Reference to an evaluated `DfdlValue`.
///
/// # Returns
/// Converted `i64` value; floating-point inputs truncate toward zero, `UnsignedLong`
/// wraps via `as i64`, and unparseable strings or unsupported variants return `0`.
fn value_to_i64(val: &DfdlValue) -> i64 {
    match val {
        // Direct widening for signed and sub-64-bit unsigned integer types.
        DfdlValue::Int(n) => i64::from(*n),
        DfdlValue::Long(n) => *n,
        DfdlValue::Short(n) => i64::from(*n),
        DfdlValue::Byte(n) => i64::from(*n),
        DfdlValue::UnsignedLong(n) => *n as i64,
        DfdlValue::UnsignedInt(n) => i64::from(*n),
        DfdlValue::UnsignedShort(n) => i64::from(*n),
        DfdlValue::UnsignedByte(n) => i64::from(*n),
        // Truncate IEEE 754 floats toward zero (saturating in Rust 1.45+).
        DfdlValue::Float(f) => *f as i64,
        DfdlValue::Double(f) => *f as i64,
        // Parse trimmed decimal-integer text, falling back to `0` on failure.
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<i64>().unwrap_or(0),
        // Non-numeric variants coerce to `0`.
        _ => 0,
    }
}

/// Lossily coerces a `DfdlValue` into a 64-bit IEEE 754 float (`f64`), defaulting to `0.0`.
///
/// Used by `ScalaAllTypesUdfs` floating-point functions (`primDoubleFunc`,
/// `boxedDoubleFunc`, `primFloatFunc`, `boxedFloatFunc`).
///
/// # Arguments
/// - `val`: Reference to an evaluated `DfdlValue`.
///
/// # Returns
/// Converted `f64` value (`Long`/`UnsignedLong` may lose precision beyond 53 bits of
/// significand; unparseable strings and unsupported variants return `0.0`).
fn value_to_f64(val: &DfdlValue) -> f64 {
    match val {
        // Direct float/double conversion.
        DfdlValue::Double(f) => *f,
        DfdlValue::Float(f) => f64::from(*f),
        // Convert signed and unsigned integer types to `f64`.
        DfdlValue::Int(n) => f64::from(*n),
        DfdlValue::Long(n) => *n as f64,
        DfdlValue::Short(n) => f64::from(*n),
        DfdlValue::Byte(n) => f64::from(*n),
        DfdlValue::UnsignedLong(n) => *n as f64,
        DfdlValue::UnsignedInt(n) => f64::from(*n),
        DfdlValue::UnsignedShort(n) => f64::from(*n),
        DfdlValue::UnsignedByte(n) => f64::from(*n),
        // Parse trimmed numeric strings/decimals, defaulting to `0.0` on failure.
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        // Non-numeric variants coerce to `0.0`.
        _ => 0.0,
    }
}

/// Coerces a `DfdlValue` into a `bool` using XPath/DFDL effective-boolean-like rules.
///
/// Used by `ScalaAllTypesUdfs` boolean functions (`primBooleanFunc`, `boxedBooleanFunc`).
///
/// # Arguments
/// - `val`: Reference to an evaluated `DfdlValue`.
///
/// # Returns
/// - `true` for `Boolean(true)`, non-zero integers, non-zero non-NaN floats/doubles,
///   and strings equal to `"true"` (ASCII case-insensitive) or `"1"`.
/// - `false` for all other values, including `NaN`, `0`, `"false"`, and unsupported types.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) — Effective Boolean Value (`fn:boolean`)
fn value_to_bool(val: &DfdlValue) -> bool {
    match val {
        // Preserve explicit boolean values directly.
        DfdlValue::Boolean(b) => *b,
        // Any non-zero signed or unsigned integer is truthy.
        DfdlValue::Int(n) => *n != 0,
        DfdlValue::Long(n) => *n != 0,
        DfdlValue::Short(n) => *n != 0,
        DfdlValue::Byte(n) => *n != 0,
        DfdlValue::UnsignedLong(n) => *n != 0,
        DfdlValue::UnsignedInt(n) => *n != 0,
        DfdlValue::UnsignedShort(n) => *n != 0,
        DfdlValue::UnsignedByte(n) => *n != 0,
        // Floating-point values are truthy only when neither `0.0` (`-0.0`) nor `NaN`.
        DfdlValue::Float(f) => *f != 0.0 && !f.is_nan(),
        DfdlValue::Double(f) => *f != 0.0 && !f.is_nan(),
        // Match XML Schema `xs:boolean` lexical truthy literals `"true"` and `"1"`.
        DfdlValue::String(s) => s.eq_ignore_ascii_case("true") || s == "1",
        // All remaining variants (e.g., `Decimal`, `Nil`, binary) evaluate to `false`.
        _ => false,
    }
}
