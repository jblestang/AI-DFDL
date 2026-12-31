//! Element reference resolution, property store inheritance, and `prefixLengthType` resolution.
//!
//! This module lives in the element-lowering stage of `dfdl-schema` (`compiler::lower::element`)
//! and transforms raw XSD element AST nodes plus lexical DFDL annotations into flattened,
//! validated property metadata before IR node construction.
//!
//! # Responsibilities
//!
//! 1. **Element reference resolution (`xs:element/@ref`)**: Locates global `<xs:element>` targets
//!    in `XsdSchema::top_level_elements` by QName, propagates nillability and default/fixed values,
//!    and enforces DFDL non-overlap and variable distinctness rules between the referencing
//!    particle and the referenced global declaration.
//! 2. **Simple-type derivation & facet checks**: Walks `xs:simpleType` restriction chains,
//!    rejects circular or unknown base types, validates XSD facet restrictions (`enumeration`
//!    subsetting and `length-valid-restriction`), and enforces DFDL property non-overlap across
//!    every step in the derivation chain.
//! 3. **Property inheritance & scoping**: Merges properties in DFDL precedence order from
//!    innermost base `xs:simpleType` defaults outward through element properties, document-level
//!    `dfdl:format` defaults, lexical parent scopes, and root `global_format` defaults, while
//!    stripping sequence-only properties that do not apply to elements.
//! 4. **Union & escape-scheme resolution**: Recursively flattens `xs:union` member facets for
//!    downstream facet validation and resolves `dfdl:escapeSchemeRef` bindings along with
//!    delimiter conflict checks.
//! 5. **Prefixed length descriptors**: Compiles `dfdl:prefixLengthType` (both user-defined
//!    named `<xs:simpleType>` chains and built-in XSD integer types) into a
//!    `PrefixLengthDescriptor`, including nested prefix lengths, cycle detection, bit-width
//!    bounds, and text alignment divisibility checks.
//!
//! # Property Precedence Pipeline
//!
//! ```text
//!   innermost base xs:simpleType effective defaults
//!     -> outer xs:simpleType local bindings (non-overlapping)
//!       -> global xs:element (if @ref) / local xs:element direct bindings
//!         -> document-local dfdl:format defaults
//!           -> enclosing lexical parent PropertyStore
//!             -> root schema global_format (root document only)
//! ```
//!
//! # Key Invariants
//!
//! - Non-facet DFDL properties may never overlap between an `xs:element/@ref` and its target
//!   global `xs:element`, nor between any two `xs:simpleType` steps or element/simpleType pairs.
//!   Before checking overlap, `dfdl:ref` format chains are expanded on each component so
//!   properties inherited via named `<dfdl:format>` definitions participate identically.
//! - Sequence-specific properties (`separator`, `separatorPosition`, `separatorSuppressionPolicy`,
//!   `sequenceKind`) are stripped from `effective_elem_props` so they never leak onto elements
//!   inherited from an enclosing `<xs:sequence>`.
//! - `elem_has_direct_calendar_pattern` is sampled before document/parent/global defaults are
//!   merged so downstream lowering can distinguish explicit element-level patterns from defaults.
//! - Circular `xs:simpleType` restrictions and circular `dfdl:prefixLengthType` references are
//!   always rejected with `DFDLErrorKind::SchemaDefinition`.
//! - Multi-document `<xs:import>` / `<xs:include>` isolation: `schema.global_format` is merged
//!   only when `node_doc_key` matches `schema.root_doc_key` (or document keys are absent),
//!   preventing root-document defaults from leaking into imported schema documents that define
//!   their own `dfdl:format`.
//!
//! # QName & Namespace Resolution Rules
//!
//! - Prefixed QNames (`prefix:local`) resolve `prefix` against `in_scope_namespaces()` using
//!   reverse iteration (`rfind`) so the innermost lexical `xmlns:prefix` declaration shadows
//!   outer declarations.
//! - Unprefixed QNames on element types fall back from explicit `qname.namespace` to the default
//!   namespace (`prefix == ""`), while unprefixed `dfdl:prefixLengthType` names additionally
//!   fall back through `target_ns`, `elem.name.namespace`, `schema.target_namespace`, and finally
//!   `find_named_simple_type_by_local`.
//! - Named `xs:simpleType` restriction chains are collected from most-derived (outermost) to
//!   innermost base simpleType; local bindings/facets are validated outer-to-inner, whereas
//!   effective format defaults are merged inner-to-outer so closer restrictions win.
//!
//! # Edge Cases & Diagnostics
//!
//! - Malformed QNames whose `local_name` still contains `:` are rejected as invalid `'QName'`
//!   values before lookup.
//! - Unknown types in the XML Schema namespace (`http://www.w3.org/2001/XMLSchema`) emit the
//!   Daffodil-compatible `"Error resolving component '...'"` message rather than a generic
//!   missing-type error.
//! - Integer facet bounds (`minExclusive <= maxInclusive`, `minInclusive <= maxInclusive`) are
//!   checked statically when both sides parse as `i128`; non-integer facets (`xs:decimal`,
//!   `xs:dateTime`, etc.) are left to typed value parsing.
//! - `dfdl:fillByte` supports both raw hex byte entities (`%#rHH;`) and single-character DFDL
//!   entities whose decoded Unicode scalar fits in `u8`.
//!
//! # Walkthrough of Resolution Passes
//!
//! ## Element Reference & Property Inheritance (`resolve_element_ref_and_props`)
//!
//! 1. **Reference lookup**: When `elem.properties.meta().element_ref` is `Some`, locates the
//!    matching top-level `<xs:element>` in `schema.top_level_elements` using exact
//!    `(namespace, local_name)` equality.
//! 2. **Structural inheritance**: Computes `is_nillable` (`g.is_nillable || elem.is_nillable`),
//!    selects `ref_type` from the global target when present, and picks `ref_default` along the
//!    chain `g.default` -> `g.fixed` -> `elem.default` -> `elem.fixed`.
//! 3. **Direct bindings & ref non-overlap**: Strips synthetic `"ref"` when it echoes
//!    `element_ref`, expands `dfdl:ref` formats on both particle and global declaration, verifies
//!    variable distinctness (`check_var_distinctness`) and DFDL §8.1.4 non-overlap (ignoring
//!    `"name"`, `"type"`, `"ref"`), and rejects `choiceBranchKey`/`choiceBranchKeyRanges` on
//!    global declarations.
//! 4. **Named type QName validation & simpleType chain walk**: Verifies QName lexical validity
//!    (no `:` in `local_name`), resolves namespace prefixes via innermost `rfind`, rejects
//!    unknown XML Schema namespace types, confirms the QName exists in named simple/complex
//!    type tables, and builds `st_chain` from most-derived to base simpleType with cycle
//!    detection (`visited_st`).
//! 5. **Per-step facet & non-overlap checks**: For each simpleType in `st_chain`, expands
//!    `dfdl:ref`, validates `enumeration` subsetting and `xsdLength` equality (`length-valid-restriction`)
//!    against `elem_direct_props` and all previously visited steps (`seen_st_props`), enforces
//!    non-overlap of non-facet DFDL properties and variable distinctness, and extends
//!    `effective_elem_props` excluding keys already bound in `elem_direct_props`.
//! 6. **Base defaults, unions, & semantic checks**: Iterates `st_chain` in reverse (base to
//!    derived) to merge `effective_props` bindings, applies `resolved_elem_props`, collects
//!    `xs:union` member facets, validates entities/assertions, and checks `parseUnparsePolicy`,
//!    `layerTransform`, `inputValueCalc`/`outputValueCalc` exclusion, and `min`/`max` facets.
//! 7. **Ambient format merging & sanitization**: Merges document-level `dfdl:format` stores,
//!    enclosing `parent_props`, and (for root-document elements) `schema.global_format`; strips
//!    sequence-only properties; forces `nillable="true"` if applicable; backfills
//!    `initiator`/`terminator`; and resolves `dfdl:escapeSchemeRef` + delimiter conflicts.
//!
//! # PropertyStore Layering Model
//!
//! During `resolve_element_ref_and_props`, four distinct `PropertyStore` accumulators interact:
//!
//! - `elem_direct_props`: Direct bindings from the global target (if any) plus the local
//!   referencing element. Used for simpleType non-overlap checks, `xsdLength` / `enumeration`
//!   restriction validation, and sampling `elem_has_direct_calendar_pattern`.
//! - `resolved_elem_props`: The local/referencing element's own bindings (with synthetic `"ref"`
//!   stripped and `dfdl:ref` expanded). Held back until Phase 8 so simpleType chains do not
//!   clash prematurely during `try_extend_excluding`.
//! - `effective_elem_props`: The output property store built in precedence order from global
//!   element -> simpleType local bindings -> simpleType base defaults -> local element ->
//!   document formats -> parent scope -> root global format.
//! - `merged_doc_fmt`: Accumulates document-local `dfdl:format` stores for non-root documents
//!   so `effective_doc_format` reflects the element's own schema document.
//!
//! # PrefixLengthDescriptor Compilation Matrix
//!
//! When `dfdl:lengthKind="prefixed"`, `resolve_prefix_length_descriptor` produces a
//! `PrefixLengthDescriptor` from either a named `<xs:simpleType>` or a built-in XSD integer:
//!
//! ```text
//!   XSD Integer Type             | Implicit Bytes | Implicit Bits | Binary Bit Range
//!   -----------------------------+----------------+---------------+-----------------
//!   byte / unsignedByte          | 1              | 8             | 1..=8
//!   short / unsignedShort        | 2              | 16            | 1..=16
//!   int / unsignedInt            | 4              | 32            | 1..=32
//!   long / unsignedLong          | 8              | 64            | 1..=64
//!   integer / nonNegativeInteger | 8              | 64            | unbounded (0, 0)
//! ```
//!
//! - Named `<xs:simpleType>` definitions may carry custom `representation`, `lengthUnits`,
//!   `length`, `byteOrder`, `bitOrder`, `encoding`, `binaryNumberRep`, text number padding/base,
//!   `fillByte`, inclusive range facets, and up to 1 nested `lengthKind="prefixed"` hop.
//! - Built-in XSD integer types inherit `representation` and `lengthUnits` from
//!   `resolved_global_format` and leave optional overrides as `None`.
//!
//! # Union Member Flattening Rules
//!
//! - `collect_union_members` expands both inline anonymous `<xs:simpleType>` members and
//!   whitespace-separated QNames in `xs:union/@memberTypes`.
//! - Named member chains are flattened up to `16` restriction hops, and nested unions are
//!   recursed up to `depth < 8`.
//! - Members that have neither nested union branches nor any XSD constraining facets are
//!   skipped so downstream facet validation only inspects active constraints.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Element Declarations and References
//! - [DFDL 1.0 §6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570070) — DFDL String Literals and Character Entities
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) — Format Annotations
//! - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) — Escape Schemes
//! - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) — Variable Annotations
//! - [DFDL 1.0 §8.1.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570099) — Combining DFDL Properties
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and Skip Properties
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `lengthKind='prefixed'` and `prefixLengthType`
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) — Sequence Properties
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — Choice Branch Keys
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `inputValueCalc` and `outputValueCalc`
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) — Validation and Facets
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) — Layer Transform Validation
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) — Element declarations, QNames, type resolution
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in simple types, unions, constraining facets

// Standard library / alloc primitives used across QName, store, and string manipulation.
use alloc::borrow::Cow;
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

// Core DFDL error, property store, IR descriptor, and QName types.
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::types::QName;
use dfdl_hir::properties::{PropertyScope, PropertyStore};

// Schema-compiler AST types and sibling lowering helpers.
use crate::compiler::lower::helpers::check_var_distinctness;
use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};

/// Intermediate result of resolving element references and property inheritance chains.
///
/// Produced by `SchemaCompiler::resolve_element_ref_and_props` for a single `<xs:element>`
/// particle and consumed by the subsequent element-lowering stages (simple vs. complex lowering,
/// calendar/length/nillable lowering, and diagnostic reporting).
///
/// The lifetime `'a` borrows directly from the compiled `XsdSchema` and `XsdElement` AST nodes
/// to avoid cloning large type graphs and format stores unnecessarily.
///
/// # Consumer Contract
///
/// Downstream simple-type and complex-type element lowering routines rely on four guarantees:
/// - `effective_elem_props` already has `dfdl:ref` chains expanded, base `simpleType` defaults
///   merged in DFDL §5.1 precedence order, `xs:union` member facets attached, and sequence-only
///   properties stripped.
/// - `effective_props_ref` preserves the namespace scope and `doc_key` of the target global
///   declaration (if `is_ref`) or the local element, independent of merged ambient formats.
/// - `effective_doc_format` isolates imported/included sub-schema document formats from
///   `schema.global_format` whenever `node_doc_key != schema.root_doc_key`.
/// - `elem_has_direct_calendar_pattern` reflects only direct element/global declarations so
///   defaults do not trigger explicit calendar pattern precedence overrides.
pub(super) struct ResolvedElementMeta<'a> {
    /// `true` when the source element uses `xs:element/@ref` to reference a global element
    /// declaration rather than defining an inline or typed local/global element directly.
    pub(super) is_ref: bool,
    /// Borrowed reference to the resolved global `<xs:element>` declaration in
    /// `XsdSchema::top_level_elements` when `is_ref` is `true`; `None` for non-reference elements.
    pub(super) target_global: Option<&'a XsdElement>,
    /// Effective `XsdType` of the element: the global target's `elem_type` when `is_ref` is
    /// `true`, or the element's own `elem_type` otherwise.
    pub(super) ref_type: &'a XsdType,
    /// Effective XSD `default` or `fixed` lexical value resolved in precedence order:
    /// target global `default` -> target global `fixed` -> referencing element `default` ->
    /// referencing element `fixed` (or only local `default` -> `fixed` when not a ref).
    pub(super) ref_default: Option<String>,
    /// Effective nillable flag (`true` if either the referencing particle or the target global
    /// declaration sets `nillable="true"`).
    pub(super) is_nillable: bool,
    /// Property store carrying the primary namespace and `doc_key` context for the element:
    /// points to `target_global.properties` when referencing a global element, or `elem.properties`
    /// otherwise.
    pub(super) effective_props_ref: &'a PropertyStore,
    /// Fully merged, validated, and inherited DFDL/XSD `PropertyStore` for the element, with
    /// format references expanded, escape schemes resolved, sequence-only properties removed,
    /// and union member facets attached.
    pub(super) effective_elem_props: PropertyStore,
    /// Effective document-level `dfdl:format` defaults applicable to this element: borrows
    /// `schema.global_format` (or owns a ref-expanded clone) when the element belongs to the
    /// root schema document, or owns the merged document-local format stores otherwise.
    pub(super) effective_doc_format: Cow<'a, PropertyStore>,
    /// `true` if `dfdl:calendarPattern` was explicitly set directly on the element, its global
    /// reference target, or an expanded `dfdl:ref` thereon (before merging `dfdl:format` defaults
    /// or parent container properties).
    pub(super) elem_has_direct_calendar_pattern: bool,
    /// Non-fatal compiler warnings collected from `xs:appinfo` DFDL annotations on the element
    /// or its referenced global declaration (for example, deprecated properties or warning
    /// escalation checks).
    pub(super) warnings: Vec<String>,
}

/// Element reference, property inheritance, union, and prefix-length lowering methods on `SchemaCompiler`.
impl SchemaCompiler<'_> {
    /// Resolves `xs:element/@ref`, warning escalations, base-type property inheritance, and escape schemes.
    ///
    /// Performs the complete property-resolution and static-validation pass for a single
    /// `<xs:element>` declaration or element reference particle:
    ///
    /// 1. Resolves `xs:element/@ref` to its global `<xs:element>` declaration and propagates
    ///    `nillable`, `default`/`fixed`, and `elem_type`.
    /// 2. Collects `xs:appinfo` compiler warnings in the element's initial `PropertyScope`.
    /// 3. Expands `dfdl:ref` named formats and verifies DFDL §8.1.4 non-overlap, variable
    ///    distinctness, and absence of `choiceBranchKey`/`choiceBranchKeyRanges` on global
    ///    elements.
    /// 4. Pre-validates named type QNames and walks any `xs:simpleType` restriction chain,
    ///    enforcing circularity checks, `enumeration` subsetting, `length-valid-restriction`,
    ///    and non-overlap across all derivation steps.
    /// 5. Merges simple-type defaults outward, collects `xs:union` member facets, and validates
    ///    property entities, term assertions, `parseUnparsePolicy`, `layerTransform`,
    ///    `inputValueCalc`/`outputValueCalc` mutual exclusion, and min/max facet bounds.
    /// 6. Applies document-level `dfdl:format` defaults, lexical `parent_props`, and root
    ///    `global_format`, strips sequence-only properties, resolves `dfdl:escapeSchemeRef`,
    ///    and validates escape-delimiter conflicts.
    ///
    /// # Diagnostic Formatting Conventions
    ///
    /// - Element and simpleType names in overlap and facet diagnostics preserve their QName
    ///   prefix (`prefix:local`) when available (`elem_tag` / `st_tag`) for Daffodil parity.
    /// - Property-entity and assertion validation errors are suffixed with `" on element '...'"`
    ///   when the inner validator does not already mention the element's local name.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled schema context holding global elements, named simple/complex types,
    ///   named `dfdl:format` definitions, escape schemes, and document format defaults.
    /// * `elem` - The `<xs:element>` AST node currently being lowered (either a local particle,
    ///   a local declaration, or an `xs:element/@ref`).
    /// * `parent_props` - Effective DFDL `PropertyStore` inherited from the enclosing sequence,
    ///   choice, or complex type scope.
    ///
    /// # Returns
    ///
    /// Returns a `ResolvedElementMeta<'a>` containing the resolved type, effective merged
    /// property store, document format reference, nillability/default metadata, and warnings.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - An `xs:element/@ref` cannot be matched to a global `<xs:element>`.
    /// - An overlapping DFDL property or duplicate `setVariable`/`newVariableInstance` occurs
    ///   between a ref and its global target, or across `xs:simpleType` restriction levels.
    /// - A global element defines `choiceBranchKey` or `choiceBranchKeyRanges`.
    /// - A type QName is malformed, references an unknown type, or forms a circular
    ///   `xs:simpleType` restriction chain.
    /// - Facet restrictions violate `enumeration` subsetting, `length-valid-restriction`, or
    ///   numeric `minInclusive`/`minExclusive` <= `maxInclusive`/`maxExclusive` constraints.
    /// - `parseUnparsePolicy`, `layerTransform`, property entities, assertions, escape schemes,
    ///   or `inputValueCalc`/`outputValueCalc` combinations are invalid.
    ///
    /// # Precedence & Merge Order
    ///
    /// ```text
    ///   1. target_global.properties (with dfdl:ref expanded)
    ///   2. st_chain[0..n] local_props (outer -> inner, excluding elem_direct_props)
    ///   3. st_chain[n..0] effective_props bindings (inner -> outer, excluding elem_direct_props)
    ///   4. resolved_elem_props (local/ref element bindings, with synthetic @ref stripped)
    ///   5. document-level dfdl:format (global target doc, then local element doc)
    ///   6. enclosing parent_props (sequence / choice / complexType lexical scope)
    ///   7. schema.global_format (applied only when is_root_doc is true)
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) — Element Declarations and References
    /// - [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086) — Escape Schemes
    /// - [DFDL 1.0 §8.1.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570099) — Combining DFDL Properties
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) — `choiceBranchKey`
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) — `inputValueCalc` and `outputValueCalc`
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Facets (`length-valid-restriction`, `enumeration`, min/max)
    pub(super) fn resolve_element_ref_and_props<'a>(
        &self,
        schema: &'a XsdSchema,
        elem: &'a XsdElement,
        parent_props: &PropertyStore,
    ) -> DFDLResult<ResolvedElementMeta<'a>> {
        // Phase 1: Determine whether this particle is an `xs:element/@ref` and locate its
        // matching global declaration in `schema.top_level_elements`.
        // `meta().element_ref` tracks the raw QName string parsed from `xs:element/@ref`.
        let is_ref = elem.properties.meta().element_ref.is_some();
        let target_global = if is_ref {
            // Match both `local_name` and exact namespace `Option` (an unnamespaced ref only
            // resolves to an unnamespaced global element; no fallback to other namespaces).
            let found = schema.top_level_elements.iter().find(|g| {
                // Fast-reject non-matching local names before comparing namespace `Option`s.
                if g.name.local_name != elem.name.local_name {
                    return false;
                }
                // Namespaced refs only match globals in the exact same namespace URI, and
                // unnamespaced refs only match unnamespaced globals.
                match (&g.name.namespace, &elem.name.namespace) {
                    (Some(g_ns), Some(e_ns)) => g_ns == e_ns,
                    (None, None) => true,
                    _ => false,
                }
            });
            // Unresolved element references are fatal schema definition errors (DFDL §5.3).
            if found.is_none() {
                // Prefer the raw `ref` string from metadata for diagnostics, falling back to the
                // parsed local name if the raw attribute string was omitted.
                let ref_label = elem
                    .properties
                    .meta()
                    .element_ref
                    .as_deref()
                    .unwrap_or(elem.name.local_name.as_str());
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::General,
                    &alloc::format!(
                        "Schema Definition Error: Unable to resolve element reference '{}'",
                        ref_label
                    ),
                ));
            }
            found
        } else {
            None
        };

        // Phase 2: Propagate nillability, effective type, and default/fixed lexical values.
        // An element reference is nillable if either the ref particle or its global target is.
        let is_nillable =
            target_global.map_or(elem.is_nillable, |g| g.is_nillable || elem.is_nillable);

        // Precedence for `default`/`fixed`: global `default` -> global `fixed` -> local
        // `default` -> local `fixed` (when not a ref, only local `default` -> local `fixed`).
        // The `elem_type` always comes from the global declaration when `is_ref` is true.
        let (ref_type, ref_default) = if let Some(g) = target_global {
            // Reference particle inherits the global element's XSD type and prefers global
            // `default`/`fixed` values before falling back to local particle overrides.
            (
                &g.elem_type,
                g.default_value
                    .clone()
                    .or_else(|| g.fixed_value.clone())
                    .or_else(|| elem.default_value.clone())
                    .or_else(|| elem.fixed_value.clone()),
            )
        } else {
            // Standalone declaration uses its own `elem_type` and `default` over `fixed`.
            (
                &elem.elem_type,
                elem.default_value
                    .clone()
                    .or_else(|| elem.fixed_value.clone()),
            )
        };

        // Use the global target's PropertyStore (when present) as the primary namespace/doc_key
        // anchor, and collect any appinfo compiler warnings within the lexical scope.
        let effective_props_ref = if let Some(g) = target_global {
            &g.properties
        } else {
            &elem.properties
        };
        // Construct a two-level `PropertyScope` (`parent_props` -> `effective_props_ref`) before
        // simple-type or global defaults are merged so appinfo warnings reflect lexical scope.
        // Warnings are collected once here so downstream lowering does not emit duplicates.
        let init_scope = PropertyScope::root(parent_props);
        let ref_scope = init_scope.child(effective_props_ref);
        let mut warnings: Vec<String> = Vec::new();
        self.collect_appinfo_warnings(effective_props_ref, &ref_scope, &mut warnings)?;

        // Phase 3: Expand `dfdl:ref` format chains on the element (and its global target) and
        // track direct properties in `elem_direct_props` for overlap/calendar-pattern checks.
        // Note: `resolved_elem_props` is added to `effective_elem_props` later (Phase 8) so
        // simple-type chain validation can check non-overlap cleanly against `elem_direct_props`.
        let mut effective_elem_props = PropertyStore::new();
        let mut elem_direct_props = PropertyStore::new();
        let mut resolved_elem_props = elem.properties.clone();
        if is_ref {
            // Strip the XSD `ref` attribute if it echoes `element_ref` so it is neither treated
            // as a DFDL format reference nor flagged as an overlapping property.
            // Only remove `"ref"` when its value equals `element_ref`; a distinct `dfdl:ref`
            // format reference must still be expanded below.
            if let Some(elem_ref) = elem.properties.meta().element_ref.as_deref() {
                if resolved_elem_props.get_property("ref") == Some(elem_ref) {
                    resolved_elem_props.remove_property("ref");
                }
            }
        }
        // Expand `dfdl:ref` on the referencing/local element before checking overlap with global
        // or simple-type properties (DFDL §8.1.4 treats format-ref properties as local to the ref).
        crate::compiler::annotations::resolve_ref_formats(
            &mut resolved_elem_props,
            &schema.defined_formats,
        )?;

        if let Some(g) = target_global {
            let mut g_props = g.properties.clone();
            // Expand `dfdl:ref` on the global element declaration as well before overlap checks.
            crate::compiler::annotations::resolve_ref_formats(
                &mut g_props,
                &schema.defined_formats,
            )?;
            if is_ref {
                // Enforce DFDL §7.7 variable distinctness (`setVariable` / `newVariableInstance`)
                // and DFDL §8.1.4 property non-overlap between the ref and global declaration.
                check_var_distinctness(&g_props, &resolved_elem_props)?;
                // Inspect every DFDL binding on the global declaration to ensure the referencing
                // particle does not redeclare the same property (even with the same value).
                for binding in g_props.bindings() {
                    let key = &binding.key;
                    // `name`, `type`, and `ref` are XSD structural attributes, not DFDL format
                    // properties, so they are exempt from overlap detection.
                    if key != "name"
                        && key != "type"
                        && key != "ref"
                        && resolved_elem_props.get_property(key).is_some()
                    {
                        // Format and return DFDL §8.1.4 element-ref overlap diagnostic.
                        let msg = alloc::format!(
                            "Schema Definition Error: Overlap is not allowed between element reference and element declaration for property '{}' on element '{}'",
                            key, elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                }
            }
            // DFDL §15.1.2: `choiceBranchKey` / `choiceBranchKeyRanges` are only valid on
            // particles inside an `<xs:choice>`, never on global element declarations.
            if g.properties.get_property("choiceBranchKey").is_some()
                || g.properties.get_property("choiceBranchKeyRanges").is_some()
            {
                // Reject branch keys placed directly on top-level element declarations.
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: choiceBranchKey or choiceBranchKeyRanges cannot be defined on a global element declaration",
                ));
            }
            // Global element properties populate both `elem_direct_props` (for simpleType checks)
            // and `effective_elem_props` (as the initial base before simpleType merging).
            elem_direct_props.try_extend(&g_props)?;
            effective_elem_props.try_extend(&g_props)?;
        }
        // Record the local/referencing element's direct bindings for simpleType non-overlap checks.
        elem_direct_props.try_extend(&resolved_elem_props)?;

        // Phase 4: Build a human-readable tag (`prefix:local` or `local`) for error messages,
        // preferring the raw `element_ref` string, then the global QName, then the local QName.
        let elem_tag = if let Some(r) = elem.properties.meta().element_ref.as_deref() {
            // Raw `@ref` string preserves whatever prefix the user wrote in the schema.
            String::from(r)
        } else if let Some(g) = target_global {
            // Format global target QName with prefix when present.
            if let Some(ref p) = g.name.prefix {
                alloc::format!("{}:{}", p, g.name.local_name)
            } else {
                g.name.local_name.clone()
            }
        } else if let Some(ref p) = elem.name.prefix {
            // Format local element QName with prefix when present.
            alloc::format!("{}:{}", p, elem.name.local_name)
        } else {
            // Unprefixed element declaration falls back to its bare local name.
            elem.name.local_name.clone()
        };

        // Accumulates `(st_tag, local_props)` for each visited `xs:simpleType` in the chain so
        // pairwise non-overlap and `xsdLength` restriction checks cover every derivation level.
        let mut seen_st_props: Vec<(String, PropertyStore)> = Vec::new();

        // Phase 5: If `ref_type` is a named type reference (`XsdType::Complex(qname)`), validate
        // QName syntax, resolve its namespace URI, and verify it exists in the schema.
        // Note: `XsdType::Simple` denotes an already-resolved XSD primitive and skips this step;
        // `XsdType::Complex(qname)` covers *both* named `complexType` and named `simpleType`
        // references until resolved against the schema registries below.
        let mut st_chain: Vec<&crate::xsd_ast::XsdNamedSimpleType> = Vec::new();
        if let XsdType::Complex(ref qname) = ref_type {
            // A colon remaining inside `local_name` indicates an invalid double-colon QName
            // (e.g. `foo:bar:baz`), which violates XML Schema `xs:QName` lexical rules.
            if qname.local_name.contains(':') {
                // Reconstruct the full `prefix:local` string for the schema diagnostic.
                let type_str = if let Some(ref p) = qname.prefix {
                    alloc::format!("{}:{}", p, qname.local_name)
                } else {
                    qname.local_name.clone()
                };
                let msg = alloc::format!(
                    "Schema Definition Error: Error loading schema: '{}' is not a valid value for 'QName'",
                    type_str
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
            }
            // Resolve prefixed QNames using the innermost (`rfind`) in-scope namespace binding;
            // unprefixed QNames fall back to explicit `qname.namespace` or the default `xmlns=""`.
            let ns_opt = if let Some(ref p) = qname.prefix {
                // Scan lexical `in_scope_namespaces` in reverse so shadowed bindings match innermost.
                effective_props_ref
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(prefix, _)| prefix == p)
                    .map(|(_, uri)| uri.as_str())
            } else {
                // Unprefixed type reference: use explicit namespace or default `xmlns=""` binding.
                qname.namespace.as_deref().or_else(|| {
                    effective_props_ref
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(prefix, _)| prefix.is_empty())
                        .map(|(_, uri)| uri.as_str())
                })
            };
            // Built-in XSD primitives are lowered to `XsdType::Simple` during parsing; seeing the
            // XSD namespace here means an unknown/unsupported built-in XSD type was referenced.
            if ns_opt == Some("http://www.w3.org/2001/XMLSchema") {
                let type_str = if let Some(ref p) = qname.prefix {
                    alloc::format!("{}:{}", p, qname.local_name)
                } else {
                    qname.local_name.clone()
                };
                // Emit Daffodil-compatible component resolution diagnostic for unknown `xs:*` types.
                let msg = alloc::format!(
                    "Schema Definition Error: Error resolving component '{}' (No type definition found for '{}')",
                    type_str,
                    type_str
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::UnresolvedComponent,
                    &msg,
                ));
            }

            // Probe both named simpleType and named complexType tables using `(ns_opt, local)`.
            let is_st = schema
                .find_named_simple_type(ns_opt, &qname.local_name)
                .is_some();

            let is_ct = schema
                .find_named_complex_type(ns_opt, &qname.local_name)
                .is_some();

            // Every named type reference must resolve to a declared simpleType or complexType.
            if !is_st && !is_ct {
                // Format missing type QName for the error message.
                let type_str = if let Some(ref p) = qname.prefix {
                    alloc::format!("{}:{}", p, qname.local_name)
                } else {
                    qname.local_name.clone()
                };
                let msg = alloc::format!(
                    "Schema Definition Error: No type definition found for '{}'",
                    type_str
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::UnresolvedComponent,
                    &msg,
                ));
            }
        }

        // Phase 6: Walk the `xs:simpleType` restriction chain from most-derived to innermost base
        // simpleType, detecting cycles and verifying every base QName resolves to a simpleType.
        // If `ref_type` names a `complexType` (or is already an `XsdType::Simple` / inline type),
        // `find_named_simple_type` yields `None` and `st_chain` remains empty.
        let mut curr_st: Option<(QName, Option<String>)> = match ref_type {
            XsdType::Complex(qname) => {
                // Re-resolve the initial type QName namespace against `effective_props_ref` so
                // `find_named_simple_type` matches the exact target namespace.
                let resolved_ns = if let Some(ref p) = qname.prefix {
                    // Innermost binding for explicit QName prefix.
                    effective_props_ref
                        .in_scope_namespaces()
                        .iter()
                        .rfind(|(prefix, _)| prefix == p)
                        .map(|(_, uri)| uri.as_str())
                } else {
                    // Explicit namespace or default `xmlns=""` binding when unprefixed.
                    qname.namespace.as_deref().or_else(|| {
                        effective_props_ref
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(prefix, _)| prefix.is_empty())
                            .map(|(_, uri)| uri.as_str())
                    })
                };
                // Attach the resolved namespace URI onto `QName` if found, keeping original
                // prefix for error reporting.
                let resolved_q = match resolved_ns {
                    Some(ns) => {
                        QName::with_namespace(ns, &qname.local_name, qname.prefix.as_deref())
                    }
                    None => qname.clone(),
                };
                Some((resolved_q, qname.prefix.clone()))
            }
            // Built-in `XsdType::Simple` and inline anonymous types have no named simpleType chain.
            _ => None,
        };
        // Parallel list preserving the prefix used on each incoming QName reference for diagnostics.
        let mut st_ref_prefixes: Vec<Option<String>> = Vec::new();
        // Cycle-detection set keyed by `(namespace, local_name)`.
        let mut visited_st: BTreeSet<(Option<String>, String)> = BTreeSet::new();
        while let Some((qname, ref_pfx)) = curr_st {
            // Reset cursor at each iteration; it is only repopulated if this simpleType derives
            // from another named simpleType rather than a built-in XSD primitive.
            curr_st = None;
            let found_st =
                schema.find_named_simple_type(qname.namespace.as_deref(), &qname.local_name);
            if let Some(st) = found_st {
                // Guard against cyclic `<xs:restriction base="...">` graphs before pushing to `st_chain`.
                let st_key = (
                    st.name.namespace.as_deref().map(String::from),
                    st.name.local_name.clone(),
                );
                if !visited_st.insert(st_key) {
                    // Cycle detected: report the offending simpleType name.
                    return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference,
                        &alloc::format!(
                            "Schema Definition Error: Circular simpleType restriction detected for '{}'",
                            st.name.local_name
                        ),
                    ));
                }
                // `st_chain` is ordered from most-derived (`index 0`) to innermost base (`last`).
                // `st_ref_prefixes` stays index-aligned with `st_chain` for diagnostic labels.
                st_chain.push(st);
                st_ref_prefixes.push(ref_pfx);
                // Follow `XsdType::Complex` base references to the next named `xs:simpleType`;
                // `XsdType::Simple` terminates the chain at a built-in XSD primitive.
                if let XsdType::Complex(ref base_q) = st.xsd_type {
                    // Resolve the base type QName using `st.local_props` lexical namespaces.
                    let next_ns = if let Some(ref p) = base_q.prefix {
                        // Look up explicit prefix on the derived simpleType's lexical scope.
                        st.local_props
                            .in_scope_namespaces()
                            .iter()
                            .rfind(|(prefix, _)| prefix == p)
                            .map(|(_, uri)| uri.as_str())
                    } else {
                        // Fall back to explicit namespace or default `xmlns=""` binding.
                        base_q.namespace.as_deref().or_else(|| {
                            st.local_props
                                .in_scope_namespaces()
                                .iter()
                                .rfind(|(prefix, _)| prefix.is_empty())
                                .map(|(_, uri)| uri.as_str())
                        })
                    };
                    // A simpleType may only restrict another named simpleType (or a built-in
                    // primitive represented as `XsdType::Simple`), never a complexType or missing type.
                    if schema
                        .find_named_simple_type(next_ns, &base_q.local_name)
                        .is_none()
                    {
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: SimpleType '{}' references unknown or non-simple base type '{}'",
                                st.name.local_name, base_q.local_name
                            ),
                        ));
                    }
                    // Advance the cursor to the next base `xs:simpleType` in the restriction chain.
                    let next_q = match next_ns {
                        Some(ns) => {
                            QName::with_namespace(ns, &base_q.local_name, base_q.prefix.as_deref())
                        }
                        None => base_q.clone(),
                    };
                    curr_st = Some((next_q, base_q.prefix.clone()));
                }
            }
        }

        // Phase 7: Validate XSD facet restrictions and DFDL §8.1.4 non-overlap across each step
        // of `st_chain` (from outermost derived simpleType toward the innermost base).
        // XSD constraining facets (value bounds, lexical patterns/enums, lengths, digits) may
        // legitimately narrow a base type's facet without violating DFDL's non-overlap rule.
        // Note: `xs:length` is stored under `"xsdLength"` so it never collides with `dfdl:length`.
        let is_xsd_facet = |k: &str| {
            matches!(
                k,
                // Numeric/calendar value range facets
                "minInclusive"
                    | "maxInclusive"
                    | "minExclusive"
                    | "maxExclusive"
                    // Lexical pattern and enumeration facets
                    | "pattern"
                    | "enumeration"
                    // String/hexBinary length facets
                    | "minLength"
                    | "maxLength"
                    // Decimal precision facets and renamed `xs:length`
                    | "totalDigits"
                    | "fractionDigits"
                    | "xsdLength"
            )
        };

        for (st_idx, st) in st_chain.iter().enumerate() {
            // Expand `dfdl:ref` formats on this simpleType's local properties before overlap
            // and `xsdLength` checks.
            let mut resolved_st_local = st.local_props.clone();
            crate::compiler::annotations::resolve_ref_formats(
                &mut resolved_st_local,
                &schema.defined_formats,
            )?;

            // Use the simpleType's own prefix or the referencing QName's prefix for error messages.
            let eff_prefix = st
                .name
                .prefix
                .as_deref()
                .or_else(|| st_ref_prefixes.get(st_idx).and_then(|o| o.as_deref()));
            let st_tag = if let Some(p) = eff_prefix {
                alloc::format!("{}:{}", p, st.name.local_name)
            } else {
                st.name.local_name.clone()
            };

            // XML Schema Part 2 §4.3.5: Any `enumeration` facets declared locally on the element
            // must be a subset of the base simpleType's `enumeration` values when present.
            // Checks `st.local_props` directly (facets live on the simpleType AST node); if
            // `base_enums` is empty, the base type imposes no enumeration constraint to subset.
            let elem_enums: Vec<&str> = elem_direct_props
                .bindings()
                .iter()
                .filter(|b| b.key == "enumeration")
                .map(|b| b.value.as_str())
                .collect();
            if !elem_enums.is_empty() {
                let base_enums: Vec<&str> = st
                    .local_props
                    .bindings()
                    .iter()
                    .filter(|b| b.key == "enumeration")
                    .map(|b| b.value.as_str())
                    .collect();
                if !base_enums.is_empty() {
                    // Verify every local enumeration literal exists in the base type's set.
                    for val in &elem_enums {
                        if !base_enums.contains(val) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Local enumerations must be a subset of base enumerations. Value '{}' on element '{}' is not present in base type '{}'",
                                val, elem_tag, st_tag
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidFacetRestriction,
                                &msg,
                            ));
                        }
                    }
                }
            }

            // XML Schema Part 2 `length-valid-restriction`: If both element and base simpleType
            // declare `xs:length` (`xsdLength`), their values must be identical.
            if let (Some(elem_len), Some(st_len)) = (
                elem_direct_props.get_property("xsdLength"),
                resolved_st_local.get_property("xsdLength"),
            ) {
                // Element-level `xs:length` cannot narrow or widen the base type's `xs:length`.
                if elem_len != st_len {
                    let msg = alloc::format!(
                        "Schema Definition Error: length-valid-restriction: The value of length ('{}') must be = the value of that of the base type ('{}')",
                        elem_len, st_len
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidFacetRestriction,
                        &msg,
                    ));
                }
            }

            // Likewise enforce `length-valid-restriction` between every derived simpleType step
            // already visited and this base simpleType step.
            for (_, prev_props) in &seen_st_props {
                if let (Some(prev_len), Some(st_len)) = (
                    prev_props.get_property("xsdLength"),
                    resolved_st_local.get_property("xsdLength"),
                ) {
                    // Every intermediate derivation step must agree on `xs:length`.
                    if prev_len != st_len {
                        let msg = alloc::format!(
                            "Schema Definition Error: length-valid-restriction: The value of length ('{}') must be = the value of that of the base type ('{}')",
                            prev_len, st_len
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidFacetRestriction,
                            &msg,
                        ));
                    }
                }
            }

            // DFDL §8.1.4: Non-facet DFDL properties on a simpleType cannot overlap with direct
            // properties on the element (or its referenced global element).
            // XSD structural attributes (`ref`, `name`, `type`) and constraining facets are exempt.
            for binding in resolved_st_local.bindings() {
                let k = &binding.key;
                if k == "ref" || k == "name" || k == "type" || is_xsd_facet(k) {
                    continue;
                }
                // Reject any DFDL property present on both element and simpleType.
                if elem_direct_props.get_property(k).is_some() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Overlapping properties: {} overlaps between {} and {}.",
                        k, elem_tag, st_tag
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
            }

            // Enforce variable distinctness and non-overlap between this simpleType step and
            // both the element and all previously processed derived simpleTypes.
            // `seen_st_props` contains every outer derivation step closer to the element.
            check_var_distinctness(&elem_direct_props, &resolved_st_local)?;
            for (prev_tag, prev_props) in &seen_st_props {
                // Ensure `setVariable` / `newVariableInstance` names do not collide across steps.
                check_var_distinctness(prev_props, &resolved_st_local)?;
                for binding in resolved_st_local.bindings() {
                    let k = &binding.key;
                    if k == "ref" || k == "name" || k == "type" || is_xsd_facet(k) {
                        continue;
                    }
                    // Reject duplicate DFDL properties across two simpleTypes in the same chain.
                    if prev_props.get_property(k).is_some() {
                        let msg = alloc::format!(
                            "Schema Definition Error: Overlapping properties: {} overlaps between {} and {}.",
                            k, prev_tag, st_tag
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    }
                }
            }

            // Record this step and merge its local properties excluding any keys already bound
            // directly on the element so element-level facets/properties take precedence.
            seen_st_props.push((st_tag, resolved_st_local.clone()));
            effective_elem_props.try_extend_excluding(&resolved_st_local, &elem_direct_props)?;
        }

        // Phase 8: Merge innermost base simpleType defaults first (GFD.240 §8.1.4 Rule 5:
        // when combining containing-schema `<dfdl:format>` defaults across a simpleType
        // restriction chain, inner wins). `st_chain` is ordered most-derived [0] ->
        // innermost base [last]; iterating in reverse lets innermost defaults win under
        // first-wins `FillMissingExcluding` semantics.
        for st in st_chain.iter().rev() {
            // Expand `dfdl:ref` on each simpleType's precomputed `effective_props` before merging
            // unbound bindings into `effective_elem_props`.
            let mut resolved_st_eff = st.effective_props.clone();
            crate::compiler::annotations::resolve_ref_formats(
                &mut resolved_st_eff,
                &schema.defined_formats,
            )?;
            effective_elem_props
                .try_extend_bindings_excluding(&resolved_st_eff, &elem_direct_props)?;
        }
        // Apply the local/referencing element's resolved properties after simpleType merging.
        effective_elem_props.try_extend(&resolved_elem_props)?;
        // Populate resolved `xs:union` member facet stores if this element or its simpleType
        // chain defines a union (starting at recursion depth 0).
        let resolved_union = Self::collect_union_members(
            schema,
            &effective_elem_props,
            effective_props_ref.in_scope_namespaces(),
            0,
        )?;
        // Attach collected member stores only when non-empty to keep non-union stores lean.
        if !resolved_union.is_empty() {
            effective_elem_props.set_union_members(resolved_union);
        }
        // Validate character entities (e.g. `%NL;`, `%#x0A;`) and term-level `dfdl:assert` /
        // `dfdl:discriminator` annotations, attaching element context to errors if missing.
        effective_elem_props
            .validate_property_entities()
            .map_err(|e| {
                let msg = e.to_string();
                // Avoid duplicating the element name if the inner validator already included it.
                if msg.contains(&elem.name.local_name) {
                    e
                } else {
                    let msg = alloc::format!("{} on element '{}'", msg, elem.name.local_name);
                    e.wrap_message(msg)
                }
            })?;
        crate::compiler::annotations::validate_term_assertions(&effective_elem_props).map_err(
            |e| {
                let msg = e.to_string();
                // Avoid duplicating the element name if the assertion validator already included it.
                if msg.contains(&elem.name.local_name) {
                    e
                } else {
                    let wrapped = alloc::format!("{} on element '{}'", msg, elem.name.local_name);
                    e.wrap_message(wrapped)
                }
            },
        )?;

        // Phase 9: Validate semantic constraints on resolved element-level properties before
        // merging ambient document/parent/global defaults.
        // Only the three canonical DFDL `parseUnparsePolicy` keywords are valid.
        if let Some(policy) = effective_elem_props.get_property("parseUnparsePolicy") {
            // Reject unrecognized `parseUnparsePolicy` strings at compile time.
            if policy != "both" && policy != "parseOnly" && policy != "unparseOnly" {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: Invalid parseUnparsePolicy '{}'",
                        policy
                    ),
                ));
            }
        }

        // Validate `dfdl:layerTransform` (or legacy `dfdl:layer`) is non-empty and registered
        // in the compiler's known layer registry.
        if let Some(layer) = effective_elem_props
            .get_property_or_alternative(PropertyKey::LayerTransform, PropertyKey::Layer)
        {
            // Trim surrounding whitespace before checking emptiness and layer registry lookup.
            let clean_layer = layer.trim();
            if clean_layer.is_empty() {
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                    "Schema Definition Error: layerTransform property cannot be empty",
                ));
            }
            // Reject unknown or unregistered layer transform names.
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

        // DFDL §17: An element cannot simultaneously compute its value on parse and unparse.
        if effective_elem_props
            .get_property("inputValueCalc")
            .is_some()
            && effective_elem_props
                .get_property("outputValueCalc")
                .is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::IncompatiblePropertyForType,
                "Schema Definition Error: Cannot have both dfdl:inputValueCalc and dfdl:outputValueCalc on the same element",
            ));
        }

        // XML Schema Part 2: `maxInclusive` and `maxExclusive` are mutually exclusive facets.
        if effective_elem_props.get_property("maxInclusive").is_some()
            && effective_elem_props.get_property("maxExclusive").is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidFacetRestriction,
                "Schema Definition Error: MaxInclusive and MaxExclusive cannot be specified for the same simple type",
            ));
        }

        // XML Schema Part 2: `minInclusive` and `minExclusive` are mutually exclusive facets.
        if effective_elem_props.get_property("minInclusive").is_some()
            && effective_elem_props.get_property("minExclusive").is_some()
        {
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidFacetRestriction,
                "Schema Definition Error: MinInclusive and MinExclusive cannot be specified for the same simple type",
            ));
        }

        // When both bounds parse as `i128`, ensure `minExclusive <= maxInclusive` (note:
        // non-integer facets such as `xs:decimal` or `xs:dateTime` skip `i128` parsing here and
        // are validated during typed value lowering/evaluation).
        if let (Some(min_ex_str), Some(max_in_str)) = (
            effective_elem_props.get_property("minExclusive"),
            effective_elem_props.get_property("maxInclusive"),
        ) {
            if let (Ok(min_val), Ok(max_val)) =
                (min_ex_str.parse::<i128>(), max_in_str.parse::<i128>())
            {
                // Inverted integer bounds are always unsatisfiable.
                if min_val > max_val {
                    let msg = alloc::format!(
                        "Schema Definition Error: MinExclusive({}) must be less than or equal to MaxInclusive({})",
                        min_ex_str, max_in_str
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidFacetRestriction,
                        &msg,
                    ));
                }
            }
        }

        // Likewise verify `minInclusive <= maxInclusive` for integer-parseable facet bounds.
        if let (Some(min_in_str), Some(max_in_str)) = (
            effective_elem_props.get_property("minInclusive"),
            effective_elem_props.get_property("maxInclusive"),
        ) {
            if let (Ok(min_val), Ok(max_val)) =
                (min_in_str.parse::<i128>(), max_in_str.parse::<i128>())
            {
                // Inverted inclusive integer bounds are always unsatisfiable.
                if min_val > max_val {
                    let msg = alloc::format!(
                        "Schema Definition Error: MinInclusive({}) must be less than or equal to MaxInclusive({}) on element '{}'",
                        min_in_str, max_in_str, elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidFacetRestriction,
                        &msg,
                    ));
                }
            }
        }

        // Phase 10: Merge document-level `dfdl:format`, parent scope, and root `global_format`,
        // then sanitize sequence-only properties and resolve escape schemes.
        // Track document-level defaults in `merged_doc_fmt` so non-root documents can expose
        // their own `effective_doc_format` without pulling in `schema.global_format`.
        let mut merged_doc_fmt = PropertyStore::new();
        if let Some(g) = target_global {
            // Global target inherits its own schema document's default format (if any), using an
            // empty parent store because global declarations sit at top level.
            if let Some(g_doc_fmt) = schema.doc_format_for(&g.properties, &PropertyStore::new()) {
                let resolved_g_fmt: Cow<'_, PropertyStore> =
                    if g_doc_fmt.get_property("ref").is_some() {
                        let mut cloned = g_doc_fmt.clone();
                        crate::compiler::annotations::resolve_ref_formats(
                            &mut cloned,
                            &schema.defined_formats,
                        )?;
                        Cow::Owned(cloned)
                    } else {
                        Cow::Borrowed(g_doc_fmt)
                    };
                effective_elem_props.try_extend(&resolved_g_fmt)?;
                merged_doc_fmt.try_extend(&resolved_g_fmt)?;
            }
        }
        // Apply the local/referencing element's document format before merging `parent_props`.
        if let Some(fmt) = schema.doc_format_for(&elem.properties, parent_props) {
            let resolved_fmt: Cow<'_, PropertyStore> = if fmt.get_property("ref").is_some() {
                let mut cloned = fmt.clone();
                crate::compiler::annotations::resolve_ref_formats(
                    &mut cloned,
                    &schema.defined_formats,
                )?;
                Cow::Owned(cloned)
            } else {
                Cow::Borrowed(fmt)
            };
            effective_elem_props.try_extend(&resolved_fmt)?;
            merged_doc_fmt.try_extend(&resolved_fmt)?;
        }
        // Merge inherited properties from the enclosing lexical parent (sequence/choice/complexType).
        effective_elem_props.try_merge_parent(parent_props)?;
        // Expand any `dfdl:ref` on `schema.global_format` lazily without mutating `schema`.
        let resolved_global_format: Cow<'a, PropertyStore> =
            if schema.global_format.get_property("ref").is_some() {
                // Clone only when the root global format itself references a named format.
                let mut cloned = schema.global_format.clone();
                crate::compiler::annotations::resolve_ref_formats(
                    &mut cloned,
                    &schema.defined_formats,
                )?;
                Cow::Owned(cloned)
            } else {
                // Common case: borrow `schema.global_format` directly with zero allocation.
                Cow::Borrowed(&schema.global_format)
            };
        // Only apply `resolved_global_format` when the element belongs to the root schema document
        // (or when document keys are unset), preventing root defaults from overriding imported
        // sub-schemas that define their own document format.
        // Missing `doc_key` or `root_doc_key` defaults `is_root_doc` to `true` for single-file
        // schemas constructed programmatically without document keys.
        let node_doc_key = effective_props_ref.doc_key_or_inherited(Some(parent_props));
        let is_root_doc = match (node_doc_key, schema.root_doc_key.as_deref()) {
            (Some(k), Some(rk)) => k == rk,
            _ => true,
        };
        if is_root_doc {
            effective_elem_props.try_extend(resolved_global_format.as_ref())?;
        }
        // Sequence-specific properties (DFDL §7.1) do not apply to elements and must not be inherited
        // Strip all four sequence-scoped properties inherited from enclosing `<xs:sequence>` scopes.
        effective_elem_props.remove_property("separator");
        effective_elem_props.remove_property("separatorPosition");
        effective_elem_props.remove_property("separatorSuppressionPolicy");
        effective_elem_props.remove_property("sequenceKind");
        // Ensure `nillable="true"` is visible in the property store if either ref or global is nillable.
        if is_nillable {
            effective_elem_props.set_property("nillable", "true")?;
        }
        // Backfill `initiator`/`terminator` from `resolved_global_format` for root-doc elements
        // if still unset after merging parent/document properties.
        if is_root_doc {
            // Only populate `initiator` if no closer scope already bound it.
            if effective_elem_props.get_property("initiator").is_none() {
                if let Some(init) = resolved_global_format.get_property("initiator") {
                    effective_elem_props.set_property("initiator", init)?;
                }
            }
            // Only populate `terminator` if no closer scope already bound it.
            if effective_elem_props.get_property("terminator").is_none() {
                if let Some(term) = resolved_global_format.get_property("terminator") {
                    effective_elem_props.set_property("terminator", term)?;
                }
            }
        }
        // Resolve `dfdl:escapeSchemeRef` against defined escape schemes and reject conflicts
        // between escape characters/blocks and framing delimiters (DFDL §7.5 / §13.2).
        crate::compiler::annotations::resolve_escape_scheme_ref(
            &mut effective_elem_props,
            &schema.defined_escape_schemes,
        )?;
        crate::compiler::annotations::validate_escape_delimiter_conflict(
            &effective_elem_props,
            parent_props,
        )?;

        // Sample `elem_has_direct_calendar_pattern` from `elem_direct_props` (before document,
        // parent, or global defaults were merged) so callers know whether the element explicitly
        // declared a `calendarPattern`.
        let elem_has_direct_calendar_pattern =
            elem_direct_props.get_property("calendarPattern").is_some();
        // Return the borrowed/owned root global format for root-document elements, or the
        // document-local merged format for imported/included elements.
        let effective_doc_format = if is_root_doc {
            resolved_global_format
        } else {
            Cow::Owned(merged_doc_fmt)
        };

        // Package resolved element metadata for downstream simple/complex lowering.
        Ok(ResolvedElementMeta {
            // Whether this element particle originated from `xs:element/@ref`.
            is_ref,
            // Target global `<xs:element>` when `is_ref` is true.
            target_global,
            // Effective `XsdType` (resolved from global target when `is_ref`).
            ref_type,
            // Effective `default`/`fixed` value string if specified.
            ref_default,
            // Logical OR of ref and global `nillable` flags.
            is_nillable,
            // Primary property store carrying in-scope namespaces and `doc_key`.
            effective_props_ref,
            // Fully merged, validated, and sanitized DFDL/XSD property store.
            effective_elem_props,
            // Effective document-level `dfdl:format` defaults for this element.
            effective_doc_format,
            // Whether `calendarPattern` was directly declared on the element/global target.
            elem_has_direct_calendar_pattern,
            // Non-fatal appinfo diagnostics gathered in initial scope.
            warnings,
        })
    }

    /// Recursively collects XSD facet `PropertyStore`s for `xs:union` member simpleTypes.
    ///
    /// Handles both inline anonymous `<xs:simpleType>` union members (`store.union_members()`)
    /// and named QNames listed in `xs:union/@memberTypes`. For each named member type, walks up
    /// to 16 restriction hops to flatten its inherited facets, and recurses up to `depth < 8`
    /// for nested unions. Members that neither contain nested unions nor carry any XSD
    /// constraining facets (such as bare built-in primitives) are omitted.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled schema used to look up named member simpleTypes.
    /// * `store` - Source `PropertyStore` potentially carrying inline union members or
    ///   `union_member_types` metadata.
    /// * `ns_bindings` - In-scope `(prefix, uri)` namespace bindings used to resolve QNames in
    ///   `memberTypes`.
    /// * `depth` - 0-based union nesting depth; recursion stops cleanly when `depth >= 8`.
    ///
    /// # Returns
    ///
    /// Returns a `Vec<PropertyStore>` representing the flattened member facet stores for this
    /// union, preserving declaration order.
    ///
    /// # Errors
    ///
    /// Propagates errors from `PropertyStore::try_extend` when merging member restriction chains.
    ///
    /// # Flattening Limits
    ///
    /// - Union recursion depth is capped at `depth < 8`.
    /// - Each named `memberTypes` restriction chain is walked up to `16` hops.
    /// - Unconstrained built-in primitives (no nested union and no XSD facets) are filtered out.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) — Simple Types and Unions
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — `xs:union` and constraining facets
    pub(super) fn collect_union_members(
        schema: &XsdSchema,
        store: &PropertyStore,
        ns_bindings: &[(String, String)],
        depth: usize,
    ) -> DFDLResult<Vec<PropertyStore>> {
        // Bound union recursion depth to guard against pathological or cyclic union graphs.
        // Depth 0 corresponds to the top-level `<xs:union>`; up to 8 nested levels are expanded.
        if depth >= 8 {
            return Ok(Vec::new());
        }
        let mut out: Vec<PropertyStore> = Vec::new();
        // First collect any inline anonymous `<xs:simpleType>` members, recursively expanding
        // nested unions within each member.
        for inline_member in store.union_members() {
            let mut m = inline_member.clone();
            let sub = Self::collect_union_members(
                schema,
                &m,
                m.in_scope_namespaces(),
                depth.saturating_add(1),
            )?;
            // Attach resolved nested union members back onto the cloned inline store.
            if !sub.is_empty() {
                m.set_union_members(sub);
            }
            out.push(m);
        }
        // Next resolve whitespace-separated QNames from `xs:union/@memberTypes`.
        if let Some(member_types) = store.meta().union_member_types.as_deref() {
            for token in member_types.split_whitespace() {
                // Parse each space-separated QName token from `xs:union/@memberTypes`.
                let parsed = QName::parse(token);
                // Resolve QName prefix against caller-supplied `ns_bindings` followed by the
                // union store's own namespaces (`rfind` picks the innermost binding).
                let resolved_ns = parsed.prefix.as_deref().and_then(|p| {
                    ns_bindings
                        .iter()
                        .chain(store.in_scope_namespaces().iter())
                        .rfind(|(pfx, _)| pfx == p)
                        .map(|(_, uri)| uri.as_str())
                });
                let mut member_store = PropertyStore::new();
                let mut nested_union_stores: Vec<PropertyStore> = Vec::new();
                let mut curr_ns = resolved_ns;
                let mut curr_local = parsed.local_name.clone();
                let mut hops = 0usize;
                // Flatten up to 16 restriction hops for each named union member type.
                while hops < 16 {
                    hops = hops.saturating_add(1);
                    // Stop walking if the QName refers to a built-in XSD primitive or missing type.
                    let Some(st) = schema.find_named_simple_type(curr_ns, &curr_local) else {
                        break;
                    };
                    // Merge this restriction step's local facets/properties outer-to-inner.
                    member_store.try_extend(&st.local_props)?;
                    // If this restriction step itself defines a nested `xs:union`, expand it
                    // recursively and attach its member stores.
                    if !st.local_props.union_members().is_empty()
                        || st.local_props.meta().union_member_types.is_some()
                    {
                        let resolved_sub = Self::collect_union_members(
                            schema,
                            &st.local_props,
                            st.local_props.in_scope_namespaces(),
                            depth.saturating_add(1),
                        )?;
                        nested_union_stores.extend(resolved_sub);
                    }
                    // Continue walking to the base simpleType if derived from another named type;
                    // `XsdType::Simple` terminates the chain at a built-in XSD primitive.
                    if let XsdType::Complex(ref base_q) = st.xsd_type {
                        // Resolve the base type's prefix against `ns_bindings` + this step's scope.
                        curr_ns = base_q.prefix.as_deref().and_then(|p| {
                            ns_bindings
                                .iter()
                                .chain(st.local_props.in_scope_namespaces().iter())
                                .rfind(|(pfx, _)| pfx == p)
                                .map(|(_, uri)| uri.as_str())
                        });
                        curr_local = base_q.local_name.clone();
                    } else {
                        // Reached built-in primitive base type; stop chain traversal.
                        break;
                    }
                }
                // Preserve any nested union branches flattened along this member's chain.
                if !nested_union_stores.is_empty() {
                    member_store.set_union_members(nested_union_stores);
                }
                // Skip members that carry neither nested unions nor any XSD constraining facets
                // (e.g. unresolved or unconstrained built-in primitives).
                if member_store.union_members().is_empty()
                    && !member_store.bindings().iter().any(|b| {
                        matches!(
                            b.key.as_str(),
                            // Value range facets
                            "minInclusive"
                                | "maxInclusive"
                                | "minExclusive"
                                | "maxExclusive"
                                // Lexical / enumeration facets
                                | "pattern"
                                | "enumeration"
                                // Length and digit precision facets
                                | "minLength"
                                | "maxLength"
                                | "xsdLength"
                                | "totalDigits"
                                | "fractionDigits"
                        )
                    })
                {
                    continue;
                }
                // Retain member store because it carries active facets or nested union members.
                out.push(member_store);
            }
        }
        Ok(out)
    }
}
