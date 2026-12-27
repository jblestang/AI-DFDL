//! Element, simple type, and complex type parsing and facet validation.
//!
//! This module implements the `<xs:element>`, `<xs:simpleType>`, and inline
//! `<xs:complexType>` parsing stages of `SchemaCompiler`, together with static
//! XML Schema Part 2 constraining-facet validation and DFDLX enumeration
//! representation (`dfdlx:repType`, `dfdlx:repValues`, `dfdlx:repValueRanges`)
//! checks.
//!
//! # Architecture Role
//!
//! ```text
//! <xs:element> / <xs:simpleType> XML events (XmlReader)
//!   │
//!   ├─► parse_element_node
//!   │     ├─► Attributes (name, ref, type, form, minOccurs, maxOccurs, nillable, default, fixed)
//!   │     ├─► Inline <xs:complexType> (<xs:sequence> / <xs:choice> / <xs:group> / EmptyComplex)
//!   │     └─► Inline <xs:simpleType> ──► parse_simple_type_body
//!   │
//!   ├─► parse_simple_type_body
//!   │     ├─► <xs:restriction base="..."> + constraining facets
//!   │     ├─► <xs:union memberTypes="..."> + inline <xs:simpleType> members
//!   │     └─► parse_and_validate_enumeration_rep_attributes (dfdlx:repValues / repValueRanges)
//!   │
//!   └─► validate_simple_type_facets (called during pre-resolution / lowering)
//!         └─► Applicability, lexical validity, bounds fitting, and min/max consistency
//! ```
//!
//! # Key Invariants
//!
//! - **Namespace capture before child consumption**: `XmlReader` pops element-local
//!   `xmlns:*` bindings on `EndElement`. Any type QName or `dfdl` prefix check that
//!   depends on the `<xs:element>` scope is resolved before reading child events.
//! - **Deferred errors on unused globals**: Certain invalid constructs on top-level
//!   declarations (such as `minOccurs` on a global `<xs:element>`, or an unresolved
//!   built-in `xs:` type name) are recorded via `PropertyStore::add_deferred_schema_error`
//!   so multi-root schemas can compile unrelated valid root elements without failing early.
//! - **Facet ordering vs. type conflicts**: Errors like combining `type="..."` with an
//!   inline `<xs:simpleType>` or omitting `base` on `<xs:restriction>` are flagged on
//!   `PropertyStoreMeta` and deferred until after `validate_simple_type_facets` runs.
//! - **Bounded range expansion**: `dfdlx:repValueRanges` checks all overlaps in `O(N)`
//!   against previously seen singletons/ranges, and only materializes individual integer
//!   mappings when `high - low <= 100_000`.
//! - **XSD subset enforcement**: Constructs disallowed by DFDL 1.0 §5 (`xs:attribute`,
//!   `xs:attributeGroup`, `xs:anyAttribute`, `xs:all`, `xs:any`, `xs:list`,
//!   `xs:complexContent`, `xs:simpleContent`, `xs:extension`, `xs:whiteSpace`,
//!   `xs:notation`, `xs:redefine`, identity constraints `xs:unique`/`xs:key`/`xs:keyref`,
//!   and `complexType/@mixed="true"`) are rejected as `DFDLErrorKind::SchemaDefinition`.
//!
//! # Module Organization
//!
//! - `SimpleTypeBodyArgs` / `SimpleTypeBodyResult`: Parameter and result structs
//!   for streaming `<xs:simpleType>` parsing.
//! - `resolve_named_simple_base_in_slice`: Bounded 32-hop chain resolver for named
//!   simple type bases referenced inside `<xs:union>`.
//! - `validate_simple_type_facets`: Static XML Schema Part 2 §4.3 facet
//!   applicability, lexical, and bound-ordering validator.
//! - `SchemaCompiler::parse_element_node`: Streaming `<xs:element>` parser for
//!   global and local particles, inline types, and DFDL/DFDLX annotations.
//! - `SchemaCompiler::parse_simple_type_body`: Depth-tracked `<xs:simpleType>`
//!   parser for `<xs:restriction>`, `<xs:union>`, and constraining facets.
//! - `SchemaCompiler::parse_xsd_type_name_*`: QName type classification helpers.
//! - `RepRangeOrVal` / `parse_and_validate_enumeration_rep_attributes`: DFDLX
//!   `repValues`/`repValueRanges` overlap checker and bounded expansion registrar.
//!
//! # Element Qualification Rules
//!
//! ```text
//! is_top_level? ──yes──► qualified iff targetNamespace.is_some()
//!       │
//!      no
//!       ├─► explicit @form? ──► qualified iff form == "qualified" && targetNamespace.is_some()
//!       ├─► @ref present?   ──► qualified iff ref prefix/default resolves to a namespace URI
//!       └─► local decl      ──► qualified iff elementFormDefault && targetNamespace.is_some()
//! ```
//!
//! # DFDLX Enumeration Representation Rules
//!
//! When an `<xs:simpleType>` or `<xs:element>` declares `dfdlx:repType`, its
//! `<xs:restriction>` enumerations map logical string values to physical integer
//! tokens (`dfdlx:repValues`) or closed integer intervals (`dfdlx:repValueRanges`).
//! Sibling enumerations must define pairwise disjoint integer sets; overlaps
//! trigger an immediate `SchemaDefinition` error, and if no `repValues` or
//! `repValueRanges` are specified directly, `needs_rep_values` instructs the
//! lowering pass to inherit them from the referenced `repType`.
//!
//! # Built-in XSD Simple Type Mapping
//!
//! `parse_xsd_type_name_resolved` maps the 19 DFDL-supported XML Schema Part 2
//! simple types into `DfdlSimpleType`:
//! - Signed integers: `byte` (`i8`), `short` (`i16`), `int` (`i32`), `long` (`i64`),
//!   and unbounded `integer`.
//! - Unsigned integers: `unsignedByte` (`u8`), `unsignedShort` (`u16`),
//!   `unsignedInt` (`u32`), `unsignedLong` (`u64`), and `nonNegativeInteger`.
//! - Floating-point & decimal: `float` (IEEE 754 binary32), `double` (binary64),
//!   and `decimal`.
//! - Text, binary, boolean, temporal: `string`, `anyURI` (mapped to `String` with
//!   `xsd_any_uri = true`), `hexBinary`, `boolean`, `date`, `time`, `dateTime`.
//!
//! # Deferred vs. Immediate Schema Definition Errors
//!
//! Multi-root DFDL schemas often declare unused top-level elements or auxiliary
//! components for alternate root entry points. To avoid aborting compilation of a
//! valid root due to an unused sibling declaration:
//! - Global `<xs:element>` particle attributes (`minOccurs`, `maxOccurs`, `form`),
//!   invalid top-level `@name` NCNames (without unbound prefix), malformed `@type`
//!   QNames with multiple colons, and unknown `xs:*` built-in `@type` names are
//!   queued via `PropertyStore::add_deferred_schema_error` and surfaced only when
//!   lowering actually visits that component.
//! - Top-level short-form attribute errors and invalid XSD child elements on global
//!   elements are pushed into `PropertyStoreMeta::validation_errors`.
//! - Combining `@type` with an inline `<xs:simpleType>`, or omitting `@base` on
//!   `<xs:restriction>`, sets `PropertyStoreMeta::type_and_inline_conflict` or
//!   `restriction_missing_base` so `validate_simple_type_facets` still reports
//!   facet violations first.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex types and elements)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL annotations on schema components)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Format annotations)
//! - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:outputValueCalc`)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Element, complexType, and simpleType structures)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in primitive types and §4.3 constraining facets)

use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use super::*;
use crate::annotation::{
    extract_dfdl_attributes, extract_dfdl_attributes_collecting,
    extract_dfdl_attributes_for_element, is_dfdl_ns,
};
use crate::xsd_ast::{XsdElement, XsdSequence, XsdType};

mod simple_type;
mod type_names;

pub(crate) use simple_type::validate_simple_type_facets;
pub(crate) use type_names::{parse_and_validate_enumeration_rep_attributes, RepRangeOrVal};

/// Mutable parameter bundle passed into `SchemaCompiler::parse_simple_type_body`.
///
/// Bundles the enclosing schema context, target `PropertyStore`, optional global
/// named simple-type lookup table (used when resolving union member base types),
/// and out-parameters for format-annotation flags and DFDLX representation items.
///
/// # Lifetime & Ownership
///
/// Borrowed mutably for the duration of a single `<xs:simpleType>` subtree parse
/// so inline element types (`named_simple_types = None`) and top-level global
/// simple types (`named_simple_types = Some(&prior_types)`) share one parser.
pub(crate) struct SimpleTypeBodyArgs<'a> {
    /// Enclosing `<xs:schema>` namespace prefixes and qualification defaults.
    pub ctx: super::ParseNodeContext<'a>,
    /// Property store receiving DFDL properties, facets, enumerations, and union members.
    pub props: &'a mut PropertyStore,
    /// Optional slice of already-parsed top-level `<xs:simpleType>` definitions for union resolution.
    pub named_simple_types: Option<&'a [crate::xsd_ast::XsdNamedSimpleType]>,
    /// Accumulator for non-fatal schema validation diagnostics emitted during body parsing.
    pub validation_errors: &'a mut Vec<String>,
    /// Optional local name of the owning `<xs:element>` or `<xs:simpleType>` for diagnostic context.
    pub owner_name: Option<&'a str>,
    /// Set to `true` if a `dfdl:format` annotation appears directly under `<xs:simpleType>`.
    ///
    /// Tracked separately from `rest_has_fmt` so DFDL 1.0 §8.1 scoping checks can
    /// report whether format properties originated on the type vs. its restriction.
    pub st_has_fmt: &'a mut bool,
    /// Set to `true` if a `dfdl:format` annotation appears directly under `<xs:restriction>`.
    ///
    /// Enables downstream validation to distinguish restriction-level annotations from
    /// enclosing `<xs:simpleType>` annotations.
    pub rest_has_fmt: &'a mut bool,
    /// Tracks parsed `dfdlx:repValues` / `dfdlx:repValueRanges` entries to detect overlaps across enums.
    ///
    /// Populated incrementally across `<xs:enumeration>` siblings in document order.
    pub seen_rep_items: &'a mut Vec<(String, RepRangeOrVal)>,
}

/// Output summary produced by `SchemaCompiler::parse_simple_type_body`.
///
/// Reports the resolved underlying `XsdType`, the raw base type QName string
/// from `<xs:restriction base="...">` (if present), and whether any restriction
/// or union definition was actually encountered inside the `<xs:simpleType>`.
///
/// # Field Invariants
///
/// - When `has_type_def` is `false` (for example, an `<xs:simpleType>` containing
///   only `<xs:annotation>` or an `<xs:restriction>` missing `@base`), callers should
///   not overwrite an existing `@type` attribute with the default `String` fallback.
/// - `base_type_name` captures the first `<xs:restriction base="...">` QName seen,
///   allowing callers to distinguish `xs:integer`/`xs:nonNegativeInteger`/`xs:anyURI`
///   raw XSD names during facet validation and `dfdlx:repType` checks.
pub(crate) struct SimpleTypeBodyResult {
    /// Resolved primitive or named `XsdType` derived from the restriction base or union members.
    pub xsd_type: XsdType,
    /// Raw `base` attribute string from the first `<xs:restriction>` encountered, if any.
    pub base_type_name: Option<String>,
    /// `true` if a restriction base or union member type successfully established the type.
    pub has_type_def: bool,
}

impl SchemaCompiler<'_> {
    /// Parses an `<xs:element>` start element and its full child subtree into an `XsdElement`.
    ///
    /// Handles both global (`is_top_level = true`) and local particle (`is_top_level = false`)
    /// declarations, including element references (`ref="..."`), inline `<xs:complexType>`
    /// wrappers (`<xs:sequence>`, `<xs:choice>`, `<xs:group>`, or empty complex content),
    /// inline `<xs:simpleType>` restrictions/unions, and attached `<xs:annotation>` /
    /// `<xs:appinfo>` / `<dfdl:assert>` DFDL annotations.
    ///
    /// # Child Event State Machine
    ///
    /// ```text
    /// <xs:element>
    ///   ├─► <xs:annotation>/<xs:appinfo>  ──► Element PropertyStore (unless non-DFDL source)
    ///   ├─► <dfdl:assert>                 ──► Element PropertyStore assertions
    ///   ├─► <xs:simpleType>               ──► parse_simple_type_body -> inline_type
    ///   └─► <xs:complexType> (in_complex_type = true)
    ///         ├─► <xs:annotation>/<xs:appinfo> ──► Throwaway store + complex_type_annotation_warn
    ///         ├─► <xs:sequence>           ──► InlineSequence
    ///         ├─► <xs:choice>             ──► InlineChoice
    ///         ├─► <xs:group>              ──► InlineSequence([group_term])
    ///         └─► </xs:complexType> (no model group) ──► EmptyComplex
    /// ```
    ///
    /// # Attribute Validation Rules
    ///
    /// - `@name` and `@ref` cannot both appear, and at least one is required.
    /// - `@ref` forbids `@name`, `@type`, `@nillable`, `@default`, `@fixed`, `@form`,
    ///   and any inline `<xs:simpleType>` or `<xs:complexType>` child.
    /// - `@default` and `@fixed` are mutually exclusive.
    /// - Top-level (`is_top_level = true`) declarations forbid `@minOccurs`, `@maxOccurs`,
    ///   and `@form` (deferred as schema errors so unused globals do not break valid roots).
    ///
    /// # Type Precedence
    ///
    /// 1. Inline `<xs:complexType>` or `<xs:simpleType>` (`inline_type`, when defined).
    /// 2. Explicit `@type` attribute resolved via `parse_xsd_type_name_resolved`.
    /// 3. Fallback default `xs:string` when neither `@type` nor an inline type is given
    ///    (XSD Part 1 §3.3.2; overridden later during lowering when `@ref` targets a
    ///    global element declaration).
    ///
    /// # Arguments
    ///
    /// - `reader`: Streaming `XmlReader` positioned immediately after the `<xs:element>` start tag.
    /// - `elem_qname`: Qualified name of the `<xs:element>` start tag itself.
    /// - `attributes`: Slice of XML attributes present on `<xs:element>`.
    /// - `elem_location`: Byte-offset source location of `<xs:element>`, converted to 1-based line/column.
    /// - `ctx`: Enclosing schema context (`xsd_prefixes`, `target_namespace`, `element_form_default`).
    /// - `is_top_level`: `true` for direct children of `<xs:schema>`, `false` for particles inside model groups.
    ///
    /// # Returns
    ///
    /// Returns the constructed `XsdElement` containing resolved `QName`, `XsdType`,
    /// occurrence bounds (`min_occurs`, `max_occurs`), `is_nillable`, `default`/`fixed`
    /// values, and accumulated `PropertyStore` bindings and deferred diagnostics.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on malformed occurrence counts, invalid
    /// `form`/`nillable`/`name` attributes, illegal attribute combinations with `ref` or
    /// `default`+`fixed`, `mixed="true"` on `<xs:complexType>`, unsupported XSD constructs,
    /// `dfdl:format` placed directly under `<xs:element>`, or conflicting `dfdl:outputValueCalc`
    /// and `dfdlx:repType` on the same element.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Complex types and elements)
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL annotations on elements)
    /// - [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180) (`dfdl:outputValueCalc`)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (§3.3 Element declarations)
    pub(crate) fn parse_element_node(
        &self,
        reader: &mut XmlReader,
        elem_qname: &dfdl_xml::XmlQName,
        attributes: &[Attribute],
        elem_location: dfdl_xml::SourceLocation,
        ctx: super::ParseNodeContext<'_>,
        is_top_level: bool,
    ) -> DFDLResult<XsdElement> {
        // Unpack enclosing schema defaults so qualified name resolution matches document rules.
        let super::ParseNodeContext {
            xsd_prefixes,
            target_namespace,
            element_form_default,
        } = ctx;
        // Initialize XSD attribute accumulators with schema defaults (`minOccurs=1`, `maxOccurs=1`).
        // Optional element declaration name (`xs:element/@name`).
        let mut name_opt = None;
        // Optional reference to a global element (`xs:element/@ref`).
        let mut ref_opt = None;
        // Optional named type reference (`xs:element/@type`).
        let mut type_opt = None;
        // Optional explicit local qualification override (`qualified` / `unqualified`).
        let mut form_opt = None;
        // Minimum particle occurrence count (XSD default: 1).
        let mut min_occurs = 1;
        // Maximum particle occurrence count (`None` represents `unbounded`; XSD default: `Some(1)`).
        let mut max_occurs = Some(1);
        // Presence flags needed because global declarations forbid explicit occurrence/`form` attrs.
        let mut has_min_occurs_attr = false;
        let mut has_max_occurs_attr = false;
        // Presence flag needed because `ref="..."` forbids `nillable="..."` even when `false`.
        let mut has_nillable_attr = false;
        // Whether `<xs:element nillable="true">` allows nilled infoset values (DFDL 1.0 §13.15).
        let mut nillable = false;
        // Optional XSD `@default` lexical value for empty/missing elements.
        let mut default_val = None;
        // Optional XSD `@fixed` lexical value constraining element content.
        let mut fixed_val = None;
        // Local property store accumulating short-form attributes, long-form annotations, and facets.
        let mut local_props = PropertyStore::new();
        // Record 1-based source coordinates for subsequent diagnostics and trace output.
        // Converts the 0-based byte offset from `XmlReader` into `(line, column)`.
        let (src_line, src_col) = reader.line_col_at(elem_location.byte_offset);
        // Attach coordinates to `PropertyStoreMeta` so lowering diagnostics point to this element.
        local_props.meta_mut().source_line = Some(src_line);
        local_props.meta_mut().source_col = Some(src_col);
        // Deferred annotation/element validation errors collected on top-level declarations.
        let mut elem_val_errs: Vec<String> = Vec::new();

        // First pass: extract unprefixed standard XML Schema attributes from `<xs:element>`.
        for attr in attributes {
            // Prefixed attributes (e.g. `dfdl:*`, `dfdlx:*`) are handled by annotation extraction below.
            if attr.name.prefix.is_some() {
                continue;
            }
            match attr.name.local_name {
                // Element local name for declarations.
                "name" => name_opt = Some(alloc::string::ToString::to_string(&attr.value)),
                // Reference QName pointing to a global `<xs:element>`.
                "ref" => ref_opt = Some(alloc::string::ToString::to_string(&attr.value)),
                // Type QName pointing to an XSD built-in or schema-defined type.
                "type" => type_opt = Some(alloc::string::ToString::to_string(&attr.value)),
                "form" => {
                    // XSD Part 1 §3.3.2 restricts `form` to `"qualified"` or `"unqualified"`.
                    if !matches!(attr.value.trim(), "qualified" | "unqualified") {
                        // Reject any unrecognized form token immediately as a Schema Definition Error.
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            &alloc::format!(
                                "Schema Definition Error: Invalid form '{}' on xs:element",
                                attr.value
                            ),
                        ));
                    }
                    // Store trimmed canonical form string for local QName qualification below.
                    form_opt = Some(alloc::string::ToString::to_string(attr.value.trim()));
                }
                "minOccurs" => {
                    has_min_occurs_attr = true;
                    // `minOccurs` must be a non-negative integer (`usize`).
                    // Parsed into `usize` since negative or non-numeric bounds are invalid in XSD.
                    min_occurs = attr.value.parse::<usize>().map_err(|_| {
                        // Surface uniform Schema Definition Error for invalid occurrence integers.
                        DFDLError::sde_static(
                            dfdl_core::SdeKind::InvalidPropertyValue,
                            "Invalid minOccurs attribute integer",
                        )
                    })?;
                }
                "maxOccurs" => {
                    has_max_occurs_attr = true;
                    // `"unbounded"` maps to `None`; otherwise require a valid `usize`.
                    if attr.value == "unbounded" {
                        // Unbounded repetition has no static upper limit (`None`).
                        max_occurs = None;
                    } else {
                        // Bounded repetition requires a valid non-negative integer (`Some(n)`).
                        // Upper bound of 0 is permitted by XSD (prohibited occurrence) and handled in lowering.
                        max_occurs = Some(attr.value.parse::<usize>().map_err(|_| {
                            // Surface uniform Schema Definition Error for invalid occurrence integers.
                            DFDLError::sde_static(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                "Invalid maxOccurs attribute integer",
                            )
                        })?);
                    }
                }
                "nillable" => {
                    has_nillable_attr = true;
                    // Accept canonical XSD boolean lexical literals (`true`/`1` and `false`/`0`).
                    match attr.value.trim() {
                        // Both `"true"` and `"1"` enable DFDL nil-value handling on this element.
                        "true" | "1" => nillable = true,
                        // Both `"false"` and `"0"` keep `nillable` disabled.
                        "false" | "0" => nillable = false,
                        // Reject invalid boolean spellings such as `"yes"` or `"TRUE"`.
                        other => {
                            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                                &alloc::format!(
                                    "Schema Definition Error: Invalid boolean value '{}' for attribute 'nillable'",
                                    other
                                ),
                            ));
                        }
                    }
                }
                // Default lexical value used when element is empty/omitted per DFDL 1.0 §9.4.
                "default" => default_val = Some(alloc::string::ToString::to_string(&attr.value)),
                // Fixed lexical value enforced on element infoset value.
                "fixed" => fixed_val = Some(alloc::string::ToString::to_string(&attr.value)),
                // Ignore unrecognized unprefixed XML attributes (schema validation handles strict checks).
                _ => {}
            }
        }

        // Extract short-form `dfdl:*` and `dfdlx:*` attributes on `<xs:element>`, collecting
        // top-level validation issues into `elem_val_errs` rather than aborting unrelated roots.
        extract_dfdl_attributes_collecting(
            // Full XML attribute slice from the `<xs:element>` start tag.
            attributes,
            // Target store receiving valid short-form property bindings.
            &mut local_props,
            // Scope validation rules to `<xs:element>` (rejecting properties valid only on sequences/choices).
            Some("xs:element"),
            // Collect non-fatal validation errors for global elements instead of failing immediately.
            &mut elem_val_errs,
            // Controls whether invalid property errors are collected vs returned immediately.
            is_top_level,
        )?;
        // Snapshot namespace bindings in scope on this element for XPath/QName resolution.
        // Stored on `local_props` before child traversal pops any locally declared `xmlns:*` attributes.
        local_props.add_namespaces(&reader.in_scope_namespace_bindings())?;

        // Validate that `@name` (when present) is a legal XML NCName (no colons or invalid chars).
        if let Some(ref raw_name) = name_opt {
            if !crate::annotation::is_valid_xml_ncname(raw_name) {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid NCName '{}' for xs:element/@name",
                    raw_name
                );
                if is_top_level {
                    // Preserve XSD facet-pattern diagnostic when a prefixed name has an unbound prefix.
                    if raw_name
                        .split_once(':')
                        .is_some_and(|(pfx, _)| reader.resolve_prefix(pfx).is_none())
                    {
                        // Report NCName lexical facet failure into top-level validation diagnostics.
                        elem_val_errs.push(alloc::format!(
                            "Schema Definition Error: Value '{}' is not facet-valid with respect to pattern for type 'NCName'",
                            raw_name
                        ));
                    } else {
                        // Defer general invalid-NCName error to lowering so unrelated roots can still compile.
                        local_props.add_deferred_schema_error(&msg)?;
                    }
                } else {
                    // Local particle elements fail immediately on invalid NCNames.
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidPropertyValue,
                        &msg,
                    ));
                }
            }
        }

        // Global `<xs:element>` declarations cannot carry particle occurrence or `form` attributes (XSD §3.3.3).
        if is_top_level && (has_min_occurs_attr || has_max_occurs_attr || form_opt.is_some()) {
            // Defer to component lowering so unused global declarations in multi-root schemas do not break unrelated roots.
            local_props.add_deferred_schema_error(
                "Schema Definition Error: Global xs:element cannot specify 'minOccurs', 'maxOccurs', or 'form'",
            )?;
        }

        // XSD §3.3.2: `default` and `fixed` are mutually exclusive on an element declaration.
        if default_val.is_some() && fixed_val.is_some() {
            return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                &alloc::format!(
                    "Schema Definition Error: Element '{}' cannot specify both 'default' and 'fixed' attributes",
                    name_opt.as_deref().unwrap_or("")
                ),
            ));
        }

        // XSD §3.3.3: an element reference (`ref="..."`) cannot define `name`, `type`, `nillable`,
        // `default`, `fixed`, or `form`.
        if let Some(ref r) = ref_opt {
            // Check every forbidden sibling attribute individually so invalid refs fail fast.
            if name_opt.is_some()
                || type_opt.is_some()
                || has_nillable_attr
                || default_val.is_some()
                || fixed_val.is_some()
                || form_opt.is_some()
            {
                // References may carry occurrence bounds and DFDL annotations, but never declaration attributes.
                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: The 'name', 'type', 'nillable', 'default', 'fixed', and 'form' attributes cannot appear when 'ref' is specified on an element declaration",
                ));
            }
            // Record raw `@ref` target QName so component lowering can link to the global element declaration.
            local_props.meta_mut().element_ref = Some(String::from(r));
        }
        // Track explicit `form="qualified"` for downstream infoset qualification diagnostics.
        if form_opt.as_deref() == Some("qualified") {
            local_props.meta_mut().form_qualified = true;
        }

        // Every `<xs:element>` must carry either `name` or `ref`.
        if name_opt.is_none() && ref_opt.is_none() {
            return Err(DFDLError::sde(dfdl_core::SdeKind::General,
                "Schema Definition Error: The 'name' attribute is required for an element declaration without 'ref'",
            ));
        }

        // Determine the element's local name from `@name`, `@ref`'s local part, or the XML tag fallback.
        // Parse `@ref` QName if present so its prefix and local part can resolve the target element.
        let parsed_ref = ref_opt.as_ref().map(|r| QName::parse(r));
        // Priority: explicit `@name`, then `@ref` local name, then raw XML start-tag name.
        let name_str = name_opt
            .as_ref()
            .cloned()
            .or_else(|| parsed_ref.as_ref().map(|p| p.local_name.clone()))
            .unwrap_or_else(|| elem_qname.local_name.clone());

        // Resolve the target namespace URI for `@ref` using in-scope prefix or default namespace bindings.
        let ref_ns = if let Some(ref p) = parsed_ref {
            if let Some(ref pref) = p.prefix {
                // Explicit prefix on `@ref` must be bound in the current XML namespace stack.
                let Some(uri) = reader.resolve_prefix(pref) else {
                    return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml,
                        &alloc::format!(
                            "Schema Definition Error: Undeclared namespace prefix '{}' in element ref '{}'",
                            pref,
                            ref_opt.as_deref().unwrap_or("")
                        ),
                    ));
                };
                Some(alloc::string::ToString::to_string(uri))
            } else {
                // Unprefixed `@ref` resolves against the active `xmlns="..."` default namespace, if any.
                reader
                    .resolve_default_ns()
                    .map(alloc::string::ToString::to_string)
            }
        } else {
            None
        };

        // Determine whether the element's resulting QName is namespace-qualified:
        // top-level elements follow `targetNamespace`; references follow `ref_ns`; local
        // declarations follow explicit `@form` or schema-wide `elementFormDefault`.
        let is_qualified = if is_top_level {
            // Global element declarations are always qualified when the schema has a `targetNamespace`.
            target_namespace.is_some()
        } else if let Some(ref form) = form_opt {
            // Local `@form` overrides `elementFormDefault`, but only if a `targetNamespace` exists.
            form == "qualified" && target_namespace.is_some()
        } else if ref_opt.is_some() {
            // Element references inherit the qualification of the resolved target global declaration.
            ref_ns.is_some()
        } else {
            // Default local declaration qualification follows `elementFormDefault`.
            element_form_default && target_namespace.is_some()
        };

        // Construct the element's `QName` with its resolved namespace and an in-scope prefix if qualified.
        let qname = if is_qualified {
            // Element references take the referenced declaration's namespace; definitions take `target_namespace`.
            let effective_ns = if ref_opt.is_some() {
                ref_ns.as_deref()
            } else {
                target_namespace
            };
            if let Some(target_ns) = effective_ns {
                // Pick the first in-scope prefix bound to `target_ns` for readable serialization/diagnostics.
                let prefix = reader.find_prefixes_for_uri(target_ns).into_iter().next();
                QName::with_namespace(target_ns, &name_str, prefix.as_deref())
            } else {
                // Fallback to local QName if effective namespace is absent.
                QName::local(&name_str)
            }
        } else {
            // Unqualified local elements carry no namespace URI.
            QName::local(&name_str)
        };

        // State tracked while streaming the child XML events of `<xs:element>`.
        // Anonymous inline type (`InlineSequence`, `InlineChoice`, `EmptyComplex`, or simple restriction/union).
        let mut inline_type = None;
        // Raw `base` QName string when an inline `<xs:simpleType>` uses `<xs:restriction>`.
        let mut inline_base_type_name = None;
        // True while streaming children inside an `<xs:complexType>` child element.
        let mut in_complex_type = false;
        // Tracks whether `<xs:element>` carried a direct `<dfdl:format>` annotation.
        let mut elem_has_fmt = false;
        // Tracks whether an inline `<xs:simpleType>` carried a `<dfdl:format>` annotation.
        let mut st_has_fmt = false;
        // Tracks whether an inline `<xs:restriction>` carried a `<dfdl:format>` annotation.
        let mut rest_has_fmt = false;
        // True once a model group (`sequence`, `choice`, or `group`) was parsed inside `<xs:complexType>`.
        let mut complex_type_has_model_group = false;
        // Accumulates `dfdlx:repValues`/`repValueRanges` across inline `<xs:enumeration>` facets.
        let mut seen_rep_items: Vec<(String, RepRangeOrVal)> = Vec::new();
        // Check whether the unprefixed default namespace on `<xs:element>` is XML Schema.
        let elem_default_ns_is_xsd =
            reader.resolve_default_ns() == Some("http://www.w3.org/2001/XMLSchema");
        // Capture whether `type`'s namespace resolves to XSD before consuming child events
        // pops any xmlns:* bindings declared directly on this <xs:element>.
        let type_is_xsd = match type_opt
            .as_deref()
            .and_then(|t| t.split_once(':').map(|(p, _)| p))
        {
            // Prefixed type QName: resolve via active reader bindings, or fall back to schema-level `xsd_prefixes`.
            Some(p) => match reader.resolve_prefix(p) {
                Some(uri) => uri == "http://www.w3.org/2001/XMLSchema",
                None => xsd_prefixes.iter().any(|xp| xp == p),
            },
            // Unprefixed type QName: XSD only if the default `xmlns` on `<xs:element>` is XMLSchema.
            None => elem_default_ns_is_xsd,
        };

        // Stream child events until the matching `</xs:element>` end tag (or an unexpected sibling
        // event that must be pushed back for the caller).
        while let Some(event) = crate::compiler::next_schema_event(reader)? {
            match event {
                XmlEvent::StartElement {
                    ref name,
                    ref attributes,
                    ..
                } => {
                    let local = name.local_name.as_str();
                    if local == "sequence" {
                        // `<xs:sequence>` is only valid inside an active `<xs:complexType>`.
                        if in_complex_type {
                            // Parse the child sequence model group and attach it as the element's inline type.
                            let seq = self.parse_sequence_node(reader, attributes, ctx)?;
                            inline_type = Some(XsdType::InlineSequence(seq));
                            complex_type_has_model_group = true;
                        } else if super::is_xsd_element_name(name, xsd_prefixes) {
                            // Reject `<xs:sequence>` placed directly under `<xs:element>` without `<xs:complexType>`.
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                                "Schema Definition Error: 'xs:sequence' is not allowed directly inside 'xs:element' without 'xs:complexType'",
                            ));
                        } else {
                            // Non-XSD element belongs to an enclosing scope; push back and stop.
                            reader.push_back(event);
                            break;
                        }
                    } else if local == "choice" {
                        // `<xs:choice>` is only valid inside an active `<xs:complexType>`.
                        if in_complex_type {
                            // Parse the child choice model group and attach it as the element's inline type.
                            let choice = self.parse_choice_node(
                                reader,
                                attributes,
                                xsd_prefixes,
                                target_namespace,
                                element_form_default,
                            )?;
                            inline_type = Some(XsdType::InlineChoice(choice));
                            complex_type_has_model_group = true;
                        } else if super::is_xsd_element_name(name, xsd_prefixes) {
                            // Reject `<xs:choice>` placed directly under `<xs:element>` without `<xs:complexType>`.
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                                "Schema Definition Error: 'xs:choice' is not allowed directly inside 'xs:element' without 'xs:complexType'",
                            ));
                        } else {
                            // Non-XSD `<choice>` belongs to an outer scope; restore event and exit.
                            reader.push_back(event);
                            break;
                        }
                    } else if local == "group" {
                        // A `<xs:group ref="...">` inside `<xs:complexType>` wraps into a single-member inline sequence.
                        if in_complex_type {
                            // Parse group reference particle and synthesize a 1-member `XsdSequence` wrapper.
                            let group_term =
                                self.parse_group_ref_node(reader, attributes, xsd_prefixes)?;
                            let seq = XsdSequence {
                                members: alloc::vec![group_term],
                                properties: PropertyStore::new(),
                            };
                            inline_type = Some(XsdType::InlineSequence(seq));
                            complex_type_has_model_group = true;
                        } else if super::is_xsd_element_name(name, xsd_prefixes) {
                            // Reject `<xs:group>` placed directly under `<xs:element>` without `<xs:complexType>`.
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                                "Schema Definition Error: 'xs:group' is not allowed directly inside 'xs:element' without 'xs:complexType'",
                            ));
                        } else {
                            // Non-XSD `<group>` belongs to an outer scope; restore event and exit.
                            reader.push_back(event);
                            break;
                        }
                    } else if local == "format" {
                        // `<dfdl:format>` must sit inside `<xs:annotation>/<xs:appinfo>`, never directly in `<xs:element>`.
                        if crate::annotation::is_dfdl_ns(
                            name.namespace.as_deref(),
                            name.prefix.as_deref(),
                        ) {
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidAnnotationPlacement,
                                "Schema Definition Error: dfdl:format annotation is not allowed on xs:element",
                            ));
                        }
                        // Non-DFDL `<format>` tags on elements outside complexType still yield any DFDL attributes.
                        if !in_complex_type {
                            extract_dfdl_attributes(attributes, &mut local_props)?;
                        }
                    } else if (local == "annotation" || local == "appinfo")
                        && super::is_xsd_element_name(name, xsd_prefixes)
                    {
                        // Temporary sinks for schema-global definitions; elements cannot define globals
                        // directly, and complexType annotations are discarded after warning detection.
                        let mut dummy_defs = Vec::new();
                        let mut dummy_fmts = Vec::new();
                        let mut dummy_schemes = Vec::new();
                        let mut dummy_val_errs = Vec::new();
                        if in_complex_type {
                            // DFDL annotations on an inline `<xs:complexType>` are invalid per DFDL 1.0 §6.3;
                            // parse them into throwaway targets and flag a warning if any DFDL content appears.
                            let mut ct_has_fmt = false;
                            let mut dummy_props = PropertyStore::new();
                            // Bind throwaway targets so parsing consumes the subtree without mutating `local_props`.
                            let mut targets = super::AnnotationParseTargets {
                                store: &mut dummy_props,
                                defined_vars: &mut dummy_defs,
                                defined_formats: &mut dummy_fmts,
                                defined_escape_schemes: &mut dummy_schemes,
                                validation_errors: &mut dummy_val_errs,
                                has_format_annotation: &mut ct_has_fmt,
                                owner_name: name_opt.as_deref(),
                            };
                            self.parse_annotation_container(
                                reader,
                                local,
                                &mut targets,
                                Some("xs:complexType"),
                                ctx,
                            )?;
                            // Flag a complexType-annotation warning if any DFDL declaration, assertion, or binding appeared.
                            // Plain `<xs:documentation>` inside `<xs:annotation>` leaves all counters empty and triggers no warning.
                            if local == "appinfo"
                                // Direct `<dfdl:format>` inside `<xs:complexType>/<xs:annotation>`.
                                || ct_has_fmt
                                // Any short- or long-form DFDL format property bindings.
                                || !dummy_props.bindings().is_empty()
                                // Schema-level declarations placed illegally inside `<xs:complexType>`.
                                || !dummy_defs.is_empty()
                                || !dummy_fmts.is_empty()
                                || !dummy_schemes.is_empty()
                                // Executable DFDL statement annotations attached to `<xs:complexType>`.
                                || !dummy_props.asserts().is_empty()
                                || !dummy_props.deferred_schema_errors().is_empty()
                                || dummy_props.discriminator_count > 0
                                || !dummy_props.set_variables().is_empty()
                                || !dummy_props.new_variable_instances().is_empty()
                            {
                                // Record warning flag so compiler diagnostics surface the misplaced annotation.
                                local_props.meta_mut().complex_type_annotation_warn = true;
                            }
                        } else {
                            // Skip non-DFDL `<xs:appinfo>` subtrees (when `source` does not select DFDL).
                            if local == "appinfo"
                                && !Self::appinfo_source_is_dfdl(attributes, &mut local_props)
                            {
                                // Consume balanced subtree up to `</xs:appinfo>` without parsing its contents.
                                Self::skip_element_subtree(reader, local)?;
                                continue;
                            }
                            // Parse DFDL annotations directly into `local_props` for this `<xs:element>`.
                            let (annot_comp, comp_has_fmt): (Option<&str>, &mut bool) =
                                (Some("xs:element"), &mut elem_has_fmt);
                            // Route element-level format properties, assertions, and variable statements to `local_props`.
                            let mut targets = super::AnnotationParseTargets {
                                store: &mut local_props,
                                defined_vars: &mut dummy_defs,
                                defined_formats: &mut dummy_fmts,
                                defined_escape_schemes: &mut dummy_schemes,
                                validation_errors: &mut dummy_val_errs,
                                has_format_annotation: comp_has_fmt,
                                owner_name: name_opt.as_deref(),
                            };
                            self.parse_annotation_container(
                                reader,
                                local,
                                &mut targets,
                                annot_comp,
                                ctx,
                            )?;
                        }
                    } else if local == "assert"
                        && crate::annotation::is_dfdl_ns(
                            name.namespace.as_deref(),
                            name.prefix.as_deref(),
                        )
                    {
                        // Illegal bare `<dfdl:assert>` inside `<xs:complexType>` (`AUD-H06`):
                        // reject under `StrictDfdl10` or consume + warn under `Compat`.
                        if in_complex_type {
                            if self.missing_property_policy
                                == crate::MissingPropertyPolicy::StrictDfdl10
                            {
                                return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidAnnotationPlacement,
                                    "Schema Definition Error: <dfdl:assert> is not allowed on xs:complexType",
                                ));
                            }
                            Self::skip_element_subtree(reader, local)?;
                            local_props.meta_mut().complex_type_annotation_warn = true;
                            continue;
                        }
                        // Parse `test`, `testKind`, `message`, and `failureType` into `local_props`.
                        Self::parse_assert_like_attributes(
                            reader,
                            attributes,
                            &mut local_props,
                            false,
                        )?;
                    } else if local == "complexType" {
                        // DFDL 1.0 §5.3 forbids `mixed="true"` because mixed content has no binary/text infoset mapping.
                        if attributes.iter().any(|a| {
                            a.name.prefix.is_none()
                                && a.name.local_name == "mixed"
                                && matches!(a.value.trim(), "true" | "1")
                        }) {
                            // Reject mixed complex content immediately per DFDL 1.0 §5.3.
                            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                                "Schema Definition Error: mixed=\"true\" is not supported on xs:complexType in DFDL",
                            ));
                        }
                        // Validate any stray DFDL attributes placed on `<xs:complexType>` before entering its body.
                        let mut ct_dummy = PropertyStore::new();
                        extract_dfdl_attributes_for_element(
                            attributes,
                            &mut ct_dummy,
                            Some("xs:complexType"),
                        )?;
                        // Enter `<xs:complexType>` scope so subsequent `<xs:sequence>`/`<xs:choice>`/`<xs:group>` attach cleanly.
                        in_complex_type = true;
                    } else if local == "simpleType" && !in_complex_type {
                        // Inline `<xs:simpleType>`: extract attributes on the tag itself, snapshot namespaces,
                        // and delegate body parsing (`<xs:restriction>` / `<xs:union>` / facets) to `parse_simple_type_body`.
                        extract_dfdl_attributes_for_element(
                            attributes,
                            &mut local_props,
                            Some("xs:simpleType"),
                        )?;
                        // Capture namespace bindings declared directly on `<xs:simpleType>` for facet/QName lookup.
                        local_props.update_namespaces(
                            &reader
                                .try_current_element_namespace_bindings()
                                .map_err(crate::xml_error_to_dfdl)?,
                        )?;
                        let mut dummy_val_errs = Vec::new();
                        // Parse `<xs:restriction>` / `<xs:union>` / constraining facets into `local_props`.
                        let res = self.parse_simple_type_body(
                            reader,
                            SimpleTypeBodyArgs {
                                // Thread enclosing schema prefixes and default namespace flags.
                                ctx,
                                // Accumulate facets and DFDL properties directly on the element's `PropertyStore`.
                                props: &mut local_props,
                                // Inline element types cannot reference named simple types during union resolution here.
                                named_simple_types: None,
                                // Collect non-fatal diagnostics separately before extending `elem_val_errs`.
                                validation_errors: &mut dummy_val_errs,
                                owner_name: name_opt.as_deref(),
                                st_has_fmt: &mut st_has_fmt,
                                rest_has_fmt: &mut rest_has_fmt,
                                seen_rep_items: &mut seen_rep_items,
                            },
                        )?;
                        // Record resolved inline simpleType only if restriction/union actually defined one.
                        if res.has_type_def {
                            inline_type = Some(res.xsd_type);
                        }
                        // Preserve the first inline `<xs:restriction base="...">` name for error/raw-type tracking.
                        if inline_base_type_name.is_none() {
                            inline_base_type_name = res.base_type_name;
                        }
                        // Propagate non-fatal simpleType body diagnostics to the owning element.
                        if !dummy_val_errs.is_empty() {
                            elem_val_errs.extend(dummy_val_errs);
                        }
                    } else if super::is_xsd_element_name(name, xsd_prefixes)
                        && matches!(
                            local,
                            // Attribute declarations/wildcards: DFDL models only elements, not XML attributes.
                            "attribute"
                                | "attributeGroup"
                                | "anyAttribute"
                                // Unordered/wildcard particles: `xs:all` and `xs:any` are excluded by DFDL 1.0 §5.
                                | "all"
                                | "any"
                                // Unsupported simple/complex derivation constructs (`xs:list` vs `dfdl:length`,
                                // `xs:complexContent`/`xs:simpleContent`/`xs:extension`, `xs:whiteSpace`).
                                | "list"
                                | "complexContent"
                                | "simpleContent"
                                | "extension"
                                | "whiteSpace"
                                // Schema modularization & identity constraints disallowed in DFDL 1.0 §5.
                                | "notation"
                                | "redefine"
                                | "unique"
                                | "key"
                                | "keyref"
                                | "selector"
                                | "field"
                        )
                    {
                        // Reject XML Schema constructs excluded from the DFDL 1.0 schema subset (§5).
                        // Includes attribute/wildcard/identity/content-model extensions that have no DFDL mapping.
                        return Err(DFDLError::sde(dfdl_core::SdeKind::MalformedSchemaXml,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                local
                            ),
                        ));
                    } else if is_top_level
                        && !in_complex_type
                        && name
                            .prefix
                            .as_deref()
                            .is_some_and(|p| xsd_prefixes.iter().any(|xp| xp == p))
                        && local != "union"
                    {
                        // Record invalid XSD child element on a top-level `<xs:element>` and skip its subtree.
                        // Reconstruct the prefixed tag name for accurate schema-validation error reporting.
                        let qtag = if let Some(ref p) = name.prefix {
                            alloc::format!("{}:{}", p, local)
                        } else {
                            alloc::string::ToString::to_string(local)
                        };
                        elem_val_errs.push(alloc::format!(
                            "Schema Definition Error: Invalid element '{}' inside 'xs:element'",
                            qtag
                        ));
                        // Balanced-depth skip over the unrecognized child element's nested tags.
                        // Start at depth 1 (for the unrecognized start tag already consumed above).
                        let mut sub_depth: usize = 1;
                        while sub_depth > 0 {
                            match crate::compiler::next_schema_event(reader)? {
                                // Nested start tag increments remaining depth to consume.
                                Some(XmlEvent::StartElement { .. }) => {
                                    sub_depth = sub_depth.saturating_add(1);
                                }
                                // Matching end tag decrements remaining depth.
                                Some(XmlEvent::EndElement { .. }) => {
                                    sub_depth = sub_depth.saturating_sub(1);
                                }
                                // Unexpected EOF terminates skipping cleanly without panicking.
                                None => break,
                                // Ignore text, comments, and whitespace inside the skipped subtree.
                                _ => {}
                            }
                        }
                    } else {
                        // Unconsumed start element belongs to the outer parser; push back and finish.
                        reader.push_back(event);
                        break;
                    }
                }
                XmlEvent::EndElement { ref name, .. } => {
                    let local = name.local_name.as_str();
                    if local == "complexType" {
                        // Closing an inline `<xs:complexType>` with no sequence/choice/group yields `EmptyComplex`.
                        if in_complex_type {
                            in_complex_type = false;
                            // A complexType lacking any child model group represents an empty complex element.
                            if !complex_type_has_model_group {
                                inline_type = Some(XsdType::EmptyComplex);
                            }
                        }
                    } else if local == "element" && super::is_xsd_element_name(name, xsd_prefixes) {
                        // Reached the matching `</xs:element>` closing tag.
                        break;
                    } else if local == "annotation"
                        || local == "appinfo"
                        || local == "format"
                        || local == "assert"
                        || local == "discriminator"
                    {
                        // Child end tags, skip
                    } else {
                        // End tag for an enclosing element; restore it to the reader stream before returning.
                        reader.push_back(event);
                        break;
                    }
                }
                // Ignore character data, processing instructions, and comments inside `<xs:element>`.
                _ => {}
            }
        }

        // XSD §3.3.3: an element using `ref` cannot also define an anonymous inline type.
        if ref_opt.is_some() && inline_type.is_some() {
            // Fail immediately since an element reference must inherit the target global element's type.
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: xs:element with 'ref' cannot contain an inline type definition",
            ));
        }
        // XSD §3.3.3 also forbids combining `type="..."` with an inline type definition.
        if type_opt.is_some() && inline_type.is_some() {
            // Defer until after simpleType facet validation in pre-resolution so XSD facet
            // diagnostics surface first when schemas combine type= with inline simpleType.
            local_props.meta_mut().type_and_inline_conflict = true;
        }

        // Choose final `XsdType`: inline type takes precedence over `@type`, defaulting to `xs:string`
        // (or deferred type resolution for element refs during lowering).
        let elem_type = if let Some(ref it) = inline_type {
            // Preserve raw XSD base name for downstream facet/infoset semantics (`integer`, `anyURI`, etc.).
            if let Some(ref base_n) = inline_base_type_name {
                // Strip any XSD prefix (`xs:integer` -> `integer`) before inspecting built-in subtype names.
                let local_base = base_n.split_once(':').map_or(base_n.as_str(), |(_, l)| l);
                // Record exact numeric base (`decimal` vs `integer` vs `nonNegativeInteger`) for facet validation.
                if matches!(local_base, "decimal" | "integer" | "nonNegativeInteger") {
                    local_props.meta_mut().xsd_raw_type = Some(String::from(local_base));
                } else if local_base == "anyURI" {
                    // Flag `anyURI` so infoset coercion/validation preserves URI semantics over plain `xs:string`.
                    local_props.meta_mut().xsd_any_uri = true;
                }
            }
            it.clone()
        } else if let Some(ref type_name) = type_opt {
            // Resolve `@type` against the pre-captured `type_is_xsd` XMLSchema namespace check.
            let parsed = self.parse_xsd_type_name_resolved(type_name, type_is_xsd);
            // When `@type` resolves to XML Schema, capture raw subtype metadata (`integer`, `anyURI`).
            if type_is_xsd {
                // Strip prefix on `@type` after trimming whitespace to inspect raw XSD subtype names.
                let local_t = type_name
                    .trim()
                    .split_once(':')
                    .map_or(type_name.trim(), |(_, l)| l);
                if matches!(local_t, "decimal" | "integer" | "nonNegativeInteger") {
                    // Preserve `decimal` / `integer` / `nonNegativeInteger` distinction for facet rules.
                    local_props.meta_mut().xsd_raw_type = Some(String::from(local_t));
                } else if local_t == "anyURI" {
                    // Preserve `xs:anyURI` marker even though `DfdlSimpleType::String` stores its value.
                    local_props.meta_mut().xsd_any_uri = true;
                }
            }
            // Reject malformed QNames with multiple colons, or unknown built-in `xs:*` types.
            if type_name.matches(':').count() > 1 {
                // QName syntax permits at most one colon (`prefix:local`).
                let msg = alloc::format!(
                    "Schema Definition Error: Error loading schema: '{}' is not a valid value for 'QName' (Unknown type '{}' on element '{}')",
                    type_name, type_name, name_str
                );
                local_props.add_deferred_schema_error(&msg)?;
            } else if type_is_xsd && matches!(parsed, XsdType::Complex(_)) {
                // `type_is_xsd` matched XMLSchema, yet `parse_xsd_type_name_resolved` did not recognize a built-in type.
                let msg = alloc::format!(
                    "Schema Definition Error: Error resolving component '{}' (No type definition found for '{}' on element '{}')",
                    type_name, type_name, name_str
                );
                // Defer to component lowering so unused top-level elements in multi-root
                // schemas do not abort compilation of unrelated valid roots.
                local_props.add_deferred_schema_error(&msg)?;
            }
            parsed
        } else {
            // Unannotated element without `type` or inline type defaults to `xs:string` per XSD §3.3.2.
            XsdType::Simple(DfdlSimpleType::String)
        };

        // Effective type QName string used for downstream resolution and diagnostics.
        let effective_type_name = type_opt.clone().or_else(|| inline_base_type_name.clone());

        // Validate DFDLX `dfdlx:repType` constraints and mutual exclusion with `dfdl:outputValueCalc`.
        // Complex elements have no simple value-space representation, so these checks apply only to simple elements.
        if !in_complex_type {
            let elem_rep_type = local_props.get_property("repType").map(String::from);
            if let Some(ref rep_type_name) = elem_rep_type {
                // When `repType` is paired with an inline `<xs:restriction>`, require at least one enumeration
                // or explicit `dfdlx:repValues`/`dfdlx:repValueRanges` mapping.
                if inline_base_type_name.is_some() && seen_rep_items.is_empty() {
                    // Check whether `<xs:enumeration>` facets exist even without explicit `repValues`.
                    let has_enums = local_props
                        .bindings()
                        .iter()
                        .any(|b| b.key == "enumeration");
                    if !has_enums {
                        // A `repType` enumeration mapping without any `<xs:enumeration>` has no mapping entries.
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidFacetRestriction,
                            "Schema Definition Error: A type with dfdlx:repType must define at least one enumeration.",
                        ));
                    }
                    // Mark that enumeration values must be resolved against `repType` during lowering.
                    local_props.meta_mut().needs_rep_values = Some(String::from(rep_type_name));
                }
                // `dfdlx:repType` on an element with `@type` but no inline restriction is invalid.
                if type_opt.is_some() && inline_base_type_name.is_none() {
                    // DFDLX requires an `<xs:restriction>` defining the enumeration mapping when `repType` is set.
                    let msg = alloc::format!(
                        "Schema Definition Error: A simpleType with dfdlx:repType '{}' must have an xs:restriction base. A restriction is required.",
                        rep_type_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidFacetRestriction,
                        &msg,
                    ));
                }
            }
            // Calculated output elements cannot simultaneously derive physical values via `dfdlx:repType`.
            let has_ovc = local_props.get_property("outputValueCalc").is_some();
            let has_reptype = elem_rep_type.is_some();
            // Reject simultaneous `outputValueCalc` and `repType` since both dictate output value derivation.
            if has_ovc && has_reptype {
                // Computed elements have no independent representation-to-logical lookup table.
                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
                    "Schema Definition Error: dfdl:outputValueCalc and dfdlx:repType cannot be defined on the same element",
                ));
            }
        }

        // Attach any non-fatal top-level validation messages onto property metadata for lowering.
        // Skip writing when empty to leave `PropertyStoreMeta::validation_errors` untouched.
        if !elem_val_errs.is_empty() {
            local_props.meta_mut().validation_errors = elem_val_errs;
        }
        // Assemble the finalized `XsdElement` AST node.
        Ok(XsdElement {
            // Qualified or unqualified element QName.
            name: qname,
            // Resolved AST type (built-in simple, named complex/simple ref, or inline model group).
            elem_type,
            // Raw `@type` or restriction `@base` QName string for diagnostics and named lookup.
            type_name: effective_type_name,
            // Minimum occurrence count (1 by default).
            min_occurs,
            // Maximum occurrence count (`None` for `"unbounded"`).
            max_occurs,
            // Whether `nillable="true"` was specified.
            is_nillable: nillable,
            // Optional XSD default value.
            default_value: default_val,
            // Optional XSD fixed value.
            fixed_value: fixed_val,
            // Accumulated DFDL properties, facets, namespaces, and deferred diagnostics.
            properties: local_props,
        })
    }
}
