//! Example User-Defined Functions (UDFs) registered for TDML conformance suites (`udfs.tdml`).
//!
//! Exercises both [`UserDefinedFunction`] (per-function) and [`FunctionNamespaceProvider`]
//! (per-namespace) registration against `dfdl_core`'s global function registry.
//!
//! Normative reference: [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [Apache Daffodil UDFs](https://daffodil.apache.org/udf/), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/).

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use std::sync::Once;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{
    set_default_function_init, ExprContext, FunctionNamespaceProvider, FunctionRegistry,
    UserDefinedFunction,
};
use dfdl_core::infoset::DfdlValue;
use dfdl_core::get_checked;

const JAVA_STR_NS: &str = "urn:example:com:javaudfs:stringfunctions";
const SCALA_SUDFS_NS: &str = "http://example.com/scala/sudfs";
const SCALA_IUDFS_NS: &str = "http://example.com/scala/iudfs";
const SCALA_AUDFS_NS: &str = "http://example.com/scala/audfs";

static INIT_ONCE: Once = Once::new();

/// Ensures the TDML example UDF providers are registered with `dfdl_core`.
pub(super) fn init() {
    INIT_ONCE.call_once(|| {
        set_default_function_init(register_tdml_udfs);
    });
}

fn register_tdml_udfs(reg: &mut FunctionRegistry) {
    reg.register_function(Arc::new(JavaCompareFn));
    reg.register_function(Arc::new(JavaReplaceFn));
    reg.register_function(Arc::new(SayHelloFn));
    reg.register_namespace(Arc::new(ScalaIntUdfs));
    reg.register_namespace(Arc::new(ScalaAllTypesUdfs));
}

struct JavaCompareFn;

impl UserDefinedFunction for JavaCompareFn {
    fn namespace(&self) -> &str {
        JAVA_STR_NS
    }

    fn name(&self) -> &str {
        "compare"
    }

    fn arity(&self) -> Option<(usize, usize)> {
        Some((2, 2))
    }

    fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        let s1 = format!("{}", get_checked(args, 0)?);
        let s2 = format!("{}", get_checked(args, 1)?);
        Ok(DfdlValue::Boolean(s1 == s2))
    }
}

struct JavaReplaceFn;

impl UserDefinedFunction for JavaReplaceFn {
    fn namespace(&self) -> &str {
        JAVA_STR_NS
    }

    fn name(&self) -> &str {
        "replace"
    }

    fn arity(&self) -> Option<(usize, usize)> {
        Some((3, 3))
    }

    fn call(&self, args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        let target = format!("{}", get_checked(args, 0)?);
        let pattern = format!("{}", get_checked(args, 1)?);
        let replacement = format!("{}", get_checked(args, 2)?);
        Ok(DfdlValue::String(target.replace(&pattern, &replacement)))
    }
}

struct SayHelloFn;

impl UserDefinedFunction for SayHelloFn {
    fn namespace(&self) -> &str {
        SCALA_SUDFS_NS
    }

    fn name(&self) -> &str {
        "sayHello"
    }

    fn arity(&self) -> Option<(usize, usize)> {
        Some((0, 0))
    }

    fn call(&self, _args: &[DfdlValue], _ctx: &ExprContext<'_>) -> DFDLResult<DfdlValue> {
        Ok(DfdlValue::String(String::from("Hello")))
    }
}

struct ScalaIntUdfs;

impl FunctionNamespaceProvider for ScalaIntUdfs {
    fn namespace(&self) -> &str {
        SCALA_IUDFS_NS
    }

    fn contains(&self, local_name: &str) -> bool {
        matches!(local_name, "addBoxed" | "addPrimitive")
    }

    fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
        self.contains(local_name).then_some((2, 2))
    }

    fn call(
        &self,
        local_name: &str,
        args: &[DfdlValue],
        _ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        if !self.contains(local_name) {
            return None;
        }
        Some((|| {
            let arg1 = get_checked(args, 0)?;
            let arg2 = get_checked(args, 1)?;
            let n1 = parse_i64_strict(arg1)?;
            let n2 = parse_i64_strict(arg2)?;
            Ok(DfdlValue::Int(n1.saturating_add(n2) as i32))
        })())
    }
}

struct ScalaAllTypesUdfs;

impl FunctionNamespaceProvider for ScalaAllTypesUdfs {
    fn namespace(&self) -> &str {
        SCALA_AUDFS_NS
    }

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

    fn arity(&self, local_name: &str) -> Option<(usize, usize)> {
        self.contains(local_name).then_some((1, 1))
    }

    fn call(
        &self,
        local_name: &str,
        args: &[DfdlValue],
        _ctx: &ExprContext<'_>,
    ) -> Option<DFDLResult<DfdlValue>> {
        if !self.contains(local_name) {
            return None;
        }
        Some((|| {
            let arg = get_checked(args, 0)?;
            match local_name {
                "primByteFunc" | "boxedByteFunc" => Ok(DfdlValue::Byte(value_to_i64(arg) as i8)),
                "primByteArrayFunc" => Ok(DfdlValue::String(format!("{}", arg))),
                "primShortFunc" | "boxedShortFunc" => {
                    Ok(DfdlValue::Short(value_to_i64(arg) as i16))
                }
                "primLongFunc" | "boxedLongFunc" => Ok(DfdlValue::Long(value_to_i64(arg))),
                "primDoubleFunc" | "boxedDoubleFunc" => Ok(DfdlValue::Double(value_to_f64(arg))),
                "primFloatFunc" | "boxedFloatFunc" => {
                    Ok(DfdlValue::Float(value_to_f64(arg) as f32))
                }
                "primBooleanFunc" | "boxedBooleanFunc" => {
                    Ok(DfdlValue::Boolean(value_to_bool(arg)))
                }
                "javaBigDecimalFunc" | "javaBigIntegerFunc" => {
                    Ok(DfdlValue::Decimal(format!("{}", arg)))
                }
                _ => Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Unknown UDF function",
                )),
            }
        })())
    }
}

fn parse_i64_strict(val: &DfdlValue) -> DFDLResult<i64> {
    match val {
        DfdlValue::Int(n) => Ok(i64::from(*n)),
        DfdlValue::Long(n) => Ok(*n),
        DfdlValue::Short(n) => Ok(i64::from(*n)),
        DfdlValue::Byte(n) => Ok(i64::from(*n)),
        DfdlValue::UnsignedLong(n) => Ok(*n as i64),
        DfdlValue::UnsignedInt(n) => Ok(i64::from(*n)),
        DfdlValue::UnsignedShort(n) => Ok(i64::from(*n)),
        DfdlValue::UnsignedByte(n) => Ok(i64::from(*n)),
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<i64>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &format!("Cannot convert '{}' from String type to numeric", s),
            )
        }),
        _ => Err(DFDLError::new_static(
            DFDLErrorKind::Parse,
            "Type mismatch in add function",
        )),
    }
}

fn value_to_i64(val: &DfdlValue) -> i64 {
    match val {
        DfdlValue::Int(n) => i64::from(*n),
        DfdlValue::Long(n) => *n,
        DfdlValue::Short(n) => i64::from(*n),
        DfdlValue::Byte(n) => i64::from(*n),
        DfdlValue::UnsignedLong(n) => *n as i64,
        DfdlValue::UnsignedInt(n) => i64::from(*n),
        DfdlValue::UnsignedShort(n) => i64::from(*n),
        DfdlValue::UnsignedByte(n) => i64::from(*n),
        DfdlValue::Float(f) => *f as i64,
        DfdlValue::Double(f) => *f as i64,
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn value_to_f64(val: &DfdlValue) -> f64 {
    match val {
        DfdlValue::Double(f) => *f,
        DfdlValue::Float(f) => f64::from(*f),
        DfdlValue::Int(n) => f64::from(*n),
        DfdlValue::Long(n) => *n as f64,
        DfdlValue::Short(n) => f64::from(*n),
        DfdlValue::Byte(n) => f64::from(*n),
        DfdlValue::UnsignedLong(n) => *n as f64,
        DfdlValue::UnsignedInt(n) => f64::from(*n),
        DfdlValue::UnsignedShort(n) => f64::from(*n),
        DfdlValue::UnsignedByte(n) => f64::from(*n),
        DfdlValue::String(s) | DfdlValue::Decimal(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn value_to_bool(val: &DfdlValue) -> bool {
    match val {
        DfdlValue::Boolean(b) => *b,
        DfdlValue::Int(n) => *n != 0,
        DfdlValue::Long(n) => *n != 0,
        DfdlValue::Short(n) => *n != 0,
        DfdlValue::Byte(n) => *n != 0,
        DfdlValue::UnsignedLong(n) => *n != 0,
        DfdlValue::UnsignedInt(n) => *n != 0,
        DfdlValue::UnsignedShort(n) => *n != 0,
        DfdlValue::UnsignedByte(n) => *n != 0,
        DfdlValue::Float(f) => *f != 0.0 && !f.is_nan(),
        DfdlValue::Double(f) => *f != 0.0 && !f.is_nan(),
        DfdlValue::String(s) => s.eq_ignore_ascii_case("true") || s == "1",
        _ => false,
    }
}
