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

mod warnings;
pub(crate) use self::warnings::check_facets_contradict_warnings;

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
        warnings::emit_element_property_warnings(self, elem, args, resolved_props, warnings)?;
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
                                rep_props_resolved.set_property(&b.key, &b.value)?;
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
                crate::compiler::annotations::resolve_ref_formats(
                    &mut rep_props_resolved,
                    &schema.defined_formats,
                )?;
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
                    crate::compiler::lower::helpers::structural_parent_context(parent_props)?;
                let resolved_rep_props = rep_props_resolved.to_resolved_properties_with_limits(
                    Some(&structural_parent),
                    &self.resource_limits(),
                )?;
                // GFD.240 §10: validate the underlying `dfdlx:repType` simpleType under `StrictDfdl10`.
                if self.missing_property_policy
                    == crate::compiler::MissingPropertyPolicy::StrictDfdl10
                {
                    if let Some(rep_st) = resolved_props.rep_simple_type() {
                        super::required_props::validate_strict_required_simple_type_properties(
                            self.missing_property_policy,
                            "repType",
                            &rep_type_str,
                            rep_st,
                            &resolved_rep_props,
                        )?;
                    }
                }
                // Copy physical length properties when `repType` specifies an explicit/non-implicit
                // lengthKind or a static/expression length value (`length_prop` carries expressions).
                if resolved_rep_props.length_kind != dfdl_hir::types::LengthKind::Implicit
                    || resolved_rep_props.length.is_some()
                    || resolved_rep_props.length_prop.is_some()
                {
                    resolved_props.length_kind = resolved_rep_props.length_kind;
                    resolved_props.length = resolved_rep_props.length;
                    resolved_props.length_prop = resolved_rep_props.length_prop.clone();
                }
                // Inherit non-text representation (`Binary`) from the representation simpleType;
                // text-represented `repType` leaves the element's `Text` default intact.
                if resolved_rep_props.representation != dfdl_hir::types::Representation::Text {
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
                let parsed = crate::compiler::elements::type_names::parse_xsd_type_name(
                    &rep_type_str,
                    &schema.xsd_prefixes,
                );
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
        resolved_props.representation = dfdl_hir::types::Representation::Text;
    } else if matches!(
        compiled_type,
        CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::HexBinary)
    ) {
        // DFDL §13.1/§13.14: xs:hexBinary is always binary-represented regardless of text defaults.
        resolved_props.representation = dfdl_hir::types::Representation::Binary;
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
    // Complex types with `lengthKind="prefixed"`, `lengthUnits="characters"`, and variable-width
    // encodings (UTF-8, UTF-16 variable) are supported via scratch-buffer character counting
    // during unparsing and streaming character scanning during parsing (GFD.240 §12.3.4).

    // DFDL §12.3: binary simple elements (excluding `xs:hexBinary`) cannot use
    // `lengthUnits="characters"` when `lengthKind` is `explicit` or `prefixed`, because
    // binary primitive encodings are measured in bits or bytes rather than text characters.
    if matches!(compiled_type, CompiledType::Simple(st) if *st != dfdl_core::infoset::DfdlSimpleType::HexBinary)
        && resolved_props.representation == dfdl_hir::types::Representation::Binary
        && matches!(
            resolved_props.length_kind,
            dfdl_hir::types::LengthKind::Explicit | dfdl_hir::types::LengthKind::Prefixed
        )
        && resolved_props.length_units == dfdl_hir::types::LengthUnits::Characters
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
    if resolved_props.length_kind == dfdl_hir::types::LengthKind::Implicit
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

            if resolved_props.representation == dfdl_hir::types::Representation::Text {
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
                        if resolved_props.length_units == dfdl_hir::types::LengthUnits::Bytes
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
            } else if resolved_props.representation == dfdl_hir::types::Representation::Binary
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
            } else if resolved_props.representation == dfdl_hir::types::Representation::Binary
                && matches!(
                    st,
                    dfdl_core::infoset::DfdlSimpleType::Decimal
                        | dfdl_core::infoset::DfdlSimpleType::Integer
                        | dfdl_core::infoset::DfdlSimpleType::NonNegativeInteger
                )
                && resolved_props.binary_number_rep == dfdl_hir::types::BinaryNumberRep::Binary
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
