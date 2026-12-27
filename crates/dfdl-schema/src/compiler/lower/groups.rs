//! Lowering of XSD model groups (`<xs:sequence>`, `<xs:choice>`, and `<xs:group>`)
//! into `CompiledSchema` intermediate representation (IR) terms.
//!
//! # Architecture Role
//!
//! This module implements the group-lowering slice of `SchemaCompiler` inside
//! `compiler::lower`. It translates parsed `XsdSequence`, `XsdChoice`, and
//! `XsdTerm::GroupRef` AST nodes into `CompiledSequence`, `CompiledChoice`, and
//! flattened/merged IR nodes registered in `SchemaBuilder`, while enforcing
//! compile-time structural constraints and emitting DFDL diagnostics.
//!
//! # Lowering Pipeline Overview
//!
//! ```text
//! XsdSequence / XsdChoice / XsdTerm::GroupRef
//!   ├─► depth & cycle checks (depth < 128, active_groups, hidden cycles)
//!   ├─► XSD cos-element-consistent & group-specific structural checks
//!   ├─► DFDL property resolution (local -> ref -> doc format -> global)
//!   ├─► recursive member / branch lowering under lexical child scope
//!   ├─► delimiter encoding compatibility & sequence member warnings
//!   └─► SchemaBuilder::add_term_with_props -> NodeId
//! ```
//!
//! # Key Invariants
//!
//! - **Bounded recursion and cycle detection**: All recursive lowering helpers
//!   reject nesting at `depth >= 128` (`DFDLErrorKind::SchemaDefinition`), and
//!   group references track active `(namespace, local_name)` pairs in
//!   `LowerRecursionState::active_groups` (with separate DFS validation for
//!   hidden groups via `check_hidden_group_cycles`).
//! - **Lexical property scoping**: Format properties resolve in order
//!   `local -> ref format -> document default format -> global format`, while
//!   `apply_structural_parent_props` restricts inheritance from `parent_props`
//!   to structural context flags and in-scope namespace prefixes.
//! - **UPA / element consistency**: `validate_cos_element_consistent` enforces
//!   W3C XSD 1.0 `cos-element-consistent` recursively before lowering sequences
//!   and choices.
//! - **Delimiter and occurrence validation**: Ordered positional sequences,
//!   unordered sequences, choice dispatch keys/ranges, layer transforms, and
//!   delimiter-to-content encoding compatibility are validated prior to IR
//!   emission.
//! - **Error vs. warning split**: Hard structural or spec violations abort
//!   lowering with `DFDLErrorKind::SchemaDefinition`, whereas advisory
//!   diagnostics (e.g. ignored properties, duplicate infoset names, bit
//!   alignment mismatches) are pushed onto `SchemaBuilder::add_warning`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping Rules)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Default Values for Format Properties)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Separators and Suppression Policy)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind`)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Model Groups and `cos-element-consistent`)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer Transform Sequences)

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{CompiledChoice, CompiledSequence, TermKind};
use dfdl_hir::properties::{PropertyScope, PropertyStore};
use dfdl_sir::types::NodeId;

use super::helpers::check_var_distinctness;
use super::LowerRecursionState;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdChoice, XsdElement, XsdSchema, XsdSequence, XsdTerm, XsdType};

/// Copies structural context metadata flags and outer namespace bindings from
/// `parent_props` onto a group's `effective_props` without leaking enclosing
/// document-level or element-level format properties.
///
/// In DFDL lexical scoping, non-inheritable format properties on an enclosing
/// element or group do not cascade automatically onto child model groups unless
/// explicitly carried through default/scoped formats, whereas structural flags
/// (such as hidden-group membership and parse/unparse policy) and XML namespace
/// prefix bindings must remain visible to descendants.
///
/// # Edge Cases
///
/// - Each metadata flag is copied only if `effective_props` does not already
///   define it (`get_property(meta_key).is_none()`), preserving inner group
///   overrides (such as a nested `parseUnparsePolicy`).
/// - If `parent_props` has no namespace bindings, `effective_props` is left
///   untouched to avoid unnecessary `Vec` allocations.
///
/// # Arguments
///
/// * `effective_props` - Mutable `PropertyStore` for the sequence or choice
///   being lowered; only unset structural keys are populated.
/// * `parent_props` - Lexical parent `PropertyStore` supplying inherited
///   structural flags and outer `xmlns` declarations.
///
/// # Normative References
///
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
fn apply_structural_parent_props(
    effective_props: &mut PropertyStore,
    parent_props: &PropertyStore,
) -> DFDLResult<()> {
    // Propagate structural metadata flags only when the group itself did not
    // explicitly bind them, preserving inner overrides.
    for meta_key in [
        "is_hidden",
        "is_hidden_group",
        "hidden",
        "hiddenGroupRef",
        "parseUnparsePolicy",
    ] {
        if effective_props.get_property(meta_key).is_none() {
            if let Some(val) = parent_props.get_property(meta_key) {
                effective_props.set_property(meta_key, val)?;
            }
        }
    }
    // Prepend parent namespace mappings before child mappings so inner prefix
    // declarations appear later in the slice and win on `rfind` lookups.
    if !parent_props.in_scope_namespaces().is_empty() {
        let mut merged_ns = parent_props.in_scope_namespaces().to_vec();
        merged_ns.extend_from_slice(effective_props.in_scope_namespaces());
        effective_props.set_in_scope_namespaces(merged_ns);
    }
    Ok(())
}

/// Canonicalized type signature for an element declaration used when checking
/// W3C XML Schema 1.0 `cos-element-consistent` within a model group.
///
/// Two sibling elements sharing the same `(namespace, local_name)` in a
/// sequence or choice are valid only if their resolved `MemberTypeSig` values
/// compare equal.
///
/// # Invariants
///
/// - `Simple(a) == Simple(b)` iff both elements reduce to the same primitive
///   `DfdlSimpleType` (allowing derived `<xs:simpleType>` restrictions to match
///   their base primitive type).
/// - `Named(ns_a, local_a) == Named(ns_b, local_b)` iff both refer to the same
///   expanded complex type QName.
/// - `InlineComplex(ptr_a) == InlineComplex(ptr_b)` iff both resolve to the
///   same AST `XsdElement` allocation (e.g., two `<xs:element ref="..."/>`
///   particles targeting one global inline-complex element).
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
#[derive(PartialEq, Eq)]
enum MemberTypeSig {
    /// Built-in primitive or derived simple type resolved to `DfdlSimpleType`
    /// (including named `<xs:simpleType>` restrictions traced to their base).
    Simple(DfdlSimpleType),
    /// Named `<xs:complexType>` (or unresolved named type) identified by
    /// `(resolved_namespace, local_name)`.
    Named(Option<String>, String),
    /// Anonymous inline complex type or empty complex type keyed by the target
    /// `XsdElement`'s pointer address so distinct inline complex types never
    /// compare equal, while repeated references to the same global element do.
    InlineComplex(usize),
}

impl SchemaCompiler<'_> {
    /// Enforces W3C XML Schema 1.0 `cos-element-consistent` recursively across
    /// sequence and choice model-group members.
    ///
    /// Resolves `<xs:element ref="..."/>` declarations to their global
    /// definitions, flattens nested `<xs:sequence>`, `<xs:choice>`, and
    /// non-hidden `<xs:group ref="..."/>` particles, and verifies that no two
    /// element particles sharing the same `(namespace, local_name)` carry
    /// incompatible type signatures. Also rejects malformed element `type`
    /// QNames containing more than one colon.
    ///
    /// # Edge Cases
    ///
    /// - **Derived `<xs:simpleType>` chains**: Restrictions/derivations up to 32
    ///   hops are resolved to their primitive `DfdlSimpleType` so compatible
    ///   simple types (e.g. a restricted `xs:string` vs `xs:string`) agree.
    /// - **Anonymous complex types**: Keyed by the target `XsdElement`'s
    ///   pointer address (`InlineComplex`) so two inline complex elements
    ///   never match, whereas two references to the same global element do.
    /// - **Hidden groups**: Sequences carrying `hiddenGroupRef` and group refs
    ///   with `is_hidden_group` emit no infoset elements and are skipped.
    /// - **Cyclic group references**: `visited_groups` uses insert-on-entry /
    ///   remove-on-exit DFS backtracking so cycles terminate without masking
    ///   sibling references to the same group.
    ///
    /// # Arguments
    ///
    /// * `schema` - Parsed `XsdSchema` containing global elements, named
    ///   simple types, and named model groups.
    /// * `terms` - Slice of direct `XsdTerm` members to validate recursively.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if an element `type` attribute
    /// is not a valid QName or if two particles with the same expanded name
    /// resolve to different `MemberTypeSig` values.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    pub(super) fn validate_cos_element_consistent(
        schema: &XsdSchema,
        terms: &[XsdTerm],
    ) -> DFDLResult<()> {
        /// Resolves the namespace URI for a `QName` either from its already-bound
        /// `namespace` field or by searching `store`'s in-scope namespace
        /// declarations (preferring the innermost matching prefix or default
        /// namespace via `rfind`).
        fn resolve_type_ns<'n>(q: &'n QName, store: &'n PropertyStore) -> Option<&'n str> {
            // Fast path: QName already carries a resolved namespace URI.
            if q.namespace.is_some() {
                return q.namespace.as_deref();
            }
            // Otherwise resolve prefix (or unprefixed default namespace) from
            // innermost to outermost in-scope declarations.
            if let Some(ref p) = q.prefix {
                // Explicit prefix: match the innermost `xmlns:p="..."` binding.
                store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx == p)
                    .map(|(_, u)| u.as_str())
            } else {
                // Unprefixed QName: match the innermost default `xmlns="..."` binding.
                store
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, u)| u.as_str())
            }
        }

        // Resolve named xs:simpleType chains to their primitive DfdlSimpleType so compatible
        // simple-type restrictions (e.g. a restricted xs:string vs xs:string) match properly
        // while keeping distinct complex types and different primitive types distinct.
        /// Walks up to 32 derivation hops through `schema.named_simple_types`
        /// to map a named `<xs:simpleType>` to its underlying `DfdlSimpleType`,
        /// returning `None` for non-simple types or cyclic/overly deep chains.
        fn resolve_named_simple_base(
            schema: &XsdSchema,
            ns: Option<&str>,
            local: &str,
        ) -> Option<DfdlSimpleType> {
            let mut cur_ns = ns.map(String::from);
            let mut cur_local = String::from(local);
            // Bounded at 32 hops to guard against cyclic simpleType restrictions.
            for _ in 0..32 {
                // Stop with `None` if the base name is a complex type or built-in
                // not listed in `named_simple_types`.
                let st_def = schema.named_simple_types.iter().find(|st| {
                    st.name.local_name == cur_local
                        && st.name.namespace.as_deref() == cur_ns.as_deref()
                })?;
                match &st_def.xsd_type {
                    // Reached the primitive/built-in DFDL simple type at the root.
                    XsdType::Simple(st) => return Some(*st),
                    // Named base type reference: advance one derivation step.
                    XsdType::Complex(next_q) => {
                        cur_ns = resolve_type_ns(next_q, &st_def.local_props).map(String::from);
                        cur_local = next_q.local_name.clone();
                    }
                    // Inline complex types cannot be simple types.
                    _ => return None,
                }
            }
            // Exceeding 32 hops indicates a cycle or malformed chain.
            None
        }

        /// Computes the `MemberTypeSig` of `elem`, dereferencing global
        /// `<xs:element ref="..."/>` declarations when present.
        fn elem_sig(schema: &XsdSchema, elem: &XsdElement) -> MemberTypeSig {
            // Follow element_ref to its global declaration so type comparison
            // inspects the actual target type rather than the stub ref node.
            // Fall back to `elem` if the ref target is missing (reported later).
            let target = if elem.properties.meta().element_ref.is_some() {
                schema
                    .top_level_elements
                    .iter()
                    .find(|g| {
                        g.name.local_name == elem.name.local_name
                            && g.name.namespace == elem.name.namespace
                    })
                    .unwrap_or(elem)
            } else {
                elem
            };
            match &target.elem_type {
                XsdType::Simple(st) => MemberTypeSig::Simple(*st),
                XsdType::Complex(qn) => {
                    // Named types may refer either to a derived `<xs:simpleType>`
                    // (normalized to `Simple`) or a `<xs:complexType>` (`Named`).
                    let ns = resolve_type_ns(qn, &target.properties);
                    if let Some(st) = resolve_named_simple_base(schema, ns, &qn.local_name) {
                        MemberTypeSig::Simple(st)
                    } else {
                        MemberTypeSig::Named(ns.map(String::from), qn.local_name.clone())
                    }
                }
                // Identify anonymous complex types by target pointer address:
                // two distinct inline complex elements differ, while two refs
                // to the same global element resolve to the same target address.
                XsdType::InlineSequence(_) | XsdType::InlineChoice(_) | XsdType::EmptyComplex => {
                    MemberTypeSig::InlineComplex(target as *const XsdElement as usize)
                }
            }
        }

        /// Recursively flattens `terms` into `seen` and rejects conflicting
        /// element type signatures, using `visited_groups` to avoid infinite
        /// recursion on cyclic `<xs:group>` references.
        fn walk<'a>(
            schema: &'a XsdSchema,
            terms: &'a [XsdTerm],
            seen: &mut alloc::collections::BTreeMap<(Option<&'a str>, &'a str), MemberTypeSig>,
            visited_groups: &mut BTreeSet<(Option<String>, String)>,
        ) -> DFDLResult<()> {
            // Check against every element signature seen so far in this group.
            for term in terms {
                match term {
                    XsdTerm::Element(elem) => {
                        // Reject invalid QName syntax (multiple colons) early
                        // before comparing element signatures.
                        if let Some(raw_tn) = elem.type_name.as_deref() {
                            if raw_tn.matches(':').count() > 1 {
                                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                    &alloc::format!(
                                        "Schema Definition Error: Error loading schema: '{}' is not a valid value for 'QName'",
                                        raw_tn
                                    ),
                                ));
                            }
                        }
                        let key = (
                            elem.name.namespace.as_ref().map(|ns| ns.as_str()),
                            elem.name.local_name.as_str(),
                        );
                        let sig = elem_sig(schema, elem);
                        // Compare against the first seen particle with the same
                        // expanded `(namespace, local_name)` key; identical
                        // signatures are allowed by `cos-element-consistent`.
                        if let Some(prev_sig) = seen.get(&key) {
                            if prev_sig != &sig {
                                return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                                    &alloc::format!(
                                        "Schema Definition Error: Multiple elements with name '{}', with different types, appear in the model group",
                                        elem.name.local_name
                                    ),
                                ));
                            }
                        } else {
                            // First occurrence of `(namespace, local_name)`: record its signature.
                            seen.insert(key, sig);
                        }
                    }
                    XsdTerm::Sequence(seq) => {
                        // Hidden sequences carry `hiddenGroupRef` and do not
                        // contribute elements to the infoset, so exclude them.
                        if seq.properties.get_property("hiddenGroupRef").is_none() {
                            walk(schema, &seq.members, seen, visited_groups)?;
                        }
                    }
                    XsdTerm::Choice(ch) => {
                        // Flatten choice branches into the same model-group scope.
                        walk(schema, &ch.options, seen, visited_groups)?;
                    }
                    XsdTerm::GroupRef(qname, props) => {
                        // Hidden group references produce no infoset elements
                        // and therefore cannot violate `cos-element-consistent`.
                        if props.get_property("is_hidden_group").is_some() {
                            continue;
                        }
                        // Missing group definitions are ignored here and reported
                        // with full schema context during term lowering.
                        if let Some((_, g_seq)) = schema.named_groups.iter().find(|(n, _)| {
                            n.local_name == qname.local_name && n.namespace == qname.namespace
                        }) {
                            let gkey = (
                                qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                                qname.local_name.clone(),
                            );
                            // Insert before descending and remove on unwind so
                            // sibling refs to the same group are still checked
                            // while recursive cycles are skipped cleanly.
                            if visited_groups.insert(gkey.clone()) {
                                walk(schema, &g_seq.members, seen, visited_groups)?;
                                visited_groups.remove(&gkey);
                            }
                        }
                    }
                }
            }
            Ok(())
        }

        let mut seen = alloc::collections::BTreeMap::new();
        let mut visited_groups = BTreeSet::new();
        walk(schema, terms, &mut seen, &mut visited_groups)
    }

    /// Validates XSD `cos-element-consistent` on all `<xs:choice>` model groups
    /// across the schema (matching Xerces whole-schema UPA validation before
    /// root lowering).
    ///
    /// Traverses all top-level elements, named complex types, and named model
    /// groups so even choices outside the active root element are checked.
    ///
    /// # Edge Cases
    ///
    /// - `XsdTerm::GroupRef` does not recurse inside `scan_terms` because every
    ///   entry in `schema.named_groups` is already scanned once by the top-level
    ///   loop, preventing redundant traversals and group-cycle recursion.
    /// - Each encountered `<xs:choice>` is validated via
    ///   `validate_cos_element_consistent` on its `options` before descending
    ///   into nested choices.
    ///
    /// # Arguments
    ///
    /// * `schema` - Parsed `XsdSchema` whose global declarations and definitions
    ///   are scanned for `<xs:choice>` particles.
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLErrorKind::SchemaDefinition` raised by
    /// `validate_cos_element_consistent`.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
    pub(super) fn validate_all_choices_cos_consistent(schema: &XsdSchema) -> DFDLResult<()> {
        /// Recursively scans `terms` for nested `<xs:choice>` particles and
        /// validates each encountered choice.
        fn scan_terms(schema: &XsdSchema, terms: &[XsdTerm]) -> DFDLResult<()> {
            // Validate each choice's direct options before recursing into nested terms.
            for t in terms {
                match t {
                    XsdTerm::Element(el) => scan_type(schema, &el.elem_type)?,
                    XsdTerm::Sequence(s) => scan_terms(schema, &s.members)?,
                    XsdTerm::Choice(c) => {
                        SchemaCompiler::<'_>::validate_cos_element_consistent(schema, &c.options)?;
                        scan_terms(schema, &c.options)?;
                    }
                    // Named groups are scanned directly in the outer loop below.
                    XsdTerm::GroupRef(_, _) => {}
                }
            }
            Ok(())
        }
        /// Scans inline sequence/choice types attached to elements or named
        /// complex types.
        fn scan_type(schema: &XsdSchema, ty: &XsdType) -> DFDLResult<()> {
            match ty {
                // Sequences are validated when lowered; here we only look for
                // nested `<xs:choice>` particles inside them.
                XsdType::InlineSequence(s) => scan_terms(schema, &s.members),
                XsdType::InlineChoice(c) => {
                    SchemaCompiler::<'_>::validate_cos_element_consistent(schema, &c.options)?;
                    scan_terms(schema, &c.options)
                }
                _ => Ok(()),
            }
        }
        // Cover all three schema-level roots: elements, complex types, groups.
        for el in &schema.top_level_elements {
            scan_type(schema, &el.elem_type)?;
        }
        for (_, ct) in &schema.named_complex_types {
            scan_type(schema, ct)?;
        }
        for (_, grp) in &schema.named_groups {
            scan_terms(schema, &grp.members)?;
        }
        Ok(())
    }

    /// Lowers an `<xs:sequence>` AST node into a `CompiledSequence` IR term and
    /// registers it in `builder`.
    ///
    /// Performs recursive element-consistency checks, resolves local/referenced/
    /// document/global format properties, validates layer transforms, emits
    /// schema warnings (ignored properties, non-empty sequence assertions,
    /// UTF-8 `\w` regexes, `occursCountKind="parsed"` suppression policy),
    /// validates ordered vs. unordered sequence member rules, lowers all child
    /// terms under lexical parent scoping, checks delimiter encoding compatibility
    /// across physical members, and reports duplicate/alignment member warnings.
    ///
    /// # Property Resolution & Edge Cases
    ///
    /// - **Cross-document scoping**: Included/imported schema documents only
    ///   inherit their own document `<dfdl:format>` and do not fall back to the
    ///   root schema's `global_format` when `doc_key != root_doc_key`.
    /// - **Virtual members & effective separators**: Members with
    ///   `dfdl:inputValueCalc` consume no physical bitstream bytes, so
    ///   `has_effective_separator` requires `physical_members.len() > 1`.
    /// - **Delimiter encoding check**: Invokes
    ///   `validate_sequence_delimiter_encodings` unless
    ///   `self.disallow_delimiter_encoding_check` is enabled.
    ///
    /// # Arguments
    ///
    /// * `builder` - Target `SchemaBuilder` accumulating compiled IR nodes and
    ///   non-fatal schema definition warnings.
    /// * `schema` - Parsed `XsdSchema` supplying global formats, named groups,
    ///   and element definitions.
    /// * `seq` - The `<xs:sequence>` AST node to lower.
    /// * `parent_props` - Lexical parent `PropertyStore` used for document-key
    ///   inheritance and structural context propagation.
    /// * `depth` - Current 0-based lowering recursion depth; rejected when
    ///   `depth >= 128`.
    /// * `rec_state` - Mutable recursion state tracking active group references.
    ///
    /// # Returns
    ///
    /// The `NodeId` of the newly registered `TermKind::Sequence` term.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if nesting depth exceeds 127,
    /// `cos-element-consistent` fails, property entities or assertions are
    /// invalid, layer properties are malformed or paired with `dfdl:separator`,
    /// ordered/unordered sequence constraints are violated, a child fails to
    /// lower, or delimiter encodings conflict with content encodings.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    /// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
    pub(in crate::compiler::lower) fn lower_sequence_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        seq: &XsdSequence,
        parent_props: &PropertyStore,
        depth: usize,
        rec_state: &mut LowerRecursionState,
    ) -> DFDLResult<NodeId> {
        // Hard recursion cap preventing stack overflow on pathological nesting.
        if depth >= 128 {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::CircularReference,
                "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
            ));
        }
        Self::validate_cos_element_consistent(schema, &seq.members)?;

        // Resolve format properties in DFDL precedence order:
        // local -> ref -> enclosing document format -> schema global format.
        let mut effective_props = seq.properties.clone();
        // Validate DFDL `%...;` character entity syntax before resolving refs.
        seq.properties.validate_property_entities()?;
        // Expand `dfdl:ref` chains on both the sequence and the schema global
        // format prior to document/global fallback extension.
        self.resolve_ref_formats(&mut effective_props, &schema.defined_formats)?;
        let mut resolved_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_global_format, &schema.defined_formats)?;
        // Determine whether this sequence resides in the root schema document
        // so included/imported documents do not inherit the root global format.
        // When either doc key is unavailable, treat the sequence as root-scoped.
        let seq_doc_key = seq.properties.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (seq_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        if let Some(fmt) = schema.doc_format_for(&seq.properties, parent_props) {
            if fmt.get_property("ref").is_some() {
                let mut resolved_doc_fmt = fmt.clone();
                self.resolve_ref_formats(&mut resolved_doc_fmt, &schema.defined_formats)?;
                effective_props.try_extend(&resolved_doc_fmt)?;
            } else {
                effective_props.try_extend(fmt)?;
            }
        }
        // Only apply the root schema's global default format when the sequence
        // belongs to the root schema document (or no doc key is distinguished).
        if is_root_doc {
            effective_props.try_extend(&resolved_global_format)?;
        }
        apply_structural_parent_props(&mut effective_props, parent_props)?;
        // Validate assert/discriminator test expressions and patterns early.
        Self::validate_term_assertions(&effective_props)?;

        // Validate Daffodil layer transform properties (`dfdlx:layerTransform` /
        // legacy `dfdlx:layer`): layers must be non-empty, supported, and never
        // combined with `dfdl:separator` on the same sequence.
        if let Some(layer) = effective_props
            .get_property_or_alternative(PropertyKey::LayerTransform, PropertyKey::Layer)
        {
            let clean_layer = layer.trim();
            // Reject blank or whitespace-only layer transform names.
            if clean_layer.is_empty() {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                    "Schema Definition Error: layerTransform property cannot be empty",
                ));
            }
            // Check both raw local attributes and inherited/ref effective props
            // because a sequence with a layer cannot also declare a separator.
            if seq.properties.get_property("separator").is_some()
                || seq.properties.get_property("dfdl:separator").is_some()
                || effective_props
                    .get_property("separator")
                    .is_some_and(|s| !s.is_empty())
                || effective_props
                    .get_property("dfdl:separator")
                    .is_some_and(|s| !s.is_empty())
            {
                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: A sequence with a layer cannot specify dfdl:separator",
                ));
            }
            // Fail at compile time if the named layer plugin is not registered.
            if !self.is_known_layer(clean_layer) {
                let msg = alloc::format!(
                    "Schema Definition Error: Unsupported layer transform '{}'",
                    clean_layer
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }

        // Convert merged PropertyStore into typed IR ResolvedProperties using
        // only structural parent context and compiler resource limits.
        let structural_parent =
            crate::compiler::lower::helpers::structural_parent_context(parent_props)?;
        let resolved_props = effective_props.to_resolved_properties_with_limits(
            Some(&structural_parent),
            &self.resource_limits(),
        )?;
        // Reject deprecated draft property `dfdl:separatorPolicy` before strict missing-property
        // checks so users see the actionable migration diagnostic instead of a missing
        // `separatorSuppressionPolicy` error.
        if effective_props.get_property("separatorPolicy").is_some()
            && self.missing_property_policy == crate::compiler::MissingPropertyPolicy::StrictDfdl10
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: Deprecated property 'separatorPolicy' is not allowed under StrictDfdl10; use 'separatorSuppressionPolicy'.",
            ));
        }

        // Enforce GFD.240 §10 required sequence properties under `StrictDfdl10`, skipping
        // `hiddenGroupRef` sequences which delegate framing to the referenced group (`AUD-M03`).
        if seq.properties.get_property("hiddenGroupRef").is_none() {
            self.validate_strict_required_sequence_properties(&resolved_props)?;
        }

        // Collect non-fatal Schema Definition Warnings for the sequence node.
        let mut seq_warnings: Vec<String> = Vec::new();
        if let Some(old_pol) = effective_props.get_property("separatorPolicy") {
            seq_warnings.push(alloc::format!(
                "Schema Definition Warning: Property 'separatorPolicy=\"{}\"' is deprecated; use 'separatorSuppressionPolicy'.",
                old_pol
            ));
        }
        // Check `<xs:appinfo>` for misplaced/unknown DFDL annotation warnings.
        self.collect_appinfo_warnings(
            &seq.properties,
            &PropertyScope::root(&effective_props),
            &mut seq_warnings,
        )?;
        // Warn when annotations were placed directly on `<xs:group>` rather than
        // on its inner `<xs:sequence>` or `<xs:choice>`.
        if seq.properties.meta().group_decl_annotation_warn {
            seq_warnings.push(String::from(
                "Schema Definition Warning: Annotations placed on a group definition are ignored.",
            ));
        }
        // `choiceDispatchKey` is only meaningful on `<xs:choice>`.
        if let Some(cdk) = seq.properties.get_property("choiceDispatchKey") {
            seq_warnings.push(alloc::format!(
                "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                cdk
            ));
        }
        // In DFDL, expression-kind asserts/discriminators on a non-empty
        // sequence evaluate after its content unless wrapped in an empty seq;
        // pattern-kind asserts/discriminators evaluate before content and are exempt.
        if !seq.members.is_empty()
            && ((seq.properties.get_property("discriminator").is_some()
                && resolved_props.discriminator_test_kind == dfdl_sir::types::TestKind::Expression)
                || seq
                    .properties
                    .asserts()
                    .iter()
                    .any(|a| a.test_kind == dfdl_sir::types::TestKind::Expression))
        {
            seq_warnings.push(String::from(
                "Schema Definition Warning: Wrap the discriminator or assert in an empty sequence to evaluate before content.",
            ));
        }
        // Warn when UTF-8 regex patterns use `\w`, whose ASCII vs Unicode word
        // class semantics can differ unexpectedly.
        if resolved_props.encoding == dfdl_core::encoding::EncodingKind::Utf8
            && (seq.properties.asserts().iter().any(|a| {
                a.test_kind == dfdl_sir::types::TestKind::Pattern && a.test_expr.contains(r"\w")
            }) || (resolved_props.discriminator_test_kind
                == dfdl_sir::types::TestKind::Pattern
                && seq
                    .properties
                    .get_property("discriminator")
                    .is_some_and(|d| d.contains(r"\w"))))
        {
            seq_warnings.push(String::from(
                "Schema Definition Warning: encoding is 'UTF-8' and \\w was detected in pattern.",
            ));
        }
        // Flush sequence-level warnings into `builder` before lowering children
        // so diagnostic ordering reflects top-down schema traversal.
        for w in seq_warnings {
            builder.add_warning(w);
        }

        // DFDL §14.2.2 & §16.1: Positional sequences (separated ordered sequences with
        // separatorSuppressionPolicy in {never, trailingEmpty, trailingEmptyStrict}) only allow
        // occursCountKind='implicit' with unbounded maxOccurs as the last required element unless
        // terminated by a discriminator. Unseparated sequences are not positional.
        let has_separator = resolved_props
            .separator_str()
            .is_some_and(|s| !s.is_empty());
        let seq_scope = PropertyScope::root(&effective_props);
        if has_separator {
            // Default `separatorSuppressionPolicy` when checking `parsed` is `"never"`.
            let ssp = seq_scope
                .get_property(PropertyKey::SeparatorSuppressionPolicy)
                .unwrap_or("never");
            // Optional/array members with `occursCountKind="parsed"` require
            // `separatorSuppressionPolicy="anyEmpty"` in separated sequences.
            if ssp != "anyEmpty" && !self.is_warning_suppressed("occursCountKindParsed") {
                for member in &seq.members {
                    if let XsdTerm::Element(elem) = member {
                        // Fixed single-occurrence elements (`min=1, max=1`) do not
                        // consult `occursCountKind` for suppression.
                        let is_opt_or_arr = elem.min_occurs == 0 || elem.max_occurs != Some(1);
                        if is_opt_or_arr {
                            let ock = self.resolve_member_occurs_count_kind(
                                elem,
                                schema,
                                parent_props,
                                &resolved_global_format,
                            )?;
                            // Emit diagnostic when `parsed` is combined with a
                            // non-`anyEmpty` suppression policy.
                            if ock == "parsed" {
                                builder.add_warning(alloc::format!(
                                    "Schema Definition Warning: Elements with dfdl:occursCountKind='parsed' must have dfdl:separatorSuppressionPolicy='anyEmpty', but was {}",
                                    ssp
                                ));
                            }
                        }
                    }
                }
            }
        }
        // Validate sequence-kind-specific member constraints before lowering.
        if resolved_props.sequence_kind != dfdl_sir::types::SequenceKind::Unordered {
            self.validate_ordered_sequence_members(
                seq,
                schema,
                parent_props,
                &resolved_global_format,
                &seq_scope,
                has_separator,
            )?;
            self.validate_floating_sequence_members(
                seq,
                schema,
                parent_props,
                &resolved_global_format,
            )?;
        } else {
            // Unordered sequences warn when `anyEmpty` suppression is paired
            // with a separator; pass that flag directly to the validator.
            self.validate_unordered_sequence_members(
                seq,
                schema,
                parent_props,
                &resolved_global_format,
                has_separator
                    && seq_scope.get_property(PropertyKey::SeparatorSuppressionPolicy)
                        == Some("anyEmpty"),
                builder,
            )?;
        }

        // Build lexical child context (forwarding doc_key and effective
        // separator metadata) and lower every member term into IR.
        let mut members = Vec::new();
        let child_parent_props = super::helpers::lexical_child_parent_props(
            parent_props,
            &seq.properties,
            effective_props.get_property("separator"),
        )?;

        // Lower each sequence member using saturating depth increments so the
        // `depth >= 128` guard cannot wrap around.
        for member in &seq.members {
            let child_id = self.lower_term_to_ir_with_state(
                builder,
                schema,
                member,
                &child_parent_props,
                depth.saturating_add(1),
                rec_state,
            )?;
            members.push(child_id);
        }

        // Virtual `inputValueCalc` members consume no physical bitstream bytes,
        // so a separator is only active when at least two physical members exist.
        let physical_members: Vec<NodeId> = members
            .iter()
            .copied()
            .filter(|&mid| {
                builder
                    .get_term_props(mid)
                    .map(|p| p.input_value_calc_prop.is_none())
                    .unwrap_or(true)
            })
            .collect();
        let has_effective_separator = has_separator && physical_members.len() > 1;

        // Verify delimiter-to-content encoding compatibility unless explicitly
        // disabled by compiler tunable `disallow_delimiter_encoding_check`.
        if !self.disallow_delimiter_encoding_check {
            validate_sequence_delimiter_encodings(
                builder,
                &members,
                has_effective_separator,
                &resolved_props,
            )?;
        }

        // Emit duplicate-name and bit-alignment mismatch warnings.
        collect_sequence_member_warnings(builder, &members);

        // Register the compiled sequence IR node with its resolved properties.
        let seq_term = TermKind::Sequence(CompiledSequence { members });
        builder.add_term_with_props(QName::local("sequence"), seq_term, resolved_props)
    }

    /// Validates DFDL positional-sequence constraints for ordered sequences.
    ///
    /// In a positional sequence (`has_separator` is `true` and
    /// `dfdl:separatorSuppressionPolicy` is `"never"`, `"trailingEmpty"`, or
    /// `"trailingEmptyStrict"`), an element with `maxOccurs="unbounded"` and
    /// `dfdl:occursCountKind="implicit"` can only appear before subsequent
    /// required or initiated members if the element (or its referenced
    /// definition/type) carries a `dfdl:discriminator` that bounds repetition.
    ///
    /// # Edge Cases
    ///
    /// - When `dfdl:separatorSuppressionPolicy` is omitted on a separated
    ///   sequence, this check defaults to `"trailingEmpty"`, which is
    ///   positional.
    /// - Each candidate unbounded element starts with a fresh `BTreeSet` in
    ///   `elem_has_discriminator` so cycle tracking is isolated per member.
    /// - Subsequent `XsdTerm::Choice` and `XsdTerm::GroupRef` siblings are
    ///   conservatively treated as required/initiated follow-on terms.
    ///
    /// # Arguments
    ///
    /// * `seq` - Ordered `<xs:sequence>` AST node under validation.
    /// * `schema` - Parsed `XsdSchema` for resolving element refs and complex types.
    /// * `parent_props` - Lexical parent `PropertyStore`.
    /// * `resolved_global_format` - Pre-resolved schema global `<dfdl:format>`.
    /// * `seq_scope` - Effective `PropertyScope` of `seq`.
    /// * `has_separator` - `true` when `seq` specifies a non-empty `dfdl:separator`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when an unbounded implicit array
    /// without a discriminator precedes required, initiated, choice, or group-ref
    /// siblings in a positional sequence.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    fn validate_ordered_sequence_members(
        &self,
        seq: &XsdSequence,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
        seq_scope: &PropertyScope<'_>,
        has_separator: bool,
    ) -> DFDLResult<()> {
        for (i, member) in seq.members.iter().enumerate() {
            // Only direct unbounded element members are subject to this check;
            // bounded elements (`maxOccurs` != unbounded) and nested groups
            // do not create an unbounded implicit positional ambiguity.
            let XsdTerm::Element(elem) = member else {
                continue;
            };
            if elem.max_occurs.is_some() {
                continue;
            }
            // Only `occursCountKind="implicit"` relies on positional framing;
            // `parsed`, `fixed`, `expression`, and `stopValue` are exempt.
            let ock = self.resolve_member_occurs_count_kind(
                elem,
                schema,
                parent_props,
                resolved_global_format,
            )?;
            if ock != "implicit" {
                continue;
            }
            // Positional suppression policies (`never`, `trailingEmpty`,
            // `trailingEmptyStrict`) disallow mid-sequence unbounded implicit
            // arrays unless bounded by a discriminator. Default matches `resolution::groups` (`"never"`).
            let ssp = seq_scope
                .get_property(PropertyKey::SeparatorSuppressionPolicy)
                .unwrap_or("never");
            let is_positional =
                has_separator && matches!(ssp, "never" | "trailingEmpty" | "trailingEmptyStrict");
            if !is_positional || elem_has_discriminator(elem, schema, &mut BTreeSet::new()) {
                continue;
            }
            // Check whether any later sibling is non-computed and required or
            // carries an initiator (choices and group refs conservatively count).
            let next_members = seq.members.get(i.saturating_add(1)..).unwrap_or(&[]);
            let has_subsequent_required = next_members.iter().any(|sub_m| match sub_m {
                // Virtual `inputValueCalc` elements consume no bitstream data,
                // while physical elements with `minOccurs > 0` or a non-empty
                // initiator require unambiguous separation after the array.
                XsdTerm::Element(sub_e) => {
                    sub_e.properties.get_property("inputValueCalc").is_none()
                        && (sub_e.min_occurs > 0
                            || sub_e
                                .properties
                                .get_property("initiator")
                                .is_some_and(|init| !init.is_empty()))
                }
                // Nested sequences count as subsequent required content if they
                // declare an initiator or contain a direct required element.
                XsdTerm::Sequence(sub_s) => {
                    let has_init = sub_s
                        .properties
                        .get_property("initiator")
                        .is_some_and(|init| !init.is_empty());
                    let has_req_child = sub_s.members.iter().any(|cm| match cm {
                        XsdTerm::Element(ce) => ce.min_occurs > 0,
                        _ => false,
                    });
                    has_init || has_req_child
                }
                // Choices and group refs may introduce required/initiated content.
                XsdTerm::Choice(_) | XsdTerm::GroupRef(_, _) => true,
            });
            if has_subsequent_required {
                let msg = alloc::format!(
                    "Schema Definition Error: occursCountKind='implicit' with unbounded maxOccurs only allowed for last element of a positional sequence or when terminated by a discriminator: '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::IncompatiblePropertyForType,
                    &msg,
                ));
            }
        }
        Ok(())
    }

    /// Validates structural and property rules for DFDL unordered sequences
    /// (`dfdl:sequenceKind="unordered"`).
    ///
    /// Enforces DFDL §14.3 requirements:
    /// 1. The unordered sequence must not be empty.
    /// 2. Every direct member must be an `<xs:element>` declaration or reference
    ///    (nested sequences, choices, and group refs are forbidden).
    /// 3. Any optional or array member (`minOccurs != 1` or `maxOccurs != Some(1)`)
    ///    must resolve to `dfdl:occursCountKind="parsed"`.
    /// 4. All members must have distinct `(namespace, local_name)` pairs.
    /// 5. Emits a warning if `separatorSuppressionPolicy="anyEmpty"` is set on a
    ///    separated unordered sequence.
    ///
    /// # Edge Cases
    ///
    /// - Required scalar elements (`minOccurs == 1` and `maxOccurs == Some(1)`)
    ///   do not require `occursCountKind="parsed"`, whereas optional scalars
    ///   (`0..1`) and any arrays (`maxOccurs != Some(1)`) do.
    /// - Element name uniqueness compares `(namespace, local_name)` pairs so
    ///   same-named elements in distinct namespaces remain distinguishable.
    ///
    /// # Arguments
    ///
    /// * `seq` - Unordered `<xs:sequence>` AST node under validation.
    /// * `schema` - Parsed `XsdSchema` for resolving member `occursCountKind`.
    /// * `parent_props` - Lexical parent `PropertyStore`.
    /// * `resolved_global_format` - Pre-resolved schema global `<dfdl:format>`.
    /// * `warn_any_empty_sep` - Whether to emit the `anyEmpty` suppression
    ///   recommendation warning.
    /// * `builder` - `SchemaBuilder` receiving any emitted warning.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if any DFDL §14.3 constraint
    /// above is violated.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    fn validate_unordered_sequence_members(
        &self,
        seq: &XsdSequence,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
        warn_any_empty_sep: bool,
        builder: &mut SchemaBuilder,
    ) -> DFDLResult<()> {
        // DFDL §14.3 forbids empty unordered sequences.
        if seq.members.is_empty() {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::General,
                "Schema Definition Error: Unordered sequences must not be empty",
            ));
        }
        // Advisory warning: `anyEmpty` suppression is discouraged on separated
        // unordered sequences because occurrences are already speculatively parsed.
        if warn_any_empty_sep {
            builder.add_warning(String::from(
                "Schema Definition Warning: separatorSuppressionPolicy='anyEmpty' is not recommended on a separated unordered sequence",
            ));
        }
        // Track seen `(namespace, local_name)` pairs to guarantee unique
        // element names for unordered infoset matching.
        let mut seen_names: Vec<(Option<&str>, &str)> = Vec::new();
        for member in &seq.members {
            // Unordered sequences cannot contain nested sequences, choices, or
            // group references directly.
            let XsdTerm::Element(elem) = member else {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: Members of an unordered sequence must be an element declaration or element reference",
                ));
            };
            // GFD.240 §14.4 forbids `dfdl:floating="yes"` inside an unordered sequence.
            let floating_val = self.resolve_member_inheritable_prop(
                elem,
                schema,
                parent_props,
                resolved_global_format,
                "floating",
                "no",
            )?;
            if floating_val == "yes" {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: dfdl:floating='yes' is not permitted in an unordered sequence",
                ));
            }
            // Every optional or repeatable member must use `occursCountKind="parsed"`
            // so the parser can speculatively match members in any order.
            let is_optional_or_array = elem.min_occurs != 1 || elem.max_occurs != Some(1);
            if is_optional_or_array {
                let ock = self.resolve_member_occurs_count_kind(
                    elem,
                    schema,
                    parent_props,
                    resolved_global_format,
                )?;
                if ock != "parsed" {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                        "Schema Definition Error: Optional or array elements in an unordered sequence must have dfdl:occursCountKind='parsed'",
                    ));
                }
            }
            // Enforce unique expanded element names across all unordered members.
            let key = (
                elem.name.namespace.as_deref(),
                elem.name.local_name.as_str(),
            );
            if seen_names.contains(&key) {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::IncompatiblePropertyForType,
                    "Schema Definition Error: Two or more members of an unordered sequence cannot have the same name and the same namespace",
                ));
            }
            seen_names.push(key);
        }
        Ok(())
    }

    /// Lowers an `<xs:choice>` AST node into a `CompiledChoice` IR term and
    /// registers it in `builder`.
    ///
    /// Resolves choice format properties, checks `choiceLengthKind="explicit"`
    /// requirements and disallowed occurrence attributes on `<xs:choice>`,
    /// validates `cos-element-consistent` and branch validity, parses and
    /// validates `dfdl:choiceDispatchKey` expressions (rejecting combination with
    /// `dfdl:initiatedContent="yes"`), enforces presence, uniqueness, and
    /// non-overlap of `dfdl:choiceBranchKey` values and
    /// `dfdlx:choiceBranchKeyRanges` integer intervals across all branches, and
    /// lowers each branch under lexical parent scoping.
    ///
    /// # Dispatch Validation Rules
    ///
    /// - `dfdl:choiceDispatchKey` must be a DFDL expression `{...}` whose inner
    ///   XPath parses successfully, and is mutually exclusive with
    ///   `dfdl:initiatedContent="yes"`.
    /// - Even if `choiceDispatchKey` is absent, any `dfdl:choiceBranchKey` and
    ///   `dfdlx:choiceBranchKeyRanges` declared on branches are validated for
    ///   non-emptiness, entity decoding, uniqueness, well-formed `i64` range
    ///   pairs (`min <= max`), and pairwise non-overlap.
    /// - When `choiceDispatchKey` is present, every branch must define at least
    ///   one key or range (resolving branch-level `dfdl:ref` formats first).
    ///
    /// # Arguments
    ///
    /// * `builder` - Target `SchemaBuilder` accumulating compiled IR nodes and
    ///   warnings.
    /// * `schema` - Parsed `XsdSchema` supplying formats, elements, and groups.
    /// * `choice` - The `<xs:choice>` AST node to lower.
    /// * `parent_props` - Lexical parent `PropertyStore`.
    /// * `depth` - Current 0-based lowering recursion depth; rejected when
    ///   `depth >= 128`.
    /// * `rec_state` - Mutable recursion state tracking active group references.
    ///
    /// # Returns
    ///
    /// The `NodeId` of the newly registered `TermKind::Choice` term.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if nesting depth exceeds 127,
    /// `choiceLength` is missing for `explicit` length kind, forbidden XSD
    /// attributes appear on `<xs:choice>`, `choiceDispatchKey` is non-expression
    /// or invalid XPath, `initiatedContent="yes"` is combined with dispatch keys,
    /// branch keys/ranges are missing, empty, duplicated, malformed, inverted
    /// (`min > max`), or overlapping, or any branch fails to lower.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    pub(in crate::compiler::lower) fn lower_choice_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        choice: &XsdChoice,
        parent_props: &PropertyStore,
        depth: usize,
        rec_state: &mut LowerRecursionState,
    ) -> DFDLResult<NodeId> {
        // Hard recursion cap preventing stack overflow on pathological nesting.
        if depth >= 128 {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::CircularReference,
                "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
            ));
        }

        // Resolve format properties in DFDL precedence order while restricting
        // parent inheritance to structural flags and namespaces.
        let mut effective_props = choice.properties.clone();
        // Validate DFDL `%...;` character entity syntax before resolving refs.
        choice.properties.validate_property_entities()?;
        self.resolve_ref_formats(&mut effective_props, &schema.defined_formats)?;
        let mut resolved_global_format = schema.global_format.clone();
        self.resolve_ref_formats(&mut resolved_global_format, &schema.defined_formats)?;
        // Isolate included/imported schema documents from root global defaults;
        // default to root-scoped if document metadata is absent.
        let choice_doc_key = choice.properties.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (choice_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        if let Some(fmt) = schema.doc_format_for(&choice.properties, parent_props) {
            if fmt.get_property("ref").is_some() {
                let mut resolved_doc_fmt = fmt.clone();
                self.resolve_ref_formats(&mut resolved_doc_fmt, &schema.defined_formats)?;
                effective_props.try_extend(&resolved_doc_fmt)?;
            } else {
                effective_props.try_extend(fmt)?;
            }
        }
        if is_root_doc {
            effective_props.try_extend(&resolved_global_format)?;
        }
        apply_structural_parent_props(&mut effective_props, parent_props)?;
        // Validate choice-level assert/discriminator test syntax early.
        Self::validate_term_assertions(&effective_props)?;
        // Materialize typed IR properties with only structural parent flags and
        // configured compiler resource limits.
        let structural_parent =
            crate::compiler::lower::helpers::structural_parent_context(parent_props)?;
        let resolved_props = effective_props.to_resolved_properties_with_limits(
            Some(&structural_parent),
            &self.resource_limits(),
        )?;
        // Enforce GFD.240 §10 required choice properties under `StrictDfdl10`.
        self.validate_strict_required_choice_properties(&resolved_props)?;
        // Drain appinfo warnings declared on `<xs:choice>` into the builder.
        let mut choice_warnings: Vec<String> = Vec::new();
        self.collect_appinfo_warnings(
            &choice.properties,
            &PropertyScope::root(&effective_props),
            &mut choice_warnings,
        )?;
        for w in choice_warnings {
            builder.add_warning(w);
        }
        // Reject `dfdl:floating="yes"` on direct element branches of a choice (GFD.240 §14.4).
        for branch in &choice.options {
            if let XsdTerm::Element(elem) = branch {
                let floating_val = self.resolve_member_inheritable_prop(
                    elem,
                    schema,
                    parent_props,
                    &resolved_global_format,
                    "floating",
                    "no",
                )?;
                if floating_val == "yes" {
                    return Err(DFDLError::sde_static(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        "Schema Definition Error: dfdl:floating='yes' is not permitted in a choice group",
                    ));
                }
            }
        }
        // `choiceLengthKind="explicit"` requires an explicit `choiceLength`.
        if resolved_props.choice_length_kind == dfdl_sir::types::LengthKind::Explicit
            && resolved_props.choice_length.is_none()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: Property choiceLength is not defined when choiceLengthKind='explicit'",
            ));
        }
        // Reject XSD occurrence attributes (`minOccurs`/`maxOccurs`) recorded
        // by the parser as invalid on `<xs:choice>`.
        if let Some(bad_attr) = choice.properties.meta().choice_bad_occurs.as_deref() {
            let msg = alloc::format!(
                "Schema Definition Error: Attribute '{}' is not allowed to appear in element 'xs:choice'",
                bad_attr
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
        // Enforce XSD `cos-element-consistent` and DFDL branch restrictions
        // (e.g. non-optional/non-array direct branch elements) before lowering.
        Self::validate_cos_element_consistent(schema, &choice.options)?;
        Self::validate_choice_branches(&choice.options)?;
        let mut branches = Vec::new();

        // Validate `dfdl:choiceDispatchKey` syntax (`{...}` DFDL expression)
        // and parse its inner XPath expression at compile time.
        let raw_cdk = choice
            .properties
            .get_property_or_inherited(PropertyKey::ChoiceDispatchKey, Some(&effective_props))
            .map(str::trim)
            .unwrap_or("");
        let has_dispatch_key = !raw_cdk.is_empty();
        if has_dispatch_key {
            // `choiceDispatchKey` must be a runtime expression `{...}`, never a literal.
            let Some(inner) = dfdl_core::expr::PropertySyntax::parse(raw_cdk).as_expression()
            else {
                return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax,
                    &alloc::format!(
                        "Schema Definition Error: dfdl:choiceDispatchKey must be a DFDL expression '{{...}}', got '{}'",
                        raw_cdk
                    ),
                ));
            };
            // Verify the inner XPath expression parses cleanly at compile time.
            dfdl_core::expr::parse_expr(inner).map_err(|e| {
                DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax,
                    &alloc::format!(
                        "Schema Definition Error: Invalid expression '{}' in dfdl:choiceDispatchKey: {}",
                        raw_cdk, e
                    ),
                )
            })?;
        }

        // Direct dispatch (`choiceDispatchKey`) and initiated choice resolution
        // (`initiatedContent="yes"`) are mutually exclusive in DFDL §15.1.2.
        if has_dispatch_key && resolved_props.initiated_content {
            return Err(DFDLError::sde_static(
                dfdl_core::SdeKind::General,
                "Schema Definition Error: choiceDispatchKey is defined with initiatedContent='yes'",
            ));
        }

        // Validate branch dispatch keys and integer ranges across all options.
        // Keys and ranges are checked even when `has_dispatch_key` is false so
        // duplicate or malformed keys on unused branches are still caught.
        let mut branch_keys: Vec<(String, String)> = Vec::new();
        let mut branch_ranges: Vec<(i64, i64)> = Vec::new();
        for option in &choice.options {
            // Extract branch properties and human-readable labels for diagnostics.
            let (option_props, branch_label, missing_kind) = match option {
                XsdTerm::Element(e) => {
                    let kind = if e.properties.meta().element_ref.is_some() {
                        "global element"
                    } else {
                        "element"
                    };
                    (&e.properties, e.name.local_name.clone(), kind)
                }
                XsdTerm::Sequence(s) => (&s.properties, String::from("sequence"), "sequence"),
                XsdTerm::Choice(c) => (&c.properties, String::from("choice"), "choice"),
                XsdTerm::GroupRef(q, props) => (
                    props,
                    q.local_name.clone(),
                    "global group definition (choice/sequence)",
                ),
            };
            // Resolve named format references on the branch option before reading
            // `choiceBranchKey` / `choiceBranchKeyRanges`.
            let resolved_opt_owned = if option_props.get_property("ref").is_some() {
                let mut cp = option_props.clone();
                self.resolve_ref_formats(&mut cp, &schema.defined_formats)?;
                Some(cp)
            } else {
                None
            };
            let eff_option_props = resolved_opt_owned.as_ref().unwrap_or(option_props);
            let key_opt = eff_option_props.get_property(PropertyKey::ChoiceBranchKey);
            // Support both standard `dfdlx:choiceBranchKeyRanges` and its
            // legacy `choiceBranchRanges` property alias.
            let range_opt = eff_option_props.get_property_or_alternative(
                PropertyKey::ChoiceBranchKeyRanges,
                "choiceBranchRanges",
            );

            // When `choiceDispatchKey` is active, every branch must declare at
            // least one `choiceBranchKey` or `choiceBranchKeyRanges`.
            if has_dispatch_key && key_opt.is_none() && range_opt.is_none() {
                let msg = alloc::format!(
                    "Schema Definition Error: Every branch of a choice must have choiceBranchKey or choiceBranchKeyRanges defined when choiceDispatchKey is defined (missing on {} '{}')",
                    missing_kind, branch_label
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            if let Some(key_str) = key_opt {
                // Reject empty or whitespace-only `choiceBranchKey` values.
                if key_str.split_whitespace().next().is_none() {
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                        &alloc::format!(
                            "Schema Definition Error: choiceBranchKey cannot be empty on {} '{}'",
                            missing_kind,
                            branch_label
                        ),
                    ));
                }
                // Whitespace-separated list of tokens; decode DFDL entities
                // (e.g. `%SP;`) before checking uniqueness and range conflicts.
                for raw_k in key_str.split_whitespace() {
                    let k = dfdl_core::properties::decode_dfdl_character_entities(raw_k);
                    // Guard against entity sequences that decode to empty text.
                    if k.is_empty() {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                            &alloc::format!(
                                "Schema Definition Error: choiceBranchKey cannot decode to empty string on {} '{}'",
                                missing_kind, branch_label
                            ),
                        ));
                    }
                    // Each decoded dispatch key must map uniquely to one branch.
                    if let Some((_, existing_branch)) =
                        branch_keys.iter().find(|(existing_k, _)| existing_k == &k)
                    {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                            &alloc::format!(
                                "Schema Definition Error: choiceBranchKey value '{}' is not unique among branches '{}' and '{}'",
                                k, existing_branch, branch_label
                            ),
                        ));
                    }
                    // If this key parses as `i64`, verify it does not fall into
                    // any previously registered `[r_min, r_max]` range.
                    if let Ok(key_num) = k.parse::<i64>() {
                        for &(r_min, r_max) in &branch_ranges {
                            if key_num >= r_min && key_num <= r_max {
                                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                    &alloc::format!(
                                        "Schema Definition Error: dfdl:choiceBranchKey '{}' conflicts with dfdlx:choiceBranchKeyRanges",
                                        k
                                    ),
                                ));
                            }
                        }
                    }
                    branch_keys.push((k, branch_label.clone()));
                }
            }
            if let Some(range_str) = range_opt {
                // `choiceBranchKeyRanges` encodes inclusive `[r_min, r_max]`
                // pairs as whitespace-separated `i64` tokens.
                let tokens: Vec<&str> = range_str.split_whitespace().collect();
                if !tokens.len().is_multiple_of(2) {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                        "Schema Definition Error: Integer range for dfdlx:choiceBranchKeyRanges must contain an even number of values",
                    ));
                }
                for chunk in tokens.chunks(2) {
                    let (Some(c0), Some(c1)) = (chunk.first(), chunk.get(1)) else {
                        continue;
                    };
                    // Parse inclusive lower and upper bounds as signed 64-bit ints.
                    let r_min = c0.parse::<i64>().map_err(|_| {
                        DFDLError::sde_static(dfdl_core::SdeKind::General,
                            "Schema Definition Error: Failed to parse integer in dfdlx:choiceBranchKeyRanges",
                        )
                    })?;
                    let r_max = c1.parse::<i64>().map_err(|_| {
                        DFDLError::sde_static(dfdl_core::SdeKind::General,
                            "Schema Definition Error: Failed to parse integer in dfdlx:choiceBranchKeyRanges",
                        )
                    })?;
                    // Reject inverted `[r_min, r_max]` intervals.
                    if r_min > r_max {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                            &alloc::format!(
                                "Schema Definition Error: Integer range min value ({}) is greater than max value ({}) in dfdlx:choiceBranchKeyRanges",
                                r_min, r_max
                            ),
                        ));
                    }
                    // Check backward against already-registered discrete keys.
                    for (k, _) in &branch_keys {
                        if let Ok(k_num) = k.parse::<i64>() {
                            if k_num >= r_min && k_num <= r_max {
                                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                    &alloc::format!(
                                        "Schema Definition Error: dfdl:choiceBranchKey '{}' conflicts with dfdlx:choiceBranchKeyRanges",
                                        k
                                    ),
                                ));
                            }
                        }
                    }
                    // Check interval overlap with all previously registered ranges
                    // (partial overlap or containment in either direction).
                    for &(ex_min, ex_max) in &branch_ranges {
                        if (r_min >= ex_min && r_min <= ex_max)
                            || (r_max >= ex_min && r_max <= ex_max)
                            || (ex_min >= r_min && ex_min <= r_max)
                        {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                                "Schema Definition Error: dfdlx:choiceBranchKeyRanges conflicts with another range",
                            ));
                        }
                    }
                    branch_ranges.push((r_min, r_max));
                }
            }
        }

        // Lower each branch option under lexical parent scoping (choices do
        // not introduce a sequence separator, so pass `None`).
        let child_parent_props =
            super::helpers::lexical_child_parent_props(parent_props, &choice.properties, None)?;

        for option in &choice.options {
            let child_id = self.lower_term_to_ir_with_state(
                builder,
                schema,
                option,
                &child_parent_props,
                depth.saturating_add(1),
                rec_state,
            )?;
            branches.push(child_id);
        }

        // Register the compiled choice IR node with its resolved properties.
        let choice_term = TermKind::Choice(CompiledChoice { branches });
        builder.add_term_with_props(QName::local("choice"), choice_term, resolved_props)
    }

    /// Dispatches lowering of an arbitrary `XsdTerm` (`Element`, `Sequence`,
    /// `Choice`, or `GroupRef`) into `builder`.
    ///
    /// For `XsdTerm::GroupRef`, this method:
    /// 1. Enforces the `depth >= 128` recursion limit and detects circular group
    ///    references via `rec_state.active_groups`.
    /// 2. Validates hidden-group references for cycles and valid hidden content.
    /// 3. Unwraps single-choice group definitions (`group_is_choice`) while
    ///    rejecting `choiceBranchKey`/`choiceBranchKeyRanges` placed on the
    ///    global group definition's child sequence or choice.
    /// 4. Checks variable distinctness and non-overlapping DFDL properties
    ///    between the group reference and the referenced group definition.
    /// 5. Merges format properties (ref overrides definition while preserving
    ///    definition/caller document formats and namespaces) and lowers the
    ///    expanded group as a sequence or choice.
    ///
    /// # Group Expansion & Property Merging
    ///
    /// - **Wrapper sequence merging**: For a choice group (`group_is_choice`),
    ///   properties on the synthetic wrapper sequence (`resolved_seq_props`)
    ///   extend the inner choice properties before reference overrides apply.
    /// - **Origin preservation**: `combine_resolved_stores` saves and restores
    ///   the group definition's `doc_key` and `target_ns` so its own file's
    ///   `<dfdl:format>` applies before falling back to the caller's document
    ///   format.
    /// - **Stack discipline**: `rec_state.active_groups` pushes `group_key`
    ///   before descending and pops immediately after lowering returns.
    ///
    /// # Arguments
    ///
    /// * `builder` - Target `SchemaBuilder` accumulating compiled IR terms.
    /// * `schema` - Parsed `XsdSchema` containing global `named_groups` and
    ///   `defined_formats`.
    /// * `term` - The `XsdTerm` AST node to lower.
    /// * `parent_props` - Lexical parent `PropertyStore`.
    /// * `depth` - Current 0-based lowering recursion depth.
    /// * `rec_state` - Mutable recursion state tracking active `(ns, local)`
    ///   group references on the call stack.
    ///
    /// # Returns
    ///
    /// The `NodeId` of the compiled IR term registered in `builder`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if depth exceeds 127, a group
    /// reference is missing or circular, a hidden group fails validation,
    /// `choiceBranchKey`/`choiceBranchKeyRanges` appears inside a global group
    /// definition, or property overlap / variable conflicts occur between a
    /// group reference and its definition.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    fn lower_term_to_ir_with_state(
        &self,
        builder: &mut SchemaBuilder,
        schema: &XsdSchema,
        term: &XsdTerm,
        parent_props: &PropertyStore,
        depth: usize,
        rec_state: &mut LowerRecursionState,
    ) -> DFDLResult<NodeId> {
        match term {
            // Delegate concrete element, sequence, and choice terms directly.
            XsdTerm::Element(elem) => self.lower_element_to_ir_with_state(
                builder,
                schema,
                elem,
                parent_props,
                depth,
                rec_state,
            ),
            XsdTerm::Sequence(seq) => self.lower_sequence_to_ir_with_state(
                builder,
                schema,
                seq,
                parent_props,
                depth,
                rec_state,
            ),
            XsdTerm::Choice(choice) => self.lower_choice_to_ir_with_state(
                builder,
                schema,
                choice,
                parent_props,
                depth,
                rec_state,
            ),
            XsdTerm::GroupRef(qname, group_props) => {
                // Enforce the global 128-level nesting cap on group expansion.
                if depth >= 128 {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::CircularReference,
                        "Schema Definition Error: Maximum schema nesting depth exceeded (possible circular reference)",
                    ));
                }
                // Match global group definitions by both local name and target namespace.
                let group_matches_qname = |n: &dfdl_core::types::QName| -> bool {
                    n.local_name == qname.local_name && n.namespace == qname.namespace
                };
                let group_key = (
                    qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                    qname.local_name.clone(),
                );
                // Reject direct or indirect recursive `<xs:group ref="..."/>`
                // chains before expanding the target group body.
                if rec_state.active_groups.contains(&group_key) {
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::CircularReference,
                        &alloc::format!(
                            "Schema Definition Error: Circular group reference detected: '{}'",
                            qname.local_name
                        ),
                    ));
                }
                // Hidden groups (`dfdl:hiddenGroupRef`) undergo pre-lowering
                // cycle and element-constraint validation.
                if group_props.get_property("is_hidden_group").is_some() {
                    let group_entry = schema
                        .named_groups
                        .iter()
                        .find(|(n, _)| group_matches_qname(n))
                        .ok_or_else(|| {
                            DFDLError::sde(dfdl_core::SdeKind::UnresolvedComponent,
                                &alloc::format!(
                                    "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                                    qname.local_name
                                ),
                            )
                            .with_schema_context()
                        })?;
                    // Seed DFS cycle detection with the hidden group's own key.
                    let mut visiting = alloc::vec![(
                        qname.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                        qname.local_name.clone(),
                    )];
                    Self::check_hidden_group_cycles(&group_entry.1.members, schema, &mut visiting)?;
                    // Verify hidden-group elements obey DFDL §14.5 restrictions
                    // (e.g. default/outputValueCalc requirements).
                    Self::validate_hidden_group_elements(&group_entry.1.members, schema, false, 0)?;
                }
                if let Some((_, group_seq)) = schema
                    .named_groups
                    .iter()
                    .find(|(n, _)| group_matches_qname(n))
                {
                    // When a global `<xs:group>` wraps a single `<xs:choice>`
                    // (flagged by `group_is_choice`) and is not hidden, unwrap
                    // the inner choice so it lowers as a choice branch/group.
                    let inner_choice_opt = if group_props.get_property("is_hidden_group").is_none()
                        && group_seq.properties.meta().group_is_choice
                    {
                        match group_seq.members.first() {
                            Some(XsdTerm::Choice(c)) => Some(c),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    // `choiceBranchKey` / `choiceBranchKeyRanges` belong on the
                    // referencing `<xs:group ref="..."/>`, never on the child
                    // sequence/choice inside the global `<xs:group>` definition.
                    if group_seq
                        .properties
                        .get_property("choiceBranchKey")
                        .is_some()
                        || group_seq
                            .properties
                            .get_property("choiceBranchKeyRanges")
                            .is_some()
                        || inner_choice_opt.is_some_and(|c| {
                            c.properties.get_property("choiceBranchKey").is_some()
                                || c.properties.get_property("choiceBranchKeyRanges").is_some()
                        })
                    {
                        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                            "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on the sequence or choice child of a global group definition",
                        ));
                    }
                    // Resolve named format references (`dfdl:ref`) independently on
                    // the group reference, the group's sequence wrapper, and
                    // any unwrapped inner choice before checking overlaps.
                    let mut resolved_ref_props = group_props.clone();
                    self.resolve_ref_formats(&mut resolved_ref_props, &schema.defined_formats)?;
                    let mut resolved_seq_props = group_seq.properties.clone();
                    self.resolve_ref_formats(&mut resolved_seq_props, &schema.defined_formats)?;
                    let resolved_choice_props_opt = if let Some(inner_choice) = inner_choice_opt {
                        let mut cp = inner_choice.properties.clone();
                        self.resolve_ref_formats(&mut cp, &schema.defined_formats)?;
                        Some(cp)
                    } else {
                        None
                    };

                    // Ensure neither duplicate variable bindings nor duplicate
                    // non-metadata DFDL properties exist between ref and def.
                    check_var_distinctness(&resolved_ref_props, &resolved_seq_props)?;
                    if let Some(ref cp) = resolved_choice_props_opt {
                        check_var_distinctness(&resolved_ref_props, cp)?;
                    }
                    // Structural/XSD bookkeeping attributes on a group ref are
                    // exempt from DFDL property overlap checks.
                    let is_meta_or_non_overlap = |k: &str| {
                        matches!(
                            k,
                            "ref"
                                | "name"
                                | "type"
                                | "is_hidden"
                                | "is_hidden_group"
                                | "hidden"
                                | "hiddenGroupRef"
                        )
                    };
                    for b in resolved_ref_props.bindings() {
                        let k = b.key.as_str();
                        if is_meta_or_non_overlap(k) {
                            continue;
                        }
                        let def_has = resolved_seq_props.get_property(k).is_some()
                            || resolved_choice_props_opt
                                .as_ref()
                                .is_some_and(|cp| cp.get_property(k).is_some());
                        if def_has {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                &alloc::format!(
                                    "Schema Definition Error: Property Overlap is not allowed: property '{}' is defined on both group reference '{}' and its referenced group sequence",
                                    k, qname.local_name
                                ),
                            ));
                        }
                    }

                    // Merge group-reference properties over group-definition
                    // properties while preserving the definition's `doc_key`
                    // and `target_ns` and applying both definition and caller
                    // document-level `<dfdl:format>` defaults.
                    let combine_resolved_stores =
                        |base: &mut PropertyStore, ref_props: &PropertyStore| -> DFDLResult<()> {
                            // Preserve the definition's origin metadata so its
                            // document-level `<dfdl:format>` remains selectable.
                            let saved_doc_key = base.meta().doc_key.clone();
                            let saved_tns = base.meta().target_ns.clone();
                            base.remove_property("ref");
                            let mut ref_clean = ref_props.clone();
                            // Strip `ref` and caller origin metadata before
                            // overlaying reference properties onto `base`.
                            ref_clean.remove_property("ref");
                            ref_clean.meta_mut().doc_key = None;
                            ref_clean.meta_mut().target_ns = None;
                            base.try_override_with(&ref_clean)?;
                            base.add_namespaces(ref_props.in_scope_namespaces())?;
                            if let Some(dk) = saved_doc_key {
                                base.meta_mut().doc_key = Some(dk);
                            }
                            if let Some(tns) = saved_tns {
                                base.meta_mut().target_ns = Some(tns);
                            }
                            // Apply definition document defaults first, then
                            // caller document defaults as fallback (`try_extend`).
                            if let Some(def_doc_fmt) =
                                schema.doc_format_for(base, &PropertyStore::new())
                            {
                                base.try_extend(def_doc_fmt)?;
                            }
                            if let Some(caller_doc_fmt) =
                                schema.doc_format_for(group_props, parent_props)
                            {
                                base.try_extend(caller_doc_fmt)?;
                            }
                            Ok(())
                        };

                    // Lower unwrapped choice group with active-group cycle guard.
                    // Defer error propagation until after `active_groups.pop()`
                    // so the stack stays balanced even on failure.
                    if let Some(inner_choice) = inner_choice_opt {
                        let mut combined_choice = inner_choice.clone();
                        combined_choice.properties = resolved_choice_props_opt
                            .unwrap_or_else(|| inner_choice.properties.clone());
                        // Inherit any properties placed on the wrapper `<xs:group>`
                        // sequence container before overlaying ref properties.
                        combined_choice.properties.try_extend(&resolved_seq_props)?;
                        combine_resolved_stores(
                            &mut combined_choice.properties,
                            &resolved_ref_props,
                        )?;
                        rec_state.active_groups.push(group_key);
                        let res = self.lower_choice_to_ir_with_state(
                            builder,
                            schema,
                            &combined_choice,
                            parent_props,
                            depth.saturating_add(1),
                            rec_state,
                        );
                        rec_state.active_groups.pop();
                        return res;
                    }
                    // Lower sequence group with active-group cycle guard, keeping
                    // push/pop paired across error returns.
                    let mut combined_seq = group_seq.clone();
                    combined_seq.properties = resolved_seq_props;
                    combine_resolved_stores(&mut combined_seq.properties, &resolved_ref_props)?;
                    rec_state.active_groups.push(group_key);
                    let res = self.lower_sequence_to_ir_with_state(
                        builder,
                        schema,
                        &combined_seq,
                        parent_props,
                        depth.saturating_add(1),
                        rec_state,
                    );
                    rec_state.active_groups.pop();
                    res
                } else {
                    // Referenced global group name/namespace was not defined.
                    let msg = alloc::format!(
                        "Schema Definition Error: Referenced group definition not found: {} (Schema context: group reference)",
                        qname.local_name
                    );
                    Err(
                        DFDLError::sde(dfdl_core::SdeKind::UnresolvedComponent, &msg)
                            .with_schema_context(),
                    )
                }
            }
        }
    }

    /// Resolves a sequence element member's effective `dfdl:occursCountKind`
    /// under DFDL §8.1 lexical scoping without inheriting an enclosing sequence's
    /// or parent element's local `occursCountKind`.
    ///
    /// Lookup precedence:
    /// 1. `elem.properties` directly, then via `dfdl:ref` format resolution.
    /// 2. If `elem` is an `<xs:element ref="..."/>`, the target global element's
    ///    local properties, `dfdl:ref` format, and target document `<dfdl:format>`.
    /// 3. `elem`'s enclosing document `<dfdl:format>` (with `dfdl:ref` resolved).
    /// 4. If `elem` belongs to the root schema document, `resolved_global_format`.
    /// 5. Default `"implicit"`.
    ///
    /// # Edge Cases
    ///
    /// - Under DFDL §8.1, `occursCountKind` is scoped lexically to the element
    ///   and its format/document defaults rather than inherited from an
    ///   enclosing `<xs:sequence>` or parent complex element. `parent_props` is
    ///   therefore consulted solely to inherit `doc_key` when selecting the
    ///   enclosing document format.
    /// - Global element targets are queried with an empty parent `PropertyStore`
    ///   so an imported/included global element resolves its own file's default
    ///   `<dfdl:format>` rather than the referencing site's `doc_key`.
    ///
    /// # Arguments
    ///
    /// * `elem` - Sequence member `<xs:element>` AST node.
    /// * `schema` - Parsed `XsdSchema` containing global elements and formats.
    /// * `parent_props` - Lexical parent `PropertyStore` used only to inherit
    ///   `doc_key` when selecting the enclosing document format.
    /// * `resolved_global_format` - Pre-resolved root schema `<dfdl:format>`.
    ///
    /// # Returns
    ///
    /// The resolved `occursCountKind` string (for example `"implicit"`,
    /// `"parsed"`, `"fixed"`, `"expression"`, or `"stopValue"`).
    ///
    /// # Errors
    ///
    /// Propagates errors from `resolve_ref_formats` if a referenced `<dfdl:defineFormat>`
    /// cannot be resolved.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    ///
    /// Validates GFD.240 §14.4 constraints for ordered sequences containing `dfdl:floating="yes"` elements.
    ///
    /// Enforces:
    /// 1. When any direct element member resolves to `dfdl:floating="yes"`, no direct member may
    ///    be a nested model group (`Sequence`, `Choice`, or `GroupRef`).
    /// 2. Any optional or array floating element (`minOccurs != 1 || maxOccurs != Some(1)`) must
    ///    resolve to `dfdl:occursCountKind="parsed"`.
    /// 3. No two floating elements in the same sequence may share `(namespace, local_name)`.
    fn validate_floating_sequence_members(
        &self,
        seq: &XsdSequence,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
    ) -> DFDLResult<()> {
        let mut has_floating = false;
        let mut floating_flags: Vec<bool> = Vec::with_capacity(seq.members.len());
        for member in &seq.members {
            let is_fl = match member {
                XsdTerm::Element(elem) => {
                    // Defer unresolved `dfdl:ref` errors to `lower_element_to_ir`, which attaches
                    // element context to the canonical `UnresolvedComponent` SDE.
                    self.resolve_member_inheritable_prop(
                        elem,
                        schema,
                        parent_props,
                        resolved_global_format,
                        "floating",
                        "no",
                    )
                    .is_ok_and(|v| v == "yes")
                }
                _ => false,
            };
            if is_fl {
                has_floating = true;
            }
            floating_flags.push(is_fl);
        }
        if !has_floating {
            return Ok(());
        }
        let mut seen_floating: Vec<(Option<&str>, &str)> = Vec::new();
        let mut seen_non_floating: Vec<(Option<&str>, &str)> = Vec::new();
        for (member, is_fl) in seq.members.iter().zip(floating_flags.iter().copied()) {
            let XsdTerm::Element(elem) = member else {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: An ordered sequence containing dfdl:floating='yes' elements must not contain model group children",
                ));
            };
            let key = (
                elem.name.namespace.as_deref(),
                elem.name.local_name.as_str(),
            );
            if !is_fl {
                if seen_floating.contains(&key) {
                    return Err(DFDLError::sde_static(
                        dfdl_core::SdeKind::IncompatiblePropertyForType,
                        "Schema Definition Error: A floating element cannot share the same name and namespace as another element in the same sequence",
                    ));
                }
                seen_non_floating.push(key);
                continue;
            }
            let is_opt_or_array = elem.min_occurs != 1 || elem.max_occurs != Some(1);
            if is_opt_or_array {
                let ock = self.resolve_member_occurs_count_kind(
                    elem,
                    schema,
                    parent_props,
                    resolved_global_format,
                )?;
                if ock != "parsed" {
                    return Err(DFDLError::sde_static(
                        dfdl_core::SdeKind::General,
                        "Schema Definition Error: Optional or array floating elements must have dfdl:occursCountKind='parsed'",
                    ));
                }
            }
            if seen_floating.contains(&key) || seen_non_floating.contains(&key) {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::IncompatiblePropertyForType,
                    "Schema Definition Error: Two or more floating elements in a sequence cannot have the same name and namespace",
                ));
            }
            seen_floating.push(key);
        }
        Ok(())
    }

    fn resolve_member_occurs_count_kind(
        &self,
        elem: &XsdElement,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
    ) -> DFDLResult<String> {
        self.resolve_member_inheritable_prop(
            elem,
            schema,
            parent_props,
            resolved_global_format,
            "occursCountKind",
            "implicit",
        )
    }

    /// Resolves an inheritable element property across local, `dfdl:ref`, referenced global
    /// element, document default format, and root global format scopes.
    fn resolve_member_inheritable_prop(
        &self,
        elem: &XsdElement,
        schema: &XsdSchema,
        parent_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
        prop_name: &str,
        default_val: &str,
    ) -> DFDLResult<String> {
        // Tier 1: local property on `elem` or its `dfdl:ref` format.
        if let Some(val) = elem.properties.get_property(prop_name) {
            return Ok(String::from(val));
        }
        if elem.properties.get_property("ref").is_some() {
            let mut elem_props = elem.properties.clone();
            self.resolve_ref_formats(&mut elem_props, &schema.defined_formats)?;
            if let Some(val) = elem_props.get_property(prop_name) {
                return Ok(String::from(val));
            }
        }
        // Tier 2: referenced global element declaration and its document format.
        if elem.properties.meta().element_ref.is_some() {
            if let Some(target_global) = schema.top_level_elements.iter().find(|g| {
                g.name.local_name == elem.name.local_name && g.name.namespace == elem.name.namespace
            }) {
                // Direct property on the referenced global element.
                if let Some(val) = target_global.properties.get_property(prop_name) {
                    return Ok(String::from(val));
                }
                // `dfdl:ref` format attached to the global element.
                if target_global.properties.get_property("ref").is_some() {
                    let mut tg_props = target_global.properties.clone();
                    self.resolve_ref_formats(&mut tg_props, &schema.defined_formats)?;
                    if let Some(val) = tg_props.get_property(prop_name) {
                        return Ok(String::from(val));
                    }
                }
                // Document default format of the file defining the global element
                // (empty parent store avoids leaking the caller's doc_key).
                if let Some(doc_fmt) =
                    schema.doc_format_for(&target_global.properties, &PropertyStore::new())
                {
                    if let Some(val) = doc_fmt.get_property(prop_name) {
                        return Ok(String::from(val));
                    }
                    // Also resolve `dfdl:ref` chained on the target document's `<dfdl:format>`.
                    if doc_fmt.get_property("ref").is_some() {
                        let mut resolved_doc = doc_fmt.clone();
                        self.resolve_ref_formats(&mut resolved_doc, &schema.defined_formats)?;
                        if let Some(val) = resolved_doc.get_property(prop_name) {
                            return Ok(String::from(val));
                        }
                    }
                }
            }
        }
        // Tier 3: enclosing document default `<dfdl:format>` for `elem`.
        if let Some(doc_fmt) = schema.doc_format_for(&elem.properties, parent_props) {
            if let Some(val) = doc_fmt.get_property(prop_name) {
                return Ok(String::from(val));
            }
            // Resolve `dfdl:ref` on the caller document's `<dfdl:format>` as well.
            if doc_fmt.get_property("ref").is_some() {
                let mut resolved_doc = doc_fmt.clone();
                self.resolve_ref_formats(&mut resolved_doc, &schema.defined_formats)?;
                if let Some(val) = resolved_doc.get_property(prop_name) {
                    return Ok(String::from(val));
                }
            }
        }
        // Tier 4 & 5: root global format (only if in root doc) or caller-supplied default.
        let elem_doc_key = elem.properties.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (elem_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        // Non-root schema documents cannot fall back to root `global_format`.
        Ok(String::from(if is_root_doc {
            resolved_global_format
                .get_property(prop_name)
                .unwrap_or(default_val)
        } else {
            default_val
        }))
    }
}

/// Recursively checks whether `elem`, its referenced global element, or its
/// inline/named complex type contains any `dfdl:discriminator` annotation.
///
/// Used by `validate_ordered_sequence_members` to determine whether an
/// unbounded `occursCountKind="implicit"` array in a positional sequence is
/// bounded/terminated by a discriminator.
///
/// # Edge Cases
///
/// - **Global element ref resolution**: Matches `top_level_elements` first by
///   `(namespace, local_name)`, then by `(prefix, local_name)`, then
///   unqualified `local_name`, and finally falls back to any global element
///   sharing `local_name`.
/// - **Cycle protection**: `visited` uses disjoint `"E:"`, `"T:"`, and `"G:"`
///   prefixes so an element, complex type, and group with identical names do
///   not collide in the visited set.
///
/// # Arguments
///
/// * `elem` - Element AST node to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving element refs and complex types.
/// * `visited` - Cycle-guard set keyed by `"E:<ns>:<local>"` and
///   `"T:<ns>:<local>"` to avoid infinite recursion on cyclic type/ref graphs.
///
/// # Returns
///
/// `true` if any reachable discriminator is found, otherwise `false`.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
fn elem_has_discriminator(
    elem: &XsdElement,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    // Check both parsed `discriminator` annotations and raw/prefixed property keys.
    if elem.properties.discriminator_count > 0
        || elem.properties.get_property("discriminator").is_some()
        || elem.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    // Follow global element reference by namespace, prefix, or unqualified
    // local name fallback.
    if elem.properties.meta().element_ref.is_some() {
        if let Some(target) = schema
            .top_level_elements
            .iter()
            .find(|g| {
                if g.name.local_name != elem.name.local_name {
                    return false;
                }
                if let (Some(ref g_ns), Some(ref e_ns)) = (&g.name.namespace, &elem.name.namespace)
                {
                    g_ns == e_ns
                } else if let (Some(ref g_p), Some(ref e_p)) = (&g.name.prefix, &elem.name.prefix) {
                    g_p == e_p
                } else {
                    elem.name.namespace.is_none()
                }
            })
            .or_else(|| {
                schema
                    .top_level_elements
                    .iter()
                    .find(|g| g.name.local_name == elem.name.local_name)
            })
        {
            // Guard against cyclic element references using an `"E:..."` key.
            let key = alloc::format!("E:{:?}:{}", target.name.namespace, target.name.local_name);
            if visited.insert(key) && elem_has_discriminator(target, schema, visited) {
                return true;
            }
        }
    }
    // Recurse into inline or named complex types containing sequences/choices.
    match &elem.elem_type {
        XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema, visited),
        XsdType::InlineChoice(choice) => choice_has_discriminator(choice, schema, visited),
        XsdType::Complex(type_qname) => {
            let key = alloc::format!("T:{:?}:{}", type_qname.namespace, type_qname.local_name);
            // Stop if this named complex type was already inspected on the path.
            if !visited.insert(key) {
                return false;
            }
            if let Some((_, ct)) = schema
                .find_named_complex_type(type_qname.namespace.as_deref(), &type_qname.local_name)
            {
                match ct {
                    XsdType::InlineSequence(seq) => seq_has_discriminator(seq, schema, visited),
                    XsdType::InlineChoice(choice) => {
                        choice_has_discriminator(choice, schema, visited)
                    }
                    _ => false,
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Returns `true` if `seq` itself or any descendant term in `seq.members`
/// defines a `dfdl:discriminator`.
///
/// Short-circuits as soon as a direct discriminator annotation/property on
/// `seq` or any recursive member match is found.
///
/// # Arguments
///
/// * `seq` - Sequence AST node to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving nested refs and types.
/// * `visited` - Cycle-guard set shared across recursive discriminator lookups.
///
/// # Returns
///
/// `true` if `seq` or any reachable descendant contains a discriminator.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
fn seq_has_discriminator(
    seq: &XsdSequence,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    if seq.properties.discriminator_count > 0
        || seq.properties.get_property("discriminator").is_some()
        || seq.properties.get_property("dfdl:discriminator").is_some()
    {
        return true;
    }
    // Descend into all sequence members until a discriminator is found.
    seq.members
        .iter()
        .any(|m| term_has_discriminator(m, schema, visited))
}

/// Returns `true` if `choice` itself or any branch option in `choice.options`
/// defines a `dfdl:discriminator`.
///
/// Short-circuits on a direct discriminator on `choice` or on the first branch
/// term that contains a discriminator.
///
/// # Arguments
///
/// * `choice` - Choice AST node to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving nested refs and types.
/// * `visited` - Cycle-guard set shared across recursive discriminator lookups.
///
/// # Returns
///
/// `true` if `choice` or any reachable branch contains a discriminator.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
fn choice_has_discriminator(
    choice: &XsdChoice,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    if choice.properties.discriminator_count > 0
        || choice.properties.get_property("discriminator").is_some()
        || choice
            .properties
            .get_property("dfdl:discriminator")
            .is_some()
    {
        return true;
    }
    // Descend into choice branches until a discriminator is found.
    choice
        .options
        .iter()
        .any(|o| term_has_discriminator(o, schema, visited))
}

/// Dispatches recursive discriminator presence detection across `XsdTerm`
/// variants, guarding `<xs:group ref="..."/>` expansion via `"G:<ns>:<local>"`
/// keys in `visited`.
///
/// Missing group definitions and previously visited cyclic group keys return
/// `false` so validation terminates cleanly and leaves missing-group errors to
/// `lower_term_to_ir_with_state`.
///
/// # Arguments
///
/// * `term` - AST term to inspect.
/// * `schema` - Parsed `XsdSchema` for resolving `named_groups`.
/// * `visited` - Cycle-guard set shared across recursive discriminator lookups.
///
/// # Returns
///
/// `true` if `term` or any unvisited referenced definition contains a
/// discriminator.
///
/// # Normative References
///
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
fn term_has_discriminator(
    term: &XsdTerm,
    schema: &XsdSchema,
    visited: &mut BTreeSet<String>,
) -> bool {
    match term {
        XsdTerm::Element(e) => elem_has_discriminator(e, schema, visited),
        XsdTerm::Sequence(s) => seq_has_discriminator(s, schema, visited),
        XsdTerm::Choice(c) => choice_has_discriminator(c, schema, visited),
        XsdTerm::GroupRef(qname, props) => {
            // Check discriminators placed directly on the `<xs:group ref="..."/>`.
            if props.discriminator_count > 0
                || props.get_property("discriminator").is_some()
                || props.get_property("dfdl:discriminator").is_some()
            {
                return true;
            }
            // Guard against cyclic group references using `"G:..."` keys.
            let key = alloc::format!("G:{:?}:{}", qname.namespace, qname.local_name);
            if !visited.insert(key) {
                return false;
            }
            if let Some((_, grp)) = schema
                .named_groups
                .iter()
                .find(|(q, _)| q.local_name == qname.local_name && q.namespace == qname.namespace)
            {
                seq_has_discriminator(grp, schema, visited)
            } else {
                false
            }
        }
    }
}

/// Collects all physical, delimited text simple elements reachable beneath
/// `term_id` whose scan is not already bounded by an inner delimiter.
///
/// An element is collected only when:
/// - Its IR type is `CompiledType::Simple`.
/// - `representation == Text` and `lengthKind == Delimited`.
/// - Neither `inputValueCalc` nor `outputValueCalc` is set (so it consumes
///   physical bitstream bytes).
/// - It does not define its own non-empty `dfdl:terminator`.
///
/// Recursion stops at any intermediate `GroupRef`, `Sequence`, or `Choice` that
/// supplies its own non-empty terminator (or `dfdl:separator` on nested
/// sequences), since that inner delimiter determines the scanning encoding.
///
/// # Edge Cases
///
/// - Virtual elements (`inputValueCalc` or `outputValueCalc`) are skipped
///   because they are computed rather than scanned from the input bitstream.
/// - Missing `NodeId` entries return cleanly without error so partial or
///   synthetic builder states never panic.
///
/// # Arguments
///
/// * `builder` - `SchemaBuilder` holding compiled IR terms and properties.
/// * `term_id` - `NodeId` of the term to inspect.
/// * `out` - Output accumulator of `(CompiledElement, ResolvedProperties)` pairs.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164)
fn collect_unterminated_delimited_leaf_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<(
        &'a dfdl_hir::ir::CompiledElement,
        &'a dfdl_hir::ir::ResolvedProperties,
    )>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    match &term.kind {
        TermKind::Element(e) => {
            // Only physical delimited text simple elements rely on enclosing
            // delimiters to find their end of content.
            if matches!(e.type_ir, dfdl_hir::ir::CompiledType::Simple(_)) {
                let p = &term.properties;
                if p.representation == dfdl_sir::types::Representation::Text
                    && p.length_kind == dfdl_sir::types::LengthKind::Delimited
                    && p.input_value_calc_prop.is_none()
                    && p.output_value_calc_prop.is_none()
                    && p.terminator_str().is_none_or(|t| t.is_empty())
                {
                    out.push((e, p));
                }
            }
        }
        TermKind::GroupRef(target_id) => {
            // Stop descending if the group reference itself defines a terminator.
            if term
                .properties
                .terminator_str()
                .is_none_or(|t| t.is_empty())
            {
                collect_unterminated_delimited_leaf_elems(builder, *target_id, out);
            }
        }
        TermKind::Sequence(seq) => {
            // Nested sequences with their own terminator or separator bound
            // their children locally rather than relying on outer delimiters.
            let has_own_term = term
                .properties
                .terminator_str()
                .is_some_and(|t| !t.is_empty());
            let has_own_sep = term
                .properties
                .separator_str()
                .is_some_and(|s| !s.is_empty());
            if !has_own_term && !has_own_sep {
                for &mid in &seq.members {
                    collect_unterminated_delimited_leaf_elems(builder, mid, out);
                }
            }
        }
        TermKind::Choice(ch) => {
            // Stop descending if the inner choice provides its own terminator.
            if term
                .properties
                .terminator_str()
                .is_none_or(|t| t.is_empty())
            {
                for &bid in &ch.branches {
                    collect_unterminated_delimited_leaf_elems(builder, bid, out);
                }
            }
        }
    }
}

/// Validates that any enclosing or adjacent delimiter capable of terminating an
/// unterminated delimited text leaf element uses a compatible character encoding.
///
/// Handles two regimes:
/// - **Separated sequence (`has_effective_separator == true`)**: If the
///   sequence's `separator` can terminate a leaf element (when
///   `separatorPosition == Postfix`, a subsequent physical sibling exists, or
///   the element is an array with `maxOccurs != Some(1)`), the leaf encoding
///   must match the sequence encoding.
/// - **Unseparated or single-physical-member sequence**: If the sequence itself
///   defines a non-empty `terminator`, its encoding must match; additionally,
///   for a direct `TermKind::Element` member followed by a physical delimited
///   text sibling (having `lengthKind="delimited"`, a terminator, or an
///   initiator), the two adjacent encodings must be compatible.
///
/// # Edge Cases
///
/// - When `has_effective_separator` is `true`, the final scalar member under
///   `Infix` or `Prefix` separator position is exempt from separator encoding
///   matching unless it is an array (`maxOccurs != Some(1)`), because no
///   separator follows its last occurrence.
/// - Virtual `inputValueCalc` siblings are skipped when searching for the next
///   physical sibling in both regimes.
///
/// # Arguments
///
/// * `builder` - `SchemaBuilder` providing compiled IR term lookup.
/// * `members` - Lowered `NodeId` slice of the sequence's members.
/// * `has_effective_separator` - `true` when a non-empty separator applies to
///   more than one physical member.
/// * `resolved_props` - Resolved properties of the enclosing `<xs:sequence>`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a terminating separator,
/// sequence terminator, or next sibling's delimiter has an incompatible encoding.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
fn validate_sequence_delimiter_encodings(
    builder: &SchemaBuilder,
    members: &[NodeId],
    has_effective_separator: bool,
    resolved_props: &dfdl_hir::ir::ResolvedProperties,
) -> DFDLResult<()> {
    // Reuse `leaf_buf` across sequence members to avoid per-member allocations.
    let seq_encoding = resolved_props.encoding;
    let mut leaf_buf = Vec::new();
    for (idx, &child_id) in members.iter().enumerate() {
        leaf_buf.clear();
        collect_unterminated_delimited_leaf_elems(builder, child_id, &mut leaf_buf);
        // Adjacent-sibling encoding comparison only applies when the current
        // sequence member is a direct `<xs:element>` rather than a sub-group.
        let direct_elem = matches!(
            builder.get_term(child_id).map(|t| &t.kind),
            Some(TermKind::Element(_))
        );
        for &(child_elem, child_props) in &leaf_buf {
            let child_encoding = child_props.encoding;
            if has_effective_separator {
                // Determine whether the sequence separator can actually appear
                // immediately after this member:
                // - always for `Postfix` separators (every item is followed by sep),
                // - when any later physical (non-`inputValueCalc`) member exists,
                // - or when this element is an array whose occurrences are separated.
                let has_next_physical = members
                    .get(idx.saturating_add(1)..)
                    .unwrap_or(&[])
                    .iter()
                    .any(|&mid| {
                        builder
                            .get_term_props(mid)
                            .map(|p| p.input_value_calc_prop.is_none())
                            .unwrap_or(true)
                    });
                let is_array = child_elem.max_occurs != Some(1);
                let separator_terminates_child = resolved_props.separator_position
                    == dfdl_sir::types::SeparatorPosition::Postfix
                    || has_next_physical
                    || is_array;
                // A terminating separator cannot be scanned reliably if its
                // character encoding differs from the element it terminates.
                if separator_terminates_child && !child_encoding.is_compatible_with(seq_encoding) {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                        "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                    ));
                }
            } else {
                // Without an active separator, check the sequence's own
                // terminator against every unterminated delimited leaf.
                if resolved_props
                    .terminator_str()
                    .is_some_and(|t| !t.is_empty())
                    && !child_encoding.is_compatible_with(seq_encoding)
                {
                    return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                        "Schema Definition Error: encoding of terminator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                    ));
                }
                // Check against the next physical sibling if it starts or ends
                // with a text delimiter that could terminate `child_elem`.
                if direct_elem {
                    // Locate the first subsequent non-`inputValueCalc` member.
                    if let Some(next_id) = members.get(idx.saturating_add(1)..).and_then(|rest| {
                        rest.iter().copied().find(|&mid| {
                            builder
                                .get_term_props(mid)
                                .map(|p| p.input_value_calc_prop.is_none())
                                .unwrap_or(true)
                        })
                    }) {
                        if let Some(next_props) = builder.get_term_props(next_id) {
                            // Only delimited text siblings (or siblings with
                            // explicit text initiator/terminator) act as a
                            // scanning delimiter for the preceding element.
                            let next_is_delimited_text = next_props.representation
                                == dfdl_sir::types::Representation::Text
                                && (next_props.length_kind
                                    == dfdl_sir::types::LengthKind::Delimited
                                    || next_props.terminator_str().is_some_and(|t| !t.is_empty())
                                    || next_props.initiator_str().is_some_and(|i| !i.is_empty()));
                            let next_enc = next_props.encoding;
                            if next_is_delimited_text
                                && !child_encoding.is_compatible_with(next_enc)
                            {
                                return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
                                    "Schema Definition Error: encoding of separator does not match element encoding: terminating delimiter does not have the same encoding as the content preceding it",
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Formats a compiled IR term's `QName` for diagnostic messages.
///
/// Prefers `prefix:local`, then searches `term.properties.in_scope_namespaces`
/// for a non-empty prefix bound to `namespace` (skipping default `""` prefix
/// bindings so prefixed diagnostics remain unambiguous), falling back to Clark
/// notation `{uri}local` or bare `local` when no namespace is present.
///
/// # Arguments
///
/// * `term` - Compiled IR term whose `name` and in-scope namespaces are used.
///
/// # Returns
///
/// Formatted display string for `term.name` suitable for warning messages.
fn format_term_qname(term: &dfdl_hir::ir::CompiledTerm) -> String {
    // Use the explicit QName prefix if already preserved on the term.
    if let Some(ref pfx) = term.name.prefix {
        return alloc::format!("{}:{}", pfx, term.name.local_name);
    }
    // Otherwise recover a non-empty prefix bound to the target namespace, or
    // emit `{uri}local` Clark notation if none is bound.
    if let Some(ref ns) = term.name.namespace {
        if let Some((pfx, _)) = term
            .properties
            .in_scope_namespaces
            .iter()
            .find(|(p, uri)| !p.is_empty() && uri == ns.as_str())
        {
            return alloc::format!("{}:{}", pfx, term.name.local_name);
        }
        return alloc::format!("{{{}}}{}", ns.as_str(), term.name.local_name);
    }
    // Unnamespaced element: return local name directly.
    term.name.local_name.clone()
}

/// Collects all visible (non-hidden) element terms reachable under `term_id`
/// for sequence-level duplicate-name diagnostics.
///
/// Skips terms with `is_hidden == true`, flattens `GroupRef` and `Sequence`
/// containers, and deduplicates `(local_name, namespace)` pairs within each
/// `Choice` so two branches declaring the same element name in a choice are
/// not falsely reported as duplicate sequence siblings.
///
/// # Edge Cases
///
/// - Choice deduplication is scoped per `Choice` node rather than globally
///   across the enclosing sequence, so an element appearing in both a choice
///   and a sibling outside that choice is still flagged as a sequence duplicate.
///
/// # Arguments
///
/// * `builder` - `SchemaBuilder` holding compiled IR terms.
/// * `term_id` - `NodeId` of the term to traverse.
/// * `out` - Output list of visible `CompiledTerm` references.
fn collect_seq_member_elems<'a>(
    builder: &'a SchemaBuilder,
    term_id: NodeId,
    out: &mut Vec<&'a dfdl_hir::ir::CompiledTerm>,
) {
    let Some(term) = builder.get_term(term_id) else {
        return;
    };
    // Hidden terms do not appear in the DFDL infoset.
    if term.properties.is_hidden {
        return;
    }
    match &term.kind {
        TermKind::Element(_) => out.push(term),
        TermKind::GroupRef(target_id) => collect_seq_member_elems(builder, *target_id, out),
        TermKind::Sequence(s) => {
            for &m in &s.members {
                collect_seq_member_elems(builder, m, out);
            }
        }
        TermKind::Choice(c) => {
            // Collect per-choice elements and deduplicate by `(local, ns)`
            // since mutually exclusive choice branches may reuse a name.
            let mut choice_elems: Vec<&'a dfdl_hir::ir::CompiledTerm> = Vec::new();
            for &b in &c.branches {
                collect_seq_member_elems(builder, b, &mut choice_elems);
            }
            let mut seen_in_choice: Vec<(&str, Option<&str>)> = Vec::new();
            for ce in choice_elems {
                let key = (ce.name.local_name.as_str(), ce.name.namespace.as_deref());
                if !seen_in_choice.contains(&key) {
                    seen_in_choice.push(key);
                    out.push(ce);
                }
            }
        }
    }
}

/// Emits non-fatal `Schema Definition Warning` diagnostics for lowered
/// sequence members into `builder`.
///
/// Checks two conditions across the sequence's compiled `members`:
/// 1. **Duplicate element names**: Groups visible elements (flattened across
///    nested groups/choices via `collect_seq_member_elems`) by `local_name`,
///    warning either about namespace collisions across different namespaces
///    (relevant for namespace-unaware infosets such as JSON) or multiple
///    same-name members in the same namespace.
/// 2. **Adjacent bit-alignment mismatch**: For each adjacent pair of non-hidden
///    direct members, if the predecessor (or the trailing member of a fixed
///    complex element's inner sequence) is optional/variable-occurrence
///    (`min_occurs == 0 || max_occurs != Some(min_occurs)`), the successor is
///    an element, at least one uses `AlignmentUnits::Bits`, and their effective
///    bit alignments differ, emits an alignment mismatch warning.
///
/// # Edge Cases
///
/// - When `prev_raw` is a fixed-occurrence complex element whose inner body
///   is a `CompiledSequence`, its trailing member is inspected so an optional
///   or variable-length tail inside the complex type still triggers the
///   alignment mismatch warning against the following sibling element.
/// - Byte alignments are normalized to bits via `saturating_mul(8)` before
///   comparison, avoiding overflow on large alignment values.
/// - Hidden terms (`is_hidden == true`) are excluded from both adjacent-pair
///   checks.
///
/// # Arguments
///
/// * `builder` - Target `SchemaBuilder` used to look up terms and record
///   emitted warnings.
/// * `members` - Lowered `NodeId` slice of the sequence's direct children.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
/// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181)
fn collect_sequence_member_warnings(builder: &mut SchemaBuilder, members: &[NodeId]) {
    let mut seq_warnings: Vec<String> = Vec::new();
    let mut visible_elems: Vec<&dfdl_hir::ir::CompiledTerm> = Vec::new();
    // Flatten visible elements across all sequence members before checking names.
    for &mid in members {
        collect_seq_member_elems(builder, mid, &mut visible_elems);
    }
    // Check 1: detect duplicate local names across visible sequence elements.
    let mut reported_names: Vec<&str> = Vec::new();
    for (idx, t) in visible_elems.iter().enumerate() {
        let local = t.name.local_name.as_str();
        // Skip local names already diagnosed earlier in the pass.
        if reported_names.contains(&local) {
            continue;
        }
        // Gather `t` plus every subsequent visible element with the same local name.
        let matches: Vec<&dfdl_hir::ir::CompiledTerm> = visible_elems
            .iter()
            .skip(idx)
            .copied()
            .filter(|cand| cand.name.local_name == local)
            .collect();
        if matches.len() > 1 {
            reported_names.push(local);
            // Collect distinct namespaces in order of first appearance.
            let mut distinct_ns: Vec<Option<&str>> = Vec::new();
            for m in &matches {
                let ns = m.name.namespace.as_deref();
                if !distinct_ns.contains(&ns) {
                    distinct_ns.push(ns);
                }
            }
            // Differentiate cross-namespace collisions (ambiguous in JSON /
            // namespace-unaware infosets) from same-namespace duplicates.
            if distinct_ns.len() > 1 {
                // Render unnamespaced members with empty Clark prefix `{}` for clarity.
                let ns_str = distinct_ns
                    .iter()
                    .map(|ns| ns.unwrap_or("{}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let qnames_str = matches
                    .iter()
                    .map(|m| {
                        if m.name.namespace.is_none() {
                            alloc::format!("{{}}{}", m.name.local_name)
                        } else {
                            format_term_qname(m)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: Two or more members of the sequence have the same name '{}' in different namespaces ({}) which may fail with infoset representations that do not support namespaces: {}",
                    local, ns_str, qnames_str
                ));
            } else {
                // All duplicate members share a single namespace (or none).
                let qnames_str = matches
                    .iter()
                    .map(|m| format_term_qname(m))
                    .collect::<Vec<_>>()
                    .join(", ");
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: Two or more members of the sequence have the same name: {}",
                    qnames_str
                ));
            }
        }
    }

    // Check 2: detect bit-alignment mismatches after optional/variable-length
    // elements, normalizing bytes -> bits (`alignment * 8`).
    let align_bits = |t: &dfdl_hir::ir::CompiledTerm| -> u64 {
        match t.properties.alignment_units {
            dfdl_sir::types::AlignmentUnits::Bits => t.properties.alignment as u64,
            dfdl_sir::types::AlignmentUnits::Bytes => {
                (t.properties.alignment as u64).saturating_mul(8)
            }
        }
    };
    // An element has variable presence/count if it can be omitted (`min == 0`)
    // or repeated a variable number of times (`max != Some(min)`).
    let is_opt_or_var = |el: &dfdl_hir::ir::CompiledElement| -> bool {
        el.min_occurs == 0 || el.max_occurs != Some(el.min_occurs)
    };
    for pair in members.windows(2) {
        let Some(prev_raw) = pair.first().and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        let Some(next_raw) = pair.get(1).and_then(|&id| builder.get_term(id)) else {
            continue;
        };
        // Ignore hidden terms since hidden groups are excluded from this check.
        if prev_raw.properties.is_hidden || next_raw.properties.is_hidden {
            continue;
        }
        // Inspect either `prev_raw` directly (if optional/variable) or the last
        // member of a fixed-count complex element's sequence, because an
        // optional trailing child leaves the bit cursor at a variable alignment.
        let prev_opt_term = match &prev_raw.kind {
            TermKind::Element(el) if is_opt_or_var(el) => Some(prev_raw),
            TermKind::Element(el) => {
                if let dfdl_hir::ir::CompiledType::Complex(cid) = el.type_ir {
                    builder.get_term(cid).and_then(|ct| {
                        if let TermKind::Sequence(ref inner_seq) = ct.kind {
                            inner_seq
                                .members
                                .last()
                                .and_then(|&lid| builder.get_term(lid))
                                .filter(|lt| {
                                    matches!(&lt.kind, TermKind::Element(le) if is_opt_or_var(le))
                                })
                        } else {
                            None
                        }
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        // Only warn when `next_raw` is an element, at least one side uses bit
        // alignment units, and the effective bit alignments differ.
        if let Some(prev_el_term) = prev_opt_term {
            if matches!(next_raw.kind, TermKind::Element(_))
                && (prev_el_term.properties.alignment_units
                    == dfdl_sir::types::AlignmentUnits::Bits
                    || next_raw.properties.alignment_units == dfdl_sir::types::AlignmentUnits::Bits)
                && align_bits(prev_el_term) != align_bits(next_raw)
            {
                seq_warnings.push(alloc::format!(
                    "Schema Definition Warning: {} is an optional element or a variable-occurrence array and its alignment ({}) is not the same as {}'s alignment ({})",
                    format_term_qname(prev_el_term),
                    prev_el_term.properties.alignment,
                    format_term_qname(next_raw),
                    next_raw.properties.alignment
                ));
            }
        }
    }
    // Commit all collected warnings to `builder`.
    for w in seq_warnings {
        builder.add_warning(w);
    }
}
