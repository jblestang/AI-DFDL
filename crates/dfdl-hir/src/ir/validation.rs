//! Structural HIR and post-lowering SIR validation routines.
//!
//! Extracted from `builder` so `ir::schema` can validate `CompiledSchemaParts` without
//! introducing an `ir <-> builder` module cycle.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Definition Errors)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Occurs Count Properties)

use alloc::vec::Vec;

use dfdl_core::util::try_push;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

use crate::ir::{CompiledElement, CompiledSchema, CompiledTerm, LengthKind, NodeId, TermKind};

/// Returns `true` if a single delimiter token can match the empty string.
///
/// Specifically, accepts an empty string or a concatenation consisting exclusively of
/// DFDL `%ES;` (empty string) and `%WSP*;` (zero-or-more whitespace) character entities.
/// Compound tokens like `%ES;foo` or `%WSP+;%ES;` return `false` because they always require at
/// least one character (`foo` or whitespace) to match on the stream.
///
/// # Arguments
///
/// - `tok`: Whitespace-delimited token from a DFDL delimiter list (`dfdl:initiator`, etc.).
///
/// # Returns
///
/// `true` if `tok` can match zero characters on the input stream; `false` if it always
/// requires at least one character/byte.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL Character Entities)
fn is_empty_only_delim_token(tok: &str) -> bool {
    let mut rest = tok;
    // Empty slice trivially matches 0 characters.
    if rest.is_empty() {
        return true;
    }
    // Greedily strip repeated `%ES;` or `%WSP*;` entities; any remaining non-empty character or
    // non-nullable entity (e.g. `%WSP+;`, `%SP;`) proves the token always consumes >= 1 character.
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("%ES;") {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("%WSP*;") {
            rest = r;
        } else {
            // Remaining suffix requires at least one literal character or mandatory whitespace.
            return false;
        }
    }
    true
}

/// Validates a child term of a Sequence or Choice that specifies `dfdl:initiatedContent="yes"`.
///
/// Follows `GroupRef` chains up to `MAX_COMPILE_GRAPH_DEPTH` to find the effective `dfdl:initiator`
/// and target term. Under DFDL `initiatedContent="yes"`:
/// - Members that have `dfdl:inputValueCalc` (no physical representation) are skipped.
/// - Otherwise, the child (or its resolved `GroupRef` target) must specify a non-empty
///   `dfdl:initiator` that cannot match zero-length data (e.g., no `%ES;` or `%WSP*;` tokens).
/// - Nillable target elements must not use `nilValueDelimiterPolicy="none"` or `"terminator"`,
///   because the initiator is required to distinguish initiated branches/members.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view.
/// - `child_id`: `NodeId` of the Sequence member or Choice branch.
/// - `parent_kind`: Diagnostic label (`"Sequence"` or `"Choice"`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if the initiator is missing, matches empty/zero-length
/// data, or conflicts with `nilValueDelimiterPolicy`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`nilValueDelimiterPolicy`)
fn validate_initiated_content_child(
    view: &HirValidationView<'_>,
    child_id: NodeId,
    parent_kind: &str,
) -> DFDLResult<()> {
    // Elements with `dfdl:inputValueCalc` on the direct child have no physical representation.
    // Record this before walking `GroupRef`s so a child element's own IVC short-circuits cleanly;
    // note that `Choice` checks (`validate_choice_term`) already rejected direct IVC branches earlier.
    let direct_ivc = view
        .get_term(child_id)
        .is_some_and(|t| t.properties.input_value_calc_prop.is_some());
    // Traversal state while dereferencing optional `GroupRef` chains:
    // - `cur_id` advances along `TermKind::GroupRef(inner_id)`.
    // - `resolved_init` captures the highest-precedence non-empty initiator along the chain
    //   (retaining an empty constant only as a placeholder so a missing vs empty diagnostic differs).
    // - `child_name` latches on the outermost node for error messages.
    // - `target_term_opt` holds the final concrete `Element`, `Sequence`, or `Choice` target.
    let mut cur_id = child_id;
    let mut resolved_init: Option<&crate::ir::DfdlProp<alloc::string::String>> = None;
    let mut child_name: &str = "member";
    let mut target_term_opt: Option<&CompiledTerm> = None;
    // Walk through `GroupRef` indirections to locate the effective initiator and target term,
    // bounding iterations by `MAX_COMPILE_GRAPH_DEPTH` in case an invalid cycle exists.
    for _ in 0..dfdl_types::limits::MAX_COMPILE_GRAPH_DEPTH {
        let Some(t) = view.get_term(cur_id) else {
            // Stop gracefully if a `GroupRef` points to a missing term (caught by Pass 1 structural check).
            break;
        };
        // Capture the outermost child term's local name on the first visited node for clearer diagnostics.
        if child_name == "member" {
            child_name = t.name.local_name.as_str();
        }
        target_term_opt = Some(t);
        if let Some(ref ip) = t.properties.initiator_prop {
            let empty_const = ip.as_constant().is_some_and(|s| s.trim().is_empty());
            // Keep an empty constant only as a fallback if no non-empty initiator is found deeper
            // in the referenced group definition.
            if !empty_const || resolved_init.is_none() {
                resolved_init = Some(ip);
            }
            // Stop at the nearest non-empty initiator in the `GroupRef` chain, respecting DFDL
            // scoping order where a ref overrides a target's initiator unless blank.
            if !empty_const {
                break;
            }
        }
        // Only follow `GroupRef` indirections; `Element`, `Sequence`, and `Choice` terminate the chain.
        match &t.kind {
            TermKind::GroupRef(inner_id) => {
                cur_id = *inner_id;
            }
            _ => break,
        }
    }
    // Skip initiated-content checks for non-represented `inputValueCalc` terms (either on the outer
    // child reference or on the resolved target element).
    if direct_ivc || target_term_opt.is_some_and(|t| t.properties.input_value_calc_prop.is_some()) {
        return Ok(());
    }
    // Ensure a non-empty initiator exists and cannot match empty/zero-length input.
    match resolved_init {
        // Missing `dfdl:initiator` altogether violates `initiatedContent="yes"`.
        None => {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: {parent_kind} child '{child_name}' must define a non-empty dfdl:initiator when dfdl:initiatedContent=\"yes\""
                ),
            ));
        }
        // Constant initiator list: reject empty strings or any whitespace-separated alternative
        // composed solely of `%ES;` and/or `%WSP*;` tokens (`is_empty_only_delim_token`).
        Some(crate::ir::DfdlProp::Constant(lit)) => {
            if lit.trim().is_empty() || lit.split_whitespace().any(is_empty_only_delim_token) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: {parent_kind} child '{child_name}' dfdl:initiator '{lit}' is not defined or cannot match empty string / zero-length data under dfdl:initiatedContent=\"yes\""
                    ),
                ));
            }
        }
        // Conservatively reject expression initiators whose raw text statically contains `%ES;` or `%WSP*;`
        // (runtime expression results that evaluate to empty fail separately during parsing).
        Some(crate::ir::DfdlProp::Expression(expr)) => {
            if expr.raw.contains("%ES;") || expr.raw.contains("%WSP*;") {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: initiatedContent is 'yes' but {parent_kind} child '{child_name}' dfdl:initiator '{}' can match zero-length data",
                        expr.raw
                    ),
                ));
            }
        }
    }
    // For nillable target elements, `nilValueDelimiterPolicy` must include the initiator
    // (`"initiator"` or `"both"`), never `"none"` or `"terminator"`, because a nil occurrence must
    // still be introduced by its distinguishing initiator under `initiatedContent="yes"`.
    if let Some(target_term) = target_term_opt {
        if let TermKind::Element(ref el) = target_term.kind {
            if el.is_nillable
                && matches!(
                    target_term.properties.nil_value_delimiter_policy,
                    crate::ir::NilValueDelimiterPolicy::None
                        | crate::ir::NilValueDelimiterPolicy::Terminator
                )
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: nilValueDelimiterPolicy cannot be 'none' or 'terminator' on nillable element '{}' when enclosing group has initiatedContent='yes'",
                        el.name.local_name
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Read-only HIR slice view used by structural HIR and post-lowering SIR validation.
///
/// Decouples graph traversal and validation helpers from whether the underlying data lives in
/// `CompiledSchemaParts` (before construction) or a finalized `CompiledSchema` (after lowering).
struct HirValidationView<'a> {
    /// Distinguished root element `NodeId` of the schema.
    root_element_id: NodeId,
    /// Borrowed slice of all `CompiledTerm` nodes in the schema graph.
    terms: &'a [CompiledTerm],
}

impl<'a> HirValidationView<'a> {
    /// Looks up a term by `NodeId` in O(1) when IDs match slice indices, falling back to linear search.
    ///
    /// `SchemaBuilder::alloc_id` assigns dense `0`-based `NodeId`s matching `terms` indices, so the
    /// fast-path `self.terms.get(id.0 as usize)` hits in O(1) for virtually all valid schemas, while
    /// the `term.id == id` guard and linear fallback preserve correctness for synthetic/reordered graphs.
    ///
    /// # Arguments
    ///
    /// - `id`: Target `NodeId` to resolve within `self.terms`.
    ///
    /// # Returns
    ///
    /// `Some(&CompiledTerm)` if a term with matching `id` exists, or `None` for dangling IDs.
    #[inline]
    fn get_term(&self, id: NodeId) -> Option<&'a CompiledTerm> {
        let idx = id.0 as usize;
        // Fast path: index directly when `NodeId` equals its slot position in `self.terms`.
        if let Some(term) = self.terms.get(idx) {
            if term.id == id {
                return Some(term);
            }
        }
        // Fallback path for deserialized or reordered term slices whose IDs are sparse.
        self.terms.iter().find(|t| t.id == id)
    }

    /// Returns the borrowed slice of all terms in the schema graph.
    ///
    /// # Returns
    ///
    /// Immutable slice ordered as registered (typically ascending `NodeId`).
    #[inline]
    const fn terms(&self) -> &'a [CompiledTerm] {
        self.terms
    }
}

/// Validates pure structural HIR invariants (term bounds, unique IDs, root, missing references,
/// cycles, depth limits, and non-SIR local property checks) BEFORE SIR lowering.
///
/// # Postconditions for Downstream Lowering
///
/// Passing this check guarantees to `SemanticLowerer` that:
/// - Term count fits within `MAX_COMPILE_SCHEMA_TERMS`.
/// - Every `NodeId` in `parts.terms` is unique.
/// - `parts.root_element_id` resolves to an existing `TermKind::Element`.
/// - Every `Complex(id)`, `Sequence` member, `Choice` branch, and `GroupRef` target exists.
/// - The graph reachable from `root_element_id` is a DAG of depth `<= MAX_COMPILE_GRAPH_DEPTH`.
///
/// # Arguments
///
/// - `parts`: Raw `CompiledSchemaParts` assembled by `SchemaBuilder::build`.
///
/// # Errors
///
/// Returns `ImplementationLimit`, `InternalInvariant`, or `SchemaDefinition` errors if the HIR
/// graph violates any structural or local property rule.
pub(crate) fn validate_hir_structural_parts(
    parts: &crate::ir::schema::CompiledSchemaParts,
) -> DFDLResult<()> {
    // Construct a borrowed slice view so structural checks avoid cloning any term vectors.
    let view = HirValidationView {
        root_element_id: parts.root_element_id,
        terms: &parts.terms,
    };
    validate_hir_view(&view)
}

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
    let view = HirValidationView {
        root_element_id: hir.root_element_id(),
        terms: hir.terms(),
    };
    // Sweep every term in the lowered HIR table alongside its computed SIR `FramingPlan`,
    // `PhysicalCodecPlan`, and `TermAnalysis` slots to enforce post-lowering semantic invariants.
    for term in view.terms() {
        // Every term in a lowered SemanticSchema must have a corresponding FramingPlan entry;
        // a missing slot indicates a lowering compiler bug rather than a user schema error.
        let framing = semantic.framing_plan(term.id).ok_or_else(|| {
            DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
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
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Tunable Limit Exceeded Error: leadingSkip or trailingSkip exceeds max_skip_length_in_bytes",
            ));
        }

        match &term.kind {
            TermKind::Element(elem) => {
                // Alignment-multiple and zoned-decimal checks apply strictly to simple-type elements;
                // complex elements use container framing whose child alignment is checked independently.
                if matches!(elem.type_ir, crate::ir::CompiledType::Simple(_)) {
                    let codec_opt = semantic.codec_plan(term.id);
                    // Consult the lowered `PhysicalCodecPlan` instead of raw properties because
                    // complex property precedence or `repType` inheritance may determine effective text vs binary.
                    let is_eff_text = codec_opt.is_some_and(|c| {
                        c.effective_representation() == crate::ir::Representation::Text
                    });
                    // Enforce mandatory text alignment (MTA) divisibility when ALL of the following hold:
                    // 1. Effective codec representation is Text.
                    // 2. Alignment was explicitly specified (not `alignment="implicit"`).
                    // 3. Element is physically represented (no `dfdl:inputValueCalc`).
                    // 4. Element does not delegate its physical layout to a `dfdlx:repType`.
                    // 5. Framing alignment uses Automatic kind and explicit `Bits` units (since `Bytes`
                    //    units of >= 1 byte are checked/scaled cleanly or exempt when `encoding` is UTF-8/ASCII).
                    if is_eff_text
                        && !term.properties.is_alignment_implicit()
                        && term.properties.input_value_calc_prop.is_none()
                        && !matches!(
                            codec_opt,
                            Some(dfdl_sir::semantic::PhysicalCodecPlan::RepType { .. })
                        )
                        && term.properties.rep_type().is_none()
                        && framing.alignment_kind == crate::ir::AlignmentKind::Automatic
                    {
                        let mta = dfdl_core::encoding::encoding_mandatory_alignment_bits(
                            &term.properties.encoding,
                        );
                        // E.g. UTF-16 (MTA=16 bits) cannot have an explicit alignment of 8 bits,
                        // whereas 16 or 32 bits satisfies divisibility (`framing.alignment_bits % mta == 0`).
                        if !framing.alignment_bits.is_multiple_of(mta) {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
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
                            rep: crate::ir::TextNumberRep::Zoned,
                            ..
                        }) = codec_opt
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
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

/// Validates the structural integrity and local term constraints of an HIR graph view.
///
/// Checks are ordered to establish safe preconditions before deeper recursion:
/// 1. Term count bounded by `MAX_COMPILE_SCHEMA_TERMS`.
/// 2. Strict `NodeId` uniqueness across all terms.
/// 3. Distinguished `root_element_id` exists and refers to a `TermKind::Element`.
/// 4. Every `Complex(id)`, `Sequence` member, `Choice` branch, and `GroupRef` target exists.
/// 5. Reachable graph from `root_element_id` has no reference cycles and respects `MAX_COMPILE_GRAPH_DEPTH`.
/// 6. Per-term local element and choice property constraints pass.
///
/// # Arguments
///
/// - `view`: Read-only slice view over the HIR terms and root ID.
///
/// # Errors
///
/// Returns `ImplementationLimit`, `InternalInvariant`, or `SchemaDefinition` errors on violation.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Definition Errors)
fn validate_hir_view(view: &HirValidationView<'_>) -> DFDLResult<()> {
    // Reject schemas exceeding the implementation term-count ceiling before allocating a BTreeSet;
    // this prevents O(N log N) allocations on pathologically large synthetic inputs.
    if view.terms().len() > dfdl_types::limits::MAX_COMPILE_SCHEMA_TERMS {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema term count exceeds MAX_COMPILE_SCHEMA_TERMS",
        ));
    }
    // Verify every `NodeId` in the term table is unique using an alloc-friendly `BTreeSet`;
    // `get_term` uses linear or indexed resolution assuming 1:1 `NodeId`-to-term identity.
    let mut seen_ids = alloc::collections::BTreeSet::new();
    for term in view.terms() {
        if !seen_ids.insert(term.id.0) {
            return Err(DFDLError::new_static(
                DFDLErrorKind::InternalInvariant,
                "Internal HIR invariant error: duplicate NodeId in schema graph",
            ));
        }
    }
    // Ensure the distinguished root exists and is an `Element` (not a `Sequence`, `Choice`, or `GroupRef`),
    // matching XML Infoset / DFDL §5 root document element rules.
    let Some(root_term) = view.get_term(view.root_element_id) else {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema root_element_id refers to missing term in IR graph",
        ));
    };
    if !matches!(root_term.kind, TermKind::Element(_)) {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Schema root term must be an Element",
        ));
    }

    // Validate reference existence and detect cycles/depth bounds BEFORE descending into
    // recursive property checks or SIR lowering, guaranteeing termination of all subsequent passes.
    // Verify reference integrity for every outgoing edge in the schema graph across all terms
    // (including unreferenced global elements or groups).
    for term in view.terms() {
        match &term.kind {
            TermKind::Element(elem) => {
                // Complex elements must reference an existing Sequence, Choice, or GroupRef NodeId.
                if let crate::ir::CompiledType::Complex(complex_id) = elem.type_ir {
                    if view.get_term(complex_id).is_none() {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "ComplexType target NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::Sequence(seq) => {
                // Every sequence member NodeId must exist in `view.terms`.
                // Note: member order is significant in DFDL syntax, though existence is checked uniformly.
                for &member_id in &seq.members {
                    if view.get_term(member_id).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Sequence member NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::Choice(choice) => {
                // Every choice branch NodeId must exist in `view.terms` before key/initiator checks.
                for &branch_id in &choice.branches {
                    if view.get_term(branch_id).is_none() {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            "Choice branch NodeId reference does not exist in schema graph",
                        ));
                    }
                }
            }
            TermKind::GroupRef(target_id) => {
                // Referenced group definition NodeId must exist in `view.terms`.
                // Notice that structural target-kind checks (Sequence vs Choice) happen during lowering.
                if view.get_term(*target_id).is_none() {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "GroupRef target NodeId reference does not exist in schema graph",
                    ));
                }
            }
        }
    }

    // Run cycle and depth detection starting at the root element before per-term validation
    // so downstream recursive checks (like `check_pattern_complex_descendants`) never hit cycles.
    // Using a separate `visited` active stack and `completed` DAG cache preserves `O(V + E)` bounds.
    let mut visited = Vec::new();
    let mut completed = alloc::collections::BTreeSet::new();
    detect_reference_cycles(view, view.root_element_id, 0, &mut visited, &mut completed)?;

    // Validate local semantic constraints on EVERY term in the schema table (including
    // unreferenced reusable components) so invalid definitions fail compilation eagerly.
    // Sequences and GroupRefs are validated structurally above and semantically in SIR
    // (`validate_sir_semantic_parts`), where `has_representation` and framing flags are materialized.
    for term in view.terms() {
        match term.kind {
            // Element terms verify cardinality, IVC/OVC rules, occursCountKind, pattern, delimiters,
            // and GFD.240 §12.3.7 `endOfParent` parent-boundary restrictions.
            TermKind::Element(ref elem) => {
                validate_element_term(view, term, elem)?;
                validate_end_of_parent_element(view, term, elem)?;
            }
            // Sequences and GroupRefs carry no local HIR-only SDE rules beyond NodeId integrity.
            TermKind::Sequence(_) | TermKind::GroupRef(_) => {}
            // Choice terms verify explicit length, dispatchKey/branchKey collision, and initiatedContent.
            TermKind::Choice(ref choice) => validate_choice_term(view, term, choice)?,
        }
    }

    Ok(())
}

/// Enforces GFD.240 §12.3.7 constraints on `dfdl:lengthKind="endOfParent"`.
///
/// Rejects `endOfParent` when used on:
/// 1. an array element (`maxOccurs != Some(1)`),
/// 2. a non-final member of an enclosing `<xs:sequence>`, or
/// 3. a child of a complex parent element with `dfdl:lengthKind="delimited"`.
///
/// Allows `endOfParent` on scalar document roots and on scalar final members inside
/// parents with explicit, prefixed, pattern, endOfParent, or implicit fixed lengths.
fn validate_end_of_parent_element(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    if term.properties.length_kind != crate::ir::LengthKind::EndOfParent {
        return Ok(());
    }
    // 1. Disallow `endOfParent` on array/unbounded elements.
    if elem.max_occurs != Some(1) {
        let msg = alloc::format!(
            "Schema Definition Error: lengthKind='endOfParent' cannot be used on array element '{}' (GFD.240 §12.3.7)",
            elem.name.local_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    // 2. Walk upward through arbitrary nested Sequence, Choice, and GroupRef ancestors (`AUD-06`),
    //    checking sequence-last placement and rejecting any enclosing delimited complex parent.
    let mut worklist = alloc::vec![term.id];
    let mut visited = alloc::vec![term.id];
    while let Some(cur_id) = worklist.pop() {
        for candidate in view.terms() {
            match candidate.kind {
                TermKind::Sequence(ref seq) => {
                    if let Some(pos) = seq.members.iter().position(|&id| id == cur_id) {
                        if pos.saturating_add(1) < seq.members.len() {
                            let msg = alloc::format!(
                                "Schema Definition Error: lengthKind='endOfParent' on element '{}' must be the last member in its enclosing sequence (GFD.240 §12.3.7)",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if !visited.contains(&candidate.id) {
                            visited.push(candidate.id);
                            worklist.push(candidate.id);
                        }
                    }
                }
                TermKind::Choice(ref ch) => {
                    if ch.branches.contains(&cur_id) && !visited.contains(&candidate.id) {
                        visited.push(candidate.id);
                        worklist.push(candidate.id);
                    }
                }
                TermKind::GroupRef(target_id) => {
                    if target_id == cur_id && !visited.contains(&candidate.id) {
                        visited.push(candidate.id);
                        worklist.push(candidate.id);
                    }
                }
                TermKind::Element(ref pe)
                    if pe.type_ir == crate::ir::CompiledType::Complex(cur_id)
                        && candidate.properties.length_kind == crate::ir::LengthKind::Delimited =>
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: lengthKind='endOfParent' on element '{}' cannot be used inside a parent element with lengthKind='delimited' (GFD.240 §12.3.7)",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Validates local DFDL and XSD constraints on a single `CompiledElement` term.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view for resolving complex-type targets.
/// - `term`: Parent `CompiledTerm` wrapper providing resolved DFDL properties.
/// - `elem`: `CompiledElement` payload specifying name, type, cardinality, and nillability.
///
/// # Rationale
///
/// - `dfdl:inputValueCalc` and `dfdl:outputValueCalc` cannot coexist because an element cannot
///   simultaneously bypass physical parsing (synthesizing a value on input) and derive a
///   physical value from infoset children on output.
/// - Complex elements cannot carry `dfdl:inputValueCalc` because their content is an infoset
///   subtree produced by child components rather than a scalar XPath expression result.
///
/// # Validation Order
///
/// 1. XSD cardinality (`minOccurs <= maxOccurs`, treating `maxOccurs = None` as `unbounded`).
/// 2. Mutual exclusion of `dfdl:inputValueCalc` and `dfdl:outputValueCalc`.
/// 3. Prohibition of `dfdl:inputValueCalc` on complex elements.
/// 4. Occurrence-count (`occursCountKind`), pattern-length, delimiter, and nil constraints.
///
/// # Edge Cases
///
/// - Elements with `min_occurs == 0` and `max_occurs == Some(0)` (prohibited empty elements) pass
///   `minOccurs <= maxOccurs` (`0 <= 0`) and skip framing only at runtime/SIR.
/// - Elements carrying `dfdl:outputValueCalc` remain physically represented during parsing
///   unless `minOccurs == 0` suppresses output, so delimiter and pattern checks still apply to them.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any local element constraint is violated.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (`minOccurs`/`maxOccurs`)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`inputValueCalc`/`outputValueCalc`)
fn validate_element_term(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // Check XSD cardinality bounds (`None` represents `maxOccurs="unbounded"`).
    if elem.min_occurs > elem.max_occurs.unwrap_or(usize::MAX) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "minOccurs cannot be greater than maxOccurs",
        ));
    }
    // DFDL §17 forbids combining inputValueCalc and outputValueCalc on the same element, because
    // parsed-only derived elements cannot define a reverse serialization formula.
    if term.properties.input_value_calc_prop.is_some()
        && term.properties.output_value_calc_prop.is_some()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: Cannot have both dfdl:inputValueCalc and dfdl:outputValueCalc on the same element",
        ));
    }
    // Complex elements construct their infoset children from a model group, never from a single
    // scalar `dfdl:inputValueCalc` XPath expression result.
    if term.properties.input_value_calc_prop.is_some()
        && matches!(elem.type_ir, crate::ir::CompiledType::Complex(_))
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:inputValueCalc cannot be used on complex elements",
        ));
    }

    // Dispatch remaining element-level HIR validation passes in order:
    // 1. Array/optional `occursCountKind` and `occursStopValue` rules.
    // 2. `lengthKind="pattern"` representation/encoding rules (`DFDL-12-088R`).
    // 3. Delimiter empty-string and nillable delimiter-policy rules.
    validate_element_occurs_count(term, elem)?;
    validate_element_pattern_and_type(view, term, elem)?;
    validate_element_delimiters_and_nil(term, elem)
}

/// Validates `dfdl:occursCountKind` requirements on optional or array elements.
///
/// Per DFDL §16.1, scalar elements (`minOccurs == 1 && maxOccurs == Some(1)`) do not trigger
/// array `occursCountKind` errors even if they inherit a default `occursCountKind` from a
/// parent format annotation.
///
/// # Arguments
///
/// - `term`: `CompiledTerm` carrying `occurs_count_kind`, `occurs_count_prop`, and `ext`.
/// - `elem`: `CompiledElement` carrying `min_occurs`, `max_occurs`, and `type_ir`.
///
/// # Rules Checked for Optional/Array Elements
///
/// - `Fixed`: requires `minOccurs == maxOccurs` (and bounded).
/// - `Expression`: requires `dfdl:occursCount` to be specified.
/// - `StopValue`: delegates to `validate_occurs_stop_value`.
/// - `Implicit` / `Parsed`: no extra local HIR checks required.
///
/// # Edge Cases
///
/// - `occursCountKind="parsed"` relies purely on delimiter/length failure backtracking at runtime
///   and imposes no local HIR preconditions beyond structural framing checked in SIR.
/// - `occursCountKind="implicit"` derives exact count from XSD bounds `(minOccurs, maxOccurs)`.
/// - A scalar `(1, Some(1))` element inheriting `occursCountKind="expression"` or `"fixed"`
///   from `<dfdl:format>` is explicitly permitted by DFDL §16.1 without raising an SDE.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on invalid `occursCountKind` configuration.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
fn validate_element_occurs_count(term: &CompiledTerm, elem: &CompiledElement) -> DFDLResult<()> {
    // Only elements with variable or zero-based cardinality are treated as optional/arrays:
    // - `max_occurs.is_none()` => unbounded (`maxOccurs="unbounded"`)
    // - `max_occurs > Some(1)` => bounded array (`maxOccurs >= 2`)
    // - `min_occurs == 0`      => optional (`0..1` or `0..N`)
    // Scalar `(1, Some(1))` elements exit early so inherited `occursCountKind` never fails.
    let is_optional_or_array =
        elem.max_occurs.is_none() || elem.max_occurs > Some(1) || elem.min_occurs == 0;
    if !is_optional_or_array {
        return Ok(());
    }
    match term.properties.occurs_count_kind {
        // Fixed occurrence count requires bounded, equal `minOccurs` and `maxOccurs`
        // (comparing `Some(min_occurs)` ensures `max_occurs == None` unbounded is also rejected).
        crate::ir::OccursCountKind::Fixed => {
            if elem.max_occurs != Some(elem.min_occurs) {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursCountKind=\"fixed\" requires minOccurs == maxOccurs",
                ));
            }
        }
        // Expression occurrence count requires an explicit `dfdl:occursCount` expression/constant.
        crate::ir::OccursCountKind::Expression => {
            if term.properties.occurs_count_prop.is_none() {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursCountKind=\"expression\" requires dfdl:occursCount",
                ));
            }
        }
        // Stop-value arrays validate `dfdl:occursStopValue` syntax and typed tokens against `elem.type_ir`.
        crate::ir::OccursCountKind::StopValue => {
            validate_occurs_stop_value(term, elem)?;
        }
        // `OccursCountKind::Implicit` and `OccursCountKind::Parsed` require no extra HIR checks here.
        _ => {}
    }
    Ok(())
}

/// Validates `dfdl:occursStopValue` when `dfdl:occursCountKind="stopValue"` is active.
///
/// # Arguments
///
/// - `term`: `CompiledTerm` providing `occurs_stop_value()` and XSD numeric facets.
/// - `elem`: `CompiledElement` whose `type_ir` determines valid stop-value tokens.
///
/// # Rules Enforced
///
/// - Element must be of simple type (complex elements have no single scalar stop-value token).
/// - `dfdl:occursStopValue` must be present and non-empty.
/// - `dfdl:occursStopValue` must be a static DFDL literal list, not a `{...}` expression
///   ([DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) restricts `occursStopValue`
///   to a whitespace-separated list of DFDL string literals).
/// - For non-`xs:string` simple types, `%ES;` is only valid on `xs:hexBinary` (zero-byte stop
///   value), and every whitespace-separated token (after DFDL entity decoding) must parse into
///   the element's simple type (respecting `minExclusive="0"` for `xs:positiveInteger`).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `occursStopValue` is missing, empty, an
/// expression, unterminated `{...}`, or contains tokens invalid for the element's simple type.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursStopValue`)
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Character Entities)
fn validate_occurs_stop_value(term: &CompiledTerm, elem: &CompiledElement) -> DFDLResult<()> {
    // DFDL §16.1 restricts stopValue to simple-typed array elements.
    if matches!(elem.type_ir, crate::ir::CompiledType::Complex(_)) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursCountKind=\"stopValue\" cannot be used on complex elements",
        ));
    }
    // dfdl:occursStopValue must be defined whenever occursCountKind="stopValue".
    let Some(sv_raw) = term.properties.occurs_stop_value() else {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursCountKind=\"stopValue\" requires dfdl:occursStopValue",
        ));
    };
    // Reject empty or whitespace-only stop value lists.
    if sv_raw.split_whitespace().next().is_none() {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursStopValue cannot be empty",
        ));
    }
    // Parse property syntax: reject `{...}` expressions and validate literal tokens against simple type.
    // Note: escaped strings starting with `{{` (like `{{stop}`) parse as `PropertySyntax::Literal`
    // after unescaping the leading brace per DFDL §6.3, rather than `Expression`.
    match dfdl_core::expr::PropertySyntax::parse(sv_raw.trim()) {
        // Unclosed `{` expression delimiter fails immediately with an expression syntax diagnostic.
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
            Err(dfdl_core::expr::PropertySyntax::unterminated_error(u))
        }
        // Dynamic XPath `{...}` expressions are disallowed on `dfdl:occursStopValue` by DFDL §16.1.
        dfdl_core::expr::PropertySyntax::Expression(_) => Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:occursStopValue cannot be a DFDL expression",
        )),
        // Static literal token list: validate every whitespace-delimited alternative against `elem.type_ir`.
        dfdl_core::expr::PropertySyntax::Literal(lit) => {
            if let crate::ir::CompiledType::Simple(st) = elem.type_ir {
                // Any literal token (including `%ES;`, `%SP;`, etc.) is valid for `xs:string`;
                // non-string types must reject `%ES;` (except `xs:hexBinary`) and type-check each token.
                if st != dfdl_infoset::DfdlSimpleType::String {
                    for tok in lit.split_whitespace() {
                        // `%ES;` (empty string) is valid for `xs:string` and `xs:hexBinary` (0 bytes) only.
                        if tok == "%ES;" {
                            if st == dfdl_infoset::DfdlSimpleType::HexBinary {
                                continue;
                            }
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:occursStopValue token '%ES;' is only permitted on xs:string or xs:hexBinary, not {:?}",
                                    st
                                ),
                            ));
                        }
                        // Decode DFDL character entities (e.g. `%SP;`, `%NUL;`) before parsing into `st`.
                        // Checking `facets.min_exclusive == Some("0")` handles derived `xs:positiveInteger` (`> 0`).
                        let decoded =
                            dfdl_core::expr::properties::decode_dfdl_character_entities(tok);
                        if dfdl_kernel::shared::coercion::parse_typed_literal_token_with_positive(
                            &decoded,
                            st,
                            term.properties.facets.min_exclusive.as_deref() == Some("0"),
                        )
                        .is_none()
                        {
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:occursStopValue '{}' is not valid for element type {:?}",
                                    tok,
                                    st
                                ),
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

/// Validates `dfdl:lengthKind="pattern"` representation/encoding compatibility and complex-type target existence.
///
/// Per DFDL-12-088R ([DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)),
/// regex pattern matching scans decoded characters from the bitstream. Consequently, elements
/// with `lengthKind="pattern"` (and no `inputValueCalc`) must use `representation="text"`,
/// with the sole exception of `xs:hexBinary` in `ISO-8859-1` encoding (where bytes `0x00..=0xFF`
/// map bijectively 1:1 to Unicode code points `U+0000..=U+00FF`). Complex elements with
/// `lengthKind="pattern"` must satisfy this rule across all physically represented descendants
/// via `check_pattern_complex_descendants`.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view.
/// - `term`: `CompiledTerm` holding `length_kind`, `representation`, `encoding`, and `encoding_prop`.
/// - `elem`: `CompiledElement` whose simple or complex type is checked.
///
/// # Edge Cases
///
/// When `encoding` is a dynamic DFDL expression (`encoding_prop.is_expression()`), static
/// `xs:hexBinary` encoding validation is deferred to runtime, while complex target existence
/// and child checks still execute. Elements with `dfdl:inputValueCalc` consume no bitstream data
/// and are exempt from DFDL-12-088R.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if representation/encoding violates DFDL-12-088R or
/// if a complex-type `NodeId` reference is missing.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`)
fn validate_element_pattern_and_type(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // When encoding is static and lengthKind="pattern" is physically represented, verify DFDL-12-088R.
    if term.properties.length_kind == LengthKind::Pattern
        && term.properties.input_value_calc_prop.is_none()
        && !term.properties.encoding_prop.is_expression()
    {
        match elem.type_ir {
            crate::ir::CompiledType::Simple(st) => {
                // `xs:hexBinary` requires ISO-8859-1 encoding for an injective 1:1 byte-to-character
                // mapping (`0x00..=0xFF` <-> `U+0000..=U+00FF`) during pattern regex execution.
                let is_iso8859_hex = st == dfdl_infoset::value::DfdlSimpleType::HexBinary
                    && matches!(
                        term.properties.encoding,
                        dfdl_core::encoding::EncodingKind::Iso8859_1
                    );
                // Static non-ISO-8859-1 encoding on `xs:hexBinary` violates DFDL-12-088R.
                let bad_hex =
                    st == dfdl_infoset::value::DfdlSimpleType::HexBinary && !is_iso8859_hex;
                // All non-`xs:string`, non-`xs:hexBinary` simple types must use `representation="text"`
                // so regex characters align with decoded textual representation.
                let bad_bin = st != dfdl_infoset::value::DfdlSimpleType::HexBinary
                    && st != dfdl_infoset::value::DfdlSimpleType::String
                    && term.properties.representation != crate::ir::Representation::Text;
                if bad_hex || bad_bin {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:lengthKind='pattern' requires ISO-8859-1 encoding for xs:hexBinary or representation='text' (DFDL-12-088R), but element '{}' has invalid representation/encoding",
                        elem.name.local_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            crate::ir::CompiledType::Complex(complex_id) => {
                // Verify the complex type's model group `NodeId` exists before traversing its subtree.
                if view.get_term(complex_id).is_none() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "ComplexType target NodeId reference does not exist in schema graph",
                    ));
                }
                // Traverse all descendants of the complex type to ensure no incompatible binary children.
                // Notice: Pass 1 checks existence before Pass 2 cycle detection, so `visited_descendants`
                // guards this local traversal against re-entering any cycle independently.
                let mut visited_descendants = Vec::new();
                check_pattern_complex_descendants(view, complex_id, &mut visited_descendants)?;
            }
        }
    } else if let crate::ir::CompiledType::Complex(complex_id) = elem.type_ir {
        // Still verify complex target existence and descendant rules when `encoding` is an expression
        // (or when `lengthKind != Pattern`, where only target `NodeId` existence needs checking).
        if view.get_term(complex_id).is_none() {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "ComplexType target NodeId reference does not exist in schema graph",
            ));
        }
        // Dynamic-encoding pattern complex elements still forbid statically binary child elements.
        if term.properties.length_kind == LengthKind::Pattern {
            let mut visited_descendants = Vec::new();
            check_pattern_complex_descendants(view, complex_id, &mut visited_descendants)?;
        }
    }
    Ok(())
}

/// Validates delimiter and nil-value policies on a `CompiledElement`.
///
/// # Arguments
///
/// - `term`: `CompiledTerm` holding delimiter, lengthKind, nilKind, and delimiter-policy properties.
/// - `elem`: `CompiledElement` specifying `type_ir` and `is_nillable`.
///
/// # Rules Enforced & Rationale
///
/// - **Delimited terminators**: Under `lengthKind="delimited"` (without `inputValueCalc`), a
///   constant `dfdl:terminator` must not contain `%ES;` or `%WSP*;` tokens that can match an
///   empty string, which would make delimiter scanning terminate immediately at 0 bytes.
/// - **Non-represented IVC elements**: Elements with `inputValueCalc` perform no physical framing,
///   so nil and empty-value delimiter policies do not apply and exit early.
/// - **Complex nillable elements**: Complex elements have no simple lexical nil token, so only
///   `nilKind="literalValue"` with `nilValue="%ES;"` is permitted.
/// - **Empty-value delimiter policy**: On simple elements, `emptyValueDelimiterPolicy="initiator"`
///   or `"terminator"` requires that delimiter to be non-empty (or an expression).
/// - **Nil-value delimiter policy**: On nillable elements, `nilValueDelimiterPolicy="initiator"`
///   or `"terminator"` requires that delimiter to be non-empty (or an expression).
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any delimiter or nil-value policy precondition fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="delimited"`)
/// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`nilKind`, `nilValue`, `nilValueDelimiterPolicy`)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`emptyValueDelimiterPolicy`)
fn validate_element_delimiters_and_nil(
    term: &CompiledTerm,
    elem: &CompiledElement,
) -> DFDLResult<()> {
    // Delimited length cannot rely on a terminator capable of matching zero characters;
    // expression terminators cannot be statically proven empty and are validated at runtime.
    if term.properties.length_kind == LengthKind::Delimited
        && term.properties.input_value_calc_prop.is_none()
    {
        if let Some(crate::ir::DfdlProp::Constant(t)) = term.properties.terminator_prop.as_ref() {
            // Non-empty terminator strings split on whitespace (DFDL delimiter list) must not
            // contain any alternative that matches an empty string (`%ES;` or `%WSP*;`).
            if !t.is_empty()
                && t.split_whitespace()
                    .any(dfdl_sir::common::delim_token_matches_empty)
            {
                // Differentiate standalone `%ES;` (empty string) from `%WSP*;` (zero-or-more whitespace)
                // in diagnostic messages per DFDL §12.3.2 so schema authors pinpoint the offending entity.
                if t.split_whitespace().any(|tok| tok == "%ES;") {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:terminator cannot contain %ES; when dfdl:lengthKind=\"delimited\" (ES entity cannot appear on its own)",
                    ));
                }
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:terminator cannot match empty string when dfdl:lengthKind=\"delimited\" (%WSP*; can match empty string)",
                ));
            }
        }
    }
    // Elements with `dfdl:inputValueCalc` have no physical representation, so nil and empty-value
    // delimiter policies do not apply and must be skipped.
    if term.properties.input_value_calc_prop.is_some() {
        return Ok(());
    }
    // Complex nillable elements only support `nilKind="literalValue"` with `nilValue="%ES;"` per DFDL §13.14.
    if elem.is_nillable && matches!(elem.type_ir, crate::ir::CompiledType::Complex(_)) {
        if term.properties.nil_kind != crate::ir::NilKind::LiteralValue {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Complex nillable element '{}' only supports nilKind='literalValue'",
                    elem.name.local_name
                ),
            ));
        }
        // Complex nillable elements require `nilValue="%ES;"` per DFDL §13.14–§13.15.
        match term.properties.nil_value_str() {
            Some(nv) if nv.trim() == "%ES;" => {}
            Some(nv) => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' only supports nilValue='%ES;', found '{}'",
                        elem.name.local_name, nv
                    ),
                ));
            }
            None => {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Complex nillable element '{}' requires nilValue='%ES;'",
                        elem.name.local_name
                    ),
                ));
            }
        }
    }
    // Helper checking that a delimiter property is either a runtime expression or a non-empty constant.
    // Expression delimiters cannot be proven empty statically, so they satisfy the static HIR check.
    let has_non_empty_delim = |p: Option<&crate::ir::DfdlProp<alloc::string::String>>| {
        p.is_some_and(|d| d.is_expression() || d.as_constant().is_some_and(|s| !s.is_empty()))
    };
    // Empty-value delimiter policy applies to simple elements and requires the named delimiter
    // (initiator or terminator) to be defined and non-empty per DFDL §13.15.
    if matches!(elem.type_ir, crate::ir::CompiledType::Simple(_)) {
        match term.properties.empty_value_delimiter_policy {
            // EmptyValueDelimiterPolicy::Initiator requires a non-empty dfdl:initiator.
            crate::ir::EmptyValueDelimiterPolicy::Initiator
                if !has_non_empty_delim(term.properties.initiator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Element '{}' has dfdl:emptyValueDelimiterPolicy='initiator' with empty or missing dfdl:initiator",
                        elem.name.local_name
                    ),
                ));
            }
            // EmptyValueDelimiterPolicy::Terminator requires a non-empty dfdl:terminator.
            crate::ir::EmptyValueDelimiterPolicy::Terminator
                if !has_non_empty_delim(term.properties.terminator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Element '{}' has dfdl:emptyValueDelimiterPolicy='terminator' with empty or missing dfdl:terminator",
                        elem.name.local_name
                    ),
                ));
            }
            // Policies `None` and `Both` (or satisfied initiator/terminator) pass local HIR check.
            _ => {}
        }
    }
    // Nil-value delimiter policy similarly requires its referenced delimiter on nillable elements.
    if elem.is_nillable {
        match term.properties.nil_value_delimiter_policy {
            // NilValueDelimiterPolicy::Initiator requires a non-empty dfdl:initiator.
            crate::ir::NilValueDelimiterPolicy::Initiator
                if !has_non_empty_delim(term.properties.initiator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Nillable element '{}' has dfdl:nilValueDelimiterPolicy='initiator' with empty or missing dfdl:initiator",
                        elem.name.local_name
                    ),
                ));
            }
            // NilValueDelimiterPolicy::Terminator requires a non-empty dfdl:terminator.
            crate::ir::NilValueDelimiterPolicy::Terminator
                if !has_non_empty_delim(term.properties.terminator_prop.as_ref()) =>
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!(
                        "Schema Definition Error: Nillable element '{}' has dfdl:nilValueDelimiterPolicy='terminator' with empty or missing dfdl:terminator",
                        elem.name.local_name
                    ),
                ));
            }
            // Policies `None`, `Both`, or satisfied initiator/terminator pass.
            _ => {}
        }
    }
    Ok(())
}

/// Validates DFDL constraints on a `CompiledChoice` model group and all its branches.
///
/// # Arguments
///
/// - `view`: Read-only HIR term lookup view for resolving branch terms and `GroupRef` chains.
/// - `term`: Parent `CompiledTerm` holding choice-level properties (`choiceLengthKind`,
///   `choiceDispatchKey`, `initiatedContent`).
/// - `choice`: `CompiledChoice` listing branch `NodeId`s in schema order.
///
/// # Dispatch Modes & Rules Enforced
///
/// DFDL §15 supports deterministic key dispatch (`choiceDispatchKey`), initiator-based branch
/// selection (`initiatedContent="yes"`), or speculative backtracking, with the following constraints:
/// - `choiceLengthKind="explicit"` requires `dfdl:choiceLength`.
/// - Non-empty `dfdl:choiceDispatchKey` must be a valid DFDL `{...}` expression.
/// - `dfdl:choiceDispatchKey` and `dfdl:initiatedContent="yes"` are mutually exclusive.
/// - Under `initiatedContent="yes"`, direct `inputValueCalc` element branches are forbidden and
///   each branch must pass `validate_initiated_content_child`.
/// - Under `choiceDispatchKey`, every branch must define `choiceBranchKey` or
///   `choiceBranchKeyRanges`, with no duplicate keys or overlapping integer ranges across branches.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on missing length, malformed dispatch key,
/// missing branch keys, colliding keys/ranges, or invalid `initiatedContent` branches.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`initiatedContent`)
fn validate_choice_term(
    view: &HirValidationView<'_>,
    term: &CompiledTerm,
    choice: &crate::ir::CompiledChoice,
) -> DFDLResult<()> {
    // Explicit choice length requires an explicit integer length value.
    if term.properties.choice_length_kind == LengthKind::Explicit
        && term.properties.choice_length.is_none()
    {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceLengthKind=\"explicit\" requires dfdl:choiceLength",
        ));
    }
    // Validate that a non-empty choiceDispatchKey uses DFDL expression syntax `{...}`.
    if let Some(ref raw_cdk) = term.properties.choice_dispatch_key {
        let trimmed = raw_cdk.trim();
        if !trimmed.is_empty() {
            match dfdl_core::expr::PropertySyntax::parse(trimmed) {
                // Valid `{ ... }` expression syntax; AST was compiled in add_term_with_props.
                dfdl_core::expr::PropertySyntax::Expression(_) => {}
                // Unclosed `{` fails with standard expression syntax diagnostic.
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                // Static literal string is forbidden for choiceDispatchKey per DFDL §15.1.
                dfdl_core::expr::PropertySyntax::Literal(_) => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{...}'",
                    ));
                }
            }
        }
    }
    // Direct dispatch and initiatedContent are mutually exclusive branch selection mechanisms.
    // Check both raw string and precompiled AST in case a caller populated `choice_dispatch_key_ast` directly.
    let has_dispatch_key = term
        .properties
        .choice_dispatch_key
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || term.properties.choice_dispatch_key_ast.is_some();
    if has_dispatch_key && term.properties.initiated_content {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceDispatchKey cannot be used with dfdl:initiatedContent=\"yes\"",
        ));
    }

    // Track discrete keys and closed integer intervals across all branches to detect collisions.
    let mut seen_keys = alloc::collections::BTreeSet::new();
    let mut seen_ranges = Vec::new();
    // Check each branch for initiatedContent, dispatch key coverage, and key/range uniqueness.
    for branch_id in &choice.branches {
        // Look up the branch term in HIR; every referenced branch NodeId must already exist.
        let Some(branch_term) = view.get_term(*branch_id) else {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Choice branch NodeId reference does not exist in schema graph",
            ));
        };
        // Unlike Sequence members, a direct Choice branch cannot be an inputValueCalc element
        // when initiatedContent="yes" because it cannot consume an initiator from the data stream.
        if term.properties.initiated_content
            && matches!(branch_term.kind, TermKind::Element(_))
            && branch_term.properties.input_value_calc_prop.is_some()
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:inputValueCalc element cannot be a direct branch of a choice with dfdl:initiatedContent=\"yes\"",
            ));
        }
        // Validate non-empty initiator and nillable delimiter policy on every branch.
        if term.properties.initiated_content {
            validate_initiated_content_child(view, *branch_id, "Choice")?;
        }
        // Extract optional dispatch-matching metadata (`choiceBranchKey` / `choiceBranchKeyRanges`).
        // Note: DFDL §15.1 permits a branch to supply both discrete keys and closed integer ranges
        // simultaneously, provided no key or interval overlaps within or across branches.
        let bk = branch_term.properties.choice_branch_key.as_deref();
        let br = branch_term.properties.choice_branch_key_ranges.as_deref();
        // Direct-dispatched choices require at least one key or range on every branch so dispatch
        // is total across all modeled alternatives rather than silently falling through.
        if has_dispatch_key && bk.is_none() && br.is_none() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Choice branch must specify dfdl:choiceBranchKey or dfdl:choiceBranchKeyRanges when dfdl:choiceDispatchKey is set",
            ));
        }
        // Even if `choiceDispatchKey` is absent locally (e.g., partial annotation), validate any
        // declared branch keys and ranges so syntax errors and duplicates are always diagnosed early.
        if let Some(key_str) = bk {
            validate_choice_branch_keys(key_str, &mut seen_keys, &seen_ranges)?;
        }
        if let Some(range_str) = br {
            validate_choice_branch_ranges(range_str, &seen_keys, &mut seen_ranges)?;
        }
    }
    Ok(())
}

/// Validates and records whitespace-separated `dfdl:choiceBranchKey` tokens for a choice branch.
///
/// Decodes DFDL character entities on each token, rejects empty lists or tokens that decode to
/// an empty string, checks integer-valued keys against previously registered
/// `choiceBranchKeyRanges` (`r_min..=r_max`), and rejects duplicate keys in `seen_keys`.
///
/// # Why `i128` Is Used
///
/// `dfdl:choiceDispatchKey` and `choiceBranchKeyRanges` can compare both signed 64-bit (`xs:long`)
/// and unsigned 64-bit (`xs:unsignedLong`) values; `i128` covers both ranges without overflow.
///
/// # Arguments
///
/// - `key_str`: Raw whitespace-separated `dfdl:choiceBranchKey` string from the branch term.
/// - `seen_keys`: Accumulator of decoded discrete branch keys seen across preceding branches.
/// - `seen_ranges`: Closed `(min, max)` integer intervals registered by preceding branches.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `key_str` is empty, decodes to empty, collides
/// with an existing range, or duplicates a previously seen branch key.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`choiceBranchKey`)
fn validate_choice_branch_keys(
    key_str: &str,
    seen_keys: &mut alloc::collections::BTreeSet<alloc::string::String>,
    seen_ranges: &[(i128, i128)],
) -> DFDLResult<()> {
    let mut any_tok = false;
    // Process each whitespace-delimited branch key alternative for this branch.
    // DFDL §15.1.2 defines `choiceBranchKey` as a space-separated `List of DFDLStringLiteral`,
    // allowing spaces inside a key only via `%SP;` entity escapes.
    for tok in key_str.split_whitespace() {
        any_tok = true;
        // Expand DFDL character entities (e.g. %SP;, %NL;, %ES;) before key comparison.
        let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(tok);
        // Reject `%ES;` or any entity expansion producing a zero-length dispatch key, which DFDL forbids.
        if decoded.is_empty() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKey token cannot decode to empty string",
            ));
        }
        // If the decoded key parses as an exact base-10 integer (`i128`), ensure it does not fall
        // inside any previously registered closed `[r_min, r_max]` `choiceBranchKeyRanges` interval.
        // Non-numeric string keys cannot match integer ranges and bypass this interval scan.
        if let Ok(k_num) = decoded.parse::<i128>() {
            if seen_ranges
                .iter()
                .any(|&(r_min, r_max)| k_num >= r_min && k_num <= r_max)
            {
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:choiceBranchKey conflicts with dfdl:choiceBranchKeyRanges",
                ));
            }
        }
        // Reject duplicate discrete keys within the same branch or across sibling branches.
        // `BTreeSet::insert` returns `false` if an equal decoded string was already registered,
        // keeping dispatch deterministic without HashMap overhead in `no_std`.
        if !seen_keys.insert(decoded) {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Duplicate dfdl:choiceBranchKey across choice branches",
            ));
        }
    }
    // Reject empty or whitespace-only choiceBranchKey attributes (must supply >= 1 key token).
    if !any_tok {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceBranchKey cannot be empty or whitespace-only",
        )
        .with_sde_kind(dfdl_core::SdeKind::EmptyOrWhitespaceProperty));
    }
    Ok(())
}

/// Validates and records whitespace-separated `(min, max)` integer pairs in `dfdl:choiceBranchKeyRanges`.
///
/// Requires a non-empty even-length sequence of `i128` bounds where `r_min <= r_max`, and checks
/// that each closed interval does not collide with any integer key in `seen_keys` or overlap any
/// interval already recorded in `seen_ranges`. Using `i128` accommodates both `xs:long` and
/// `xs:unsignedLong` dispatch bounds uniformly.
///
/// # Arguments
///
/// - `range_str`: Raw whitespace-separated integer bound pairs (`min1 max1 min2 max2 ...`).
/// - `seen_keys`: Discrete branch keys already registered across preceding branches.
/// - `seen_ranges`: Accumulator of validated closed `(min, max)` intervals.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if token count is empty/odd, bounds fail `i128`
/// parsing, `r_min > r_max`, or an interval overlaps any seen key or interval.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`choiceBranchKeyRanges`)
fn validate_choice_branch_ranges(
    range_str: &str,
    seen_keys: &alloc::collections::BTreeSet<alloc::string::String>,
    seen_ranges: &mut Vec<(i128, i128)>,
) -> DFDLResult<()> {
    let toks: Vec<&str> = range_str.split_whitespace().collect();
    // Range lists must be non-empty and contain an even number of tokens (`min max` pairs).
    if toks.is_empty() || !toks.len().is_multiple_of(2) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:choiceBranchKeyRanges must contain pairs of integers",
        ));
    }
    // Parse each `(min, max)` bound pair as signed 128-bit integers and check interval ordering.
    // `as_chunks::<2>().0` is guaranteed exact because odd lengths were rejected above.
    for &[r_min_s, r_max_s] in toks.as_chunks::<2>().0 {
        // Parse lower bound of the closed integer interval.
        let r_min = r_min_s.parse::<i128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges bounds must be integers",
            )
        })?;
        // Parse upper bound of the closed integer interval.
        let r_max = r_max_s.parse::<i128>().map_err(|_| {
            DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges bounds must be integers",
            )
        })?;
        // Closed interval [r_min, r_max] is invalid if lower bound exceeds upper bound.
        // Single-point ranges where `r_min == r_max` remain legal per DFDL §15.1.3.
        if r_min > r_max {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:choiceBranchKeyRanges lower bound exceeds upper bound",
            ));
        }
        // Reject overlaps against discrete numeric keys (`k in [r_min, r_max]`) and
        // previously validated closed intervals (`[r_min, r_max] ∩ [o_min, o_max] != empty`).
        // Two closed integer intervals intersect iff `max(r_min, o_min) <= min(r_max, o_max)`,
        // equivalently `r_min <= o_max && o_min <= r_max`, including self-overlap across pairs
        // declared on the same branch because validated pairs are appended immediately below.
        if seen_keys
            .iter()
            .filter_map(|s| s.parse::<i128>().ok())
            .any(|k| k >= r_min && k <= r_max)
            || seen_ranges
                .iter()
                .any(|&(o_min, o_max)| r_min <= o_max && o_min <= r_max)
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Overlapping dfdl:choiceBranchKeyRanges across choice branches",
            ));
        }
        // Record the disjoint closed interval for subsequent pairs and branches.
        seen_ranges.push((r_min, r_max));
    }
    Ok(())
}

/// Performs a bounded depth-first search from `current_id` to detect cycles and enforce depth limits.
///
/// # Algorithm & Complexity
///
/// Implements classic two-set DFS cycle detection (`visited` = gray active recursion stack;
/// `completed` = black finished subgraphs):
/// - Encountering a node in `completed` returns immediately in `O(log V)`, allowing diamond-shaped
///   DAG sharing (multiple elements referencing the same global group or complex type) without
///   exponential re-traversal.
/// - Encountering a node in `visited` detects a true back-edge cycle (`SchemaDefinition`).
/// - Depth is checked both against `MAX_COMPILE_GRAPH_DEPTH` (`ImplementationLimit`) and against
///   `view.terms().len()` as a defensive pigeonhole bound.
/// - Complexity is `O((V + E) log V)` time and `O(D)` stack/ancestor space (`D <= MAX_COMPILE_GRAPH_DEPTH`).
///
/// # Arguments
///
/// - `view`: Read-only HIR lookup view.
/// - `current_id`: Current `NodeId` being visited.
/// - `depth`: `0`-based recursion depth from `root_element_id`.
/// - `visited`: Active ancestor stack for cycle detection.
/// - `completed`: Set of fully explored, cycle-free `NodeId`s.
///
/// # Errors
///
/// Returns `SchemaDefinition` on recursive cycles or path length exceeding term count, or
/// `ImplementationLimit` if `depth > MAX_COMPILE_GRAPH_DEPTH`.
fn detect_reference_cycles(
    view: &HirValidationView<'_>,
    current_id: NodeId,
    depth: usize,
    visited: &mut Vec<NodeId>,
    completed: &mut alloc::collections::BTreeSet<NodeId>,
) -> DFDLResult<()> {
    // Subgraph already verified cycle-free from another parent path (diamond DAG sharing).
    if completed.contains(&current_id) {
        return Ok(());
    }
    // Back-edge on the active DFS stack indicates a recursive schema cycle (unsupported by DFDL).
    if visited.contains(&current_id) {
        return Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            "Recursive cycle detected in schema graph references",
        ));
    }
    // Guard against unbounded host stack recursion on deeply nested schemas.
    if depth > dfdl_types::limits::MAX_COMPILE_GRAPH_DEPTH {
        return Err(DFDLError::new_static(
            DFDLErrorKind::ImplementationLimit,
            "Implementation Limit Exceeded: schema graph depth exceeded MAX_COMPILE_GRAPH_DEPTH",
        ));
    }
    // Pigeonhole invariant: a simple acyclic path cannot exceed the total number of declared terms.
    if visited.len() > view.terms().len() {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema graph traversal depth exceeded term count",
        ));
    }

    // Push current node onto the active ancestor stack using fallible `try_push` (`no_std` OOM guard).
    try_push(visited, current_id)?;
    // Saturating increment prevents integer wrap even if MAX_COMPILE_GRAPH_DEPTH is tuned high.
    let next_depth = depth.saturating_add(1);

    // Walk child references recursively to detect back-edges and excessive nesting depth.
    // Dangling targets are ignored here because Pass 1 already verified structural NodeId existence.
    if let Some(term) = view.get_term(current_id) {
        match term.kind {
            // Sequences expand into each member term in declaration order.
            TermKind::Sequence(ref seq) => {
                for &child_id in &seq.members {
                    detect_reference_cycles(view, child_id, next_depth, visited, completed)?;
                }
            }
            // Choices expand into each alternative branch term.
            TermKind::Choice(ref choice) => {
                for &branch_id in &choice.branches {
                    detect_reference_cycles(view, branch_id, next_depth, visited, completed)?;
                }
            }
            // Group references follow their single target model group.
            TermKind::GroupRef(target_id) => {
                detect_reference_cycles(view, target_id, next_depth, visited, completed)?;
            }
            // Complex elements descend into their backing model group; simple elements are leaves.
            TermKind::Element(ref elem) => {
                if let crate::ir::CompiledType::Complex(complex_id) = elem.type_ir {
                    detect_reference_cycles(view, complex_id, next_depth, visited, completed)?;
                }
            }
        }
    }

    // Pop from active path and mark node completed so shared DAG paths skip re-traversal.
    visited.pop();
    completed.insert(current_id);
    Ok(())
}

/// Recursively verifies that all non-`inputValueCalc` simple descendants of a complex element
/// using `dfdl:lengthKind="pattern"` have compatible text representation or ISO-8859-1 `xs:hexBinary`.
///
/// # Edge Cases
///
/// - `inputValueCalc` elements have no physical bitstream representation and are skipped (neither
///   they nor their simple value violate DFDL-12-088R).
/// - If `visited` already contains `current_id`, the traversal returns `Ok(())` without looping,
///   deferring any true recursive-cycle error reporting to Pass 2 (`detect_reference_cycles`).
/// - Dynamic `dfdl:encoding` expressions cannot be statically checked as ISO-8859-1 and are
///   allowed here so runtime encoding validation handles them when parsing `xs:hexBinary`.
///
/// # Arguments
///
/// - `view`: Read-only HIR lookup view.
/// - `current_id`: Current descendant `NodeId` (model group, `GroupRef`, or nested element) under inspection.
/// - `visited`: Active traversal path used to guard against re-entering cycles if called independently.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` (`DFDL-12-088R`) if any physically represented
/// descendant simple element uses binary representation (other than ISO-8859-1 `xs:hexBinary`)
/// or non-ISO-8859-1 `xs:hexBinary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`, DFDL-12-088R)
fn check_pattern_complex_descendants(
    view: &HirValidationView<'_>,
    current_id: NodeId,
    visited: &mut Vec<NodeId>,
) -> DFDLResult<()> {
    // Avoid infinite recursion if a cycle exists along the current traversal path; Pass 2
    // (`detect_reference_cycles`) is responsible for diagnosing cycles with the canonical error.
    if visited.contains(&current_id) {
        return Ok(());
    }
    // Push current descendant onto active path with fallible allocation check before recursing.
    try_push(visited, current_id)?;
    // Dangling child NodeIds are diagnosed when validating the owning model group directly.
    if let Some(term) = view.get_term(current_id) {
        match term.kind {
            TermKind::Element(ref elem) => {
                // Only physically represented elements constrain pattern-length character decoding.
                if term.properties.input_value_calc_prop.is_none() {
                    match elem.type_ir {
                        crate::ir::CompiledType::Simple(st) => {
                            // ISO-8859-1 provides an unambiguous 1:1 byte-to-char mapping for xs:hexBinary.
                            let is_iso8859_hex = st
                                == dfdl_infoset::value::DfdlSimpleType::HexBinary
                                && matches!(
                                    term.properties.encoding,
                                    dfdl_core::encoding::EncodingKind::Iso8859_1
                                );
                            // Static non-ISO-8859-1 hexBinary descendants violate DFDL-12-088R.
                            let bad_hex = st == dfdl_infoset::value::DfdlSimpleType::HexBinary
                                && !term.properties.encoding_prop.is_expression()
                                && !is_iso8859_hex;
                            // Non-string/non-hexBinary simple descendants must have representation="text".
                            let bad_bin = st != dfdl_infoset::value::DfdlSimpleType::HexBinary
                                && st != dfdl_infoset::value::DfdlSimpleType::String
                                && term.properties.representation
                                    != crate::ir::Representation::Text;
                            if bad_hex || bad_bin {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Elements of complex type with dfdl:lengthKind='pattern' must have child content with representation 'text' (or ISO-8859-1 xs:hexBinary) (DFDL-12-088R), but element '{}' has incompatible representation/encoding",
                                    elem.name.local_name
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                        crate::ir::CompiledType::Complex(child_complex_id) => {
                            // Recurse into nested complex-type model groups.
                            check_pattern_complex_descendants(view, child_complex_id, visited)?;
                        }
                    }
                }
            }
            TermKind::Sequence(ref seq) => {
                // Check every sequence member under the pattern-length complex ancestor in order.
                for &child_id in &seq.members {
                    check_pattern_complex_descendants(view, child_id, visited)?;
                }
            }
            TermKind::Choice(ref choice) => {
                // Check every alternative choice branch under the pattern-length complex ancestor.
                for &branch_id in &choice.branches {
                    check_pattern_complex_descendants(view, branch_id, visited)?;
                }
            }
            TermKind::GroupRef(target_id) => {
                // Follow group references transparently so reusable groups are validated under the pattern ancestor.
                check_pattern_complex_descendants(view, target_id, visited)?;
            }
        }
    }
    // Pop current node before returning so sibling DAG paths referencing the same subgraph can re-check it.
    visited.pop();
    Ok(())
}

/// Validates that no direct member of an unordered sequence specifies `dfdl:inputValueCalc`.
///
/// Prefers the pre-compiled AST stored on `input_value_calc_prop` when diagnosing a sibling
/// relative path (`../<step>`), falling back to `parse_expr` only for uncompiled expressions.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any direct member of a
/// `SequenceKind::Unordered` sequence defines `dfdl:inputValueCalc`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Unordered Sequences)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc`)
pub fn validate_unordered_sequence_ivc(compiled: &CompiledSchema) -> DFDLResult<()> {
    use alloc::string::String;
    use dfdl_core::expr::ExprAst;

    /// Walks an expression AST to find the first relative `../<step>` path local name.
    fn find_unordered_parent_step(ast: &ExprAst) -> Option<String> {
        match ast {
            ExprAst::Path(p) => {
                let steps = p.steps();
                if !p.is_absolute() && steps.first().is_some_and(|s| s.is_parent()) {
                    if let Some(step) = steps.get(1) {
                        let name = step.local_name();
                        if !name.is_empty() {
                            return Some(String::from(name));
                        }
                    }
                }
                None
            }
            ExprAst::Unary { expr, .. } => find_unordered_parent_step(expr),
            ExprAst::Binary { left, right, .. } => {
                find_unordered_parent_step(left).or_else(|| find_unordered_parent_step(right))
            }
            ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => find_unordered_parent_step(cond)
                .or_else(|| find_unordered_parent_step(then_expr))
                .or_else(|| find_unordered_parent_step(else_expr)),
            ExprAst::FnCall { args, .. } => args.iter().find_map(find_unordered_parent_step),
            _ => None,
        }
    }

    for term in compiled.terms().iter() {
        if term.properties.sequence_kind == dfdl_sir::types::SequenceKind::Unordered {
            if let TermKind::Sequence(ref seq) = term.kind {
                for &mid in &seq.members {
                    if let Some(mterm) = compiled.terms().get(mid.0 as usize) {
                        if let Some(ivc_raw) = mterm.properties.input_value_calc_str() {
                            // Prefer the pre-compiled AST; fall back to parsing raw text only if absent.
                            let sibling_step = mterm
                                .properties
                                .input_value_calc_prop
                                .as_ref()
                                .and_then(|p| p.expr_ast())
                                .and_then(find_unordered_parent_step)
                                .or_else(|| {
                                    let trimmed = ivc_raw.trim();
                                    let inner = trimmed
                                        .strip_prefix('{')
                                        .and_then(|s| s.strip_suffix('}'))
                                        .unwrap_or(trimmed)
                                        .trim();
                                    dfdl_core::expr::parse_expr(inner)
                                        .ok()
                                        .and_then(|ast| find_unordered_parent_step(&ast))
                                });
                            let msg = if let Some(step) = sibling_step {
                                alloc::format!(
                                    "Schema Definition Error: Element '{}' in an unordered sequence cannot specify dfdl:inputValueCalc (No element corresponding to step '{}' in unordered sequence branch)",
                                    mterm.name.local_name, step
                                )
                            } else {
                                alloc::format!(
                                    "Schema Definition Error: Element '{}' in an unordered sequence cannot specify dfdl:inputValueCalc",
                                    mterm.name.local_name
                                )
                            };
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Emits non-fatal `FacetsContradict` warnings when `xs:enumeration` members conflict with
/// `xs:minLength`, `xs:maxLength`, or `xs:length` facets on `props`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.3.1–§4.3.5)
pub fn check_facets_contradict_warnings(
    props: &crate::ir::ResolvedProperties,
    warnings: &mut Vec<alloc::string::String>,
) {
    let facets = &props.facets;
    if facets.enumeration.is_empty() {
        return;
    }
    for ev in &facets.enumeration {
        let ev_len = ev.chars().count();
        if let Some(min_l) = facets.min_length {
            if ev_len < min_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet minLength ({})",
                    ev, min_l
                ));
            }
        }
        if let Some(max_l) = facets.max_length {
            if ev_len > max_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet maxLength ({})",
                    ev, max_l
                ));
            }
        }
        if let Some(exact_l) = facets.length {
            if ev_len != exact_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet length ({})",
                    ev, exact_l
                ));
            }
        }
    }
}


#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use crate::builder::SchemaBuilder;
    use crate::ir::{
        CompiledChoice, CompiledElement, CompiledSequence, CompiledType, LengthKind,
        Representation, ResolvedProperties, TermKind,
    };
    use dfdl_core::error::DFDLErrorKind;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::types::QName;

    /// Verifies `validate_end_of_parent_element` climbs through nested `Sequence`/`Choice`
    /// wrappers and rejects `endOfParent` inside a `lengthKind="delimited"` parent element (`AUD-06`).
    #[test]
    fn test_aud06_end_of_parent_nested_inside_delimited_parent_rejected() {
        let mut b = SchemaBuilder::new();
        let eop_p = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::EndOfParent,
            ..Default::default()
        };
        let leaf = b
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                eop_p,
            )
            .expect("leaf");
        let inner_seq = b
            .add_term_with_props(
                QName::local("inner_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![leaf],
                }),
                ResolvedProperties::default(),
            )
            .expect("inner_seq");
        let mid_choice = b
            .add_term_with_props(
                QName::local("mid_choice"),
                TermKind::Choice(CompiledChoice {
                    branches: alloc::vec![inner_seq],
                }),
                ResolvedProperties::default(),
            )
            .expect("mid_choice");
        let outer_seq = b
            .add_term_with_props(
                QName::local("outer_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![mid_choice],
                }),
                ResolvedProperties::default(),
            )
            .expect("outer_seq");
        let parent_p = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            ..Default::default()
        };
        let root = b
            .add_term_with_props(
                QName::local("parent"),
                TermKind::Element(CompiledElement {
                    name: QName::local("parent"),
                    type_ir: CompiledType::Complex(outer_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                parent_p,
            )
            .expect("parent");
        b.set_root(root);
        let err = b
            .build()
            .expect_err("nested endOfParent under delimited parent must fail");
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
    }
}
