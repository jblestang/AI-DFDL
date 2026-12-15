//! Unit-test UDF fixtures registered via [`FunctionRegistry`] for `dfdl-core` tests.
//!
//! Normative reference: [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222), [Apache Daffodil UDFs](https://daffodil.apache.org/udf/).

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

const JAVA_STR_NS: &str = "urn:example:com:javaudfs:stringfunctions";
const SCALA_SUDFS_NS: &str = "http://example.com/scala/sudfs";
const SCALA_IUDFS_NS: &str = "http://example.com/scala/iudfs";
const SCALA_AUDFS_NS: &str = "http://example.com/scala/audfs";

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
                        s.trim().parse::<i64>().map_err(|_| {
                            DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &format!("Cannot convert '{}' from String type to numeric", s),
                            )
                        })
                    }
                    _ => Err(DFDLError::new_static(
                        DFDLErrorKind::Parse,
                        "Type mismatch in add function",
                    )),
                }
            };
            let n1 = parse_num(arg1)?;
            let n2 = parse_num(arg2)?;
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
        let res = (|| {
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
                _ => unreachable_fallback(),
            }
        })();
        self.contains(local_name).then_some(res)
    }
}

fn unreachable_fallback() -> DFDLResult<DfdlValue> {
    Err(DFDLError::new_static(
        DFDLErrorKind::SchemaDefinition,
        "Unknown test UDF function",
    ))
}

/// Builds a [`FunctionRegistry`] populated with the Daffodil example/test UDF namespaces.
pub(crate) fn build_test_function_registry() -> FunctionRegistry {
    let mut reg = FunctionRegistry::new();
    reg.register_function(Arc::new(JavaCompareFn));
    reg.register_function(Arc::new(JavaReplaceFn));
    reg.register_function(Arc::new(SayHelloFn));
    reg.register_namespace(Arc::new(ScalaIntUdfs));
    reg.register_namespace(Arc::new(ScalaAllTypesUdfs));
    reg
}
