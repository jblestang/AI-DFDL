//! XPath path resolution, infoset navigation, OVC lookup, and value-length estimation.
//!
//! # Architecture Role
//!
//! This module sits inside `expr::eval` and provides the core runtime bridge between
//! compiled DFDL path expressions (`InfosetPath` / `PathStep`), the Semantic Intermediate
//! Representation (`SemanticSchema` / `SemanticTerm`), and the infoset tree or active
//! unparser state (`InfosetDocument`, `InfosetBuilder`, `ovc_values`).
//!
//! Specifically, it implements:
//! 1. **Path normalization & axis validation** (`normalize_infoset_path`,
//!    `normalize_plain_infoset_path`): resolves `.` (`self::`) and `..` (`parent::`) steps,
//!    enforces array-only indexing (`[i]` / predicate expressions), rejects unsupported
//!    `attribute::` (`@`) axes, and detects past-root navigation.
//! 2. **Infoset & OVC path resolution** (`resolve_path`, `path_node_exists`,
//!    `eval_ovc_for_path`, `lookup_path_map`, `count_ovc_matches`): resolves path
//!    expressions to `DfdlValue` during both parsing and unparsing, consulting precomputed
//!    or on-demand `dfdl:outputValueCalc` entries, enforcing namespace step policies
//!    (`UnqualifiedPathStepPolicy`), and raising retryable suspension errors when
//!    forward-referenced or self-referencing nodes do not yet have a value.
//! 3. **Element value-length measurement** (`calc_elem_value_length_bits`,
//!    `apply_escape_scheme_for_elem`, `resolve_semantic_term_encoding`): estimates the
//!    encoded bit/byte width of parsed or synthesized infoset elements across text,
//!    escape-scheme, nil, binary, calendar, and complex representations for
//!    `dfdl:valueLength` and unparser suspension checks.
//!
//! # Key Invariants
//!
//! - **Depth-bounded recursion**: Dynamic property and OVC evaluations check
//!   `ctx.depth < MAX_EVAL_DEPTH` before descending into sub-evaluations so cyclic
//!   schemas fail cleanly instead of overflowing the call stack.
//! - **Canonical Clark-key OVC alignment**: OVC map keys are formatted via
//!   `format_ovc_lookup_key` using `ctx.in_scope_namespaces` and
//!   `ctx.unqualified_path_step_policy` so keys produced during path evaluation match
//!   those inserted by `UnparserEngine`.
//! - **Suspension retryability**: Missing nodes, unpopulated values (`NoValue` /
//!   `Absent`), and `truncateSpecifiedLengthString="yes"` circular dependencies return
//!   retryable `DFDLError` instances (`into_suspension_retryable()`) so the unparser
//!   scheduler can suspend and replay once dependencies resolve.
//!
//! # Units & Indexing Conventions
//!
//! - **Array indexing**: XPath and DFDL path predicates are strictly **1-based**
//!   (`[1..N]`). Zero or negative evaluated predicates are normalized to non-matching
//!   string predicates (`"0"`, `"-1"`) so lookups fail cleanly without panicking.
//! - **Value lengths**: `calc_elem_value_length_bits` returns **bits** (converting
//!   bytes by `* 8` and characters via `EncodingKind::char_bits()` or encoded byte width);
//!   the test helper `calc_elem_value_length` divides by `8` to yield whole bytes.
//! - **Namespace scoping**: `in_scope_namespaces` slices are ordered outermost to
//!   innermost; lookups reverse-scan (`.rev()`) so inner `xmlns` declarations shadow outer ones.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and delimiters)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Escape schemes)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated values / `outputValueCalc`)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path expressions and axes)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (Length and occurrence functions)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular references and evaluation order)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Location paths and predicates)

mod encoding_escape;
mod ovc;
mod value_length;

use alloc::format;
use alloc::string::String;
use dfdl_core::expr::path::normalize_axis_step;
#[cfg(test)]
pub(crate) use dfdl_core::expr::path::resolve_step_ns;
use dfdl_core::expr::path::InfosetPath;
use dfdl_infoset::state::ElementState;
use dfdl_infoset::tree::InfosetDocument;
use dfdl_infoset::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use crate::context::ExprContext;
use crate::eval_expr;
use ovc::*;

pub use encoding_escape::{apply_escape_scheme_for_elem, eval_escape_char_property};
pub(crate) use encoding_escape::{encoded_text_byte_len, resolve_semantic_term_encoding};
pub(crate) use ovc::{
    check_truncate_length_circularity, is_ancestor_path, lookup_path_map, paths_refer_to_same_node,
};
pub use ovc::{count_ovc_matches, eval_ovc_for_path, lookup_ovc_map, strip_path_namespaces};
pub use value_length::{calc_elem_value_length, calc_elem_value_length_bits};

/// Normalizes an `InfosetPath` against `ctx.current_path`, validating axes, array
/// indexing, and dynamic index predicates.
///
/// For each `PathStep` in `path`:
/// 1. `self::` / `parent::` steps delegate to `normalize_axis_step`.
/// 2. Predicated steps reject unsupported `attribute::` (`@`) axes, reject indexing on
///    `.` / `..`, and consult `ctx.schema` to confirm the target element can be an array
///    (either `maxOccurs` unbounded / greater than 1, or a non-scalar particle with
///    `occursCountKind` in `parsed` / `expression` / `stopValue`).
/// 3. Pre-indexed steps (`index_predicate = Some(idx)`) normalize cleanly without
///    re-parsing.
/// 4. Expression predicates (`[expr]`) are evaluated under `ctx.derive_for_path(ctx.current_path)`
///    (guarded by `MAX_EVAL_DEPTH`): positive integers become 1-based `index_predicate`s,
///    zero/negative integers are preserved as normalized `predicate_expr` strings so
///    downstream lookup treats them as non-matching occurrences, and non-integral or
///    fractional/overflowing results raise `SchemaDefinition` errors.
///
/// # Pipeline Overview
///
/// ```text
/// step is self:: / parent:: ──► normalize_axis_step (validates name/NS, pops on `..`)
/// step has `[...]`          ──► check no `@`/`attribute::`, check not `.`/`..`, check schema array
///   ├── index_predicate     ──► keep 1-based `usize` index
///   └── predicate_expr      ──► eval_expr under `ctx.current_path`
///                                 ├── int > 0   ──► index_predicate = Some(idx)
///                                 ├── int <= 0  ──► predicate_expr = Some("0" | "-k")
///                                 └── non-int   ──► SchemaDefinition error
/// plain step                ──► push unchanged
/// ```
///
/// # Edge Cases
///
/// - Predicates evaluating to `0` or negative integers do not error during normalization;
///   they are stored as `predicate_expr = Some(int_norm)` so downstream infoset lookup
///   yields an out-of-bounds miss (`MissingNode` / `exists == false`) per XPath 2.0.
/// - `xs:decimal` predicate results are accepted only if every fractional digit is `'0'`
///   and the normalized integer fits in `i64` / `usize`.
///
/// # Arguments
///
/// - `path`: Raw parsed `InfosetPath` (relative or absolute).
/// - `ctx`: Active `ExprContext` supplying `current_path`, `schema`, namespaces, and `depth`.
/// - `_doc`: Unused optional `InfosetDocument` retained for call-site symmetry.
///
/// # Returns
///
/// Normalized `InfosetPath` with axis steps resolved and dynamic predicates evaluated.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: Unsupported `attribute::` axis, indexing non-array
///   elements, past-root navigation, or non-integer/out-of-range predicate results.
/// - `DFDLErrorKind::ExpressionError`: `MAX_EVAL_DEPTH` exceeded or predicate evaluation failure.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind` and arrays)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path steps and predicates)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Positional predicates)
pub(crate) fn normalize_infoset_path(
    path: &InfosetPath,
    ctx: &ExprContext,
    _doc: Option<&InfosetDocument>,
) -> DFDLResult<InfosetPath> {
    // Absolute paths begin from root `/`; relative paths begin from `ctx.current_path`.
    let mut norm = if path.is_absolute() {
        InfosetPath::root()
    } else {
        ctx.current_path.clone()
    };

    for step in path.steps() {
        if step.is_self() || step.is_parent() {
            // Resolve `.` / `..` / `self::` / `parent::` steps and validate names/bounds.
            normalize_axis_step(
                path,
                step,
                &mut norm,
                ctx.in_scope_namespaces,
                ctx.unqualified_path_step_policy,
            )?;
            continue;
        } else {
            let clean_head = step.local_name();
            let pred_opt = step.predicate_expr.as_deref();
            if step.index_predicate.is_some() || pred_opt.is_some() {
                // Validate predicate eligibility before evaluating: no `@`/`attribute::` axis,
                // no indexing on `.` / `..`, and target must permit array occurrences.
                let pred_display = if let Some(pred_str) = pred_opt {
                    // Prefer AST inspection when precompiled; fall back to substring scan.
                    // AST inspection avoids false positives when `@` or `attribute::` appears
                    // inside a string literal rather than as a path step axis.
                    let has_attr_axis = if let Some(pred_ast) = step.predicate_ast.as_deref() {
                        ast_has_attribute_axis(pred_ast)
                    } else {
                        pred_str.contains('@') || pred_str.contains("attribute::")
                    };
                    if has_attr_axis {
                        return Err(DFDLError::sde_static(
                            dfdl_types::SdeKind::ExpressionSyntax,
                            "Schema Definition Error: The 'attribute' axis is an unsupported axis",
                        ));
                    }
                    alloc::string::ToString::to_string(pred_str)
                } else {
                    alloc::format!("{}", step.index_predicate.unwrap_or(0))
                };
                // Axis steps `.` and `..` can never be indexed even when schema is absent.
                if clean_head == "." || clean_head == ".." {
                    let msg = alloc::format!(
                        "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}'",
                        step.to_segment_string()
                    );
                    return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
                }
                // Consult the schema to reject array indexing on strictly scalar (`1..1`) elements.
                if let Some(schema) = ctx.schema {
                    let mut candidate_path = norm.clone();
                    let _ = candidate_path.try_push(clean_head);
                    // Try full candidate path first, falling back to global/local element name.
                    let term_opt = schema.find_term_by_path(&candidate_path).or_else(|| {
                        schema
                            .find_term_by_name(clean_head)
                            .and_then(|id| schema.semantic_term(id))
                    });
                    if let Some(term) = term_opt {
                        if let Some(occ) = term.occurrence() {
                            let is_scalar = occ.min_occurs == 1 && occ.max_occurs == Some(1);
                            // DFDL §16.1.4: When dfdl:occursCountKind is 'parsed'/'expression'/'stopValue'
                            // on non-scalar particles (minOccurs=0 or maxOccurs>1), indexing is permitted.
                            // Strictly `1..1` elements (`is_scalar`) are never indexable as arrays.
                            let is_array = occ.max_occurs.is_none()
                                || occ.max_occurs > Some(1)
                                || (!is_scalar
                                    && matches!(
                                        occ.occurs_count_kind,
                                        dfdl_sir::types::OccursCountKind::Parsed
                                            | dfdl_sir::types::OccursCountKind::Expression
                                            | dfdl_sir::types::OccursCountKind::StopValue
                                    ));
                            if !is_array {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}[{}]' for non-array element '{}'",
                                    step.raw_target(),
                                    pred_display,
                                    clean_head
                                );
                                return Err(DFDLError::sde(
                                    dfdl_types::SdeKind::ExpressionSyntax,
                                    &msg,
                                ));
                            }
                        }
                    }
                }
            }
            if let Some(idx) = step.index_predicate {
                // Static numeric index: strip raw predicate text/AST and push normalized step.
                let mut new_step = step.clone();
                new_step.index_predicate = Some(idx);
                new_step.predicate_expr = None;
                new_step.predicate_ast = None;
                norm.try_push_step(new_step)?;
            } else if let Some(pred_str) = pred_opt {
                // Dynamic predicate expression: guard recursion depth before evaluating.
                if ctx.depth >= super::context::MAX_EVAL_DEPTH {
                    return Err(DFDLError::limit_static(
                        dfdl_types::LimitKind::OutOfMemory,
                        "Implementation Limit: expression evaluation depth limit exceeded",
                    ));
                }
                // Use pre-parsed predicate AST when cached on the step; otherwise parse on demand.
                let parsed_fallback;
                let ast = if let Some(cached) = step.predicate_ast.as_deref() {
                    cached
                } else {
                    parsed_fallback = dfdl_core::expr::parse_expr(pred_str)?;
                    &parsed_fallback
                };
                // XPath predicate context stays anchored at `ctx.current_path`, not `norm`.
                let mut sub_ctx = ctx.derive_for_path(ctx.current_path);
                let val = eval_expr(ast, &mut sub_ctx)?;
                // Diagnostic builder for predicate integers that exceed `usize` bounds.
                let pred_overflow = |v_str: alloc::string::String| {
                    DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyRange,
                        &alloc::format!(
                            "Schema Definition Error: Path predicate '[{}]' index '{}' exceeds addressable usize range",
                            pred_str, v_str
                        ),
                    )
                };
                // Convert integral result to `(Some(1-based_usize), None)` or `(None, Some(non_pos_str))`.
                let evaluated_index = match val {
                    // Signed integer variants: positive values become 1-based array indices;
                    // zero and negative values are retained as stringified non-matching predicates.
                    DfdlValue::Int(i) if i > 0 => (
                        Some(
                            usize::try_from(i)
                                .map_err(|_| pred_overflow(alloc::format!("{}", i)))?,
                        ),
                        None,
                    ),
                    DfdlValue::Int(i) => (None, Some(alloc::format!("{}", i))),
                    DfdlValue::Long(i) if i > 0 => (
                        Some(
                            usize::try_from(i)
                                .map_err(|_| pred_overflow(alloc::format!("{}", i)))?,
                        ),
                        None,
                    ),
                    DfdlValue::Long(i) => (None, Some(alloc::format!("{}", i))),
                    DfdlValue::Short(i) if i > 0 => (
                        Some(
                            usize::try_from(i)
                                .map_err(|_| pred_overflow(alloc::format!("{}", i)))?,
                        ),
                        None,
                    ),
                    DfdlValue::Short(i) => (None, Some(alloc::format!("{}", i))),
                    DfdlValue::Byte(i) if i > 0 => (
                        Some(
                            usize::try_from(i)
                                .map_err(|_| pred_overflow(alloc::format!("{}", i)))?,
                        ),
                        None,
                    ),
                    DfdlValue::Byte(i) => (None, Some(alloc::format!("{}", i))),
                    // Unsigned integer variants: > 0 becomes 1-based index; 0 never matches `[1..N]`.
                    DfdlValue::UnsignedInt(u) if u > 0 => (
                        Some(
                            usize::try_from(u)
                                .map_err(|_| pred_overflow(alloc::format!("{}", u)))?,
                        ),
                        None,
                    ),
                    DfdlValue::UnsignedInt(0) => (None, Some(alloc::string::String::from("0"))),
                    DfdlValue::UnsignedLong(u) if u > 0 => (
                        Some(
                            usize::try_from(u)
                                .map_err(|_| pred_overflow(alloc::format!("{}", u)))?,
                        ),
                        None,
                    ),
                    DfdlValue::UnsignedLong(0) => (None, Some(alloc::string::String::from("0"))),
                    // 16-bit and 8-bit unsigned integers always widen losslessly to `usize`.
                    DfdlValue::UnsignedShort(u) if u > 0 => (Some(usize::from(u)), None),
                    DfdlValue::UnsignedShort(0) => (None, Some(alloc::string::String::from("0"))),
                    DfdlValue::UnsignedByte(u) if u > 0 => (Some(usize::from(u)), None),
                    DfdlValue::UnsignedByte(0) => (None, Some(alloc::string::String::from("0"))),
                    DfdlValue::Decimal(ref s) => {
                        // Accept xs:decimal only when its fractional part is all zeros.
                        // Lexical parsing preserves exact arbitrary-precision values like
                        // `"1.00"` or `"-0.0"` without IEEE-754 floating-point rounding.
                        let trimmed = s.trim();
                        if let Some((neg, int_part, frac_part)) =
                            super::helpers::parse_decimal_lexical(trimmed)
                        {
                            // Reject non-zero fractional digits (e.g. `1.5`) as SchemaDefinition.
                            if !frac_part.bytes().all(|b| b == b'0') {
                                return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
                                            &alloc::format!(
                                                "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to fractional decimal '{}'",
                                                pred_str, s
                                            ),
                                        ));
                            }
                            // Normalize leading zeros so `000` and `-0.0` become `"0"` and `-003` becomes `"-3"`.
                            // Canonical `"0"` ensures downstream matchers never treat `-0` differently.
                            let digits = int_part.trim_start_matches('0');
                            let int_norm = if digits.is_empty() {
                                alloc::string::String::from("0")
                            } else if neg {
                                alloc::format!("-{}", digits)
                            } else {
                                alloc::string::String::from(digits)
                            };
                            // Parse normalized integer into `i64` before converting positive indices to `usize`.
                            if let Ok(i) = int_norm.parse::<i64>() {
                                if i > 0 {
                                    (
                                                Some(usize::try_from(i).map_err(|_| {
                                                    DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyRange,
                                                        &alloc::format!(
                                                            "Schema Definition Error: Path predicate '[{}]' integer '{}' out of range",
                                                            pred_str, s
                                                        ),
                                                    )
                                                })?),
                                                None,
                                            )
                                } else {
                                    // Zero or negative integer decimal: preserve as non-matching predicate.
                                    (None, Some(int_norm))
                                }
                            } else {
                                // Integer magnitude overflows `i64` bounds.
                                return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidPropertyRange,
                                            &alloc::format!(
                                                "Schema Definition Error: Path predicate '[{}]' integer '{}' out of range",
                                                pred_str, s
                                            ),
                                        ));
                            }
                        } else {
                            // Unparseable lexical decimal (e.g. NaN or malformed string).
                            return Err(DFDLError::sde(dfdl_types::SdeKind::MalformedSchemaXml,
                                        &alloc::format!(
                                            "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to '{}'",
                                            pred_str, s
                                        ),
                                    ));
                        }
                    }
                    // All non-integer types (String, Boolean, Float, Double, Date, etc.) are invalid.
                    other => {
                        return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax,
                            &alloc::format!(
                                "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to {:?}",
                                pred_str,
                                other.simple_type()
                            ),
                        ));
                    }
                };
                // Record positive indices as `index_predicate` and zero/negative as `predicate_expr`.
                let mut new_step = step.clone();
                if let Some(idx) = evaluated_index.0 {
                    new_step.index_predicate = Some(idx);
                    new_step.predicate_expr = None;
                    new_step.predicate_ast = None;
                } else if let Some(neg_pred) = evaluated_index.1 {
                    new_step.index_predicate = None;
                    new_step.predicate_expr = Some(neg_pred);
                    new_step.predicate_ast = None;
                }
                norm.try_push_step(new_step)?;
            } else {
                // Plain unpredicated element step.
                norm.try_push_step(step.clone())?;
            }
        }
    }

    Ok(norm)
}

/// Checks whether at least one non-absent infoset element or precomputed OVC entry exists at `path`.
///
/// Used to back `fn:exists(...)` and existence checks during expression evaluation.
/// Propagates `SchemaDefinition` errors and retryable suspension errors from path
/// normalization or element sequence lookup, while converting non-fatal lookup misses
/// into `Ok(false)` (unless an OVC entry exists in `ctx.ovc_values`).
///
/// # Arguments
///
/// - `path`: Target `InfosetPath` expression to probe.
/// - `ctx`: Active `ExprContext` supplying `doc`, `builder`, and `ovc_values`.
///
/// # Returns
///
/// `Ok(true)` if a non-`Absent` element or OVC entry matches `path`, `Ok(false)` otherwise.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::SchemaDefinition` and retryable suspension errors raised by
/// `normalize_infoset_path` or `ExprContext::find_elements_sequence`.
///
/// # Edge Cases
///
/// - Elements in `ElementState::Absent` are excluded so optional/unmatched choice
///   branches do not cause `fn:exists` to return `true`.
/// - Even when `find_elements_sequence` returns a non-fatal error (e.g. missing path),
///   precomputed `ctx.ovc_values` is still checked before returning `Ok(false)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`fn:exists`)
pub(crate) fn path_node_exists(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<bool> {
    // Zero-allocation fast path for simple `local` / `./local` / `../local` existence checks.
    if ctx.builder.is_none() {
        if let Some(doc) = ctx.doc {
            if let Some(n) = dfdl_core::infoset::tree::query::count_simple_relative_siblings(
                doc,
                ctx.current_path,
                path,
                ctx.unqualified_path_step_policy,
                ctx.in_scope_namespaces,
            ) {
                if n > 0 {
                    return Ok(true);
                }
                if ctx.ovc_values.is_none() {
                    return Ok(false);
                }
            }
        }
    }
    // Without any infoset or OVC backing store, no node can exist.
    if ctx.doc.is_none() && ctx.builder.is_none() && ctx.ovc_values.is_none() {
        return Ok(false);
    }
    let norm = match normalize_infoset_path(path, ctx, ctx.doc) {
        Ok(n) => n,
        // Surface schema definition errors and retryable suspensions to the caller.
        Err(e) if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() => {
            return Err(e);
        }
        Err(_) => return Ok(false),
    };

    // Lazy closure probing precomputed OVC entries if the infoset search missed or was absent.
    let in_ovc = || {
        ctx.ovc_values
            .is_some_and(|m| count_ovc_matches(m, &norm, ctx) > 0)
    };
    match ctx.find_elements_sequence(&norm) {
        // Elements marked `ElementState::Absent` do not count as existing in the infoset.
        Ok(elems) => Ok(elems
            .iter()
            .any(|elem| !matches!(elem.state, ElementState::Absent))
            || in_ovc()),
        // Propagate fatal schema definition errors and retryable suspension signals.
        Err(e) if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() => {
            Err(e)
        }
        // Non-fatal path miss still checks `ovc_values` for unparser-computed elements.
        Err(_) => Ok(in_ovc()),
    }
}

/// Resolves an `InfosetPath` expression against `ctx` to its `DfdlValue`.
///
/// Implements DFDL path evaluation across parsing and unparsing:
/// 1. Requires `ctx.doc` or `ctx.builder`, using an `O(1)` fast path for bare `.`
///    (`StepTarget::SelfNode`) when `ctx.ovc_values` is `None` and the builder's last
///    child matches `ctx.current_path`.
/// 2. Normalizes `path` via `normalize_infoset_path` and checks precomputed `ctx.ovc_values`.
/// 3. Looks up the target element via `ctx.find_element_with_policy_checked`. When absent:
///    raises retryable `NodeHasNoValue` for self-references, tries on-demand
///    `eval_ovc_for_path`, or raises retryable `MissingNode`.
/// 4. Dispatches on the element's `ElementState`:
///    - `Value(val)`: verifies `check_truncate_length_circularity`; during unparsing,
///      re-tags `DfdlValue::String` calendar values (`Date`/`Time`/`DateTime`) based on
///      their schema `DfdlSimpleType`.
///    - `Empty`: checks OVC, rejects complex elements (`NotSimpleValue`), returns empty
///      `HexBinary`/`String` for empty string/hex simple types, or raises `ExpressionError`
///      for empty non-string simple types.
///    - `NoValue` / `Absent`: detects self/ancestor `CircularReference`, checks OVC,
///      rejects complex elements (`NotSimpleValue`), or raises retryable `NodeHasNoValue`.
///    - `Nil`: detects self/ancestor `CircularReference`, checks OVC, rejects complex
///      elements (`NotSimpleValue`), or raises non-retryable `NodeHasNoValue`.
///
/// # Resolution Flow
///
/// ```text
/// path == "." & no OVC ──► builder.last_child_element() fast path (Value only)
/// normalize_infoset_path(path)
///   ├── lookup_ovc_map(ctx.ovc_values, norm) ──► return precomputed OVC DfdlValue
///   └── find_element_with_policy_checked(norm)
///         ├── None ──► self? NodeHasNoValue(retry) : eval_ovc_for_path : MissingNode(retry)
///         ├── Value(v) ──► check_truncate_length_circularity -> unparser Date/Time tag -> v
///         ├── Empty    ──► eval_ovc_for_path -> complex? NotSimpleValue : "" / [] / Err
///         ├── NoValue | Absent ──► self/anc? CircularReference : OVC : NodeHasNoValue(retry)
///         └── Nil      ──► self/anc? CircularReference : OVC : NodeHasNoValue(non-retry)
/// ```
///
/// # Arguments
///
/// - `path`: Parsed `InfosetPath` expression to evaluate.
/// - `ctx`: Active `ExprContext` containing infoset handles, schema, and namespace state.
///
/// # Returns
///
/// The resolved `DfdlValue` for the addressed simple element.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: Invalid axis/predicate/indexing during path normalization.
/// - `DFDLErrorKind::ExpressionError`: Missing infoset (`No Infoset document`), `MissingNode`
///   (retryable), `NodeHasNoValue` (retryable for `NoValue`/`Absent`/missing self,
///   non-retryable for `Nil`), `NotSimpleValue` for complex elements, or `CircularReference`
///   for self/ancestor or `truncateSpecifiedLengthString` cycles.
///
/// # Edge Cases
///
/// - **Unparser calendar re-tagging**: unparsed infosets may hold `xs:date`/`xs:time`/
///   `xs:dateTime` elements as `DfdlValue::String`; when `!ctx.is_parsing`, `resolve_path`
///   inspects the schema `DfdlSimpleType` and promotes them to `DfdlValue::Date`/`Time`/
///   `DateTime` so calendar functions operate on typed values.
/// - **Empty vs Nil**: `ElementState::Empty` evaluates to `""` (`xs:string`) or empty
///   `HexBinary`, whereas `ElementState::Nil` never yields a scalar value unless OVC
///   provides one, and returns a non-retryable `NodeHasNoValue` error.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element information items)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path resolution)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular references)
pub fn resolve_path(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    // At least one infoset source (completed document or in-progress builder) is required.
    if ctx.doc.is_none() && ctx.builder.is_none() {
        let msg = format!(
            "No Infoset document provided for path resolution: '{}'",
            path
        );
        return Err(DFDLError::expr(dfdl_types::ExprKind::General, &msg));
    }

    // Fast path: direct self `.` resolution in active InfosetBuilder (never bypass for sibling names).
    // Guarded on `ctx.ovc_values.is_none()` so precomputed OVC entries always take precedence
    // over unmaterialized or placeholder nodes in the builder.
    if ctx.ovc_values.is_none() && !path.is_absolute() {
        if let [step] = path.steps() {
            if matches!(step.target, dfdl_core::expr::path::StepTarget::SelfNode)
                && step.index_predicate.is_none()
                && step.predicate_expr.is_none()
            {
                if let Some(builder) = ctx.builder {
                    if let Some(last) = builder.last_child_element() {
                        // Strip any QName prefix before matching against `ctx.current_path`.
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
                        // Only return the cached `Value` when the builder's tip matches `curr_name`.
                        if curr_name.is_empty() || clean_last == curr_name {
                            if let ElementState::Value(ref val) = last.state {
                                return Ok(val.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    let norm = normalize_infoset_path(path, ctx, ctx.doc)?;

    // Consult precomputed OVC entries first so unparser-resolved OVC values override unpopulated nodes.
    if let Some(ovc_map) = ctx.ovc_values {
        if let Some(val) = lookup_ovc_map(ovc_map, &norm, ctx) {
            return Ok(val.clone());
        }
    }

    // Detect self-references via syntactic `.`, normalized path equality (e.g. `../x`),
    // or QName/occurs equivalence (e.g. `x[1]` when `current_path` is `x` at `occurs_index == 1`).
    let is_self_ref = path.is_self_only()
        || norm == *ctx.current_path
        || paths_refer_to_same_node(&norm, ctx.current_path, ctx);

    let target_elem = match ctx.find_element_with_policy_checked(
        &norm,
        ctx.occurs_index,
        is_self_ref,
    )? {
        Some(elem) => elem,
        None => {
            // Self-reference before value assignment suspends until the element receives a value.
            if is_self_ref {
                let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                    elem_name
                );
                return Err(DFDLError::expr(dfdl_types::ExprKind::General, &msg)
                    .with_code(dfdl_types::error::DFDLErrorCode::NodeHasNoValue)
                    .into_suspension_retryable());
            }
            // During unparsing, missing nodes may still be backed by an OVC schema expression.
            if let Some(val) = eval_ovc_for_path(ctx, &norm)? {
                return Ok(val);
            }
            // Format QName for diagnostic clarity and return a retryable MissingNode error.
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            // Preserve prefix/Clark URI in error message or use `{}` for unprefixed steps.
            let qname = match norm.last_step().map(|s| &s.target) {
                Some(dfdl_core::expr::path::StepTarget::Prefixed { raw, .. }) => raw.clone(),
                Some(dfdl_core::expr::path::StepTarget::Clark { raw, .. }) => raw.clone(),
                Some(dfdl_core::expr::path::StepTarget::QName(q)) => {
                    if q.namespace.is_some() {
                        alloc::string::String::from(q.clark_or_local())
                    } else {
                        alloc::format!("{{}}{}", q.local_name)
                    }
                }
                Some(dfdl_core::expr::path::StepTarget::Unprefixed(name)) => {
                    alloc::format!("{{}}{}", name)
                }
                _ => alloc::format!("{{}}{}", elem_name),
            };
            let msg = format!(
                "Expression Evaluation Error (expression evaluation error) in '{}': Child element '{}' does not exist in Infoset document (No element corresponding to step {} found; Path not found in Infoset document: '{}')",
                ctx.current_path, qname, elem_name, path
            );
            // Retryable suspension lets forward references succeed once later elements unparse.
            return Err(DFDLError::expr(dfdl_types::ExprKind::Syntax, &msg)
                .with_code(dfdl_types::error::DFDLErrorCode::MissingNode)
                .into_suspension_retryable());
        }
    };

    match &target_elem.state {
        ElementState::Value(val) => {
            // Reject cyclic `truncateSpecifiedLengthString="yes"` length dependencies.
            check_truncate_length_circularity(ctx, &norm)?;
            if !ctx.is_parsing {
                // Unparser infosets may store calendar values as strings; re-tag them by schema type.
                // During parsing, the parser already populates typed `Date`/`Time`/`DateTime` values.
                if let DfdlValue::String(s) = val {
                    if let Some(sch) = ctx.schema {
                        // Resolve element's semantic term by path first, falling back to local name.
                        let clean_target = norm.last_step().map(|st| st.local_name()).unwrap_or("");
                        let term_opt = sch.find_term_by_path(&norm).or_else(|| {
                            sch.find_term_by_name(clean_target)
                                .and_then(|id| sch.semantic_term(id))
                        });
                        if let Some(term) = term_opt {
                            if let Some(st) = term.simple_type() {
                                // Promote lexical strings to typed calendar `DfdlValue` variants
                                // so calendar expression functions observe the expected XSD type.
                                match st {
                                    dfdl_infoset::DfdlSimpleType::Date => {
                                        return Ok(DfdlValue::Date(
                                            dfdl_infoset::CalendarDate::parse_or_raw(s),
                                        ));
                                    }
                                    dfdl_infoset::DfdlSimpleType::Time => {
                                        return Ok(DfdlValue::Time(
                                            dfdl_infoset::CalendarTime::parse_or_raw(s),
                                        ));
                                    }
                                    dfdl_infoset::DfdlSimpleType::DateTime => {
                                        return Ok(DfdlValue::DateTime(
                                            dfdl_infoset::CalendarDateTime::parse_or_raw(s),
                                        ));
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            // Return cloned logical value for all other types and during parsing.
            Ok(val.clone())
        }
        ElementState::Empty => {
            // Empty unparsed element may still compute its value via OVC before materialization;
            // check OVC before rejecting complex nodes or returning empty string/hexBinary.
            if let Some(val) = eval_ovc_for_path(ctx, &norm)? {
                return Ok(val);
            }
            if !target_elem.children.is_empty() {
                // Complex elements with child elements cannot be read as scalar values.
                let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::expr(dfdl_types::ExprKind::NotSimpleValue, &msg)
                    .with_code(dfdl_types::error::DFDLErrorCode::NotSimpleValue));
            }
            // Empty simple elements are only valid values for xs:string and xs:hexBinary.
            match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                Some(t) => match t.kind {
                    // Complex schema term with 0 parsed children still cannot yield a simple value.
                    dfdl_sir::semantic::SemanticTermKind::ComplexElement { .. } => {
                        let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                        let msg = alloc::format!(
                            "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                            elem_name
                        );
                        Err(DFDLError::expr(dfdl_types::ExprKind::NotSimpleValue, &msg)
                            .with_code(dfdl_types::error::DFDLErrorCode::NotSimpleValue))
                    }
                    dfdl_sir::semantic::SemanticTermKind::SimpleElement { simple_type, .. } => {
                        match simple_type {
                            // Empty hexBinary yields 0 bytes; empty string yields `""`.
                            dfdl_infoset::DfdlSimpleType::HexBinary => {
                                Ok(DfdlValue::HexBinary(alloc::vec![]))
                            }
                            dfdl_infoset::DfdlSimpleType::String => {
                                Ok(DfdlValue::String(String::new()))
                            }
                            // Empty numeric, boolean, or calendar elements have no logical value.
                            _ => {
                                let elem_name =
                                    norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                                let msg = alloc::format!(
                                "Expression Evaluation Error: Empty non-string element '{}' has no value",
                                elem_name
                            );
                                Err(DFDLError::expr(dfdl_types::ExprKind::NodeHasNoValue, &msg))
                            }
                        }
                    }
                    // Non-element terms default to empty string.
                    _ => Ok(DfdlValue::String(String::new())),
                },
                // Without schema metadata, treat empty leaf element as an empty string.
                None => Ok(DfdlValue::String(String::new())),
            }
        }
        ElementState::NoValue | ElementState::Absent => {
            // Unpopulated node: self or ancestor references are non-retryable circular errors;
            // forward/sibling references try OVC and otherwise suspend for retry.
            // Checking circularity first prevents infinite unparser suspend/resume loops.
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            if is_self_ref || is_ancestor_path(&norm, ctx.current_path, ctx) {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference: element '{}' refers to itself or an enclosing ancestor '{}'",
                    ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or(""),
                    elem_name
                );
                return Err(
                    DFDLError::expr(dfdl_types::ExprKind::CircularReference, &msg)
                        .with_code(dfdl_types::error::DFDLErrorCode::CircularReference),
                );
            }
            // During unparsing, an unpopulated node may still resolve via `dfdl:outputValueCalc`.
            if let Some(val) = eval_ovc_for_path(ctx, &norm)? {
                return Ok(val);
            }
            // Complex nodes with child elements never have a simple scalar value.
            if !target_elem.children.is_empty() {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::expr(dfdl_types::ExprKind::NotSimpleValue, &msg)
                    .with_code(dfdl_types::error::DFDLErrorCode::NotSimpleValue));
            }
            // Mark retryable so the unparser can suspend until the forward sibling is populated.
            let msg = alloc::format!(
                "Expression Evaluation Error: Element '{}' does not have a value",
                elem_name
            );
            Err(DFDLError::expr(dfdl_types::ExprKind::Syntax, &msg)
                .with_code(dfdl_types::error::DFDLErrorCode::NodeHasNoValue)
                .into_suspension_retryable())
        }
        ElementState::Nil => {
            // Nilled element has no scalar value (unless supplied by OVC); never suspension-retryable.
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            if is_self_ref || is_ancestor_path(&norm, ctx.current_path, ctx) {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference: element '{}' refers to itself or an enclosing ancestor '{}'",
                    ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or(""),
                    elem_name
                );
                return Err(
                    DFDLError::expr(dfdl_types::ExprKind::CircularReference, &msg)
                        .with_code(dfdl_types::error::DFDLErrorCode::CircularReference),
                );
            }
            // Check OVC fallback even on nilled placeholders during unparsing.
            if let Some(val) = eval_ovc_for_path(ctx, &norm)? {
                return Ok(val);
            }
            // Complex nilled element with children reports `NotSimpleValue`.
            if !target_elem.children.is_empty() {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::expr(dfdl_types::ExprKind::NotSimpleValue, &msg)
                    .with_code(dfdl_types::error::DFDLErrorCode::NotSimpleValue));
            }
            // A confirmed `Nil` simple element will not later gain a value, so do not mark retryable.
            let msg = alloc::format!(
                "Expression Evaluation Error: Element '{}' does not have a value",
                elem_name
            );
            Err(DFDLError::expr(dfdl_types::ExprKind::General, &msg)
                .with_code(dfdl_types::error::DFDLErrorCode::NodeHasNoValue))
        }
    }
}
