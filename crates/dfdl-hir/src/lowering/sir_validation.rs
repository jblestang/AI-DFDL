//! Post-lowering Semantic IR validation (`validate_sir_semantic_parts`).
//!
//! Lives in `lowering/` rather than `ir/validation.rs` so the foundational `ir` module stays
//! decoupled from post-lowering `dfdl-sir` execution plans (`FramingPlan`, `PhysicalCodecPlan`,
//! `TermAnalysis`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Tunable Limits)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Skip & Alignment Multiples)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberRep="zoned"`)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)

use dfdl_types::error::{DFDLError, DFDLResult};

use crate::ir::validation::{validate_initiated_content_child, HirValidationView};
use crate::ir::{
    AlignmentKind, CompiledSchema, CompiledType, Representation, TermKind, TextNumberRep,
};

/// Validates post-lowering Semantic IR constraints (skip bounds, text alignment multiples,
/// `textNumberRep="zoned"` float restrictions, and initiated-content representation) using the
/// already-lowered `SemanticSchema` without rebuilding SIR plans.
///
/// # Architectural Rationale
///
/// Unlike local HIR checks in `validate_hir_view`, these constraints require resolved SIR plans:
/// - `leadingSkip` / `trailingSkip` bit totals live in `FramingPlan` after unit conversion.
/// - Effective representation (`Text` vs. `Binary` vs. `RepType`) and `TextNumber` plan details
///   are finalized in `PhysicalCodecPlan`.
/// - `Sequence` `initiatedContent="yes"` checks only apply to members with `has_representation == true`
///   in `TermAnalysis` (non-represented `inputValueCalc` or empty-framing members are skipped),
///   whereas `Choice` `initiatedContent="yes"` is validated in HIR because direct `inputValueCalc`
///   branches are disallowed regardless.
///
/// # Arguments
///
/// - `hir`: Validated High-Level IR `CompiledSchema` containing tunables and raw terms.
/// - `semantic`: Lowered `SemanticSchema` holding `FramingPlan`, `PhysicalCodecPlan`, and `TermAnalysis`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::InternalInvariant` if a `FramingPlan` slot is missing, or
/// `DFDLErrorKind::SchemaDefinition` if any tunable limit or semantic constraint is violated.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Tunable Limits)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Skip & Alignment Multiples)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textNumberRep="zoned"`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
pub(crate) fn validate_sir_semantic_parts(
    hir: &CompiledSchema,
    semantic: &dfdl_sir::semantic::SemanticSchema,
) -> DFDLResult<()> {
    // Wrap the finalized `CompiledSchema` slices in the same `HirValidationView` abstraction
    // so `GroupRef` traversal in `validate_initiated_content_child` reuses one shared code path.
    let view = HirValidationView::new(hir.root_element_id(), hir.terms());
    // Sweep every term in the lowered HIR table alongside its computed SIR `FramingPlan`,
    // `PhysicalCodecPlan`, and `TermAnalysis` slots to enforce post-lowering semantic invariants.
    for term in view.terms() {
        // Every term in a lowered SemanticSchema must have a corresponding FramingPlan entry;
        // a missing slot indicates a lowering compiler bug rather than a user schema error.
        let framing = semantic.framing_plan(term.id).ok_or_else(|| {
            DFDLError::internal_invariant_static(
                "Internal SIR invariant error: missing FramingPlan slot",
            )
        })?;
        // Enforce the `maxSkipLengthInBytes` tunable on resolved leading/trailing skips
        // (converting bit counts up to whole bytes via `div_ceil(8)`).
        // Notice `dfdl:leadingSkip` and `dfdl:trailingSkip` may have been authored in bits or bytes;
        // `framing_plan` already canonicalized them into bit counts before this check.
        let lead_bytes = framing.leading_skip_bits.div_ceil(8);
        let trail_bytes = framing.trailing_skip_bits.div_ceil(8);
        if lead_bytes > hir.max_skip_length_in_bytes()
            || trail_bytes > hir.max_skip_length_in_bytes()
        {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::InvalidPropertyRange,
                "Tunable Limit Exceeded Error: leadingSkip or trailingSkip exceeds max_skip_length_in_bytes",
            ));
        }

        match &term.kind {
            TermKind::Element(elem) => {
                // Alignment-multiple and zoned-decimal checks apply strictly to simple-type elements;
                // complex elements use container framing whose child alignment is checked independently.
                if matches!(elem.type_ir, CompiledType::Simple(_)) {
                    let codec_opt = semantic.codec_plan(term.id);
                    // Consult the lowered `PhysicalCodecPlan` instead of raw properties because
                    // complex property precedence or `repType` inheritance may determine effective text vs binary.
                    let is_eff_text = codec_opt
                        .is_some_and(|c| c.effective_representation() == Representation::Text);
                    // Enforce mandatory text alignment (MTA) divisibility when ALL of the following hold:
                    // 1. Effective codec representation is Text.
                    // 2. Alignment was explicitly specified (not `alignment="implicit"`).
                    // 3. Element is physically represented (no `dfdl:inputValueCalc`).
                    // 4. Element does not delegate its physical layout to a `dfdlx:repType`.
                    // 5. Framing alignment uses Automatic kind and explicit `Bits` units.
                    if is_eff_text
                        && !term.properties.is_alignment_implicit()
                        && term.properties.input_value_calc_prop.is_none()
                        && !matches!(
                            codec_opt,
                            Some(dfdl_sir::semantic::PhysicalCodecPlan::RepType { .. })
                        )
                        && term.properties.rep_type().is_none()
                        && framing.alignment_kind == AlignmentKind::Automatic
                    {
                        let mta = dfdl_core::encoding::encoding_mandatory_alignment_bits(
                            &term.properties.encoding,
                        );
                        // E.g. UTF-16 (MTA=16 bits) cannot have an explicit alignment of 8 bits,
                        // whereas 16 or 32 bits satisfies divisibility (`framing.alignment_bits % mta == 0`).
                        if !framing.alignment_bits.is_multiple_of(mta) {
                            return Err(DFDLError::sde(
                                dfdl_types::SdeKind::IncompatiblePropertyForType,
                                &alloc::format!(
                                    "Schema Definition Error: The given alignment ({} bits) must be a multiple of the encoding specified alignment ({} bits)",
                                    framing.alignment_bits, mta
                                ),
                            ));
                        }
                    }
                    // Zoned decimal (`textNumberRep="zoned"`) stores trailing/overpunched sign nibbles
                    // in fixed-point decimal representation and is forbidden on IEEE floats/doubles.
                    // Skip non-represented IVC elements that never invoke a text number codec.
                    if term.properties.input_value_calc_prop.is_none() {
                        if let Some(dfdl_sir::semantic::PhysicalCodecPlan::TextNumber {
                            simple_type:
                                st @ (dfdl_infoset::DfdlSimpleType::Float
                                | dfdl_infoset::DfdlSimpleType::Double),
                            rep: TextNumberRep::Zoned,
                            ..
                        }) = codec_opt
                        {
                            return Err(DFDLError::sde(
                                dfdl_types::SdeKind::InvalidZonedConfig,
                                &alloc::format!(
                                    "Schema Definition Error: textNumberRep=\"zoned\" is not allowed for {:?}",
                                    st
                                ),
                            ));
                        }
                    }
                }
            }
            TermKind::Sequence(seq) => {
                // Under `initiatedContent="yes"`, validate every sequence member that has representation.
                // Checked in SIR (rather than HIR) because determining `has_representation` for nested
                // empty/IVC-only sequences requires resolved `TermAnalysis` dataflow computed during lowering.
                if term.properties.initiated_content {
                    for member_id in &seq.members {
                        // Members with `has_representation == false` (e.g. `inputValueCalc` or empty
                        // hidden groups) do not consume initiator delimiters in DFDL §14.2.1.
                        if semantic
                            .term_analysis(*member_id)
                            .is_some_and(|a| a.has_representation)
                        {
                            validate_initiated_content_child(&view, *member_id, "Sequence")?;
                        }
                    }
                }
            }
            // Choice initiatedContent was already validated in HIR (`validate_choice_term`);
            // GroupRefs carry no independent semantic constraints here.
            TermKind::Choice(_) | TermKind::GroupRef(_) => {}
        }
    }
    Ok(())
}
