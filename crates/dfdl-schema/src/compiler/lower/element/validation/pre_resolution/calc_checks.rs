//! Pre-resolution inputValueCalc/outputValueCalc and occursCount expression syntax checks.
//!
//! Normative reference: [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121), [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159).

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyStore};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::schema::ir::CompiledType;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler<'_> {
    pub(super) fn validate_pre_resolution_calcs_and_occurs_expr(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        has_ivc: bool,
        has_ovc: bool,
    ) -> DFDLResult<()> {
        if let Some(occurs_expr) = effective_elem_props.get_property("occursCount") {
            let expr_trimmed = occurs_expr.trim();
            if dfdl_core::expr::PropertySyntax::parse(occurs_expr)
                .as_expression()
                .is_none()
            {
                let msg = alloc::format!(
                    "Schema Definition Error: Error loading schema: value '{}' of property 'dfdl:occursCount' on element '{}' is not facet-valid with respect to DFDLExpression",
                    expr_trimmed,
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if has_ivc && (elem.default_value.is_some() || elem.fixed_value.is_some()) {
            let msg = alloc::format!(
                "Schema Definition Error: dfdl:inputValueCalc cannot be used alongside XSD default or fixed on element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        for calc_prop_name in ["inputValueCalc", "outputValueCalc"] {
            if let Some(calc_expr) = effective_elem_props.get_property(calc_prop_name) {
                let trimmed = calc_expr.trim();
                let Some(inner) = dfdl_core::expr::PropertySyntax::parse(calc_expr).as_expression()
                else {
                    let msg = alloc::format!(
                        "Schema Definition Error: Value '{}' of property 'dfdl:{}' on element '{}' must be a DFDL expression enclosed in braces '{{...}}'",
                        trimmed, calc_prop_name, elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                };
                let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                    DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Invalid / Unable to parse expression '{}' in dfdl:{} on element '{}': {}",
                            trimmed, calc_prop_name, elem.name.local_name, e
                        ),
                    )
                })?;

                if let CompiledType::Simple(st) = compiled_type {
                    let disallow_coercion = self.disallow_expression_result_coercion
                        || effective_elem_props
                            .get_property_or_inherited(
                                PropertyKey::AllowExpressionResultCoercion,
                                Some(&schema.global_format),
                            )
                            .is_some_and(|v| v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no"));

                    enum ExprResultHint {
                        String,
                        Int,
                        Double,
                        Boolean,
                    }
                    fn expr_result_hint(ast: &dfdl_core::expr::ExprAst) -> Option<ExprResultHint> {
                        use dfdl_core::expr::{BinaryOp, ExprAst};
                        use dfdl_core::infoset::value::DfdlValue;
                        match ast {
                            ExprAst::Literal(DfdlValue::String(_)) => Some(ExprResultHint::String),
                            ExprAst::Literal(DfdlValue::Int(_) | DfdlValue::Long(_)) => {
                                Some(ExprResultHint::Int)
                            }
                            ExprAst::Literal(DfdlValue::Double(_)) => Some(ExprResultHint::Double),
                            ExprAst::Literal(DfdlValue::Decimal(s))
                                if s.contains('.') || s.contains('e') || s.contains('E') =>
                            {
                                Some(ExprResultHint::Double)
                            }
                            ExprAst::Literal(DfdlValue::Boolean(_)) => {
                                Some(ExprResultHint::Boolean)
                            }
                            ExprAst::Binary {
                                op:
                                    BinaryOp::Eq
                                    | BinaryOp::Ne
                                    | BinaryOp::Lt
                                    | BinaryOp::Le
                                    | BinaryOp::Gt
                                    | BinaryOp::Ge
                                    | BinaryOp::And
                                    | BinaryOp::Or,
                                ..
                            } => Some(ExprResultHint::Boolean),
                            ExprAst::FnCall { name, .. } => match name.local_name.as_str() {
                                "double" => Some(ExprResultHint::Double),
                                "string" => Some(ExprResultHint::String),
                                _ => None,
                            },
                            _ => None,
                        }
                    }

                    match expr_result_hint(&ast) {
                        Some(ExprResultHint::String) if disallow_coercion && *st == DfdlSimpleType::Boolean => {
                            let msg = alloc::format!(
                                "Schema Definition Error: Expression result type String must be manually cast to Boolean on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        Some(ExprResultHint::Int) if disallow_coercion && *st == DfdlSimpleType::String => {
                            let msg = alloc::format!(
                                "Schema Definition Error: Expression result type Int must be manually cast to String on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        Some(ExprResultHint::Double)
                            if matches!(
                                st,
                                DfdlSimpleType::Int
                                    | DfdlSimpleType::Long
                                    | DfdlSimpleType::Short
                                    | DfdlSimpleType::Byte
                                    | DfdlSimpleType::UnsignedInt
                                    | DfdlSimpleType::UnsignedLong
                                    | DfdlSimpleType::UnsignedShort
                                    | DfdlSimpleType::UnsignedByte
                            ) =>
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Expression result type Double must be manually cast to Int on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        Some(ExprResultHint::Double)
                            if *st == DfdlSimpleType::Float && disallow_coercion =>
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Expression result type Double must be manually cast to Float on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        _ => {}
                    }
                }
            }
        }

        let is_optional = elem.min_occurs == 0;
        let is_array = match elem.max_occurs {
            None => true,
            Some(n) => n != 1,
        };

        if has_ovc || has_ivc {
            let calc_prop = if has_ovc {
                "dfdl:outputValueCalc"
            } else {
                "dfdl:inputValueCalc"
            };
            if matches!(compiled_type, CompiledType::Complex(_)) {
                let msg = alloc::format!(
                    "Schema Definition Error: {} cannot be defined on complexType elements.",
                    calc_prop
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if is_array {
                let msg = if calc_prop == "dfdl:outputValueCalc" {
                    alloc::string::String::from(
                        "Schema Definition Error: dfdl:outputValueCalc cannot be defined on array elements",
                    )
                } else {
                    alloc::format!(
                        "Schema Definition Error: {} property can not appear on array elements",
                        calc_prop
                    )
                };
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if is_optional {
                let msg = if calc_prop == "dfdl:outputValueCalc" {
                    alloc::string::String::from(
                        "Schema Definition Error: dfdl:outputValueCalc cannot be defined on optional elements",
                    )
                } else {
                    alloc::format!(
                        "Schema Definition Error: {} property can not appear on array or optional elements",
                        calc_prop
                    )
                };
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        Ok(())
    }
}
