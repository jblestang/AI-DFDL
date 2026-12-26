//! Post-resolution `dfdlx:repType`, `prefixLengthType`, facet, and binary/decimal alignment validation.
//!
//! # Architecture Role
//!
//! This module implements the first post-resolution validation pass in
//! `crates::compiler::lower::element::validation`, executing immediately after
//! raw `PropertyStore` bindings have been resolved into `ResolvedProperties` and
//! before `repr_checks` validates representation-specific details.
//!
//! ```text
//! PropertyStore (global -> parent -> elem/type)
//!       │
//!       ▼  to_resolved_properties_with_limits(...)
//! ResolvedProperties (mutable)
//!       │
//!       ▼  validate_rep_type_and_facets_resolved()  <── this module
//!       │    ├─ attach direct `prefixLengthType` descriptor
//!       │    ├─ resolve `dfdlx:repType` chain & merge physical properties
//!       │    ├─ check facets, defaults, `inputValueCalc`, text policies, warnings
//!       │    ├─ populate built-in integer facets & Table 14 implicit alignment
//!       │    └─ validate/backfill `lengthKind="implicit"` & `lengthUnits` rules
//!       │
//!       ▼  validate_resolved_representation() (in `repr_checks`)
//! Finalized element IR node
//! ```
//!
//! In addition, `check_facets_contradict_warnings` is `pub(crate)` so standalone
//! simple-type lowering in `compiler::lower` can reuse the exact same enumeration
//! vs. length-facet contradiction check.
//!
//! # Validation Stages
//!
//! 1. **Prefix length & restriction policy normalization**: attaches any pre-compiled
//!    `dfdl:prefixLengthType` descriptor and clears regex pattern facets on non-string
//!    simple types when `InvalidRestrictionPolicy::Ignore` is active.
//! 2. **`dfdlx:repType` resolution & property inheritance**: walks named `simpleType`
//!    restriction chains, detects cycles, verifies `xs:integer` ancestry, enforces
//!    `dfdlx:repValues`/`dfdlx:repValueRanges` on enumerations, and merges physical
//!    representation properties from the representation type onto the logical element.
//! 3. **Facet & expression warnings**: checks `xs:string` enumeration/length facet
//!    contradictions, `textOutputMinLength` bounds, ignored `default` values on
//!    non-emptyable strings, and deprecated `xs:float` `inputValueCalc` integer division.
//! 4. **Text/element-level policy & property diagnostics**: enforces optional required
//!    text properties (`encodingErrorPolicy`, `textBidi`, `floating`) and emits
//!    ignored-property, deprecated-property, pattern, and delimiter warnings.
//! 5. **Implicit facet & alignment completion**: populates intrinsic XSD integer subtype
//!    facets (`fractionDigits`, inclusive/exclusive zero bounds), normalizes intrinsic
//!    `xs:string`/`xs:hexBinary` representations, and resolves `alignment="implicit"`
//!    using DFDL Table 14 rules.
//! 6. **Length-kind compatibility checks**: rejects invalid `lengthUnits="characters"`
//!    combinations and validates or infers lengths for `dfdl:lengthKind="implicit"`.
//!
//! # `dfdlx:repType` Inheritance Model
//!
//! When an element or its logical `simpleType` specifies `dfdlx:repType`, parsing and
//! unparsing operate on the physical representation defined by the referenced integer
//! `simpleType` and then map between representation integers and logical values (via
//! `dfdlx:repValues` / `dfdlx:repValueRanges` or `inputValueCalc`/`outputValueCalc`).
//! Accordingly:
//! - Physical length properties (`lengthKind`, `length`, `length_prop`) are copied only
//!   if the `repType` overrides `lengthKind="implicit"` or defines a length expression.
//! - Physical `representation` is copied when the `repType` is non-text (`Binary`).
//! - Framing, alignment, binary number layout, encoding, text number formatting, and
//!   text padding/trimming are transferred directly from the resolved `repType`.
//! - An element-level `prefixLengthType` always takes precedence over a `repType`
//!   `prefixLengthType`.
//!
//! # Key Invariants
//!
//! - All checks assume `effective_elem_props` and `parent_props` already incorporate
//!   lexical format-reference resolution and document-level defaults.
//! - Mutating `resolved_props` (for `dfdlx:repType`, `alignment="implicit"`, or facet-derived
//!   `length`) happens before `repr_checks` so downstream validation and runtime lowering
//!   observe a single normalized `ResolvedProperties` record.
//! - Built-in XSD integer subtype facets (`integer`, `nonNegativeInteger`, `positiveInteger`,
//!   `nonPositiveInteger`, `negativeInteger`) are filled only when `None`, so stricter
//!   user-declared facets on derived restrictions are never overwritten.
//! - Every `Schema Definition Error` aborts lowering immediately with
//!   `DFDLErrorKind::SchemaDefinition`, whereas non-fatal diagnostics append to `warnings`.
//!
//! # Built-In Integer Facet Completion (`xsd_raw_type`)
//!
//! During AST lowering, several distinct XML Schema Part 2 built-in integer subtypes
//! (`xs:integer`, `xs:nonNegativeInteger`, `xs:positiveInteger`, `xs:nonPositiveInteger`,
//! `xs:negativeInteger`) collapse or share runtime types in `DfdlSimpleType`. Because
//! `effective_elem_props.meta().xsd_raw_type` preserves the original XSD type local name,
//! this pass completes their implicit XML Schema constraining facets (`fractionDigits=0`
//! and inclusive/exclusive zero bounds) when user restrictions did not already override
//! them.
//!
//! # `lengthKind="implicit"` Resolution Matrix
//!
//! For physical simple elements (`inputValueCalc` absent) with `dfdl:lengthKind="implicit"`:
//! - **Text numbers & booleans**: rejected as `SchemaDefinition` (explicit, delimited, or
//!   pattern length is required).
//! - **Text calendars (`date`, `time`, `dateTime`)**: allowed; length derives from
//!   `dfdl:calendarPattern`.
//! - **Text `xs:string`**: allowed when fixed-length facets (`length` or `minLength == maxLength`)
//!   are present, or when completely unbounded (`minLength`/`maxLength` absent) on a delimited,
//!   optional (`minOccurs="0"`), or nillable element. Byte-measured (`lengthUnits="bytes"`)
//!   implicit strings require a single-byte fixed-width encoding.
//! - **Binary `xs:hexBinary`**: mirrors `xs:string` byte-facet rules, backfilling
//!   `resolved_props.length` from `xs:length` or `xs:maxLength`.
//! - **Binary arbitrary-precision numeric types (`decimal`, `integer`, `nonNegativeInteger`)
//!   with `binaryNumberRep="binary"`**: rejected as `SchemaDefinition` because they have no
//!   intrinsic fixed bit width.
//!
//! # Diagnostic Warning Policies & Suppression Keys
//!
//! Selected warnings respect compiler-level and element-level suppression keys matching
//! Apache Daffodil:
//! - `noEmptyDefault`: XSD `default="..."` on an explicit-length string that cannot have an
//!   empty representation.
//! - `deprecatedExpressionResultCoercion`: XPath `div` on integer casts inside `xs:float`
//!   `inputValueCalc`.
//! - `deprecatedParseUnparsePolicy`: legacy `daf:parseUnparsePolicy` attribute.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple types)
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple type restrictions and facets)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex types and type mapping)
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Annotation points)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §9.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570110) (Empty representation)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default values when parsing)
//! - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding and `encodingErrorPolicy`)
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Implicit alignment, Table 14)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Framing and `emptyValueDelimiterPolicy`)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties and `lengthKind`)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`lengthKind="implicit"`)
//! - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Simple types common properties)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Properties for `xs:string`)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number properties)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary number properties)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean properties)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar properties)
//! - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`xs:hexBinary`)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`choiceDispatchKey`)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/)

use alloc::collections::BTreeSet;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};

use crate::compiler::{InvalidRestrictionPolicy, SchemaCompiler};
use crate::xsd_ast::{XsdElement, XsdSchema, XsdType};
use dfdl_hir::builder::compute_type_implicit_alignment;

/// Checks whether any `xs:enumeration` value on a string type violates length facets.
///
/// Compares the Unicode scalar value count (`str::chars().count()`) of every entry in
/// `props.facets.enumeration` against `min_length`, `max_length`, and exact `length`
/// constraints, appending a `Schema Definition Warning: FacetsContradict` message for
/// each contradiction found.
///
/// This is reported as a warning rather than a hard schema definition error to match
/// Apache Daffodil's `FacetsContradict` diagnostic behavior: the schema remains
/// compilable, while runtime facet validation will reject any contradictory instance
/// matching that enumeration value.
///
/// # Arguments
///
/// * `props` - Resolved element/simpleType properties containing compiled XSD facets.
/// * `warnings` - Output buffer receiving human-readable `FacetsContradict` warnings.
///
/// # Behavior and Edge Cases
///
/// - Returns immediately without scanning if `facets.enumeration` is empty.
/// - Measures length in Unicode scalar values (not UTF-8 byte length or UTF-16 code
///   units) to match XML Schema Part 2 `string` length facet semantics.
/// - Emits independent warnings if an enumeration value violates multiple facets
///   simultaneously (for example, both `min_length` and `length`).
/// - Assumes `props.facets` already reflects merged restriction facets when called
///   for an element or named `simpleType`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.3.1 `length`, §4.3.2 `minLength`, §4.3.3 `maxLength`, §4.3.5 `enumeration`)
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple type restrictions)
pub(crate) fn check_facets_contradict_warnings(
    props: &ResolvedProperties,
    warnings: &mut alloc::vec::Vec<alloc::string::String>,
) {
    let facets = &props.facets;
    // Fast path: nothing to cross-check when no enumeration values are constrained.
    if facets.enumeration.is_empty() {
        return;
    }
    // Check each enumeration literal independently against all present length bounds.
    for ev in &facets.enumeration {
        // XML Schema string length facets count Unicode characters, not encoded bytes.
        let ev_len = ev.chars().count();
        if let Some(min_l) = facets.min_length {
            // Enumeration literal shorter than `xs:minLength` can never satisfy both facets.
            if ev_len < min_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet minLength ({})",
                    ev, min_l
                ));
            }
        }
        if let Some(max_l) = facets.max_length {
            // Enumeration literal longer than `xs:maxLength` can never satisfy both facets.
            if ev_len > max_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet maxLength ({})",
                    ev, max_l
                ));
            }
        }
        if let Some(exact_l) = facets.length {
            // Enumeration literal whose character count differs from `xs:length` can never match.
            if ev_len != exact_l {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: FacetsContradict: Enumeration value '{}' contradicts facet length ({})",
                    ev, exact_l
                ));
            }
        }
    }
}

impl SchemaCompiler<'_> {
    /// Applies `prefixLengthType` / `dfdlx:repType` inheritance and runs post-resolution validation.
    ///
    /// Executes after `PropertyStore` resolution has built `resolved_props` for `elem`. In
    /// addition to emitting diagnostics and rejecting illegal property combinations, this method
    /// enriches `resolved_props` in place with:
    /// - Any pre-resolved `direct_prefix_desc` for `dfdl:lengthKind="prefixed"`.
    /// - Physical representation properties inherited from `dfdlx:repType` (when `compiled_type`
    ///   is simple).
    /// - Implicit XSD integer subtype facets (`fractionDigits`, inclusive/exclusive zero bounds).
    /// - Intrinsic representations (`Text` for unmapped `xs:string`, `Binary` for `xs:hexBinary`).
    /// - Table 14 implicit alignment when `dfdl:alignment="implicit"`.
    /// - Facet-derived lengths (`xs:length` / `xs:maxLength`) for `dfdl:lengthKind="implicit"`
    ///   `xs:string` and `xs:hexBinary` elements.
    ///
    /// # Arguments
    ///
    /// * `schema` - Parsed XSD schema AST used to resolve `dfdlx:repType` QNames and defined
    ///   DFDL format references.
    /// * `elem` - Element AST node currently being lowered.
    /// * `args` - Bundled `ResolvedValidationArgs` supplying parent/effective property stores,
    ///   lexical scope, lowered `CompiledType`, and any `direct_prefix_desc`.
    /// * `resolved_props` - Mutable IR properties updated in place during validation and
    ///   normalization.
    /// * `warnings` - Output vector receiving non-fatal `Schema Definition Warning` messages.
    ///
    /// # Side Effects on `resolved_props`
    ///
    /// Mutates `resolved_props` in the following order so later validation and lowering
    /// stages observe canonicalized physical properties:
    /// 1. Writes `prefix_length_type` from `direct_prefix_desc` (if present).
    /// 2. Strips regex pattern facets on non-string simple types when
    ///    `InvalidRestrictionPolicy::Ignore` is configured.
    /// 3. Clears `ext.rep_type` / `ext.rep_simple_type` on complex elements, or populates
    ///    `ext.rep_simple_type` and physical representation fields from `dfdlx:repType`.
    /// 4. Fills missing XML Schema integer subtype facets (`fractionDigits`, `minInclusive`,
    ///    `minExclusive`, `maxInclusive`, `maxExclusive`).
    /// 5. Forces `representation` to `Text` for unmapped `xs:string` and `Binary` for
    ///    `xs:hexBinary`.
    /// 6. Resolves `alignment="implicit"` into concrete `alignmentUnits` via DFDL Table 14.
    /// 7. Backfills `length` from `xs:length` / `xs:maxLength` facets for `lengthKind="implicit"`
    ///    `xs:string` and `xs:hexBinary` elements.
    ///
    /// # Preconditions
    ///
    /// - `resolved_props` has already been populated via `PropertyStore::to_resolved_properties_with_limits`
    ///   using `parent_props` as its structural parent context.
    /// - `args.compiled_type` reflects any earlier lowering adjustments (such as `objectKind="bytes"`
    ///   promotion to `DfdlSimpleType::HexBinary`).
    ///
    /// # Warning Conditions
    ///
    /// Appends `Schema Definition Warning` diagnostics (unless suppressed via
    /// `dfdl:suppressSchemaDefinitionWarnings` or compiler settings) for:
    /// - `dfdlx:repType` specified on a complex-typed element (ignored).
    /// - `FacetsContradict` on `xs:string` enumeration values outside length facets.
    /// - Explicit `dfdl:length` smaller than `dfdl:textOutputMinLength`.
    /// - `noEmptyDefault` on explicit-length, non-padded, non-nillable `xs:string` with XSD `default`.
    /// - `deprecatedExpressionResultCoercion` for integer-cast `div` in `xs:float` `inputValueCalc`.
    /// - Missing optional-required text properties (`encodingErrorPolicy`, `textBidi`, `floating`)
    ///   and `encodingErrorPolicy="error"` fallback to `replace`.
    /// - Invalid `<xs:complexType>` annotations, deprecated `daf:parseUnparsePolicy`, ignored
    ///   properties (`length` under `implicit`, `binaryNumberRep` on text, `textNumberPattern` on
    ///   `inputValueCalc`, `choiceDispatchKey` on elements, boolean properties on non-booleans),
    ///   expression-like syntax on literal-only properties, ignored negative `textNumberPattern`
    ///   digits under `V`/`v`, `emptyValueDelimiterPolicy="none"` fallback to `'both'`, and `\w`
    ///   regex patterns under UTF-8.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all schema definition invariants hold, possibly after appending warnings.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if:
    /// - `dfdlx:repType` uses an undeclared namespace prefix, forms a circular `simpleType`
    ///   chain, resolves to a primitive or non-`xs:integer`-derived base type, lacks
    ///   `dfdlx:repValues`/`dfdlx:repValueRanges` on enumerations, or cannot be resolved.
    /// - A required text property (`encodingErrorPolicy`, `textBidi`, `floating`) is missing while
    ///   configured as required on the compiler.
    /// - A complex type uses `lengthKind="prefixed"` with `lengthUnits="characters"` and a
    ///   variable-width encoding.
    /// - A non-`hexBinary` binary simple element sets `lengthUnits="characters"` with
    ///   `explicit` or `prefixed` length.
    /// - `lengthKind="implicit"` is used with an unsupported simple type, missing required framing
    ///   or facet bounds, or a multi-byte/variable-width encoding on byte-lengthed `xs:string`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple types)
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple type restrictions)
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex types)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
    /// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Default values on parsing)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Implicit alignment, Table 14)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length properties)
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Simple types common properties)
    /// - [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178) (`xs:hexBinary` binary representation)
    /// - [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/) (`dfdlx:repType`, `dfdlx:repValues`)
    pub(super) fn validate_rep_type_and_facets_resolved(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        args: &super::super::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut alloc::vec::Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        // Unpack validation inputs; `target_global` and `elem_has_direct_pat` are consumed by
        // the sibling `repr_checks` pass, while `elem_scope` is used below for local warning suppression.
        let &super::super::ResolvedValidationArgs {
            target_global: _,
            parent_props: _,
            effective_elem_props: _,
            elem_scope: _,
            compiled_type,
            ref direct_prefix_desc,
            elem_has_direct_pat: _,
        } = args;
        // Persist the element's directly compiled prefix-length descriptor before repType
        // inheritance runs, so `repType` only provides a fallback when none is set directly.
        // Boxing keeps `ResolvedProperties` compact when `lengthKind != "prefixed"`.
        if let Some(ref desc) = direct_prefix_desc {
            resolved_props.prefix_length_type = Some(alloc::boxed::Box::new(desc.clone()));
        }
        // Under `InvalidRestrictionPolicy::Ignore`, XSD pattern facets on non-string simple
        // types (which DFDL normally forbids or validates) are stripped completely.
        // Clearing both raw (`pattern`) and precompiled (`compiled_pattern`, `extra_patterns`)
        // fields ensures runtime validation will not attempt regex matching on typed values.
        if self.invalid_restriction_policy == InvalidRestrictionPolicy::Ignore {
            if let CompiledType::Simple(st) = compiled_type {
                if *st != DfdlSimpleType::String {
                    resolved_props.facets.pattern = None;
                    resolved_props.facets.compiled_pattern = None;
                    resolved_props.facets.extra_patterns = alloc::boxed::Box::new([]);
                }
            }
        }
        // 1. Resolve `dfdlx:repType`, validate its restriction chain, and inherit physical properties.
        self.resolve_and_inherit_rep_type(schema, elem, args, resolved_props, warnings)?;
        // 2. Emit facet, default, expression-coercion, tunable, and element-level property warnings.
        self.emit_element_property_warnings(elem, args, resolved_props, warnings)?;
        // 3. Populate implicit XSD integer subtype facets, representation overrides, and alignment.
        let clean_type_name =
            apply_builtin_integer_facets_and_repr_alignment(elem, args, resolved_props);
        // 4. Validate prefixed variable-width char, binary char units, and `lengthKind="implicit"`.
        validate_prefixed_and_implicit_lengths(elem, args, resolved_props, clean_type_name)
    }

    /// Resolves `dfdlx:repType`, walks and cycle-checks its `xs:restriction` chain, enforces
    /// `xs:integer` derivation and `StrictDfdl10` rules, and inherits physical framing/codec
    /// properties onto `resolved_props`.
    fn resolve_and_inherit_rep_type(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        args: &super::super::ResolvedValidationArgs<'_>,
        resolved_props: &mut ResolvedProperties,
        warnings: &mut alloc::vec::Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        let &super::super::ResolvedValidationArgs {
            parent_props,
            effective_elem_props,
            compiled_type,
            ..
        } = args;
        // If dfdlx:repType is present, resolve representation simple type and inherit representation properties.
        if matches!(compiled_type, CompiledType::Complex(_)) {
            // `dfdlx:repType` applies only to simple-type logical value mapping; warn and clear
            // any inherited extension metadata on complex elements so downstream passes do not
            // treat the complex element as value-mapped.
            if let Some(rt) = elem
                .properties
                .get_property_or_inherited(PropertyKey::RepType, Some(effective_elem_props))
            {
                warnings.push(alloc::format!(
                    "Schema Definition Warning: DFDL property was ignored: repType=\"{}\"",
                    rt
                ));
            }
            // Scrub extension fields even if `repType` was inherited from an enclosing format.
            if let Some(ref mut ext) = resolved_props.ext {
                ext.rep_type = None;
                ext.rep_simple_type = None;
            }
        } else if let Some(rep_type_str) =
            resolved_props.rep_type().map(alloc::string::String::from)
        {
            // Parse `dfdlx:repType` as a QName and resolve its namespace from the element's
            // in-scope XML namespace bindings (searching from innermost binding outward via `rfind`
            // so local `xmlns:pfx="..."` declarations shadow outer schema-level bindings).
            let parsed_rep = QName::parse(&rep_type_str);
            let rep_ns = if let Some(ref pfx) = parsed_rep.prefix {
                let resolved = effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(p, _)| p == pfx)
                    .map(|(_, uri)| uri.as_str());
                // An explicit QName prefix must be bound in scope; fail fast if undeclared.
                if resolved.is_none() {
                    let msg = alloc::format!(
                        "Schema Definition Error: Undeclared prefix '{}' in dfdlx:repType '{}'",
                        pfx,
                        rep_type_str
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                resolved
            } else {
                // Unprefixed `repType`: check default `xmlns="..."`, then element namespace,
                // and finally the schema's `targetNamespace` (for chameleon/unprefixed schemas).
                effective_elem_props
                    .in_scope_namespaces()
                    .iter()
                    .rfind(|(p, _)| p.is_empty())
                    .map(|(_, uri)| uri.as_str())
                    .or(elem.name.namespace.as_deref())
                    .or(schema.target_namespace.as_deref())
            };
            // `dfdlx:repType` must reference a user-defined named `simpleType`, never a built-in
            // XSD primitive directly; skip schema lookup when the resolved namespace is XML Schema
            // so the `else` branch below emits the specific "cannot be a primitive type" diagnostic.
            let rep_st_opt = if rep_ns == Some("http://www.w3.org/2001/XMLSchema") {
                None
            } else {
                schema
                    .find_named_simple_type(rep_ns, &parsed_rep.local_name)
                    .or_else(|| {
                        // Allow local-name fallback only when the `repType` attribute was unprefixed,
                        // preventing accidental resolution across distinct prefixed namespaces.
                        if parsed_rep.prefix.is_none() {
                            schema.find_named_simple_type_by_local(&parsed_rep.local_name)
                        } else {
                            None
                        }
                    })
            };
            if let Some(rep_st) = rep_st_opt {
                // Start with the referenced `simpleType`'s own effective properties, then walk
                // any `xs:restriction` chain (`XsdType::Complex(next_qname)`) down to its primitive base.
                // Note that in `XsdSimpleType`, `XsdType::Complex(qname)` represents a named base
                // `simpleType` restriction reference rather than an `<xs:complexType>`.
                let mut rep_props_resolved = rep_st.effective_props.clone();
                let mut curr_rep = &rep_st.xsd_type;
                let mut curr_rep_ns = rep_st.local_props.in_scope_namespaces();
                // Track visited `(namespace, local_name)` pairs to break/reject circular restriction chains.
                // Seed with `rep_st` itself so an immediate self-restriction (`A -> A`) is caught.
                let mut visited: BTreeSet<(Option<alloc::string::String>, alloc::string::String)> =
                    BTreeSet::new();
                visited.insert((
                    rep_st
                        .name
                        .namespace
                        .as_deref()
                        .map(alloc::string::String::from),
                    rep_st.name.local_name.clone(),
                ));
                // Remember whether any step in the chain was explicitly `xs:decimal` (as opposed to
                // `xs:integer` or one of its derived integer subtypes) because both map to
                // `DfdlSimpleType::Decimal` or integer variants in the AST.
                let mut is_raw_dec =
                    rep_st.local_props.meta().xsd_raw_type.as_deref() == Some("decimal");
                while let XsdType::Complex(ref next_qname) = curr_rep {
                    // Resolve the base type's namespace using the current `simpleType` node's
                    // in-scope XML namespace declarations (each imported/included file can bind
                    // different prefixes).
                    let next_ns = if let Some(ref pfx) = next_qname.prefix {
                        curr_rep_ns
                            .iter()
                            .rfind(|(p, _)| p == pfx)
                            .map(|(_, u)| u.as_str())
                    } else {
                        next_qname.namespace.as_deref().or_else(|| {
                            curr_rep_ns
                                .iter()
                                .rfind(|(p, _)| p.is_empty())
                                .map(|(_, u)| u.as_str())
                        })
                    };
                    let vkey = (
                        next_ns.map(alloc::string::String::from),
                        next_qname.local_name.clone(),
                    );
                    // Reject cyclic `simpleType` restriction chains before looping infinitely.
                    if !visited.insert(vkey) {
                        let msg = alloc::format!(
                            "Schema Definition Error: Circular dfdlx:repType simpleType chain detected involving '{}'",
                            next_qname.local_name
                        );
                        return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference, &msg));
                    }
                    // Look up the base simpleType by `(next_ns, local_name)`, falling back to local
                    // lookup only when the QName is unprefixed.
                    if let Some(next_st) = schema
                        .find_named_simple_type(next_ns, &next_qname.local_name)
                        .or_else(|| {
                            if next_qname.prefix.is_none() {
                                schema.find_named_simple_type_by_local(&next_qname.local_name)
                            } else {
                                None
                            }
                        })
                    {
                        // Propagate raw `xs:decimal` marker if an intermediate step restricted `xs:decimal`.
                        if next_st.local_props.meta().xsd_raw_type.as_deref() == Some("decimal") {
                            is_raw_dec = true;
                        }
                        // Inherit base-type DFDL properties only when not already bound by a
                        // derived `simpleType` closer to `rep_st` (most-derived binding wins).
                        for b in next_st.effective_props.bindings() {
                            if rep_props_resolved.get_property(&b.key).is_none() {
                                let _ = rep_props_resolved.set_property(&b.key, &b.value);
                            }
                        }
                        // Advance to the next base type and switch namespace scope to `next_st`.
                        curr_rep = &next_st.xsd_type;
                        curr_rep_ns = next_st.local_props.in_scope_namespaces();
                    } else {
                        // A named base `simpleType` referenced in the restriction chain is missing.
                        let msg = alloc::format!(
                            "Schema Definition Error: Unresolved base simpleType '{}' in dfdlx:repType '{}'",
                            next_qname.local_name, rep_type_str
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidFacetRestriction,
                            &msg,
                        ));
                    }
                }
                // Expand any `dfdl:ref` named format references collected along the `repType` chain
                // before converting `rep_props_resolved` into `ResolvedProperties`.
                self.resolve_ref_formats(&mut rep_props_resolved, &schema.defined_formats)?;
                if let XsdType::Simple(st) = curr_rep {
                    // Daffodil requires `dfdlx:repType` to derive from `xs:integer` (not raw
                    // `xs:decimal`, strings, floats, booleans, hexBinary, or calendar types).
                    // Note: `DfdlSimpleType::Decimal` is accepted here ONLY when `!is_raw_dec`,
                    // covering integer subtypes that widen to decimal storage in the IR.
                    let is_int_subtype = !is_raw_dec
                        && matches!(
                            st,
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
                        );
                    if !is_int_subtype {
                        // Map the actual primitive base type to its XSD name for a clear error;
                        // the `_ => "non-integer"` arm also covers `xs:decimal` when `is_raw_dec` is true.
                        let actual_name = match st {
                            DfdlSimpleType::String => "xs:string",
                            DfdlSimpleType::Float => "xs:float",
                            DfdlSimpleType::Double => "xs:double",
                            DfdlSimpleType::Boolean => "xs:boolean",
                            DfdlSimpleType::HexBinary => "xs:hexBinary",
                            DfdlSimpleType::Date => "xs:date",
                            DfdlSimpleType::Time => "xs:time",
                            DfdlSimpleType::DateTime => "xs:dateTime",
                            _ => "non-integer",
                        };
                        let msg = alloc::format!(
                            "Schema Definition Error: dfdlx:repType '{}' must be derived from xs:integer, not {}",
                            rep_type_str, actual_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &msg,
                        ));
                    }
                    // Record the underlying representation primitive type for runtime encoding/decoding.
                    resolved_props.ext_mut().rep_simple_type = Some(*st);
                }
                // Enumerated logical types paired with `dfdlx:repType` must map every enum value
                // to physical representation values via `dfdlx:repValues` or `dfdlx:repValueRanges`.
                if let Some(needs_rep) = effective_elem_props.meta().needs_rep_values.as_deref() {
                    let msg = alloc::format!(
                        "Schema Definition Error: enumerations must define dfdlx:repValues or dfdlx:repValueRanges when dfdlx:repType '{}' is defined",
                        needs_rep
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Resolve the `repType`'s raw PropertyStore under the element's structural parent
                // context so inherited defaults (encoding, byteOrder, etc.) match element scope
                // without leaking unrelated element-level overrides into `repType`.
                // Passing `self.resource_limits()` enforces the compiler's regex/expression caps.
                let structural_parent =
                    crate::compiler::lower::helpers::structural_parent_context(parent_props);
                let resolved_rep_props = rep_props_resolved.to_resolved_properties_with_limits(
                    Some(&structural_parent),
                    &self.resource_limits(),
                )?;
                // GFD.240 §10: validate the underlying `dfdlx:repType` simpleType under `StrictDfdl10`.
                if self.missing_property_policy
                    == crate::compiler::MissingPropertyPolicy::StrictDfdl10
                {
                    if let Some(rep_st) = resolved_props.rep_simple_type() {
                        self.validate_strict_required_simple_type_properties(
                            "repType",
                            &rep_type_str,
                            rep_st,
                            &resolved_rep_props,
                        )?;
                    }
                }
                // Copy physical length properties when `repType` specifies an explicit/non-implicit
                // lengthKind or a static/expression length value (`length_prop` carries expressions).
                if resolved_rep_props.length_kind != dfdl_sir::types::LengthKind::Implicit
                    || resolved_rep_props.length.is_some()
                    || resolved_rep_props.length_prop.is_some()
                {
                    resolved_props.length_kind = resolved_rep_props.length_kind;
                    resolved_props.length = resolved_rep_props.length;
                    resolved_props.length_prop = resolved_rep_props.length_prop.clone();
                }
                // Inherit non-text representation (`Binary`) from the representation simpleType;
                // text-represented `repType` leaves the element's `Text` default intact.
                if resolved_rep_props.representation != dfdl_sir::types::Representation::Text {
                    resolved_props.representation = resolved_rep_props.representation;
                }
                // Transfer physical framing, alignment, binary number, and encoding properties
                // from the representation type to the logical element.
                // Logical XSD attributes (facets, enumeration values, min/maxOccurs) remain untouched.
                // Length units (`bits`/`bytes`/`characters`) govern how `length` is interpreted.
                resolved_props.length_units = resolved_rep_props.length_units;
                // Alignment & units determine bit/byte padding preceding the physical representation.
                resolved_props.alignment = resolved_rep_props.alignment;
                resolved_props.alignment_units = resolved_rep_props.alignment_units;
                // Binary layout properties govern binary integer decoding/encoding of the rep field.
                resolved_props.binary_number_rep = resolved_rep_props.binary_number_rep;
                resolved_props.byte_order = resolved_rep_props.byte_order;
                resolved_props.bit_order = resolved_rep_props.bit_order;
                // Character encoding applies both to text-represented `repType` and framing delimiters.
                resolved_props.encoding = resolved_rep_props.encoding;
                // Keep any element-level `prefixLengthType`; only fall back to `repType`'s prefix type.
                if resolved_props.prefix_length_type.is_none() {
                    resolved_props.prefix_length_type =
                        resolved_rep_props.prefix_length_type.clone();
                }
                // Transfer text-number formatting and padding/trimming properties so text-encoded
                // integer `repType` definitions parse and unparse with the expected separators/patterns.
                resolved_props.text_number_extras_mut().text_number_pattern = resolved_rep_props
                    .text_number_pattern()
                    .map(alloc::string::String::from);
                // `textNumberRep` (`standard`/`zoned`) and `textStandardBase` (radix 2..36).
                resolved_props.text_number_rep = resolved_rep_props.text_number_rep;
                resolved_props.text_standard_base = resolved_rep_props.text_standard_base;
                // Clone dynamic or constant decimal/grouping separator expressions if configured.
                if let Some(prop) = resolved_rep_props.text_standard_decimal_separator_prop() {
                    resolved_props
                        .text_number_extras_mut()
                        .text_standard_decimal_separator_prop = prop.clone();
                }
                if let Some(prop) = resolved_rep_props.text_standard_grouping_separator_prop() {
                    resolved_props
                        .text_number_extras_mut()
                        .text_standard_grouping_separator_prop = prop.clone();
                }
                // Copy text justification padding and trimming configuration used when `repType`
                // represents a text-encoded integer field.
                resolved_props.text_pad_kind = resolved_rep_props.text_pad_kind;
                resolved_props.text_trim_kind = resolved_rep_props.text_trim_kind;
            } else {
                // Distinguish a built-in XSD primitive type (forbidden directly as `repType`)
                // from an unresolved user-defined `simpleType` QName.
                let parsed = self.parse_xsd_type_name(&rep_type_str, &schema.xsd_prefixes);
                if matches!(parsed, XsdType::Simple(_)) {
                    let msg = alloc::format!(
                        "Schema Definition Error: dfdlx:repType '{}' cannot be a primitive type (must be a named simpleType)",
                        rep_type_str
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Neither a built-in primitive nor a declared named `simpleType` matched.
                let msg = alloc::format!(
                    "Schema Definition Error: Unresolved dfdlx:repType '{}'",
                    rep_type_str
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::UnresolvedComponent,
                    &msg,
                ));
            }
        }
        Ok(())
    }

    /// Emits post-resolution warnings for facet contradictions, `textOutputMinLength`,
    /// non-emptyable XSD defaults, integer `div` coercion, tunable requirements, and ignored
    /// element-level properties.
    fn emit_element_property_warnings(
        &self,
        elem: &XsdElement,
        args: &super::super::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
        warnings: &mut alloc::vec::Vec<alloc::string::String>,
    ) -> DFDLResult<()> {
        let &super::super::ResolvedValidationArgs {
            effective_elem_props,
            compiled_type,
            ..
        } = args;
        // Run enumeration-vs-length-facet contradiction warnings on `xs:string` elements.
        if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::String)) {
            check_facets_contradict_warnings(resolved_props, warnings);
        }
        // Warn when an explicit `dfdl:length` is shorter than `dfdl:textOutputMinLength`.
        // During unparsing `textOutputMinLength` enforces a minimum character/byte output width
        // via padding, which cannot be satisfied cleanly when `explicit_len` is smaller.
        if resolved_props.length_kind == dfdl_sir::types::LengthKind::Explicit {
            if let Some(explicit_len) = resolved_props.length {
                // Zero `text_output_min_length` means no minimum output padding constraint is active.
                if resolved_props.text_output_min_length > 0
                    && explicit_len < resolved_props.text_output_min_length
                {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: Explicit dfdl:length ({}) is out of range of textOutputMinLength ({})",
                        explicit_len, resolved_props.text_output_min_length
                    ));
                }
            }
        }
        // Per DFDL §9.2.2 / §9.4.2, a non-nillable explicit-length (> 0) `xs:string` with
        // `textPadKind="none"` and empty initiator/terminator has no empty representation, so
        // an XSD `default="..."` attribute can never trigger during parsing.
        // Note: a dynamic initiator/terminator expression (`as_constant() == None`) could
        // evaluate to `""` at runtime, so this warning conservatively requires constant empty
        // (or absent) delimiters.
        if let Some(ref def_val) = elem.default_value {
            // Check every condition required for a non-emptyable explicit string:
            // 1. Simple `xs:string` with `lengthKind="explicit"` and positive fixed length.
            // 2. No padding (`TextPadKind::None`) that could produce empty content after unpadding.
            // 3. Not nillable (checking both raw `"nillable"` attribute and `elem.is_nillable`).
            // 4. Initiator and terminator are either absent or constant empty strings.
            if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::String))
                && resolved_props.length_kind == dfdl_sir::types::LengthKind::Explicit
                && resolved_props.length.is_some_and(|l| l > 0)
                && resolved_props.text_pad_kind == dfdl_sir::types::TextPadKind::None
                && args.effective_elem_props.get_property("nillable") != Some("true")
                && !elem.is_nillable
                && resolved_props
                    .initiator_prop
                    .as_ref()
                    .is_none_or(|p| p.as_constant().is_some_and(|s| s.is_empty()))
                && resolved_props
                    .terminator_prop
                    .as_ref()
                    .is_none_or(|p| p.as_constant().is_some_and(|s| s.is_empty()))
            {
                // Respect either local `dfdl:suppressSchemaDefinitionWarnings` on the element scope
                // or global warning suppression configured on `SchemaCompiler`.
                // Matching `"all"` follows Daffodil's wildcard warning-suppression convention.
                let suppressed_local = args
                    .elem_scope
                    .get_property(PropertyKey::SuppressSchemaDefinitionWarnings)
                    .is_some_and(|s| s.contains("noEmptyDefault") || s.contains("all"));
                if !suppressed_local && !self.is_warning_suppressed("noEmptyDefault") {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: Element with no empty representation. XSD default='{}' will be ignored when parsing.",
                        def_val
                    ));
                }
            }
        }
        // Warn when an `xs:float` element's `dfdl:inputValueCalc` performs XPath `div` on
        // integer-cast operands: XPath 2.0 `xs:integer div xs:integer` yields `xs:decimal`,
        // requiring deprecated implicit coercion from `xs:decimal` to `xs:float`.
        if matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::Float)) {
            if let Some(ivc) = resolved_props.input_value_calc_str() {
                /// Recursively detects whether an XPath expression AST contains a `div` binary
                /// operation with at least one explicit integer constructor cast operand.
                ///
                /// Integer division via `BinaryOp::IDiv` (`idiv`) returns `xs:integer` rather
                /// than `xs:decimal` and is intentionally excluded here.
                ///
                /// # Arguments
                ///
                /// * `ast` - Parsed XPath expression AST extracted from `dfdl:inputValueCalc`.
                ///
                /// # Returns
                ///
                /// `true` if any `div` operator in `ast` has an operand containing an integer
                /// cast constructor (`xs:short`, `xs:int`, `xs:long`, `xs:byte`, `xs:integer`).
                fn ast_has_int_div(ast: &dfdl_core::expr::ExprAst) -> bool {
                    use dfdl_core::expr::{BinaryOp, ExprAst};
                    /// Returns `true` if `e` contains an `xs:short`/`int`/`long`/`byte`/`integer`
                    /// constructor cast call anywhere within its subexpression tree.
                    ///
                    /// Checks `FnCall.name.local_name` against XSD signed integer constructor names
                    /// and recurses through unary, binary, and conditional (`if-then-else`) nodes.
                    fn contains_int_cast(e: &ExprAst) -> bool {
                        match e {
                            // Direct integer constructor call (e.g. `xs:int(...)`), or nested in arguments.
                            ExprAst::FnCall { name, args } => {
                                matches!(
                                    name.local_name.as_str(),
                                    "short" | "int" | "long" | "byte" | "integer"
                                ) || args.iter().any(contains_int_cast)
                            }
                            // Propagate through unary negation/plus.
                            ExprAst::Unary { expr, .. } => contains_int_cast(expr),
                            // Propagate through arithmetic/comparison sub-operands.
                            ExprAst::Binary { left, right, .. } => {
                                contains_int_cast(left) || contains_int_cast(right)
                            }
                            // Propagate through condition and both conditional branches.
                            ExprAst::IfThenElse {
                                cond,
                                then_expr,
                                else_expr,
                            } => {
                                contains_int_cast(cond)
                                    || contains_int_cast(then_expr)
                                    || contains_int_cast(else_expr)
                            }
                            // Literals, path expressions, and variables without casts return false.
                            _ => false,
                        }
                    }
                    // Inspect `BinaryOp::Div` directly, or recurse into compound AST nodes.
                    match ast {
                        // Flag `div` when either numerator or denominator contains an integer cast.
                        ExprAst::Binary {
                            op: BinaryOp::Div,
                            left,
                            right,
                        } => contains_int_cast(left) || contains_int_cast(right),
                        // Recurse into non-division binary expressions (e.g. `1.0 + (xs:int(a) div 2)`).
                        ExprAst::Binary { left, right, .. } => {
                            ast_has_int_div(left) || ast_has_int_div(right)
                        }
                        // Recurse through unary prefix operators.
                        ExprAst::Unary { expr, .. } => ast_has_int_div(expr),
                        // Recurse through conditional branches and predicate.
                        ExprAst::IfThenElse {
                            cond,
                            then_expr,
                            else_expr,
                        } => {
                            ast_has_int_div(cond)
                                || ast_has_int_div(then_expr)
                                || ast_has_int_div(else_expr)
                        }
                        // Recurse into function call argument expressions (e.g. `xs:float(a div b)`).
                        ExprAst::FnCall { args, .. } => args.iter().any(ast_has_int_div),
                        // Leaf AST nodes cannot contain a division operator.
                        _ => false,
                    }
                }
                // Parse `{ ... }` expression syntax and inspect the compiled XPath AST when valid;
                // literal values or malformed expressions (validated elsewhere) are skipped quietly.
                if let Some(inner) = dfdl_core::expr::PropertySyntax::parse(ivc).as_expression() {
                    if let Ok(ast) = dfdl_core::expr::parse_expr(inner) {
                        if ast_has_int_div(&ast)
                            && !self.is_warning_suppressed("deprecatedExpressionResultCoercion")
                        {
                            warnings.push(alloc::format!(
                                "Schema Definition Warning: Performing deprecated automatic conversion from xs:decimal to xs:float in expression '{}'",
                                ivc
                            ));
                        }
                    }
                }
            }
        }
        // For physical text simple elements (excluding `inputValueCalc`), enforce compiler-configured
        // requirements/warnings on `encodingErrorPolicy`, `textBidi`, and `floating` (DFDL §11.1 / §13.2).
        // These tunables mirror Apache Daffodil's strict/warn property checks for portable schemas.
        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.representation == dfdl_sir::types::Representation::Text
            && resolved_props.input_value_calc_prop.is_none()
        {
            // Table of `(property_name, require_error_flag, warn_flag)` checked uniformly below:
            // - `encodingErrorPolicy`: behavior on invalid byte sequences during decode/encode.
            // - `textBidi`: bidirectional text reordering mode (DFDL §13.2).
            // - `floating`: floating-component placement inside sequences (DFDL §14).
            let required = [
                (
                    "encodingErrorPolicy",
                    self.require_encoding_error_policy,
                    self.warn_encoding_error_policy,
                ),
                ("textBidi", self.require_text_bidi, self.warn_text_bidi),
                ("floating", self.require_floating, self.warn_floating),
            ];
            // `encodingErrorPolicy` tracks explicit definition separately because `ResolvedProperties`
            // defaults its runtime behavior even when omitted in the schema.
            // Checking `effective_elem_props` for `textBidi` / `floating` ensures explicit schema
            // presence is verified across the full lexical property inheritance chain.
            for (name, on, warn_on) in required {
                // `encodingErrorPolicy` tracks explicit definition separately because `ResolvedProperties`
                // defaults its runtime behavior even when omitted in the schema.
                let defined = if name == "encodingErrorPolicy" {
                    resolved_props.encoding_error_policy_defined
                } else {
                    effective_elem_props.get_property(name).is_some()
                };
                // Escalate missing property to a Schema Definition Error when `require_*` is enabled.
                if on && !defined {
                    let msg = alloc::format!(
                        "Schema Definition Error: Property dfdl:{} is not defined.",
                        name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
                // Otherwise emit a non-fatal warning when only `warn_*` is enabled.
                if warn_on && !defined {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: dfdl:{} is required but not defined.",
                        name
                    ));
                }
            }
        }

        // Batch 1 element-level warnings: invalid annotation point, ignored properties, vpattern, word-char, expression property.
        // DFDL §7.1: `<xs:complexType>` is not a valid DFDL annotation point (annotations must
        // sit on `<xs:element>`, `<xs:sequence>`, `<xs:choice>`, or `<xs:group>`).
        if elem.properties.meta().complex_type_annotation_warn {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: complexType is not a valid annotation point. Annotation ignored.",
            ));
        }
        // `daf:parseUnparsePolicy` was superseded by `dfdlx:parseUnparsePolicy` in Daffodil.
        if elem.properties.meta().daf_parse_unparse_policy_warn
            && !self.is_warning_suppressed("deprecatedParseUnparsePolicy")
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: Property daf:parseUnparsePolicy is deprecated. Use dfdlx:parseUnparsePolicy instead.",
            ));
        }
        // Local `dfdl:length` on a non-ref element has no effect under `lengthKind="implicit"`.
        // Element references (`element_ref.is_some()`) are excluded here because their `length`
        // may originate from the referenced global element's different `lengthKind` context.
        if elem.properties.meta().element_ref.is_none()
            && resolved_props.length_kind == dfdl_sir::types::LengthKind::Implicit
            && elem.properties.get_property("length").is_some()
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: DFDL property was ignored: dfdl:lengthKind=\"implicit\" causes dfdl:length to be ignored.",
            ));
        }
        // `dfdl:binaryNumberRep` only governs `representation="binary"` numeric elements (DFDL §13.7).
        if resolved_props.representation == dfdl_sir::types::Representation::Text
            && elem.properties.get_property("binaryNumberRep").is_some()
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: DFDL property was ignored: binaryNumberRep",
            ));
        }
        // Computed `dfdl:inputValueCalc` elements derive their value from XPath evaluation rather
        // than parsing physical text numbers, so `textNumberPattern` is unused on parse.
        if elem.properties.get_property("inputValueCalc").is_some()
            && elem.properties.get_property("textNumberPattern").is_some()
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: DFDL property was ignored: textNumberPattern",
            ));
        }
        // `dfdl:choiceDispatchKey` belongs on `<xs:choice>`, not on `<xs:element>` (DFDL §15.1.2).
        if let Some(cdk) = elem.properties.get_property("choiceDispatchKey") {
            warnings.push(alloc::format!(
                "Schema Definition Warning: DFDL property was ignored: choiceDispatchKey=\"{}\"",
                cdk
            ));
        }
        // Text boolean properties (DFDL §13.10) are ignored when the element type is not `xs:boolean`.
        // Note: `textBooleanPadCharacter` is checked separately in `repr_checks` when relevant.
        if !matches!(compiled_type, CompiledType::Simple(DfdlSimpleType::Boolean)) {
            for bool_prop in [
                "textBooleanTrueRep",
                "textBooleanFalseRep",
                "textBooleanJustification",
            ] {
                // Only warn for properties placed directly on the element/type, not inherited defaults.
                if elem.properties.get_property(bool_prop).is_some() {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: DFDL property was ignored: {}",
                        bool_prop
                    ));
                }
            }
        }
        // Warn if properties that require static literals per DFDL §13.6 / §13.11 look like `{...}`
        // expressions (for instance, `textStandardZeroRep="{0}"` instead of `"0"`).
        // Checking `elem.properties` directly ensures inherited global defaults aren't re-warned per element.
        for non_expr_prop in [
            "textStandardInfinityRep",
            "textStandardNaNRep",
            "textStandardZeroRep",
            "calendarTimeZone",
            "calendarPattern",
        ] {
            if let Some(val) = elem.properties.get_property(non_expr_prop) {
                // `PropertySyntax::parse` classifies unescaped `{...}` values as expressions.
                if !dfdl_core::expr::PropertySyntax::parse(val).is_literal() {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: Property {} value '{}' looks like an expression but expressions are not allowed.",
                        non_expr_prop, val
                    ));
                }
            }
        }
        // In DFDL §13.6, when a `textNumberPattern` uses virtual decimal scaling (`V`/`v`) in the
        // positive subpattern, any numeric formatting characters in the negative subpattern are ignored
        // (only the negative prefix/suffix affixes apply).
        if let Some(pat) = elem.properties.get_property("textNumberPattern") {
            // ICU/DFDL number patterns separate positive and negative subpatterns with `;`.
            if let Some((pos, neg)) = pat.split_once(';') {
                // Trigger when positive pattern specifies virtual decimal point (`V`/`v`) and negative
                // pattern includes digit/separator/scaling characters.
                if (pos.contains('V') || pos.contains('v'))
                    && neg
                        .chars()
                        .any(|c| matches!(c, '0'..='9' | '#' | '.' | ',' | 'V' | 'v'))
                {
                    warnings.push(alloc::format!(
                        "Schema Definition Warning: textNumberPattern negative numeric part '{}' is ignored in pattern '{}'",
                        neg, pos
                    ));
                }
            }
        }
        // Per DFDL §12.2, `emptyValueDelimiterPolicy="none"` cannot apply to a required, non-nillable
        // Under UTF-8, `\w` in `dfdl:assert` or `dfdl:discriminator` pattern tests can exhibit
        // locale/Unicode word-class differences across regex engines; emit a portability warning.
        // Inspect both element assertions (`asserts`) and any attached `discriminator` pattern.
        if resolved_props.encoding == dfdl_core::encoding::EncodingKind::Utf8
            && (resolved_props.asserts.iter().any(|a| {
                a.test_kind == dfdl_sir::types::TestKind::Pattern && a.test_expr.contains(r"\w")
            }) || (resolved_props.discriminator_test_kind
                == dfdl_sir::types::TestKind::Pattern
                && resolved_props
                    .discriminator
                    .as_deref()
                    .is_some_and(|d| d.contains(r"\w"))))
        {
            warnings.push(alloc::string::String::from(
                "Schema Definition Warning: encoding is 'UTF-8' and \\w was detected in pattern.",
            ));
        }
        Ok(())
    }
}

/// Populates implicit XML Schema Part 2 facets for derived integer subtypes, enforces
/// `xs:string`/`xs:hexBinary` representation rules (§13.2 / §13.14), computes
/// `alignment="implicit"` (§12.1.2 Table 14), and returns the raw XSD type name.
fn apply_builtin_integer_facets_and_repr_alignment<'a>(
    elem: &'a XsdElement,
    args: &'a super::super::ResolvedValidationArgs<'_>,
    resolved_props: &mut ResolvedProperties,
) -> &'a str {
    let &super::super::ResolvedValidationArgs {
        effective_elem_props,
        compiled_type,
        ..
    } = args;
    // Standard built-in simple type restrictions (§5.1, §5.2)
    // Prefer the raw XSD simple type name recorded during lowering (preserving distinctions
    // like `positiveInteger` vs `nonNegativeInteger` that collapse in `DfdlSimpleType`).
    // Falls back to `clean_elem_type_name(elem)` when `xsd_raw_type` is unset (e.g., direct element `@type`).
    let clean_type_name = effective_elem_props
        .meta()
        .xsd_raw_type
        .as_deref()
        .unwrap_or_else(|| super::clean_elem_type_name(elem));
    if let CompiledType::Simple(ref _st) = compiled_type {
        // Populate XML Schema Part 2 implicit facets for built-in integer derived types unless
        // a user restriction has already specified a tighter value (`is_none()` guard).
        // All five subtypes inherit `fractionDigits=0` (whole-number constraint) from `xs:integer`.
        match clean_type_name {
            "integer" => {
                // `xs:integer` fixes `fractionDigits=0` (XML Schema Part 2 §3.3.13).
                if resolved_props.facets.fraction_digits.is_none() {
                    resolved_props.facets.fraction_digits = Some(0);
                }
            }
            "nonNegativeInteger" => {
                // `xs:nonNegativeInteger` constrains values to `>= 0` with `fractionDigits=0`
                // (XML Schema Part 2 §3.3.20).
                if resolved_props.facets.fraction_digits.is_none() {
                    resolved_props.facets.fraction_digits = Some(0);
                }
                if resolved_props.facets.min_inclusive.is_none() {
                    resolved_props.facets.min_inclusive =
                        Some(alloc::string::ToString::to_string("0"));
                }
            }
            "positiveInteger" => {
                // `xs:positiveInteger` constrains values strictly to `> 0` (`minExclusive="0"`,
                // XML Schema Part 2 §3.3.25).
                if resolved_props.facets.fraction_digits.is_none() {
                    resolved_props.facets.fraction_digits = Some(0);
                }
                if resolved_props.facets.min_exclusive.is_none() {
                    resolved_props.facets.min_exclusive =
                        Some(alloc::string::ToString::to_string("0"));
                }
            }
            "nonPositiveInteger" => {
                // `xs:nonPositiveInteger` constrains values to `<= 0` (`maxInclusive="0"`,
                // XML Schema Part 2 §3.3.14).
                if resolved_props.facets.fraction_digits.is_none() {
                    resolved_props.facets.fraction_digits = Some(0);
                }
                if resolved_props.facets.max_inclusive.is_none() {
                    resolved_props.facets.max_inclusive =
                        Some(alloc::string::ToString::to_string("0"));
                }
            }
            "negativeInteger" => {
                // `xs:negativeInteger` constrains values strictly to `< 0` (`maxExclusive="0"`,
                // XML Schema Part 2 §3.3.15).
                if resolved_props.facets.fraction_digits.is_none() {
                    resolved_props.facets.fraction_digits = Some(0);
                }
                if resolved_props.facets.max_exclusive.is_none() {
                    resolved_props.facets.max_exclusive =
                        Some(alloc::string::ToString::to_string("0"));
                }
            }
            // Other built-in XSD simple types (such as `int`, `byte`, `decimal`, `string`)
            // either carry their bounds natively in `DfdlSimpleType` or have no default facets.
            _ => {}
        }
    }

    // DFDL §13.2: `xs:string` without `dfdlx:repType` is always text-represented, even when
    // an enclosing scope sets `dfdl:representation="binary"`.
    // When `dfdlx:repType` IS present on an `xs:string` (e.g., enum mapped to binary integer),
    // keep the binary representation inherited from `repType` above.
    if matches!(
        compiled_type,
        CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String)
    ) && resolved_props.rep_type().is_none()
    {
        resolved_props.representation = dfdl_sir::types::Representation::Text;
    } else if matches!(
        compiled_type,
        CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::HexBinary)
    ) {
        // DFDL §13.1/§13.14: xs:hexBinary is always binary-represented regardless of text defaults.
        resolved_props.representation = dfdl_sir::types::Representation::Binary;
    }
    // DFDL §12.1.2 (Table 14): when `dfdl:alignment="implicit"`, compute type- and
    // representation-dependent alignment in the element's `alignmentUnits` (after
    // `repType` and `xs:string`/`xs:hexBinary` representation overrides have settled).
    if resolved_props.is_alignment_implicit() {
        resolved_props.alignment = compute_type_implicit_alignment(compiled_type, resolved_props);
    }
    clean_type_name
}

/// Validates `lengthKind="prefixed"` with variable-width character encodings, binary
/// `lengthUnits="characters"`, and `lengthKind="implicit"` rules (§12.3.2), backfilling
/// facet-derived lengths where permitted.
fn validate_prefixed_and_implicit_lengths(
    elem: &XsdElement,
    args: &super::super::ResolvedValidationArgs<'_>,
    resolved_props: &mut ResolvedProperties,
    clean_type_name: &str,
) -> DFDLResult<()> {
    let &super::super::ResolvedValidationArgs { compiled_type, .. } = args;
    // Reject complex types configured with `lengthKind="prefixed"`, `lengthUnits="characters"`,
    // and a variable-width encoding, because unparsing cannot pre-measure character byte length
    // before writing the prefix length field.
    // Fixed-width encodings on complex prefixed character elements remain supported because
    // character count maps deterministically to byte length via constant bytes-per-char.
    if matches!(compiled_type, CompiledType::Complex(_))
        && resolved_props.length_kind == dfdl_sir::types::LengthKind::Prefixed
        && resolved_props.length_units == dfdl_sir::types::LengthUnits::Characters
        && dfdl_core::encoding::is_variable_width_encoding(resolved_props.encoding)
    {
        let msg = alloc::format!(
                "Schema Definition Error: Unparsing dfdl:lengthKind='prefixed' with dfdl:lengthUnits='characters' and a variable-width encoding ({}) is not supported for complex types",
                resolved_props.encoding
            );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &msg,
        ));
    }

    // DFDL §12.3: binary simple elements (excluding `xs:hexBinary`) cannot use
    // `lengthUnits="characters"` when `lengthKind` is `explicit` or `prefixed`, because
    // binary primitive encodings are measured in bits or bytes rather than text characters.
    if matches!(compiled_type, CompiledType::Simple(st) if *st != dfdl_core::infoset::DfdlSimpleType::HexBinary)
        && resolved_props.representation == dfdl_sir::types::Representation::Binary
        && matches!(
            resolved_props.length_kind,
            dfdl_sir::types::LengthKind::Explicit | dfdl_sir::types::LengthKind::Prefixed
        )
        && resolved_props.length_units == dfdl_sir::types::LengthUnits::Characters
    {
        let msg = alloc::format!(
                "Schema Definition Error: The dfdl:lengthUnits property cannot be 'characters' when dfdl:representation is 'binary' for element '{}'",
                elem.name.local_name
            );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidPropertyValue,
            &msg,
        ));
    }

    // DFDL §12.3.2: validate `lengthKind="implicit"` for physical (non-`inputValueCalc`) simple types
    // and backfill `resolved_props.length` from XML Schema length facets where applicable.
    if resolved_props.length_kind == dfdl_sir::types::LengthKind::Implicit
        && resolved_props.input_value_calc_prop.is_none()
    {
        if let CompiledType::Simple(ref st) = compiled_type {
            // Use the raw XSD type name for diagnostics when available (for example, on
            // element declarations), falling back to the canonical XSD local name for `st`
            // (for example, on anonymous inline simpleType restrictions).
            let type_name = if !clean_type_name.is_empty() {
                clean_type_name
            } else {
                match st {
                    // Arbitrary-precision decimal & integer family.
                    dfdl_core::infoset::DfdlSimpleType::Decimal => "decimal",
                    dfdl_core::infoset::DfdlSimpleType::Integer => "integer",
                    dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger => "nonNegativeInteger",
                    // IEEE-754 floating-point types.
                    dfdl_core::infoset::DfdlSimpleType::Double => "double",
                    dfdl_core::infoset::DfdlSimpleType::Float => "float",
                    // Signed fixed-width binary integer types.
                    dfdl_core::infoset::DfdlSimpleType::Int => "int",
                    dfdl_core::infoset::DfdlSimpleType::Long => "long",
                    dfdl_core::infoset::DfdlSimpleType::Short => "short",
                    dfdl_core::infoset::DfdlSimpleType::Byte => "byte",
                    // Unsigned fixed-width binary integer types.
                    dfdl_core::infoset::DfdlSimpleType::UnsignedLong => "unsignedLong",
                    dfdl_core::infoset::DfdlSimpleType::UnsignedInt => "unsignedInt",
                    dfdl_core::infoset::DfdlSimpleType::UnsignedShort => "unsignedShort",
                    dfdl_core::infoset::DfdlSimpleType::UnsignedByte => "unsignedByte",
                    // Character, opaque byte, and logical boolean types.
                    dfdl_core::infoset::DfdlSimpleType::String => "string",
                    dfdl_core::infoset::DfdlSimpleType::HexBinary => "hexBinary",
                    dfdl_core::infoset::DfdlSimpleType::Boolean => "boolean",
                    // ISO calendar / temporal types.
                    dfdl_core::infoset::DfdlSimpleType::Date => "date",
                    dfdl_core::infoset::DfdlSimpleType::Time => "time",
                    dfdl_core::infoset::DfdlSimpleType::DateTime => "dateTime",
                }
            };

            if resolved_props.representation == dfdl_sir::types::Representation::Text {
                // Under `representation="text"`, `lengthKind="implicit"` is only valid for
                // calendar types (length comes from `calendarPattern`) and constrained/emptyable `xs:string`.
                let is_valid_implicit = match st {
                    // Text numbers have no intrinsic fixed character length in DFDL §12.3.2.
                    dfdl_core::infoset::DfdlSimpleType::Decimal
                    | dfdl_core::infoset::DfdlSimpleType::Integer
                    | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                    | dfdl_core::infoset::DfdlSimpleType::Long
                    | dfdl_core::infoset::DfdlSimpleType::Int
                    | dfdl_core::infoset::DfdlSimpleType::Short
                    | dfdl_core::infoset::DfdlSimpleType::Byte
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedLong
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedInt
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedShort
                    | dfdl_core::infoset::DfdlSimpleType::UnsignedByte
                    | dfdl_core::infoset::DfdlSimpleType::Double
                    | dfdl_core::infoset::DfdlSimpleType::Float => false,
                    // Text calendars derive their implicit length from `dfdl:calendarPattern`.
                    dfdl_core::infoset::DfdlSimpleType::Date
                    | dfdl_core::infoset::DfdlSimpleType::Time
                    | dfdl_core::infoset::DfdlSimpleType::DateTime => true,
                    // Text booleans require explicit, pattern, or delimited length.
                    dfdl_core::infoset::DfdlSimpleType::Boolean => false,
                    dfdl_core::infoset::DfdlSimpleType::String => {
                        // Equal `minLength` and `maxLength` facets behave identically to `xs:length`
                        // by pinning the string to a single exact character/byte count.
                        let has_fixed_facets = match (
                            resolved_props.facets.min_length,
                            resolved_props.facets.max_length,
                        ) {
                            (Some(min), Some(max)) => min == max,
                            _ => false,
                        };
                        // Populate `resolved_props.length` from `xs:length` or `xs:maxLength`
                        // when no explicit `dfdl:length` was given.
                        // Note: `xs:length` takes precedence over `xs:maxLength` via `.or(...)`.
                        if (has_fixed_facets
                            || resolved_props.facets.max_length.is_some()
                            || resolved_props.facets.length.is_some())
                            && resolved_props.length.is_none()
                        {
                            resolved_props.length = resolved_props
                                .facets
                                .length
                                .or(resolved_props.facets.max_length);
                        }
                        // Byte-measured implicit string lengths require a single-byte fixed-width encoding
                        // (reject UTF-8/variable-width as well as UTF-16/UTF-32 fixed multi-byte encodings,
                        // because `lengthUnits="bytes"` cannot guarantee whole code-unit alignment).
                        if resolved_props.length_units == dfdl_sir::types::LengthUnits::Bytes
                            && (dfdl_core::encoding::is_variable_width_encoding(
                                resolved_props.encoding,
                            ) || resolved_props.encoding.is_utf16()
                                || resolved_props.encoding.is_utf32())
                        {
                            let msg = alloc::format!(
                                    "Schema Definition Error: dfdl:lengthKind='implicit' with dfdl:lengthUnits='bytes' for xs:string requires a single-byte fixed-width encoding, not '{}' on element '{}'",
                                    resolved_props.encoding,
                                    elem.name.local_name
                                );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                        // For physical `xs:string` with `lengthKind="implicit"`:
                        // - Fixed length (`xs:length` or `minLength == maxLength`) is always allowed.
                        // - Unbounded strings (`minLength` and `maxLength` both absent) are allowed only when
                        //   delimited (`initiator`/`terminator`/`separator`), optional (`minOccurs == 0`), or
                        //   nillable (allowing empty/nil content to establish an implicit boundary).
                        // - Half-bounded strings (`minLength` only, or `maxLength` > `minLength` without
                        //   `xs:length`) cannot determine an implicit length and are rejected.
                        // - Note: `nillable` is checked on both `effective_elem_props` and `elem.is_nillable`
                        //   for consistency across inline declarations and element references.
                        has_fixed_facets
                            || resolved_props.facets.length.is_some()
                            || (resolved_props.facets.min_length.is_none()
                                && resolved_props.facets.max_length.is_none()
                                && (resolved_props.initiator_prop.is_some()
                                    || resolved_props.terminator_prop.is_some()
                                    || resolved_props.separator_prop.is_some()
                                    || elem.min_occurs == 0
                                    || args.effective_elem_props.get_property("nillable")
                                        == Some("true")
                                    || elem.is_nillable))
                    }
                    // `xs:hexBinary` is forced to `Binary` above, so `Text` is unreachable here.
                    dfdl_core::infoset::DfdlSimpleType::HexBinary => false,
                };
                // Emit a type- and element-specific Schema Definition Error if implicit text length
                // is invalid for this simple type or facet/framing configuration.
                if !is_valid_implicit {
                    let msg = alloc::format!(
                            "Schema Definition Error: Type '{}': lengthKind='implicit' is not allowed with representation='text' on element '{}'",
                            type_name,
                            elem.name.local_name
                        );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            } else if resolved_props.representation == dfdl_sir::types::Representation::Binary
                && matches!(st, dfdl_core::infoset::DfdlSimpleType::HexBinary)
            {
                // For binary `xs:hexBinary` with `lengthKind="implicit"`, mirror the string
                // facet-length resolution rules (in bytes): fixed/exact facet length or
                // unbounded with framing/optionality/nillability.
                // Equal `minLength` and `maxLength` facets act as an implicit fixed byte length.
                let has_fixed_facets = match (
                    resolved_props.facets.min_length,
                    resolved_props.facets.max_length,
                ) {
                    (Some(min), Some(max)) => min == max,
                    _ => false,
                };
                // Backfill `resolved_props.length` from `xs:length` or `xs:maxLength` (in bytes)
                // when no explicit `dfdl:length` was configured (`xs:length` takes precedence).
                if (has_fixed_facets
                    || resolved_props.facets.max_length.is_some()
                    || resolved_props.facets.length.is_some())
                    && resolved_props.length.is_none()
                {
                    resolved_props.length = resolved_props
                        .facets
                        .length
                        .or(resolved_props.facets.max_length);
                }
                // Reject unbounded `xs:hexBinary` with `lengthKind="implicit"` unless framed or
                // capable of empty/nil representation (`minOccurs == 0` or `nillable`).
                // Check both the property store `"nillable"` attribute and `elem.is_nillable`
                // so inherited/ref nillability is respected consistently.
                // Delimited `xs:hexBinary` determines end-of-data from its initiator/terminator/separator.
                let valid_hex_implicit = has_fixed_facets
                    || resolved_props.facets.length.is_some()
                    || (resolved_props.facets.min_length.is_none()
                        && resolved_props.facets.max_length.is_none()
                        && (resolved_props.initiator_prop.is_some()
                            || resolved_props.terminator_prop.is_some()
                            || resolved_props.separator_prop.is_some()
                            || elem.min_occurs == 0
                            || args.effective_elem_props.get_property("nillable") == Some("true")
                            || elem.is_nillable));
                // Fail compilation if binary `hexBinary` has neither facet-fixed nor delimited length.
                if !valid_hex_implicit {
                    let msg = alloc::format!(
                            "Schema Definition Error: Length of binary data 'hexBinary' cannot be determined implicitly on element '{}'",
                            elem.name.local_name
                        );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            } else if resolved_props.representation == dfdl_sir::types::Representation::Binary
                && matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Decimal
                        | dfdl_core::infoset::DfdlSimpleType::Integer
                        | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                )
                && resolved_props.binary_number_rep == dfdl_sir::types::BinaryNumberRep::Binary
            {
                // Arbitrary-precision binary integers/decimals (`binaryNumberRep="binary"`)
                // have no fixed bit width in DFDL §13.7 and thus cannot use `lengthKind="implicit"`.
                // (Fixed-width binary integers such as `xs:int`/`xs:long` and BCD/packed
                // representations remain allowed or are checked in `repr_checks`.)
                let msg = alloc::format!(
                        "Schema Definition Error: Length of binary data '{}' cannot be determined implicitly.",
                        type_name
                    );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }
    }

    // All post-resolution `repType`, facet, alignment, and implicit-length invariants passed.
    Ok(())
}
