//! Pre-resolution `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, and `dfdl:occursCount` expression checks.
//!
//! # Architecture Role
//!
//! Invoked by `SchemaCompiler::validate_element_pre_resolution` before `PropertyStore` is
//! converted into `ResolvedProperties`. This pass validates expression-valued element properties
//! that constrain how an element's value or occurrence count is computed at parse/unparse time.
//!
//! # Key Invariants
//!
//! - `dfdl:occursCount` must use DFDL expression syntax (`{...}`) rather than a bare literal.
//! - `dfdl:inputValueCalc` and `dfdl:outputValueCalc` must each be a syntactically valid braced
//!   DFDL expression (`{...}`) whose inferred literal/operator/cast result hint is compatible with
//!   the target simple type under the active coercion policy.
//! - Elements carrying `dfdl:inputValueCalc` or `dfdl:outputValueCalc` must be required scalar
//!   simple-type elements (`min_occurs != 0`, `max_occurs == Some(1)`), and `dfdl:inputValueCalc`
//!   cannot be combined with XSD `default` or `fixed` attributes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Element defaults and value calculation interaction)
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Simple type value and expression rules)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `dfdl:occursCount`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated value properties: `inputValueCalc` and `outputValueCalc`)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Expression syntax and type semantics)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in simple datatypes)

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_hir::ir::CompiledType;
use dfdl_hir::properties::PropertyStore;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler<'_> {
    /// Validates `dfdl:occursCount`, `dfdl:inputValueCalc`, and `dfdl:outputValueCalc` prior to property resolution.
    ///
    /// Performs four static Schema Definition Error checks on an element declaration:
    /// 1. Ensures `dfdl:occursCount`, when present, is written as a braced DFDL expression (`{...}`).
    /// 2. Rejects `dfdl:inputValueCalc` when combined with XSD `default` or `fixed` attributes.
    /// 3. Parses `dfdl:inputValueCalc` and `dfdl:outputValueCalc` expressions and checks lightweight
    ///    AST result type hints against `compiled_type` (respecting `AllowExpressionResultCoercion`).
    /// 4. Enforces that calculated elements are non-complex, non-array (`max_occurs == Some(1)`),
    ///    and non-optional (`min_occurs != 0`).
    ///
    /// # Arguments
    ///
    /// * `schema` - Parsed XSD schema AST providing `global_format` fallback for `AllowExpressionResultCoercion`.
    /// * `elem` - Element AST node providing `name`, `default_value`, `fixed_value`, `min_occurs`, and `max_occurs`.
    /// * `compiled_type` - Lowered type of the element (`CompiledType::Simple` or `CompiledType::Complex`).
    /// * `effective_elem_props` - Merged lexical `PropertyStore` for the element before IR resolution.
    /// * `has_ivc` - Whether `dfdl:inputValueCalc` is set on `effective_elem_props`.
    /// * `has_ovc` - Whether `dfdl:outputValueCalc` is set on `effective_elem_props`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when all calculated-value and `occursCount` expression checks pass.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` with `DFDLErrorKind::SchemaDefinition` if:
    /// - `dfdl:occursCount` is not a braced DFDL expression.
    /// - `dfdl:inputValueCalc` coexists with `default` or `fixed` on `elem`.
    /// - `dfdl:inputValueCalc` or `dfdl:outputValueCalc` lacks `{...}` braces or fails `parse_expr`.
    /// - A statically inferred expression result type (`String`, `Int`, or `Double`) requires
    ///   disallowed implicit coercion or narrowing to the target `DfdlSimpleType`.
    /// - Either calculated property is placed on a `complexType`, array, or optional element.
    ///
    /// # Coercion & Static Type Hints
    ///
    /// When `compiled_type` is `CompiledType::Simple`, the parsed `ExprAst` root is inspected
    /// for unambiguous literal, operator, or `double`/`string` constructor result types:
    /// - `Double -> Int` (all signed and unsigned integer simple types) is always rejected.
    /// - `String -> Boolean`, `Int -> String`, and `Double -> Float` are rejected whenever
    ///   `self.disallow_expression_result_coercion` is `true` or `dfdl:allowExpressionResultCoercion`
    ///   resolves to `"false"` / `"no"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    pub(super) fn validate_pre_resolution_calcs_and_occurs_expr(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        has_ivc: bool,
        has_ovc: bool,
    ) -> DFDLResult<()> {
        // Check 1: `dfdl:occursCount` accepts only a DFDL expression (`{...}`), not a static integer literal.
        if let Some(occurs_expr) = effective_elem_props.get_property("occursCount") {
            // Trim whitespace only for cleaner error diagnostics; parsing still checks raw syntax.
            let expr_trimmed = occurs_expr.trim();
            // `PropertySyntax::parse` returns `None` from `as_expression()` for unbraced literals.
            if dfdl_core::expr::PropertySyntax::parse(occurs_expr)
                .as_expression()
                .is_none()
            {
                // Surface the exact DFDLExpression facet violation expected by schema conformance tests.
                let msg = alloc::format!(
                    "Schema Definition Error: Error loading schema: value '{}' of property 'dfdl:occursCount' on element '{}' is not facet-valid with respect to DFDLExpression",
                    expr_trimmed,
                    elem.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
            }
        }

        // Check 2: `dfdl:inputValueCalc` synthesizes the element value during parsing, so XSD
        // `default` and `fixed` attributes are mutually exclusive with it.
        if has_ivc && (elem.default_value.is_some() || elem.fixed_value.is_some()) {
            // Report Schema Definition Error because a computed input element cannot also carry fixed/default values.
            let msg = alloc::format!(
                "Schema Definition Error: dfdl:inputValueCalc cannot be used alongside XSD default or fixed on element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }

        // Check 3: Validate expression framing, XPath syntax, and static result type hints for
        // both `dfdl:inputValueCalc` and `dfdl:outputValueCalc`.
        for calc_prop_name in ["inputValueCalc", "outputValueCalc"] {
            if let Some(calc_expr) = effective_elem_props.get_property(calc_prop_name) {
                // Keep a trimmed display copy for diagnostics if syntax or parsing fails.
                let trimmed = calc_expr.trim();
                // Require `{...}` expression delimiters before invoking the expression parser.
                let Some(inner) = dfdl_core::expr::PropertySyntax::parse(calc_expr).as_expression()
                else {
                    // Unbraced literal values are invalid for `inputValueCalc` and `outputValueCalc`.
                    let msg = alloc::format!(
                        "Schema Definition Error: Value '{}' of property 'dfdl:{}' on element '{}' must be a DFDL expression enclosed in braces '{{...}}'",
                        trimmed, calc_prop_name, elem.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg));
                };
                // Parse the stripped inner expression text into an `ExprAst` to catch syntax errors at compile time.
                let ast = dfdl_core::expr::parse_expr(inner).map_err(|e| {
                    // Wrap parser diagnostics as a `SchemaDefinition` error identifying property and element.
                    DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax,
                        &alloc::format!(
                            "Schema Definition Error: Invalid / Unable to parse expression '{}' in dfdl:{} on element '{}': {}",
                            trimmed, calc_prop_name, elem.name.local_name, e
                        ),
                    )
                })?;

                // Perform conservative static result-type compatibility checks when the target is a simple type.
                if let CompiledType::Simple(st) = compiled_type {
                    // Coercion is disallowed if either the compiler tunable is set or the DFDL
                    // `allowExpressionResultCoercion` property resolves (via element or `schema.global_format`)
                    // to `"false"` or `"no"` (case-insensitive).
                    let disallow_coercion = self.disallow_expression_result_coercion
                        || effective_elem_props
                            .get_property_or_inherited(
                                PropertyKey::AllowExpressionResultCoercion,
                                Some(&schema.global_format),
                            )
                            .is_some_and(|v| {
                                v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no")
                            });

                    /// Lightweight static result type inferred from unambiguous expression AST roots.
                    enum ExprResultHint {
                        /// Expression yields an `xs:string` value (string literal or `xs:string(...)` cast).
                        String,
                        /// Expression yields an integral value (`xs:int` or `xs:long` literal).
                        Int,
                        /// Expression yields a floating-point `xs:double` value (literal, fractional/scientific decimal, or `xs:double(...)`).
                        Double,
                        /// Expression yields an `xs:boolean` value (boolean literal or relational/logical binary operator).
                        Boolean,
                    }
                    /// Infers a conservative static `ExprResultHint` from the top-level `ExprAst` node.
                    ///
                    /// Only inspects literals, comparison/logical operators, and explicit `double`/`string`
                    /// constructor calls; paths, arithmetic, and unknown functions yield `None` so full
                    /// evaluation or downstream typing handles them without false positives.
                    ///
                    /// # Arguments
                    ///
                    /// * `ast` - Parsed DFDL/XPath expression AST.
                    ///
                    /// # Returns
                    ///
                    /// `Some(ExprResultHint)` when the root expression node determines a clear result category,
                    /// or `None` when the static type cannot be determined locally.
                    fn expr_result_hint(ast: &dfdl_core::expr::ExprAst) -> Option<ExprResultHint> {
                        use dfdl_core::expr::{BinaryOp, ExprAst};
                        use dfdl_core::infoset::value::DfdlValue;
                        match ast {
                            // String literals always evaluate to `xs:string`.
                            ExprAst::Literal(DfdlValue::String(_)) => Some(ExprResultHint::String),
                            // Integer literals (`Int` / `Long`) evaluate to integral types.
                            ExprAst::Literal(DfdlValue::Int(_) | DfdlValue::Long(_)) => {
                                Some(ExprResultHint::Int)
                            }
                            // Explicit double literals evaluate to `xs:double`.
                            ExprAst::Literal(DfdlValue::Double(_)) => Some(ExprResultHint::Double),
                            // Decimal literals containing a radix point or exponent behave as floating-point literals.
                            ExprAst::Literal(DfdlValue::Decimal(s))
                                if s.contains('.') || s.contains('e') || s.contains('E') =>
                            {
                                Some(ExprResultHint::Double)
                            }
                            // Boolean literals evaluate to `xs:boolean`.
                            ExprAst::Literal(DfdlValue::Boolean(_)) => {
                                Some(ExprResultHint::Boolean)
                            }
                            // Comparison (`=`, `!=`, `<`, `<=`, `>`, `>=`) and logical (`and`, `or`) operators yield `xs:boolean`.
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
                            // Recognize explicit `xs:double(...)` and `xs:string(...)` type-constructor calls by local name.
                            ExprAst::FnCall { name, .. } => match name.local_name.as_str() {
                                "double" => Some(ExprResultHint::Double),
                                "string" => Some(ExprResultHint::String),
                                _ => None,
                            },
                            // Defer typing for paths, arithmetic, and other expressions whose type depends on context.
                            _ => None,
                        }
                    }

                    // Enforce strict expression-to-element type compatibility based on the inferred AST hint.
                    match expr_result_hint(&ast) {
                        // Reject implicit `String -> Boolean` coercion when coercion is disabled.
                        Some(ExprResultHint::String)
                            if disallow_coercion && *st == DfdlSimpleType::Boolean =>
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Expression result type String must be manually cast to Boolean on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg));
                        }
                        // Reject implicit `Int -> String` coercion when coercion is disabled.
                        Some(ExprResultHint::Int)
                            if disallow_coercion && *st == DfdlSimpleType::String =>
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Expression result type Int must be manually cast to String on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg));
                        }
                        // Unconditionally reject implicit `Double -> integer` narrowing regardless of coercion settings,
                        // preventing silent fractional truncation across all signed and unsigned integer simple types.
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
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::IncompatiblePropertyForType,
                                &msg,
                            ));
                        }
                        // Reject narrowing `Double -> Float` coercion when coercion is disabled.
                        Some(ExprResultHint::Double)
                            if *st == DfdlSimpleType::Float && disallow_coercion =>
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Expression result type Double must be manually cast to Float on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::IncompatiblePropertyForType,
                                &msg,
                            ));
                        }
                        // Compatible types or expressions without a static hint pass pre-resolution validation.
                        _ => {}
                    }
                }
            }
        }

        // Check 4: Determine element cardinality; `min_occurs == 0` marks optional elements.
        let is_optional = elem.min_occurs == 0;
        // `max_occurs == None` denotes `unbounded`; any `Some(n)` with `n != 1` is likewise non-scalar.
        let is_array = match elem.max_occurs {
            None => true,
            Some(n) => n != 1,
        };

        // Calculated properties (`dfdl:inputValueCalc` and `dfdl:outputValueCalc`) are only valid
        // on required scalar simple-type elements.
        if has_ovc || has_ivc {
            // Select the property label for diagnostics; `outputValueCalc` takes precedence if both are set.
            let calc_prop = if has_ovc {
                "dfdl:outputValueCalc"
            } else {
                "dfdl:inputValueCalc"
            };
            // Reject complex-type elements because calculated values produce simple-type content only.
            if matches!(compiled_type, CompiledType::Complex(_)) {
                let msg = alloc::format!(
                    "Schema Definition Error: {} cannot be defined on complexType elements.",
                    calc_prop
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Reject array elements (`maxOccurs != 1` or `unbounded`), preserving OVC/IVC-specific messages.
            if is_array {
                // OVC and IVC use distinct diagnostic wording for array elements.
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Reject optional elements (`minOccurs="0"`), preserving OVC/IVC-specific messages.
            if is_optional {
                // OVC and IVC use distinct diagnostic wording for optional elements.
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }

        // All pre-resolution expression and cardinality checks passed.
        Ok(())
    }
}
