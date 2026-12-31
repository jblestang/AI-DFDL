//! Sequence group lowering and ordered/unordered/floating member validations.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::types::QName;
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{CompiledSequence, TermKind};
use dfdl_hir::properties::{PropertyScope, PropertyStore};
use dfdl_hir::types::NodeId;

use crate::compiler::lower::LowerRecursionState;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdSchema, XsdSequence, XsdTerm};

use super::{apply_structural_parent_props, framing, GroupLowerCtx, MemberResolveScope};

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
///   `compiler.disallow_delimiter_encoding_check` is enabled.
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
    compiler: &SchemaCompiler<'_>,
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
    super::choice::validate_cos_element_consistent(schema, &seq.members)?;

    // Resolve format properties in DFDL precedence order:
    // local -> ref -> enclosing document format -> schema global format.
    let mut effective_props = seq.properties.clone();
    // Validate DFDL `%...;` character entity syntax before resolving refs.
    seq.properties.validate_property_entities()?;
    // Expand `dfdl:ref` chains on both the sequence and the schema global
    // format prior to document/global fallback extension.
    crate::compiler::annotations::resolve_ref_formats(
        &mut effective_props,
        &schema.defined_formats,
    )?;
    let mut resolved_global_format = schema.global_format.clone();
    crate::compiler::annotations::resolve_ref_formats(
        &mut resolved_global_format,
        &schema.defined_formats,
    )?;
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
            crate::compiler::annotations::resolve_ref_formats(
                &mut resolved_doc_fmt,
                &schema.defined_formats,
            )?;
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
    crate::compiler::annotations::validate_term_assertions(&effective_props)?;

    // Validate Daffodil layer transform properties (`dfdlx:layerTransform` /
    // legacy `dfdlx:layer`): layers must be non-empty, supported, and never
    // combined with `dfdl:separator` on the same sequence.
    if let Some(layer) =
        effective_props.get_property_or_alternative(PropertyKey::LayerTransform, PropertyKey::Layer)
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
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: A sequence with a layer cannot specify dfdl:separator",
            ));
        }
        // Fail at compile time if the named layer plugin is not registered.
        if !compiler.is_known_layer(clean_layer) {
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
        &compiler.resource_limits(),
    )?;
    // Reject deprecated draft property `dfdl:separatorPolicy` before strict missing-property
    // checks so users see the actionable migration diagnostic instead of a missing
    // `separatorSuppressionPolicy` error.
    if effective_props.get_property("separatorPolicy").is_some()
        && compiler.missing_property_policy == crate::compiler::MissingPropertyPolicy::StrictDfdl10
    {
        return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
            "Schema Definition Error: Deprecated property 'separatorPolicy' is not allowed under StrictDfdl10; use 'separatorSuppressionPolicy'.",
        ));
    }

    // Enforce GFD.240 §10 required sequence properties under `StrictDfdl10`, skipping
    // `hiddenGroupRef` sequences which delegate framing to the referenced group (`AUD-M03`).
    if seq.properties.get_property("hiddenGroupRef").is_none() {
        crate::compiler::lower::element::validation::required_props::validate_strict_required_sequence_properties(
        compiler.missing_property_policy,
        &resolved_props)?;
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
    compiler.collect_appinfo_warnings(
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
            && resolved_props.discriminator_test_kind == dfdl_hir::types::TestKind::Expression)
            || seq
                .properties
                .asserts()
                .iter()
                .any(|a| a.test_kind == dfdl_hir::types::TestKind::Expression))
    {
        seq_warnings.push(String::from(
            "Schema Definition Warning: Wrap the discriminator or assert in an empty sequence to evaluate before content.",
        ));
    }
    // Warn when UTF-8 regex patterns use `\w`, whose ASCII vs Unicode word
    // class semantics can differ unexpectedly.
    if resolved_props.encoding == dfdl_core::encoding::EncodingKind::Utf8
        && (seq.properties.asserts().iter().any(|a| {
            a.test_kind == dfdl_hir::types::TestKind::Pattern && a.test_expr.contains(r"\w")
        }) || (resolved_props.discriminator_test_kind == dfdl_hir::types::TestKind::Pattern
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
        if ssp != "anyEmpty" && !compiler.is_warning_suppressed("occursCountKindParsed") {
            for member in &seq.members {
                if let XsdTerm::Element(elem) = member {
                    // Fixed single-occurrence elements (`min=1, max=1`) do not
                    // consult `occursCountKind` for suppression.
                    let is_opt_or_arr = elem.min_occurs == 0 || elem.max_occurs != Some(1);
                    if is_opt_or_arr {
                        let ock = framing::resolve_member_occurs_count_kind(
                            elem,
                            MemberResolveScope {
                                schema,
                                parent_props,
                                resolved_global_format: &resolved_global_format,
                            },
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
    if resolved_props.sequence_kind != dfdl_hir::types::SequenceKind::Unordered {
        validate_ordered_sequence_members(
            seq,
            MemberResolveScope {
                schema,
                parent_props,
                resolved_global_format: &resolved_global_format,
            },
            &seq_scope,
            has_separator,
        )?;
        validate_floating_sequence_members(seq, schema, parent_props, &resolved_global_format)?;
    } else {
        // Unordered sequences warn when `anyEmpty` suppression is paired
        // with a separator; pass that flag directly to the validator.
        validate_unordered_sequence_members(
            seq,
            MemberResolveScope {
                schema,
                parent_props,
                resolved_global_format: &resolved_global_format,
            },
            has_separator
                && seq_scope.get_property(PropertyKey::SeparatorSuppressionPolicy)
                    == Some("anyEmpty"),
            builder,
        )?;
    }

    // Build lexical child context (forwarding doc_key and effective
    // separator metadata) and lower every member term into IR.
    let mut members = Vec::new();
    let child_parent_props = crate::compiler::lower::helpers::lexical_child_parent_props(
        parent_props,
        &seq.properties,
        effective_props.get_property("separator"),
    )?;

    // Lower each sequence member using saturating depth increments so the
    // `depth >= 128` guard cannot wrap around.
    for member in &seq.members {
        let child_id = super::lower_term_to_ir_with_state(
            compiler,
            &mut GroupLowerCtx {
                builder,
                schema,
                parent_props: &child_parent_props,
                rec_state,
            },
            member,
            depth.saturating_add(1),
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
    if !compiler.disallow_delimiter_encoding_check {
        framing::validate_sequence_delimiter_encodings(
            builder,
            &members,
            has_effective_separator,
            &resolved_props,
        )?;
    }

    // Emit duplicate-name and bit-alignment mismatch warnings.
    framing::collect_sequence_member_warnings(builder, &members);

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
    seq: &XsdSequence,
    scope: MemberResolveScope<'_>,
    seq_scope: &PropertyScope<'_>,
    has_separator: bool,
) -> DFDLResult<()> {
    let MemberResolveScope {
        schema,
        parent_props: _,
        resolved_global_format: _,
    } = scope;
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
        let ock = framing::resolve_member_occurs_count_kind(elem, scope)?;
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
        if !is_positional || framing::elem_has_discriminator(elem, schema, &mut BTreeSet::new()) {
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
    seq: &XsdSequence,
    scope: MemberResolveScope<'_>,
    warn_any_empty_sep: bool,
    builder: &mut SchemaBuilder,
) -> DFDLResult<()> {
    let MemberResolveScope {
        schema: _,
        parent_props: _,
        resolved_global_format: _,
    } = scope;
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
        let floating_val = framing::resolve_member_inheritable_prop(elem, scope, "floating", "no")?;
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
            let ock = framing::resolve_member_occurs_count_kind(elem, scope)?;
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
    seq: &XsdSequence,
    schema: &XsdSchema,
    parent_props: &PropertyStore,
    resolved_global_format: &PropertyStore,
) -> DFDLResult<()> {
    let scope = MemberResolveScope {
        schema,
        parent_props,
        resolved_global_format,
    };
    let mut has_floating = false;
    let mut floating_flags: Vec<bool> = Vec::with_capacity(seq.members.len());
    for member in &seq.members {
        let is_fl = match member {
            XsdTerm::Element(elem) => {
                // Defer unresolved `dfdl:ref` errors to `lower_element_to_ir`, which attaches
                // element context to the canonical `UnresolvedComponent` SDE.
                framing::resolve_member_inheritable_prop(elem, scope, "floating", "no")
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
            let ock = framing::resolve_member_occurs_count_kind(elem, scope)?;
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
