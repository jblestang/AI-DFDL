//! Schema introspection and graph traversal for exhaustive payload generation.
//!
//! Analyzes compiled DFDL schema terms (Semantic Intermediate Representation / SIR) to
//! discover choice branches, array bounds, XML Schema facet constraints, framing delimiters,
//! and explicit length bindings without making assumptions about specific protocols or field
//! names.
//!
//! # Architecture Role
//!
//! This module serves as the static analysis front-end for the payload-generation pipeline:
//! - `PayloadGenerator` consumes [`SchemaAnalysis`] to drive targeted coverage across choice
//!   branches, boundary values, enumerations, and length perturbations.
//! - `ValidPayloadBuilder` queries discovered constant fields, discriminator-to-key mappings,
//!   and element metadata to synthesize schema-conformant test payloads.
//!
//! # Key Invariants
//!
//! - **Cycle safety**: `SchemaAnalysis::traverse_term` tracks visited `NodeId`s in a
//!   `BTreeSet<NodeId>` so recursive groups or cyclic schema graphs terminate cleanly.
//! - **Deterministic order**: Elements and choice branches are recorded in schema-traversal
//!   declaration order, and discriminator maps use `BTreeMap` for reproducible iteration.
//! - **Heuristic offsets & widths**: `estimated_offset` and `estimated_width` are measured in
//!   bytes (rounding bit lengths up with `div_ceil(8)`) for relative layout guidance; variable
//!   or delimited elements use conservative default widths.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) & [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expressions & Property Syntax)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing & Length)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups & Dispatch)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & Occurrence)
//! - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL Expression Language)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple Type Constraining Facets)

use dfdl_core::expr::ast::ExprAst;
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_sir::semantic::{
    ChoiceParseDispatch, CompiledValidationPlan, ContentBoundary, ExprOrigin, OccurrencePlan,
    SemanticSchema, SemanticTerm, SemanticTermKind,
};
use dfdl_sir::types::{LengthKind, NodeId};
use std::collections::{BTreeMap, BTreeSet};

use dfdl_core::types::StepTarget;

/// Per-element inputs passed to `SchemaAnalysis::extract_element_info`.
struct ElementExtractSpec<'a> {
    element_type: AnalyzedElementType,
    default_value: Option<&'a DfdlValue>,
    occurrence: &'a OccurrencePlan,
    validation: &'a CompiledValidationPlan,
    estimated_offset: usize,
    estimated_width: usize,
}

/// Recursively walks a compiled DFDL/XPath expression AST to extract the local name
/// of the primary referenced schema element.
///
/// Used by [`extract_target_element_from_expr`] and choice-dispatch introspection to
/// identify which upstream element acts as a discriminator or length driver.
///
/// # Arguments
///
/// * `ast` - Borrowed root [`ExprAst`] node parsed from a DFDL expression body.
///
/// # Returns
///
/// `Some(local_name)` containing the sanitized identifier prefix (`[A-Za-z0-9_-]`) of the
/// first element path step discovered, or `None` if `ast` contains only literals, variables,
/// wildcards, or self/parent-only navigation (`.` / `..`).
///
/// # Normative References
///
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL Expression Language)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Path Expressions & Step Semantics)
fn walk_expr_ast_target(ast: &ExprAst) -> Option<String> {
    match ast {
        // Walk path steps from leaf to root so `../header/type` resolves to `type`.
        ExprAst::Path(path) => path
            .steps()
            .iter()
            .rev()
            .find_map(|s| match &s.target {
                StepTarget::Unprefixed(name) => Some(name.as_str()),
                // Strip namespace prefixes or Clark notation `{uri}local` down to the local name.
                StepTarget::Prefixed { local, .. } | StepTarget::Clark { local, .. } => {
                    Some(local.as_str())
                }
                StepTarget::QName(q) => Some(q.local_name.as_str()),
                // Skip non-element navigation tokens that carry no concrete field name.
                StepTarget::Wildcard | StepTarget::SelfNode | StepTarget::ParentNode => None,
            })
            .map(|s| s.trim())
            // Reject empty tokens and relative axis markers that survived trimming.
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            // Keep only valid XML/identifier leading characters to drop trailing predicates/punctuation.
            .map(|s| {
                s.chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                    .collect()
            })
            .filter(|s: &String| !s.is_empty()),
        // Descend into function arguments in declaration order (e.g. `xs:string(../messageType)`).
        ExprAst::FnCall { args, .. } => args.iter().find_map(walk_expr_ast_target),
        // Unwrap unary operators such as `-` or `fn:not(...)`.
        ExprAst::Unary { expr, .. } => walk_expr_ast_target(expr),
        // Inspect the left operand before the right operand (e.g. `/header/msgKind + 1`).
        ExprAst::Binary { left, right, .. } => {
            walk_expr_ast_target(left).or_else(|| walk_expr_ast_target(right))
        }
        // Prefer branch value expressions (`then`, then `else`) over the boolean predicate `cond`.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => walk_expr_ast_target(then_expr)
            .or_else(|| walk_expr_ast_target(else_expr))
            .or_else(|| walk_expr_ast_target(cond)),
        // Literals and DFDL variables do not identify a target schema element.
        ExprAst::Literal(_) | ExprAst::Variable(_) => None,
    }
}

/// Extracts the target element local name from an XPath or DFDL expression string.
///
/// Unwraps DFDL `{ ... }` expression syntax via `PropertySyntax::parse`, delegates to
/// `walk_expr_ast_target` when the expression parses into an AST, and falls back to
/// rightmost `/`-segment scanning for partially supported or unparsed expression strings.
///
/// # Arguments
///
/// * `expr` - Raw DFDL property string (either `{ expr }` or a plain literal path).
///
/// # Returns
///
/// `Some(local_name)` for expressions resolving to a valid element identifier, or `None`
/// for unterminated `{` expressions or expressions lacking a named element step.
///
/// # Examples
///
/// ```text
/// "{ xs:string(../messageType) }" -> Some("messageType")
/// "{ tdlType }"                   -> Some("tdlType")
/// "{ /header/type }"              -> Some("type")
/// "{ ./flag }"                    -> Some("flag")
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Expression Syntax)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Literal vs Expression Disambiguation)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL Expression Language)
pub fn extract_target_element_from_expr(expr: &str) -> Option<String> {
    // Strip outer `{ ... }` braces; reject malformed expressions missing a closing `}`.
    let inner = match dfdl_core::expr::PropertySyntax::parse(expr) {
        dfdl_core::expr::PropertySyntax::Expression(body) => body,
        dfdl_core::expr::PropertySyntax::Literal(lit) => lit.trim(),
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(_) => return None,
    };

    // Primary path: parse into the full XPath/DFDL AST and inspect structured path steps.
    if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
        if let Some(found) = walk_expr_ast_target(&ast) {
            return Some(found);
        }
    }

    // Fallback path: scan right-to-left over `/` segments when AST parsing fails or yields nothing.
    let last_segment = inner
        .split('/')
        .map(str::trim)
        .rfind(|s| !s.is_empty() && *s != "." && *s != "..")?;

    // Extract the leading identifier token, stripping trailing operators, closing parens, or predicates.
    let ident: String = last_segment
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
        .collect();

    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

/// Logical element type classification derived from the compiled SIR graph.
///
/// Distinguishes leaf scalar elements that carry wire values directly from complex
/// containers whose physical representation is governed by a child model group.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Complex Types)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalyzedElementType {
    /// Simple scalar element carrying its normalized [`DfdlSimpleType`].
    Simple(DfdlSimpleType),
    /// Complex container element referencing the `NodeId` of its child sequence or choice term.
    Complex(NodeId),
}

/// Summary of a schema element's structural, framing, and validation properties.
///
/// Populated during [`SchemaAnalysis::analyze`] from SIR `SemanticTerm`, `OccurrencePlan`,
/// `FramingPlan`, and `CompiledValidationPlan` records.
///
/// # Units & Conventions
///
/// - `estimated_offset` and `estimated_width` are measured in **bytes** (0-based offset).
/// - `length` is measured in **bytes** for `ContentBoundary::FixedBits` (rounded up via
///   `div_ceil(8)`) or in **characters** for `ContentBoundary::FixedChars`.
/// - `min_occurs` and `max_occurs` are element occurrence counts (`None` denotes `unbounded`).
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing & Length Properties)
/// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays & `occursCountKind`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facet Restrictions)
#[derive(Debug, Clone)]
pub struct ElementFieldInfo {
    /// Unique SIR graph identifier (`NodeId`) of this element term.
    pub node_id: NodeId,
    /// Local XML element name (without namespace prefix).
    pub name: String,
    /// Whether the element is a simple scalar or complex container (`AnalyzedElementType`).
    pub element_type: AnalyzedElementType,
    /// Minimum allowed occurrence count (`xs:element/@minOccurs`, 0 for optional elements).
    pub min_occurs: usize,
    /// Maximum allowed occurrence count (`xs:element/@maxOccurs`, or `None` for `unbounded`).
    pub max_occurs: Option<usize>,
    /// Inclusive lower bound facet (`xs:minInclusive`) as raw schema lexical text, if constrained.
    pub min_inclusive: Option<String>,
    /// Inclusive upper bound facet (`xs:maxInclusive`) as raw schema lexical text, if constrained.
    pub max_inclusive: Option<String>,
    /// Discrete allowed lexical values from `xs:enumeration` facets (empty if unconstrained).
    pub enumerations: Vec<String>,
    /// Schema-declared default or fixed constant value (`xs:element/@default` or `@fixed`), if present.
    pub default_value: Option<DfdlValue>,
    /// Static explicit content length (bytes for `FixedBits`, characters for `FixedChars`), if fixed.
    pub length: Option<usize>,
    /// Dynamic `dfdl:length` expression representation (AST debug form or `expr#<id>`), if present.
    pub length_expr: Option<String>,
    /// Length calculation strategy (`dfdl:lengthKind`) from the term's `FramingPlan`.
    pub length_kind: LengthKind,
    /// Static `dfdl:initiator` delimiter raw string, if defined and statically resolved.
    pub initiator: Option<String>,
    /// Static `dfdl:terminator` delimiter raw string, if defined and statically resolved.
    pub terminator: Option<String>,
    /// Heuristic 0-based byte offset from payload start accumulated during schema traversal.
    pub estimated_offset: usize,
    /// Heuristic byte width estimated from SIR bit length, explicit framing, or type defaults.
    pub estimated_width: usize,
}

/// Metadata describing a single branch of an `xs:choice` group for targeted dispatch testing.
///
/// Captures both the branch's own identity/key and the parent choice's `dfdl:choiceDispatchKey`
/// expression so test generators can set the upstream discriminator field to exercise every arm.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey` & `dfdl:choiceBranchKey`)
#[derive(Debug, Clone)]
pub struct ChoiceBranchTarget {
    /// SIR `NodeId` of the enclosing `xs:choice` term.
    pub choice_id: NodeId,
    /// 0-based declaration index of this branch within the choice group.
    pub branch_index: usize,
    /// SIR `NodeId` of the branch root term (element, sequence, or nested group).
    pub branch_term_id: NodeId,
    /// Element local name when the branch is an element, or fallback `"branch_<index>"` otherwise.
    pub branch_name: String,
    /// Representative dispatch key (`dfdl:choiceBranchKey`, or `min` of `dfdlx:choiceBranchKeyRanges`).
    pub branch_key: Option<String>,
    /// Formatted `dfdl:choiceDispatchKey` expression on the parent choice, if direct dispatch is used.
    pub parent_dispatch_key_expr: Option<String>,
    /// Extracted local element name of the discriminator referenced by `parent_dispatch_key_expr`.
    pub discriminator_name: Option<String>,
}

/// Aggregated structural and constraint inventory extracted from a compiled `SemanticSchema`.
///
/// Built once per schema via [`SchemaAnalysis::analyze`] and queried repeatedly during
/// payload generation and mutation to avoid re-traversing the SIR graph.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
#[derive(Debug, Clone, Default)]
pub struct SchemaAnalysis {
    /// Every branch of every `xs:choice` encountered during schema traversal, in DFS order.
    pub choice_branches: Vec<ChoiceBranchTarget>,
    /// Subset of elements declaring one or more `xs:enumeration` facet values.
    pub enum_fields: Vec<ElementFieldInfo>,
    /// Subset of elements declaring `xs:minInclusive` and/or `xs:maxInclusive` facets.
    pub bounded_fields: Vec<ElementFieldInfo>,
    /// Subset of elements configured with `dfdl:lengthKind="explicit"`.
    pub explicit_length_fields: Vec<ElementFieldInfo>,
    /// Complete ordered list of all simple and complex elements visited in schema traversal order.
    pub all_elements: Vec<ElementFieldInfo>,
}

impl SchemaAnalysis {
    /// Analyzes a compiled [`SemanticSchema`] starting from its root element.
    ///
    /// Performs a cycle-safe depth-first traversal over all reachable schema terms, accumulating
    /// heuristic byte offsets from `0` and indexing elements and choice branches into
    /// [`SchemaAnalysis`].
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled SIR representation of the target DFDL schema.
    ///
    /// # Returns
    ///
    /// Populated [`SchemaAnalysis`]; if `schema.root_term()` is `None`, returns an empty analysis.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Schema Root & Term Graph)
    pub fn analyze(schema: &SemanticSchema) -> Self {
        let mut analysis = Self::default();
        // Track visited term NodeIds so cyclic group/element references cannot infinitely recurse.
        let mut visited = BTreeSet::new();
        // Accumulate 0-based heuristic byte offsets across the traversal.
        let mut current_offset = 0usize;

        if let Some(root_term) = schema.root_term() {
            analysis.traverse_term(schema, root_term, &mut visited, &mut current_offset);
        }

        analysis
    }

    /// Finds the best candidate for an explicit length field in the schema.
    ///
    /// Prefers the first element with `dfdl:lengthKind="explicit"` in traversal order, falling
    /// back to a case-insensitive element-name heuristic (`length`, `len`, `size`, or `count`)
    /// when no explicit-length element is present.
    ///
    /// # Returns
    ///
    /// `Some(&ElementFieldInfo)` for the matched candidate, or `None` if no element qualifies.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` & Explicit Lengths)
    pub fn find_length_field(&self) -> Option<&ElementFieldInfo> {
        // Prefer schemas with an explicitly modeled `lengthKind="explicit"` element.
        if let Some(explicit) = self.explicit_length_fields.first() {
            return Some(explicit);
        }
        // Heuristic fallback for schemas where length fields use implicit/delimited framing.
        self.all_elements.iter().find(|e| {
            let lower = e.name.to_lowercase();
            lower.contains("length")
                || lower.contains("len")
                || lower.contains("size")
                || lower.contains("count")
        })
    }

    /// Discovers all unique choice discriminators and their valid branch keys across the schema.
    ///
    /// Groups [`ChoiceBranchTarget`] records by `discriminator_name` using a `BTreeMap` so
    /// discriminators are returned in deterministic lexicographical order, with deduplicated
    /// branch keys preserved in discovery order per discriminator.
    ///
    /// # Returns
    ///
    /// A vector of `(discriminator_name, branch_keys)` pairs; branches without an extracted
    /// `discriminator_name` are omitted, and branches without a `branch_key` leave the key list
    /// unchanged.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey` & `dfdl:choiceBranchKey`)
    pub fn find_choice_discriminators(&self) -> Vec<(String, Vec<String>)> {
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for branch in &self.choice_branches {
            if let Some(ref disc) = branch.discriminator_name {
                let entry = map.entry(disc.clone()).or_default();
                // Preserve declaration order while deduplicating identical keys across choices.
                if let Some(ref key) = branch.branch_key {
                    if !entry.contains(key) {
                        entry.push(key.clone());
                    }
                }
            }
        }
        map.into_iter().collect()
    }

    /// Discovers fields that have constant or fixed values in the schema.
    ///
    /// Applies a four-tier identification strategy to locate elements suitable for constant-field
    /// mutation or validation checks:
    /// 1. Elements with explicit schema `default` / `fixed` values (`default_value`).
    /// 2. Elements with single-valued `xs:enumeration` restrictions (parsed as `u64` or `String`).
    /// 3. Scalar fields where `min_inclusive == max_inclusive` (parsed as `i64` or `String`).
    /// 4. When tiers 1-3 find nothing: canonical protocol-header field names (`version`, `magic`,
    ///    `sync`, `const`, `protocol`) assigned a synthetic `UnsignedByte(1)`, or as a final
    ///    fallback the first simple scalar element assigned `UnsignedByte(0)`.
    ///
    /// # Returns
    ///
    /// Vector of `(ElementFieldInfo, DfdlValue)` pairs deduplicated by element name across tiers
    /// 1-3.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Element Defaults & Fixed Values)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`enumeration`, `minInclusive`, `maxInclusive`)
    pub fn find_constant_fields(&self) -> Vec<(ElementFieldInfo, DfdlValue)> {
        let mut constants = Vec::new();

        // 1. Elements with explicit default/fixed values in schema
        for elem in &self.all_elements {
            if let Some(ref def_val) = elem.default_value {
                constants.push((elem.clone(), def_val.clone()));
            }
        }

        // 2. Elements with single enumeration value (constant enum)
        for elem in &self.enum_fields {
            if elem.enumerations.len() == 1 {
                if let Some(val_str) = elem.enumerations.first() {
                    // Promote integer-looking literals to `UnsignedLong`, preserving strings otherwise.
                    let val = if let Ok(num) = val_str.parse::<u64>() {
                        DfdlValue::UnsignedLong(num)
                    } else {
                        DfdlValue::String(val_str.clone())
                    };
                    // Deduplicate by element name so explicit defaults from tier 1 win.
                    if !constants.iter().any(|(e, _)| e.name == elem.name) {
                        constants.push((elem.clone(), val));
                    }
                }
            }
        }

        // 3. Elements where min_inclusive == max_inclusive
        for elem in &self.bounded_fields {
            if let (Some(ref min_s), Some(ref max_s)) = (&elem.min_inclusive, &elem.max_inclusive) {
                if min_s == max_s {
                    // Parse signed integers into `Long`; retain non-numeric bounds as strings.
                    let val = if let Ok(num) = min_s.parse::<i64>() {
                        DfdlValue::Long(num)
                    } else {
                        DfdlValue::String(min_s.clone())
                    };
                    // Avoid shadowing a constant already discovered in tiers 1 or 2.
                    if !constants.iter().any(|(e, _)| e.name == elem.name) {
                        constants.push((elem.clone(), val));
                    }
                }
            }
        }

        // 4. Protocol constant fields by semantic convention (version, magic, sync, header ID)
        if constants.is_empty() {
            for elem in &self.all_elements {
                let lower = elem.name.to_lowercase();
                if lower.contains("version")
                    || lower.contains("magic")
                    || lower.contains("sync")
                    || lower.contains("const")
                    || lower.contains("protocol")
                {
                    // Pick the first header-like field and stop so at most one heuristic target is emitted.
                    constants.push((elem.clone(), DfdlValue::UnsignedByte(1)));
                    break;
                }
            }
        }

        // Fallback: pick the first leaf simple element as constant target
        if constants.is_empty() {
            if let Some(first) = self
                .all_elements
                .iter()
                .find(|e| matches!(e.element_type, AnalyzedElementType::Simple(_)))
            {
                constants.push((first.clone(), DfdlValue::UnsignedByte(0)));
            }
        }

        constants
    }

    /// Recursively traverses schema terms in depth-first order to collect element constraints,
    /// heuristic byte offsets, and choice dispatch metadata.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled SIR [`SemanticSchema`] supplying term and expression tables.
    /// * `term` - Current [`SemanticTerm`] being visited.
    /// * `visited` - Set of previously visited `NodeId`s used as a cycle-breaking guard.
    /// * `current_offset` - Running 0-based heuristic byte offset updated as elements are visited.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Elements & Model Groups)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups & Dispatch)
    fn traverse_term(
        &mut self,
        schema: &SemanticSchema,
        term: &SemanticTerm,
        visited: &mut BTreeSet<NodeId>,
        current_offset: &mut usize,
    ) {
        // Guard against cycles in recursive group/type references; first visit determines offset.
        if !visited.insert(term.id) {
            return;
        }

        match &term.kind {
            SemanticTermKind::SimpleElement {
                simple_type,
                default_value,
                occurrence,
                validation,
                ..
            } => {
                // Capture current 0-based byte offset before advancing by this scalar's width.
                let width = Self::estimate_element_width(term, Some(*simple_type));
                let offset = *current_offset;
                if width > 0 {
                    // Saturate to avoid overflow on malformed or extreme explicit bit/char lengths.
                    *current_offset = current_offset.saturating_add(width);
                }

                let info = Self::extract_element_info(
                    schema,
                    term,
                    ElementExtractSpec {
                        element_type: AnalyzedElementType::Simple(*simple_type),
                        default_value: default_value.as_deref(),
                        occurrence,
                        validation,
                        estimated_offset: offset,
                        estimated_width: width,
                    },
                );
                self.record_element_info(info);
            }
            SemanticTermKind::ComplexElement {
                child_id,
                default_value,
                occurrence,
                validation,
                ..
            } => {
                // Record container metadata first, then descend into its child sequence or choice.
                let width = Self::estimate_element_width(term, None);
                let offset = *current_offset;
                if width > 0 {
                    *current_offset = current_offset.saturating_add(width);
                }

                let info = Self::extract_element_info(
                    schema,
                    term,
                    ElementExtractSpec {
                        element_type: AnalyzedElementType::Complex(*child_id),
                        default_value: default_value.as_deref(),
                        occurrence,
                        validation,
                        estimated_offset: offset,
                        estimated_width: width,
                    },
                );
                self.record_element_info(info);

                // Descend into the complex type's model-group term if present in the SIR graph.
                if let Some(child_term) = schema.semantic_term(*child_id) {
                    self.traverse_term(schema, child_term, visited, current_offset);
                }
            }
            SemanticTermKind::Sequence(seq_plan) => {
                // Visit each sequence member in wire/declaration order.
                for member in &seq_plan.members {
                    if let Some(member_term) = schema.semantic_term(member.member_id) {
                        self.traverse_term(schema, member_term, visited, current_offset);
                    }
                }
            }
            SemanticTermKind::Choice(choice_plan) => {
                // Inspect the parent choice's lowered `dfdl:choiceDispatchKey` expression, if any.
                let dispatch_entry = schema.term_expr_entry(term.id, ExprOrigin::ChoiceDispatchKey);
                let dispatch_expr = dispatch_entry.map(|e| {
                    e.ast
                        .as_ref()
                        .map_or_else(|| format!("expr#{}", e.id.0), |ast| format!("{ast:?}"))
                });
                let disc_name = dispatch_entry
                    .and_then(|entry| entry.ast.as_ref().and_then(walk_expr_ast_target));

                for (idx, branch) in choice_plan.branches.iter().enumerate() {
                    let branch_id = branch.branch_id;
                    // For direct-dispatch choices, resolve either an exact `choiceBranchKey` or
                    // the inclusive lower bound (`min`) of a `dfdlx:choiceBranchKeyRanges` entry.
                    let branch_key = if let ChoiceParseDispatch::Direct {
                        ref exact_keys,
                        ref key_ranges,
                        ..
                    } = choice_plan.parse_dispatch
                    {
                        exact_keys
                            .iter()
                            .find(|(_, bid)| **bid == branch_id)
                            .map(|(k, _)| k.clone())
                            .or_else(|| {
                                key_ranges
                                    .iter()
                                    .find(|r| r.branch_id == branch_id)
                                    .map(|r| r.min.to_string())
                            })
                    } else {
                        // Sequential/speculative choices have no static dispatch branch key.
                        None
                    };
                    // Use the element local name for element branches, or `branch_<idx>` for groups.
                    let branch_name = if let Some(b_term) = schema.semantic_term(branch_id) {
                        match b_term.kind {
                            SemanticTermKind::SimpleElement { .. }
                            | SemanticTermKind::ComplexElement { .. } => {
                                b_term.name.local_name.clone()
                            }
                            _ => format!("branch_{idx}"),
                        }
                    } else {
                        format!("branch_{idx}")
                    };

                    self.choice_branches.push(ChoiceBranchTarget {
                        choice_id: term.id,
                        branch_index: idx,
                        branch_term_id: branch_id,
                        branch_name,
                        branch_key,
                        parent_dispatch_key_expr: dispatch_expr.clone(),
                        discriminator_name: disc_name.clone(),
                    });

                    // Continue traversing inside the branch subtree to index nested fields/choices.
                    if let Some(branch_term) = schema.semantic_term(branch_id) {
                        self.traverse_term(schema, branch_term, visited, current_offset);
                    }
                }
            }
            SemanticTermKind::GroupRef(gref) => {
                // Follow the resolved `xs:group` definition target (`ultimate_target`).
                if let Some(target_term) = schema.semantic_term(gref.ultimate_target) {
                    self.traverse_term(schema, target_term, visited, current_offset);
                }
            }
        }
    }

    /// Indexes an extracted [`ElementFieldInfo`] into `all_elements` and its applicable
    /// constraint-specific lookup lists (`enum_fields`, `bounded_fields`, `explicit_length_fields`).
    ///
    /// # Arguments
    ///
    /// * `info` - Element metadata record produced by [`Self::extract_element_info`].
    fn record_element_info(&mut self, info: ElementFieldInfo) {
        self.all_elements.push(info.clone());

        if !info.enumerations.is_empty() {
            self.enum_fields.push(info.clone());
        }
        if info.min_inclusive.is_some() || info.max_inclusive.is_some() {
            self.bounded_fields.push(info.clone());
        }
        if info.length_kind == LengthKind::Explicit {
            self.explicit_length_fields.push(info);
        }
    }

    /// Estimates element byte width using SIR `TermAnalysis` and `FramingPlan` first,
    /// falling back to simple-type defaults.
    ///
    /// Resolution priority:
    /// 1. Exact static bit length from `term.analysis.bit_length.exact()`, rounded up via `div_ceil(8)`.
    /// 2. Explicit framing bit count from `term.framing.explicit_bits()`, rounded up via `div_ceil(8)`.
    /// 3. Character count from `ContentBoundary::FixedChars` (1 byte/char heuristic).
    /// 4. Conservative default wire width for `simple_type`, or `0` for variable complex terms.
    ///
    /// # Arguments
    ///
    /// * `term` - Borrowed SIR [`SemanticTerm`] whose analysis and framing plans are inspected.
    /// * `simple_type` - `Some(DfdlSimpleType)` for scalar elements, or `None` for complex elements.
    ///
    /// # Returns
    ///
    /// Estimated element footprint in **bytes** (`0` for complex elements without fixed length).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:length`, `dfdl:lengthKind`, and `dfdl:lengthUnits`)
    fn estimate_element_width(term: &SemanticTerm, simple_type: Option<DfdlSimpleType>) -> usize {
        // 1. Prefer exact SIR static bit-length analysis when positive.
        if let Some(bits) = term.analysis.bit_length.exact().filter(|&b| b > 0) {
            return bits.div_ceil(8);
        }
        // 2. Fall back to explicit framing bit width (e.g. `lengthUnits="bits"` or `"bytes"`).
        if let Some(bits) = term.framing.explicit_bits().filter(|&b| b > 0) {
            return bits.div_ceil(8);
        }
        // 3. Fixed character counts map 1:1 to bytes as a single-byte-encoding heuristic.
        if let ContentBoundary::FixedChars(chars) = term.framing.content_boundary {
            if chars > 0 {
                return chars;
            }
        }
        // 4. Default byte widths by XSD/DFDL simple type when no static explicit length is known.
        match simple_type {
            Some(DfdlSimpleType::Boolean | DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte) => {
                1
            }
            Some(DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort) => 2,
            Some(DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt | DfdlSimpleType::Float) => 4,
            Some(DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong | DfdlSimpleType::Double) => 8,
            Some(
                DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
                | DfdlSimpleType::NonNegativeInteger,
            ) => 8,
            Some(DfdlSimpleType::String | DfdlSimpleType::HexBinary) => 4,
            Some(DfdlSimpleType::Time | DfdlSimpleType::Date | DfdlSimpleType::DateTime) => 8,
            None => 0,
        }
    }

    /// Extracts facet, occurrence, expression, and framing constraints for an element term from SIR plans.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled SIR [`SemanticSchema`] used to resolve expressions and static delimiters.
    /// * `term` - Element [`SemanticTerm`] whose metadata is being summarized.
    /// * `element_type` - Pre-classified [`AnalyzedElementType`] (simple scalar or complex child reference).
    /// * `default_value` - Optional schema-declared default or fixed [`DfdlValue`].
    /// * `occurrence` - SIR [`OccurrencePlan`] supplying `min_occurs` and `max_occurs`.
    /// * `validation` - SIR [`CompiledValidationPlan`] supplying lowered XSD facet bounds and enumerations.
    /// * `estimated_offset` - Heuristic 0-based byte offset computed prior to this element.
    /// * `estimated_width` - Heuristic byte width computed by [`Self::estimate_element_width`].
    ///
    /// # Returns
    ///
    /// A populated [`ElementFieldInfo`] snapshot ready for indexing in [`SchemaAnalysis`].
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Initiators, Terminators, Length)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Occurrences)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple Type Facets)
    fn extract_element_info(
        schema: &SemanticSchema,
        term: &SemanticTerm,
        spec: ElementExtractSpec<'_>,
    ) -> ElementFieldInfo {
        let ElementExtractSpec {
            element_type,
            default_value,
            occurrence,
            validation,
            estimated_offset,
            estimated_width,
        } = spec;
        let constraints = validation.constraints.as_ref();
        // Convert fixed bit lengths to whole bytes (ceil); preserve fixed character lengths verbatim.
        let length = match term.framing.content_boundary {
            ContentBoundary::FixedBits(bits) => Some(bits.div_ceil(8)),
            ContentBoundary::FixedChars(chars) => Some(chars),
            _ => None,
        };
        ElementFieldInfo {
            node_id: term.id,
            name: term.name.local_name.clone(),
            element_type,
            min_occurs: occurrence.min_occurs,
            max_occurs: occurrence.max_occurs,
            min_inclusive: constraints.and_then(|c| c.min_inclusive().map(String::from)),
            max_inclusive: constraints.and_then(|c| c.max_inclusive().map(String::from)),
            enumerations: constraints.map_or_else(Vec::new, |c| c.enumeration().to_vec()),
            default_value: default_value.cloned(),
            length,
            // Format parsed AST for dynamic length expressions, or fall back to symbolic `expr#<id>`.
            length_expr: schema
                .term_expr_entry(term.id, ExprOrigin::Length)
                .map(|e| {
                    e.ast
                        .as_ref()
                        .map_or_else(|| format!("expr#{}", e.id.0), |ast| format!("{ast:?}"))
                }),
            length_kind: term.framing.length_kind,
            initiator: schema
                .static_delim_raw(term.framing.initiator)
                .map(String::from),
            terminator: schema
                .static_delim_raw(term.framing.terminator)
                .map(String::from),
            estimated_offset,
            estimated_width,
        }
    }
}

/// Unit tests verifying AST target extraction and SIR traversal over choices, ranges, and group refs.
#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// Verifies [`extract_target_element_from_expr`] across function calls, binary arithmetic,
    /// and conditional expressions, as well as [`SchemaAnalysis::analyze`] over a compiled schema
    /// containing `dfdl:choiceBranchKey`, `dfdlx:choiceBranchKeyRanges`, an `xs:group` reference,
    /// and bit-length-to-byte rounding (`16` bits -> `2` bytes).
    #[test]
    fn test_sir_schema_walk_ast_and_choice_ranges() {
        // Assert: AST target extraction handles `xs:string(...)`, binary `+`, and `if-then-else`.
        assert_eq!(
            extract_target_element_from_expr("{ xs:string(../messageType) }").as_deref(),
            Some("messageType")
        );
        assert_eq!(
            extract_target_element_from_expr("{ /header/msgKind + 1 }").as_deref(),
            Some("msgKind")
        );
        assert_eq!(
            extract_target_element_from_expr("{ if (../flag eq 1) then ../armA else ../armB }")
                .as_deref(),
            Some("armA")
        );

        // Arrange: compile a schema combining direct choice dispatch, branch key ranges, and a group ref.
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:group name="TailGrp">
                <xs:sequence>
                    <xs:element name="wide" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="16" dfdl:lengthUnits="bits"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="Msg">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="kind" type="xs:unsignedByte"/>
                        <xs:choice dfdl:choiceDispatchKey="{ xs:string(kind) }">
                            <xs:element name="opt1" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                            <xs:element name="optRange" type="xs:unsignedInt" dfdlx:choiceBranchKeyRanges="10 20"/>
                        </xs:choice>
                        <xs:group ref="TailGrp"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let sch = dfdl_schema::SchemaCompiler::compat()
            .compile_str(xsd)
            .expect("compile schema");

        // Act: traverse the compiled SIR graph.
        let analysis = SchemaAnalysis::analyze(&sch);

        // Assert: both choice branches expose their dispatch keys (`1` and range min `10`), and
        // the `GroupRef` element `wide` (16 bits) resolves to an estimated byte width of 2.
        assert_eq!(analysis.choice_branches.len(), 2);
        assert_eq!(
            analysis
                .choice_branches
                .first()
                .and_then(|b| b.branch_key.as_deref()),
            Some("1")
        );
        assert_eq!(
            analysis
                .choice_branches
                .get(1)
                .and_then(|b| b.branch_key.as_deref()),
            Some("10")
        );
        let wide = analysis
            .all_elements
            .iter()
            .find(|e| e.name == "wide")
            .expect("wide field from GroupRef");
        assert_eq!(wide.estimated_width, 2);
    }
}
