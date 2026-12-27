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
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

// Core DFDL error, property store, IR descriptor, and QName types.
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::properties::{PropertyScope, PropertyStore};
use dfdl_sir::common::PrefixLengthDescriptor;
use dfdl_sir::types::{
    BinaryNumberRep, LengthUnits, Representation, TextJustification, TextPadKind,
};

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
    pub is_ref: bool,
    /// Borrowed reference to the resolved global `<xs:element>` declaration in
    /// `XsdSchema::top_level_elements` when `is_ref` is `true`; `None` for non-reference elements.
    pub target_global: Option<&'a XsdElement>,
    /// Effective `XsdType` of the element: the global target's `elem_type` when `is_ref` is
    /// `true`, or the element's own `elem_type` otherwise.
    pub ref_type: &'a XsdType,
    /// Effective XSD `default` or `fixed` lexical value resolved in precedence order:
    /// target global `default` -> target global `fixed` -> referencing element `default` ->
    /// referencing element `fixed` (or only local `default` -> `fixed` when not a ref).
    pub ref_default: Option<String>,
    /// Effective nillable flag (`true` if either the referencing particle or the target global
    /// declaration sets `nillable="true"`).
    pub is_nillable: bool,
    /// Property store carrying the primary namespace and `doc_key` context for the element:
    /// points to `target_global.properties` when referencing a global element, or `elem.properties`
    /// otherwise.
    pub effective_props_ref: &'a PropertyStore,
    /// Fully merged, validated, and inherited DFDL/XSD `PropertyStore` for the element, with
    /// format references expanded, escape schemes resolved, sequence-only properties removed,
    /// and union member facets attached.
    pub effective_elem_props: PropertyStore,
    /// Effective document-level `dfdl:format` defaults applicable to this element: borrows
    /// `schema.global_format` (or owns a ref-expanded clone) when the element belongs to the
    /// root schema document, or owns the merged document-local format stores otherwise.
    pub effective_doc_format: Cow<'a, PropertyStore>,
    /// `true` if `dfdl:calendarPattern` was explicitly set directly on the element, its global
    /// reference target, or an expanded `dfdl:ref` thereon (before merging `dfdl:format` defaults
    /// or parent container properties).
    pub elem_has_direct_calendar_pattern: bool,
    /// Non-fatal compiler warnings collected from `xs:appinfo` DFDL annotations on the element
    /// or its referenced global declaration (for example, deprecated properties or warning
    /// escalation checks).
    pub warnings: Vec<String>,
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
        self.resolve_ref_formats(&mut resolved_elem_props, &schema.defined_formats)?;

        if let Some(g) = target_global {
            let mut g_props = g.properties.clone();
            // Expand `dfdl:ref` on the global element declaration as well before overlap checks.
            self.resolve_ref_formats(&mut g_props, &schema.defined_formats)?;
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
            self.resolve_ref_formats(&mut resolved_st_local, &schema.defined_formats)?;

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
            self.resolve_ref_formats(&mut resolved_st_eff, &schema.defined_formats)?;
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
        Self::validate_term_assertions(&effective_elem_props).map_err(|e| {
            let msg = e.to_string();
            // Avoid duplicating the element name if the assertion validator already included it.
            if msg.contains(&elem.name.local_name) {
                e
            } else {
                let wrapped = alloc::format!("{} on element '{}'", msg, elem.name.local_name);
                e.wrap_message(wrapped)
            }
        })?;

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
                        self.resolve_ref_formats(&mut cloned, &schema.defined_formats)?;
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
                self.resolve_ref_formats(&mut cloned, &schema.defined_formats)?;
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
                self.resolve_ref_formats(&mut cloned, &schema.defined_formats)?;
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
        self.resolve_escape_scheme_ref(&mut effective_elem_props, &schema.defined_escape_schemes)?;
        Self::validate_escape_delimiter_conflict(&effective_elem_props, parent_props)?;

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

    /// Resolves an explicit `dfdl:prefixLengthType` into a compiled [`PrefixLengthDescriptor`].
    ///
    /// Entry point for prefixed-length resolution on elements with `dfdl:lengthKind="prefixed"`.
    /// Initializes an empty cycle-detection trail (`visited_plts`) and starts recursive
    /// resolution at `depth = 0` via `resolve_prefix_length_descriptor_with_depth`.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled schema containing named `xs:simpleType` definitions, `dfdl:format`
    ///   definitions, and target namespace context.
    /// * `elem` - Host `<xs:element>` AST node whose length is prefixed.
    /// * `effective_elem_props` - Resolved DFDL `PropertyStore` for `elem`.
    /// * `resolved_global_format` - Ref-expanded root `dfdl:format` defaults for the schema.
    ///
    /// # Returns
    ///
    /// Returns `Ok(Some(descriptor))` when `lengthKind="prefixed"` (and `inputValueCalc` is not
    /// set), or `Ok(None)` otherwise.
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLErrorKind::SchemaDefinition` emitted by
    /// `resolve_prefix_length_descriptor_with_depth`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `lengthKind='prefixed'`
    pub(super) fn resolve_prefix_length_descriptor(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        effective_elem_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
    ) -> DFDLResult<Option<PrefixLengthDescriptor>> {
        // Track visited `(namespace, local_name)` pairs across recursive `prefixLengthType` hops.
        let mut visited_plts = Vec::new();
        self.resolve_prefix_length_descriptor_with_depth(
            schema,
            elem,
            effective_elem_props,
            resolved_global_format,
            0,
            &mut visited_plts,
        )
    }

    /// Recursively resolves and validates a `dfdl:prefixLengthType` up to one nested prefixed hop.
    ///
    /// Handles both user-defined named `<xs:simpleType>` restriction chains (including a single
    /// level of nested `lengthKind="prefixed"` when `depth == 0`) and built-in XSD integer types
    /// (such as `xs:unsignedShort` or `xs:int`).
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled schema context used to look up named simpleTypes and formats.
    /// * `elem` - Host `<xs:element>` being lowered (used for error diagnostics and unit checks).
    /// * `effective_elem_props` - Property store of the current prefixed item (either the host
    ///   element at `depth == 0` or the outer `prefixLengthType` at `depth == 1`).
    /// * `resolved_global_format` - Ref-expanded schema root `dfdl:format` store.
    /// * `depth` - 0-based nesting depth; `depth >= 1` forbids further `lengthKind="prefixed"`.
    /// * `visited_plts` - Mutable cycle-detection stack of resolved `(namespace, local_name)` keys.
    ///
    /// # Returns
    ///
    /// Returns `Ok(None)` if `lengthKind != "prefixed"` or `inputValueCalc` is set; otherwise
    /// returns `Ok(Some(PrefixLengthDescriptor))` describing the binary/text prefix integer.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - `dfdl:prefixLengthType` is missing, uses an undeclared prefix, or forms a cycle.
    /// - The target type is not a valid integer simpleType (rejecting `xs:decimal` and non-numeric
    ///   primitives) or has a circular/unknown simpleType derivation chain.
    /// - Overlapping non-facet properties occur along the simpleType derivation chain.
    /// - The `prefixLengthType` declares forbidden annotations/properties (`dfdl:assert`,
    ///   `dfdl:discriminator`, `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, `dfdl:setVariable`,
    ///   `dfdl:newVariableInstance`, non-empty `initiator`/`terminator`, `alignment` other than
    ///   `1`/`implicit`, non-zero `leadingSkip`/`trailingSkip`, expression-valued `dfdl:length`,
    ///   or `lengthKind` in `{delimited, endOfParent, pattern}`).
    /// - `depth >= 1` and the nested `prefixLengthType` also specifies `lengthKind="prefixed"`.
    /// - `prefixIncludesPrefixLength="yes"` and the element's `lengthUnits` differs from the
    ///   prefix type's `lengthUnits`.
    /// - Binary bit length falls outside the valid integer bit width (`1..=8`, `1..=16`, `1..=32`,
    ///   `1..=64`), or text alignment in bits is not a multiple of the encoding character width.
    ///
    /// # Allowed & Forbidden Properties (`prefixLengthType`)
    ///
    /// - **Allowed `lengthKind`**: `"implicit"`, `"explicit"` (with literal `dfdl:length`), and
    ///   `"prefixed"` (at `depth == 0` only, capped at 1 nested hop).
    /// - **Forbidden `lengthKind`**: `"delimited"`, `"endOfParent"`, `"pattern"`, and nested
    ///   `"prefixed"` at `depth >= 1`.
    /// - **Forbidden Annotations**: `dfdl:assert`, `dfdl:discriminator`, `dfdl:setVariable`,
    ///   `dfdl:newVariableInstance`.
    /// - **Forbidden Properties**: `dfdl:inputValueCalc`, `dfdl:outputValueCalc`, non-empty
    ///   `dfdl:initiator`/`dfdl:terminator`, `dfdl:alignment` other than `"1"`/`"implicit"`,
    ///   non-zero `dfdl:leadingSkip`/`dfdl:trailingSkip`, and expression-valued `dfdl:length`.
    ///
    /// # Termination & Cycle Guarantees
    ///
    /// - `visited_plts` tracks `(namespace, local_name)` across `prefixLengthType` hops so cycles
    ///   terminate immediately with a `SchemaDefinition` error.
    /// - `visited` inside the `simpleType` loop tracks `(namespace, local_name)` across
    ///   `<xs:restriction>` hops so cyclic type derivations never loop infinitely.
    /// - `depth` enforces at most `MAX_PREFIX_LENGTH_NESTING_DEPTH` nested `lengthKind="prefixed"` hops.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType` and `prefixIncludesPrefixLength`
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) — Alignment and encoding unit divisibility
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Length kinds and units
    /// - [DFDL 1.0 §8.1.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570099) — Simple-type property non-overlap
    fn resolve_prefix_length_descriptor_with_depth(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        effective_elem_props: &PropertyStore,
        resolved_global_format: &PropertyStore,
        depth: usize,
        visited_plts: &mut Vec<(Option<String>, String)>,
    ) -> DFDLResult<Option<PrefixLengthDescriptor>> {
        // Only physical elements with `lengthKind="prefixed"` carry a prefix length field;
        // `inputValueCalc` elements are virtual and never read from the bitstream.
        // Short-circuiting before checking `prefixLengthType` avoids false errors on virtual
        // elements inheriting `lengthKind="prefixed"` from a format default.
        if effective_elem_props.get_property("lengthKind") != Some("prefixed")
            || effective_elem_props
                .get_property("inputValueCalc")
                .is_some()
        {
            return Ok(None);
        }
        // `dfdl:prefixLengthType` is mandatory whenever `lengthKind="prefixed"`.
        let Some(plt) = effective_elem_props
            .get_property("prefixLengthType")
            .map(String::from)
        else {
            // Emit schema definition error naming the host element lacking `prefixLengthType`.
            let msg = alloc::format!(
                "Schema Definition Error: Property dfdl:prefixLengthType is required when dfdl:lengthKind='prefixed' on element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
        };
        {
            // Parse `prefixLengthType` QName and resolve its namespace URI from in-scope
            // namespace bindings (prefixed) or default/target namespace fallbacks (unprefixed).
            let parsed_plt = QName::parse(&plt);
            let clean_plt = parsed_plt.local_name.as_str();
            let plt_ns_opt = if let Some(ref p) = parsed_plt.prefix {
                // Use `rfind` so the innermost lexical `xmlns:p` binding shadows outer ones.
                let uri = effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx == p)
                    .map(|(_, uri)| uri.as_str());
                // An explicit prefix with no matching `xmlns` declaration is a schema error.
                if uri.is_none() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Undeclared namespace prefix '{}' in dfdl:prefixLengthType '{}'",
                        p, plt
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml, &msg));
                }
                uri
            } else {
                // Unprefixed `prefixLengthType` walks a 4-tier fallback:
                // 1) default `xmlns="..."` in scope, 2) store's `target_ns`,
                // 3) host element's namespace, 4) schema-level `target_namespace`.
                effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(pfx, _)| pfx.is_empty())
                    .map(|(_, uri)| uri.as_str())
                    .or_else(|| effective_elem_props.meta().target_ns.as_deref())
                    .or(elem.name.namespace.as_deref())
                    .or(schema.target_namespace.as_deref())
            };
            // Detect direct or indirect cycles (e.g. type A's prefixLengthType is A or B -> A).
            // Record the resolved `(namespace, local_name)` key before recursing.
            let plt_visit_key = (plt_ns_opt.map(String::from), String::from(clean_plt));
            if visited_plts.contains(&plt_visit_key) {
                let msg = alloc::format!(
                    "Schema Definition Error: Circular prefixLengthType reference '{}' on element '{}'",
                    plt, elem.name.local_name
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference, &msg));
            }
            visited_plts.push(plt_visit_key);
            let is_xsd_builtin_ns = plt_ns_opt == Some("http://www.w3.org/2001/XMLSchema");
            // Built-in XSD integer types permitted directly as `prefixLengthType` per DFDL §12.3.4
            // (signed/unsigned fixed-width integers plus `integer` and `nonNegativeInteger`).
            let is_builtin_int = |local: &str| {
                matches!(
                    local,
                    "byte"
                        | "unsignedByte"
                        | "short"
                        | "unsignedShort"
                        | "int"
                        | "unsignedInt"
                        | "long"
                        | "unsignedLong"
                        | "integer"
                        | "nonNegativeInteger"
                )
            };
            // Primitive `DfdlSimpleType` variants allowed as the base of a user-defined
            // `prefixLengthType` (note: `Decimal` is included here because some integer subtypes
            // lower via `Decimal`, and raw `xs:decimal` is rejected separately via `xsd_raw_type`).
            let is_valid_int_simple = |prim: DfdlSimpleType| {
                matches!(
                    prim,
                    DfdlSimpleType::Byte
                        | DfdlSimpleType::UnsignedByte
                        | DfdlSimpleType::Short
                        | DfdlSimpleType::UnsignedShort
                        | DfdlSimpleType::Int
                        | DfdlSimpleType::UnsignedInt
                        | DfdlSimpleType::Long
                        | DfdlSimpleType::UnsignedLong
                        | DfdlSimpleType::Decimal
                        | DfdlSimpleType::Integer
                        | DfdlSimpleType::NonNegativeInteger
                )
            };
            // Look up user-defined simpleTypes (falling back to local-name lookup only when
            // unprefixed and not explicitly in the XML Schema built-in namespace).
            let plt_st_opt = if is_xsd_builtin_ns {
                None
            } else {
                schema
                    .find_named_simple_type(plt_ns_opt, &parsed_plt.local_name)
                    .or_else(|| {
                        // Only attempt prefixless local-name fallback when no prefix was written.
                        if parsed_plt.prefix.is_none() {
                            schema.find_named_simple_type_by_local(&parsed_plt.local_name)
                        } else {
                            None
                        }
                    })
            };
            // Reject unknown named simpleTypes and non-integer XSD built-ins (e.g. `xs:string`).
            if (is_xsd_builtin_ns && !is_builtin_int(&parsed_plt.local_name))
                || (!is_xsd_builtin_ns && plt_st_opt.is_none())
            {
                let msg = alloc::format!(
                    "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                    plt
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            if let Some(first_plt_st) = plt_st_opt {
                // Walk the user-defined `xs:simpleType` restriction chain from derived to base,
                // merging local and effective properties and validating DFDL §12.3.4 constraints.
                // `merged_chain_props` accumulates effective defaults; `merged_chain_local_props`
                // accumulates only direct simpleType properties/facets.
                let mut merged_chain_props = PropertyStore::new();
                let mut merged_chain_local_props = PropertyStore::new();
                let mut visited = alloc::collections::BTreeSet::new();
                let mut seen_chain_levels: Vec<(String, PropertyStore)> = Vec::new();
                let mut curr_st = first_plt_st;
                let st_type: XsdType;
                loop {
                    // Reject cyclic `xs:simpleType` derivations within `prefixLengthType`.
                    let visit_key = (
                        curr_st.name.namespace.as_deref(),
                        curr_st.name.local_name.as_str(),
                    );
                    if !visited.insert(visit_key) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Circular simpleType derivation in dfdl:prefixLengthType '{}'",
                            plt
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference, &msg));
                    }
                    // Expand `dfdl:ref` formats on this restriction step before overlap checks.
                    let mut simple_type_props = curr_st.local_props.clone();
                    self.resolve_ref_formats(&mut simple_type_props, &schema.defined_formats)?;
                    // Enforce DFDL §8.1.4 non-overlap of non-facet properties across every step
                    // of the `prefixLengthType` simpleType chain.
                    for (prev_name, prev_props) in &seen_chain_levels {
                        for b in simple_type_props.bindings() {
                            let k = b.key.as_str();
                            // Exempt XSD structural attributes and constraining facets from overlap.
                            if matches!(
                                k,
                                "ref"
                                    | "name"
                                    | "type"
                                    | "minInclusive"
                                    | "maxInclusive"
                                    | "minExclusive"
                                    | "maxExclusive"
                                    | "pattern"
                                    | "enumeration"
                                    | "minLength"
                                    | "maxLength"
                                    | "totalDigits"
                                    | "fractionDigits"
                                    | "xsdLength"
                            ) {
                                continue;
                            }
                            if prev_props.get_property(k).is_some() {
                                // Emit overlapping property diagnostic naming both simpleTypes.
                                let msg = alloc::format!(
                                    "Schema Definition Error: Overlapping properties in dfdl:prefixLengthType '{}': {} overlaps between {} and {}",
                                    plt, k, prev_name, curr_st.name.local_name
                                );
                                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                            }
                        }
                    }
                    // Record this level before advancing to its base simpleType.
                    seen_chain_levels
                        .push((curr_st.name.local_name.clone(), simple_type_props.clone()));
                    // DFDL §12.3.4: A `prefixLengthType` simpleType may not contain statement
                    // annotations (`assert`, `discriminator`, `setVariable`, `newVariableInstance`)
                    // or `inputValueCalc`.
                    if simple_type_props.has_asserts() || simple_type_props.discriminator_count > 0
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: prefixLengthType '{}' specifies one or more statement annotations: dfdl:assert",
                            plt
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    }
                    // `inputValueCalc` is checked locally here (and again on `resolved_st` below)
                    // so errors on a specific restriction step are caught immediately.
                    if simple_type_props.get_property("inputValueCalc").is_some() {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:inputValueCalc",
                            plt
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                    // Variable bindings/instances cannot execute inside a prefix length field.
                    if !simple_type_props.set_variables().is_empty()
                        || !simple_type_props.new_variable_instances().is_empty()
                    {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot contain dfdl:setVariable or dfdl:newVariableInstance annotations",
                            plt
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                    // Accumulate local and effective properties along the chain (derived-first
                    // `try_extend` keeps the more-derived value if a facet is narrowed).
                    merged_chain_local_props.try_extend(&simple_type_props)?;
                    let mut step_eff = curr_st.effective_props.clone();
                    self.resolve_ref_formats(&mut step_eff, &schema.defined_formats)?;
                    merged_chain_props.try_extend(&step_eff)?;
                    match &curr_st.xsd_type {
                        XsdType::Simple(prim) => {
                            // `xs:decimal` maps to `DfdlSimpleType::Decimal` in some paths, so
                            // explicitly reject raw `decimal` because it is not an `xs:integer`.
                            if simple_type_props.meta().xsd_raw_type.as_deref() == Some("decimal") {
                                let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:prefixLengthType '{}' has type xs:decimal which is not a subtype of xs:integer",
                                    plt
                                );
                                return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                            }
                            // Reject non-integer primitives (e.g. `xs:string`, `xs:float`, `xs:date`).
                            if !is_valid_int_simple(*prim) {
                                let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                                    plt
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidPropertyValue,
                                    &msg,
                                ));
                            }
                            // Reached the primitive root of the restriction chain; exit loop.
                            st_type = XsdType::Simple(*prim);
                            break;
                        }
                        XsdType::Complex(base_q) => {
                            // Resolve base QName namespace against `effective_props` (prefixed) or
                            // `local_props` / type / schema target namespace (unprefixed).
                            let next_ns = if let Some(ref p) = base_q.prefix {
                                curr_st
                                    .effective_props
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(pfx, _)| pfx == p)
                                    .map(|(_, uri)| uri.as_str())
                            } else {
                                curr_st
                                    .local_props
                                    .in_scope_namespaces()
                                    .iter()
                                    .rfind(|(pfx, _)| pfx.is_empty())
                                    .map(|(_, uri)| uri.as_str())
                                    .or(curr_st.name.namespace.as_deref())
                                    .or(schema.target_namespace.as_deref())
                            };
                            // Look up the base named simpleType; unprefixed names fall back to
                            // local-name matching across the schema.
                            let next_st_opt = schema
                                .find_named_simple_type(next_ns, &base_q.local_name)
                                .or_else(|| {
                                    // Unprefixed base types may match across namespaces by local name.
                                    if base_q.prefix.is_none() {
                                        schema.find_named_simple_type_by_local(&base_q.local_name)
                                    } else {
                                        None
                                    }
                                });
                            if let Some(next_st) = next_st_opt {
                                // Advance traversal cursor to the parent simpleType.
                                curr_st = next_st;
                            } else {
                                let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:prefixLengthType '{}' references unknown base simpleType '{}'",
                                    plt, base_q.local_name
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidPropertyValue,
                                    &msg,
                                ));
                            }
                        }
                        // Any other XSD type variant (e.g. inline complexType) cannot serve as
                        // a `prefixLengthType` base.
                        _ => {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:prefixLengthType '{}' must be a simpleType (must be xs:unsignedLong or xs:long or a subtype of those)",
                                plt
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                }
                // Bind local and primitive-type results for post-loop validation and descriptor assembly.
                let simple_type_props = &merged_chain_local_props;
                let st_type = &st_type;
                let mut resolved_st = merged_chain_props;
                // Inherit document-level `dfdl:format` defaults (or root `global_format` when
                // the simpleType resides in the root document or has no document key).
                // Passing an empty parent `PropertyStore` prevents host-element container
                // properties from leaking into the global simpleType definition.
                if let Some(st_doc_fmt) =
                    schema.doc_format_for(&first_plt_st.local_props, &PropertyStore::new())
                {
                    // Apply the simpleType's own document-level default format store.
                    resolved_st.try_extend(st_doc_fmt)?;
                } else if first_plt_st
                    .local_props
                    .meta()
                    .doc_key
                    .as_deref()
                    .is_none_or(|k| schema.root_doc_key.as_deref() == Some(k))
                {
                    // SimpleTypes in the root document (or without a doc_key) inherit `global_format`.
                    resolved_st.try_extend(resolved_global_format)?;
                }
                // GFD.240 §8.2 / §10: validate `prefixLengthType` as a complete global simpleType
                // when `StrictDfdl10` is active.
                if self.missing_property_policy
                    == crate::compiler::MissingPropertyPolicy::StrictDfdl10
                {
                    if let XsdType::Simple(prim_st) = *st_type {
                        let plt_resolved = resolved_st
                            .to_resolved_properties_with_limits(None, &self.resource_limits())?;
                        self.validate_strict_required_simple_type_properties(
                            "prefixLengthType",
                            &plt,
                            prim_st,
                            &plt_resolved,
                        )?;
                    }
                }
                // Validate `lengthKind` restrictions on `prefixLengthType`: delimited,
                // endOfParent, and pattern are disallowed, and nested `prefixed` is capped at 1 hop.
                let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
                if matches!(len_kind, "delimited" | "endOfParent" | "pattern") {
                    // Variable-length delimiter/regex prefix types are forbidden by DFDL §12.3.4.
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:lengthKind='{}'",
                        plt, len_kind
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidRegex, &msg));
                }
                // Bounded nested `lengthKind="prefixed"` indirections (GFD.240 §12.3.4).
                const MAX_PREFIX_LENGTH_NESTING_DEPTH: usize = 8;
                if len_kind == "prefixed" && depth >= MAX_PREFIX_LENGTH_NESTING_DEPTH {
                    let msg = alloc::format!(
                        "Schema Definition Error: Nested dfdl:lengthKind=\"prefixed\" exceeds maximum nesting depth {} for prefixLengthType '{}'",
                        MAX_PREFIX_LENGTH_NESTING_DEPTH,
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Explicit lengthKind requires a literal (non-expression) `dfdl:length` value.
                if len_kind == "explicit" && resolved_st.get_property("length").is_none() {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' with dfdl:lengthKind='explicit' must define dfdl:length",
                        plt
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
                // DFDL §12.3.4 forbids expression-valued `dfdl:length` on a `prefixLengthType`
                // because the prefix size must be statically known or implicit.
                if let Some(len_expr) = resolved_st.get_property("length") {
                    match dfdl_core::expr::PropertySyntax::parse(len_expr) {
                        // Dynamic `{ ... }` expressions are disallowed for prefix lengths.
                        dfdl_core::expr::PropertySyntax::Expression(_) => {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:prefixLengthType '{}' cannot have dfdl:length as an expression",
                                plt
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::IncompatiblePropertyForType,
                                &msg,
                            ));
                        }
                        // Malformed `{ ...` without closing brace surfaces syntax error.
                        dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                            return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                        }
                        // Static numeric literal is valid and validated below.
                        dfdl_core::expr::PropertySyntax::Literal(_) => {}
                    }
                }
                // Reject calculated-value properties, delimiters, non-trivial alignment, and
                // leading/trailing skips on `prefixLengthType` per DFDL §12.3.4.
                // Check both `simple_type_props` and `resolved_st` so inherited format defaults
                // cannot introduce forbidden properties silently.
                if simple_type_props.get_property("outputValueCalc").is_some()
                    || resolved_st.get_property("outputValueCalc").is_some()
                {
                    // Calculated output values cannot be used as length prefixes.
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:outputValueCalc",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                if simple_type_props.get_property("inputValueCalc").is_some()
                    || resolved_st.get_property("inputValueCalc").is_some()
                {
                    // Calculated input values cannot be read as physical prefix integers.
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:inputValueCalc",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Check both local and inherited `initiator` / `terminator` (`""` is allowed).
                if simple_type_props
                    .get_property_or_inherited(PropertyKey::Initiator, Some(&resolved_st))
                    .is_some_and(|v| !v.is_empty())
                {
                    // Framing initiators on the prefix type itself are prohibited.
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:initiator",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                if simple_type_props
                    .get_property_or_inherited(PropertyKey::Terminator, Some(&resolved_st))
                    .is_some_and(|v| !v.is_empty())
                {
                    // Framing terminators on the prefix type itself are prohibited.
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:terminator",
                        plt
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Only `1` (1-unit alignment) or `implicit` alignment is permitted on prefix types.
                if let Some(align_v) = simple_type_props
                    .get_property_or_inherited(PropertyKey::Alignment, Some(&resolved_st))
                {
                    // Alignment > 1 unit before the prefix length field is disallowed.
                    if align_v != "1" && align_v != "implicit" {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:alignment",
                            plt
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                }
                // Leading and trailing skips must be `0` (no padding regions around the prefix).
                if let Some(ls_v) = simple_type_props
                    .get_property_or_inherited(PropertyKey::LeadingSkip, Some(&resolved_st))
                {
                    // Non-zero leadingSkip on the prefix field is disallowed.
                    if ls_v != "0" {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:leadingSkip",
                            plt
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                }
                if let Some(ts_v) = simple_type_props
                    .get_property_or_inherited(PropertyKey::TrailingSkip, Some(&resolved_st))
                {
                    // Non-zero trailingSkip on the prefix field is disallowed.
                    if ts_v != "0" {
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdl:prefixLengthType '{}' cannot specify dfdl:trailingSkip",
                            plt
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                }
                // Determine representation and length units; when `prefixIncludesPrefixLength`
                // is `"yes"`, both host element and prefix type must share identical `lengthUnits`.
                // Default representation matches `dfdl-hir::properties::resolution::framing` (`"text"`).
                let rep = resolved_st.get_property("representation").unwrap_or("text");
                let units = resolved_st.get_property("lengthUnits").unwrap_or("bytes");
                if effective_elem_props.get_property("prefixIncludesPrefixLength") == Some("yes") {
                    // Host element defaults to `"bytes"` when `lengthUnits` is omitted.
                    let elem_units = effective_elem_props
                        .get_property("lengthUnits")
                        .unwrap_or("bytes");
                    // Mismatched units (e.g. `bits` prefix with `bytes` host element) are illegal.
                    if elem_units != units {
                        let msg = alloc::format!(
                            "Schema Definition Error: When dfdl:prefixIncludesPrefixLength=\"yes\", dfdl:prefixLengthType '{}' must have the same dfdl:lengthUnits as element '{}'",
                            plt, elem.name.local_name
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                    }
                }
                // Compute implicit fallback length: fixed byte/bit sizes for binary integers, or
                // `totalDigits` / `maxLength` character counts for text integers.
                let len = resolved_st.get_property("length");
                let implicit_len = if rep == "binary" {
                    if let XsdType::Simple(st) = st_type {
                        // Standard DFDL implicit binary integer sizes scaled to `bits` or `bytes`.
                        match st {
                            // 8-bit integer types
                            DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => {
                                Some(if units == "bits" { 8 } else { 1 })
                            }
                            // 16-bit integer types
                            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
                                Some(if units == "bits" { 16 } else { 2 })
                            }
                            // 32-bit integer types
                            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => {
                                Some(if units == "bits" { 32 } else { 4 })
                            }
                            // 64-bit and arbitrary-precision integer types
                            DfdlSimpleType::Long
                            | DfdlSimpleType::UnsignedLong
                            | DfdlSimpleType::Decimal
                            | DfdlSimpleType::Integer
                            | DfdlSimpleType::NonNegativeInteger => {
                                Some(if units == "bits" { 64 } else { 8 })
                            }
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else {
                    // For text-encoded prefixes without `dfdl:length`, infer fixed digit/char
                    // width from XSD `totalDigits` (preferred) or `maxLength` facets if present.
                    simple_type_props
                        .get_property_or_alternative("totalDigits", "maxLength")
                        .and_then(|s| s.parse::<usize>().ok())
                };
                // Recursively resolve a nested `PrefixLengthDescriptor` when this prefix type
                // itself uses `lengthKind="prefixed"` (guaranteed `depth == 0` by guard above).
                // Carry `first_plt_st`'s namespaces so the nested `prefixLengthType` QName resolves.
                let len_kind = resolved_st.get_property("lengthKind").unwrap_or("implicit");
                let nested_descriptor: Option<Box<PrefixLengthDescriptor>> = if len_kind
                    == "prefixed"
                {
                    // Clone `resolved_st` and attach `first_plt_st` namespaces for QName lookup.
                    let mut nested_props = resolved_st.clone();
                    nested_props.add_namespaces(first_plt_st.local_props.in_scope_namespaces())?;
                    self.resolve_prefix_length_descriptor_with_depth(
                        schema,
                        elem,
                        &nested_props,
                        resolved_global_format,
                        depth.saturating_add(1),
                        visited_plts,
                    )?
                    .map(Box::new)
                } else {
                    None
                };
                // If length is explicitly specified on the simpleType, take it into account for bounds validation.
                let effective_len = if len_kind == "explicit" || len.is_some() {
                    // Explicit `dfdl:length` overrides any implicit type width.
                    len.map(alloc::string::ToString::to_string)
                } else {
                    // Fall back to computed implicit binary width or text `totalDigits`/`maxLength`.
                    implicit_len.map(|n| alloc::string::ToString::to_string(&n))
                };
                // Default binary integer encoding is standard two's-complement/unsigned `"binary"`.
                let bin_num_rep = resolved_st
                    .get_property("binaryNumberRep")
                    .unwrap_or("binary");
                // Validate binary bit-width bounds for fixed-width twos-complement/unsigned
                // binary integers (e.g. `xs:short` must fit in 1..=16 bits). Arbitrary-precision
                // integer types (`Integer`, `NonNegativeInteger`, `Decimal`) yield `(0, 0)` and
                // skip the fixed-width bit cap.
                if rep == "binary" && bin_num_rep == "binary" {
                    if let Some(l_str) = effective_len.as_deref() {
                        if let Ok(explicit_len) = l_str.parse::<usize>() {
                            // Convert length to bits (`saturating_mul(8)` for bytes).
                            let bits = if units == "bits" {
                                explicit_len
                            } else {
                                explicit_len.saturating_mul(8)
                            };
                            if let XsdType::Simple(st) = st_type {
                                // Determine allowed inclusive `[min_bits, max_bits]` range per type.
                                let (min_bits, max_bits) = match st {
                                    DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => (1, 8),
                                    DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => {
                                        (1, 16)
                                    }
                                    DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => (1, 32),
                                    DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => (1, 64),
                                    _ => (0, 0),
                                };
                                // `max_bits > 0` selects only fixed-width integer types.
                                if max_bits > 0 && (bits < min_bits || bits > max_bits) {
                                    // Reject lengths of 0 bits or widths exceeding the type's bit capacity.
                                    let msg = alloc::format!(
                                        "Schema Definition Error: Length in bits {} out of range. Expected between {} and {} for {:?} (prefixLengthType '{}' on element '{}')",
                                        bits,
                                        min_bits,
                                        max_bits,
                                        st,
                                        plt,
                                        elem.name.local_name
                                    );
                                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                                }
                            }
                        }
                    }
                } else if rep == "text" {
                    // DFDL §12.1: Text prefix length alignment in bits must be an exact multiple
                    // of the encoding's character code-unit width (e.g. 16 bits for UTF-16).
                    let enc = resolved_st.get_property("encoding").unwrap_or("UTF-8");
                    let unit_bits = if enc.trim_start().starts_with('{') {
                        0
                    } else {
                        let enc_kind = dfdl_core::encoding::EncodingKind::parse_name(enc)
                            .map_err(dfdl_core::encoding::encoding_error_to_dfdl)?;
                        dfdl_core::encoding::encoding_unit_bits(enc_kind)
                    };
                    let align_str = resolved_st.get_property("alignment").unwrap_or("1");
                    // Non-numeric `"implicit"` alignment safely falls back to 1 unit.
                    let align: usize = align_str.parse().unwrap_or(1);
                    let align_units = resolved_st
                        .get_property("alignmentUnits")
                        .unwrap_or("bytes");
                    // Convert alignment to bits for divisibility comparison against `unit_bits`.
                    let align_bits = if align_units == "bits" {
                        align
                    } else {
                        align.saturating_mul(8)
                    };
                    // `unit_bits == 0` disables the divisibility check for variable/unknown widths.
                    if unit_bits > 0 && align_bits.checked_rem(unit_bits) != Some(0) {
                        // Emit DFDL §12.1 alignment/encoding mismatch diagnostic.
                        let msg = alloc::format!(
                            "Schema Definition Error: The alignment ({} bits) must be a multiple of the encoding character width ({} bits) for {}",
                            align_bits,
                            unit_bits,
                            enc
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                }
                // Assemble descriptor from the resolved named simpleType property stores.
                build_prefix_length_descriptor_from_store(
                    // Unprefixed `prefixLengthType` name
                    clean_plt,
                    // Direct simpleType chain properties/facets
                    simple_type_props,
                    // Effective properties including document/global format defaults
                    &resolved_st,
                    // Resolved primitive XSD integer type
                    st_type,
                    // Resolved explicit or implicit length literal
                    effective_len.as_deref(),
                    // Normalized `(representation, lengthUnits, binaryNumberRep)` tuple
                    (rep, units, bin_num_rep),
                    // Optional nested prefix descriptor when `lengthKind="prefixed"`
                    nested_descriptor,
                )
                .map(Some)
            } else {
                // Built-in XSD integer types (e.g. `xs:unsignedInt`) have no named simpleType
                // store and fall back to schema global format defaults.
                build_builtin_prefix_length_descriptor(
                    // Unprefixed built-in XSD integer name
                    clean_plt,
                    // Original QName string for diagnostics
                    &plt,
                    // Host element local name for diagnostics
                    &elem.name.local_name,
                    // Host element store for `prefixIncludesPrefixLength` unit check
                    effective_elem_props,
                    // Global format store for `representation` and `lengthUnits`
                    resolved_global_format,
                )
                .map(Some)
            }
        }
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

/// Assembles a [`PrefixLengthDescriptor`] from a resolved named `<xs:simpleType>` definition.
///
/// Extracts representation, length/unit metadata, integer range facets, text padding/formatting
/// options, binary number representation/sign codes, byte/bit ordering, fill byte, and any
/// nested `PrefixLengthDescriptor` into the IR descriptor consumed at parse/unparse time.
///
/// # Arguments
///
/// * `clean_plt` - Unprefixed local name of the `prefixLengthType`.
/// * `simple_type_props` - Merged local properties/facets from the `prefixLengthType`
///   `xs:simpleType` restriction chain (without document/global defaults).
/// * `resolved_st` - Effective `PropertyStore` for the `prefixLengthType` including inherited
///   document/global format defaults.
/// * `st_type` - Resolved base `XsdType::Simple` primitive used to determine signedness.
/// * `effective_len` - Resolved literal length string (explicit `dfdl:length` or computed
///   implicit length) in `units`.
/// * `(rep, units, bin_num_rep)` - Normalized `(representation, lengthUnits, binaryNumberRep)`
///   property strings.
/// * `nested` - Optional nested `PrefixLengthDescriptor` when this prefix type itself has
///   `dfdl:lengthKind="prefixed"`.
///
/// # Returns
///
/// A populated `PrefixLengthDescriptor` ready to attach to the lowered element IR.
///
/// # Field Sourcing
///
/// - **From `simple_type_props`** (direct `prefixLengthType` simpleType chain only):
///   `minInclusive`, `maxInclusive`, `encoding`, `byteOrder`, `bitOrder`.
/// - **From `resolved_st`** (simpleType chain plus inherited document/global defaults):
///   `pad_char` (`textNumberPadCharacter` / legacy `textPadChar`), `textPadKind`,
///   `textNumberJustification`, `textNumberPattern`, `textStandardBase`,
///   `binaryPackedSignCodes`, `fillByte`, and `prefixIncludesPrefixLength`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType`
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) — Text number properties
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) — Binary number representations
fn build_prefix_length_descriptor_from_store(
    clean_plt: &str,
    simple_type_props: &PropertyStore,
    resolved_st: &PropertyStore,
    st_type: &XsdType,
    effective_len: Option<&str>,
    (rep, units, bin_num_rep): (&str, &str, &str),
    nested: Option<Box<PrefixLengthDescriptor>>,
) -> DFDLResult<PrefixLengthDescriptor> {
    let invalid_prop = |prop: &str, val: &str| {
        DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property '{}' on dfdl:prefixLengthType '{}'",
                val, prop, clean_plt
            ),
        )
    };
    // Parse integer inclusive range facets (when representable as `i64`) for prefix bounds.
    let min_inclusive = simple_type_props
        .get_property("minInclusive")
        .and_then(|s| s.parse::<i64>().ok());
    let max_inclusive = simple_type_props
        .get_property("maxInclusive")
        .and_then(|s| s.parse::<i64>().ok());
    // Decode DFDL character entities (e.g. `%SP;`, `%#x20;`) for text number pad character.
    let pad_char = resolved_st
        .get_property_or_alternative(PropertyKey::TextNumberPadCharacter, "textPadChar")
        .and_then(|s| {
            // Take the first decoded Unicode scalar character as the pad character.
            dfdl_core::properties::decode_dfdl_character_entities(s)
                .chars()
                .next()
        });
    // Map normalized length units and representation strings strictly (`SF-06`).
    let parsed_len = effective_len
        .map(|s| {
            s.trim()
                .parse::<usize>()
                .map_err(|_| invalid_prop("length", s))
        })
        .transpose()?;
    let length_units = match units.trim() {
        "bits" => LengthUnits::Bits,
        "bytes" => LengthUnits::Bytes,
        "characters" => LengthUnits::Characters,
        other => return Err(invalid_prop("lengthUnits", other)),
    };
    let representation = match rep.trim() {
        "text" => Representation::Text,
        "binary" => Representation::Binary,
        other => return Err(invalid_prop("representation", other)),
    };
    // Signedness follows XSD numeric type taxonomy (`unsigned*` and `nonNegativeInteger` -> false).
    let is_signed = matches!(
        st_type,
        XsdType::Simple(
            DfdlSimpleType::Byte
                | DfdlSimpleType::Short
                | DfdlSimpleType::Int
                | DfdlSimpleType::Long
                | DfdlSimpleType::Decimal
                | DfdlSimpleType::Integer
        )
    );
    // Keep ignoring dynamic `{...}` expressions (inherited from `<dfdl:format>`), but reject
    // unrecognized static encoding names instead of silently returning `None` (`SF-06`).
    let encoding = simple_type_props
        .get_property("encoding")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| {
            dfdl_core::encoding::EncodingKind::try_parse_name(s)
                .ok_or_else(|| invalid_prop("encoding", s))
        })
        .transpose()?;
    // Parse explicit byte/bit ordering overrides declared on the `prefixLengthType` chain.
    let byte_order = simple_type_props
        .get_property("byteOrder")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| match s.trim() {
            "bigEndian" => Ok(dfdl_core::io::traits::ByteOrder::BigEndian),
            "littleEndian" => Ok(dfdl_core::io::traits::ByteOrder::LittleEndian),
            other => Err(invalid_prop("byteOrder", other)),
        })
        .transpose()?;
    let bit_order = simple_type_props
        .get_property("bitOrder")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| match s.trim() {
            "mostSignificantBitFirst" => {
                Ok(dfdl_core::io::traits::BitOrder::MostSignificantBitFirst)
            }
            "leastSignificantBitFirst" => {
                Ok(dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst)
            }
            other => Err(invalid_prop("bitOrder", other)),
        })
        .transpose()?;
    // Extract text padding and numeric justification settings from the resolved store.
    let text_pad_kind = resolved_st
        .get_property("textPadKind")
        .map(|s| match s.trim() {
            "padChar" => Ok(TextPadKind::PadChar),
            "none" => Ok(TextPadKind::None),
            other => Err(invalid_prop("textPadKind", other)),
        })
        .transpose()?;
    let text_number_justification = resolved_st
        .get_property("textNumberJustification")
        .map(|s| match s.trim() {
            "left" => Ok(TextJustification::Left),
            "right" => Ok(TextJustification::Right),
            "center" => Ok(TextJustification::Center),
            other => Err(invalid_prop("textNumberJustification", other)),
        })
        .transpose()?;
    // Exclude DFDL expression values (`{...}`) from static `textNumberPattern`.
    let text_number_pattern = resolved_st
        .get_property("textNumberPattern")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(String::from);
    // DFDL §13.6 restricts `textStandardBase` to bases 2, 8, 10, and 16.
    let text_standard_base = resolved_st
        .get_property("textStandardBase")
        .map(|s| {
            let base = s
                .trim()
                .parse::<u32>()
                .map_err(|_| invalid_prop("textStandardBase", s))?;
            if matches!(base, 2 | 8 | 10 | 16) {
                Ok(base)
            } else {
                Err(invalid_prop("textStandardBase", s))
            }
        })
        .transpose()?;
    // Map `binaryNumberRep` (DFDL §13.7) strictly.
    let binary_number_rep = match bin_num_rep.trim() {
        "binary" => BinaryNumberRep::Binary,
        "packed" => BinaryNumberRep::Packed,
        "bcd" => BinaryNumberRep::Bcd,
        "ibm4690Packed" => BinaryNumberRep::Ibm4690Packed,
        other => return Err(invalid_prop("binaryNumberRep", other)),
    };
    // Optional sign nibble overrides (`binaryPackedSignCodes`) for packed-decimal prefixes.
    let binary_packed_sign_codes = resolved_st
        .get_property("binaryPackedSignCodes")
        .map(String::from);
    // Parse `dfdl:fillByte`: either a raw byte entity `%#rHH;` or a single decoded char <= 0xFF.
    let fill_byte = resolved_st
        .get_property("fillByte")
        .map(|fb| {
            let trimmed = fb.trim();
            if let Some(hex_digits) = trimmed
                .strip_prefix("%#r")
                .and_then(|rest| rest.strip_suffix(';'))
                .filter(|h| h.len() == 2)
            {
                u8::from_str_radix(hex_digits, 16).map_err(|_| invalid_prop("fillByte", fb))
            } else {
                let decoded = dfdl_core::properties::decode_dfdl_character_entities(fb);
                let mut chars = decoded.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) => {
                        u8::try_from(ch as u32).map_err(|_| invalid_prop("fillByte", fb))
                    }
                    _ => Err(invalid_prop("fillByte", fb)),
                }
            }
        })
        .transpose()?;
    // Text trimming mode (`PadChar` or `None`).
    let text_trim_kind = resolved_st
        .get_property("textTrimKind")
        .map(|s| match s.trim() {
            "padChar" => Ok(dfdl_sir::types::TextTrimKind::PadChar),
            "none" => Ok(dfdl_sir::types::TextTrimKind::None),
            other => Err(invalid_prop("textTrimKind", other)),
        })
        .transpose()?;
    let text_number_check_policy = resolved_st
        .get_property("textNumberCheckPolicy")
        .map(|s| match s.trim() {
            "strict" => Ok(dfdl_sir::types::TextNumberCheckPolicy::Strict),
            "lax" => Ok(dfdl_sir::types::TextNumberCheckPolicy::Lax),
            other => Err(invalid_prop("textNumberCheckPolicy", other)),
        })
        .transpose()?;
    let text_standard_decimal_separator = resolved_st
        .get_property("textStandardDecimalSeparator")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| String::from(s.trim()));
    let text_standard_grouping_separator = resolved_st
        .get_property("textStandardGroupingSeparator")
        .filter(|s| !s.trim_start().starts_with('{'))
        .map(|s| String::from(s.trim()));
    let alignment_kind = resolved_st
        .get_property("alignmentKind")
        .map(|s| match s.trim() {
            "automatic" => Ok(dfdl_sir::types::AlignmentKind::Automatic),
            "manual" => Ok(dfdl_sir::types::AlignmentKind::Manual),
            other => Err(invalid_prop("alignmentKind", other)),
        })
        .transpose()?;
    let alignment_bits = resolved_st
        .get_property("alignment")
        .map(|s| {
            let trimmed = s.trim();
            if trimmed == "implicit" {
                Ok(None)
            } else {
                let units_bytes = match resolved_st.get_property("alignmentUnits") {
                    None => true,
                    Some(u) => match u.trim() {
                        "bytes" => true,
                        "bits" => false,
                        other => return Err(invalid_prop("alignmentUnits", other)),
                    },
                };
                let n = trimmed
                    .parse::<usize>()
                    .map_err(|_| invalid_prop("alignment", s))?;
                Ok(Some(if units_bytes { n.saturating_mul(8) } else { n }))
            }
        })
        .transpose()?
        .flatten();
    let prefix_includes_prefix_length = match resolved_st.get_property("prefixIncludesPrefixLength")
    {
        None | Some("no") => false,
        Some("yes") => true,
        Some(other) => return Err(invalid_prop("prefixIncludesPrefixLength", other)),
    };
    // Construct the finalized descriptor.
    Ok(PrefixLengthDescriptor {
        // Local name of the resolved `prefixLengthType`.
        name: String::from(clean_plt),
        // Physical representation (`Binary` or `Text`).
        representation,
        // Resolved explicit or implicit prefix length in `length_units`.
        length: parsed_len,
        // Unit of `length` (`Bytes`, `Bits`, or `Characters`).
        length_units,
        // Optional inclusive lower bound parsed from XSD `minInclusive`.
        min_inclusive,
        // Optional inclusive upper bound parsed from XSD `maxInclusive`.
        max_inclusive,
        // Decoded padding character for text-formatted numeric prefixes.
        pad_char,
        // Whether the underlying XSD integer type accepts negative values.
        is_signed,
        // Static character encoding when literal and supported by `EncodingKind`.
        encoding,
        // Optional endianness override (`BigEndian` / `LittleEndian`).
        byte_order,
        // Optional bit ordering override (`MostSignificantBitFirst` / `LeastSignificantBitFirst`).
        bit_order,
        // Text padding mode (`PadChar` or `None`).
        text_pad_kind,
        text_trim_kind,
        text_number_check_policy,
        text_standard_decimal_separator,
        text_standard_grouping_separator,
        alignment_bits,
        alignment_kind,
        // Text number alignment within padded fields (`Left` / `Right` / `Center`).
        text_number_justification,
        // Static ICU-like number pattern when not a dynamic DFDL expression.
        text_number_pattern,
        // Numeric radix (`2`, `8`, `10`, or `16`) for text numbers.
        text_standard_base,
        // Binary integer encoding (`Binary`, `Packed`, `Bcd`, or `Ibm4690Packed`).
        binary_number_rep,
        // Sign nibble codes for packed decimal binary representations.
        binary_packed_sign_codes,
        // Single-byte fill value for unparsing/alignment gaps.
        fill_byte,
        // Whether this prefix type's own length includes a nested prefix (`depth == 1`).
        prefix_includes_prefix_length,
        // Optional nested prefix descriptor when `lengthKind="prefixed"` recursively.
        nested,
    })
}

/// Assembles a default [`PrefixLengthDescriptor`] for a built-in XSD `prefixLengthType`.
///
/// Used when `dfdl:prefixLengthType` directly names a built-in XML Schema integer type (such as
/// `xs:unsignedByte`, `xs:unsignedShort`, `xs:int`, or `xs:long`) rather than a user-defined
/// `<xs:simpleType>`. Inherits `representation` and `lengthUnits` from `resolved_global_format`
/// and computes the implicit fixed width in bytes or bits.
///
/// # Arguments
///
/// * `clean_plt` - Local name of the built-in XSD integer type (e.g. `"unsignedShort"`).
/// * `plt` - Original raw `dfdl:prefixLengthType` attribute value for diagnostics.
/// * `elem_name` - Local name of the host `<xs:element>` for diagnostics.
/// * `effective_elem_props` - Effective `PropertyStore` of the host element (checked for
///   `prefixIncludesPrefixLength` unit parity).
/// * `resolved_global_format` - Ref-expanded schema `global_format` supplying default
///   `representation` (`"binary"`) and `lengthUnits` (`"bytes"`).
///
/// # Returns
///
/// Returns a `PrefixLengthDescriptor` with default binary/text settings and implicit bit/byte length.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `prefixIncludesPrefixLength="yes"` on the host
/// element and the element's `lengthUnits` differs from `resolved_global_format`'s `lengthUnits`.
///
/// # Built-in Defaults
///
/// - `byte` / `unsignedByte` -> 1 byte (8 bits)
/// - `short` / `unsignedShort` -> 2 bytes (16 bits)
/// - `int` / `unsignedInt` -> 4 bytes (32 bits)
/// - `long` / `unsignedLong` / `integer` / `nonNegativeInteger` -> 8 bytes (64 bits)
///
/// All optional formatting overrides (`encoding`, `byteOrder`, `bitOrder`, text number options,
/// `fillByte`, inclusive bounds, and `nested`) default to `None`, while `binary_number_rep`
/// defaults to `BinaryNumberRep::Binary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) — `prefixLengthType` and `prefixIncludesPrefixLength`
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) — Built-in integer datatypes
fn build_builtin_prefix_length_descriptor(
    clean_plt: &str,
    plt: &str,
    elem_name: &str,
    effective_elem_props: &PropertyStore,
    resolved_global_format: &PropertyStore,
) -> DFDLResult<PrefixLengthDescriptor> {
    // Map XSD built-in integer types strictly using the shared `try_for_builtin` helper (`SF-06`).
    let builtin_base = PrefixLengthDescriptor::try_for_builtin(clean_plt)?;
    let default_byte_len = builtin_base.length.unwrap_or(2);
    // Inherit representation and length units from schema-wide `resolved_global_format`.
    // Default representation matches `dfdl-hir::properties::resolution::framing` (`"text"`).
    let rep = resolved_global_format
        .get_property("representation")
        .unwrap_or("text");
    let units = resolved_global_format
        .get_property("lengthUnits")
        .unwrap_or("bytes");
    // Enforce DFDL §12.3.4 unit parity when the prefix length counts itself.
    if effective_elem_props.get_property("prefixIncludesPrefixLength") == Some("yes") {
        let elem_units = effective_elem_props
            .get_property("lengthUnits")
            .unwrap_or("bytes");
        if elem_units != units {
            let msg = alloc::format!(
                "Schema Definition Error: When dfdl:prefixIncludesPrefixLength=\"yes\", dfdl:prefixLengthType '{}' must have the same dfdl:lengthUnits as element '{}'",
                plt, elem_name
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
        }
    }
    // Scale byte width to bits when `lengthUnits="bits"`.
    let len = if units == "bits" {
        default_byte_len.saturating_mul(8)
    } else {
        default_byte_len
    };
    let length_units = match units.trim() {
        "bits" => LengthUnits::Bits,
        "bytes" => LengthUnits::Bytes,
        "characters" => LengthUnits::Characters,
        other => {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: Invalid lengthUnits '{}' for dfdl:prefixLengthType '{}'",
                    other, plt
                ),
            ));
        }
    };
    let representation = match rep.trim() {
        "binary" => Representation::Binary,
        "text" => Representation::Text,
        other => {
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: Invalid representation '{}' for dfdl:prefixLengthType '{}'",
                    other, plt
                ),
            ));
        }
    };
    // Derive signedness from the shared built-in descriptor (`SF-06`).
    let is_signed = builtin_base.is_signed;
    // Build default descriptor for built-in XSD integer types with `BinaryNumberRep::Binary`.
    Ok(PrefixLengthDescriptor {
        // Unprefixed XSD built-in type name (e.g. `"unsignedShort"`).
        name: String::from(clean_plt),
        // Inherit representation from `resolved_global_format` (defaults to `Text`).
        representation,
        // Implicit fixed binary width applies only when representation is binary (`AUD-H11`).
        length: (representation == Representation::Binary).then_some(len),
        // Inherited from `resolved_global_format` (defaults to `Bytes`).
        length_units,
        // Built-in types carry no XSD restriction facets.
        min_inclusive: None,
        max_inclusive: None,
        // No custom text padding or encoding overrides on built-in types.
        pad_char: None,
        // Signedness derived from the built-in XSD integer name.
        is_signed,
        // Inherit runtime defaults for encoding, byte/bit order, and text formatting.
        encoding: None,
        byte_order: None,
        bit_order: None,
        text_pad_kind: None,
        text_trim_kind: None,
        text_number_check_policy: None,
        text_standard_decimal_separator: None,
        text_standard_grouping_separator: None,
        alignment_bits: None,
        alignment_kind: None,
        text_number_justification: None,
        text_number_pattern: None,
        text_standard_base: None,
        // Standard two's-complement / unsigned binary representation.
        binary_number_rep: BinaryNumberRep::Binary,
        binary_packed_sign_codes: None,
        fill_byte: None,
        // Built-in prefix types never carry nested prefixes or self-including prefix flags.
        prefix_includes_prefix_length: false,
        nested: None,
    })
}
