//! Evaluation of `dfdl:valueLength` and `dfdl:contentLength` functions (§18.5.3).
//!
//! # Architecture & Evaluation Pipeline
//!
//! Both `dfdl:valueLength(node, lengthUnits)` and `dfdl:contentLength(node, lengthUnits)`
//! measure the physical representation size of a target infoset element in `bits`, `bytes`,
//! or `characters`. This module orchestrates resolution across parse-time and unparse-time
//! execution contexts through a multi-stage pipeline:
//!
//! 1. **Argument & unit parsing**: Validates arity (`2` arguments), evaluates the
//!    `lengthUnits` expression (`"bits"`, `"bytes"`, or `"characters"`), and peels transparent
//!    node wrappers (`dfdlx:trace`, conditional `if/then/else`) via `unwrap_node_target`.
//! 2. **Path normalization & enclosing fast-path**: Resolves the target `InfosetPath`
//!    relative to `ctx.current_path` and checks `ctx.enclosing_lengths` for enclosing
//!    complex elements whose explicit length is already known on the parse stack.
//! 3. **Circularity & suspension guards**: Detects self-referential length expressions,
//!    unknown enclosing lengths, and `truncateSpecifiedLengthString` back-references,
//!    raising retryable `SchemaDefinition` suspension errors when an unparser or parser
//!    must defer evaluation until dependencies resolve.
//! 4. **Element resolution & OVC synthesis**: Locates the target `InfosetElement` from the
//!    document/builder, or synthesizes a temporary element from `dfdl:outputValueCalc`
//!    during unparsing when the target node has not yet been materialized.
//! 5. **Shortcut vs. dynamic measurement**:
//!    - `try_length_shortcut`: Handles empty simple elements (`0`), fixed/escaped string
//!      character counts, recorded `elem.location` bit spans (adjusted for explicit complex
//!      child bounds on `valueLength`), and variable-width scalar character counting.
//!    - `measure_dynamic_element_length`: Delegates to the unparser measurement engine
//!      (`measure_element_content_bits_ex` / `measure_element_content_chars_ex`) when length
//!      depends on padding, escape blocks, OVC, truncation, or unparsed complex children.
//! 6. **Value-length fallback**: Falls back to `calc_elem_value_length_bits` for simple
//!    values or `synthetic_explicit_bits` for binary explicit-bit elements with defaults/OVC.
//!
//! # Key Invariants
//!
//! - `dfdl:contentLength` covers the entire content region (including padding/unused bytes
//!   where applicable), whereas `dfdl:valueLength` excludes element unused regions and
//!   trailing unused bits on explicit-length complex elements.
//! - Querying length in `characters` on a complex element using a variable-width encoding
//!   (including UTF-16 with `utf16Width="variable"`) is rejected as a runtime Schema
//!   Definition Error per DFDL §18.5.3.
//! - All bit-to-unit conversions clamp character bit width to at least `1` bit to prevent
//!   division by zero, and bit arithmetic uses saturating operations to avoid overflow.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Length Units)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparsing and Suspensions)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Expression Evaluation)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength`)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular References)

extern crate alloc;
use alloc::string::String;

use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::path::InfosetPath;
use dfdl_infoset::state::ElementState;
use dfdl_infoset::tree::InfosetElement;
use dfdl_infoset::value::DfdlValue;
use dfdl_sir::semantic::{EffectFlags, SemanticSchema, SemanticTerm, SemanticTermKind};
use dfdl_sir::types::{
    EscapeKind, GenerateEscapeBlock, LengthKind, LengthUnits, Representation, TextPadKind,
    TextTrimKind, Utf16Width,
};
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::types::QName;

use super::navigation::{calc_elem_value_length_bits, eval_ovc_for_path};
use super::{bits_to_requested_units, eval_expr, navigation, unwrap_node_target, ExprContext};

/// Bundled metadata and resolved properties for a single `dfdl:valueLength` or
/// `dfdl:contentLength` target element.
///
/// Captures the target `InfosetElement`, its optional compiled `SemanticTerm`, normalized
/// path, effective character encoding, and structural flags so shortcut and dynamic
/// measurement helpers share a consistent view without re-querying the schema.
struct LengthTarget<'a> {
    /// DFDL function local name being evaluated: `"valueLength"` or `"contentLength"`.
    fn_name: &'a str,
    /// Requested output unit parsed from the second argument (`Bits`, `Bytes`, or `Characters`).
    req_units: LengthUnits,
    /// Target infoset element (either resolved from the infoset or synthesized from OVC).
    elem: &'a InfosetElement,
    /// Compiled schema term corresponding to `elem`, if schema metadata is available.
    term: Option<&'a SemanticTerm>,
    /// Canonicalized `InfosetPath` identifying the target element in the infoset.
    norm: &'a InfosetPath,
    /// Effective character encoding resolved for the target term (defaults to UTF-8).
    enc: dfdl_core::encoding::EncodingKind,
    /// `true` when the target path resolves to the currently evaluating element itself.
    is_self_ref: bool,
    /// `true` when `enc` is variable-width (including UTF-16 with `utf16Width="variable"`).
    is_var_width: bool,
    /// `true` when the target schema term is a `SemanticTermKind::ComplexElement`.
    is_complex: bool,
}

/// Evaluates `dfdl:valueLength(node, units)` or `dfdl:contentLength(node, units)`.
///
/// Implements the full resolution sequence for DFDL length-query functions: validates
/// arguments and unit names, checks enclosing explicit-length shortcuts and circularity
/// invariants, resolves or synthesizes the target element, attempts fast-path shortcuts
/// from parse locations or string values, falls back to full unparser measurement when
/// framing/padding/escape schemes apply, and finally computes raw value bits when no
/// physical location is recorded.
///
/// # Arguments
///
/// - `fn_name`: Function name (`"valueLength"` or `"contentLength"`), controlling unused
///   region inclusion, padding handling, and diagnostic labels.
/// - `args`: Unevaluated AST argument slice; must contain exactly `[node_expr, units_expr]`.
/// - `ctx`: Mutable expression evaluation context carrying the infoset, schema, variable
///   bindings, enclosing lengths, and unparser state.
///
/// # Returns
///
/// - `Ok(Some(DfdlValue::Long(len)))` containing the non-negative length in `units` when
///   resolvable (where `len` is in bits, bytes, or characters).
/// - `Ok(None)` when `node_expr` does not resolve to an `ExprAst::Path` or the target
///   element does not yet exist and has no synthesizable explicit length.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` if argument count `!= 2`, `lengthUnits` is invalid,
///   or `characters` is requested on a complex element with variable-width encoding.
/// - Retryable suspension errors (`is_suspension_retryable()`) when a circular dependency,
///   self-referential length expression, or unresolved forward unparse offset is detected.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Properties)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength`)
pub(super) fn eval_value_or_content_length<'a>(
    fn_name: &str,
    args: &[ExprAst],
    ctx: &mut ExprContext<'a>,
) -> DFDLResult<Option<DfdlValue>> {
    // Enforce strict 2-argument signature `(node, lengthUnits)` required by DFDL §18.5.3.
    if args.len() != 2 {
        let msg = alloc::format!(
            "Schema Definition Error: dfdl:{} requires 2 arguments (node, lengthUnits)",
            fn_name
        );
        return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg));
    }

    // Evaluate the `lengthUnits` argument first so invalid unit strings fail eagerly.
    let req_units = parse_requested_units(fn_name, dfdl_core::util::get_checked(args, 1)?, ctx)?;
    // Unwrap transparent wrappers (such as `dfdlx:trace` or `if/then/else`) around the node path.
    let target_arg = args
        .first()
        .map(|a| unwrap_node_target(a, ctx))
        .transpose()?;
    // Non-path expressions have no infoset node identity and yield no measurable length.
    let Some(ExprAst::Path(path)) = target_arg else {
        return Ok(None);
    };

    // Canonicalize the target path against `ctx.current_path` and in-scope namespaces.
    let norm = normalize_target_path(path, ctx)?;
    let path_term_opt = lookup_target_term(ctx.schema, &norm);

    // DFDL 1.0 §18.5.3 Table 66 Notes: elements computed by `dfdl:inputValueCalc` have
    // no physical representation, so both `dfdl:valueLength` and `dfdl:contentLength` are 0.
    if path_term_opt.is_some_and(|t| {
        t.analysis
            .local_effects
            .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
    }) {
        return Ok(Some(DfdlValue::Long(0)));
    }

    // Fast-path: if an enclosing complex element on the parse stack already declares a
    // non-explicit-override length, return it directly before triggering circularity errors.
    if let Some(val) = lookup_enclosing_explicit_length(path_term_opt, &norm, req_units, ctx) {
        return Ok(Some(val));
    }

    // Reject (or suspend on) queries targeting an uncompleted enclosing/self element or a
    // `truncateSpecifiedLengthString` target whose own length expression references us.
    check_enclosing_length_circularity(fn_name, &norm, path.is_self_only(), ctx)?;
    navigation::check_truncate_length_circularity(ctx, &norm)?;

    // Determine whether the normalized target denotes the element currently being evaluated.
    let is_self_ref = path.is_self_only()
        || norm == *ctx.current_path
        || navigation::paths_refer_to_same_node(&norm, ctx.current_path, ctx);
    // Look up the concrete infoset element; if absent during unparsing, try synthesizing
    // a transient simple element from `dfdl:outputValueCalc` so its length can be measured.
    let val_node_opt = resolve_target_elem(path, &norm, is_self_ref, ctx)?;
    let owned_arena_elem = match val_node_opt {
        Some(nr @ dfdl_core::infoset::InfosetNodeRef::Arena { .. }) => Some(nr.to_owned_element()?),
        _ => None,
    };
    let val_opt: Option<&InfosetElement> = match val_node_opt {
        Some(dfdl_core::infoset::InfosetNodeRef::Tree(el)) => Some(el),
        Some(dfdl_core::infoset::InfosetNodeRef::Arena { .. }) => owned_arena_elem.as_ref(),
        None => None,
    };
    let synth_ovc_elem = if val_opt.is_none() {
        eval_ovc_for_path(ctx, &norm)?.map(|ovc_val| {
            let clean_name = norm.last_step().map(|s| s.local_name()).unwrap_or("");
            InfosetElement::simple(QName::local(clean_name), ElementState::Value(ovc_val))
        })
    } else {
        None
    };

    // Prefer the real infoset element when present, otherwise use the synthesized OVC node.
    let eff_val_opt = val_opt.or(synth_ovc_elem.as_ref());
    if let Some(elem) = eff_val_opt {
        // Resolve schema term by canonical path first, falling back to element local name.
        let elem_term_opt = ctx.schema.and_then(|sch| {
            sch.find_term_by_path(&norm).or_else(|| {
                sch.find_term_by_name(&elem.name.local_name)
                    .and_then(|id| sch.semantic_term(id))
            })
        });
        // DFDL 1.0 §18.5.3 Table 66 Notes: `dfdl:inputValueCalc` elements have length 0.
        if elem_term_opt.is_some_and(|t| {
            t.analysis
                .local_effects
                .contains(EffectFlags::HAS_INPUT_VALUE_CALC)
        }) {
            return Ok(Some(DfdlValue::Long(0)));
        }
        let is_complex = elem_term_opt
            .is_some_and(|t| matches!(&t.kind, SemanticTermKind::ComplexElement { .. }));
        // Resolve effective encoding (defaulting to UTF-8 when schema metadata is absent).
        let enc = match (ctx.schema, elem_term_opt) {
            (Some(sch), Some(t)) => {
                navigation::resolve_semantic_term_encoding(sch, t, Some(ctx), &norm)?
            }
            _ => dfdl_core::encoding::EncodingKind::Utf8,
        };
        // UTF-16 is variable-width for length calculation when `utf16Width="variable"`.
        let is_var_width = elem_term_opt.is_some_and(|t| {
            enc.is_variable_width()
                || (enc.is_utf16() && t.framing.utf16_width == Utf16Width::Variable)
        });
        // DFDL §18.5.3 forbids `characters` length queries on complex elements using
        // variable-width encodings because byte-to-character mapping across children is ill-defined.
        if req_units == LengthUnits::Characters
            && elem_term_opt.is_some()
            && (!elem.children.is_empty() || is_complex)
            && is_var_width
        {
            return Err(DFDLError::sde_static(dfdl_types::SdeKind::ExpressionSyntax,
                "Runtime Schema Definition Error: Length in 'characters' is not supported for complex elements with variable-width encoding",
            ));
        }

        let target = LengthTarget {
            fn_name,
            req_units,
            elem,
            term: elem_term_opt,
            norm: &norm,
            enc,
            is_self_ref,
            is_var_width,
            is_complex,
        };
        // Attempt fast-path measurement from recorded parse locations or in-memory values.
        if let Some(shortcut) = try_length_shortcut(&target, ctx)? {
            return Ok(Some(shortcut));
        }
        // Otherwise run full unparse-style measurement when framing, padding, or complex children apply.
        if let Some(measured) = measure_dynamic_element_length(&target, ctx)? {
            return Ok(Some(measured));
        }
    }

    // Recompute fallback schema term and single-character bit width for raw value-bit conversion.
    // Falls back to `path_term_opt` when `eff_val_opt` is `None` (e.g., unmaterialized OVC target).
    let fallback_term_opt = eff_val_opt
        .and_then(|elem| {
            ctx.schema.and_then(|sch| {
                sch.find_term_by_path(&norm).or_else(|| {
                    sch.find_term_by_name(&elem.name.local_name)
                        .and_then(|id| sch.semantic_term(id))
                })
            })
        })
        .or(path_term_opt);
    // Clamp character width to `>= 1` bit so variable-width or unconfigured encodings never divide by 0.
    let unit_bits = match (ctx.schema, fallback_term_opt) {
        (Some(sch), Some(t)) => {
            let enc = navigation::resolve_semantic_term_encoding(sch, t, Some(ctx), &norm)?;
            dfdl_core::encoding::encoding_char_width_bits(enc)
        }
        _ => 8,
    }
    .max(1);

    // Fallback for resolved/synthesized simple elements without location or framing overrides:
    // compute raw value bit length directly from the infoset value and schema representation.
    if let Some(elem) = eff_val_opt {
        let computed_bits_len = calc_elem_value_length_bits(elem, ctx.schema, &norm, Some(ctx))?;
        return Ok(Some(DfdlValue::Long(bits_to_requested_units(
            computed_bits_len,
            req_units,
            unit_bits,
            false,
        ))));
    }

    // During unparsing, a missing element that will be synthesized (OVC, hidden, or
    // required with default/nil) and has a static binary explicit bit length still has a
    // statically known bit length even before materialization.
    if !ctx.is_parsing && val_opt.is_none() {
        if let Some(bit_len) = synthetic_explicit_bits(ctx.schema, fallback_term_opt) {
            return Ok(Some(DfdlValue::Long(bits_to_requested_units(
                bit_len, req_units, unit_bits, false,
            ))));
        }
    }

    Ok(None)
}

/// Returns the static explicit bit length for an unmaterialized synthesizable element.
///
/// During unparsing, elements that are absent from the input infoset may still be emitted
/// via `dfdl:outputValueCalc`, hidden group membership, or required occurrence defaults/nils.
/// When such an element has static `representation="binary"`, `lengthKind="explicit"`, and
/// `lengthUnits="bits"`, its length is fixed by the schema regardless of its eventual value.
///
/// # Arguments
///
/// - `_schema`: Unused semantic schema parameter reserved for signature symmetry.
/// - `term_opt`: Optional compiled `SemanticTerm` for the target element.
///
/// # Returns
///
/// `Some(bits)` if the term is a synthesizable static-bit binary element with an explicit
/// length; `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Explicit length)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Defaulting and OVC during unparse)
fn synthetic_explicit_bits(
    _schema: Option<&SemanticSchema>,
    term_opt: Option<&SemanticTerm>,
) -> Option<usize> {
    term_opt.and_then(|t| {
        let use_nil_default = t.occurrence().is_some_and(|o| o.use_nil_for_default);
        // Element must be either OVC-computed or required (`minOccurs > 0`) with a fallback
        // source (hidden group, default value, or `useNilForDefault`).
        let is_synth = t.is_element()
            && (t
                .analysis
                .local_effects
                .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                || (t.min_occurs() > 0
                    && (t.framing.is_hidden || t.default_value().is_some() || use_nil_default)));
        // Restrict to static binary explicit-bit lengths so dynamic or text lengths aren't guessed.
        if is_synth
            && t.framing.representation == Representation::Binary
            && t.framing.length_kind == LengthKind::Explicit
            && t.framing.length_units == LengthUnits::Bits
            && !t.framing.has_dynamic_length
        {
            t.framing.explicit_length
        } else {
            None
        }
    })
}

/// Evaluates and validates the second argument (`lengthUnits`) of `dfdl:valueLength` or
/// `dfdl:contentLength`.
///
/// Evaluates `unit_arg` as an expression and formats its value to match one of the three
/// DFDL length unit literals: `"bits"`, `"bytes"`, or `"characters"`.
///
/// # Arguments
///
/// - `fn_name`: Function name (`"valueLength"` or `"contentLength"`) used in error messages.
/// - `unit_arg`: Expression AST for the second argument.
/// - `ctx`: Mutable evaluation context used to evaluate `unit_arg`.
///
/// # Returns
///
/// The parsed `LengthUnits` enum variant.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if evaluating `unit_arg` fails or produces a
/// string other than `"bits"`, `"bytes"`, or `"characters"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthUnits`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` / `dfdl:contentLength` arguments)
fn parse_requested_units<'a>(
    fn_name: &str,
    unit_arg: &ExprAst,
    ctx: &mut ExprContext<'a>,
) -> DFDLResult<LengthUnits> {
    // Evaluate dynamic or literal unit expression and match against canonical DFDL unit names.
    let u_val = eval_expr(unit_arg, ctx)?;
    let units_str = alloc::format!("{}", u_val);
    match units_str.as_str() {
        "bits" => Ok(LengthUnits::Bits),
        "bytes" => Ok(LengthUnits::Bytes),
        "characters" => Ok(LengthUnits::Characters),
        _ => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid lengthUnits '{}' for dfdl:{} (expected 'bits', 'bytes', or 'characters')",
                units_str, fn_name
            );
            Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg))
        }
    }
}

/// Normalizes the target node `InfosetPath` against `ctx.current_path` and document root.
///
/// Delegates to `navigation::normalize_infoset_path` for full namespace- and schema-aware
/// resolution. If normalization fails with a `SchemaDefinition` or suspension-retryable
/// error, that error is propagated; other resolution errors fall back to structural path
/// normalization via `InfosetPath::normalized_against`.
///
/// # Arguments
///
/// - `path`: Raw AST path argument passed to `dfdl:valueLength` / `dfdl:contentLength`.
/// - `ctx`: Expression evaluation context providing `current_path` and `doc`.
///
/// # Returns
///
/// A normalized `InfosetPath`.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::SchemaDefinition` and suspension-retryable errors from
/// `navigation::normalize_infoset_path`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217) (Path Expressions)
fn normalize_target_path<'a>(path: &InfosetPath, ctx: &ExprContext<'a>) -> DFDLResult<InfosetPath> {
    match navigation::normalize_infoset_path(path, ctx, ctx.doc) {
        Ok(n) => Ok(n),
        // Preserve fatal errors (`SchemaDefinition`, `ImplementationLimit`, `InternalInvariant`)
        // and suspension signals; fall back only on non-fatal misses.
        Err(e) if e.is_fatal() || e.is_suspension_retryable() => Err(e),
        Err(_) => path.try_normalized_against(ctx.current_path),
    }
}

/// Looks up the compiled `SemanticTerm` for a normalized infoset path.
///
/// Attempts an exact path lookup via `SemanticSchema::find_term_by_path` first, and falls
/// back to a local-name lookup via `find_term_by_name` on the final path step when the
/// path lacks full schema-qualified step context.
///
/// # Arguments
///
/// - `schema`: Optional compiled `SemanticSchema`.
/// - `norm`: Normalized target `InfosetPath`.
///
/// # Returns
///
/// `Some(&SemanticTerm)` if a matching term is found by path or local name; `None` if
/// `schema` is `None` or no term matches.
fn lookup_target_term<'a>(
    schema: Option<&'a SemanticSchema>,
    norm: &InfosetPath,
) -> Option<&'a SemanticTerm> {
    schema.and_then(|sch| {
        // Exact path match disambiguates same-named local elements across different parents.
        sch.find_term_by_path(norm).or_else(|| {
            norm.last_step().and_then(|s| {
                sch.find_term_by_name(s.local_name())
                    .and_then(|id| sch.semantic_term(id))
            })
        })
    })
}

/// Resolves an enclosing element's explicit length from `ctx.enclosing_lengths` when valid.
///
/// During parsing, when a child expression queries `dfdl:valueLength` or `dfdl:contentLength`
/// of an enclosing complex element whose length is actively tracked on `ctx.enclosing_lengths`,
/// this returns the enclosing length converted to `req_units`. If the target term itself
/// carries `LengthKind::Explicit`, this fast-path is skipped so normal element-level rules
/// and circularity checks govern it instead.
///
/// # Arguments
///
/// - `target_term_opt`: Optional `SemanticTerm` for `norm`.
/// - `norm`: Normalized target `InfosetPath`.
/// - `req_units`: Requested output `LengthUnits`.
/// - `ctx`: Expression evaluation context holding the `enclosing_lengths` stack.
///
/// # Returns
///
/// `Some(DfdlValue::Long(len))` if a matching enclosing entry is found and applicable;
/// `None` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Length Units)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength`)
fn lookup_enclosing_explicit_length(
    target_term_opt: Option<&SemanticTerm>,
    norm: &InfosetPath,
    req_units: LengthUnits,
    ctx: &ExprContext<'_>,
) -> Option<DfdlValue> {
    // Do not short-circuit elements whose own schema `lengthKind` is `explicit`; they follow
    // regular circularity and location/child-bound evaluation.
    if target_term_opt.is_some_and(|t| t.framing.length_kind == LengthKind::Explicit) {
        return None;
    }
    let norm_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
    let norm_local = norm.last_step().map(|s| s.local_name()).unwrap_or("");
    // Search from innermost to outermost enclosing scope so the nearest match wins.
    let (_, len, len_units, enc) =
        ctx.enclosing_lengths
            .iter()
            .rev()
            .find(|(enc_name, _, _, _)| {
                if enc_name.starts_with('/') {
                    // Absolute enclosing path: compare step-by-step local names, stripping `[idx]` predicates.
                    let mut enc_steps = enc_name.split('/').filter(|s| !s.is_empty());
                    let mut norm_steps = norm.steps().iter().map(|s| s.local_name());
                    loop {
                        match (enc_steps.next(), norm_steps.next()) {
                            (Some(a), Some(b)) => {
                                let a_clean = a.split('[').next().unwrap_or(a);
                                if a_clean != b {
                                    return false;
                                }
                            }
                            (None, None) => return true,
                            _ => return false,
                        }
                    }
                } else {
                    // Relative/unqualified enclosing name: match raw QName or stripped local name.
                    let enc_local = dfdl_types::types::QNameRef::parse(enc_name).local;
                    enc_name == norm_name || enc_local == norm_local
                }
            })?;
    // Convert the enclosing entry's length from its declared units into total bits,
    // using saturating multiplication to prevent overflow on large explicit lengths.
    let bit_len = match len_units {
        LengthUnits::Bits => *len,
        LengthUnits::Bytes => len.saturating_mul(8),
        LengthUnits::Characters => {
            len.saturating_mul(dfdl_core::encoding::encoding_char_width_bits(enc))
        }
    };
    // Convert total enclosing bits into the caller's requested units (truncating partial units).
    let unit_bits = dfdl_core::encoding::encoding_char_width_bits(enc);
    Some(DfdlValue::Long(bits_to_requested_units(
        bit_len, req_units, unit_bits, false,
    )))
}

/// Checks for circular or premature length dependencies against an enclosing or self node.
///
/// Rejects queries targeting:
/// 1. Any strict ancestor of `ctx.current_path` (since an enclosing element's parsed or
///    unparsed content length cannot be known while evaluating inside it unless satisfied
///    earlier by `lookup_enclosing_explicit_length`).
/// 2. The current element itself (`norm == ctx.current_path` or same-node alias) when either
///    `ctx.evaluating_length_expr` is `true` or the element is not yet completed (and either
///    has a dynamic/truncated length expression or has not produced its value/location).
///
/// # Arguments
///
/// - `fn_name`: Function name (`"valueLength"` or `"contentLength"`) for error formatting.
/// - `norm`: Normalized `InfosetPath` of the target element.
/// - `is_self_only`: `true` if the raw AST path was a bare `.` self-step.
/// - `ctx`: Expression evaluation context.
///
/// # Returns
///
/// `Ok(())` if no circularity or unknown enclosing length dependency exists.
///
/// # Errors
///
/// Returns a retryable `DFDLErrorKind::SchemaDefinition` suspension error (`into_suspension_retryable`)
/// describing the unknown value/content length.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Circular references)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength` restrictions)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular dependencies)
fn check_enclosing_length_circularity(
    fn_name: &str,
    norm: &InfosetPath,
    is_self_only: bool,
    ctx: &ExprContext<'_>,
) -> DFDLResult<()> {
    let is_enclosing = if navigation::is_ancestor_path(norm, ctx.current_path, ctx) {
        // Strict ancestor not handled by `enclosing_lengths` cannot have a known length yet.
        true
    } else if norm == ctx.current_path
        || navigation::paths_refer_to_same_node(norm, ctx.current_path, ctx)
    {
        // Self-reference: check if the element itself has a dynamic/truncated length or is incomplete.
        let is_self_length_calc = lookup_target_term(ctx.schema, norm).is_some_and(|term| {
            term.framing.has_dynamic_length || term.framing.truncate_specified_length_string
        });
        // An element is considered completed once it has a recorded location, a parsed/set
        // simple value/nil state, or materialized child nodes.
        let is_completed = ctx
            .find_node_with_context(norm, ctx.occurs_index)
            .or_else(|| {
                if is_self_only || matches!(norm.steps(), [s] if s.is_self()) {
                    ctx.builder
                        .and_then(|b| b.last_child_element())
                        .map(dfdl_core::infoset::InfosetNodeRef::Tree)
                        .or_else(|| {
                            ctx.arena.and_then(|arena| {
                                arena.last_child_id().map(|id| {
                                    dfdl_core::infoset::InfosetNodeRef::Arena { arena, id }
                                })
                            })
                        })
                } else {
                    None
                }
            })
            .is_some_and(|elem| {
                elem.location().is_some()
                    || elem.has_value()
                    || elem.is_nil()
                    || elem.has_children()
            });
        // Reject querying own length while evaluating the element's `dfdl:length` expression,
        // or before an element with dynamic/truncated length has completed.
        if ctx.evaluating_length_expr || (!is_completed && is_self_length_calc) {
            let current_name = ctx
                .current_path
                .last_step()
                .map(|s| s.local_name())
                .unwrap_or("");
            let msg = alloc::format!(
                "Runtime Schema Definition Error: Value length unknown: cannot evaluate dfdl:valueLength for element '{}' while evaluating its length expression",
                current_name
            );
            return Err(DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg)
                .into_suspension_retryable());
        }
        // Any still-incomplete self-reference falls through to the enclosing-length error below.
        !is_completed
    } else {
        false
    };

    if is_enclosing {
        // Format a prefixed QName fallback (`ex:local`) when no prefix is present on the step.
        let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
        let qname = if elem_name.contains(':') {
            String::from(elem_name)
        } else {
            alloc::format!("ex:{}", elem_name)
        };
        let current_name = ctx
            .current_path
            .last_step()
            .map(|s| s.local_name())
            .unwrap_or("");
        // Match Daffodil's diagnostic distinction between content-length and value-length unknowns.
        let kind_label = if fn_name == "contentLength" {
            "Content length unknown - Content Length"
        } else {
            "Value length unknown - Value Length"
        };
        // Mark the diagnostic as suspension-retryable so the unparser/scheduler can retry later.
        let msg = alloc::format!(
            "Runtime Schema Definition Error: Expression Evaluation Error in '{}': {} cannot be computed for enclosing element '{}'",
            current_name, kind_label, qname
        );
        return Err(
            DFDLError::sde(dfdl_types::SdeKind::ExpressionSyntax, &msg).into_suspension_retryable()
        );
    }
    Ok(())
}

/// Resolves the target `InfosetElement` from the active document or builder.
///
/// Queries `find_element_with_policy_checked` first (propagating `SchemaDefinition` and
/// `ArrayIndexOutOfRange` errors), falls back to `find_element_with_context` and
/// `builder.last_child_element()` for bare self-references, and filters out unpopulated
/// placeholder nodes unless they represent complex elements during unparsing.
///
/// # Arguments
///
/// - `path`: Raw AST `InfosetPath` used to detect bare `.` self-references.
/// - `norm`: Normalized `InfosetPath` for policy-checked and contextual lookups.
/// - `is_self_ref`: Whether the target denotes the currently evaluating element.
/// - `ctx`: Expression evaluation context providing `doc`, `builder`, `occurs_index`, and `schema`.
///
/// # Returns
///
/// `Ok(Some(&InfosetElement))` if a valid measurable element is found, or `Ok(None)` if
/// absent or still unpopulated.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::SchemaDefinition` or `DFDLErrorCode::ArrayIndexOutOfRange`
/// raised by `find_element_with_policy_checked`.
fn resolve_target_elem<'a>(
    path: &InfosetPath,
    norm: &InfosetPath,
    is_self_ref: bool,
    ctx: &ExprContext<'a>,
) -> DFDLResult<Option<dfdl_core::infoset::InfosetNodeRef<'a>>> {
    let val_opt = match ctx.find_node_with_policy_checked(norm, ctx.occurs_index, is_self_ref) {
        Ok(v) => v,
        Err(e)
            if e.is_fatal()
                || e.code == Some(dfdl_types::error::DFDLErrorCode::ArrayIndexOutOfRange) =>
        {
            return Err(e);
        }
        Err(_) => None,
    }
    .or_else(|| ctx.find_node_with_context(norm, ctx.occurs_index))
    .or_else(|| {
        if path.is_self_only() || matches!(norm.steps(), [s] if s.is_self()) {
            ctx.builder
                .and_then(|b| b.last_child_element())
                .map(dfdl_core::infoset::InfosetNodeRef::Tree)
                .or_else(|| {
                    ctx.arena.and_then(|arena| {
                        arena
                            .last_child_id()
                            .map(|id| dfdl_core::infoset::InfosetNodeRef::Arena { arena, id })
                    })
                })
        } else {
            None
        }
    })
    .filter(|elem| {
        elem.has_value()
            || elem.is_nil()
            || elem.is_empty_state()
            || elem.has_children()
            || elem.location().is_some()
            || (!ctx.is_parsing
                && ctx.schema.is_some_and(|sch| {
                    sch.find_term_by_path(norm)
                        .or_else(|| {
                            elem.name()
                                .and_then(|q| sch.find_term_by_name(&q.local_name))
                                .and_then(|id| sch.semantic_term(id))
                        })
                        .is_some_and(|t| matches!(&t.kind, SemanticTermKind::ComplexElement { .. }))
                }))
    });
    Ok(val_opt)
}

/// Attempts zero-allocation / fast-path length computation before invoking the unparser
/// measurement engine.
///
/// Handles four shortcut cases:
/// 1. Empty simple elements for `valueLength` without OVC/default/`escapeBlock="always"` yield `0`.
/// 2. String `valueLength` in `characters` (without pending truncation) counts UTF-16 code
///    units (when `utf16Width="fixed"`) or Unicode scalar values after applying escape rules.
/// 3. Recorded `elem.location` bit spans (when `textTrimKind` / `textPadKind` do not require
///    re-measuring trimmed/padded values for `valueLength`):
///    - Variable-width simple elements in `characters` delegate to `measure_var_width_scalar_chars`.
///    - Explicit-length complex elements for `valueLength` clamp to `max_child_end_bit - elem_start`
///      (excluding trailing element-unused bits) and round partial bytes up to whole octets.
///    - All other located elements convert `bit_len` directly via `bits_to_requested_units`.
///
/// # Arguments
///
/// - `target`: Bundled `LengthTarget` describing the element, term, encoding, and units.
/// - `ctx`: Expression evaluation context.
///
/// # Returns
///
/// `Some(DfdlValue::Long(len))` if a shortcut applies, or `None` to fall through to
/// `measure_dynamic_element_length` / `calc_elem_value_length_bits`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570136) (`utf16Width`)
/// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (`escapeBlock` schemes)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength`)
fn try_length_shortcut(
    target: &LengthTarget<'_>,
    ctx: &ExprContext<'_>,
) -> DFDLResult<Option<DfdlValue>> {
    let elem = target.elem;
    // Empty elements with OVC, defaults, or `generateEscapeBlock="always"` can emit non-zero bytes.
    let has_ovc_or_default = target.term.is_some_and(|t| {
        t.analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
            || t.default_value().is_some()
    });
    let has_always_esc_block = ctx
        .schema
        .zip(target.term)
        .and_then(|(s, t)| s.term_escape_scheme(t.id))
        .is_some_and(|s| {
            s.escape_kind == EscapeKind::EscapeBlock
                && s.generate_escape_block == GenerateEscapeBlock::Always
        });
    // Shortcut 1: truly empty non-nil simple element has value length 0 in all units.
    if target.fn_name == "valueLength"
        && !target.is_complex
        && elem.children.is_empty()
        && !matches!(elem.state, ElementState::Nil)
        && matches!(elem.state, ElementState::Empty)
        && !has_ovc_or_default
        && !has_always_esc_block
    {
        return Ok(Some(DfdlValue::Long(0)));
    }

    // Truncated unlocated strings must go through unparser measurement to apply length truncation.
    let needs_trunc_measure = target.fn_name == "valueLength"
        && elem.location.is_none()
        && target.term.is_some_and(|t| {
            t.framing.truncate_specified_length_string
                && matches!(
                    t.framing.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit
                )
        });
    // Shortcut 2: character `valueLength` of a string value can be counted directly from text
    // (applying escape scheme only when unlocated; parsed strings already retain raw/unescaped value).
    if target.req_units == LengthUnits::Characters
        && target.fn_name == "valueLength"
        && !needs_trunc_measure
    {
        if let ElementState::Value(DfdlValue::String(ref s)) = elem.state {
            let text = if elem.location.is_some() {
                s.clone()
            } else if let Some(t) = target.term {
                navigation::apply_escape_scheme_for_elem(s, ctx.schema, t, target.norm, Some(ctx))?
            } else {
                s.clone()
            };
            // Fixed-width UTF-16 counts 16-bit code units (surrogate pairs count as 2).
            let utf16_fixed = target.term.is_some_and(|t| {
                target
                    .enc
                    .is_fixed_utf16(t.framing.utf16_width == Utf16Width::Fixed)
            });
            let char_count = if utf16_fixed {
                text.encode_utf16().count()
            } else {
                text.chars().count()
            };
            return Ok(Some(DfdlValue::Long(char_count as i64)));
        }
    }

    // During `valueLength`, trimmed or padded values differ in length from their parsed
    // `elem.location` span because padding characters are included in `location` but excluded
    // from `valueLength`.
    let skip_location_shortcut = target.fn_name == "valueLength"
        && matches!(&elem.state, ElementState::Value(_))
        && target.term.is_some_and(|t| {
            t.framing.text_trim_kind != TextTrimKind::None
                || t.framing.text_pad_kind != TextPadKind::None
        });
    if skip_location_shortcut {
        return Ok(None);
    }

    // Shortcut 3: use recorded `(start_bit, bit_len)` location from parsing when available.
    let Some((elem_start, bit_len)) = elem.location else {
        return Ok(None);
    };
    let unit_bits = dfdl_core::encoding::encoding_char_width_bits(target.enc).max(1);
    let is_explicit_complex = target
        .term
        .is_some_and(|t| t.framing.length_kind == LengthKind::Explicit);
    // Variable-width scalar character counts cannot be derived by dividing `bit_len` by `unit_bits`.
    // For non-string scalars (numbers, booleans, calendars), Rust `Display` differs from formatted
    // wire text, so defer to `ContentLengthMeasurer` when available (`AUD-H11`).
    if target.req_units == LengthUnits::Characters && target.is_var_width && !target.is_complex {
        let is_non_string_val = matches!(
            &elem.state,
            ElementState::Value(v) if !matches!(v, DfdlValue::String(_))
        );
        if is_non_string_val && ctx.content_length_measurer.is_some() {
            return Ok(None);
        }
        return Ok(Some(DfdlValue::Long(measure_var_width_scalar_chars(
            target, bit_len, ctx,
        )?)));
    }

    // For `valueLength` of an explicit-length complex element, trailing unused space inside the
    // explicit box is excluded by stopping at the furthest child's end bit (`max_child_end_bit`).
    let eff_bits = if target.fn_name == "valueLength" && is_explicit_complex && target.is_complex {
        if elem.children.is_empty() {
            // A nilled complex element preserves its physical nil representation (`bit_len`),
            // whereas a non-nil complex element with no children has `0` value bits.
            if matches!(elem.state, ElementState::Nil) {
                bit_len
            } else {
                0
            }
        } else if let Some(max_end) = max_child_end_bit(&elem.children) {
            // Clamp child span within `[elem_start, elem_start + bit_len]` to guard against
            // non-contiguous or out-of-bounds synthetic child locations.
            if max_end >= elem_start && max_end <= elem_start.saturating_add(bit_len) {
                max_end.saturating_sub(elem_start)
            } else {
                bit_len
            }
        } else {
            bit_len
        }
    } else {
        bit_len
    };
    // Explicit complex elements with children round partial trailing bits up to whole bytes.
    let round_up = should_round_up_bytes(target, elem);
    Ok(Some(DfdlValue::Long(bits_to_requested_units(
        eff_bits,
        target.req_units,
        unit_bits,
        round_up,
    ))))
}

/// Returns `true` when byte-unit length conversion should round trailing partial bits upward.
///
/// Shared by both `try_length_shortcut` and `measure_dynamic_element_length` so located and
/// dynamically measured explicit-length complex elements agree on byte rounding (`AUD-H11`).
#[inline]
fn should_round_up_bytes(target: &LengthTarget<'_>, elem: &InfosetElement) -> bool {
    target
        .term
        .is_some_and(|t| t.framing.length_kind == LengthKind::Explicit)
        && !elem.children.is_empty()
}

/// Computes the character count of a variable-width scalar element from its infoset value
/// and optional padding bytes.
///
/// Variable-width encodings (e.g., UTF-8 or variable UTF-16) cannot convert bit length to
/// character length by constant division. This helper counts characters in the logical
/// value (or first `nilValue` token for `ElementState::Nil`, decoding DFDL character
/// entities) and, when evaluating `contentLength` on a padded element whose physical
/// `bit_len` exceeds `val_bits`, adds the number of pad characters fitting into the extra
/// bytes.
///
/// # Arguments
///
/// - `target`: Bundled `LengthTarget` for the scalar element.
/// - `bit_len`: Total recorded physical bit length of the element's content.
/// - `ctx`: Expression evaluation context.
///
/// # Returns
///
/// Character count as a non-negative `i64`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text padding)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements and `nilValue`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` / `dfdl:contentLength` in characters)
fn measure_var_width_scalar_chars(
    target: &LengthTarget<'_>,
    bit_len: usize,
    ctx: &ExprContext<'_>,
) -> DFDLResult<i64> {
    let val_bits = calc_elem_value_length_bits(target.elem, ctx.schema, target.norm, Some(ctx))?;
    // Count logical value characters (or decoded nil literal characters for nil elements).
    let val_chars = match &target.elem.state {
        ElementState::Value(DfdlValue::String(s)) => s.chars().count(),
        ElementState::Value(v) => alloc::format!("{}", v).chars().count(),
        // For nilled scalar elements, read the first precompiled `NilPlan::spec` alternative (`SIR-03`).
        ElementState::Nil => ctx
            .schema
            .zip(target.term)
            .and_then(|(s, t)| s.term_nil_plan(t.id))
            .map(|n| match &n.spec {
                dfdl_sir::semantic::CompiledNilSpec::LiteralValue(alts) => alts
                    .first()
                    .map(|a| match a.decoded_text.as_deref() {
                        Some(s) => s.chars().count(),
                        None => dfdl_core::properties::decode_dfdl_character_entities(&a.token)
                            .chars()
                            .count(),
                    })
                    .unwrap_or(0),
                dfdl_sir::semantic::CompiledNilSpec::LiteralCharacter(c) => {
                    usize::from(c.ch.is_some() || c.raw_byte.is_some())
                }
                dfdl_sir::semantic::CompiledNilSpec::LogicalValue(alts) => {
                    alts.first().map(|a| a.decoded.chars().count()).unwrap_or(0)
                }
                dfdl_sir::semantic::CompiledNilSpec::Absent
                | dfdl_sir::semantic::CompiledNilSpec::DeferredError(_) => 0,
            })
            .unwrap_or(0),
        _ => 0,
    };
    // For `contentLength`, include pad characters occupying `(bit_len - val_bits)` extra bytes.
    let total_chars = if target.fn_name == "contentLength"
        && bit_len > val_bits
        && target
            .term
            .is_some_and(|t| t.framing.text_pad_kind != TextPadKind::None)
    {
        let pad_char = ctx
            .schema
            .zip(target.term)
            .and_then(|(s, t)| s.term_text_format(t.id))
            .map_or(" ", |tf| tf.text_pad_char.as_str());
        // Clamp `pad_byte_len` to `>= 1` to guard against empty/zero-byte pad configuration.
        let pad_byte_len = navigation::encoded_text_byte_len(pad_char, &target.enc)?.max(1);
        let extra_bytes = (bit_len.saturating_sub(val_bits)) / 8;
        val_chars.saturating_add(extra_bytes.checked_div(pad_byte_len).unwrap_or(0))
    } else {
        val_chars
    };
    Ok(total_chars as i64)
}

/// Recursively finds the maximum 0-based ending bit offset across all descendant elements.
///
/// Walks `children` depth-first, combining each node's `location` `(start, len)` via
/// `start.saturating_add(len)` with any descendant end bits. Used by `try_length_shortcut`
/// to exclude trailing element-unused bits when computing `dfdl:valueLength` of an
/// explicit-length complex element.
///
/// # Arguments
///
/// - `children`: Child `InfosetNode` slice of a complex element.
///
/// # Returns
///
/// `Some(max_end_bit)` if at least one descendant has a recorded `location`, or `None` if
/// no descendant carries a bit location.
fn max_child_end_bit(children: &[dfdl_infoset::InfosetNode]) -> Option<usize> {
    let mut max_end: Option<usize> = None;
    for dfdl_infoset::InfosetNode::Element(c) in children {
        if let Some((s, l)) = c.location {
            let end = s.saturating_add(l);
            max_end = Some(max_end.map_or(end, |m| m.max(end)));
        }
        // Recurse so nested groups/complex children whose parent lacked a location still contribute.
        if let Some(sub) = max_child_end_bit(&c.children) {
            max_end = Some(max_end.map_or(sub, |m| m.max(sub)));
        }
    }
    max_end
}

/// Measures element content or value length dynamically using the unparser measurement engine.
///
/// Invoked when fast-path shortcuts cannot determine the length—for example on complex
/// elements without recorded parse locations, unparsed elements with alignment-dependent
/// bit offsets, padded/trimmed/truncated strings, hexBinary min-length padding, OVC
/// targets, or `escapeBlock` elements with `generateEscapeBlock="always"`.
///
/// # Arguments
///
/// - `target`: Bundled `LengthTarget` describing the element, term, units, and flags.
/// - `ctx`: Expression evaluation context supplying stream positions, caches, OVC map,
///   variable map, and registries.
///
/// # Returns
///
/// - `Ok(Some(DfdlValue::Long(len)))` when the measurement engine succeeds.
/// - `Ok(None)` when dynamic measurement does not apply (or fails non-fatally during parsing)
///   so the caller can fall back to `calc_elem_value_length_bits`.
///
/// # Errors
///
/// - Returns a retryable unparse suspension error if unparsing a complex element whose
///   content depends on bit alignment (`term_content_depends_on_bit_offset`) before its
///   `unparsed_start_bits` entry is known.
/// - Propagates suspension-retryable errors and any measurement error encountered while
///   unparsing (`!ctx.is_parsing`).
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Unparsing and forward suspensions)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength` and `dfdl:contentLength`)
fn measure_dynamic_element_length(
    target: &LengthTarget<'_>,
    ctx: &ExprContext<'_>,
) -> DFDLResult<Option<DfdlValue>> {
    let elem = target.elem;
    // Determine the 0-based starting bit offset for alignment-sensitive unparse measurement.
    let start_bit_off_opt = if let Some((s, _)) = elem.location {
        Some(s)
    } else if target.is_self_ref {
        ctx.current_bit_pos
    } else if let Some(usb) = ctx.unparsed_start_bits {
        navigation::lookup_path_map(usb, target.norm, ctx).copied()
    } else {
        None
    };
    // During unparsing, suspend forward length queries on alignment-sensitive complex elements
    // until their actual start bit offset has been recorded.
    if start_bit_off_opt.is_none()
        && !ctx.is_parsing
        && ctx.unparsed_start_bits.is_some()
        && target.is_complex
    {
        if let (Some(sch), Some(t)) = (ctx.schema, target.term) {
            if sch.term_content_depends_on_bit_offset(t.id) {
                return Err(DFDLError::unparse_static(dfdl_types::UnparseKind::General,
                    "Unparse Error: Forward contentLength/valueLength awaits target element start bit offset",
                )
                .into_suspension_retryable());
            }
        }
    }
    let start_bit_off = start_bit_off_opt.unwrap_or(0);
    // Preserve caller array occurrence index for self-references; otherwise extract any
    // explicit 1-based `[idx]` predicate on the final path step (defaulting to `1`).
    let (target_occurs_idx, target_in_array) = if target.is_self_ref {
        (ctx.occurs_index, ctx.in_array_context)
    } else if let Some(idx) = target.norm.last_step().and_then(|s| s.index_predicate) {
        (idx, true)
    } else {
        (1, false)
    };
    // `contentLength` includes element unused space; `valueLength` excludes it.
    let include_unused = target.fn_name == "contentLength";
    let use_char_measure =
        target.req_units == LengthUnits::Characters && target.is_var_width && !target.is_complex;
    let unit_bits = dfdl_core::encoding::encoding_char_width_bits(target.enc).max(1);

    // Branch 1: complex elements (or elements with children) are measured recursively via
    // the injected `ContentLengthMeasurer` (supplied by `dfdl-unparser`).
    if !elem.children.is_empty() || target.is_complex {
        if let (Some(sch), Some(measurer)) = (ctx.schema, ctx.content_length_measurer) {
            let arena_doc = if ctx.doc.is_none() {
                ctx.arena.map(|a| a.to_document()).transpose()?
            } else {
                None
            };
            match measurer.measure_element_content_bits(&crate::context::MeasurementRequest {
                schema: sch,
                doc: ctx.doc.or(arena_doc.as_ref()),
                elem,
                path: target.norm,
                vmap: ctx.variable_map,
                cache: ctx.content_length_cache,
                include_element_unused: include_unused,
                start_bit_offset: start_bit_off,
                occurs_index: target_occurs_idx,
                in_array_context: target_in_array,
                ovc_values: ctx.ovc_values,
                unparsed_start_bits: ctx.unparsed_start_bits,
                in_scope_namespaces: ctx.in_scope_namespaces,
                function_registry: ctx.function_registry,
                layer_registry: ctx.layer_registry,
                limits: ctx.limits,
                nesting_depth: ctx.nesting_depth,
                active_measure: ctx.active_measure,
            }) {
                Ok(bits) => {
                    let round_up = should_round_up_bytes(target, elem);
                    return Ok(Some(DfdlValue::Long(bits_to_requested_units(
                        bits,
                        target.req_units,
                        unit_bits,
                        round_up,
                    ))));
                }
                // Propagate fatal errors, suspensions, and unparse errors; during parse, allow fallback on non-fatal misses.
                Err(e) if e.is_fatal() || e.is_suspension_retryable() || !ctx.is_parsing => {
                    return Err(e);
                }
                Err(_) => {}
            }
        }
    }

    // Branch 2: simple elements whose physical/character length is affected by framing,
    // padding, truncation, OVC, hexBinary facet padding, or mandatory escape blocks.
    let needs_trunc_measure = target.fn_name == "valueLength"
        && elem.location.is_none()
        && target.term.is_some_and(|t| {
            t.framing.truncate_specified_length_string
                && matches!(
                    t.framing.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit
                )
        });
    let has_always_esc_block = ctx
        .schema
        .zip(target.term)
        .and_then(|(s, t)| s.term_escape_scheme(t.id))
        .is_some_and(|s| {
            s.escape_kind == EscapeKind::EscapeBlock
                && s.generate_escape_block == GenerateEscapeBlock::Always
        });
    let target_has_ovc = target.term.is_some_and(|t| {
        t.analysis
            .local_effects
            .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
    });

    if target.fn_name == "contentLength"
        || use_char_measure
        || needs_trunc_measure
        || target_has_ovc
        || has_always_esc_block
    {
        if let (Some(sch), Some(t), Some(measurer)) =
            (ctx.schema, target.term, ctx.content_length_measurer)
        {
            // `xs:hexBinary` with `minLength`/`length` facets zero-pads unparsed output to that length.
            let is_hex_padded = t.simple_type() == Some(dfdl_infoset::DfdlSimpleType::HexBinary)
                && t.validation()
                    .and_then(|v| v.constraints.as_deref())
                    .and_then(|c| c.facets.as_ref())
                    .is_some_and(|f| f.min_length.is_some() || f.length.is_some());
            // Gate measurement to terms that actually require schema-aware rendering.
            let should_measure = use_char_measure
                || needs_trunc_measure
                || t.analysis
                    .local_effects
                    .contains(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                || t.framing.text_output_min_length > 0
                || t.framing.length_kind == LengthKind::Explicit
                || t.framing.length_kind == LengthKind::Prefixed
                || t.framing.length_kind == LengthKind::Implicit
                || t.framing.text_pad_kind != TextPadKind::None
                || is_hex_padded
                || has_always_esc_block
                || matches!(elem.state, ElementState::Empty | ElementState::Nil);
            if should_measure {
                let arena_doc = if ctx.doc.is_none() {
                    ctx.arena.map(|a| a.to_document()).transpose()?
                } else {
                    None
                };
                let meas_req = crate::context::MeasurementRequest {
                    schema: sch,
                    doc: ctx.doc.or(arena_doc.as_ref()),
                    elem,
                    path: target.norm,
                    vmap: ctx.variable_map,
                    cache: ctx.content_length_cache,
                    include_element_unused: include_unused,
                    start_bit_offset: start_bit_off,
                    occurs_index: target_occurs_idx,
                    in_array_context: target_in_array,
                    ovc_values: ctx.ovc_values,
                    unparsed_start_bits: ctx.unparsed_start_bits,
                    in_scope_namespaces: ctx.in_scope_namespaces,
                    function_registry: ctx.function_registry,
                    layer_registry: ctx.layer_registry,
                    limits: ctx.limits,
                    nesting_depth: ctx.nesting_depth,
                    active_measure: ctx.active_measure,
                };
                // Decode rendered bytes for variable-width character counts; otherwise convert bit lengths.
                let meas_res = if use_char_measure {
                    measurer
                        .measure_element_content_chars(&meas_req)
                        .map(|c| c as i64)
                } else {
                    measurer
                        .measure_element_content_bits(&meas_req)
                        .map(|bits| {
                            bits_to_requested_units(bits, target.req_units, unit_bits, false)
                        })
                };
                match meas_res {
                    Ok(res_len) => return Ok(Some(DfdlValue::Long(res_len))),
                    // Propagate fatal errors, suspensions, and unparse failures; ignore non-fatal parse misses.
                    Err(e) if e.is_fatal() || e.is_suspension_retryable() || !ctx.is_parsing => {
                        return Err(e);
                    }
                    Err(_) => {}
                }
            }
        }
    }

    Ok(None)
}
