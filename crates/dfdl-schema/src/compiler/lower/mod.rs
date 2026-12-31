//! Lowering XSD AST terms to `CompiledSchema` IR.
//!
//! This module orchestrates the schema compilation phase that validates parsed
//! XSD/DFDL AST structures (`XsdSchema`), resolves top-level formats, variables,
//! and root element declarations, and lowers the reachable component graph into
//! flat, indexed `CompiledSchema` IR terms via `SchemaBuilder`.
//!
//! # Architecture & Submodules
//!
//! Lowering is subdivided into modular passes:
//! - `validation`: Post-parse semantic and polymorphic model group validations.
//! - `element`: Lowering XSD element declarations, simple types, and complex types.
//! - `groups`: Lowering sequence, choice, and named model group references.
//! - `helpers`: Property evaluation, type coercion, and runtime layer registries.
//!
//! ```text
//! XsdSchema
//!   ├── Phase 1: AST semantic checks (enumerations, polymorphic groups, choice cos)
//!   ├── Phase 2: Format validation (global_format, defined_formats, doc_formats)
//!   ├── Phase 3: Variable registration + fixed-point defaultValue evaluation
//!   ├── Phase 4: Root element selection ({}local / {ns}local / pfx:local / local)
//!   ├── Phase 5: Reachable var-ref checks, duplicate-def prioritization, root checks
//!   ├── Phase 6: Recursive term lowering via LowerRecursionState -> SchemaBuilder
//!   ├── Phase 7: unqualifiedPathStepPolicy resolution & Daffodil compatibility
//!   └── Phase 8: Resource limits, unused-component warnings, SchemaBuilder::build()
//!         └── CompiledSchema
//! ```
//!
//! # Key Invariants
//!
//! - **Format & variable validation precedes term lowering**: Illegal
//!   `dfdl:inputValueCalc`/`dfdl:outputValueCalc` placements inside `dfdl:format`,
//!   circular `dfdl:defineFormat` chains, and unresolvable or cyclic
//!   `dfdl:defineVariable` default expressions fail early with `SchemaDefinition`
//!   errors before any IR terms are constructed.
//! - **Variable read-state reset**: Evaluating a `defineVariable` default that
//!   reads an earlier variable marks the target variable as `VariableState::Read`
//!   during compilation; Phase 3c resets those compile-time reads back to
//!   `VariableState::ReadDefault` so runtime `dfdl:setVariable` validation is not
//!   falsely rejected.
//! - **Bounded recursion**: `LowerRecursionState` maintains active stacks of
//!   groups, complex types, and element references so cyclic declarations fail
//!   deterministically with Schema Definition Errors instead of overflowing the stack.
//! - **Root-scoped diagnostics**: When an explicit `target_root` is provided,
//!   errors in unused `defineFormat` blocks or unreachable duplicate definitions
//!   are deferred unless they represent structural cycles or reach the active root,
//!   while unused component expression warnings are collected post-lowering.
//! - **Warning preservation across failure**: `lower_schema_to_ir_with_root_and_warnings`
//!   snapshots and merges non-suppressed AST and builder warnings even if
//!   `SchemaBuilder::build` fails, stripping warnings already embedded in the error.
//!
//! # Root Element Resolution & Path Step Policy
//!
//! When `target_root` is provided, root lookup resolves in strict precedence:
//! 1. `{}local`: Matches only global elements with `namespace == None`.
//! 2. `{ns}local`: Matches exact `(namespace, local_name)` in Clark notation.
//! 3. `pfx:local`: Resolves `pfx` via the innermost binding in
//!    `schema.global_format.in_scope_namespaces()` (`rfind`), falling back to
//!    `QName::matches` if unbound.
//! 4. Unprefixed `local`: Prefers `QName::matches` in `targetNamespace`, then
//!    `QName::matches` in any namespace, then `local_name` in `targetNamespace`,
//!    and finally `local_name` in any namespace.
//!
//! When `target_root` is `None`, lowering picks the first global element in
//! `targetNamespace`, or `top_level_elements.first()` otherwise.
//!
//! For `unqualifiedPathStepPolicy`, an explicit `dfdl:unqualifiedPathStepPolicy`
//! property on the resolved global format takes precedence; otherwise, if the
//! compiler policy was not explicitly overridden from `NoNamespace` and the schema
//! declares a `targetNamespace` or default namespace binding, it promotes to
//! `PreferDefaultNamespace` for Apache Daffodil compatibility.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL Syntax Basics)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL Annotations)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Schema Component Model)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (DFDL Schema Validation)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Unordered Sequences)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey`)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Path Expressions & Step Evaluation)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::CompiledSchema;

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdSchema;

/// Post-lowering diagnostics, unordered-sequence IVC checks, and unused-component warnings.
mod diagnostics;
/// Element declaration, simple-type, and complex-type IR lowering.
pub(crate) mod element;
/// Sequence, choice, and named model group IR lowering.
pub(crate) mod groups;
/// Shared property resolution and default-value parsing helpers.
pub(crate) mod helpers;
/// Root element selection and `unqualifiedPathStepPolicy` resolution.
mod root_select;
/// Pre-lowering AST validations for enumerations, choices, and expressions.
pub(crate) mod validation;
/// Variable registration and fixed-point `defaultValue` evaluation.
mod variables;

/// Crate-internal helper to parse a DFDL `defaultValue` / `fixed` literal or constant expression.
#[cfg(test)]
pub(crate) use helpers::parse_default_value;

/// Tracks active declarations during IR lowering so recursive `group`,
/// `complexType`, and `<xs:element ref>` chains fail with SDE instead of diverging.
///
/// Each stack stores `(namespace, local_name)` pairs pushed upon entering a
/// named declaration and popped upon exit, enabling O(depth) cycle detection
/// while still permitting repeated non-cyclic references in sibling branches.
///
/// # Invariants
///
/// - Every `push` performed by `element` or `groups` lowering MUST be paired with
///   a matching `pop` on all return paths (including early `?` error exits where
///   applicable, or via stack unwinding on error).
/// - Sibling branches (e.g., two elements in a sequence sharing the same named
///   `complexType` or `group`) are allowed because the first branch pops its key
///   before the second branch enters.
#[derive(Default)]
pub(in crate::compiler::lower) struct LowerRecursionState {
    /// Stack of `(target_namespace, local_name)` pairs for `<xs:group>` definitions
    /// currently being expanded.
    pub active_groups: Vec<(Option<String>, String)>,
    /// Stack of `(target_namespace, local_name)` pairs for `<xs:complexType>`
    /// definitions currently being lowered.
    pub active_complex_types: Vec<(Option<String>, String)>,
    /// Stack of `(target_namespace, local_name)` pairs for `<xs:element ref="...">`
    /// declarations currently being resolved.
    pub active_element_refs: Vec<(Option<String>, String)>,
}

impl SchemaCompiler<'_> {
    /// Lowers a parsed `XsdSchema` into a `CompiledSchema` IR, propagating compiler
    /// and schema-level warnings even when compilation fails.
    ///
    /// Creates a fresh `SchemaBuilder` and delegates to
    /// `lower_schema_to_ir_with_builder`. On error, any non-suppressed warnings
    /// accumulated on `schema` or `builder` are appended to `out_warnings` without
    /// duplicates, excluding messages already embedded in the returned error text.
    ///
    /// # Arguments
    ///
    /// - `schema`: Parsed XSD/DFDL AST to compile.
    /// - `target_root`: Optional explicit root element name (supports `local`,
    ///   `pfx:local`, `{ns}local`, and `{}local` no-namespace Clark syntax).
    /// - `out_warnings`: Output buffer populated with non-suppressed warnings if
    ///   lowering fails.
    ///
    /// # Returns
    ///
    /// The finalized `CompiledSchema` on success.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` (typically `DFDLErrorKind::SchemaDefinition`) if
    /// AST validation, format resolution, variable default evaluation, root lookup,
    /// or `SchemaBuilder::build` fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    pub(crate) fn lower_schema_to_ir_with_root_and_warnings(
        &self,
        schema: &XsdSchema,
        target_root: Option<&str>,
        out_warnings: &mut Vec<String>,
    ) -> DFDLResult<CompiledSchema> {
        // Initialize an empty IR builder for this compilation pass.
        let mut builder = SchemaBuilder::new();
        let res = self.lower_schema_to_ir_with_builder(schema, target_root, &mut builder);
        // On failure, surface any non-suppressed warnings captured prior to the abort.
        if let Err(err) = res {
            // Merge AST-phase and IR-builder warnings, filtering suppressed, duplicate, and error-embedded entries.
            let combined = schema
                .warnings
                .iter()
                .chain(builder.warnings.iter())
                .cloned();
            for w in self.filter_error_warnings(combined, &err) {
                if !out_warnings.contains(&w) {
                    out_warnings.push(w);
                }
            }
            return Err(err);
        }
        res
    }

    /// Executes the full multi-phase lowering pipeline from `XsdSchema` into
    /// `CompiledSchema` using the supplied `SchemaBuilder`.
    ///
    /// Performs pre-lowering AST checks, validates `dfdl:format` / `dfdl:defineFormat`
    /// annotations, registers and resolves `dfdl:defineVariable` defaults via
    /// fixed-point iteration, resolves the root global element declaration, lowers
    /// the reachable term tree, applies path-step policies and resource limits, and
    /// finalizes the IR via `SchemaBuilder::build`.
    ///
    /// # Arguments
    ///
    /// - `schema`: Parsed XSD/DFDL AST containing declarations, formats, and variables.
    /// - `target_root`: Optional explicit root element selector overriding default
    ///   first-element selection.
    /// - `builder`: Mutable `SchemaBuilder` accumulating variables, terms, limits,
    ///   and diagnostics.
    ///
    /// # Returns
    ///
    /// A validated `CompiledSchema` ready for static expression compilation and parsing.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on:
    /// - Invalid simple-type enumeration subsets or polymorphic group expressions.
    /// - `inputValueCalc`/`outputValueCalc` placed in `global_format`, `defined_formats`,
    ///   or `doc_formats`.
    /// - Circular `dfdl:defineFormat` chains or invalid property entity escapes.
    /// - Unset, circular, undefined, or unconvertible `dfdl:defineVariable` defaults.
    /// - Missing or invalid `target_root`, reachable duplicate definitions, or
    ///   `choiceBranchKey`/`choiceBranchKeyRanges` on the global root element.
    /// - Any recursive lowering or `SchemaBuilder::build` validation failure.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Annotation Placement)
    /// - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (`dfdl:format` & `dfdl:defineFormat`)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:defineVariable`)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` / `dfdl:outputValueCalc`)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (XPath Expression Evaluation)
    fn lower_schema_to_ir_with_builder(
        &self,
        schema: &XsdSchema,
        target_root: Option<&str>,
        builder: &mut SchemaBuilder,
    ) -> DFDLResult<CompiledSchema> {
        // Phase 1: Run cross-component XSD/DFDL AST validations before lowering terms.
        // Verify simple-type restriction enumerations remain subsets of base restrictions.
        validation::validate_simple_type_enumeration_subsets(schema)?;
        // Verify polymorphic model-group expressions (e.g. choiceDispatchKey / occursCount).
        validation::validate_polymorphic_group_expressions(self.source_name.as_deref(), schema)?;
        // Verify choice branch particle consistency (COS-equivalent structural rules).
        groups::validate_all_choices_cos_consistent(schema)?;

        // Phase 2: Reject calculated-value properties on schema-level default formats;
        // DFDL §7.2 / §17 restrict inputValueCalc and outputValueCalc to elements.
        if schema
            .global_format
            .get_property("inputValueCalc")
            .is_some()
            || schema
                .global_format
                .get_property("outputValueCalc")
                .is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::NonScopingProperty,
                "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
            ));
        }
        // Under `StrictDfdl10`, reject non-scoping properties on `<dfdl:format>` / `<dfdl:defineFormat>` (`AUD-H10`).
        let is_strict = matches!(
            self.missing_property_policy,
            crate::MissingPropertyPolicy::StrictDfdl10
        );
        let check_non_scoping =
            |store: &dfdl_hir::properties::PropertyStore, where_lbl: &str| -> DFDLResult<()> {
                if !is_strict {
                    return Ok(());
                }
                for prop in [
                    "length",
                    "lengthPattern",
                    "prefixLengthType",
                    "occursCount",
                    "occursStopValue",
                    "choiceLength",
                    "choiceDispatchKey",
                    "choiceBranchKey",
                    "hiddenGroupRef",
                ] {
                    if store.get_property(prop).is_some() {
                        let msg = alloc::format!(
                        "Schema Definition Error: Non-scoping property '{}' is not allowed in {}",
                        prop, where_lbl
                    );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::NonScopingProperty, &msg));
                    }
                }
                Ok(())
            };
        check_non_scoping(&schema.global_format, "dfdl:format")?;
        // Under `StrictDfdl10`, reject non-scoping properties on `<dfdl:format>` (schema defaults).
        // `<dfdl:defineFormat>` may carry element-scoped properties when applied via `dfdl:ref` (`AUD-H10`).
        for (idx, (_, fmt)) in schema.defined_formats.iter().enumerate() {
            // Disallow inputValueCalc/outputValueCalc inside named format definitions too.
            if fmt.get_property("inputValueCalc").is_some()
                || fmt.get_property("outputValueCalc").is_some()
            {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::NonScopingProperty,
                    "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
                ));
            }
            // Probe `ref` resolution on a scratch copy so cyclic chains are caught early
            // without mutating `schema.defined_formats`.
            let mut probe = fmt.clone();
            let mut visited = alloc::vec![idx];
            if let Err(err) = crate::compiler::annotations::resolve_ref_formats_bounded(
                &mut probe,
                &schema.defined_formats,
                &mut visited,
            ) {
                // When an explicit root is requested, only fail immediately on circular
                // defineFormat chains or when compiling the whole schema (no target_root),
                // deferring missing-ref errors in unused format definitions.
                if target_root.is_none()
                    || err.code == Some(dfdl_core::DFDLErrorCode::CircularDefineFormat)
                {
                    return Err(err);
                }
            }
        }
        // Validate DFDL character-entity syntax in the schema-level format and per-doc formats.
        schema.global_format.validate_property_entities()?;
        // Each imported/included schema document may carry its own `doc_formats` scope;
        // enforce the same `inputValueCalc`/`outputValueCalc` prohibition, entity checks,
        // and post-merge `dfdl:ref` resolution now that all `defined_formats` are merged.
        for (_, doc_fmt) in &schema.doc_formats {
            check_non_scoping(doc_fmt, "dfdl:format")?;
            if doc_fmt.get_property("inputValueCalc").is_some()
                || doc_fmt.get_property("outputValueCalc").is_some()
            {
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::NonScopingProperty,
                    "Schema Definition Error: inputValueCalc/outputValueCalc is not allowed in dfdl:format",
                ));
            }
            doc_fmt.validate_property_entities()?;
            if doc_fmt.get_property("ref").is_some() {
                let mut probe = doc_fmt.clone();
                if let Err(err) = crate::compiler::annotations::resolve_ref_formats(
                    &mut probe,
                    &schema.defined_formats,
                ) {
                    if target_root.is_none()
                        || err.code == Some(dfdl_core::DFDLErrorCode::CircularDefineFormat)
                    {
                        return Err(err);
                    }
                }
            }
        }

        // Phase 3: Register variables and evaluate defaultValue expressions to a fixed point.
        variables::register_and_resolve_variables(schema, builder, target_root)?;

        // Phase 4: Resolve the root global `<xs:element>` declaration.
        let root_elem = root_select::select_root_element(schema, target_root)?;

        // Phase 5: Validate variable references reachable from `root_elem` and check
        // duplicate definitions prioritized by reachability.
        validation::validate_schema_var_refs(schema, root_elem, self.disallow_extensions)?;

        if !schema.duplicate_defs.is_empty() {
            let reachable = diagnostics::collect_reachable_def_names(schema, root_elem);
            // Prioritize duplicate definitions whose names are reachable from `root_elem`.
            if let Some((_, msg, _)) = schema
                .duplicate_defs
                .iter()
                .find(|(name, _, _)| reachable.iter().any(|r| r == name))
            {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    msg,
                ));
            }
            // Otherwise report non-format duplicates unconditionally, or format duplicates
            // when compiling the entire schema without a specific `target_root`.
            if let Some((_, msg, _)) = schema
                .duplicate_defs
                .iter()
                .find(|(_, _, is_fmt)| !is_fmt || target_root.is_none())
            {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    msg,
                ));
            }
        }

        // DFDL §15.1.2: Choice dispatch properties are only meaningful on branches inside
        // an `<xs:choice>`, never on a top-level global element declaration.
        if root_elem
            .properties
            .get_property("choiceBranchKey")
            .is_some()
            || root_elem
                .properties
                .get_property("choiceBranchKeyRanges")
                .is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on a global element declaration",
            ));
        }

        // Phase 6: Resolve `dfdl:format` `ref` chains on `global_format` and recursively
        // lower the root element tree into IR terms at nesting depth 0.
        let mut resolved_schema_global_format = schema.global_format.clone();
        crate::compiler::annotations::resolve_ref_formats(
            &mut resolved_schema_global_format,
            &schema.defined_formats,
        )?;
        // Root element has no enclosing parent properties; start with an empty store and depth 0.
        let empty_parent_props = dfdl_hir::properties::PropertyStore::new();
        let mut rec_state = LowerRecursionState::default();
        let root_id = self.lower_element_to_ir_with_state(
            builder,
            schema,
            root_elem,
            &empty_parent_props,
            0,
            &mut rec_state,
        )?;
        // Register the lowered root `TermId` as the entry point for `SchemaBuilder::build`.
        builder.set_root(root_id);

        // Phase 7: Determine `unqualifiedPathStepPolicy` for XPath step resolution.
        let policy = root_select::resolve_unqualified_path_step_policy(
            self,
            schema,
            &resolved_schema_global_format,
        );

        // Phase 8: Propagate compiler policies, resource bounds, coercion flags, and warnings
        // onto `SchemaBuilder` prior to final IR verification.
        builder.unqualified_path_step_policy = policy;
        // Enforce byte-length caps for `xs:hexBinary` and skip operations (e.g., `leadingSkip`).
        builder.max_hex_binary_length_in_bytes = self.max_hex_binary_length_in_bytes;
        builder.max_skip_length_in_bytes = self.max_skip_length_in_bytes;
        // Disallow implicit expression result coercion if either the compiler flag is set
        // or the resolved schema format disables `allowExpressionResultCoercion`.
        let disallow_coercion = self.disallow_expression_result_coercion
            || resolved_schema_global_format
                .get_property("allowExpressionResultCoercion")
                .is_some_and(|v| v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no"));
        builder.set_disallow_expression_result_coercion(disallow_coercion);
        // Propagate opt-in `xs:dateTime` millisecond truncation tunable (`truncateDateTimeToMillis`).
        builder.set_truncate_datetime_to_millis(self.truncate_datetime_to_millis);
        builder.set_disallow_extensions(self.disallow_extensions);
        builder.set_compat_ivc_infoset_rsde(matches!(
            self.missing_property_policy,
            crate::MissingPropertyPolicy::Compat
        ));
        // Propagate strict 1-bit signed integer restriction and maximum `occursCount` guard.
        builder.set_disallow_signed_integer_length_1bit(self.disallow_signed_integer_length_1bit);
        builder.set_max_occurs_bounds(self.max_occurs_bounds);
        // Attach the schema source file/URI name for runtime and validation diagnostics.
        builder.set_source_name(self.source_name.clone());
        // Forward parser/AST-level warnings onto the IR builder.
        for w in &schema.warnings {
            builder.add_warning(w.clone());
        }
        // When compiling a specific root, emit skipped-expression and facet-contradiction
        // warnings for unused definitions not reachable from `root_elem`.
        if target_root.is_some() {
            let reachable = diagnostics::collect_reachable_def_names(schema, root_elem);
            diagnostics::collect_unused_component_expr_warnings(
                schema, root_elem, &reachable, builder,
            );
        }

        // Snapshot accumulated warnings before `core::mem::take(builder).build()` consumes
        // the builder so error callers still receive pre-build warnings.
        let pre_warnings = builder.warnings.clone();
        match core::mem::take(builder).build() {
            Ok(c) => Ok(c),
            Err(err) => {
                // Restore warnings onto the caller's builder before propagating `err`.
                builder.warnings = pre_warnings;
                Err(err)
            }
        }
    }

    /// Forwards appinfo warning collection to `diagnostics::collect_appinfo_warnings`.
    pub(crate) fn collect_appinfo_warnings(
        &self,
        props: &dfdl_hir::properties::PropertyStore,
        scope: &dfdl_hir::properties::PropertyScope<'_>,
        out: &mut Vec<String>,
    ) -> DFDLResult<()> {
        diagnostics::collect_appinfo_warnings(self, props, scope, out)
    }
}

pub(crate) use self::diagnostics::validate_unordered_sequence_ivc;
