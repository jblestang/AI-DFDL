//! Evaluation, coercion, validation, and statement execution for `dfdl:inputValueCalc` elements.
//!
//! # Architecture Role
//!
//! Invoked at the start of `parse_single_element_occurrence_inner` inside
//! `kernel::parser::element::occurrence` before nil-value or physical bitstream decoding. When an
//! element carries `dfdl:inputValueCalc`, its value is computed exclusively from the active infoset,
//! DFDL variables, and expression context without reading or advancing `self.reader`.
//!
//! # Key Invariants
//!
//! - **Zero Bitstream Consumption**: IVC elements have no physical representation on the wire;
//!   `try_parse_ivc` never reads bits from or advances `self.reader` (except via non-advancing
//!   lookahead if an expression explicitly invokes `dfdlx:lookAhead`).
//! - **Simple Elements Only**: Applying `dfdl:inputValueCalc` to a
//!   `SemanticTermKind::ComplexElement` is invalid under DFDL and raises a
//!   `DFDLErrorKind::SchemaDefinition`.
//! - **RSDE vs. Processing Error Split**: Infoset navigation and reference failures (`MissingNode`,
//!   `ArrayIndexOutOfRange`, `NodeHasNoValue`, `NotSimpleValue`, `CircularReference`) are promoted
//!   to fatal `SchemaDefinition` errors (Runtime Schema Definition Errors), whereas runtime
//!   arithmetic or type-cast errors remain backtrackable `Parse` errors.
//! - **Discriminators on Non-Fatal Failure**: If IVC evaluation or coercion fails non-fatally and
//!   `term` has an expression `<dfdl:discriminator>`, that discriminator still executes so any
//!   fatal error it raises takes precedence over the backtrackable IVC error.
//! - **Post-Value Statement Order**: On success, `InfosetEvent::SimpleValue` is pushed first,
//!   followed by `dfdl:setVariable`, expression `<dfdl:discriminator>`, and finally expression
//!   `<dfdl:assert>` statements.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
//! - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Evaluation Order for Statement Annotations)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Points of Uncertainty and Discriminators)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression Functions and Runtime Errors)

extern crate alloc;

use crate::element::coercion::{
    coerce_and_validate_ivc_value_with_positive, validate_expression_result_coercion,
};
use crate::{ParserEngine, ValidationMode};
use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::infoset::events::InfosetEvent;
use dfdl_core::infoset::InfosetBuilder;
use dfdl_sir::semantic::{ExprOrigin, SemanticTerm, SemanticTermKind};

impl<'a> ParserEngine<'a> {
    /// Evaluates `dfdl:inputValueCalc` when configured on `term`, returning `Ok(true)` if handled.
    ///
    /// Resolves the IVC expression AST from compiled Schema IR (`ExprOrigin::InputValueCalc`) or
    /// lazily parses `ivc_fallback_raw` from extended framing. Evaluates the expression against the
    /// current infoset context, checks strict expression-result coercion when configured, coerces the
    /// value to the element's `DfdlSimpleType`, performs XSD facet and `fixed` value validation when
    /// `ValidationMode` is active, pushes `InfosetEvent::SimpleValue` (preserving `is_hidden`), and
    /// runs attached `setVariable`, expression discriminator, and expression assert statements.
    ///
    /// # Arguments
    ///
    /// - `term`: Pre-lowered `SemanticTerm` for the element currently being parsed.
    /// - `builder`: Active `InfosetBuilder` supplying resolved infoset context for XPath paths and
    ///   receiving the synthesized `InfosetEvent::SimpleValue`.
    /// - `is_hidden`: Controls whether the pushed infoset event is marked hidden (inherited from an
    ///   enclosing `dfdl:hiddenGroupRef` or the term's own `framing.is_hidden` flag).
    ///
    /// # Returns
    ///
    /// - `Ok(true)` when `term` defines `dfdl:inputValueCalc` and evaluation, coercion, validation,
    ///   infoset insertion, and post-statements all succeed.
    /// - `Ok(false)` when neither a SIR IVC AST nor a fallback raw expression is present on `term`,
    ///   indicating the caller should proceed with normal nil/physical occurrence parsing.
    ///
    /// # Errors
    ///
    /// - `DFDLErrorKind::SchemaDefinition`: Fallback expression syntax is invalid; `term` is a
    ///   `ComplexElement`; expression evaluation hits an infoset Runtime Schema Definition Error
    ///   (`MissingNode`, `ArrayIndexOutOfRange`, `NodeHasNoValue`, `NotSimpleValue`,
    ///   `CircularReference`) or `SchemaDefinition`; or strict expression coercion is enabled
    ///   (`!self.allow_expression_result_coercion`) and the expression result type is incompatible.
    /// - `DFDLErrorKind::Parse`: Backtrackable expression evaluation failure (such as division by
    ///   zero or invalid cast) or value range/coercion failure in
    ///   `coerce_and_validate_ivc_value_with_positive`.
    /// - Propagates fatal discriminator errors during non-fatal error recovery, as well as any
    ///   `InfosetBuilder` or statement-execution errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Statement Annotation Order)
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facets and `fixed` Value Constraints)
    pub(super) fn try_parse_ivc(
        &mut self,
        term: &SemanticTerm,
        builder: &mut InfosetBuilder,
        is_hidden: bool,
    ) -> DFDLResult<bool> {
        // Prefer the precompiled SIR AST; fall back to parsing raw framing text when lowering deferred it.
        let ivc_ast_opt = if let Some(sir_ast) = self
            .schema
            .term_expr_ast(term.id, ExprOrigin::InputValueCalc)
        {
            // Borrow the compiled AST directly from Schema IR without cloning.
            Some(alloc::borrow::Cow::Borrowed(sir_ast))
        } else if let Some(raw_ivc) = term
            .extended_framing(self.schema)
            .and_then(|e| e.ivc_fallback_raw.as_deref())
        {
            // Trim surrounding XML attribute whitespace before parsing and normalize non-SDE
            // parse errors into `SchemaDefinition` so malformed IVC expressions fail statically.
            let trimmed = raw_ivc.trim();
            let ast = dfdl_core::expr::parse_expr(trimmed).map_err(|e| {
                if e.kind == DFDLErrorKind::SchemaDefinition {
                    e
                } else {
                    DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Schema Definition Error: Invalid expression '{}': Unable to parse expression: {}", trimmed, e),
                    )
                }
            })?;
            // Own the lazily parsed fallback AST for the duration of this call.
            Some(alloc::borrow::Cow::Owned(ast))
        } else {
            None
        };

        if let Some(ast) = ivc_ast_opt {
            // Wrap value evaluation, coercion, validation, infoset push, and `setVariable` in a
            // single closure so non-fatal errors can still trigger an expression discriminator.
            let ivc_res: DFDLResult<()> = (|| {
                let raw_val = {
                    // Only materialize the full `InfosetPath` (including this element's own name)
                    // when the AST navigates relative/contextual paths; path-independent ASTs
                    // evaluate cheaply against `InfosetPath::root()`.
                    let current_path = if ast.needs_full_current_path() {
                        let mut path = builder.try_current_path()?;
                        path.try_push(&term.name.local_name)?;
                        path
                    } else {
                        dfdl_core::types::InfosetPath::root()
                    };
                    // Evaluate the IVC expression with `term.id` active and its origin-specific
                    // lexical namespace bindings (`AUD-L03`).
                    let ns = self
                        .schema
                        .term_origin_namespaces(term.id, ExprOrigin::InputValueCalc);
                    self.with_expr_context(builder, &current_path, Some(term.id), Some(ns), |ctx| {
                        dfdl_expression::eval_expr(&ast, ctx)
                    })
                }
                .map_err(|e| {
                    // Never downgrade fatal non-SDE errors (`ImplementationLimit`, `TypeError`,
                    // `InternalInvariant`) into backtrackable `Parse` errors (`AUD-F03`).
                    if e.is_fatal() && e.kind != DFDLErrorKind::SchemaDefinition {
                        return e;
                    }
                    // Attach the element name for diagnostics unless the error message already names it.
                    let err_str = alloc::format!("{}", e);
                    let with_elem = if err_str.contains(&term.name.local_name) {
                        err_str
                    } else {
                        alloc::format!("{} on element '{}'", err_str, term.name.local_name)
                    };
                    // Circular references are always fatal `SchemaDefinition` errors. Missing
                    // node / OOB index / no-value / not-simple errors promote to RSDE only when
                    // `compat_ivc_infoset_rsde` is enabled (`Compat` / Apache Daffodil TDML);
                    // under `StrictDfdl10` they remain backtrackable `Parse` Processing Errors
                    // per GFD.240 §9.3.1 and §23.5.3 (`R2-M04`).
                    let compat_rsde = self.schema.compat_ivc_infoset_rsde();
                    let is_infoset_rsde = e.kind == DFDLErrorKind::ExpressionError
                        && matches!(
                            e.code,
                            Some(dfdl_core::error::DFDLErrorCode::CircularReference)
                        )
                        || (compat_rsde
                            && e.kind == DFDLErrorKind::ExpressionError
                            && matches!(
                                e.code,
                                Some(
                                    dfdl_core::error::DFDLErrorCode::MissingNode
                                        | dfdl_core::error::DFDLErrorCode::ArrayIndexOutOfRange
                                        | dfdl_core::error::DFDLErrorCode::NodeHasNoValue
                                        | dfdl_core::error::DFDLErrorCode::NotSimpleValue
                                )
                            ));
                    // Promote `SchemaDefinition` and infoset RSDEs to fatal `SchemaDefinition` with
                    // element context, avoiding duplicate "Schema Definition Error" prefixes.
                    if e.kind == DFDLErrorKind::SchemaDefinition || is_infoset_rsde {
                        if with_elem.starts_with("Schema Definition Error")
                            || with_elem.starts_with("Runtime Schema Definition Error")
                        {
                            DFDLError::new(DFDLErrorKind::SchemaDefinition, &with_elem)
                                .with_element_context()
                        } else {
                            let msg = alloc::format!("Schema Definition Error: {}", with_elem);
                            DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                                .with_element_context()
                        }
                    } else {
                        // Non-RSDE expression errors (e.g., arithmetic/cast failures) remain
                        // backtrackable `Parse` errors for enclosing points of uncertainty.
                        DFDLError::new(DFDLErrorKind::Parse, &with_elem)
                    }
                })?;
                // Validate and coerce the expression result into the target element's simple type.
                let value = match &term.kind {
                    SemanticTermKind::SimpleElement { simple_type, .. } => {
                        // When strict expression coercion is enforced, reject implicit narrowing or
                        // cross-family conversions that require an explicit XPath constructor/cast.
                        if !self.allow_expression_result_coercion {
                            validate_expression_result_coercion(&raw_val, simple_type)?;
                        }
                        // `xs:positiveInteger` is lowered as `Integer`/`NonNegativeInteger` plus a
                        // `minExclusive="0"` facet, so pass that flag to enforce `> 0` bounds.
                        let is_pos_int = term
                            .facets()
                            .is_some_and(|f| f.min_exclusive.as_deref() == Some("0"));
                        coerce_and_validate_ivc_value_with_positive(
                            &raw_val,
                            simple_type,
                            is_pos_int,
                        )?
                    }
                    SemanticTermKind::ComplexElement { .. } => {
                        // DFDL §17 forbids `dfdl:inputValueCalc` on complex elements.
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdl:inputValueCalc cannot be used on complex elements",
                        ));
                    }
                    // Fallback arm for non-element term variants (should not occur for IVC).
                    _ => raw_val,
                };
                // Run XSD facet and `fixed` value checks when validation is enabled (`Limited` or `Full`).
                // Validation errors are recorded non-fatally in `self.validation_errors`.
                if self.validation_mode != ValidationMode::Off {
                    let vplan = self.require_validation_plan(term.id)?;
                    let check_facets = vplan.has_facet_constraints || vplan.string_as_xml;
                    let check_fixed = vplan.has_fixed_constraint;
                    if check_facets {
                        // Pass `None` as byte position because IVC elements consume no wire bytes.
                        let dropped = self.schema.push_facet_validation_errors(
                            term,
                            &value,
                            &term.name,
                            None,
                            &mut self.diagnostics.errors,
                        )?;
                        // Track any diagnostics dropped if the validation vector hit capacity.
                        self.diagnostics.errors_dropped =
                            self.diagnostics.errors_dropped.saturating_add(dropped);
                    }
                    if check_fixed {
                        if let Some(st) = term.simple_type() {
                            // `push_fixed_value_validation_error` returns `false` if the bounded
                            // validation error list could not accept the diagnostic.
                            if !self.schema.push_fixed_value_validation_error(
                                term,
                                &value,
                                st,
                                &term.name,
                                None,
                                &mut self.diagnostics.errors,
                            ) {
                                self.diagnostics.errors_dropped =
                                    self.diagnostics.errors_dropped.saturating_add(1);
                            }
                        }
                    }
                }
                // Emit the calculated simple value into the infoset stream with resolved visibility.
                builder.push_event_with_hidden(
                    InfosetEvent::SimpleValue {
                        name: term.name.clone(),
                        value,
                    },
                    is_hidden,
                )?;
                // Execute `dfdl:setVariable` statements after the element value is materialized so
                // variable expressions may reference the newly pushed value.
                if term.stmt_flags.has_set_variables() {
                    self.execute_set_variables(term, builder, Some(&term.name.local_name))?;
                }
                Ok(())
            })();
            // On a non-fatal IVC failure, still run any expression discriminator so a fatal
            // discriminator error (such as an SDE/RSDE inside the discriminator) overrides it.
            if let Err(ref orig_err) = ivc_res {
                if !orig_err.is_fatal() && term.stmt_flags.has_expr_discriminator() {
                    if let Err(disc_err) =
                        self.evaluate_discriminator(term, Some(&term.name.local_name), builder)
                    {
                        // Ignore non-fatal discriminator failures so `orig_err` remains primary.
                        if disc_err.is_fatal() {
                            return Err(disc_err);
                        }
                    }
                }
            }
            // Propagate any IVC evaluation, coercion, or `setVariable` error before post-statements.
            ivc_res?;
            // DFDL §9.5.1: Expression discriminators must execute before expression asserts.
            if term.stmt_flags.has_expr_discriminator() {
                self.evaluate_discriminator(term, Some(&term.name.local_name), builder)?;
            }
            // Evaluate expression `<dfdl:assert>` statements after discriminator resolution.
            if term.stmt_flags.has_expr_asserts() {
                self.evaluate_asserts(term, Some(&term.name.local_name), builder)?;
            }
            return Ok(true);
        }
        // Term does not carry `dfdl:inputValueCalc`; let the caller parse a wire occurrence.
        Ok(false)
    }
}
