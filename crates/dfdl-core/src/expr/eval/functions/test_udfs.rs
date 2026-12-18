//! Unit-test UDF fixtures registered via `FunctionRegistry` for `dfdl-core` tests.
//!
//! # Purpose
//! Provides lightweight, deterministic Rust implementations of the example Java and Scala
//! User-Defined Functions (UDFs) used across Apache Daffodil's UDF test suite. These fixtures
//! allow `dfdl-core` unit tests to verify both single-function (`UserDefinedFunction`) and
//! namespace-provider (`FunctionNamespaceProvider`) registration, prefix/default-namespace
//! resolution, arity checking, type coercion, and error propagation without requiring a JVM.
//!
//! # Architecture Role
//! Exported only under `#[cfg(test)]` via `build_test_function_registry`, which is wired into
//! the test global registry initializer in `super::registry`. Four fixture namespaces are
//! populated:
//! - `urn:example:com:javaudfs:stringfunctions`: `compare`, `replace`
//! - `http://example.com/scala/sudfs`: `sayHello`
//! - `http://example.com/scala/iudfs`: `addBoxed`, `addPrimitive`
//! - `http://example.com/scala/audfs`: primitive, boxed, byte-array, and big-number echo helpers
//!
//! # Key Invariants
//! - All implementations are `no_std` + `alloc` compatible and `Send + Sync`.
//! - Error kinds match Daffodil's UDF contract (`SchemaDefinition` for lexical conversion or
//!   unknown-function failures, `Parse` for runtime operand type mismatches in `ScalaIntUdfs`).
//!
//! # Normative References
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions)
//! - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;

use super::registry::{FunctionNamespaceProvider, FunctionRegistry, UserDefinedFunction};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::eval::context::ExprContext;
use crate::expr::eval::helpers::{value_to_bool, value_to_f64, value_to_i64};
use crate::infoset::value::DfdlValue;
use crate::util::get_checked;

/// XML namespace URI for the Java string-function UDF fixture (`compare`, `replace`).
const JAVA_STR_NS: &str = "urn:example:com:javaudfs:stringfunctions";
/// XML namespace URI for the Scala string UDF fixture (`sayHello`).
const SCALA_SUDFS_NS: &str = "http://example.com/scala/sudfs";
/// XML namespace URI for the Scala integer-addition UDF fixture (`addBoxed`, `addPrimitive`).
const SCALA_IUDFS_NS: &str = "http://example.com/scala/iudfs";
/// XML namespace URI for the Scala all-types coercion UDF fixture (`*Func`).
const SCALA_AUDFS_NS: &str = "http://example.com/scala/audfs";

/// Test `UserDefinedFunction` modeling Daffodil's Java `compare(s1, s2)` string UDF.
///
/// Formats both positional arguments using their `Display` representation and returns
/// `DfdlValue::Boolean(true)` when the resulting strings are equal, `false` otherwise.
struct JavaCompareFn;

impl UserDefinedFunction for JavaCompareFn {
    /// Returns the Java string UDF namespace URI (`JAVA_STR_NS`).
    fn namespace(&self) -> &str {
        JAVA_STR_NS
    }

    /// Returns the XML local function name `"compare"`.
    fn name(&self) -> &str {
        "compare"
    }

    /// Enforces exact binary arity `(2, 2)` via `FunctionRegistry` prior to `call`.
    fn arity(&self) -> Option<(usize, usize)> {
        Some((2, 2))
    }

    /// Evaluates string equality between two evaluated `DfdlValue` arguments.
    ///
    /// # Arguments
    /// - `args`: Slice expected to hold exactly 2 values (`left`, `right`), coerced to strings
    ///   via `Display`.
    /// - `_ctx`: Expression evaluation context (unused by this pure fixture).
    ///
    /// # Returns
    /// `DfdlValue::Boolean(s1 == s2)` after stringifying both operands.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` via `get_checked` if `args.len() < 2`.
    fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        // Stringify both operands using `DfdlValue`'s `Display` formatting.
        let s1 = format!("{}", get_checked(args, 0)?);
        let s2 = format!("{}", get_checked(args, 1)?);
        // Return `xs:boolean` indicating exact lexical equality.
        Ok(DfdlValue::Boolean(s1 == s2))
    }
}

/// Test `UserDefinedFunction` modeling Daffodil's Java `replace(target, pattern, replacement)` UDF.
///
/// Performs literal substring replacement (`str::replace`) rather than regex matching.
struct JavaReplaceFn;

impl UserDefinedFunction for JavaReplaceFn {
    /// Returns the Java string UDF namespace URI (`JAVA_STR_NS`).
    fn namespace(&self) -> &str {
        JAVA_STR_NS
    }

    /// Returns the XML local function name `"replace"`.
    fn name(&self) -> &str {
        "replace"
    }

    /// Enforces exact ternary arity `(3, 3)` via `FunctionRegistry` prior to `call`.
    fn arity(&self) -> Option<(usize, usize)> {
        Some((3, 3))
    }

    /// Replaces all literal occurrences of `args[1]` in `args[0]` with `args[2]`.
    ///
    /// # Arguments
    /// - `args`: 3-element slice `[target, pattern, replacement]`, each stringified via `Display`.
    /// - `_ctx`: Expression evaluation context (unused).
    ///
    /// # Returns
    /// `DfdlValue::String` containing the rewritten string.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` via `get_checked` if fewer than 3 arguments
    /// are supplied.
    fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        // Extract and stringify positional `(target, pattern, replacement)` operands.
        let target = format!("{}", get_checked(args, 0)?);
        let pattern = format!("{}", get_checked(args, 1)?);
        let replacement = format!("{}", get_checked(args, 2)?);
        // Perform non-overlapping literal substring substitution.
        Ok(DfdlValue::String(target.replace(&pattern, &replacement)))
    }
}

/// Test `UserDefinedFunction` modeling Daffodil's zero-argument Scala `sayHello()` UDF.
///
/// Always evaluates to the constant string `"Hello"` to exercise 0-arity UDF dispatch.
struct SayHelloFn;

impl UserDefinedFunction for SayHelloFn {
    /// Returns the Scala string UDF namespace URI (`SCALA_SUDFS_NS`).
    fn namespace(&self) -> &str {
        SCALA_SUDFS_NS
    }

    /// Returns the XML local function name `"sayHello"`.
    fn name(&self) -> &str {
        "sayHello"
    }

    /// Enforces zero-argument arity `(0, 0)` via `FunctionRegistry` prior to `call`.
    fn arity(&self) -> Option<(usize, usize)> {
        Some((0, 0))
    }

    /// Evaluates the zero-argument greeting fixture.
    ///
    /// # Arguments
    /// - `_args`: Unused (guaranteed empty when dispatched through `FunctionRegistry`).
    /// - `_ctx`: Unused expression context.
    ///
    /// # Returns
    /// Constant `DfdlValue::String("Hello")`.
    fn call(&self, _args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        // Yield the fixed greeting expected by Daffodil's `sayHello` UDF tests.
        Ok(DfdlValue::String(String::from("Hello")))
    }
}

/// Test `FunctionNamespaceProvider` modeling Daffodil's Scala integer addition UDFs.
///
/// Exposes `addBoxed(a, b)` and `addPrimitive(a, b)` under `SCALA_IUDFS_NS`, converting numeric
/// and numeric-string operands to `i64`, adding with saturation, and returning `DfdlValue::Int`.
struct ScalaIntUdfs;

impl FunctionNamespaceProvider for ScalaIntUdfs {
    /// Returns the Scala integer UDF namespace URI (`SCALA_IUDFS_NS`).
    fn namespace(&self) -> &str {
        SCALA_IUDFS_NS
    }

    /// Returns `true` for `"addBoxed"` and `"addPrimitive"`.
    fn contains(&self, local_name: &str) -> bool {
        matches!(local_name, "addBoxed" | "addPrimitive")
    }

    /// Returns binary arity `(2, 2)` for recognized functions, or `None` otherwise.
    fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
        self.contains(local_name).then_some((2, 2))
    }

    /// Evaluates `addBoxed` or `addPrimitive` by summing two integer-coercible operands.
    ///
    /// # Arguments
    /// - `local_name`: Local function name within `SCALA_IUDFS_NS`.
    /// - `args`: Expected 2-element slice of integer or numeric-string `DfdlValue`s.
    /// - `_ctx`: Unused expression evaluation context.
    ///
    /// # Returns
    /// - `None` if `local_name` is not served by this provider.
    /// - `Some(Ok(DfdlValue::Int(...)))` containing the saturated sum cast to `i32`.
    ///
    /// # Errors
    /// - `DFDLErrorKind::SchemaDefinition` if `String` or `Decimal` operands fail `i64` parsing,
    ///   or if fewer than 2 arguments are provided.
    /// - `DFDLErrorKind::Parse` if an operand is a non-integer, non-string `DfdlValue` variant.
    fn call(
        &self,
        local_name: &str,
        args: &[DfdlValue],
        _ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        // Yield `None` for unknown local names so `FunctionRegistry` can try earlier providers.
        if !self.contains(local_name) {
            return None;
        }
        Some((|| {
            // Bounds-checked fetch of both positional operands.
            let arg1 = get_checked(args, 0)?;
            let arg2 = get_checked(args, 1)?;
            // Coerce integer variants or trimmed `String`/`Decimal` literals into `i64`.
            let parse_num = |val: &DfdlValue| -> DFDLResult<i64> {
                match val {
                    DfdlValue::Int(n) => Ok(*n as i64),
                    DfdlValue::Long(n) => Ok(*n),
                    DfdlValue::Short(n) => Ok(*n as i64),
                    DfdlValue::Byte(n) => Ok(*n as i64),
                    DfdlValue::UnsignedLong(n) => Ok(*n as i64),
                    DfdlValue::UnsignedInt(n) => Ok(*n as i64),
                    DfdlValue::UnsignedShort(n) => Ok(*n as i64),
                    DfdlValue::UnsignedByte(n) => Ok(*n as i64),
                    DfdlValue::String(s) | DfdlValue::Decimal(s) => {
                        // Trim whitespace and require an exact integer lexical representation.
                        s.trim().parse::<i64>().map_err(|_| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &format!("Cannot convert '{}' from String type to numeric", s),
                            )
                        })
                    }
                    // Reject booleans, floats, calendars, and complex values as parse-time type mismatches.
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Type mismatch in add function",
                    )),
                }
            };
            let n1 = parse_num(arg1)?;
            let n2 = parse_num(arg2)?;
            // Saturate at `i64` bounds before narrowing to `xs:int` (`i32`) to avoid panics.
            Ok(DfdlValue::Int(n1.saturating_add(n2) as i32))
        })())
    }
}

/// Test `FunctionNamespaceProvider` modeling Daffodil's Scala/Java type-roundtrip UDFs.
///
/// Registers 15 unary functions under `SCALA_AUDFS_NS` covering primitive and boxed numeric,
/// boolean, byte-array, `BigDecimal`, and `BigInteger` parameter/return mappings.
struct ScalaAllTypesUdfs;

impl FunctionNamespaceProvider for ScalaAllTypesUdfs {
    /// Returns the Scala all-types UDF namespace URI (`SCALA_AUDFS_NS`).
    fn namespace(&self) -> &str {
        SCALA_AUDFS_NS
    }

    /// Returns `true` if `local_name` matches any of the 15 supported type-echo UDF fixtures.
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

    /// Returns unary arity `(1, 1)` for every recognized function in `SCALA_AUDFS_NS`.
    fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
        self.contains(local_name).then_some((1, 1))
    }

    /// Coerces the single argument to the DFDL type corresponding to `local_name`.
    ///
    /// # Arguments
    /// - `local_name`: Local function name selecting the target DFDL value variant.
    /// - `args`: Expected 1-element slice holding the value to convert.
    /// - `_ctx`: Unused expression evaluation context.
    ///
    /// # Returns
    /// - `None` when `local_name` is not handled by this provider.
    /// - `Some(Ok(DfdlValue))` in the variant matching the requested primitive/boxed/big type.
    ///
    /// # Errors
    /// Returns `DFDLErrorKind::SchemaDefinition` via `get_checked` if `args` is empty.
    fn call(
        &self,
        local_name: &str,
        args: &[DfdlValue],
        _ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        // Evaluate conversion inside a closure so `?` handles missing arguments uniformly.
        let res = (|| {
            let arg = get_checked(args, 0)?;
            match local_name {
                // Signed 8-bit integer (`xs:byte`) coercion via `value_to_i64`.
                "primByteFunc" | "boxedByteFunc" => Ok(DfdlValue::Byte(value_to_i64(arg) as i8)),
                // Byte-array fixture formats the argument's lexical/hex `Display` representation.
                "primByteArrayFunc" => Ok(DfdlValue::String(format!("{}", arg))),
                // Signed 16-bit integer (`xs:short`) coercion via `value_to_i64`.
                "primShortFunc" | "boxedShortFunc" => {
                    Ok(DfdlValue::Short(value_to_i64(arg) as i16))
                }
                // Signed 64-bit integer (`xs:long`) coercion via `value_to_i64`.
                "primLongFunc" | "boxedLongFunc" => Ok(DfdlValue::Long(value_to_i64(arg))),
                // IEEE-754 64-bit float (`xs:double`) coercion via `value_to_f64`.
                "primDoubleFunc" | "boxedDoubleFunc" => Ok(DfdlValue::Double(value_to_f64(arg))),
                // IEEE-754 32-bit float (`xs:float`) coercion via `value_to_f64` narrowing.
                "primFloatFunc" | "boxedFloatFunc" => {
                    Ok(DfdlValue::Float(value_to_f64(arg) as f32))
                }
                // Effective boolean (`xs:boolean`) coercion via `value_to_bool`.
                "primBooleanFunc" | "boxedBooleanFunc" => {
                    Ok(DfdlValue::Boolean(value_to_bool(arg)))
                }
                // Arbitrary-precision decimal/integer fixtures preserve exact lexical text.
                "javaBigDecimalFunc" | "javaBigIntegerFunc" => {
                    Ok(DfdlValue::Decimal(format!("{}", arg)))
                }
                // Defensive fallback filtered out below by `self.contains(local_name)`.
                _ => unreachable_fallback(),
            }
        })();
        // Only emit `Some(res)` when `local_name` actually belongs to this provider.
        self.contains(local_name).then_some(res)
    }
}

/// Returns a `SchemaDefinition` error for unexpected unmatched names in `ScalaAllTypesUdfs`.
///
/// Keeps `ScalaAllTypesUdfs::call` panic-free even if `contains` and its `match` diverge;
/// callers filter unknown names out via `self.contains(local_name).then_some(...)`.
///
/// # Errors
/// Always returns `Err(DFDLError)` with `DFDLErrorKind::SchemaDefinition`.
fn unreachable_fallback() -> DFDLResult<DfdlValue> {
    Err(DFDLError::new_static(
        DFDLErrorKind::SchemaDefinition,
        "Unknown test UDF function",
    ))
}

/// Builds a `FunctionRegistry` populated with the Daffodil example/test UDF namespaces.
///
/// Registers both standalone `UserDefinedFunction` entries (`JavaCompareFn`, `JavaReplaceFn`,
/// `SayHelloFn`) and multi-function `FunctionNamespaceProvider`s (`ScalaIntUdfs`,
/// `ScalaAllTypesUdfs`).
///
/// # Returns
/// A ready-to-use `FunctionRegistry` configured for unit and TDML UDF tests.
///
/// # Normative References
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
pub(crate) fn build_test_function_registry() -> FunctionRegistry {
    let mut reg = FunctionRegistry::new();
    // Register individual Java/Scala single-function UDF fixtures.
    reg.register_function(Arc::new(JavaCompareFn));
    reg.register_function(Arc::new(JavaReplaceFn));
    reg.register_function(Arc::new(SayHelloFn));
    // Register namespace-wide Scala integer and type-conversion UDF providers.
    reg.register_namespace(Arc::new(ScalaIntUdfs));
    reg.register_namespace(Arc::new(ScalaAllTypesUdfs));
    reg
}
