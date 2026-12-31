//! Term-level framing, statement, occurrence, and choice-dispatch capability checks.


use crate::types::{
    NodeId, OccursCountKind, ParseUnparsePolicy,
};
use dfdl_core::io::traits::BitOrder;

use super::super::analysis::EffectFlags;
use super::super::choice::{ChoiceParseDispatch, ChoicePlan};
use super::super::codec::PhysicalCodecPlan;
use super::super::expr_plan::ExprOrigin;
use super::super::framing::{ContentBoundary, DelimiterKind};
use super::super::lowering::{SemanticTerm, SemanticTermKind};

/// Maximum fixed element occurrences permitted by the native Cranelift JIT backend
/// for scalar elements (`SimpleElement`).
///
/// Expressed as a 1-based element cardinality cap; arrays with `minOccurs == maxOccurs` above
/// this threshold fall back to the interpreter to bound unrolled/looped JIT codegen and stack use.
///
/// # Normative References
///
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
const JIT_MAX_SCALAR_ARRAY: usize = 65_536;
/// Maximum fixed element occurrences permitted by the native Cranelift JIT backend
/// for complex elements (`ComplexElement`).
///
/// Expressed as a 1-based element cardinality cap; complex arrays incur nested frame/slot layout
/// overhead in JIT code generation and are capped more tightly than scalar arrays.
///
/// # Normative References
///
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
const JIT_MAX_COMPLEX_ARRAY: usize = 64;


use super::{is_direct_dispatch_key_ast, is_string_wrapped_dispatch_key_ast};
use super::types::*;
use super::walker::WalkState;

/// Validates term-level properties, framing, statements, and element multiplicity shared across
/// all restricted execution profiles (`PortableBinaryValidator`, `NativeJitDecoder`,
/// `NativeJitEncoder`).
///
/// Enforces static `byteOrder`/`encoding`/`length`, absence of layers, escape schemes, asserts,
/// discriminators, variables, hidden groups, trailing skips, terminators, `parseUnparsePolicy`
/// asymmetries, and profile-specific rules for initiators, facets, bit order, and array bounds.
///
/// # Arguments
///
/// * `term` - Lowered [`SemanticTerm`] being validated.
/// * `allow_framing` - `true` for element terms (where initiators and leading skips may be
///   checked), `false` for non-element terms (sequences, choices, group refs) which reject all
///   separators, initiators, and leading skip bits.
/// * `is_choice_branch_root` - `true` when `term` is the direct root of a `Choice` branch;
///   controls JIT 1-byte static initiator eligibility and forbids repeated validator branch roots.
/// * `state` - Shared mutable traversal state receiving diagnostics on failure.
///
/// # Returns
///
/// `true` if `term` satisfies all common profile constraints; `false` after pushing exactly one
/// [`CapabilityDiagnostic`] onto `state.reasons`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Asserts)
/// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Discriminators)
/// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) (Variables)
/// - [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088) (Escape Schemes)
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Nillable Elements)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Representation Properties)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Skips, Delimiters)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (`dfdlx:layer`)
pub(super) fn check_common_term(
    term: &SemanticTerm,
    allow_framing: bool,
    is_choice_branch_root: bool,
    state: &mut WalkState<'_>,
) -> bool {
    let label = term.name.local_name.as_str();
    let analysis = &term.analysis;
    let framing = &term.framing;
    let sf = term.stmt_flags;

    // Restricted profiles require statically known byte order, encoding, and length properties
    // rather than runtime XPath expressions.
    // Restricted profiles only support static byte order (`bigEndian` or `littleEndian`).
    // Dynamic expressions like `{ ../endian }` are rejected upfront.
    if framing.has_dynamic_byte_order {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("byteOrder"),
        );
        return false;
    }
    // Restricted profiles require static `dfdl:encoding` expressions cannot change per-occurrence.
    if framing.has_dynamic_encoding {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("encoding"),
        );
        return false;
    }
    // Dynamic `dfdl:length` expressions (for example `{ ../len }`) prevent static offset layout.
    if framing.has_dynamic_length {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::DynamicPropertyOrExpression("length"),
        );
        return false;
    }
    // `dfdlx:layer` stream transformations require full interpreter layer orchestration.
    if analysis.local_effects.contains(EffectFlags::HAS_LAYER) {
        state.push_reason(term.id, label, UnsupportedReason::LayerTransformUnsupported);
        return false;
    }
    // `dfdl:escapeSchemeRef` is only supported by the full text/unparser engine.
    if framing.has_escape_scheme {
        state.push_reason(term.id, label, UnsupportedReason::EscapeSchemeUnsupported);
        return false;
    }
    // Reject any local or propagated DFDL assert/discriminator statements.
    // Check both raw `stmt_flags` and lowered `local_effects` so inherited/nested flags are caught.
    if sf.has_pattern_asserts()
        || sf.has_expr_asserts()
        || sf.has_pattern_discriminator()
        || sf.has_expr_discriminator()
        || analysis
            .local_effects
            .contains(EffectFlags::HAS_ASSERTS_OR_DISCRIMINATORS)
    {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("assert/discriminator"),
        );
        return false;
    }
    // Reject any DFDL variable mutation or scoped variable instance creation.
    // Variable state threading is incompatible with stateless validation and JIT codegen.
    if sf.has_set_variables()
        || sf.has_new_variable_instances()
        || analysis.local_effects.intersects(
            EffectFlags::NONE
                .union(EffectFlags::HAS_SET_VARIABLE)
                .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE),
        )
    {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("variables"),
        );
        return false;
    }
    // Trailing skip bits and terminators break fixed-offset layout assumptions.
    // (`leading_skip_bits` is checked separately below based on element vs group context.)
    if framing.trailing_skip_bits > 0 || !framing.terminator.is_none() {
        state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
        return false;
    }
    // Hidden groups (`dfdl:hiddenGroupRef`) require infoset omission and IVC/OVC handling.
    if framing.is_hidden {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("hiddenGroupRef"),
        );
        return false;
    }
    // Asymmetric parse-only or unparse-only policies are handled exclusively by FullInterpreter.
    if framing.parse_unparse_policy != ParseUnparsePolicy::Both {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("parseUnparsePolicy"),
        );
        return false;
    }
    // Cranelift JIT backends do not implement `dfdlx:repType` logical/wire translation.
    if state.is_jit() && analysis.local_effects.contains(EffectFlags::HAS_REP_TYPE) {
        state.push_reason(
            term.id,
            label,
            UnsupportedReason::UnsupportedStatement("repType"),
        );
        return false;
    }
    // Non-element terms (`allow_framing == false`) disallow separators, initiators, and leading
    // skips; element terms (`allow_framing == true`) disallow separators (sequences handle them).
    if !allow_framing {
        // Group refs, sequences, choices, and choice branch roots cannot introduce extra framing.
        if !framing.separator.is_none()
            || !framing.initiator.is_none()
            || framing.leading_skip_bits > 0
        {
            state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
            return false;
        }
    } else if !framing.separator.is_none() {
        // Only sequence model groups may define `dfdl:separator`; reject stray separators on elements.
        state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
        return false;
    }

    // PortableBinaryValidator enforces supported XSD restriction facets (enumerations/ranges
    // only; regex patterns, string length, digit facets, and unions are rejected).
    if !state.is_jit() {
        if let SemanticTermKind::SimpleElement {
            simple_type,
            validation,
            ..
        } = &term.kind
        {
            // Inspect lowered validation constraints when present; JIT skips facet validation here.
            let has_unsupported_facets = validation.constraints.as_deref().is_some_and(
                super::super::validation::LoweredValidationConstraints::has_unsupported_simple_facets,
            );
            if has_unsupported_facets {
                state.push_reason(
                    term.id,
                    label,
                    UnsupportedReason::UnsupportedSimpleType(*simple_type),
                );
                return false;
            }
        }
    }

    // Perform element-specific checks (occurrence multiplicity, nil handling, valueCalc,
    // bit order, content boundary, and element initiator rules).
    if let Some((occ, is_nillable, is_complex)) = match &term.kind {
        // Scalar leaf element (`is_complex = false`).
        SemanticTermKind::SimpleElement {
            is_nillable,
            occurrence,
            ..
        } => Some((occurrence, *is_nillable, false)),
        // Complex container element (`is_complex = true`).
        SemanticTermKind::ComplexElement {
            is_nillable,
            occurrence,
            ..
        } => Some((occurrence, *is_nillable, true)),
        // Sequences, choices, and group refs do not carry element occurrence/valueCalc rules here.
        _ => None,
    } {
        // Only singular (`1..1`) or statically fixed-count arrays (`minOccurs == maxOccurs > 1`
        // with `Fixed` or `Implicit` occursCountKind) are eligible.
        let count_ok = if occ.min_occurs == 1 && occ.max_occurs == Some(1) {
            // Scalar singleton element (cardinality 1).
            Some(1usize)
        } else if occ.min_occurs > 1
            && occ.max_occurs == Some(occ.min_occurs)
            && matches!(
                occ.occurs_count_kind,
                OccursCountKind::Fixed | OccursCountKind::Implicit
            )
        {
            // Statically sized fixed array where lower and upper XSD bounds match exactly.
            Some(occ.min_occurs)
        } else {
            // Variable, unbounded, parsed, or expression-driven multiplicity cannot use fixed layout.
            None
        };
        // Reject `nillable="true"` elements because nil representation / nil-value checks are
        // outside the restricted fixed-layout contract.
        if is_nillable {
            state.push_reason(term.id, label, UnsupportedReason::NillableUnsupported);
            return false;
        }
        // Reject optional (`minOccurs=0`), unbounded (`maxOccurs=None`), or expression-counted arrays.
        let Some(count) = count_ok else {
            state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
            return false;
        };
        if state.is_jit() {
            // Enforce JIT array cardinality caps separately for complex vs scalar elements.
            let cap = if is_complex {
                JIT_MAX_COMPLEX_ARRAY
            } else {
                JIT_MAX_SCALAR_ARRAY
            };
            if count > cap {
                state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
                return false;
            }
            // Repeated scalar elements cannot carry per-occurrence leading skip bits on either
            // JIT or PortableValidator (avoids non-uniform stride divergence, `AUD-02`).
            if count > 1 && !is_complex && framing.leading_skip_bits > 0 {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
        } else {
            if count > 1 && is_choice_branch_root {
                // Portable validator requires a singular element at direct choice branch roots.
                state.push_reason(term.id, label, UnsupportedReason::VariableOrDynamicOccurs);
                return false;
            }
            if count > 1 && !is_complex && framing.leading_skip_bits > 0 {
                state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
                return false;
            }
        }

        // Reject `dfdl:inputValueCalc` and `dfdl:outputValueCalc` computed elements.
        if analysis.local_effects.intersects(
            EffectFlags::NONE
                .union(EffectFlags::HAS_OUTPUT_VALUE_CALC)
                .union(EffectFlags::HAS_INPUT_VALUE_CALC),
        ) {
            state.push_reason(
                term.id,
                label,
                UnsupportedReason::DynamicPropertyOrExpression("valueCalc"),
            );
            return false;
        }
        // Cranelift JIT requires MSB-first bit numbering across all elements.
        if state.is_jit() && framing.bit_order != BitOrder::MostSignificantBitFirst {
            state.push_reason(term.id, label, UnsupportedReason::UnsupportedByteOrBitOrder);
            return false;
        }
        // Allow `Implicit` and inherited `ExplicitUnspecified` on complex elements; fail-closed on
        // explicit-length complex elements (`FixedBits`, `FixedChars`, `ExplicitExpr`, etc.) (`AUD-02`).
        let boundary_ok = if is_complex {
            matches!(
                framing.content_boundary,
                ContentBoundary::Implicit | ContentBoundary::ExplicitUnspecified
            )
        } else {
            matches!(
                framing.content_boundary,
                ContentBoundary::FixedBits(_)
                    | ContentBoundary::FixedChars(_)
                    | ContentBoundary::ExplicitUnspecified
                    | ContentBoundary::Implicit
            )
        };
        if !boundary_ok {
            state.push_reason(
                term.id,
                label,
                UnsupportedReason::UnsupportedLengthKind(framing.length_kind),
            );
            return false;
        }
        // Initiators are forbidden everywhere except singular JIT choice-branch roots carrying a
        // 1-byte static delimiter (used for sequential choice tag matching).
        let init_ok = match framing.initiator {
            DelimiterKind::None => true,
            DelimiterKind::Static(sd_id) => {
                if state.is_jit() {
                    // Only a singular direct choice branch root with a 1-byte static initiator is
                    // accepted by `dfdl-jit` sequential tag dispatch.
                    count == 1
                        && is_choice_branch_root
                        && state
                            .schema
                            .static_delim(sd_id)
                            .is_some_and(|sd| sd.raw.len() == 1)
                } else {
                    false
                }
            }
            // Dynamic initiator expressions require runtime delimiter scanning.
            DelimiterKind::Dynamic => false,
        };
        if !init_ok {
            state.push_reason(term.id, label, UnsupportedReason::UnalignedFramingOrSkip);
            return false;
        }
    }

    true
}


pub(super) fn check_choice_dispatch_validator(
    term_id: NodeId,
    choice_plan: &ChoicePlan,
    state: &mut WalkState<'_>,
) -> bool {
    let disallow_coercion = state.schema.tunables().disallow_expression_result_coercion;
    match &choice_plan.parse_dispatch {
        ChoiceParseDispatch::Direct {
            exact_keys,
            is_constant_dispatch_key,
            lookahead,
            ..
        } => {
            // Reject constant dispatch keys because branch selection cannot vary with input data.
            if *is_constant_dispatch_key {
                return false;
            }
            // Validator compares dispatch tags as canonical `i128` integers; reject non-canonical keys (`AUD-H04`).
            if !exact_keys.keys().all(|k| {
                let t = k.trim();
                t.parse::<i128>().is_ok_and(|v| alloc::format!("{v}") == t)
            }) {
                return false;
            }
            // Fast lookahead dispatch needs no AST path traversal at runtime, but must respect
            // `disallow_expression_result_coercion` (`AUD-M07`).
            if let Some(la) = lookahead {
                return !disallow_coercion || la.cast_to_string;
            }
            // Otherwise require a fully parsed `ChoiceDispatchKey` expression referencing exactly
            // one previously parsed single-target integer infoset node (`AUD-H04`).
            state
                .schema
                .expr_plan(term_id)
                .into_iter()
                .flat_map(|ep| ep.expr_ids.iter().copied())
                .filter_map(|eid| state.schema.expr_entry(eid))
                .find(|entry| entry.origin == ExprOrigin::ChoiceDispatchKey)
                .is_some_and(|entry| {
                    let deps = &entry.deps;
                    // Reject `dfdlx:repType` dispatch targets because `PortableValidator` retains
                    // raw physical wire codes rather than mapped logical enum labels (`AUD-H02`).
                    let target_is_int = deps
                        .path_refs
                        .first()
                        .and_then(|pr| pr.target_nodes.first().copied())
                        .and_then(|nid| state.schema.semantic_term(nid))
                        .is_some_and(|t| {
                            matches!(
                                &t.kind,
                                SemanticTermKind::SimpleElement {
                                    codec: PhysicalCodecPlan::BinaryStandardInt { .. },
                                    ..
                                }
                            )
                        });
                    let ast_ok = entry.ast.as_ref().is_some_and(|ast| {
                        if disallow_coercion {
                            is_string_wrapped_dispatch_key_ast(ast)
                        } else {
                            is_direct_dispatch_key_ast(ast)
                        }
                    });
                    // Verify static analyzability: parsed AST, backward-only dependency, zero
                    // unknown/unparsed subexpressions, and unambiguous single-target integer reference.
                    entry.parsed
                        && !deps.has_forward_path_dep
                        && !deps.has_unknown_path_dep
                        && !deps.has_unparsed_subexpr
                        && deps.path_refs.len() == 1
                        && deps
                            .path_refs
                            .first()
                            .is_some_and(|pr| pr.target_nodes.len() == 1)
                        && target_is_int
                        && ast_ok
                })
        }
        // Sequential speculative branch parsing is unsupported on PortableBinaryValidator.
        ChoiceParseDispatch::Sequential { .. } => false,
    }
}

