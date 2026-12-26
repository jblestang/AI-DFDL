#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Expression Evaluation Engine for DFDL expressions.
//!
//! # Architecture Role
//!
//! This module is the top-level runtime entry point for evaluating DFDL expressions across both
//! parsing and unparsing. It dispatches precompiled `CompiledExprEntry` records (taking
//! `BoundExprOp` fast paths when eligible) as well as general `ExprAst` trees against an
//! `ExprContext` bound to an `InfosetDocument` or active `InfosetBuilder`.
//!
//! # Evaluation Pipeline
//!
//! ```text
//! CompiledExprEntry ──▶ BoundExprOp fast path? ──(yes)──▶ Literal / VarSlotLoad / LookAheadU64 / SelfEqLiteral
//!         │                                                       │ (precondition unmet)
//!         └───────────────(no / force_general)────────────────────▼
//!                                                             eval_expr(ExprAst)
//!                                                                 │
//!         ┌──────────────┬────────────────┬──────────────┬────────┴──────────┐
//!         ▼              ▼                ▼              ▼                   ▼
//!   lookup_variable  resolve_path   eval_expr_ebv  eval_unary/binary  eval_expr_fn_call
//!   (DFDL §7.4/18.3) (navigation)   (XPath §2.4.3) (operators)        (special forms / UDFs)
//! ```
//!
//! The evaluator coordinates five sibling submodules:
//! - `context`: immutable/mutable evaluation state (`ExprContext`), depth limits, and lookup helpers.
//! - `navigation`: XPath-subset infoset path normalization, step traversal, and OVC map lookup.
//! - `operators`: unary and binary XPath/DFDL arithmetic, comparison, and boolean operators.
//! - `functions`: built-in XPath (`fn:`), XML Schema (`xs:`), DFDL (`dfdl:`), math, extension
//!   (`dfdlx:`/`daf:`), and user-defined function (UDF) dispatch.
//! - `value_length`: specialized measurement for `dfdl:valueLength` and `dfdl:contentLength`.
//!
//! # Key Invariants
//!
//! - **Bounded recursion**: Every nested AST evaluation passes through `eval_nested` (or explicit
//!   depth brackets) so `ctx.depth` never exceeds `MAX_EVAL_DEPTH` and is always restored on return.
//! - **Panic-free execution**: All malformed inputs, unbound prefixes, type mismatches, and missing
//!   nodes produce structured `DFDLError` values with phase-appropriate error kinds (`Parse` vs
//!   `Unparse` vs `SchemaDefinition`).
//! - **Lazy node-taking special forms**: Functions that inspect infoset nodes rather than scalar
//!   values (`fn:exists`, `fn:empty`, `fn:count`, `fn:exactly-one`, `fn:local-name`, `fn:nilled`,
//!   `fn:namespace-uri`, `dfdl:valueLength`, `dfdl:contentLength`, `dfdl:checkConstraints`, and
//!   `dfdlx:trace`) intercept AST arguments before eager evaluation and unwrap transparent wrappers
//!   (`dfdlx:trace`, `if/then/else`) via `unwrap_node_target`.
//! - **Unparse suspension signaling**: Forward references to unresolved `dfdl:outputValueCalc`
//!   elements mark errors with `into_suspension_retryable()` so the unparser can suspend and retry
//!   once dependent fields are resolved.
//! - **`no_std` + `alloc` compatibility**: The evaluator avoids `std` I/O or global mutable
//!   allocators outside explicit registry hooks, formatting diagnostics via `alloc::format!`.
//! - **Element state fidelity**: `eval_expr_ebv`, `fn:count`, `fn:exactly-one`, and
//!   `dfdl:checkConstraints` distinguish `ElementState::Absent`, `ElementState::NoValue`,
//!   `ElementState::Empty`, `ElementState::Nil`, and `ElementState::Value` alongside
//!   `SemanticTermKind` (`SimpleElement` vs `ComplexElement`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (DFDL Infoset)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Syntax)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (DFDL Variables)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties and Units)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
//! - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216) (Expression Language Syntax and Semantics)
//! - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Path Expressions)
//! - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (Variable References)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`, `dfdl:contentLength`, `dfdl:occursIndex`)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (Expression Syntax)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)

/// Evaluation context, depth limits, property frame tracking, and infoset lookup methods.
pub mod context;
/// Built-in XPath, XSD, DFDL, math, extension, and user-defined function evaluators.
pub mod functions;
/// Shared numeric, string, and type-conversion helpers for expression evaluation.
pub mod helpers;
/// Infoset path normalization, axis navigation, predicate evaluation, and OVC lookups.
pub mod navigation;
/// Unary and binary XPath/DFDL operator evaluation and type promotion rules.
pub mod operators;
/// Comprehensive unit tests for expression evaluation, functions, variables, and edge cases.
#[cfg(test)]
mod tests;
/// Measurement of `dfdl:valueLength` and `dfdl:contentLength` in bits, bytes, or characters.
mod value_length;

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::expr::ast::{BinaryOp, ExprAst};
use dfdl_core::expr::path::InfosetPath;
use dfdl_infoset::state::ElementState;
use dfdl_infoset::tree::InfosetElement;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_types::types::QName;

// Re-export primary evaluation context, depth limit, and length measurer hook for external callers.
pub use context::{ContentLengthMeasurer, ExprContext, MeasurementRequest, MAX_EVAL_DEPTH};
// Re-export UDF registry types, namespace classifier, and global registry accessor.
pub use functions::{
    get_global_function_registry, FnNamespace, FunctionNamespaceProvider, FunctionRegistry,
    UserDefinedFunction,
};
// Re-export global UDF registry initialization hooks for std/test environments.
#[cfg(any(feature = "std", test))]
pub use functions::{set_default_function_init, set_global_function_registry};
// Re-export primary infoset path resolver (`navigation::resolve_path`) for direct callers.
pub use navigation::resolve_path;

// Internal imports from sibling evaluation submodules:
// - `namespace`: QName-to-URI and `FnNamespace` classification.
// - `eval_fn_call_with_resolved`: standard eager built-in/UDF dispatcher.
// - `path_node_exists`: node-existence predicate without value extraction.
// - `operators`: unary and binary operator semantics.
use functions::eval_fn_call_with_resolved;
use functions::namespace::{resolve_fn_target, resolve_fn_uri};
use navigation::path_node_exists;
use operators::{eval_binary_with_kind, eval_unary};

/// Unwraps nested `dfdlx:trace(expr)` and `if (cond) then A else B` wrappers when evaluating
/// node-taking functions.
///
/// DFDL node-inspecting functions (`fn:exists`, `fn:empty`, `fn:count`, `fn:exactly-one`,
/// `fn:local-name`, `fn:nilled`, `fn:namespace-uri`, `dfdl:valueLength`, `dfdl:contentLength`,
/// `dfdl:checkConstraints`, and Effective Boolean Value path checks) require the underlying
/// `ExprAst::Path` node rather than a scalar value. When a path is wrapped in `dfdlx:trace(...)`
/// for debugging or selected conditionally via `if (cond) then pathA else pathB`, this helper
/// iteratively peels those wrappers (evaluating conditional predicates eagerly) until a concrete
/// target AST node is exposed.
///
/// # Arguments
/// - `target`: Borrowed expression AST node passed as a node-taking argument.
/// - `ctx`: Mutable expression evaluation context used to evaluate `if` conditions and resolve
///   the `dfdlx` namespace prefix.
///
/// # Returns
/// The innermost unwrapped `&ExprAst` (typically `ExprAst::Path` if the expression yields a node).
///
/// # Errors
/// Propagates any `DFDLError` raised while evaluating an `if` condition expression or computing
/// its Effective Boolean Value via `eval_xpath_ebv`.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
fn unwrap_node_target<'a>(
    mut target: &'a ExprAst,
    ctx: &mut ExprContext,
) -> DFDLResult<&'a ExprAst> {
    // Iteratively peel transparent wrappers until a leaf AST (usually `ExprAst::Path`) remains.
    let mut wrap_depth: usize = 0;
    loop {
        ctx.charge_work()?;
        if wrap_depth >= MAX_EVAL_DEPTH {
            return Err(DFDLError::limit_static(
                dfdl_types::LimitKind::NestingDepth,
                "Implementation Limit: expression evaluation depth limit exceeded",
            ));
        }
        wrap_depth = wrap_depth.saturating_add(1);
        match target {
            // `dfdlx:trace(inner)` is transparent for node identity; descend into its first arg.
            ExprAst::FnCall {
                name: inner_name,
                args: inner_args,
            } if inner_name.local_name == "trace" && is_dfdlx_ns(inner_name, ctx) => {
                // Only unwrap when at least one argument is present; 0-arg calls exit the loop.
                if let Some(inner) = inner_args.first() {
                    target = inner;
                    continue;
                }
            }
            // Evaluate conditional branches lazily so the chosen branch retains its AST node shape.
            ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                if ctx.depth >= MAX_EVAL_DEPTH {
                    return Err(DFDLError::limit_static(
                        dfdl_types::LimitKind::NestingDepth,
                        "Implementation Limit: expression evaluation depth limit exceeded",
                    ));
                }
                // Increment depth and disallow multi-node paths inside `if` conditions (DFDL §18.4).
                ctx.depth = ctx.depth.saturating_add(1);
                let ebv_res = eval_expr_ebv(cond, ctx, false);
                ctx.depth = ctx.depth.saturating_sub(1);
                let is_true = ebv_res?;
                target = if is_true {
                    // Select `then` branch AST without evaluating it yet.
                    then_expr.as_ref()
                } else {
                    // Select `else` branch AST without evaluating it yet.
                    else_expr.as_ref()
                };
                continue;
            }
            // Stop unwrapping once a non-wrapper AST node (e.g., `ExprAst::Path`) is reached.
            _ => {}
        }
        break;
    }
    Ok(target)
}

/// Normalizes a path argument for XPath/DFDL metadata functions, propagating schema and expression
/// errors.
///
/// Resolves relative steps against `ctx.current_path` and validates namespace prefixes against
/// `ctx.in_scope_namespaces` using `navigation::normalize_infoset_path`.
///
/// # Arguments
/// - `path`: Raw parsed `InfosetPath` from an AST node or function argument.
/// - `ctx`: Active `ExprContext` supplying `current_path`, `doc`, and namespace bindings.
///
/// # Returns
/// A canonicalized `InfosetPath` ready for infoset or schema lookup.
///
/// # Errors
/// Propagates `SchemaDefinition` or `ExpressionError` failures from path normalization (such as
/// unbound prefixes or invalid axis combinations).
#[inline]
fn normalize_fn_path(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<InfosetPath> {
    // Pass `ctx.doc` so absolute/relative root steps align with the active document root.
    navigation::normalize_infoset_path(path, ctx, ctx.doc)
}

/// Converts a measured bit length into requested `dfdl:lengthUnits` for `dfdl:contentLength` and
/// `dfdl:valueLength`.
///
/// # Unit Conversion Rules
///
/// - `LengthUnits::Bits`: identity cast to `i64`.
/// - `LengthUnits::Characters`: integer division by `unit_bits.max(1)` (truncating partial chars).
/// - `LengthUnits::Bytes`: ceiling division (`div_ceil(8)`) when `round_up_bytes` is `true`, or
///   truncating division (`checked_div(8)`) when `round_up_bytes` is `false`.
///
/// # Arguments
/// - `bit_len`: Measured length in bits (`0`-based count, unit: bits).
/// - `req_units`: Target DFDL length unit (`Bits`, `Characters`, or `Bytes`).
/// - `unit_bits`: Bit width of a single character in the active encoding (clamped to `>= 1` to
///   prevent division by zero on variable-width or unconfigured encodings).
/// - `round_up_bytes`: When `true` and `req_units` is `Bytes`, uses ceiling division (`div_ceil(8)`)
///   so partial trailing bits count as a full byte; when `false`, truncates fractional bits.
///
/// # Returns
/// The converted length as a signed 64-bit integer (`xs:unsignedLong` / `xs:long` compatible).
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Units)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength`)
#[inline]
fn bits_to_requested_units(
    bit_len: usize,
    req_units: dfdl_sir::types::LengthUnits,
    unit_bits: usize,
    round_up_bytes: bool,
) -> i64 {
    match req_units {
        // Bits require no unit conversion.
        dfdl_sir::types::LengthUnits::Bits => bit_len as i64,
        // Convert bits to fixed-width character counts, guarding against a 0-bit character width.
        dfdl_sir::types::LengthUnits::Characters => {
            (bit_len.checked_div(unit_bits.max(1)).unwrap_or(0)) as i64
        }
        // Convert bits to octets, rounding up or truncating depending on caller semantics.
        dfdl_sir::types::LengthUnits::Bytes => {
            if round_up_bytes {
                // Round up trailing sub-byte bit remainder so byte-length covers all encoded bits.
                bit_len.div_ceil(8) as i64
            } else {
                // Floor division when caller expects whole octets only.
                (bit_len.checked_div(8).unwrap_or(0)) as i64
            }
        }
    }
}

/// Re-exports the canonical DFDL 1.0 namespace URI (`http://www.ogf.org/dfdl/dfdl-1.0/`) for sibling modules.
pub(crate) use functions::DFDL_NS;

/// Checks whether `name` resolves to the DFDL extension namespace (`dfdlx:`).
///
/// Resolves `name` against `ctx.in_scope_namespaces` using `resolve_fn_uri` and classifies the
/// resulting URI via `FnNamespace::from_uri`.
///
/// # Arguments
/// - `name`: Function or symbol `QName` to classify.
/// - `ctx`: Evaluation context holding `in_scope_namespaces`.
///
/// # Returns
/// `true` if `name` belongs to `FnNamespace::Dfdlx`, `false` otherwise.
#[inline]
pub(crate) fn is_dfdlx_ns(name: &QName, ctx: &ExprContext) -> bool {
    // Compare resolved namespace URI classification against the DFDL extension namespace.
    resolve_fn_uri(name, ctx.in_scope_namespaces).map(FnNamespace::from_uri)
        == Some(FnNamespace::Dfdlx)
}

/// Computes XPath 2.0 Effective Boolean Value (EBV) for an already-evaluated scalar `DfdlValue`.
///
/// Implements the W3C XPath 2.0 EBV rules for atomic values:
/// - `xs:boolean`: its boolean value directly.
/// - `xs:string`: `false` for empty strings (`""`), `true` otherwise.
/// - Integer types (`Int`, `Long`, `Short`, `Byte`, `Unsigned*`): `false` for `0`, `true` otherwise.
/// - Floating-point types (`Float`, `Double`): `false` for `+/-0.0` or `NaN`, `true` otherwise.
/// - `xs:decimal`: delegates to `val.effective_boolean_value()` (`false` iff numerically zero).
/// - All other types (e.g., `HexBinary`, `Date`, `Time`, `DateTime`): raises `FORG0006`.
///
/// # Arguments
/// - `val`: Evaluated scalar `DfdlValue` to coerce to `bool`.
///
/// # Returns
/// The Effective Boolean Value as `bool`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` with XPath error code `FORG0006` when `val` has an
/// atomic type for which Effective Boolean Value is undefined.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Section 2.4.3 Effective Boolean Value)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
pub fn eval_xpath_ebv(val: &DfdlValue) -> DFDLResult<bool> {
    // Delegate to `DfdlValue::try_effective_boolean_value` so infoset and expression share one rule.
    val.try_effective_boolean_value().map_err(|_| {
        DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: cannot compute effective boolean value (FORG0006)",
        )
    })
}

/// Evaluates a precompiled `CompiledExprEntry`, taking its bound fast-path opcode unless
/// `force_general` is set or no fast path applies.
///
/// # Fast Paths
///
/// When `force_general` is `false` and `entry.bound_op` is `Some(...)`, the evaluator tries:
/// - `BoundExprOp::Literal(val)`: clones the constant `DfdlValue` directly.
/// - `BoundExprOp::VarSlotLoad(slot)`: reads an O(1) slot from `ctx.variable_map` when flat
///   `ctx.variables` overrides are empty; falls back on `UndefinedVariable` (to check `dfdl:*`
///   defaults) while propagating other errors immediately.
/// - `BoundExprOp::LookAheadU64 { offset, bits, cast_to_string }`: invokes `ctx.lookahead_fn`,
///   widening values `> u64::MAX` to `xs:decimal` and optionally formatting as `xs:string`.
/// - `BoundExprOp::SelfEqLiteral(lit)`: compares `builder.last_child_element()` directly against
///   `lit` when not in OVC mode and the builder's last child matches `ctx.current_path`.
///
/// Otherwise, evaluation falls back to `eval_expr` on `entry.ast`.
///
/// # Arguments
/// - `entry`: Precompiled schema expression record containing optional `bound_op` and `ast`.
/// - `ctx`: Mutable `ExprContext` supplying infoset access, variables, and recursion depth.
/// - `force_general`: When `true`, bypasses `entry.bound_op` and evaluates `entry.ast` directly
///   (useful when runtime overrides such as `ctx.variables` or OVC maps are active).
///
/// # Returns
/// The resulting `DfdlValue` of the expression.
///
/// # Errors
/// - `DFDLErrorKind::ExpressionError` if `ctx.depth >= MAX_EVAL_DEPTH` or `entry.ast` is `None`
///   (unparsed expression) when fallback is reached.
/// - `DFDLErrorKind::SchemaDefinition` if `LookAheadU64` is invoked without `ctx.lookahead_fn`.
/// - Propagates variable-lookup, bitstream-lookahead, or comparison errors from the active path.
///
/// # Normative References
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
/// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
pub fn eval_compiled_expr(
    entry: &dfdl_sir::semantic::CompiledExprEntry,
    ctx: &mut ExprContext<'_>,
    force_general: bool,
) -> DFDLResult<DfdlValue> {
    // Depth guard must execute before either fast-path dispatch or AST evaluation so even
    // re-entrant `BoundExprOp` entries cannot loop indefinitely.
    if ctx.depth >= MAX_EVAL_DEPTH {
        return Err(DFDLError::expr_static(
            dfdl_types::ExprKind::General,
            "Expression evaluation depth limit exceeded",
        ));
    }

    // Attempt zero-AST-walk fast paths unless the caller forced general AST evaluation
    // (for instance, when OVC maps or test variable overrides alter normal slot bindings).
    if !force_general {
        if let Some(ref bound) = entry.bound_op {
            ctx.charge_work()?;
            match bound {
                // Constant literal fast path: clone precomputed `DfdlValue` without AST traversal.
                dfdl_sir::semantic::BoundExprOp::Literal(val) => return Ok(val.clone()),
                // O(1) pre-resolved variable slot fast path.
                dfdl_sir::semantic::BoundExprOp::VarSlotLoad(slot) => {
                    // Only safe when flat `ctx.variables` overrides are absent; otherwise fall through
                    // to `lookup_variable`, which prioritizes `ctx.variables` over `variable_map`.
                    if ctx.variables.is_empty() {
                        if let Some(vmap) = ctx.variable_map {
                            // Unified VariableMap lifecycle + lazy default evaluation (`AUD-C02`).
                            match lookup_vmap_slot(vmap, slot.0 as usize, ctx) {
                                Ok(val) => return Ok(val),
                                // Propagate access/cycle errors immediately; fall back on UndefinedVariable
                                // so `lookup_variable` can still check pre-defined `dfdl:*` defaults.
                                Err(e)
                                    if e.code
                                        != Some(
                                            dfdl_types::error::DFDLErrorCode::UndefinedVariable,
                                        ) =>
                                {
                                    return Err(e);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                // Direct `dfdlx:lookAhead(offset, bits)` bitstream peek without AST/function dispatch.
                dfdl_sir::semantic::BoundExprOp::LookAheadU64 {
                    offset,
                    bits,
                    cast_to_string,
                } => {
                    // Bitstream lookahead is only available during parsing when a reader callback is attached.
                    let la_fn = ctx.lookahead_fn.ok_or_else(|| {
                        DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                            "Schema Definition Error: dfdlx:lookAhead requires an active parse bitstream",
                        )
                    })?;
                    // Read `bits` bits starting `offset` bits ahead of the current parser bit cursor.
                    let val = la_fn(*offset, *bits)?;
                    // Preserve `xs:unsignedLong` for <= 64-bit values; widen larger values to `xs:decimal`.
                    let raw = if val <= (u64::MAX as u128) {
                        DfdlValue::UnsignedLong(val as u64)
                    } else {
                        DfdlValue::Decimal(alloc::format!("{val}"))
                    };
                    // Apply optional `xs:string(...)` / `fn:string(...)` wrapper formatting.
                    return Ok(if *cast_to_string {
                        DfdlValue::String(alloc::format!("{raw}"))
                    } else {
                        raw
                    });
                }
                // `. = literal` fast path against the builder's most recently populated child element.
                dfdl_sir::semantic::BoundExprOp::SelfEqLiteral(lit) => {
                    // During unparsing with `ovc_values` active, or when the builder's last child does
                    // not match `ctx.current_path`, fall back to general AST evaluation.
                    if ctx.ovc_values.is_none() {
                        if let Some(builder) = ctx.builder {
                            if let Some(last) = builder.last_child_element() {
                                // Strip any namespace prefix from the builder's element name before comparing
                                // against `PathStep::local_name()`, which always returns the unprefixed name.
                                let clean_last = last
                                    .name
                                    .local_name
                                    .split(':')
                                    .next_back()
                                    .unwrap_or(&last.name.local_name);
                                let curr_name = ctx
                                    .current_path
                                    .last_step()
                                    .map(|s| s.local_name())
                                    .unwrap_or("");
                                // Accept an empty `current_path` (root-relative assertion) or matching local name.
                                if curr_name.is_empty() || clean_last == curr_name {
                                    // Only short-circuit when the element already holds a materialized simple value.
                                    // Missing/nil/empty/complex elements fall through to full AST evaluation
                                    // so proper DFDL error codes or suspension signals are produced.
                                    if let ElementState::Value(ref val) = last.state {
                                        return eval_binary_with_kind(
                                            BinaryOp::Eq,
                                            val.clone(),
                                            lit.clone(),
                                            ctx.processing_error_kind(),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Fall back to general AST evaluation when no fast path handled the entry, or report an
    // expression error if the schema expression failed to parse at compile time (`ast == None`).
    match entry.ast {
        Some(ref ast) => eval_expr(ast, ctx),
        None => Err(DFDLError::expr_static(
            dfdl_types::ExprKind::Syntax,
            "Unparsed DFDL expression cannot be evaluated",
        )),
    }
}

/// Evaluates a compiled `ExprAst` within an `ExprContext`.
///
/// # AST Evaluation Rules
///
/// - `ExprAst::Literal`: returns the cloned `DfdlValue`.
/// - `ExprAst::Variable`: resolves lexical prefixes and looks up the variable via `lookup_variable`.
/// - `ExprAst::Path`: folds bare unprefixed `true`/`false` to `DfdlValue::Boolean` in context-free
///   mode (no doc/builder/schema/OVC); otherwise resolves the path via `navigation::resolve_path`.
/// - `ExprAst::IfThenElse`: computes condition EBV via `eval_expr_ebv` and evaluates only the
///   chosen branch at `ctx.depth + 1`.
/// - `ExprAst::Unary`: evaluates the operand at `ctx.depth + 1` and applies `operators::eval_unary`.
/// - `ExprAst::Binary`: short-circuits `And`/`Or` via `eval_expr_ebv`; evaluates other operators
///   eagerly and classifies failures with `ctx.processing_error_kind()`.
/// - `ExprAst::FnCall`: delegates to `eval_expr_fn_call`.
///
/// # Arguments
/// - `ast`: Compiled expression AST node to evaluate.
/// - `ctx`: Mutable `ExprContext` providing infoset state, variables, schema metadata, and depth.
///
/// # Returns
/// The evaluated `DfdlValue`.
///
/// # Errors
/// Returns `DFDLErrorKind::ExpressionError` if `ctx.depth >= MAX_EVAL_DEPTH`, or propagates
/// variable, path navigation, operator, EBV, or function-call errors.
///
/// # Normative References
/// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216)
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn eval_expr(ast: &ExprAst, ctx: &mut ExprContext) -> DFDLResult<DfdlValue> {
    // Charge every AST node dispatch against the shared work budget so nested predicates
    // and oversized expressions abort fatally with `ImplementationLimit`.
    ctx.charge_work()?;
    // Guard every recursion entry point against stack exhaustion on deeply nested expressions.
    if ctx.depth >= MAX_EVAL_DEPTH {
        return Err(DFDLError::limit_static(
            dfdl_types::LimitKind::NestingDepth,
            "Implementation Limit: expression evaluation depth limit exceeded",
        ));
    }

    match ast {
        // Atomic literal value: return cloned value directly.
        ExprAst::Literal(val) => Ok(val.clone()),
        // Variable reference (`$var` or `$prefix:var`): resolve in lexical scope and variable map.
        ExprAst::Variable(qname) => lookup_variable(qname, ctx),
        // Infoset path expression: delegate relative/absolute path navigation directly.
        ExprAst::Path(path) => resolve_path(path, ctx),
        // Conditional expression: evaluate condition EBV first, then only the selected branch so
        // untaken branches never trigger errors, suspensions, or unnecessary depth increments.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            // `eval_expr_ebv` bounds its own sub-evaluations; `eval_nested` increments depth for the chosen branch.
            let is_true = eval_expr_ebv(cond, ctx, false)?;
            if is_true {
                eval_nested(then_expr, ctx)
            } else {
                eval_nested(else_expr, ctx)
            }
        }
        // Unary prefix operator (`+`, `-`): evaluate operand at `depth + 1` then apply sign op.
        ExprAst::Unary { op, expr } => {
            let val = eval_nested(expr, ctx)?;
            eval_unary(*op, val)
        }
        // Binary operators: `and` and `or` short-circuit via EBV; others evaluate both sides eagerly.
        ExprAst::Binary { op, left, right } => match op {
            BinaryOp::And => {
                // XPath 2.0 logical conjunction: short-circuit `false and X` without evaluating `right`.
                if !eval_expr_ebv(left, ctx, false)? {
                    return Ok(DfdlValue::Boolean(false));
                }
                Ok(DfdlValue::Boolean(eval_expr_ebv(right, ctx, false)?))
            }
            BinaryOp::Or => {
                // XPath 2.0 logical disjunction: short-circuit `true or X` without evaluating `right`.
                if eval_expr_ebv(left, ctx, false)? {
                    return Ok(DfdlValue::Boolean(true));
                }
                Ok(DfdlValue::Boolean(eval_expr_ebv(right, ctx, false)?))
            }
            _ => {
                // Evaluate both operands eagerly at `depth + 1` and tag arithmetic/comparison
                // errors (e.g., division by zero) with the active phase error kind (`Parse`/`Unparse`).
                let left_val = eval_nested(left, ctx)?;
                let right_val = eval_nested(right, ctx)?;
                eval_binary_with_kind(*op, left_val, right_val, ctx.processing_error_kind())
            }
        },
        // Function call (special-form node functions, built-in namespaces, or UDFs).
        ExprAst::FnCall { name, args } => eval_expr_fn_call(name, args, ctx),
    }
}

/// Evaluates the XPath 2.0 Effective Boolean Value of `ast`, supporting node-sequence paths
/// consistently across `fn:boolean`, `fn:not`, `if/then/else`, and `and`/`or`.
///
/// Unlike `eval_xpath_ebv` (which only accepts an already-evaluated scalar `DfdlValue`), this
/// function handles node-sequence expressions per XPath 2.0 §2.4.3:
/// - Empty node sequence `[]`: checks `ctx.ovc_values`; if unparsing a forward reference to an
///   element with `EffectFlags::HAS_OUTPUT_VALUE_CALC`, raises a retryable `Unparse` suspension;
///   otherwise returns `false`.
/// - Singleton node `[elem]`: evaluates based on `elem.state`:
///   - `Nil` -> `false`.
///   - `Absent` / `NoValue` -> checks `ovc_values` or unparse OVC forward-reference suspension, else
///     `true` for `NoValue` (node exists) and `false` for `Absent`.
///   - `Empty` with no children -> checks `ovc_values` / OVC suspension, else `true` for complex
///     elements, `FORG0006` error for `xs:hexBinary` simple elements, and `false` otherwise.
///   - `Empty` with children -> `true` (complex element with content).
///   - `Value(v)` -> delegates to scalar `eval_xpath_ebv(v)`.
/// - Multi-node sequence (`len >= 2`) -> `true`.
/// - Non-path expressions -> evaluates `ast` via `eval_nested` and delegates to `eval_xpath_ebv`.
///
/// # Arguments
/// - `ast`: Expression AST whose Effective Boolean Value is required.
/// - `ctx`: Mutable `ExprContext` for path lookup, OVC map lookup, and schema term inspection.
///
/// # Returns
/// The Effective Boolean Value (`bool`) of the expression or node sequence.
///
/// # Errors
/// - `DFDLErrorKind::ExpressionError` if `ctx.depth >= MAX_EVAL_DEPTH`.
/// - Retryable `DFDLErrorKind::Unparse` when referencing an unresolved `outputValueCalc` target.
/// - `DFDLErrorKind::SchemaDefinition` (`FORG0006`) on unsupported atomic or `xs:hexBinary` values.
///
/// # Normative References
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Section 2.4.3 Effective Boolean Value)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
///
/// When `allow_node_sequence` is `true` (used solely by `fn:not` and `fn:boolean` per
/// XPath 2.0 §2.4.3 / DFDL-23-093R2), a sequence of 2+ nodes yields `Ok(true)`.
/// When `false` (`if`, `and`, `or`), multi-node paths raise `SchemaDefinition` (DFDL §18.4).
fn eval_expr_ebv(
    ast: &ExprAst,
    ctx: &mut ExprContext,
    allow_node_sequence: bool,
) -> DFDLResult<bool> {
    // Peel `dfdlx:trace` and conditional wrappers so path-sequence semantics apply directly.
    let target = unwrap_node_target(ast, ctx)?;
    if let ExprAst::Path(path) = target {
        // Only perform node-sequence EBV lookup when an infoset, builder, or OVC map is present;
        // context-free paths (such as bare `true`/`false`) fall through to `eval_nested`.
        if ctx.doc.is_some() || ctx.builder.is_some() || ctx.ovc_values.is_some() {
            // Re-check recursion budget after `unwrap_node_target` in case `if` conditions nested deeply.
            if ctx.depth >= MAX_EVAL_DEPTH {
                return Err(DFDLError::limit_static(
                    dfdl_types::LimitKind::NestingDepth,
                    "Implementation Limit: expression evaluation depth limit exceeded",
                ));
            }
            // Normalize the path against `ctx.current_path` and collect all matching infoset nodes.
            let norm = navigation::normalize_infoset_path(path, ctx, ctx.doc)?;
            let matches = ctx.find_elements_sequence(&norm)?;
            return match matches.as_slice() {
                // Empty sequence: check OVC values or unparse forward reference before returning false.
                [] => {
                    // Precomputed OVC map may already hold a value for an unmaterialized element.
                    if let Some(ovc_val) = ctx
                        .ovc_values
                        .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                    {
                        eval_xpath_ebv(ovc_val)
                    // During unparsing, referencing an unresolved `dfdl:outputValueCalc` element must
                    // suspend and retry rather than silently treating the empty sequence as `false`.
                    } else if !ctx.is_parsing
                        && ctx
                            .schema
                            .and_then(|s| s.find_term_by_path(&norm))
                            .is_some_and(|t| {
                                t.analysis
                                    .local_effects
                                    .contains(dfdl_sir::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
                            })
                    {
                        Err(DFDLError::unparse_static(dfdl_types::UnparseKind::General,
                            "Unparse Error: Forward reference to unresolved outputValueCalc element",
                        )
                        .into_suspension_retryable())
                    } else {
                        Ok(false)
                    }
                }
                // Singleton node sequence: inspect element state and schema type.
                [elem] => match &elem.state {
                    // Nilled element yields false for EBV unless non-atomic handling applies.
                    ElementState::Nil => Ok(false),
                    // Absent or unpopulated (`NoValue`) element: check OVC overrides / forward OVC.
                    ElementState::Absent | ElementState::NoValue => {
                        if let Some(ovc_val) = ctx
                            .ovc_values
                            .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                        {
                            eval_xpath_ebv(ovc_val)
                        // A `NoValue` placeholder for an `outputValueCalc` element during unparse
                        // indicates its value has not been computed yet -> retryable suspension.
                        } else if !ctx.is_parsing
                            && matches!(elem.state, ElementState::NoValue)
                            && ctx
                                .schema
                                .and_then(|s| s.find_term_by_path(&norm))
                                .is_some_and(|t| {
                                    t.analysis
                                        .local_effects
                                        .contains(dfdl_sir::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
                                })
                        {
                            Err(DFDLError::unparse_static(dfdl_types::UnparseKind::General,
                                "Unparse Error: Forward reference to unresolved outputValueCalc element",
                            )
                            .into_suspension_retryable())
                        } else {
                            // `NoValue` exists as an infoset node (true); `Absent` does not (false).
                            Ok(matches!(elem.state, ElementState::NoValue))
                        }
                    }
                    // Empty element with no children: distinguish complex elements from simple/hexBinary.
                    ElementState::Empty if elem.children.is_empty() => {
                        // Prefer precomputed OVC scalar value if one is registered for this path.
                        if let Some(ovc_val) = ctx
                            .ovc_values
                            .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                        {
                            eval_xpath_ebv(ovc_val)
                        // Suspend during unparse if the empty element is an unresolved OVC target.
                        } else if !ctx.is_parsing
                            && ctx
                                .schema
                                .and_then(|s| s.find_term_by_path(&norm))
                                .is_some_and(|t| {
                                    t.analysis
                                        .local_effects
                                        .contains(dfdl_sir::semantic::EffectFlags::HAS_OUTPUT_VALUE_CALC)
                                })
                        {
                            Err(DFDLError::unparse_static(dfdl_types::UnparseKind::General,
                                "Unparse Error: Forward reference to unresolved outputValueCalc element",
                            )
                            .into_suspension_retryable())
                        } else {
                            // Empty element EBV depends on schema term kind (complex container vs
                            // unsupported `xs:hexBinary` vs empty string/simple type).
                            match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                                // Empty complex element is a non-empty node in XPath EBV -> true.
                                Some(t)
                                    if matches!(
                                        &t.kind,
                                        dfdl_sir::semantic::SemanticTermKind::ComplexElement { .. }
                                    ) =>
                                {
                                    Ok(true)
                                }
                                // `xs:hexBinary` has no defined XPath EBV even when empty -> FORG0006.
                                Some(t)
                                    if matches!(
                                        &t.kind,
                                        dfdl_sir::semantic::SemanticTermKind::SimpleElement {
                                            simple_type: dfdl_infoset::DfdlSimpleType::HexBinary,
                                            ..
                                        }
                                    ) =>
                                {
                                    Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                                        "Schema Definition Error: cannot compute effective boolean value (FORG0006)",
                                    ))
                                }
                                // Other empty simple elements (e.g., empty string) evaluate to false.
                                _ => Ok(false),
                            }
                        }
                    }
                    // Complex element with child nodes: first item is an element node -> true.
                    ElementState::Empty => Ok(true),
                    // Populated simple value: compute scalar EBV.
                    ElementState::Value(v) => eval_xpath_ebv(v),
                },
                // Allow multi-node sequences only inside `fn:not` and `fn:boolean` (DFDL-23-093R2);
                // reject query-style multi-node paths inside `if`/`and`/`or` (DFDL §18.4).
                _ if allow_node_sequence => Ok(true),
                _ => Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: Query-style path expression returning multiple nodes is not allowed in DFDL",
                )),
            };
        }
    }
    // Non-path expression (or path without infoset context): evaluate scalar and compute EBV.
    // Uses `eval_nested` so recursion depth is incremented and restored around subexpression eval.
    let val = eval_nested(ast, ctx)?;
    eval_xpath_ebv(&val)
}

/// Evaluates `ast` at `ctx.depth + 1`, guaranteeing `ctx.depth` is restored on both `Ok` and `Err`.
///
/// Uses `saturating_add` and `saturating_sub` so depth tracking never wraps or panics.
///
/// # Arguments
/// - `ast`: Nested `ExprAst` subexpression to evaluate.
/// - `ctx`: Mutable `ExprContext` whose `depth` counter is temporarily incremented.
///
/// # Returns
/// The result of `eval_expr(ast, ctx)` with `ctx.depth` restored to its entry value.
///
/// # Errors
/// Propagates any `DFDLError` returned by `eval_expr`, including `MAX_EVAL_DEPTH` exhaustion.
#[inline]
fn eval_nested(ast: &ExprAst, ctx: &mut ExprContext) -> DFDLResult<DfdlValue> {
    // Advance recursion depth before evaluating child subexpression; saturating arithmetic avoids wrap.
    ctx.depth = ctx.depth.saturating_add(1);
    let res = eval_expr(ast, ctx);
    // Always restore depth on both success and error paths so sibling evaluations keep accurate depth.
    ctx.depth = ctx.depth.saturating_sub(1);
    res
}

/// Evaluates a DFDL/XPath function call AST node without bloating `eval_expr`'s stack frame.
///
/// Marked `#[inline(never)]` to keep recursive `eval_expr` stack frames compact under
/// `MAX_EVAL_DEPTH`. Execution proceeds in two phases:
/// 1. **Target resolution & special forms**: Resolves the active `FunctionRegistry` and classifies
///    the function `QName` via `resolve_fn_target`. Functions that require unevaluated AST path
///    arguments, node metadata, lazy evaluation, or special error semantics are handled directly:
///    - `fn:trace` (unsupported -> `SchemaDefinition`), `dfdlx:trace` (returns path value or element
///      name for complex elements).
///    - `fn:exists`, `fn:empty`, `fn:count`, `fn:exactly-one` (sequence/node existence & cardinality).
///    - `fn:not`, `fn:boolean` (node-aware Effective Boolean Value).
///    - Zero-argument `fn:string` and `fn:string-length` (defaults to `.` context node).
///    - `fn:local-name`, `fn:nilled`, `fn:namespace-uri` (node metadata with OVC and schema fallback).
///    - `dfdl:valueLength`, `dfdl:contentLength` (delegated to `value_length::eval_value_or_content_length`).
///    - `dfdl:checkConstraints` (validates schema facets, enumerations, patterns, and `fixed` value).
/// 2. **Standard eager call dispatch**: Evaluates all argument ASTs at `ctx.depth + 1` (restoring
///    depth even on early error) and delegates to `eval_fn_call_with_resolved`.
///
/// # Arguments
/// - `name`: Function `QName` from the parsed `ExprAst::FnCall`.
/// - `args`: Slice of unevaluated argument `ExprAst` nodes.
/// - `ctx`: Mutable `ExprContext` for namespace resolution, infoset access, registries, and depth.
///
/// # Returns
/// The resulting `DfdlValue` of the function invocation.
///
/// # Errors
/// Returns `SchemaDefinition` on invalid arity or unsupported functions, `ExpressionError` (often
/// retryable during unparse) for missing/complex nodes, or propagates errors from arguments and
/// built-in/UDF handlers.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Namespaces and QNames)
/// - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222) (DFDL Expression Functions)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[inline(never)]
fn eval_expr_fn_call<'a>(
    name: &QName,
    args: &[ExprAst],
    ctx: &mut ExprContext<'a>,
) -> DFDLResult<DfdlValue> {
    // Only query the global UDF registry if the context does not already provide one.
    let global_reg = if ctx.function_registry.is_none() {
        get_global_function_registry()
    } else {
        None
    };
    // Prefer context-scoped registry over the global fallback for isolated UDF overrides.
    let active_registry = ctx.function_registry.or(global_reg.as_deref());
    // Classify function namespace (`Fn`, `Xsd`, `Dfdl`, `Dfdlx`, `Math`, `Udf`) and canonical URI.
    let (ns, resolved_uri) = resolve_fn_target(name, ctx.in_scope_namespaces, active_registry);

    match (ns, name.local_name.as_str()) {
        // Reject all `dfdlx:*` / extension functions at runtime when `disallow_extensions` is set (`AUD-H05`).
        (FnNamespace::Dfdlx, _) if ctx.disallow_extensions => {
            let msg = alloc::format!(
                "Schema Definition Error: Extension function '{}' is disallowed when disallow_extensions is enabled",
                name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::DisallowedExtension,
                &msg,
            ));
        }
        // Standard `fn:trace` is explicitly unsupported in DFDL 1.0; users must use `dfdlx:trace`.
        (FnNamespace::Fn, "trace") => {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::DisallowedExtension,
                "Schema Definition Error: Unsupported function: fn:trace",
            ));
        }
        // `dfdlx:trace(arg, label)` evaluates `arg`, returning complex element names without failing.
        (FnNamespace::Dfdlx, "trace") => {
            // Unwrap nested `dfdlx:trace` / `if` wrappers on the first argument to inspect node paths.
            let target_arg = args
                .first()
                .map(|a| unwrap_node_target(a, ctx))
                .transpose()?;
            if let Some(ExprAst::Path(path)) = target_arg {
                match resolve_path(path, ctx) {
                    Ok(val) => return Ok(val),
                    // Complex nodes lack a simple value; trace substitutes the element's local name.
                    Err(e) if e.code == Some(dfdl_types::error::DFDLErrorCode::NotSimpleValue) => {
                        let elem_name = path
                            .last_step()
                            .map(|s| s.local_name())
                            .unwrap_or("complex");
                        return Ok(DfdlValue::String(alloc::string::ToString::to_string(
                            elem_name,
                        )));
                    }
                    Err(e) => return Err(e),
                }
            }
            // Non-path arguments (e.g., scalar expressions) fall through to standard `dfdlx:trace` handling.
        }
        // `fn:exists(path)` / `fn:empty(path)`: inspect infoset node existence without extracting value.
        (FnNamespace::Fn, "exists" | "empty") => {
            // Enforce strict 1-argument arity before inspecting the AST node.
            if args.len() != 1 {
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    &alloc::format!(
                        "Schema Definition Error: The fn:{} function requires 1 argument(s).",
                        name.local_name
                    ),
                ));
            }
            if let Some(first) = args.first() {
                // Unwrap transparent wrappers to expose any underlying `ExprAst::Path`.
                let target = unwrap_node_target(first, ctx)?;
                // Check whether the path matches any non-absent infoset element or pending OVC value.
                // Note: non-path arguments fall through to standard `fn:exists`/`fn:empty` below.
                if let ExprAst::Path(path) = target {
                    // Check node presence in infoset, builder, or OVC map without reading its value.
                    let exists = path_node_exists(path, ctx)?;
                    return Ok(DfdlValue::Boolean(if name.local_name == "exists" {
                        exists
                    } else {
                        !exists
                    }));
                }
            }
            // Scalar arguments fall through to standard XPath `exists`/`empty` sequence handling.
        }
        // `fn:count(path)`: count non-absent matching elements, falling back to OVC map matches.
        (FnNamespace::Fn, "count") => {
            // Enforce strict 1-argument arity per XPath 2.0 `fn:count($arg)`.
            if args.len() != 1 {
                return Err(DFDLError::sde(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: The fn:count function requires 1 argument(s).",
                ));
            }
            // Keep borrowed element slice alive across `present_count` calculation.
            let evaled_branch;
            if let Some(first) = args.first() {
                // Unwrap transparent wrappers (`dfdlx:trace`, `if/then/else`) to reach the path AST.
                let target = unwrap_node_target(first, ctx)?;
                if let ExprAst::Path(path) = target {
                    // Zero-allocation fast path for simple `local` / `./local` / `../local` counts
                    // against a materialized `InfosetDocument`.
                    if ctx.builder.is_none() {
                        if let Some(doc) = ctx.doc {
                            if let Some(n) =
                                dfdl_core::infoset::tree::query::count_simple_relative_siblings(
                                    doc,
                                    ctx.current_path,
                                    path,
                                    ctx.unqualified_path_step_policy,
                                    ctx.in_scope_namespaces,
                                )
                            {
                                if n > 0 || ctx.ovc_values.is_none() {
                                    return Ok(DfdlValue::Long(n as i64));
                                }
                            }
                        }
                    }
                    // Without an active infoset, builder, or OVC map, fall through to scalar count.
                    if ctx.doc.is_some() || ctx.builder.is_some() || ctx.ovc_values.is_some() {
                        // Preserve schema-definition and retryable errors; fall back to syntactic
                        // normalization so relative paths still work without full schema/infoset metadata.
                        let norm = match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                            Ok(n) => n,
                            Err(e)
                                if e.kind == DFDLErrorKind::SchemaDefinition
                                    || e.is_suspension_retryable() =>
                            {
                                return Err(e);
                            }
                            Err(_) => path.normalized_against(ctx.current_path),
                        };
                        // Exclude `ElementState::Absent` slots (optional/unpopulated placeholders).
                        evaled_branch = ctx.find_elements_sequence(&norm)?;
                        let mut present_count = evaled_branch
                            .iter()
                            .filter(|e| !matches!(e.state, ElementState::Absent))
                            .count();
                        // During unparsing, OVC elements may reside in `ovc_values` before materialization.
                        if present_count == 0 {
                            if let Some(m) = ctx.ovc_values {
                                present_count = navigation::count_ovc_matches(m, &norm, ctx);
                            }
                        }
                        // Return count as `xs:long` (matching DFDL/XPath integer return convention).
                        return Ok(DfdlValue::Long(present_count as i64));
                    }
                }
            }
            // Non-path or context-free arguments fall through to standard `fn:count` evaluation.
        }
        // `fn:not(arg)`: negate XPath 2.0 Effective Boolean Value (supports node sequences).
        // Wrong-arity calls fall through to standard arity diagnostics.
        (FnNamespace::Fn, "not") if args.len() == 1 => {
            if let Some(first) = args.first() {
                // Delegate directly to `eval_expr_ebv` allowing node sequences per DFDL-23-093R2.
                return Ok(DfdlValue::Boolean(!eval_expr_ebv(first, ctx, true)?));
            }
        }
        // `fn:boolean(arg)`: compute XPath 2.0 Effective Boolean Value (supports node sequences).
        // Wrong-arity calls fall through to standard arity diagnostics.
        (FnNamespace::Fn, "boolean") if args.len() == 1 => {
            if let Some(first) = args.first() {
                // Delegate directly to `eval_expr_ebv` for XPath 2.0 §2.4.3 node-sequence semantics.
                return Ok(DfdlValue::Boolean(eval_expr_ebv(first, ctx, true)?));
            }
        }
        // `fn:exactly-one(path)`: assert cardinality == 1 and extract the node's simple value.
        (FnNamespace::Fn, "exactly-one") => {
            // Enforce strict 1-argument arity per XPath 2.0 `fn:exactly-one($arg)`.
            if args.len() != 1 {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: The function fn:exactly-one requires 1 argument",
                ));
            }
            if let Some(first) = args.first() {
                // Unwrap transparent wrappers to expose any underlying `ExprAst::Path`.
                let target = unwrap_node_target(first, ctx)?;
                if let ExprAst::Path(path) = target {
                    // Only inspect node sequences when an infoset or builder is active.
                    if ctx.doc.is_some() || ctx.builder.is_some() {
                        // Normalize path; keep SchemaDefinition and retryable suspension errors intact.
                        let norm = match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                            Ok(n) => n,
                            Err(e)
                                if e.kind == DFDLErrorKind::SchemaDefinition
                                    || e.is_suspension_retryable() =>
                            {
                                return Err(e);
                            }
                            Err(_) => path.normalized_against(ctx.current_path),
                        };
                        // Filter out `Absent` placeholders before verifying singleton cardinality.
                        let matches: Vec<&InfosetElement> = ctx
                            .find_elements_sequence(&norm)?
                            .into_iter()
                            .filter(|e| !matches!(e.state, ElementState::Absent))
                            .collect();
                        // Require strictly one non-absent element per XPath `fn:exactly-one` (FORG0005).
                        if matches.len() != 1 {
                            let msg = alloc::format!(
                                "Schema Definition Error: fn:exactly-one sequence does not contain exactly one item (found {})",
                                matches.len()
                            );
                            return Err(DFDLError::sde(
                                dfdl_types::SdeKind::ExpressionSyntax,
                                &msg,
                            ));
                        }
                        if let Some(&elem) = matches.first() {
                            // Populated simple element: return its typed scalar value directly.
                            if let ElementState::Value(ref v) = elem.state {
                                return Ok(v.clone());
                            }
                            // Empty simple elements return empty bytes/string when typed as hexBinary or string.
                            if matches!(elem.state, ElementState::Empty) && elem.children.is_empty()
                            {
                                match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                                    Some(t) => match t.kind {
                                        dfdl_sir::semantic::SemanticTermKind::SimpleElement {
                                            simple_type,
                                            ..
                                        } => match simple_type {
                                            // Empty `xs:hexBinary` has value `[]`.
                                            dfdl_infoset::DfdlSimpleType::HexBinary => {
                                                return Ok(DfdlValue::HexBinary(alloc::vec![]));
                                            }
                                            // Empty `xs:string` has value `""`.
                                            dfdl_infoset::DfdlSimpleType::String => {
                                                return Ok(DfdlValue::String(String::new()));
                                            }
                                            // Numeric, boolean, and calendar simple types have no empty value.
                                            _ => {
                                                let elem_name = norm
                                                    .last_step()
                                                    .map(|s| s.raw_target())
                                                    .unwrap_or("");
                                                let msg = alloc::format!(
                                                    "Expression Evaluation Error: Empty non-string element '{}' has no value",
                                                    elem_name
                                                );
                                                return Err(DFDLError::expr(
                                                    dfdl_types::ExprKind::NodeHasNoValue,
                                                    &msg,
                                                ));
                                            }
                                        },
                                        // Empty complex elements fall through to the NotSimpleValue error below.
                                        dfdl_sir::semantic::SemanticTermKind::ComplexElement {
                                            ..
                                        } => {}
                                        // Non-element terms without simple type default to empty string.
                                        _ => return Ok(DfdlValue::String(String::new())),
                                    },
                                    // Without schema metadata, treat empty leaf as empty string.
                                    None => return Ok(DfdlValue::String(String::new())),
                                }
                            }
                            // Nilled simple element carries no atomic value (not a complex-element error).
                            if matches!(elem.state, ElementState::Nil) && elem.children.is_empty() {
                                let elem_name =
                                    norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                                let msg = alloc::format!(
                                    "Expression Evaluation Error: Nilled element '{}' has no value",
                                    elem_name
                                );
                                return Err(DFDLError::expr(
                                    dfdl_types::ExprKind::NodeHasNoValue,
                                    &msg,
                                )
                                .with_code(dfdl_types::error::DFDLErrorCode::NodeHasNoValue));
                            }
                            // Complex elements (or empty complex terms) cannot yield a simple atomic value.
                            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                            let msg = alloc::format!(
                                "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                                elem_name
                            );
                            return Err(DFDLError::expr(
                                dfdl_types::ExprKind::NotSimpleValue,
                                &msg,
                            )
                            .with_code(dfdl_types::error::DFDLErrorCode::NotSimpleValue));
                        }
                    }
                }
            }
            // Non-path or context-free arguments fall through to standard `fn:exactly-one` handling.
        }
        // Zero-arg `fn:string()` and `fn:string-length()` implicitly operate on context item `.`.
        (FnNamespace::Fn, "string" | "string-length") if args.is_empty() => {
            // Resolve `.` through `eval_expr` so empty/complex/OVC rules apply uniformly.
            let self_val = eval_expr(&ExprAst::Path(InfosetPath::parse(".")), ctx)?;
            return eval_fn_call_with_resolved(
                name,
                ns,
                resolved_uri,
                active_registry,
                &[self_val],
                ctx,
            );
        }
        // `fn:local-name([node])`: returns local name of the target or current element.
        (FnNamespace::Fn, "local-name") => {
            // Reject > 1 argument per XPath 2.0 `fn:local-name($arg?)`.
            if args.len() > 1 {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: fn:local-name accepts at most 1 argument",
                ));
            }
            // Resolve optional path argument or default to `ctx.current_path` when 0-arg.
            // Returns `(is_self_only, normalized_path)` or `None` if argument is not a path.
            let target_path = match args.first() {
                Some(first) => {
                    let target = unwrap_node_target(first, ctx)?;
                    if let ExprAst::Path(path) = target {
                        Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
                    } else {
                        // Non-path argument falls through to standard XPath argument error handling.
                        None
                    }
                }
                None => Some((true, ctx.current_path.clone())),
            };
            if let Some((is_self_only, norm)) = target_path {
                // Identify whether the path targets the current evaluation node so `find_element_with_policy_checked`
                // permits inspecting an element still open on the active builder.
                let is_self_ref = args.is_empty()
                    || is_self_only
                    || norm == *ctx.current_path
                    || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
                // Enforce `UnqualifiedPathStepPolicy` while locating the target element.
                let elem_opt =
                    ctx.find_element_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
                let local = if let Some(elem) = elem_opt {
                    // Materialized element: return its actual XML local name.
                    elem.name.local_name.clone()
                } else {
                    // For self-references or pending OVC nodes not yet in the infoset, derive local
                    // name from the schema term or final path step; non-existent nodes return "".
                    let in_ovc = ctx
                        .ovc_values
                        .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
                    if is_self_ref || in_ovc {
                        ctx.schema
                            .and_then(|s| s.find_term_by_path(&norm))
                            .map(|t| t.name.local_name.clone())
                            .or_else(|| {
                                norm.last_step()
                                    .map(|s| alloc::string::ToString::to_string(s.local_name()))
                            })
                            .unwrap_or_default()
                    } else {
                        // Per XPath 2.0 `fn:local-name(())`, an empty sequence yields `""`.
                        String::new()
                    }
                };
                return Ok(DfdlValue::String(local));
            }
        }
        // `fn:nilled(node)`: reports whether the target node is nilled (XPath 2.0 F&O §2.5 requires 1 arg).
        (FnNamespace::Fn, "nilled") => {
            // XPath 2.0 F&O §2.5 requires exactly 1 argument (`fn:nilled($arg as node()?)`).
            if args.len() != 1 {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: fn:nilled requires exactly 1 argument",
                ));
            }
            // Unwrap transparent wrappers (`dfdlx:trace`, `if/then/else`) before checking path shape.
            let target_path = if let Some(first) = args.first() {
                let target = unwrap_node_target(first, ctx)?;
                if let ExprAst::Path(path) = target {
                    // Normalize against `current_path` while preserving self-only status.
                    Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
                } else {
                    // Non-path arguments fall through to standard arity/type validation.
                    None
                }
            } else {
                None
            };
            if let Some((is_self_only, norm)) = target_path {
                // Allow self-reference lookup even when the current node is still open on the builder.
                let is_self_ref = is_self_only
                    || norm == *ctx.current_path
                    || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
                // Enforce `UnqualifiedPathStepPolicy` while locating the target element.
                let elem_opt =
                    ctx.find_element_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
                if let Some(elem) = elem_opt {
                    // Check both runtime `ElementState::Nil` and explicit `xsi:nil="true"` metadata.
                    let is_nilled =
                        elem.state == ElementState::Nil || elem.nil_attribute == Some(true);
                    return Ok(DfdlValue::Boolean(is_nilled));
                }
                // Precomputed OVC scalar values are non-nil by definition.
                let in_ovc = ctx
                    .ovc_values
                    .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
                if in_ovc {
                    return Ok(DfdlValue::Boolean(false));
                }
                // Missing node: mark retryable so unparsing can suspend if target appears later.
                let step_name = norm
                    .last_step()
                    .map(|s| s.local_name())
                    .unwrap_or("element");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Element '{}' does not exist",
                    step_name
                );
                return Err(DFDLError::expr(dfdl_types::ExprKind::MissingNode, &msg)
                    .with_code(dfdl_types::error::DFDLErrorCode::MissingNode)
                    .into_suspension_retryable());
            }
        }
        // `fn:namespace-uri([node])`: returns the namespace URI of the target or current node.
        (FnNamespace::Fn, "namespace-uri") => {
            // Reject > 1 argument per XPath 2.0 `fn:namespace-uri($arg?)`.
            if args.len() > 1 {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: fn:namespace-uri accepts at most 1 argument",
                ));
            }
            // Unlike `local-name`/`nilled`, a non-path explicit argument is a schema definition error.
            let target_path = match args.first() {
                Some(first) => {
                    // Unwrap transparent wrappers (`dfdlx:trace`, `if/then/else`) before checking path shape.
                    let target = unwrap_node_target(first, ctx)?;
                    if let ExprAst::Path(path) = target {
                        // Normalize against `current_path` while preserving self-only status.
                        Some((path.is_self_only(), normalize_fn_path(path, ctx)?))
                    } else {
                        return Err(DFDLError::sde_static(
                            dfdl_types::SdeKind::ExpressionSyntax,
                            "Schema Definition Error: fn:namespace-uri argument is not an element",
                        ));
                    }
                }
                None => Some((true, ctx.current_path.clone())),
            };
            if let Some((is_self_only, norm)) = target_path {
                // Allow self-reference resolution when inspecting the current element.
                let is_self_ref = args.is_empty()
                    || is_self_only
                    || norm == *ctx.current_path
                    || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
                // Enforce `UnqualifiedPathStepPolicy` while locating the target element.
                let elem_opt =
                    ctx.find_element_with_policy_checked(&norm, ctx.occurs_index, is_self_ref)?;
                let ns_uri = if let Some(elem) = elem_opt {
                    // Materialized element: return its namespace URI or `""` for no-namespace nodes.
                    elem.name
                        .namespace
                        .as_ref()
                        .map(|ns| alloc::string::ToString::to_string(ns.as_str()))
                        .unwrap_or_default()
                } else {
                    // For self-references or pending OVC targets, resolve namespace via schema term
                    // first, then Clark URI or prefix lookup in `ctx.in_scope_namespaces`.
                    let in_ovc = ctx
                        .ovc_values
                        .is_some_and(|m| navigation::lookup_ovc_map(m, &norm, ctx).is_some());
                    if is_self_ref || in_ovc {
                        ctx.schema
                            .and_then(|s| s.find_term_by_path(&norm))
                            .and_then(|t| t.name.namespace.as_ref())
                            .map(|ns| alloc::string::ToString::to_string(ns.as_str()))
                            .or_else(|| {
                                // Fall back to the syntactic step target (Clark `{uri}` or `prefix:local`).
                                norm.last_step().and_then(|step| match &step.target {
                                    dfdl_core::expr::path::StepTarget::Clark { uri, .. } => {
                                        Some(uri.clone())
                                    }
                                    dfdl_core::expr::path::StepTarget::QName(q) => q
                                        .namespace
                                        .as_ref()
                                        .map(|ns| alloc::string::ToString::to_string(ns.as_str())),
                                    // Scan in reverse so inner `xmlns:prefix` bindings shadow outer ones.
                                    dfdl_core::expr::path::StepTarget::Prefixed {
                                        prefix, ..
                                    } => ctx
                                        .in_scope_namespaces
                                        .iter()
                                        .rev()
                                        .find(|(p, _)| p == prefix)
                                        .map(|(_, u)| u.clone()),
                                    _ => None,
                                })
                            })
                            .unwrap_or_default()
                    } else {
                        // Per XPath 2.0 `fn:namespace-uri(())`, an empty sequence yields `""`.
                        String::new()
                    }
                };
                return Ok(DfdlValue::String(ns_uri));
            }
        }
        // `dfdl:valueLength` / `dfdl:contentLength`: delegate to dedicated length calculator.
        // Returns `Ok(None)` when the target is not a path so standard dispatch can report errors.
        (FnNamespace::Dfdl, "valueLength" | "contentLength") => {
            // Measure bits/bytes/chars using `value_length` helper; `None` delegates non-path errors.
            if let Some(val) =
                value_length::eval_value_or_content_length(name.local_name.as_str(), args, ctx)?
            {
                return Ok(val);
            }
        }
        // `dfdl:checkConstraints([path])`: validate schema facets/fixed value on target or `.`.
        (FnNamespace::Dfdl, "checkConstraints") => {
            // Reject > 1 argument per DFDL 1.0 §18.5.3 `dfdl:checkConstraints($arg?)`.
            if args.len() > 1 {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::InvalidFacetRestriction,
                    "Schema Definition Error: dfdl:checkConstraints requires at most 1 argument",
                ));
            }
            // Extract path argument (if provided); scalar non-path arguments are rejected per DFDL §18.5.3.
            let (path_arg, selected_ast): (Option<&InfosetPath>, Option<&ExprAst>) = match args
                .first()
            {
                // 0-argument `dfdl:checkConstraints()` validates the current context node `.`.
                None => (None, None),
                Some(first) => {
                    // Peel `dfdlx:trace` and conditional wrappers to reach the node path AST.
                    let target = unwrap_node_target(first, ctx)?;
                    match target {
                        ExprAst::Path(path) => (Some(path), Some(target)),
                        _ => {
                            return Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                                    "Schema Definition Error: dfdl:checkConstraints argument must be a path expression",
                                ));
                        }
                    }
                }
            };
            // Normalize explicit path against `current_path`, or use `current_path` for 0-arg call.
            // Preserve SchemaDefinition and retryable suspension errors; fall back to syntactic
            // normalization if runtime infoset resolution reports a non-fatal lookup issue.
            let norm = if let Some(path) = path_arg {
                match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
                    Ok(n) => n,
                    Err(e)
                        if e.kind == DFDLErrorKind::SchemaDefinition
                            || e.is_suspension_retryable() =>
                    {
                        return Err(e);
                    }
                    Err(_) => path.normalized_against(ctx.current_path),
                }
            } else {
                ctx.current_path.clone()
            };
            // Reject complex elements statically per DFDL 1.0 §18.5.3.
            if let Some(sch) = ctx.schema {
                if let Some(term) = sch.find_term_by_path(&norm) {
                    if matches!(
                        term.kind,
                        dfdl_sir::semantic::SemanticTermKind::ComplexElement { .. }
                    ) {
                        return Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                                "Schema Definition Error: dfdl:checkConstraints cannot be applied to complex element",
                            ));
                    }
                }
            }
            // Per DFDL 1.0 §18.5.3, nilled elements always satisfy `dfdl:checkConstraints`.
            if let Some(elem) = ctx.find_element_with_context(&norm, ctx.occurs_index) {
                if matches!(elem.state, ElementState::Nil) {
                    return Ok(DfdlValue::Boolean(true));
                }
            }
            // Without an active infoset or builder, self-only constraint checks default to true.
            if let Some(path) = path_arg {
                if path.is_self_only() && ctx.doc.is_none() && ctx.builder.is_none() {
                    return Ok(DfdlValue::Boolean(true));
                }
            }
            // Extract the target's scalar value from the AST, infoset node, or OVC map.
            // Explicit path args evaluate through `eval_expr` to reuse standard path resolution;
            // missing optional nodes return `false` per DFDL 1.0 §18.5.3 Table 66 during parsing.
            let target_val = if let Some(arg_ast) = selected_ast {
                match eval_expr(arg_ast, ctx) {
                    Ok(v) => v,
                    Err(e)
                        if (ctx.is_parsing || (ctx.doc.is_some() && ctx.builder.is_none()))
                            && e.code == Some(dfdl_types::error::DFDLErrorCode::MissingNode) =>
                    {
                        return Ok(DfdlValue::Boolean(false));
                    }
                    Err(e) => return Err(e),
                }
            } else if let Some(val) = ctx
                .find_element_with_context(&norm, ctx.occurs_index)
                .and_then(|elem| match &elem.state {
                    ElementState::Value(v) => Some(v.clone()),
                    _ => None,
                })
                .or_else(|| {
                    // Fall back to precomputed `dfdl:outputValueCalc` values during unparsing.
                    ctx.ovc_values
                        .and_then(|m| navigation::lookup_ovc_map(m, &norm, ctx))
                        .cloned()
                })
            {
                val
            } else {
                // Self-reference has no materialized value yet; mark retryable for unparsing.
                let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                let msg = alloc::format!(
                        "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                        elem_name
                    );
                return Err(DFDLError::expr(dfdl_types::ExprKind::General, &msg)
                    .with_code(dfdl_types::error::DFDLErrorCode::NodeHasNoValue)
                    .into_suspension_retryable());
            };
            // Run schema facet / `fixed` checks when the term exists in `ctx.schema`.
            if let Some(sch) = ctx.schema {
                if let Some(term) = sch.find_term_by_path(&norm) {
                    // Validate min/max inclusive/exclusive, length, pattern, enumeration, and fixed.
                    return Ok(DfdlValue::Boolean(functions::check_term_constraints(
                        sch,
                        term,
                        &target_val,
                    )?));
                }
            }
            // No schema term found (e.g., schema-less test context): constraints pass vacuously.
            return Ok(DfdlValue::Boolean(true));
        }
        // Reject complex-element path arguments to `dfdl:checkRangeInclusive`/`Exclusive` with SDE.
        (FnNamespace::Dfdl, "checkRangeInclusive" | "checkRangeExclusive") => {
            if let Some(sch) = ctx.schema {
                for arg in args {
                    let target = unwrap_node_target(arg, ctx)?;
                    if let ExprAst::Path(path) = target {
                        if let Ok(norm) = normalize_fn_path(path, ctx) {
                            if sch.find_term_by_path(&norm).is_some_and(|t| {
                                matches!(
                                    t.kind,
                                    dfdl_sir::semantic::SemanticTermKind::ComplexElement { .. }
                                )
                            }) {
                                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
                                        &alloc::format!(
                                            "Schema Definition Error: dfdl:{} cannot be applied to complex element",
                                            name.local_name
                                        ),
                                    ));
                            }
                        }
                    }
                }
            }
        }
        // All other functions fall through to standard eager argument evaluation below.
        _ => {}
    }
    // Standard eager call path: evaluate all arguments at `ctx.depth + 1` and restore on exit.
    // Note: recursion limit (`MAX_EVAL_DEPTH`) is enforced on entry to each `eval_expr(arg, ctx)`.
    ctx.depth = ctx.depth.saturating_add(1);
    let mut evaled_args = Vec::new();
    for arg in args {
        // Evaluate each argument sequentially left-to-right at `ctx.depth + 1`.
        let v = match eval_expr(arg, ctx) {
            Ok(val) => val,
            Err(e) => {
                // Ensure `ctx.depth` is decremented before propagating an argument error.
                ctx.depth = ctx.depth.saturating_sub(1);
                return Err(e);
            }
        };
        evaled_args.push(v);
    }
    // Restore `ctx.depth` before entering built-in/UDF dispatch (which tracks its own work).
    ctx.depth = ctx.depth.saturating_sub(1);
    // Dispatch pre-evaluated arguments to built-in namespace evaluators or active UDFs.
    eval_fn_call_with_resolved(name, ns, resolved_uri, active_registry, &evaled_args, ctx)
}

/// Evaluates a raw DFDL property string against an optional `ExprContext` and `current_path`.
///
/// Used when a runtime property (such as a dynamic `dfdl:nilValue`, `dfdl:separator`, or test
/// fixture string) was not precompiled into a `CompiledExprEntry`. Parses `raw` via
/// `PropertySyntax::parse`:
/// - `Expression(expr_content)`: if `ctx` is `Some` and `depth < MAX_EVAL_DEPTH`, parses the
///   inner `{ ... }` text with `parse_expr`, derives a child context rooted at `current_path`,
///   evaluates it, and formats the resulting `DfdlValue` as a `String`. Returns `None` on missing
///   context, depth overflow, parse failure, or evaluation failure.
/// - `Literal(lit)`: returns `Some(String::from(lit))` with escaped `{{` unescaped.
/// - `UnterminatedExpression(_)`: returns `None`.
///
/// # Arguments
/// - `raw`: Raw property attribute or element text (possibly braced `{ ... }`).
/// - `ctx`: Optional evaluation context (`None` suppresses expression evaluation).
/// - `current_path`: Infoset path used to derive the nested evaluation context.
///
/// # Returns
/// `Some(String)` on successful literal extraction or expression evaluation, or `None` if an
/// expression cannot be evaluated or is malformed.
///
/// # Normative References
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Syntax)
/// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
/// Fallibly evaluates a raw DFDL property string or `{ ... }` expression under `ctx`.
///
/// Unlike the legacy infallible [`eval_prop_str_with_ctx`], this helper propagates
/// unterminated-brace errors, expression syntax errors, recursion depth overflows,
/// and runtime expression evaluation / suspension errors as `Err(DFDLError)` instead
/// of silently swallowing them into `None`.
///
/// # Arguments
/// - `raw`: Raw property attribute or element text (possibly braced `{ ... }`).
/// - `ctx`: Optional evaluation context (`None` returns `Ok(None)` for dynamic expressions).
/// - `current_path`: Infoset path used to derive the nested evaluation context.
///
/// # Returns
/// - `Ok(Some(String))` on literal extraction or successful expression evaluation.
/// - `Ok(None)` only when `raw` is a valid dynamic expression and `ctx` is `None`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` on unterminated `{`, syntax error, or
/// `MAX_EVAL_DEPTH` overflow, and propagates any `eval_expr` error or suspension.
///
/// # Normative References
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Syntax)
/// - [DFDL 1.0 §18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216) (Expression Delimiters)
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (DFDL Expressions in Properties)
#[doc(hidden)]
pub fn try_eval_prop_str_with_ctx(
    raw: &str,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> DFDLResult<Option<String>> {
    // Distinguish static literal properties from `{ ... }` runtime expressions.
    match dfdl_core::expr::PropertySyntax::parse(raw) {
        dfdl_core::expr::PropertySyntax::Expression(expr_content) => {
            let Some(c) = ctx else {
                return Ok(None);
            };
            // Reject cyclic or excessively nested dynamic property expressions explicitly.
            if c.depth >= MAX_EVAL_DEPTH {
                return Err(DFDLError::sde_static(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: Maximum expression evaluation depth exceeded",
                ));
            }
            // Parse and evaluate the expression, mapping non-fatal syntax failures to SDE.
            let ast = dfdl_core::expr::parse_expr(expr_content).map_err(|e| {
                if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() {
                    e
                } else {
                    DFDLError::sde(
                        dfdl_types::SdeKind::ExpressionSyntax,
                        &alloc::format!(
                            "Schema Definition Error: Invalid expression in property '{}': {}",
                            raw, e
                        ),
                    )
                }
            })?;
            // Derive a child context pointing at `current_path` with `depth + 1`.
            let mut sub_ctx = c.derive_for_path(current_path);
            let val = eval_expr(&ast, &mut sub_ctx)?;
            Ok(Some(alloc::format!("{}", val)))
        }
        // Static string literal property (with escaped `{{` unescaped by `PropertySyntax::parse`).
        dfdl_core::expr::PropertySyntax::Literal(lit) => Ok(Some(String::from(lit))),
        // Malformed unclosed `{ ...` property expression is a static SDE.
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
            Err(dfdl_core::expr::PropertySyntax::unterminated_error(unterminated))
        }
    }
}

/// Evaluates a raw DFDL property string or `{ ... }` expression under `ctx`, collapsing
/// errors into `None`.
///
/// Prefer [`try_eval_prop_str_with_ctx`] on all fallible runtime paths so SDEs and
/// suspensions are never silently swallowed.
#[doc(hidden)]
pub fn eval_prop_str_with_ctx(
    raw: &str,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<String> {
    try_eval_prop_str_with_ctx(raw, ctx, current_path)
        .ok()
        .flatten()
}

/// Resolves the enclosing schema `targetNamespace` URI from `tns` or the root term (`P1-48`).
///
/// Searches `in_scope_namespaces` from innermost to outermost for prefix `"tns"` with a non-empty
/// URI, falling back to `schema.root_term().name.namespace` when `"tns"` is absent or empty.
/// Note that empty `xmlns:tns=""` bindings are filtered out so XML namespace unbinding does not
/// masquerade as a valid target namespace URI.
///
/// # Arguments
/// - `in_scope_namespaces`: Lexical `(prefix, uri)` namespace bindings ordered outermost-to-innermost.
/// - `schema`: Optional compiled `SemanticSchema` whose root term may supply a target namespace.
///
/// # Returns
/// `Some(&str)` containing a non-empty target namespace URI if found, otherwise `None`.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
pub fn schema_target_namespace<'a>(
    in_scope_namespaces: &'a [(String, String)],
    schema: Option<&'a dfdl_sir::semantic::SemanticSchema>,
) -> Option<&'a str> {
    // Check innermost `xmlns:tns` declaration first, ignoring empty unbinding declarations.
    in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p == "tns")
        .map(|(_, uri)| uri.as_str())
        .filter(|uri| !uri.is_empty())
        // Fall back to the schema root element's namespace when `tns` is not lexically bound.
        .or_else(|| {
            schema
                .and_then(|s| s.root_term())
                .and_then(|r| r.name.namespace.as_deref())
                .filter(|uri| !uri.is_empty())
        })
}

pub use dfdl_core::expr::fn_signatures::resolve_var_qname_in_scope;
pub use dfdl_core::expr::{ast, parser, variables};

/// Evaluates a DFDL property string or returns the unescaped literal verbatim.
pub fn eval_property_or_literal(text: &str, ctx: &mut ExprContext) -> alloc::string::String {
    use dfdl_core::expr::{parse_expr, PropertySyntax};
    match PropertySyntax::parse(text) {
        PropertySyntax::Expression(body) => parse_expr(body)
            .ok()
            .and_then(|ast| eval_expr(&ast, ctx).ok())
            .map(|val| alloc::format!("{val}"))
            .unwrap_or_else(|| text.into()),
        PropertySyntax::Literal(lit) => lit.into(),
        PropertySyntax::UnterminatedExpression(_) => text.into(),
    }
}

/// Lazily evaluates a variable's retained `default_expr` when its active instance frame is
/// `Undefined` (e.g., invalidated after `set_external_variable` or inside an un-defaulted
/// `dfdl:newVariableInstance`), delegating direction enforcement, cycle detection, caching,
/// `VariableState::Read` transition, and undo logging to [`VariableMap`] (`AUD-C02`).
fn lookup_vmap_slot(
    vmap: &dfdl_core::expr::variables::VariableMap,
    slot: usize,
    ctx: &mut ExprContext,
) -> DFDLResult<DfdlValue> {
    if let Some((ast, ns)) = vmap.begin_lazy_default_eval(slot, ctx.is_parsing)? {
        let mut sub_ctx = ctx.derive_for_path(ctx.current_path);
        if !ns.is_empty() {
            sub_ctx.in_scope_namespaces = ns;
        }
        let val = match eval_expr(ast, &mut sub_ctx) {
            Ok(v) => v,
            Err(e) => {
                vmap.abort_lazy_default_eval(slot);
                return Err(e);
            }
        };
        return vmap.commit_lazy_default_read(slot, val);
    }
    vmap.get_variable_validated_at(slot, ctx.is_parsing)
}

/// Resolves and reads a DFDL variable reference (`$var` or `$prefix:var`) from `ctx`.
///
/// Lookup precedence:
/// 1. Resolve `name` against `ctx.in_scope_namespaces` via `resolve_var_qname_in_scope`.
/// 2. For unprefixed/no-namespace references, check the flat `ctx.variables` override slice first.
/// 3. Query `ctx.variable_map` by `resolved_qname` via `lookup_vmap_slot`; any error other than
///    `UndefinedVariable` (such as read-before-write or circular dependency) is returned immediately.
/// 4. If no explicit/default namespace was matched (`!has_explicit_ns_or_default`), try fallback
///    lookup in `variable_map` via non-DFDL local name (for prefixed context-free calls),
///    `schema_target_namespace`, or bare local lookup when no namespaces/schema/path are active —
///    using the exact same `lookup_vmap_slot` lifecycle path (`AUD-C02`).
/// 5. Check DFDL 1.0 §7.4 pre-defined standard variables (`dfdl:encoding`, `dfdl:byteOrder`,
///    `dfdl:binaryFloatRep`, `dfdl:outputNewLine`) returning their default values when not
///    overridden in `variable_map`.
/// 6. Otherwise fail with `DFDLErrorKind::SchemaDefinition` for the undefined variable.
///
/// # Arguments
/// - `name`: Variable `QName` from `ExprAst::Variable`.
/// - `ctx`: Evaluation context supplying `variables`, `variable_map`, `in_scope_namespaces`,
///   `schema`, and `is_parsing`.
///
/// # Returns
/// The variable's validated `DfdlValue`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` for unbound prefixes or undefined variables, or
/// propagates variable-state/cycle errors from `VariableMap`.
///
/// # Normative References
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Pre-defined and User Variables)
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (Variable References)
fn lookup_variable(name: &QName, ctx: &mut ExprContext) -> DFDLResult<DfdlValue> {
    // Resolve lexical prefixes / default namespace into a canonical QName first so unbound
    // prefixes fail immediately with `SchemaDefinition` before checking variable maps.
    let (resolved_qname, has_explicit_ns_or_default) =
        resolve_var_qname_in_scope(name, ctx.in_scope_namespaces)?;

    // Flat test/override variables match unprefixed, namespace-less variable names first.
    // Prefixed or namespaced references bypass `ctx.variables` to respect XML namespace scoping.
    if name.prefix.is_none() && name.namespace.is_none() {
        for (var_name, val) in ctx.variables {
            if *var_name == name.local_name {
                return Ok(val.clone());
            }
        }
    }
    // Consult the schema's `VariableMap` if one is attached to the evaluation context.
    if let Some(vmap) = ctx.variable_map {
        // Primary QName lookup through the unified slot lifecycle path (`AUD-C02`).
        if let Some(slot) = vmap.find_var_index_by_qname(&resolved_qname) {
            return lookup_vmap_slot(vmap, slot, ctx);
        }
        // Fallback lookups only apply when no explicit namespace or default namespace was resolved.
        if !has_explicit_ns_or_default {
            let fallback_slot = if name.prefix.is_some() {
                // Context-free prefixed lookup (only reached when `in_scope_namespaces` was empty).
                vmap.find_var_index_by_non_dfdl_local(&name.local_name)
            } else if let Some(tns) = schema_target_namespace(ctx.in_scope_namespaces, ctx.schema) {
                // Unprefixed schema variable: qualify against the enclosing schema `targetNamespace`.
                let tns_qn = QName::with_namespace(tns, name.local_name.as_str(), None);
                vmap.find_var_index_by_qname(&tns_qn)
            } else if ctx.in_scope_namespaces.is_empty()
                && ctx.schema.is_none()
                && ctx.current_path.steps().is_empty()
            {
                // Standalone test context with no schema/namespaces/path: allow bare local lookup.
                vmap.find_var_index_by_non_dfdl_local(&name.local_name)
            } else {
                // Schema or path context without `tns`: do not match across unrelated namespaces.
                None
            };
            if let Some(slot) = fallback_slot {
                return lookup_vmap_slot(vmap, slot, ctx);
            }
        }
    }
    // Built-in DFDL 1.0 §7.4 standard variables when not overridden in `VariableMap`.
    // Context-free callers without `in_scope_namespaces` also recognize `dfdl:*` prefixes.
    // Note: if an explicit binding exists in `VariableMap`, it already took precedence above.
    let is_dfdl_var = resolved_qname.namespace.as_deref() == Some(DFDL_NS)
        || (ctx.in_scope_namespaces.is_empty() && name.prefix.as_deref() == Some("dfdl"));
    if is_dfdl_var {
        // DFDL 1.0 §7.4 Pre-defined standard variables and their specification defaults:
        // - `dfdl:encoding` -> `"UTF-8"`
        // - `dfdl:byteOrder` -> `"bigEndian"`
        // - `dfdl:binaryFloatRep` -> `"ieee"`
        // - `dfdl:outputNewLine` -> `"%LF;"`
        match name.local_name.as_str() {
            "encoding" => return Ok(DfdlValue::String(String::from("UTF-8"))),
            "byteOrder" => return Ok(DfdlValue::String(String::from("bigEndian"))),
            "binaryFloatRep" => return Ok(DfdlValue::String(String::from("ieee"))),
            "outputNewLine" => return Ok(DfdlValue::String(String::from("%LF;"))),
            _ => {}
        }
    }
    // No matching variable binding or standard DFDL variable found; report SDE.
    // Include the local name in the diagnostic to aid schema debugging.
    let msg = format!("Undefined expression variable: '${}'", name.local_name);
    Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg))
}
