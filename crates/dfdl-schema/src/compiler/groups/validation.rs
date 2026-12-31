//! Static validation helpers for choice branches and hidden groups.
//!
//! Pure AST checks enforcing DFDL 1.0 §14.5 (hidden group cycle detection,
//! output-value reachability, and prohibited hidden-group constructs) and §15
//! (choice branch particle rules).

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use crate::xsd_ast::{XsdSchema, XsdTerm, XsdType};

/// Validates DFDL and XML Schema structural constraints across the direct branches of an
/// `<xs:choice>` model group.
///
/// Checks four invariants across `options`:
/// 1. The choice must contain at least one branch (`DFDL 1.0 §15`).
/// 2. No branch (element, sequence, choice, or group reference) may specify
///    `dfdl:inputValueCalc` (`DFDL 1.0 §15.1`).
/// 3. Direct element branches must be non-optional (`min_occurs != 0`) and cannot combine a
///    `default_value` with an array occurrence (`max_occurs != Some(1)`).
/// 4. Direct element branches must have distinct `(namespace, local_name)` pairs per
///    XML Schema Unique Particle Attribution (UPA).
///
/// # Arguments
///
/// - `options`: Slice of direct candidate `XsdTerm` branches belonging to a choice.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on empty choices, `dfdl:inputValueCalc` on any
/// branch, optional or defaultable-array element branches, or duplicate element branch names.
///
/// # Edge Cases
///
/// - Non-element branches (`Sequence`, `Choice`, `GroupRef`) undergo the `inputValueCalc`
///   check here; their internal element UPA/occurrence rules are validated recursively on
///   their own model-group nodes.
/// - UPA uniqueness keys on `(namespace_uri, local_name)` so elements with the same local
///   name in distinct target namespaces do not falsely collide.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
pub(crate) fn validate_choice_branches(options: &[XsdTerm]) -> DFDLResult<()> {
    // Per DFDL §15, an `<xs:choice>` with zero branches is a schema definition error.
    if options.is_empty() {
        return Err(DFDLError::sde_static(dfdl_core::SdeKind::General,
            "Schema Definition Error: A choice element must contain one or more branches (DFDL Section 15)",
        ));
    }
    // Track `(namespace, local_name)` pairs of direct element branches in a `BTreeSet`
    // (`alloc`-compatible ordered set) to enforce Unique Particle Attribution (UPA).
    let mut names = alloc::collections::BTreeSet::new();
    for opt in options {
        // Inspect each branch's property store and a readable label for diagnostics.
        let (opt_props, opt_name) = match opt {
            XsdTerm::Element(elem) => (&elem.properties, elem.name.local_name.as_str()),
            XsdTerm::Sequence(seq) => (&seq.properties, "sequence"),
            XsdTerm::Choice(ch) => (&ch.properties, "choice"),
            XsdTerm::GroupRef(_, props) => (props, "groupRef"),
        };
        // Per DFDL §15.1, `dfdl:inputValueCalc` is disallowed on all direct choice branches
        // (elements, sequences, nested choices, and group references).
        if opt_props.get_property("inputValueCalc").is_some() {
            return Err(DFDLError::sde(dfdl_core::SdeKind::IncompatiblePropertyForType,
                &alloc::format!(
                    "Schema Definition Error: Branch of choice '{}' cannot have the dfdl:inputValueCalc property (DFDL §15.1)",
                    opt_name
                ),
            ));
        }
        // Occurrence, defaultability, and UPA checks apply specifically to direct element
        // branches (`XsdTerm::Element`).
        if let XsdTerm::Element(elem) = opt {
            // Direct choice branch elements cannot be optional (`minOccurs="0"`).
            if elem.min_occurs == 0 {
                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: Branch of choice '{}' must be non-optional (minOccurs must not be 0)",
                        elem.name.local_name
                    ),
                ));
            }
            // Arrays (`maxOccurs != Some(1)`, covering both finite `> 1` and `None` /
            // `"unbounded"`) inside a choice cannot rely on a default value (DFDL §15.1.4).
            if elem.default_value.is_some() && elem.max_occurs != Some(1) {
                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: (subset) Default value on array choice branch '{}' is not implemented (DFDL §15.1.4: An array element cannot be defaultable for a choice)",
                        elem.name.local_name
                    ),
                ));
            }
            // Enforce Unique Particle Attribution across sibling element branches keyed by
            // `(namespace_uri, local_name)`.
            if !names.insert((
                elem.name.namespace.as_deref(),
                elem.name.local_name.as_str(),
            )) {
                return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                    &alloc::format!(
                        "Schema Definition Error: Unique Particle Attribution violation: element '{}' appears more than once as branch of choice",
                        elem.name.local_name
                    ),
                ));
            }
        }
    }
    // All direct choice branches satisfied occurrence, IVC, and UPA invariants.
    Ok(())
}

/// Determines whether an `XsdTerm` can produce unparsed output without receiving any
/// corresponding infoset item, up to recursion depth `16`.
///
/// Used when validating hidden groups and hidden choices (`dfdl:hiddenGroupRef`): because
/// hidden groups are absent from the infoset during unparsing, every required element in a
/// sequence (or at least one branch in a choice) must be capable of generating output via
/// `minOccurs == 0`, `dfdl:outputValueCalc`, a `default` value, `nillable="true"`, or
/// recursively satisfiable complex content.
///
/// # Arguments
///
/// - `term`: Model-group term (`Element`, `Sequence`, `Choice`, or `GroupRef`) to inspect.
/// - `schema`: Compiled `XsdSchema` used to resolve named complex types and named groups
///   by local name.
/// - `depth`: Current 0-based recursion depth; calls with `depth >= 16` return `false`
///   conservatively to guarantee termination on cyclic schemas.
///
/// # Returns
///
/// `true` if `term` can be unparsed without infoset input, `false` otherwise or when the
/// recursion bound is reached.
///
/// # Recursion Bound
///
/// Caps traversal at `depth >= 16` (0-based), returning `false` conservatively if exceeded
/// so unresolved or cyclic complex-type graphs cannot overflow the call stack.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
pub(crate) fn can_term_produce_output_without_infoset(
    term: &XsdTerm,
    schema: &XsdSchema,
    depth: usize,
) -> bool {
    // Bound recursion depth to avoid infinite traversal on cyclic type/group references.
    if depth >= 16 {
        return false;
    }
    match term {
        XsdTerm::Element(elem) => {
            // Optional elements (`minOccurs="0"`) can produce zero occurrences without
            // requiring an infoset item.
            if elem.min_occurs == 0 {
                return true;
            }
            // Elements with `outputValueCalc`, a schema `default`, or `nillable="true"`
            // have an unambiguous unparse representation absent an infoset value.
            if elem.properties.get_property("outputValueCalc").is_some()
                || elem.default_value.is_some()
                || elem.is_nillable
            {
                return true;
            }
            // Complex elements without element-level OVC/default/nillable succeed if their
            // content model can produce output without infoset data.
            match &elem.elem_type {
                // Inline sequence: every member term must be output-capable.
                XsdType::InlineSequence(seq) => seq.members.iter().all(|m| {
                    can_term_produce_output_without_infoset(
                        m,
                        schema,
                        depth.saturating_add(1),
                    )
                }),
                // Inline choice: at least one candidate branch must be output-capable.
                XsdType::InlineChoice(choice) => choice.options.iter().any(|o| {
                    can_term_produce_output_without_infoset(
                        o,
                        schema,
                        depth.saturating_add(1),
                    )
                }),
                XsdType::Complex(qname) => {
                    // Look up the referenced named complex type by local name and apply the
                    // same sequence/choice rules to its body; unknown or non-group types
                    // conservatively return `false`.
                    if let Some((_, ct)) =
                        schema.find_named_complex_type_by_local(&qname.local_name)
                    {
                        match ct {
                            XsdType::InlineSequence(seq) => seq.members.iter().all(|m| {
                                can_term_produce_output_without_infoset(
                                    m,
                                    schema,
                                    depth.saturating_add(1),
                                )
                            }),
                            XsdType::InlineChoice(choice) => choice.options.iter().any(|o| {
                                can_term_produce_output_without_infoset(
                                    o,
                                    schema,
                                    depth.saturating_add(1),
                                )
                            }),
                            _ => false,
                        }
                    } else {
                        false
                    }
                }
                // Simple or empty complex elements without OVC/default/nillable/minOccurs=0
                // require an infoset value.
                XsdType::Simple(_) | XsdType::EmptyComplex => false,
            }
        }
        // A sequence succeeds only if every member term can produce output without infoset.
        XsdTerm::Sequence(seq) => seq.members.iter().all(|m| {
            can_term_produce_output_without_infoset(m, schema, depth.saturating_add(1))
        }),
        // A choice succeeds if at least one candidate branch can produce output without infoset.
        XsdTerm::Choice(choice) => choice.options.iter().any(|o| {
            can_term_produce_output_without_infoset(o, schema, depth.saturating_add(1))
        }),
        // A group reference delegates to all members of its resolved named group; unresolved
        // group names conservatively return `false`.
        XsdTerm::GroupRef(g_qname, _) => {
            if let Some((_, g_seq)) = schema.find_named_group_by_local(&g_qname.local_name) {
                g_seq.members.iter().all(|m| {
                    can_term_produce_output_without_infoset(
                        m,
                        schema,
                        depth.saturating_add(1),
                    )
                })
            } else {
                false
            }
        }
    }
}

/// Detects circular `dfdl:hiddenGroupRef` group dependencies before element defaultability
/// and `dfdl:outputValueCalc` checks run.
///
/// Performs a depth-first search over `members`, traversing inline sequences/choices,
/// named complex types, and group references. Cycle detection activates upon encountering a
/// `GroupRef` marked with `is_hidden_group` (or while already inside a hidden group's
/// expansion where `visiting` is non-empty). Active group `(namespace, local_name)` keys
/// are pushed onto `visiting` during recursion and popped on unwind.
///
/// # Arguments
///
/// - `members`: Slice of `XsdTerm` items to inspect at the current AST level.
/// - `schema`: Compiled `XsdSchema` used to resolve named complex types and named groups.
/// - `visiting`: Active DFS stack of `(Option<String>, String)` (`(namespace, local_name)`)
///   pairs representing currently open hidden-group references.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if a hidden group transitively references
/// itself or another group already on the `visiting` stack.
///
/// # Cycle vs. Diamond Semantics
///
/// Because `visiting` tracks only the active ancestor path (pushing before recursion and
/// popping on unwind), shared non-cyclic groups referenced from two sibling branches (a
/// diamond DAG) are permitted, while back-edges to an active ancestor fail immediately.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
pub(crate) fn check_hidden_group_cycles(
    members: &[XsdTerm],
    schema: &XsdSchema,
    visiting: &mut Vec<(Option<String>, String)>,
) -> DFDLResult<()> {
    for member in members {
        match member {
            XsdTerm::Element(elem) => match &elem.elem_type {
                // Traverse inline sequence/choice complex content for nested hidden groups.
                XsdType::InlineSequence(seq) => {
                    check_hidden_group_cycles(&seq.members, schema, visiting)?;
                }
                XsdType::InlineChoice(choice) => {
                    check_hidden_group_cycles(&choice.options, schema, visiting)?;
                }
                XsdType::Complex(qname) => {
                    // Resolve complex-type namespace via explicit URI or innermost prefix
                    // binding stored on the owning element before querying `schema`.
                    let ct_ns = qname.namespace.as_deref().or_else(|| {
                        qname.prefix.as_deref().and_then(|pfx| {
                            elem.properties
                                .in_scope_namespaces()
                                .iter()
                                .rfind(|(p, _)| p == pfx)
                                .map(|(_, uri)| uri.as_str())
                        })
                    });
                    // Walk the named complex type's model group if present in `schema`.
                    if let Some((_, ct)) =
                        schema.find_named_complex_type(ct_ns, &qname.local_name)
                    {
                        match ct {
                            XsdType::InlineSequence(seq) => {
                                check_hidden_group_cycles(
                                    &seq.members,
                                    schema,
                                    visiting,
                                )?;
                            }
                            XsdType::InlineChoice(choice) => {
                                check_hidden_group_cycles(
                                    &choice.options,
                                    schema,
                                    visiting,
                                )?;
                            }
                            _ => {}
                        }
                    }
                }
                // Simple and empty complex types contain no nested model groups.
                XsdType::Simple(_) | XsdType::EmptyComplex => {}
            },
            // Recurse through nested sequence and choice containers.
            XsdTerm::Sequence(seq) => {
                check_hidden_group_cycles(&seq.members, schema, visiting)?;
            }
            XsdTerm::Choice(choice) => {
                check_hidden_group_cycles(&choice.options, schema, visiting)?;
            }
            XsdTerm::GroupRef(g_qname, props) => {
                // Only track cycles once entering a hidden group (`is_hidden_group` present)
                // or when already descending inside one (`!visiting.is_empty()`).
                if props.get_property("is_hidden_group").is_some() || !visiting.is_empty() {
                    let g_key = (
                        g_qname
                            .namespace
                            .as_ref()
                            .map(|ns| String::from(ns.as_str())),
                        g_qname.local_name.clone(),
                    );
                    // Re-encountering an active ancestor group indicates a hidden-group cycle.
                    if visiting.iter().any(|g| g == &g_key) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Hidden group circular reference detected on group '{}'",
                            g_qname.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::CircularReference,
                            &msg,
                        ));
                    }
                    // Match target group by exact `(namespace, local_name)` so distinct
                    // namespaces with identical local names do not collide, then recurse.
                    if let Some((_, g_seq)) = schema.named_groups.iter().find(|(n, _)| {
                        n.local_name == g_qname.local_name && n.namespace == g_qname.namespace
                    }) {
                        visiting.push(g_key);
                        check_hidden_group_cycles(&g_seq.members, schema, visiting)?;
                        // Pop on unwind so sibling references to the same group succeed.
                        let _ = visiting.pop();
                    }
                }
            }
        }
    }
    // No circular hidden-group references detected along any reachable path.
    Ok(())
}

/// Validates that every element inside a hidden group (`dfdl:hiddenGroupRef`) can produce
/// output when unparsed without infoset data, bounded by recursion depth `16`.
///
/// Because elements inside a hidden group are omitted from the infoset during parsing and
/// unparsing, DFDL §14.5 requires that:
/// - Required (`min_occurs > 0`) simple or empty-complex elements define
///   `dfdl:outputValueCalc` or be defaultable (`default` value or `nillable="true"`), either
///   directly or on the referenced global element declaration.
/// - Choices (inline, inside named complex types, or direct `XsdTerm::Choice`) have at least
///   one branch capable of producing output without infoset input (checked via
///   `can_term_produce_output_without_infoset`).
/// - Nested sequences and `GroupRef`s satisfy the same rule recursively.
///
/// # Arguments
///
/// - `members`: Slice of `XsdTerm` nodes inside the hidden group (or nested container).
/// - `schema`: Compiled `XsdSchema` used to resolve named complex types, named groups, and
///   top-level element declarations.
/// - `in_choice`: `true` when validating inside a choice context (controls diagnostic wording
///   between `"hidden choice"` and `"hidden group"`).
/// - `depth`: Current 0-based recursion depth; returns `Ok(())` once `depth >= 16`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if any required hidden element lacks both
/// `dfdl:outputValueCalc` and defaultability, or if a hidden choice has no output-capable
/// branch.
///
/// # Edge Cases
///
/// - For `<xs:element ref="..."/>`, local element AST nodes may omit `outputValueCalc`,
///   `default`, or `nillable` declared on the global element; `schema.top_level_elements`
///   is consulted by `local_name` as a fallback.
/// - Recursion terminates with `Ok(())` once `depth >= 16` to guard against deeply nested or
///   recursive complex types.
/// - Choice error messages use the first branch's element name when available, falling back
///   to the enclosing element name for inline/complex-type choices or `"choice"` for direct
///   `XsdTerm::Choice` nodes.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
pub(crate) fn validate_hidden_group_elements(
    members: &[XsdTerm],
    schema: &XsdSchema,
    in_choice: bool,
    depth: usize,
) -> DFDLResult<()> {
    // Stop recursion at depth 16 to guarantee termination on deeply nested/cyclic models.
    if depth >= 16 {
        return Ok(());
    }
    for member in members {
        match member {
            XsdTerm::Element(elem) => {
                match &elem.elem_type {
                    // Recurse into inline sequence complex content.
                    XsdType::InlineSequence(seq) => {
                        validate_hidden_group_elements(
                            &seq.members,
                            schema,
                            in_choice,
                            depth.saturating_add(1),
                        )?;
                    }
                    // For an inline choice inside a hidden element, at least one branch must
                    // be unparseable without infoset items.
                    XsdType::InlineChoice(choice) => {
                        let can_produce = choice.options.iter().any(|opt| {
                            can_term_produce_output_without_infoset(
                                opt,
                                schema,
                                depth.saturating_add(1),
                            )
                        });
                        if !can_produce {
                            // Use the first branch element's name (or host element name) for
                            // clear diagnostics.
                            let first_name = choice
                                .options
                                .first()
                                .map(|t| match t {
                                    XsdTerm::Element(e) => e.name.local_name.clone(),
                                    _ => elem.name.local_name.clone(),
                                })
                                .unwrap_or_else(|| elem.name.local_name.clone());
                            let msg = alloc::format!(
                                "Schema Definition Error: Element '{}' in hidden choice must be defaultable or define dfdl:outputValueCalc (cannot be optional without dfdl:outputValueCalc)",
                                first_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                    // Resolve named complex types by local name and validate their model group.
                    XsdType::Complex(qname) => {
                        // Unresolved named complex types (e.g., forward/built-in simple-like
                        // placeholders) are skipped here and diagnosed during type resolution.
                        if let Some((_, ct)) =
                            schema.find_named_complex_type_by_local(&qname.local_name)
                        {
                            match ct {
                                // Recurse into sequence-based named complex types with incremented depth.
                                XsdType::InlineSequence(seq) => {
                                    validate_hidden_group_elements(
                                        &seq.members,
                                        schema,
                                        in_choice,
                                        depth.saturating_add(1),
                                    )?;
                                }
                                // For a choice inside a named complex type, verify at least one
                                // branch can produce output without infoset data.
                                XsdType::InlineChoice(choice) => {
                                    let can_produce = choice.options.iter().any(|opt| {
                                        can_term_produce_output_without_infoset(
                                            opt,
                                            schema,
                                            depth.saturating_add(1),
                                        )
                                    });
                                    if !can_produce {
                                        // Fall back to the enclosing element name if the first
                                        // choice option is an anonymous model group.
                                        let first_name = choice
                                            .options
                                            .first()
                                            .map(|t| match t {
                                                XsdTerm::Element(e) => {
                                                    e.name.local_name.clone()
                                                }
                                                _ => elem.name.local_name.clone(),
                                            })
                                            .unwrap_or_else(|| elem.name.local_name.clone());
                                        let msg = alloc::format!(
                                            "Schema Definition Error: Element '{}' in hidden choice must be defaultable or define dfdl:outputValueCalc (cannot be optional without dfdl:outputValueCalc)",
                                            first_name
                                        );
                                        return Err(DFDLError::sde(
                                            dfdl_core::SdeKind::InvalidPropertyValue,
                                            &msg,
                                        ));
                                    }
                                }
                                // Non-group named complex types (e.g., empty or simple-content)
                                // have no child model-group terms to recurse into.
                                _ => {}
                            }
                        }
                    }
                    // Leaf simple or empty complex elements: check local or referenced global
                    // element declaration for `outputValueCalc`, `default`, or `nillable`.
                    XsdType::Simple(_) | XsdType::EmptyComplex => {
                        // Fall back to top-level element properties for `<xs:element ref="..."/>`,
                        // where OVC/default/nillable may live on the global declaration rather
                        // than on the local reference site.
                        let global_elem = schema
                            .top_level_elements
                            .iter()
                            .find(|e| e.name.local_name == elem.name.local_name);
                        let has_ovc = elem.properties.get_property("outputValueCalc").is_some()
                            || global_elem.is_some_and(|ge| {
                                ge.properties.get_property("outputValueCalc").is_some()
                            });
                        let is_defaultable = elem.default_value.is_some()
                            || elem.is_nillable
                            || global_elem
                                .is_some_and(|ge| ge.default_value.is_some() || ge.is_nillable);
                        // Optional elements (`min_occurs == 0`) are permitted even without OVC
                        // or defaults; required elements (`min_occurs > 0`) must have one.
                        if elem.min_occurs > 0 && !has_ovc && !is_defaultable {
                            // Select diagnostic phrasing matching whether validation originated
                            // in a hidden choice or a hidden sequence/group.
                            let group_kind = if in_choice {
                                "hidden choice"
                            } else {
                                "hidden group"
                            };
                            let msg = alloc::format!(
                                "Schema Definition Error: Element(s) of hidden group must define dfdl:outputValueCalc, be defaultable, or be optional (Element '{}' in {} must be defaultable or define dfdl:outputValueCalc)",
                                elem.name.local_name, group_kind
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                }
            }
            // Recurse into nested sequences while preserving `in_choice`.
            XsdTerm::Sequence(seq) => {
                validate_hidden_group_elements(
                    &seq.members,
                    schema,
                    in_choice,
                    depth.saturating_add(1),
                )?;
            }
            // Direct choice within a hidden group requires at least one output-capable option.
            XsdTerm::Choice(choice) => {
                let can_produce = choice.options.iter().any(|opt| {
                    can_term_produce_output_without_infoset(
                        opt,
                        schema,
                        depth.saturating_add(1),
                    )
                });
                if !can_produce {
                    // Without an enclosing host element, fall back to `"choice"` when the
                    // first option is a non-element term or the choice is empty.
                    let first_name = choice
                        .options
                        .first()
                        .map(|t| match t {
                            XsdTerm::Element(e) => e.name.local_name.clone(),
                            _ => String::from("choice"),
                        })
                        .unwrap_or_else(|| String::from("choice"));
                    let msg = alloc::format!(
                        "Schema Definition Error: Element '{}' in hidden choice must be defaultable or define dfdl:outputValueCalc (cannot be optional without dfdl:outputValueCalc)",
                        first_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
            // Follow transitive group references inside the hidden group; unresolved names
            // are skipped here and caught by normal group-reference validation.
            XsdTerm::GroupRef(g_qname, _) => {
                if let Some((_, g_seq)) = schema.find_named_group_by_local(&g_qname.local_name)
                {
                    validate_hidden_group_elements(
                        &g_seq.members,
                        schema,
                        in_choice,
                        depth.saturating_add(1),
                    )?;
                }
            }
        }
    }
    // All reachable hidden-group elements satisfy DFDL §14.5 unparseability requirements.
    Ok(())
}
