//! Compiled executable schema graph structures (`CompiledSchema`, `CompiledTerm`, etc.).

extern crate alloc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

enum PathTargetResolution<'a> {
    Resolved {
        matches: Vec<&'a CompiledTerm>,
        has_predicate: bool,
    },
    MissingRootStep(String),
    Unresolved,
}

fn parse_braced_expr(raw: &str) -> Option<crate::expr::ExprAst> {
    let trimmed = raw.trim();
    let expr = if trimmed.starts_with('{') && trimmed.ends_with('}') {
        trimmed[1..trimmed.len().saturating_sub(1)].trim()
    } else {
        trimmed
    };
    crate::expr::parse_expr(expr).ok()
}

fn unwrap_trace_ast(mut ast: &crate::expr::ExprAst) -> &crate::expr::ExprAst {
    while let crate::expr::ExprAst::FnCall { name, args } = ast {
        if name.local_name == "trace" && name.prefix.as_deref() != Some("fn") {
            if let Some(first) = args.first() {
                ast = first;
                continue;
            }
        }
        break;
    }
    ast
}

use super::enums::{LengthKind, NodeId};
use super::properties::{DfdlProp, ResolvedProperties};
use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::types::QName;

/// Compiled schema type definition (Simple or Complex).
#[derive(Debug, Clone, PartialEq)]
pub enum CompiledType {
    /// Simple type with primitive DFDL scalar type.
    Simple(DfdlSimpleType),
    /// Complex container type referencing a child sequence or choice `NodeId`.
    Complex(NodeId),
}

/// Compiled Element Information Item declaration in IR graph.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledElement {
    /// Qualified name of the element.
    pub name: QName,
    /// Compiled type definition.
    pub type_ir: CompiledType,
    /// Minimum allowed occurrences (minOccurs).
    pub min_occurs: usize,
    /// Maximum allowed occurrences (maxOccurs, None = unbounded).
    pub max_occurs: Option<usize>,
    /// Whether element supports nillable state.
    pub is_nillable: bool,
    /// Optional element default value.
    pub default_value: Option<DfdlValue>,
}

/// Compiled sequence group representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledSequence {
    /// Ordered list of member term `NodeId` references.
    pub members: Vec<NodeId>,
}

/// Compiled choice group representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledChoice {
    /// List of alternative branch term `NodeId` references.
    pub branches: Vec<NodeId>,
}

/// Executable schema term kind.
#[derive(Debug, Clone, PartialEq)]
pub enum TermKind {
    /// Element term.
    Element(CompiledElement),
    /// Sequence group term.
    Sequence(CompiledSequence),
    /// Choice group term.
    Choice(CompiledChoice),
    /// Group reference term.
    GroupRef(NodeId),
}

/// Executable schema term combining identifier, QName, term kind, and interned resolved properties.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTerm {
    /// Unique internal node identifier.
    pub id: NodeId,
    /// Qualified name of the term.
    pub name: QName,
    /// Specific term kind (Element, Sequence, Choice, GroupRef).
    pub kind: TermKind,
    /// Interned DFDL property set shared across identical property configurations.
    pub properties: Arc<ResolvedProperties>,
}

/// Immutable, fully validated compiled DFDL schema intermediate representation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompiledSchema {
    /// Root entry element `NodeId`.
    pub root_element_id: NodeId,
    /// Immutable graph arena storing compiled terms by `NodeId`.
    pub terms: Vec<CompiledTerm>,
    /// Table of DFDL variables defined in schema (§7).
    pub variable_map: crate::expr::variables::VariableMap,
    /// Inverse of the `allowSignedIntegerLength1Bit` tunable. Defaults to `false`, i.e. 1-bit
    /// signed binary integers are allowed (they behave as unsigned); when `true` they are an error.
    pub disallow_signed_integer_length_1bit: bool,
    /// `maxOccursBounds` tunable: upper bound on array occurrences parsed; `None` means unlimited.
    pub max_occurs_bounds: Option<usize>,
    /// Policy for resolving unqualified path steps in expressions (§23).
    pub unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
    /// `maxHexBinaryLengthInBytes` tunable: maximum allowed byte length for xs:hexBinary values.
    pub max_hex_binary_length_in_bytes: Option<usize>,
    /// `maxSkipLengthInBytes` tunable: maximum allowed byte length for leadingSkip and trailingSkip.
    pub max_skip_length_in_bytes: usize,
    /// Inverse of the `allowExpressionResultCoercion` tunable. Defaults to `false`, i.e.
    /// expression result automatic coercion is allowed.
    pub disallow_expression_result_coercion: bool,
    /// Precomputed cache of whether each term has physical representation in the data stream.
    /// Indexed by NodeId.0 as usize for O(1) zero-allocation lookup.
    pub term_representation: Vec<bool>,
    /// Schema Definition Warnings emitted during schema compilation (not escalated to errors).
    pub warnings: Vec<alloc::string::String>,
    /// Optional source file or model identifier associated with this compiled schema.
    pub source_name: Option<alloc::string::String>,
}

impl CompiledSchema {
    /// Precomputes the representation table for all registered terms.
    pub fn precompute_term_representations(&mut self) {
        let max_id = self.terms.iter().map(|t| t.id.0 as usize).max().unwrap_or(0);
        let mut rep = alloc::vec![false; max_id.saturating_add(1)];
        let mut visited = alloc::vec::Vec::new();
        for term in &self.terms {
            visited.clear();
            let has_rep = self.term_has_representation_impl(term.id, &mut visited);
            if let Some(slot) = rep.get_mut(term.id.0 as usize) {
                *slot = has_rep;
            }
        }
        self.term_representation = rep;
    }

    /// Resolves a term by `NodeId` from the schema graph arena.
    #[inline]
    #[must_use]
    pub fn get_term(&self, id: NodeId) -> Option<&CompiledTerm> {
        let idx = id.0 as usize;
        if let Some(term) = self.terms.get(idx) {
            if term.id == id {
                return Some(term);
            }
        }
        self.terms.iter().find(|t| t.id == id)
    }

    /// Returns the root `CompiledTerm` of the schema graph.
    #[must_use]
    pub fn root_term(&self) -> Option<&CompiledTerm> {
        self.get_term(self.root_element_id)
    }

    /// Finds a compiled element term NodeId by local name.
    #[must_use]
    pub fn find_term_by_name(&self, name: &str) -> Option<NodeId> {
        let clean = name.split(':').next_back().unwrap_or(name);
        self.terms
            .iter()
            .find(|t| t.name.local_name == clean)
            .map(|t| t.id)
    }

    /// Determines whether a term has physical representation in the data stream (§9.2, §11.3).
    ///
    /// An element has representation if:
    /// - It does NOT have `dfdl:inputValueCalc` specified, AND
    /// - Either it has framing (`dfdl:initiator` / `dfdl:terminator`), OR
    /// - It is a simple element, OR
    /// - It is a complex element containing at least one child term that has representation.
    #[inline]
    #[must_use]
    pub fn term_has_representation(&self, term_id: NodeId) -> bool {
        if let Some(&has_rep) = self.term_representation.get(term_id.0 as usize) {
            has_rep
        } else {
            let mut visited = alloc::vec::Vec::new();
            self.term_has_representation_impl(term_id, &mut visited)
        }
    }

    fn term_has_representation_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let term = match self.get_term(term_id) {
            Some(t) => t,
            None => return false,
        };

        // If the element has inputValueCalc, it NEVER has representation in the data stream (§11.3)
        if term.properties.input_value_calc_prop.is_some() {
            return false;
        }

        // If the term has a non-empty initiator or terminator, it has representation (§9.2)
        if term
            .properties
            .initiator_str()
            .is_some_and(|s| !s.is_empty())
            || term
                .properties
                .terminator_str()
                .is_some_and(|s| !s.is_empty())
        {
            return true;
        }

        match &term.kind {
            TermKind::Element(elem) => match &elem.type_ir {
                CompiledType::Simple(_) => true,
                CompiledType::Complex(child_id) => {
                    if matches!(
                        term.properties.length_kind,
                        LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern
                    ) {
                        true
                    } else {
                        self.term_has_representation_impl(*child_id, visited)
                    }
                }
            },
            TermKind::Sequence(seq) => {
                for &member_id in &seq.members {
                    if self.term_has_representation_impl(member_id, visited) {
                        return true;
                    }
                }
                false
            }
            TermKind::Choice(choice) => {
                for &branch_id in &choice.branches {
                    if self.term_has_representation_impl(branch_id, visited) {
                        return true;
                    }
                }
                false
            }
            TermKind::GroupRef(ref_id) => self.term_has_representation_impl(*ref_id, visited),
        }
    }

    /// Returns `true` if `term_id` strictly requires reading or consuming non-empty
    /// physical representation from the bitstream (mandatory element, delimiter, or all choice branches).
    #[must_use]
    pub fn term_requires_representation(&self, term_id: NodeId) -> bool {
        let mut visited = alloc::vec::Vec::new();
        self.term_requires_representation_impl(term_id, &mut visited)
    }

    fn term_requires_representation_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let term = match self.get_term(term_id) {
            Some(t) => t,
            None => return false,
        };

        // An inputValueCalc element never consumes data from the bitstream (§11.3).
        if term.properties.input_value_calc_prop.is_some() {
            return false;
        }

        if term
            .properties
            .initiator_str()
            .is_some_and(|s| !s.is_empty())
            || term
                .properties
                .terminator_str()
                .is_some_and(|s| !s.is_empty())
        {
            return true;
        }

        match &term.kind {
            TermKind::Element(elem) => match &elem.type_ir {
                CompiledType::Simple(_) => true,
                CompiledType::Complex(child_id) => {
                    if matches!(
                        term.properties.length_kind,
                        LengthKind::Explicit | LengthKind::Prefixed | LengthKind::Pattern
                    ) {
                        true
                    } else {
                        self.term_requires_representation_impl(*child_id, visited)
                    }
                }
            },
            TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
                // Skip optional element members; only mandatory children require representation.
                if let Some(m_term) = self.get_term(member_id) {
                    if let TermKind::Element(ref m_el) = m_term.kind {
                        if m_el.min_occurs == 0 {
                            return false;
                        }
                    }
                }
                self.term_requires_representation_impl(member_id, visited)
            }),
            TermKind::Choice(choice) => {
                !choice.branches.is_empty()
                    && choice.branches.iter().all(|&branch_id| {
                        if let Some(b_term) = self.get_term(branch_id) {
                            if let TermKind::Element(ref b_el) = b_term.kind {
                                if b_el.min_occurs == 0 {
                                    return false;
                                }
                            }
                        }
                        self.term_requires_representation_impl(branch_id, visited)
                    })
            }
            TermKind::GroupRef(ref_id) => self.term_requires_representation_impl(*ref_id, visited),
        }
    }

    /// Returns `true` if `term_id` contains mandatory zero-representation evaluation work
    /// (such as a required `dfdl:inputValueCalc` element) that can still fail or succeed at EOF.
    #[must_use]
    pub fn term_has_required_zero_repr_work(&self, term_id: NodeId) -> bool {
        let mut visited = alloc::vec::Vec::new();
        self.term_has_required_zero_repr_work_impl(term_id, &mut visited)
    }

    fn term_has_required_zero_repr_work_impl(
        &self,
        term_id: NodeId,
        visited: &mut alloc::vec::Vec<NodeId>,
    ) -> bool {
        if visited.contains(&term_id) {
            return false;
        }
        visited.push(term_id);

        let term = match self.get_term(term_id) {
            Some(t) => t,
            None => return false,
        };

        if term.properties.input_value_calc_prop.is_some() {
            return true;
        }

        match &term.kind {
            TermKind::Element(elem) => match &elem.type_ir {
                CompiledType::Simple(_) => false,
                CompiledType::Complex(child_id) => {
                    self.term_has_required_zero_repr_work_impl(*child_id, visited)
                }
            },
            TermKind::Sequence(seq) => seq.members.iter().any(|&member_id| {
                if let Some(m_term) = self.get_term(member_id) {
                    if let TermKind::Element(ref m_el) = m_term.kind {
                        if m_el.min_occurs == 0 {
                            return false;
                        }
                    }
                }
                self.term_has_required_zero_repr_work_impl(member_id, visited)
            }),
            TermKind::Choice(choice) => {
                !choice.branches.is_empty()
                    && choice.branches.iter().all(|&branch_id| {
                        if let Some(b_term) = self.get_term(branch_id) {
                            if let TermKind::Element(ref b_el) = b_term.kind {
                                if b_el.min_occurs == 0 {
                                    return false;
                                }
                            }
                        }
                        self.term_has_required_zero_repr_work_impl(branch_id, visited)
                    })
            }
            TermKind::GroupRef(ref_id) => {
                self.term_has_required_zero_repr_work_impl(*ref_id, visited)
            }
        }
    }

    /// Finds a compiled element term by traversing an `InfosetPath` from schema root.
    #[must_use]
    pub fn find_term_by_path(&self, path: &crate::types::InfosetPath) -> Option<&CompiledTerm> {
        let steps = path.steps();
        if steps.is_empty() {
            return self.root_term();
        }
        let root = self.root_term()?;
        let clean_root = root
            .name
            .local_name
            .split(':')
            .next_back()
            .unwrap_or(&root.name.local_name);

        let mut idx = 0;
        if let Some(first) = steps.first() {
            let clean_first = first.local_name();
            if clean_first == clean_root {
                idx = 1;
            }
        }

        let mut curr_term = root;
        while idx < steps.len() {
            let step = steps.get(idx)?;
            if step.is_self() || step.is_parent() {
                idx = idx.saturating_add(1);
                continue;
            }

            let target_name = step.local_name();
            let found = self.find_child_element_term(curr_term.id, target_name)?;
            curr_term = found;
            idx = idx.saturating_add(1);
        }

        Some(curr_term)
    }

    fn find_child_element_term(
        &self,
        parent_id: NodeId,
        child_name: &str,
    ) -> Option<&CompiledTerm> {
        let parent = self.get_term(parent_id)?;
        match &parent.kind {
            TermKind::Element(el) => {
                if let CompiledType::Complex(seq_id) = el.type_ir {
                    self.find_child_element_term(seq_id, child_name)
                } else {
                    None
                }
            }
            TermKind::Sequence(seq) => {
                for &member_id in &seq.members {
                    if let Some(term) = self.get_term(member_id) {
                        if term.name.local_name == child_name {
                            return Some(term);
                        }
                        if let Some(deep) = self.find_child_element_term(member_id, child_name) {
                            return Some(deep);
                        }
                    }
                }
                None
            }
            TermKind::Choice(ch) => {
                for &branch_id in &ch.branches {
                    if let Some(term) = self.get_term(branch_id) {
                        if term.name.local_name == child_name {
                            return Some(term);
                        }
                        if let Some(deep) = self.find_child_element_term(branch_id, child_name) {
                            return Some(deep);
                        }
                    }
                }
                None
            }
            TermKind::GroupRef(target_id) => self.find_child_element_term(*target_id, child_name),
        }
    }

    /// Finds direct child element terms of `parent_id` whose local name matches `child_name`,
    /// recursing only through sequence, choice, and group-ref model groups (not into child complex elements).
    fn find_direct_child_element_terms<'a>(
        &'a self,
        parent_id: NodeId,
        child_name: &str,
        results: &mut Vec<&'a CompiledTerm>,
    ) {
        let mut visited = Vec::new();
        self.find_direct_child_element_terms_impl(parent_id, child_name, true, &mut visited, results);
    }

    fn find_direct_child_element_terms_impl<'a>(
        &'a self,
        node_id: NodeId,
        child_name: &str,
        descend_into_element: bool,
        visited: &mut Vec<NodeId>,
        results: &mut Vec<&'a CompiledTerm>,
    ) {
        if visited.contains(&node_id) {
            return;
        }
        visited.push(node_id);

        let Some(node) = self.get_term(node_id) else {
            return;
        };
        match &node.kind {
            TermKind::Element(el) => {
                if descend_into_element {
                    if let CompiledType::Complex(seq_id) = el.type_ir {
                        self.find_direct_child_element_terms_impl(
                            seq_id,
                            child_name,
                            false,
                            visited,
                            results,
                        );
                    }
                }
            }
            TermKind::Sequence(seq) => {
                for &member_id in &seq.members {
                    if let Some(term) = self.get_term(member_id) {
                        if matches!(term.kind, TermKind::Element(_)) {
                            let local = term
                                .name
                                .local_name
                                .split(':')
                                .next_back()
                                .unwrap_or(&term.name.local_name);
                            if local == child_name {
                                results.push(term);
                            }
                        } else {
                            self.find_direct_child_element_terms_impl(
                                member_id,
                                child_name,
                                false,
                                visited,
                                results,
                            );
                        }
                    }
                }
            }
            TermKind::Choice(ch) => {
                for &branch_id in &ch.branches {
                    if let Some(term) = self.get_term(branch_id) {
                        if matches!(term.kind, TermKind::Element(_)) {
                            let local = term
                                .name
                                .local_name
                                .split(':')
                                .next_back()
                                .unwrap_or(&term.name.local_name);
                            if local == child_name {
                                results.push(term);
                            }
                        } else {
                            self.find_direct_child_element_terms_impl(
                                branch_id,
                                child_name,
                                false,
                                visited,
                                results,
                            );
                        }
                    }
                }
            }
            TermKind::GroupRef(target_id) => {
                self.find_direct_child_element_terms_impl(
                    *target_id,
                    child_name,
                    false,
                    visited,
                    results,
                );
            }
        }
    }

    /// Computes for each term ID in `self.terms` the stack of enclosing `Element` `NodeId`s
    /// (from root down to the element itself, or innermost enclosing element for groups).
    fn build_element_ancestor_stacks(&self) -> Vec<Vec<NodeId>> {
        let mut stacks: Vec<Vec<NodeId>> = alloc::vec![Vec::new(); self.terms.len()];
        let mut visited: Vec<bool> = alloc::vec![false; self.terms.len()];
        let mut elem_stack: Vec<NodeId> = Vec::new();
        self.collect_ancestor_stacks_dfs(
            self.root_element_id,
            &mut elem_stack,
            &mut visited,
            &mut stacks,
        );
        stacks
    }

    fn collect_ancestor_stacks_dfs(
        &self,
        term_id: NodeId,
        elem_stack: &mut Vec<NodeId>,
        visited: &mut [bool],
        stacks: &mut [Vec<NodeId>],
    ) {
        let idx = term_id.0 as usize;
        if visited.get(idx).copied().unwrap_or(true) {
            return;
        }
        if let Some(slot) = visited.get_mut(idx) {
            *slot = true;
        }
        let Some(term) = self.get_term(term_id) else {
            return;
        };
        match &term.kind {
            TermKind::Element(el) => {
                elem_stack.push(term_id);
                if let Some(stack_slot) = stacks.get_mut(idx) {
                    *stack_slot = elem_stack.clone();
                }
                if let CompiledType::Complex(child_id) = el.type_ir {
                    self.collect_ancestor_stacks_dfs(child_id, elem_stack, visited, stacks);
                }
                let _ = elem_stack.pop();
            }
            TermKind::Sequence(seq) => {
                if let Some(stack_slot) = stacks.get_mut(idx) {
                    *stack_slot = elem_stack.clone();
                }
                for &member_id in &seq.members {
                    self.collect_ancestor_stacks_dfs(member_id, elem_stack, visited, stacks);
                }
            }
            TermKind::Choice(ch) => {
                if let Some(stack_slot) = stacks.get_mut(idx) {
                    *stack_slot = elem_stack.clone();
                }
                for &branch_id in &ch.branches {
                    self.collect_ancestor_stacks_dfs(branch_id, elem_stack, visited, stacks);
                }
            }
            TermKind::GroupRef(target_id) => {
                if let Some(stack_slot) = stacks.get_mut(idx) {
                    *stack_slot = elem_stack.clone();
                }
                self.collect_ancestor_stacks_dfs(*target_id, elem_stack, visited, stacks);
            }
        }
    }

    /// Validates all path expressions in the compiled schema to ensure query-style paths
    /// (paths referencing array elements without index predicates) and static function signatures
    /// conform to DFDL §23, recording path-related warnings onto `self.warnings`.
    pub fn validate_query_style_paths(&mut self) -> DFDLResult<()> {
        let ancestor_stacks = self.build_element_ancestor_stacks();
        let ambig_counts = self.collect_ambiguous_count_targets(&ancestor_stacks);
        let mut path_warnings: Vec<String> = Vec::new();
        for term in &self.terms {
            if !term.properties.in_scope_namespaces.is_empty() {
                let ns = &term.properties.in_scope_namespaces;
                let with_elem_ctx = |err: DFDLError| -> DFDLError {
                    let msg = alloc::format!("{}", err);
                    if msg.contains(&term.name.local_name) {
                        err
                    } else {
                        DFDLError::new(
                            err.kind,
                            &alloc::format!("{} on element '{}'", msg, term.name.local_name),
                        )
                    }
                };
                if let Some(expr_str) = term.properties.input_value_calc_str() {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                if let Some(expr_str) = term.properties.output_value_calc_str() {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                if let Some(expr_str) = term.properties.length_expr_str() {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                if let Some(expr_str) = term.properties.occurs_count_expr_str() {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                if let Some(ref expr_str) = term.properties.discriminator {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                if let Some(expr_str) = term.properties.byte_order_expr_str() {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                if let Some(ref expr_str) = term.properties.choice_dispatch_key {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                for assert in &term.properties.asserts {
                    crate::expr::validate_expression_namespaces(&assert.test_expr, ns).map_err(with_elem_ctx)?;
                }
                for (_, _, expr_str) in &term.properties.set_variables_compiled {
                    crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                }
                for (_, _, opt_expr) in &term.properties.new_variable_instances_compiled {
                    if let Some(ref expr_str) = opt_expr {
                        crate::expr::validate_expression_namespaces(expr_str, ns).map_err(with_elem_ctx)?;
                    }
                }
            }
            let ctx_stack = ancestor_stacks
                .get(term.id.0 as usize)
                .filter(|v| !v.is_empty())
                .map(|v| v.as_slice());
            self.validate_term_exprs(term, ctx_stack, &ambig_counts, &mut path_warnings)?;
        }
        for w in path_warnings {
            if !self.warnings.contains(&w) {
                self.warnings.push(w);
            }
        }
        Ok(())
    }

    fn validate_term_exprs(
        &self,
        term: &CompiledTerm,
        ctx_stack: Option<&[NodeId]>,
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        let elem_qname = term.name.prefix.as_ref().map_or_else(
            || {
                if let Some(ref ns) = term.name.namespace {
                    if let Some((pfx, _)) = term
                        .properties
                        .in_scope_namespaces
                        .iter()
                        .find(|(p, uri)| !p.is_empty() && uri == ns.as_str())
                    {
                        return alloc::format!("{}:{}", pfx, term.name.local_name);
                    }
                }
                term.name.local_name.clone()
            },
            |pfx| alloc::format!("{}:{}", pfx, term.name.local_name),
        );
        let wrap_past_root = |raw_expr: &str, res: DFDLResult<()>| -> DFDLResult<()> {
            match res {
                Ok(()) => Ok(()),
                Err(err) => {
                    let msg = alloc::format!("{}", err);
                    if msg.contains("navigates past root element") {
                        let inner = raw_expr.trim();
                        let inner = inner
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix('}'))
                            .unwrap_or(inner)
                            .trim();
                        Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Relative path '{}' navigates past root element on element '{}'",
                                inner,
                                elem_qname
                            ),
                        ))
                    } else {
                        Err(err)
                    }
                }
            }
        };
        if let Some(ref prop) = term.properties.input_value_calc_prop {
            let raw = prop.raw_expr().unwrap_or("");
            let res = match prop {
                DfdlProp::Expression(expr) => {
                    self.check_ast_query_paths(&expr.ast, ctx_stack, count_mults, warnings)
                }
                DfdlProp::Constant(raw) => {
                    self.validate_expr_query_paths(raw, ctx_stack, count_mults, warnings)
                }
            };
            wrap_past_root(raw, res)?;
        }
        if let Some(ref prop) = term.properties.output_value_calc_prop {
            let raw = prop.raw_expr().unwrap_or("");
            let res = match prop {
                DfdlProp::Expression(expr) => {
                    self.check_ast_query_paths(&expr.ast, ctx_stack, count_mults, warnings)
                }
                DfdlProp::Constant(raw) => {
                    self.validate_expr_query_paths(raw, ctx_stack, count_mults, warnings)
                }
            };
            wrap_past_root(raw, res)?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.length_prop {
            let raw = term
                .properties
                .length_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.occurs_count_prop {
            Self::validate_occurs_count_ast(&expr.ast, &elem_qname, false)?;
            let raw = term
                .properties
                .occurs_count_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.terminator_prop {
            let raw = term
                .properties
                .terminator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.initiator_prop {
            let raw = term
                .properties
                .initiator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, count_mults, warnings),
            )?;
        }
        if let Some(DfdlProp::Expression(ref expr)) = term.properties.separator_prop {
            let raw = term
                .properties
                .separator_prop
                .as_ref()
                .and_then(DfdlProp::raw_expr)
                .unwrap_or("");
            wrap_past_root(
                raw,
                self.check_ast_query_paths(&expr.ast, ctx_stack, count_mults, warnings),
            )?;
        }
        if let Some(ref expr_str) = term.properties.discriminator {
            wrap_past_root(
                expr_str,
                self.validate_expr_query_paths(expr_str, ctx_stack, count_mults, warnings),
            )?;
        }
        for assert in &term.properties.asserts {
            if let TermKind::Element(ref el) = term.kind {
                if matches!(el.type_ir, CompiledType::Complex(_)) {
                    if let Some(ref ast) = parse_braced_expr(&assert.test_expr) {
                        fn find_complex_self_cast(ast: &crate::expr::ExprAst) -> Option<&str> {
                            match ast {
                                crate::expr::ExprAst::FnCall { name, args } => {
                                    if name
                                        .prefix
                                        .as_deref()
                                        .is_some_and(|p| p == "xs" || p == "xsd")
                                        && args.first().is_some_and(|a| {
                                            matches!(
                                                unwrap_trace_ast(a),
                                                crate::expr::ExprAst::Path(p)
                                                    if !p.is_absolute()
                                                        && p.steps().len() == 1
                                                        && p.steps().first().is_some_and(|s| s.is_self())
                                            )
                                        })
                                    {
                                        return Some(name.local_name.as_str());
                                    }
                                    for a in args {
                                        if let Some(found) = find_complex_self_cast(a) {
                                            return Some(found);
                                        }
                                    }
                                    None
                                }
                                crate::expr::ExprAst::Unary { expr, .. } => {
                                    find_complex_self_cast(expr)
                                }
                                crate::expr::ExprAst::Binary { left, right, .. } => {
                                    find_complex_self_cast(left)
                                        .or_else(|| find_complex_self_cast(right))
                                }
                                crate::expr::ExprAst::IfThenElse {
                                    cond,
                                    then_expr,
                                    else_expr,
                                } => find_complex_self_cast(cond)
                                    .or_else(|| find_complex_self_cast(then_expr))
                                    .or_else(|| find_complex_self_cast(else_expr)),
                                _ => None,
                            }
                        }
                        if let Some(cast_ty) = find_complex_self_cast(ast) {
                            let inner = assert.test_expr.trim();
                            let inner = inner
                                .strip_prefix('{')
                                .and_then(|s| s.strip_suffix('}'))
                                .unwrap_or(inner)
                                .trim();
                            let msg = alloc::format!(
                                "Schema Definition Error: Complex element '{}' in expression '{}' cannot be converted to xs:{}",
                                elem_qname, inner, cast_ty
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
            wrap_past_root(
                &assert.test_expr,
                self.validate_expr_query_paths(&assert.test_expr, ctx_stack, count_mults, warnings),
            )?;
        }
        for (_, ast_opt, expr_str) in &term.properties.set_variables_compiled {
            let res = if let Some(ref ast) = ast_opt {
                self.check_ast_query_paths(ast, ctx_stack, count_mults, warnings)
            } else {
                self.validate_expr_query_paths(expr_str, ctx_stack, count_mults, warnings)
            };
            wrap_past_root(expr_str, res)?;
        }
        Ok(())
    }

    /// Validates that every path inside a `dfdl:occursCount` expression AST is either
    /// absolute or begins with an upward step (`..`) rather than descending locally or
    /// targeting a complex ancestor directly.
    fn validate_occurs_count_ast(
        ast: &crate::expr::ExprAst,
        elem_name: &str,
        allow_complex_parent: bool,
    ) -> DFDLResult<()> {
        match ast {
            crate::expr::ExprAst::Literal(_) | crate::expr::ExprAst::Variable(_) => Ok(()),
            crate::expr::ExprAst::Path(path) => {
                let steps = path.steps();
                if !path.is_absolute() {
                    if !allow_complex_parent
                        && steps.len() == 1
                        && steps.first().is_some_and(|s| s.is_parent())
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: Complex element '{}' cannot be converted to xs:unsignedLong",
                            elem_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                    if !steps.first().is_some_and(|s| s.is_parent()) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Path expression in dfdl:occursCount on element '{}' must be absolute or begin with an upward step (..), but was '{}'",
                            elem_name,
                            path
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                for step in steps {
                    if let Some(ref pred) = step.predicate_expr {
                        let wrapped = alloc::format!("{{{}}}", pred);
                        if let Some(pred_ast) = parse_braced_expr(&wrapped) {
                            Self::validate_occurs_count_ast(&pred_ast, elem_name, false)?;
                        }
                    }
                }
                Ok(())
            }
            crate::expr::ExprAst::Unary { expr, .. } => {
                Self::validate_occurs_count_ast(expr, elem_name, false)
            }
            crate::expr::ExprAst::Binary { left, right, .. } => {
                Self::validate_occurs_count_ast(left, elem_name, false)?;
                Self::validate_occurs_count_ast(right, elem_name, false)
            }
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                Self::validate_occurs_count_ast(cond, elem_name, false)?;
                Self::validate_occurs_count_ast(then_expr, elem_name, false)?;
                Self::validate_occurs_count_ast(else_expr, elem_name, false)
            }
            crate::expr::ExprAst::FnCall { name, args } => {
                let accepts_node_arg0 = matches!(
                    name.local_name.as_str(),
                    "valueLength"
                        | "contentLength"
                        | "exists"
                        | "empty"
                        | "count"
                        | "local-name"
                        | "namespace-uri"
                );
                for (i, arg) in args.iter().enumerate() {
                    Self::validate_occurs_count_ast(arg, elem_name, i == 0 && accepts_node_arg0)?;
                }
                Ok(())
            }
        }
    }

    /// Collects `(seen_req_scalar, seen_optional, seen_array)` per `(path_str, last_step_raw)` across all `fn:count` sites.
    fn collect_ambiguous_count_targets(
        &self,
        ancestor_stacks: &[Vec<NodeId>],
    ) -> alloc::collections::BTreeMap<(String, String), (bool, bool, bool)> {
        let mut seen: alloc::collections::BTreeMap<(String, String), (bool, bool, bool)> =
            alloc::collections::BTreeMap::new();
        for term in &self.terms {
            let ctx_stack = ancestor_stacks
                .get(term.id.0 as usize)
                .filter(|v| !v.is_empty())
                .map(|v| v.as_slice());
            if let Some(ref prop) = term.properties.input_value_calc_prop {
                match prop {
                    DfdlProp::Expression(e) => {
                        self.collect_count_targets_in_ast(&e.ast, ctx_stack, &mut seen)
                    }
                    DfdlProp::Constant(s) => {
                        if let Some(ast) = parse_braced_expr(s) {
                            self.collect_count_targets_in_ast(&ast, ctx_stack, &mut seen);
                        }
                    }
                }
            }
            if let Some(ref prop) = term.properties.output_value_calc_prop {
                match prop {
                    DfdlProp::Expression(e) => {
                        self.collect_count_targets_in_ast(&e.ast, ctx_stack, &mut seen)
                    }
                    DfdlProp::Constant(s) => {
                        if let Some(ast) = parse_braced_expr(s) {
                            self.collect_count_targets_in_ast(&ast, ctx_stack, &mut seen);
                        }
                    }
                }
            }
            if let Some(DfdlProp::Expression(ref e)) = term.properties.occurs_count_prop {
                self.collect_count_targets_in_ast(&e.ast, ctx_stack, &mut seen);
            }
            if let Some(ref s) = term.properties.discriminator {
                if let Some(ast) = parse_braced_expr(s) {
                    self.collect_count_targets_in_ast(&ast, ctx_stack, &mut seen);
                }
            }
            for assert in &term.properties.asserts {
                if let Some(ast) = parse_braced_expr(&assert.test_expr) {
                    self.collect_count_targets_in_ast(&ast, ctx_stack, &mut seen);
                }
            }
        }
        seen
    }

    fn collect_count_targets_in_ast(
        &self,
        ast: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        seen: &mut alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
    ) {
        match ast {
            crate::expr::ExprAst::FnCall { name, args } => {
                let is_xpath = name
                    .prefix
                    .as_deref()
                    .is_none_or(|p| p == "fn" || p == "xpath");
                if is_xpath && name.local_name == "count" && args.len() == 1 {
                    if let Some(arg) = args.first() {
                        self.record_count_arg_multiplicity(arg, context_stack, seen);
                    }
                }
                for a in args {
                    self.collect_count_targets_in_ast(a, context_stack, seen);
                }
            }
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                self.collect_count_targets_in_ast(cond, context_stack, seen);
                self.collect_count_targets_in_ast(then_expr, context_stack, seen);
                self.collect_count_targets_in_ast(else_expr, context_stack, seen);
            }
            crate::expr::ExprAst::Unary { expr, .. } => {
                self.collect_count_targets_in_ast(expr, context_stack, seen);
            }
            crate::expr::ExprAst::Binary { left, right, .. } => {
                self.collect_count_targets_in_ast(left, context_stack, seen);
                self.collect_count_targets_in_ast(right, context_stack, seen);
            }
            _ => {}
        }
    }

    fn record_count_arg_multiplicity(
        &self,
        arg: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        seen: &mut alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
    ) {
        match arg {
            crate::expr::ExprAst::Path(path) => {
                if let PathTargetResolution::Resolved {
                    matches,
                    has_predicate: false,
                    ..
                } = self.resolve_path_target_from(path, context_stack)
                {
                    let step_raw = path
                        .last_step()
                        .map(|s| alloc::string::ToString::to_string(s.raw_target()))
                        .unwrap_or_default();
                    let key = (alloc::format!("{}", path), step_raw);
                    let entry = seen.entry(key).or_insert((false, false, false));
                    for t in matches {
                        if let TermKind::Element(ref el) = t.kind {
                            if el.max_occurs.is_none() || el.max_occurs > Some(1) {
                                entry.2 = true;
                            } else if el.min_occurs == 0 {
                                entry.1 = true;
                            } else {
                                entry.0 = true;
                            }
                        }
                    }
                }
            }
            crate::expr::ExprAst::IfThenElse {
                then_expr,
                else_expr,
                ..
            } => {
                self.record_count_arg_multiplicity(then_expr, context_stack, seen);
                self.record_count_arg_multiplicity(else_expr, context_stack, seen);
            }
            _ => {}
        }
    }

    fn validate_expr_query_paths(
        &self,
        raw_expr: &str,
        context_stack: Option<&[NodeId]>,
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        if let Some(ast) = parse_braced_expr(raw_expr) {
            self.check_ast_query_paths(&ast, context_stack, count_mults, warnings)?;
        }
        Ok(())
    }

    fn check_ast_query_paths(
        &self,
        ast: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        match ast {
            crate::expr::ExprAst::Path(ref path) => {
                self.check_path_for_query_style_from(path, context_stack, warnings)?;
            }
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                fn infer_static_expr_type(node: &crate::expr::ExprAst) -> Option<&'static str> {
                    match unwrap_trace_ast(node) {
                        crate::expr::ExprAst::Literal(val) => match val {
                            DfdlValue::String(_) => Some("String"),
                            DfdlValue::Double(_) | DfdlValue::Float(_) => Some("Double"),
                            DfdlValue::Int(_)
                            | DfdlValue::Long(_)
                            | DfdlValue::Short(_)
                            | DfdlValue::Byte(_)
                            | DfdlValue::UnsignedInt(_)
                            | DfdlValue::UnsignedLong(_)
                            | DfdlValue::UnsignedShort(_)
                            | DfdlValue::UnsignedByte(_) => Some("Long"),
                            _ => None,
                        },
                        crate::expr::ExprAst::Binary { op, left, right } => match op {
                            crate::expr::ast::BinaryOp::Div => Some("Double"),
                            crate::expr::ast::BinaryOp::Add
                            | crate::expr::ast::BinaryOp::Sub
                            | crate::expr::ast::BinaryOp::Mul => {
                                match (infer_static_expr_type(left), infer_static_expr_type(right)) {
                                    (Some("Double"), _) | (_, Some("Double")) => Some("Double"),
                                    (Some("Long"), Some("Long")) => Some("Long"),
                                    _ => None,
                                }
                            }
                            _ => None,
                        },
                        crate::expr::ExprAst::FnCall { name, .. } => match name.local_name.as_str() {
                            "concat" | "string" | "substring" | "substring-before" | "substring-after" => {
                                Some("String")
                            }
                            "double" | "float" => Some("Double"),
                            _ => None,
                        },
                        _ => None,
                    }
                }
                if let (Some(t_ty), Some(e_ty)) = (
                    infer_static_expr_type(then_expr),
                    infer_static_expr_type(else_expr),
                ) {
                    if (t_ty == "String") != (e_ty == "String") {
                        let msg = alloc::format!(
                            "Schema Definition Error: If-expression branches must have similar types: {} vs {}",
                            t_ty,
                            e_ty
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
                self.check_ast_query_paths(cond, context_stack, count_mults, warnings)?;
                self.check_ast_query_paths(then_expr, context_stack, count_mults, warnings)?;
                self.check_ast_query_paths(else_expr, context_stack, count_mults, warnings)?;
            }
            crate::expr::ExprAst::Unary { expr, .. } => {
                self.check_ast_query_paths(expr, context_stack, count_mults, warnings)?;
            }
            crate::expr::ExprAst::Binary { left, right, .. } => {
                self.check_ast_query_paths(left, context_stack, count_mults, warnings)?;
                self.check_ast_query_paths(right, context_stack, count_mults, warnings)?;
            }
            crate::expr::ExprAst::FnCall { ref name, ref args } => {
                let local = name.local_name.as_str();
                let is_xpath = name
                    .prefix
                    .as_deref()
                    .is_none_or(|p| p == "fn" || p == "xpath");
                let is_dfdl = name.prefix.as_deref() == Some("dfdl")
                    || name.namespace.as_deref()
                        == Some("http://www.ogf.org/dfdl/dfdl-1.0/");

                if is_xpath {
                    if local == "adjust-date-to-timezone" {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Unsupported function: fn:adjust-date-to-timezone",
                        ));
                    }
                    match local {
                        "contains" | "starts-with" | "ends-with" | "substring-before"
                        | "substring-after"
                            if args.len() != 2 =>
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: fn:{} requires 2 argument(s)",
                                local
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        "string-length" if args.len() != 1 => {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: fn:string-length requires 1 argument",
                            ));
                        }
                        "not" if args.len() != 1 => {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The function fn:not requires 1 argument",
                            ));
                        }
                        "exists" | "empty" | "count" if args.len() != 1 => {
                            let msg = alloc::format!(
                                "Schema Definition Error: The fn:{} function requires 1 argument(s)",
                                local
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        _ => {}
                    }
                }

                if is_dfdl && (local == "valueLength" || local == "contentLength") {
                    if let Some(arg0) = args.first() {
                        self.validate_length_fn_target(local, arg0, context_stack)?;
                    }
                    if let Some(crate::expr::ExprAst::Literal(crate::infoset::DfdlValue::String(
                        units,
                    ))) = args.get(1)
                    {
                        if units.eq_ignore_ascii_case("characters") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:{} lengthUnits 'characters' is not yet supported",
                                local
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if !units.eq_ignore_ascii_case("bits")
                            && !units.eq_ignore_ascii_case("bytes")
                        {
                            let msg = alloc::format!(
                                "Schema Definition Error: Unknown value for lengthUnits property: '{}'",
                                units
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }

                if is_xpath
                    && matches!(local, "ceiling" | "floor" | "round" | "abs" | "round-half-to-even")
                {
                    if let Some(arg0) = args.first() {
                        if let crate::expr::ExprAst::Path(ref p) = unwrap_trace_ast(arg0) {
                            if let PathTargetResolution::Resolved { matches, .. } =
                                self.resolve_path_target_from(p, context_stack)
                            {
                                if matches.iter().any(|t| {
                                    matches!(
                                        t.kind,
                                        TermKind::Element(ref el)
                                            if el.type_ir
                                                == CompiledType::Simple(
                                                    crate::infoset::value::DfdlSimpleType::HexBinary
                                                )
                                    )
                                }) {
                                    return Err(DFDLError::new_static(
                                        DFDLErrorKind::SchemaDefinition,
                                        "Schema Definition Error: Argument must be of numeric type but was HexBinary",
                                    ));
                                }
                            }
                        }
                    }
                }

                if is_xpath
                    && matches!(
                        local,
                        "count" | "exists" | "empty" | "not" | "exactly-one"
                    )
                {
                    if local == "count" {
                        if let Some(arg0) = args.first() {
                            self.validate_count_arg(arg0, context_stack, count_mults, warnings)?;
                        }
                    } else if local == "exists" || local == "empty" {
                        if let Some(arg0) = args.first() {
                            let inner = unwrap_trace_ast(arg0);
                            if let crate::expr::ExprAst::Path(ref p) = inner {
                                match self.resolve_path_target_from(p, context_stack) {
                                    PathTargetResolution::MissingRootStep(step_raw) => {
                                        let msg = alloc::format!(
                                            "Schema Definition Error: No element corresponding to step {} found",
                                            step_raw
                                        );
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &msg,
                                        ));
                                    }
                                    PathTargetResolution::Resolved {
                                        matches,
                                        has_predicate: false,
                                    } if matches.len() > 1 => {
                                        let last_step = p.last_step();
                                        let first_match = matches.first();
                                        let qdesc = match (first_match, last_step) {
                                            (Some(t), Some(st)) => {
                                                let clean = st.local_name();
                                                if let Some(ref ns) = t.name.namespace {
                                                    if let Some(pfx) = st.prefix() {
                                                        alloc::format!(
                                                            "{}:{{{}}}{}",
                                                            pfx,
                                                            ns.as_str(),
                                                            clean
                                                        )
                                                    } else {
                                                        alloc::format!("{{{}}}{}", ns.as_str(), clean)
                                                    }
                                                } else {
                                                    alloc::string::ToString::to_string(st.raw_target())
                                                }
                                            }
                                            _ => String::from("step"),
                                        };
                                        let msg = alloc::format!(
                                            "Schema Definition Error: query-style path expression: Path step '{}' ambiguous: matched {} distinct elements without index predicate",
                                            qdesc,
                                            matches.len()
                                        );
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &msg,
                                        ));
                                    }
                                    _ => {}
                                }
                            } else {
                                self.check_ast_query_paths(arg0, context_stack, count_mults, warnings)?;
                            }
                        }
                    } else {
                        for arg in args {
                            let inner = unwrap_trace_ast(arg);
                            if !matches!(inner, crate::expr::ExprAst::Path(_)) {
                                self.check_ast_query_paths(arg, context_stack, count_mults, warnings)?;
                            }
                        }
                    }
                } else {
                    for arg in args {
                        self.check_ast_query_paths(arg, context_stack, count_mults, warnings)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn validate_length_fn_target(
        &self,
        fn_local: &str,
        arg: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
    ) -> DFDLResult<()> {
        match unwrap_trace_ast(arg) {
            crate::expr::ExprAst::Path(path) => {
                let is_self_or_parent = path
                    .steps()
                    .last()
                    .is_some_and(|s| s.is_self() || s.is_parent());
                if !is_self_or_parent {
                    if let PathTargetResolution::Resolved {
                        matches,
                        has_predicate: false,
                    } = self.resolve_path_target_from(path, context_stack)
                    {
                        let has_array = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.max_occurs.is_none() || el.max_occurs > Some(1)
                            } else {
                                false
                            }
                        });
                        if has_array {
                            let msg = alloc::format!(
                                "Schema Definition Error: Argument to dfdl:{} cannot be a path to an array ({})",
                                fn_local,
                                path
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
                Ok(())
            }
            crate::expr::ExprAst::IfThenElse {
                then_expr,
                else_expr,
                ..
            } => {
                self.validate_length_fn_target(fn_local, then_expr, context_stack)?;
                self.validate_length_fn_target(fn_local, else_expr, context_stack)
            }
            crate::expr::ExprAst::Literal(val) => {
                let ty_name = val.simple_type().xsd_name();
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:{} Expected a path expression, not {}",
                    fn_local,
                    ty_name
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
            }
            _ => {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:{} Expected a path expression, not xs:string",
                    fn_local
                );
                Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
            }
        }
    }

    fn validate_count_arg(
        &self,
        arg: &crate::expr::ExprAst,
        context_stack: Option<&[NodeId]>,
        count_mults: &alloc::collections::BTreeMap<(String, String), (bool, bool, bool)>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        match unwrap_trace_ast(arg) {
            crate::expr::ExprAst::Path(path) => {
                let step_raw = path
                    .last_step()
                    .map(|s| alloc::string::ToString::to_string(s.raw_target()))
                    .unwrap_or_default();
                let key = (alloc::format!("{}", path), step_raw.clone());
                let mult_summary = count_mults.get(&key).copied().unwrap_or((false, false, false));
                if mult_summary.2 && (mult_summary.0 || mult_summary.1) {
                    let msg = alloc::format!(
                        "Schema Definition Error: Path step '{}' is ambiguous: can be an array or a non-array element",
                        step_raw
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                match self.resolve_path_target_from(path, context_stack) {
                    PathTargetResolution::MissingRootStep(missing) => {
                        let msg = alloc::format!(
                            "Schema Definition Error: No element corresponding to step {} found",
                            missing
                        );
                        Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg))
                    }
                    PathTargetResolution::Resolved {
                        matches,
                        has_predicate,
                    } => {
                        if has_predicate {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                        let has_array = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.max_occurs.is_none() || el.max_occurs > Some(1)
                            } else {
                                false
                            }
                        });
                        let has_optional = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.min_occurs == 0 && el.max_occurs == Some(1)
                            } else {
                                false
                            }
                        });
                        let has_req_scalar = matches.iter().any(|t| {
                            if let TermKind::Element(ref el) = t.kind {
                                el.min_occurs >= 1 && el.max_occurs == Some(1)
                            } else {
                                false
                            }
                        });
                        if has_array && (has_optional || has_req_scalar) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Path step '{}' is ambiguous: can be an array or a non-array element",
                                step_raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                        if !has_array && !has_optional && !mult_summary.1 {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                        if has_array
                            && path.last_step().is_some_and(|s| s.is_parent())
                        {
                            let w = String::from(
                                "Schema Definition Warning: deprecatedLastUpStepToResolveToArray: Last upward path step '..' resolving to an array is deprecated.",
                            );
                            if !warnings.contains(&w) {
                                warnings.push(w);
                            }
                        }
                        Ok(())
                    }
                    PathTargetResolution::Unresolved => Ok(()),
                }
            }
            crate::expr::ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                self.check_ast_query_paths(cond, context_stack, count_mults, warnings)?;
                if let (
                    crate::expr::ExprAst::Path(p_then),
                    crate::expr::ExprAst::Path(p_else),
                ) = (unwrap_trace_ast(then_expr), unwrap_trace_ast(else_expr))
                {
                    let is_strict_array = |p: &crate::types::InfosetPath| -> Option<bool> {
                        match self.resolve_path_target_from(p, context_stack) {
                            PathTargetResolution::Resolved {
                                matches,
                                has_predicate: false,
                            } => Some(matches.iter().any(|t| {
                                if let TermKind::Element(ref el) = t.kind {
                                    el.max_occurs.is_none() || el.max_occurs > Some(1)
                                } else {
                                    false
                                }
                            })),
                            PathTargetResolution::Resolved {
                                has_predicate: true,
                                ..
                            } => Some(false),
                            _ => None,
                        }
                    };
                    if let (Some(a), Some(b)) = (is_strict_array(p_then), is_strict_array(p_else)) {
                        if !a || !b {
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: The argument to fn:count must be an array",
                            ));
                        }
                    }
                }
                self.validate_count_arg(then_expr, context_stack, count_mults, warnings)?;
                self.validate_count_arg(else_expr, context_stack, count_mults, warnings)
            }
            _ => Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: The argument to fn:count must be an array",
            )),
        }
    }

    fn resolve_path_target_from<'a>(
        &'a self,
        path: &crate::types::InfosetPath,
        context_stack: Option<&[NodeId]>,
    ) -> PathTargetResolution<'a> {
        let steps = path.steps();
        if steps.is_empty() {
            return PathTargetResolution::Unresolved;
        }
        let Some(root) = self.root_term() else {
            return PathTargetResolution::Unresolved;
        };
        let mut stack: Vec<&CompiledTerm> = Vec::new();
        let mut idx = 0usize;

        if !path.is_absolute() {
            if let Some(ctx_ids) = context_stack {
                for &id in ctx_ids {
                    if let Some(t) = self.get_term(id) {
                        stack.push(t);
                    }
                }
            }
        }
        if stack.is_empty() {
            stack.push(root);
            let clean_root = root
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&root.name.local_name);
            if path.is_absolute() {
                if let Some(first) = steps.first() {
                    if first.local_name() == clean_root {
                        idx = 1;
                    } else if !first.is_self() && !first.is_parent() {
                        return PathTargetResolution::MissingRootStep(
                            alloc::string::ToString::to_string(first.raw_target()),
                        );
                    }
                }
            }
        }
        if idx == steps.len() {
            let pred = steps
                .last()
                .is_some_and(|s| s.index_predicate.is_some() || s.predicate_expr.is_some());
            return PathTargetResolution::Resolved {
                matches: stack.last().copied().into_iter().collect(),
                has_predicate: pred,
            };
        }
        let mut curr_term = match stack.last() {
            Some(&t) => t,
            None => return PathTargetResolution::Unresolved,
        };
        let mut final_matches: Vec<&CompiledTerm> = Vec::new();
        let mut final_pred = false;

        while idx < steps.len() {
            let Some(step) = steps.get(idx) else {
                break;
            };
            if step.is_self() {
                if idx.saturating_add(1) == steps.len() {
                    final_matches.clear();
                    final_matches.push(curr_term);
                    final_pred = false;
                }
                idx = idx.saturating_add(1);
                continue;
            }
            if step.is_parent() {
                if stack.len() > 1 {
                    let _ = stack.pop();
                }
                if let Some(&parent) = stack.last() {
                    curr_term = parent;
                }
                if idx.saturating_add(1) == steps.len() {
                    final_matches.clear();
                    final_matches.push(curr_term);
                    final_pred = false;
                }
                idx = idx.saturating_add(1);
                continue;
            }

            let target_name = step.local_name();
            let mut matches: Vec<&CompiledTerm> = Vec::new();
            self.find_direct_child_element_terms(curr_term.id, target_name, &mut matches);
            if matches.is_empty() {
                return PathTargetResolution::Unresolved;
            }
            if idx.saturating_add(1) == steps.len() {
                final_matches = matches;
                final_pred = step.index_predicate.is_some() || step.predicate_expr.is_some();
                break;
            }
            if let Some(&found) = matches.first() {
                stack.push(found);
                curr_term = found;
            }
            idx = idx.saturating_add(1);
        }

        if final_matches.is_empty() {
            PathTargetResolution::Unresolved
        } else {
            PathTargetResolution::Resolved {
                matches: final_matches,
                has_predicate: final_pred,
            }
        }
    }

    #[cfg(test)]
    pub(super) fn check_path_for_query_style(&self, path: &crate::types::InfosetPath) -> DFDLResult<()> {
        let mut warnings = Vec::new();
        self.check_path_for_query_style_from(path, None, &mut warnings)
    }

    fn check_path_for_query_style_from(
        &self,
        path: &crate::types::InfosetPath,
        context_stack: Option<&[NodeId]>,
        warnings: &mut Vec<String>,
    ) -> DFDLResult<()> {
        let steps = path.steps();
        if steps.is_empty() {
            return Ok(());
        }
        let contains_unquoted_at = |s: &str| -> bool {
            let mut quote: Option<char> = None;
            for ch in s.chars() {
                if let Some(q) = quote {
                    if ch == q {
                        quote = None;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                } else if ch == '@' {
                    return true;
                }
            }
            false
        };
        for step in steps {
            if step.raw_target().contains('@')
                || step
                    .predicate_expr
                    .as_deref()
                    .is_some_and(contains_unquoted_at)
            {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: The 'attribute' axis is an unsupported axis",
                ));
            }
        }
        let root = match self.root_term() {
            Some(r) => r,
            None => return Ok(()),
        };
        let mut stack: Vec<&CompiledTerm> = Vec::new();
        let mut idx = 0;

        if !path.is_absolute() {
            if let Some(ctx_ids) = context_stack {
                for &id in ctx_ids {
                    if let Some(t) = self.get_term(id) {
                        stack.push(t);
                    }
                }
            }
        }
        if stack.is_empty() {
            stack.push(root);
            let clean_root = root
                .name
                .local_name
                .split(':')
                .next_back()
                .unwrap_or(&root.name.local_name);
            if path.is_absolute() {
                if let Some(first) = steps.first() {
                    if first.local_name() == clean_root {
                        idx = 1;
                    }
                }
            }
        }
        let mut curr_term = match stack.last() {
            Some(&t) => t,
            None => return Ok(()),
        };

        while idx < steps.len() {
            let step = match steps.get(idx) {
                Some(s) => s,
                None => break,
            };

            if step.is_self() {
                idx = idx.saturating_add(1);
                continue;
            }

            if step.is_parent() {
                if stack.len() > 1 {
                    let _ = stack.pop();
                } else if context_stack.is_some() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: Relative path step '..' navigates past root element",
                    ));
                }
                if let Some(parent) = stack.last() {
                    curr_term = *parent;
                    if idx.saturating_add(1) == steps.len() {
                        if let TermKind::Element(ref el) = curr_term.kind {
                            if el.max_occurs.is_none() || el.max_occurs > Some(1) {
                                let w = String::from(
                                    "Schema Definition Warning: deprecatedLastUpStepToResolveToArray: Last upward path step '..' resolving to an array is deprecated.",
                                );
                                if !warnings.contains(&w) {
                                    warnings.push(w);
                                }
                            }
                        }
                    }
                }
                idx = idx.saturating_add(1);
                continue;
            }

            let target_name = step.local_name();
            let mut matches: Vec<&CompiledTerm> = Vec::new();
            self.find_direct_child_element_terms(curr_term.id, target_name, &mut matches);
            if matches.is_empty() {
                break;
            }

            let has_array = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    el.max_occurs.is_none() || el.max_occurs > Some(1)
                } else {
                    false
                }
            });
            let has_indexable = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    el.max_occurs.is_none() || el.max_occurs > Some(1) || el.min_occurs == 0
                } else {
                    false
                }
            });
            let has_scalar = matches.iter().any(|t| {
                if let TermKind::Element(ref el) = t.kind {
                    el.max_occurs == Some(1)
                } else {
                    false
                }
            });
            let has_predicate = step.index_predicate.is_some() || step.predicate_expr.is_some();
            if has_array && has_scalar && !has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Path step is ambiguous: '{}' can be to an array or a non-array element depending on context",
                    target_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if has_array && !has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Query-style paths not supported. Path step '{}' references array element without an index predicate",
                    target_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if !has_indexable && has_predicate {
                let msg = alloc::format!(
                    "Schema Definition Error: Indexing is only allowed on arrays. Path '{}' (step '{}' is not an array)",
                    path,
                    step.to_segment_string()
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if matches.len() > 1 && !has_predicate {
                let w = alloc::format!(
                    "Schema Definition Warning: query-style path expression: step '{}' matches multiple elements",
                    target_name
                );
                if !warnings.contains(&w) {
                    warnings.push(w);
                }
            }

            if let Some(&found) = matches.first() {
                stack.push(found);
                curr_term = found;
            }
            idx = idx.saturating_add(1);
        }
        Ok(())
    }
}
