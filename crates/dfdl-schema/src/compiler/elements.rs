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

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_hir::properties::PropertyStore;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_xml::{Attribute, XmlEvent, XmlReader};

use crate::annotation::{
    extract_dfdl_attributes, extract_dfdl_attributes_collecting,
    extract_dfdl_attributes_for_element, is_dfdl_ns, is_dfdlx_ns,
};
use crate::xsd_ast::{XsdElement, XsdSequence, XsdType};
use super::*;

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

/// Resolves a named `<xs:simpleType>` reference through a chain of already-parsed
/// global simple type definitions in `named_simple_types`.
///
/// Used primarily when parsing `<xs:union>` member types whose `base` or
/// `memberTypes` entry points to another named simple type defined earlier in
/// the same schema document rather than an XSD built-in primitive.
///
/// # Arguments
///
/// - `named_simple_types`: Slice of previously parsed top-level `XsdNamedSimpleType` entries.
/// - `reader`: Active `XmlReader` used to resolve namespace prefixes on the initial `q`.
/// - `q`: Initial unresolved `QName` (typically `XsdType::Complex(q)` from `parse_xsd_type_name_in_scope`).
///
/// # Returns
///
/// `Some(XsdType::Simple(_))` when the derivation chain reaches a built-in
/// primitive within at most 32 hops; `None` if a referenced name is missing,
/// is not a simple type, or exceeds the 32-hop cycle guard.
///
/// # Scope & Cycle Guard
///
/// The initial lookup resolves `q` using the active `XmlReader` namespace stack,
/// whereas each subsequent hop along a named restriction chain resolves `nq`'s
/// prefix against `nst.local_props.in_scope_namespaces()` (using `rfind` so
/// innermost `xmlns:*` bindings win). Capping traversal at 32 hops prevents
/// non-terminating loops if a schema contains circular simple-type restrictions.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type derivation)
fn resolve_named_simple_base_in_slice(
    named_simple_types: &[crate::xsd_ast::XsdNamedSimpleType],
    reader: &XmlReader,
    q: &QName,
) -> Option<XsdType> {
    // Resolve the starting QName's namespace URI from the explicit URI, prefix binding, or default ns.
    let mut cur_ns = q.namespace.as_ref().map(|ns| String::from(ns.as_str()));
    if cur_ns.is_none() {
        // Explicit prefix resolves via the active reader scope; unprefixed names consult default ns.
        cur_ns = q
            .prefix
            .as_deref()
            .and_then(|pfx| reader.resolve_prefix(pfx))
            .or_else(|| if q.prefix.is_none() { reader.resolve_default_ns() } else { None })
            .map(String::from);
    }
    let mut cur_loc = q.local_name.clone();
    // Bounded traversal (max 32 hops) prevents infinite loops on cyclic type derivations.
    for _ in 0..32 {
        // Prefer an exact (local_name, namespace) match; fall back to local_name only for unqualified lookups.
        let nst = named_simple_types
            .iter()
            .find(|st| st.name.local_name == cur_loc && st.name.namespace.as_deref() == cur_ns.as_deref())
            .or_else(|| {
                // Only fall back to local-name-only matching when no namespace URI was resolved.
                if cur_ns.is_none() {
                    named_simple_types.iter().find(|st| st.name.local_name == cur_loc)
                } else {
                    None
                }
            })?;
        match &nst.xsd_type {
            // Reached a built-in DFDL simple type; return it immediately.
            XsdType::Simple(p) => return Some(XsdType::Simple(*p)),
            // Chained restriction to another named type: resolve its prefix using the definition's own namespace bindings.
            XsdType::Complex(nq) => {
                // Look up the prefix in the intermediate type's captured namespace map rather than the caller's reader.
                cur_ns = nq.prefix.as_deref().and_then(|pfx| {
                    nst.local_props
                        .in_scope_namespaces()
                        .iter()
                        // `rfind` picks the innermost namespace binding in scope for that prefix.
                        .rfind(|(p, _)| p == pfx)
                        .map(|(_, u)| u.clone())
                });
                // Advance to the next base type's local name for the subsequent iteration.
                cur_loc = nq.local_name.clone();
            }
            // Inline complex/sequence/choice/empty types cannot serve as simple type bases.
            _ => return None,
        }
    }
    // Exceeded 32 derivation hops; treat as unresolved.
    None
}

/// Validates XSD Part 2 constraining facets stored in `props` against the resolved
/// primitive simple type `st`.
///
/// Checks both lexical validity (e.g., `totalDigits > 0`, `fractionDigits >= 0`,
/// non-negative integer length facets, non-`NaN` range bounds) and structural
/// applicability/consistency rules defined by XML Schema 1.0 Part 2 §4.3:
///
/// ```text
/// Phase │ Facets Checked                         │ Governing Rule
/// ──────┼────────────────────────────────────────┼─────────────────────────────────────────
///   0   │ pattern, totalDigits, fractionDigits   │ Lexical & policy gate before type rules
///   1   │ xsdLength, minLength, maxLength        │ Only xs:string and xs:hexBinary
///   2   │ fractionDigits                         │ Only xs:decimal and integers (= 0)
///  2b   │ min/max Inclusive & Exclusive          │ Forbidden on string, boolean, hexBinary
///   3   │ totalDigits                            │ Only xs:decimal and integer subtypes
///   4   │ totalDigits vs fractionDigits          │ totalDigits > 0 && fractionDigits <= totalDigits
///   5   │ minLength, maxLength, xsdLength        │ >= 0, minLength <= maxLength, length XOR min/max
///   6   │ min/max Inclusive & Exclusive          │ "NaN" rejected for all ordered types
///   7   │ min/max Inclusive & Exclusive          │ Integer bounds fit exact target bit width
///   8   │ min/max Inclusive & Exclusive          │ No same-side conflict; lower <= upper
/// ```
///
/// # Why `xsd_raw_type` Matters
///
/// Some XSD schemas use `xs:integer` or `xs:nonNegativeInteger` in ways that
/// retain `DfdlSimpleType::Decimal` or map to unbounded integer variants. Checking
/// `props.meta().xsd_raw_type` preserves the integer-kind distinction so
/// `fractionDigits != 0` and integer literal bounds are still enforced strictly.
///
/// # Edge Cases & Precision
///
/// - **Fractional bounds on integer types**: Literals containing `'.'` (for example
///   `minExclusive="0.5"` on `xs:int`) are permitted in phase 7 as long as they parse
///   as finite `f64` values, matching XSD Part 2 value-space comparisons.
/// - **128-bit integer comparisons**: Phase 8 parses integer range bounds as `i128`
///   to avoid IEEE 754 `f64` rounding near `i64::MAX`/`u64::MAX`, falling back to `f64`
///   for `decimal`, `float`, and `double`.
/// - **Non-normalized length key**: Both `"xsdLength"` (produced by `<xs:length>`) and
///   any legacy `"length"` entry are guarded against negative values.
///
/// # Arguments
///
/// - `st`: Resolved DFDL primitive simple type for the element or simple type definition.
/// - `props`: `PropertyStore` holding accumulated XSD facet properties and `xsd_raw_type` metadata.
/// - `elem_name`: Element or type name formatted into `SchemaDefinition` error messages.
/// - `invalid_restriction_policy`: Controls whether `pattern` on non-string types fails compilation.
///
/// # Returns
///
/// `Ok(())` when all present facets are valid and consistent; `Err(DFDLError)` with
/// `DFDLErrorKind::SchemaDefinition` on the first violated rule.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.3 constraining facets)
pub(crate) fn validate_simple_type_facets(
    st: DfdlSimpleType,
    props: &PropertyStore,
    elem_name: &str,
    invalid_restriction_policy: InvalidRestrictionPolicy,
) -> DFDLResult<()> {
    // Reject `xs:pattern` on non-string types when strict restriction validation is enabled.
    // Under `InvalidRestrictionPolicy::Validate`, pattern facets on non-string types are deferred to runtime.
    if st != DfdlSimpleType::String
        && props.get_property("pattern").is_some()
        && invalid_restriction_policy == InvalidRestrictionPolicy::Error
    {
        let msg = alloc::format!(
            "Schema Definition Error: Pattern restriction is only allowed on types derived from string on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    // Canonical XSD local type name used in error diagnostics.
    let xsd_type_lower = match st {
        // String and character-data primitives.
        DfdlSimpleType::String => "string",
        // Signed two's-complement fixed-width integer types (32, 64, 16, 8 bits).
        DfdlSimpleType::Int => "int",
        DfdlSimpleType::Long => "long",
        DfdlSimpleType::Short => "short",
        DfdlSimpleType::Byte => "byte",
        // Unsigned fixed-width integer types (32, 64, 16, 8 bits).
        DfdlSimpleType::UnsignedInt => "unsignedInt",
        DfdlSimpleType::UnsignedLong => "unsignedLong",
        DfdlSimpleType::UnsignedShort => "unsignedShort",
        DfdlSimpleType::UnsignedByte => "unsignedByte",
        // Arbitrary-precision decimal and derived unbounded integer types.
        DfdlSimpleType::Decimal => "decimal",
        DfdlSimpleType::Integer => "integer",
        DfdlSimpleType::NonNegativeInteger => "nonNegativeInteger",
        // IEEE 754 binary floating-point types (32-bit and 64-bit).
        DfdlSimpleType::Float => "float",
        DfdlSimpleType::Double => "double",
        // Logical boolean, raw octet sequence, and ISO 8601 temporal types.
        DfdlSimpleType::Boolean => "boolean",
        DfdlSimpleType::HexBinary => "hexBinary",
        DfdlSimpleType::Date => "date",
        DfdlSimpleType::Time => "time",
        DfdlSimpleType::DateTime => "dateTime",
    };

    // Validate lexical totalDigits/fractionDigits values before type-applicability checks.
    // Running lexical validation first ensures `totalDigits="0"` or `fractionDigits="-1"` produces
    // the expected XML Schema datatype facet error regardless of the underlying base type.
    // XSD Part 2 §4.3.11: totalDigits has value space positiveInteger (>= 1).
    if let Some(td_str) = props.get_property("totalDigits") {
        match td_str.trim().parse::<i64>() {
            // Strictly positive integer (> 0) passes lexical validation.
            Ok(v) if v > 0 => {}
            // Zero or negative integer fails positiveInteger minInclusive '1'.
            Ok(_) => {
                // Report non-positive `totalDigits` value against `positiveInteger` minInclusive `'1'`.
                let msg = alloc::format!(
                    "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '1' for type 'positiveInteger' (totalDigits facet must be a positive integer greater than 0) on element '{}'",
                    td_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            // Non-numeric literal cannot be parsed as positiveInteger.
            Err(_) => {
                // Report syntactically invalid `totalDigits` literal (e.g. `"abc"` or `"1.5"`).
                let msg = alloc::format!(
                    "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '1' for type 'positiveInteger' (totalDigits facet value '{}' is not a valid positive integer) on element '{}'",
                    td_str, td_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    // XSD Part 2 §4.3.12: fractionDigits has value space nonNegativeInteger (>= 0).
    if let Some(fd_str) = props.get_property("fractionDigits") {
        match fd_str.trim().parse::<i64>() {
            // Zero or positive integer passes nonNegativeInteger lexical validation.
            Ok(v) if v >= 0 => {}
            // Negative integer fails nonNegativeInteger minInclusive '0'.
            Ok(_) => {
                // Report negative `fractionDigits` against `nonNegativeInteger` minInclusive `'0'`.
                let msg = alloc::format!(
                    "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '0' for type 'nonNegativeInteger' (fractionDigits) on element '{}'",
                    fd_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            // Non-numeric literal cannot be parsed as integer.
            Err(_) => {
                // Report non-integer `fractionDigits` literal (e.g. `"1.2"` or `"none"`).
                let msg = alloc::format!(
                    "Schema Definition Error: '{}' is not a valid value for 'integer' (fractionDigits) on element '{}'",
                    fd_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 1. Facet applicability:
    // minLength, maxLength, length are ONLY applicable to xs:string and xs:hexBinary.
    // XSD Part 2 §4.3.1–§4.3.3. (Note: 'length' is stored under 'xsdLength').
    if !matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary) {
        // Exact length facet (`xsdLength`) applies only to character-string or hex-octet types.
        if props.get_property("xsdLength").is_some() {
            // Format Schema Definition Error naming the incompatible base type and element.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'length' is not valid for type '{:?}' on element '{}'",
                st, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        // Lower character/octet bound (`minLength`) is invalid on numeric, boolean, and temporal types.
        if props.get_property("minLength").is_some() {
            // Include `xsd_type_lower` to mirror standard XSD facet diagnostic wording.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'minLength' is not valid for type '{:?}' (facets minLength and maxLength are not allowed on type derived from {}) on element '{}'",
                st, xsd_type_lower, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        // Upper character/octet bound (`maxLength`) is invalid on numeric, boolean, and temporal types.
        if props.get_property("maxLength").is_some() {
            // Include `xsd_type_lower` to mirror standard XSD facet diagnostic wording.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'maxLength' is not valid for type '{:?}' (facets minLength and maxLength are not allowed on type derived from {}) on element '{}'",
                st, xsd_type_lower, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

    // 2. fractionDigits is ONLY applicable to xs:decimal and its derived integer types
    // (where fractionDigits must be 0 on integer types).
    // Preserve raw XSD name distinction when `integer`/`nonNegativeInteger` lowers to `Decimal`.
    let raw_xsd_type = props.meta().xsd_raw_type.as_deref().unwrap_or("");
    // Identify all fixed-width and arbitrary-precision integer types (including raw XSD names).
    let is_integer_kind = matches!(
        st,
        DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger
    ) || matches!(raw_xsd_type, "integer" | "nonNegativeInteger");
    if let Some(fd_str) = props.get_property("fractionDigits") {
        // Non-decimal, non-integer types (e.g., float, double, string) cannot carry fractionDigits.
        if st != DfdlSimpleType::Decimal && !is_integer_kind {
            // Reject `fractionDigits` on floating-point, string, hexBinary, boolean, and temporal types.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'fractionDigits' is not valid for type '{:?}' on element '{}'",
                st, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
        // Integer types implicitly fix fractionDigits to 0 per XSD Part 2 §3.3.13.
        if is_integer_kind && fd_str.trim().parse::<i64>() != Ok(0) {
            // Any non-zero `fractionDigits` on an integer subtype violates XSD Part 2 §3.3.13.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'fractionDigits' is not valid for type '{:?}' with value '{}' (must be '0' for integer types) on element '{}'",
                st, fd_str, elem_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }

    // 2b. Ordering facets (minInclusive/maxInclusive/minExclusive/maxExclusive) do not apply
    // to unordered types (xs:string, xs:boolean, xs:hexBinary) per W3C XSD Part 2 §4.3.
    if matches!(
        st,
        DfdlSimpleType::String | DfdlSimpleType::Boolean | DfdlSimpleType::HexBinary
    ) {
        // Scan all four ordering facet keys against unordered primitive value spaces.
        for ord_facet in &[
            "minInclusive",
            "maxInclusive",
            "minExclusive",
            "maxExclusive",
        ] {
            // Presence of any ordering bound on an unordered primitive violates XSD Part 2 §4.3.
            if props.get_property(ord_facet).is_some() {
                // Emit Schema Definition Error identifying the disallowed ordering facet.
                let msg = alloc::format!(
                    "Schema Definition Error: Facet '{}' is not applicable to type '{:?}' on element '{}'",
                    ord_facet, st, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 3. totalDigits is ONLY applicable to xs:decimal and integer derived types.
    // Floating-point (`float`, `double`), `boolean`, `string`, `hexBinary`, and temporal types
    // do not participate in decimal digit-count restrictions.
    if !matches!(
        st,
        DfdlSimpleType::Decimal
            | DfdlSimpleType::Integer
            | DfdlSimpleType::NonNegativeInteger
            | DfdlSimpleType::Int
            | DfdlSimpleType::Long
            | DfdlSimpleType::Short
            | DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::UnsignedLong
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::UnsignedByte
    ) && props.get_property("totalDigits").is_some()
    {
        // Reject `totalDigits` on non-decimal/non-integer primitives (e.g., `float`, `double`, `string`).
        let msg = alloc::format!(
            "Schema Definition Error: Facet 'totalDigits' is not valid for type '{:?}' on element '{}'",
            st, elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    // 4. totalDigits vs fractionDigits relationship.
    // Re-parse as u32 to enforce `fractionDigits <= totalDigits` (XSD Part 2 §4.3.12.4).
    if let Some(td_str) = props.get_property("totalDigits") {
        // Parse totalDigits as unsigned 32-bit integer for bounds comparison against fractionDigits.
        match td_str.parse::<u32>() {
            // Guard against `0` even if un-trimmed/re-parsed as unsigned.
            Ok(0) => {
                // XSD Part 2 §4.3.11 forbids `totalDigits="0"` because at least one digit is required.
                let msg = alloc::format!(
                    "Schema Definition Error: totalDigits facet must be a positive integer greater than 0 on element '{}'",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            // Reject unparseable or out-of-range `u32` values.
            Err(_) => {
                // Overflowing `u32` or non-digit characters cannot specify a valid digit count.
                let msg = alloc::format!(
                    "Schema Definition Error: totalDigits facet value '{}' is not a valid positive integer on element '{}'",
                    td_str, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            Ok(td) => {
                // Fractional digits cannot exceed total significant digits in decimal representation.
                if let Some(fd_str) = props.get_property("fractionDigits") {
                    // Only compare when `fractionDigits` itself parses cleanly as `u32`.
                    if let Ok(fd) = fd_str.parse::<u32>() {
                        // A decimal with `fractionDigits > totalDigits` has an empty value space.
                        if fd > td {
                            let msg = alloc::format!(
                                "Schema Definition Error: FractionDigits facet must not exceed TotalDigits ({} > {}) on element '{}'",
                                fd, td, elem_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
        }
    }

    // 5. minLength and maxLength consistency:
    // Every length facet must parse as a nonNegativeInteger (>= 0).
    for facet_key in &["minLength", "maxLength", "xsdLength"] {
        if let Some(raw_l) = props.get_property(facet_key) {
            // Parse as signed `i64` first so negative integers produce the minInclusive '0' diagnostic.
            if let Ok(signed_l) = raw_l.trim().parse::<i64>() {
                // Negative character/byte lengths are invalid for `nonNegativeInteger`.
                if signed_l < 0 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '0' for type 'nonNegativeInteger' ({}) on element '{}'",
                        raw_l, facet_key, elem_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            } else {
                // Non-integer literal in length facet.
                let msg = alloc::format!(
                    "Schema Definition Error: '{}' is not a valid value for 'integer' ({}) on element '{}'",
                    raw_l, facet_key, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }
    // Check lower/upper length ordering when both minLength and maxLength are specified.
    if let (Some(min_l_str), Some(max_l_str)) = (
        props.get_property("minLength"),
        props.get_property("maxLength"),
    ) {
        // Re-parse as `usize` after non-negativity was confirmed above.
        if let (Ok(min_l), Ok(max_l)) = (min_l_str.parse::<usize>(), max_l_str.parse::<usize>()) {
            // An empty length range (`minLength > maxLength`) is forbidden by XSD Part 2 §4.3.2.4.
            if min_l > max_l {
                let msg = alloc::format!(
                    "Schema Definition Error: MinLength facet ({}) must be less than or equal to maxLength facet ({}) on element '{}'",
                    min_l, max_l, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 5b. length and minLength/maxLength cannot both be specified in the same restriction chain (XSD §4.3.1.4).
    // XSD Part 2 §4.3.1.4 forbids combining an exact `length` constraint with open-ended length bounds.
    if props.get_property("xsdLength").is_some()
        && (props.get_property("minLength").is_some() || props.get_property("maxLength").is_some())
    {
        // Emit Xerces-compatible `length-minLength-maxLength` schema component constraint violation.
        let msg = alloc::format!(
            "Schema Definition Error: Facet restriction invalid due to length-minLength-maxLength: base or current restriction must not have a minLength facet if the current restriction has the minLength facet and the current restriction or base has the length facet on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    // 6. Range facets cannot have value "NaN".
    // NaN is unordered under IEEE 754 / XSD Part 2, so it cannot define a value-space bound.
    for facet_name in &[
        "minInclusive",
        "maxInclusive",
        "minExclusive",
        "maxExclusive",
    ] {
        if let Some(val) = props.get_property(facet_name) {
            let val_clean = val.trim();
            // Case-insensitive match rejects `"NaN"`, `"nan"`, `"NAN"`, etc.
            if val_clean.eq_ignore_ascii_case("nan") {
                // Reject `"NaN"` regardless of whether the target numeric type is float, double, or integer.
                let msg = alloc::format!(
                    "Schema Definition Error: Facet '{}' cannot be NaN on element '{}'",
                    facet_name,
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // 7. Numeric range facet bounds for integer types must be integer literals fitting their type.
    // Checking bit-width limits at compile time catches out-of-range bounds (e.g. `minInclusive="-200"`
    // on `xs:byte`) before any input data is parsed.
    for facet_name in &[
        "minInclusive",
        "maxInclusive",
        "minExclusive",
        "maxExclusive",
    ] {
        if let Some(val_str) = props.get_property(facet_name) {
            let val_clean = val_str.trim();
            // Fractional bounds (e.g. `minExclusive="0.5"`) on integer types are permitted if finite;
            // integer literals must fit within the exact signed/unsigned bit width of `st`.
            let fits = if is_integer_kind && val_clean.contains('.') {
                // Reject `"Inf"`/`"-Inf"` or malformed decimals while allowing finite fractional cutoffs.
                val_clean
                    .parse::<f64>()
                    .is_ok_and(|f| !f.is_nan() && f.is_finite())
            } else {
                // Validate exact integer range fit per target bit width and signedness.
                match st {
                    // Signed 8-bit `[-128, 127]`.
                    DfdlSimpleType::Byte => val_clean.parse::<i8>().is_ok(),
                    // Signed 16-bit `[-32768, 32767]`.
                    DfdlSimpleType::Short => val_clean.parse::<i16>().is_ok(),
                    // Signed 32-bit `[-2^31, 2^31 - 1]`.
                    DfdlSimpleType::Int => val_clean.parse::<i32>().is_ok(),
                    // Signed 64-bit `[-2^63, 2^63 - 1]`.
                    DfdlSimpleType::Long => val_clean.parse::<i64>().is_ok(),
                    // Unsigned 8-bit `[0, 255]`.
                    DfdlSimpleType::UnsignedByte => val_clean.parse::<u8>().is_ok(),
                    // Unsigned 16-bit `[0, 65535]`.
                    DfdlSimpleType::UnsignedShort => val_clean.parse::<u16>().is_ok(),
                    // Unsigned 32-bit `[0, 2^32 - 1]`.
                    DfdlSimpleType::UnsignedInt => val_clean.parse::<u32>().is_ok(),
                    // Unsigned 64-bit `[0, 2^64 - 1]`.
                    DfdlSimpleType::UnsignedLong => val_clean.parse::<u64>().is_ok(),
                    // Unbounded non-negative integer approximated by `u128`.
                    DfdlSimpleType::NonNegativeInteger => val_clean.parse::<u128>().is_ok(),
                    // Unbounded signed integer approximated by `i128`.
                    DfdlSimpleType::Integer => val_clean.parse::<i128>().is_ok(),
                    // Handle `xs:nonNegativeInteger` lowered via `Decimal` with `xsd_raw_type`.
                    DfdlSimpleType::Decimal if raw_xsd_type == "nonNegativeInteger" => {
                        val_clean.parse::<u128>().is_ok()
                    }
                    // Handle `xs:integer` lowered via `Decimal` with `xsd_raw_type`.
                    DfdlSimpleType::Decimal if raw_xsd_type == "integer" => {
                        val_clean.parse::<i128>().is_ok()
                    }
                    // Decimal, float, double, and temporal bounds are checked during value parsing.
                    _ => true,
                }
            };
            // Reject any integer bound that overflows/underflows the declared primitive's domain.
            if !fits {
                let msg = alloc::format!(
                    "Schema Definition Error: Facet '{}' value '{}' does not fit in type '{:?}' on element '{}'",
                    facet_name, val_str, st, elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    // Secondary guard for any unnormalized `"length"` property key alongside `"xsdLength"`.
    for facet_name in &["length", "minLength", "maxLength"] {
        if let Some(val_str) = props.get_property(facet_name) {
            if let Ok(v) = val_str.trim().parse::<i64>() {
                // Reject negative lengths regardless of whether the key was normalized to `xsdLength`.
                if v < 0 {
                    let msg = alloc::format!(
                        "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '0' for type 'nonNegativeInteger' on element '{}'",
                        v, elem_name
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }
    }

    // 8. Inclusivity / Exclusivity conflict checks:
    // XSD Part 2 §4.3.7–§4.3.10 forbids specifying both inclusive and exclusive bounds on the same side.
    if props.get_property("minInclusive").is_some() && props.get_property("minExclusive").is_some()
    {
        // Ambiguous lower bound: cannot be simultaneously closed (`>=`) and open (`>`).
        let msg = alloc::format!(
            "Schema Definition Error: minInclusive and minExclusive cannot both be specified on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    if props.get_property("maxInclusive").is_some() && props.get_property("maxExclusive").is_some()
    {
        // Ambiguous upper bound: cannot be simultaneously closed (`<=`) and open (`<`).
        let msg = alloc::format!(
            "Schema Definition Error: maxInclusive and maxExclusive cannot both be specified on element '{}'",
            elem_name
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }

    // Cross-compare lower and upper range bounds in exact 128-bit integer arithmetic for integer
    // types (avoiding f64 precision loss near i64/u64 boundaries), and in f64 for decimal/float.
    if is_integer_kind {
        // Pair `(bound_value, is_inclusive)` for the lower bound (`minInclusive` -> true, `minExclusive` -> false).
        let min_i = if let Some(s) = props.get_property("minInclusive") {
            // Closed lower bound `x >= min_val`.
            s.trim().parse::<i128>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("minExclusive") {
            // Open lower bound `x > min_val`.
            s.trim().parse::<i128>().ok().map(|v| (v, false))
        } else {
            // No lower range facet specified.
            None
        };
        // Pair `(bound_value, is_inclusive)` for the upper bound (`maxInclusive` -> true, `maxExclusive` -> false).
        let max_i = if let Some(s) = props.get_property("maxInclusive") {
            // Closed upper bound `x <= max_val`.
            s.trim().parse::<i128>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("maxExclusive") {
            // Open upper bound `x < max_val`.
            s.trim().parse::<i128>().ok().map(|v| (v, false))
        } else {
            // No upper range facet specified.
            None
        };
        if let (Some((min_val, min_inc)), Some((max_val, max_inc))) = (min_i, max_i) {
            // Equal bounds are only satisfiable when both bounds are inclusive (`[x, x]`).
            if min_val > max_val || (min_val == max_val && (!min_inc || !max_inc)) {
                // Report exact bound kinds (`MinInclusive` vs `MinExclusive`, `MaxInclusive` vs `MaxExclusive`).
                let msg = alloc::format!(
                    "Schema Definition Error: {}({}) must be less than or equal to {}({}) on element '{}'",
                    if min_inc { "MinInclusive" } else { "MinExclusive" },
                    min_val,
                    if max_inc { "MaxInclusive" } else { "MaxExclusive" },
                    max_val,
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    } else {
        // Floating-point / decimal bound pair `(bound_value, is_inclusive)` for lower bound.
        let min_b = if let Some(s) = props.get_property("minInclusive") {
            // Closed lower bound `x >= min_val`.
            s.trim().parse::<f64>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("minExclusive") {
            // Open lower bound `x > min_val`.
            s.trim().parse::<f64>().ok().map(|v| (v, false))
        } else {
            // No lower range facet specified.
            None
        };
        // Floating-point / decimal bound pair `(bound_value, is_inclusive)` for upper bound.
        let max_b = if let Some(s) = props.get_property("maxInclusive") {
            // Closed upper bound `x <= max_val`.
            s.trim().parse::<f64>().ok().map(|v| (v, true))
        } else if let Some(s) = props.get_property("maxExclusive") {
            // Open upper bound `x < max_val`.
            s.trim().parse::<f64>().ok().map(|v| (v, false))
        } else {
            // No upper range facet specified.
            None
        };
        if let (Some((min_val, min_inc)), Some((max_val, max_inc))) = (min_b, max_b) {
            // Reject inverted intervals or empty intervals such as `(x, x]` or `[x, x)`.
            if min_val > max_val || (min_val == max_val && (!min_inc || !max_inc)) {
                // Report exact bound kinds (`MinInclusive` vs `MinExclusive`, `MaxInclusive` vs `MaxExclusive`).
                let msg = alloc::format!(
                    "Schema Definition Error: {}({}) must be less than or equal to {}({}) on element '{}'",
                    if min_inc { "MinInclusive" } else { "MinExclusive" },
                    min_val,
                    if max_inc { "MaxInclusive" } else { "MaxExclusive" },
                    max_val,
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

    Ok(())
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
        elem_location: dfdl_core::types::SourceLocation,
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
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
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
                        DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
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
                            DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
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
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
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
        local_props.add_namespaces(&reader.in_scope_namespace_bindings());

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
                        local_props.add_deferred_schema_error(&msg);
                    }
                } else {
                    // Local particle elements fail immediately on invalid NCNames.
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        // Global `<xs:element>` declarations cannot carry particle occurrence or `form` attributes (XSD §3.3.3).
        if is_top_level && (has_min_occurs_attr || has_max_occurs_attr || form_opt.is_some()) {
            // Defer to component lowering so unused global declarations in multi-root schemas do not break unrelated roots.
            local_props.add_deferred_schema_error(
                "Schema Definition Error: Global xs:element cannot specify 'minOccurs', 'maxOccurs', or 'form'",
            );
        }

        // XSD §3.3.2: `default` and `fixed` are mutually exclusive on an element declaration.
        if default_val.is_some() && fixed_val.is_some() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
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
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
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
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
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
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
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
        let type_is_xsd = match type_opt.as_deref().and_then(|t| t.split_once(':').map(|(p, _)| p)) {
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
        while let Some(event) = reader.next_event()? {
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
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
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
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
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
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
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
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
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
                        // Ignore stray asserts inside `<xs:complexType>`; otherwise record element-level `<dfdl:assert>`.
                        if in_complex_type {
                            continue;
                        }
                        // Parse `test`, `testKind`, `message`, and `failureType` into `local_props`.
                        Self::parse_assert_like_attributes(reader, attributes, &mut local_props, false)?;
                    } else if local == "complexType" {
                        // DFDL 1.0 §5.3 forbids `mixed="true"` because mixed content has no binary/text infoset mapping.
                        if attributes.iter().any(|a| {
                            a.name.prefix.is_none()
                                && a.name.local_name == "mixed"
                                && matches!(a.value.trim(), "true" | "1")
                        }) {
                            // Reject mixed complex content immediately per DFDL 1.0 §5.3.
                            return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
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
                        local_props.update_namespaces(&reader.current_element_namespace_bindings());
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
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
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
                            match reader.next_event()? {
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
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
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
                let local_t = type_name.trim().split_once(':').map_or(type_name.trim(), |(_, l)| l);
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
                local_props.add_deferred_schema_error(&msg);
            } else if type_is_xsd && matches!(parsed, XsdType::Complex(_)) {
                // `type_is_xsd` matched XMLSchema, yet `parse_xsd_type_name_resolved` did not recognize a built-in type.
                let msg = alloc::format!(
                    "Schema Definition Error: Error resolving component '{}' (No type definition found for '{}' on element '{}')",
                    type_name, type_name, name_str
                );
                // Defer to component lowering so unused top-level elements in multi-root
                // schemas do not abort compilation of unrelated valid roots.
                local_props.add_deferred_schema_error(&msg);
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
                    let has_enums = local_props.bindings().iter().any(|b| b.key == "enumeration");
                    if !has_enums {
                        // A `repType` enumeration mapping without any `<xs:enumeration>` has no mapping entries.
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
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
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
            // Calculated output elements cannot simultaneously derive physical values via `dfdlx:repType`.
            let has_ovc = local_props.get_property("outputValueCalc").is_some();
            let has_reptype = elem_rep_type.is_some();
            // Reject simultaneous `outputValueCalc` and `repType` since both dictate output value derivation.
            if has_ovc && has_reptype {
                // Computed elements have no independent representation-to-logical lookup table.
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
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

    /// Parses the inner body of an `<xs:simpleType>` (inline or top-level) up to its closing `</xs:simpleType>`.
    ///
    /// Tracks XML element nesting depth starting at `1` (inside `<xs:simpleType>`) so
    /// direct child declarations (`depth == 2`: `<xs:restriction>`, `<xs:union>`,
    /// `<xs:annotation>`) and nested union member types (`depth == 3`: `<xs:simpleType>`
    /// inside `<xs:union>`) are routed to the appropriate `PropertyStore` without bleeding
    /// member facets onto the outer type.
    ///
    /// # Depth & Routing Model
    ///
    /// ```text
    /// depth = 1: <xs:simpleType>
    ///   ├─► depth = 2: <xs:restriction base="...">  (in_direct_restriction = true)
    ///   │     └─► depth = 3: facets -> outer `props` (with dfdlx:repValues validation)
    ///   ├─► depth = 2: <xs:union memberTypes="..."> (in_union = true)
    ///   │     └─► depth = 3: <xs:simpleType>        (allocates `union_member_store`)
    ///   │           └─► depth = 4: <xs:restriction> + facets -> `union_member_store`
    ///   └─► depth = 2/3: <xs:annotation>/<xs:appinfo>/<dfdl:format> -> `parse_annotation_container`
    /// ```
    ///
    /// # Union Resolution Semantics
    ///
    /// For `<xs:union memberTypes="...">` and inline `<xs:simpleType>` union
    /// members:
    /// - When `named_simple_types` is `Some(...)` (top-level global simple types),
    ///   named member references are resolved immediately via
    ///   `resolve_named_simple_base_in_slice`, or recorded in
    ///   `PropertyStoreMeta::union_member_base` if forward-declared.
    /// - Inline `<xs:simpleType>` union members accumulate their own facets and
    ///   enumerations in a temporary `union_member_store` committed via
    ///   `PropertyStore::add_union_member` on `</xs:simpleType>`.
    ///
    /// # Arguments
    ///
    /// - `reader`: Streaming `XmlReader` positioned immediately after `<xs:simpleType ...>`.
    /// - `args`: Mutable `SimpleTypeBodyArgs` holding the target `PropertyStore`, optional
    ///   global simple-type slice, annotation validation outputs, and `seen_rep_items` tracker.
    ///
    /// # Returns
    ///
    /// Returns a `SimpleTypeBodyResult` summarizing the resolved `XsdType`, raw
    /// `base` attribute string (if any), and whether a type definition was found.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` on unsupported XSD constructs
    /// (`list`, `whiteSpace`, `complexContent`, etc.), whitespace-padded or unknown
    /// built-in `<xs:restriction base="...">` QNames, or invalid `dfdlx:repValues` /
    /// `dfdlx:repValueRanges` attributes on `<xs:enumeration>`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple types)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§4.1.2.3 unions and §4.3 facets)
    pub(crate) fn parse_simple_type_body(
        &self,
        reader: &mut XmlReader,
        args: SimpleTypeBodyArgs<'_>,
    ) -> DFDLResult<SimpleTypeBodyResult> {
        // Unpack `SimpleTypeBodyArgs` fields into local bindings for clarity inside the event loop.
        let SimpleTypeBodyArgs {
            ctx,
            props,
            named_simple_types,
            validation_errors,
            owner_name,
            st_has_fmt,
            rest_has_fmt,
            seen_rep_items,
        } = args;
        let super::ParseNodeContext { xsd_prefixes, .. } = ctx;
        // Default fallback type until a `<xs:restriction>` or `<xs:union>` resolves it.
        let mut xsd_type = XsdType::Simple(DfdlSimpleType::String);
        // Captures the raw `@base` QName string from `<xs:restriction>`.
        let mut base_type_name: Option<String> = None;
        // Set to `true` once `<xs:restriction base="...">` or `<xs:union>` determines a concrete type.
        let mut has_type_def = false;

        // `depth == 1` represents being directly inside `<xs:simpleType>`.
        let mut depth: usize = 1;
        // True while inside `<xs:simpleType>/<xs:restriction>` (as opposed to a union member restriction).
        let mut in_direct_restriction = false;
        // True while inside `<xs:simpleType>/<xs:union>`.
        let mut in_union = false;
        // Isolated store used while parsing an inline `<xs:simpleType>` inside `<xs:union>`.
        let mut union_member_store: Option<PropertyStore> = None;

        // Stream child XML events until `depth` drops back to 0 on the matching `</xs:simpleType>`.
        while let Some(sub_ev) = reader.next_event()? {
            match sub_ev {
                XmlEvent::StartElement {
                    name: ref child_name,
                    ref attributes,
                    ..
                } => {
                    // Increment nesting depth for every opened child element.
                    depth = depth.saturating_add(1);
                    let child_local = child_name.local_name.as_str();
                    // Extract short-form DFDL attributes and namespace bindings from direct children
                    // (`<xs:restriction>`, `<xs:union>`, etc.) other than annotation containers.
                    if depth == 2 {
                        // Annotation containers (`annotation`, `appinfo`, `format`) are parsed recursively below,
                        // whereas `<xs:restriction>` and `<xs:union>` carry short-form attributes on their start tags.
                        if !matches!(child_local, "annotation" | "appinfo" | "format") {
                            // Map `<xs:restriction>` to its canonical component key for attribute scoping checks.
                            let comp_tag = if child_local == "restriction" {
                                "xs:restriction"
                            } else {
                                child_local
                            };
                            extract_dfdl_attributes_for_element(attributes, props, Some(comp_tag))?;
                        }
                        // Merge any `xmlns:*` declarations on the child tag into the simpleType's namespace map.
                        props.update_namespaces(&reader.current_element_namespace_bindings());
                    }
                    // Reject XML Schema constructs outside the DFDL 1.0 schema subset (§5).
                    if super::is_xsd_element_name(child_name, xsd_prefixes)
                        && matches!(
                            child_local,
                            // Attribute declarations and wildcards have no infoset representation in DFDL.
                            "attribute"
                                | "attributeGroup"
                                | "anyAttribute"
                                // Unordered (`all`) and wildcard (`any`) model groups are excluded from DFDL 1.0.
                                | "all"
                                | "any"
                                // Simple `xs:list` and complex/simple derivation tags are not in the DFDL subset.
                                | "list"
                                | "complexContent"
                                | "simpleContent"
                                | "extension"
                                // `xs:whiteSpace` facet, notations, redefines, and XSD identity constraints.
                                | "whiteSpace"
                                | "notation"
                                | "redefine"
                                | "unique"
                                | "key"
                                | "keyref"
                                | "selector"
                                | "field"
                        )
                    {
                        // Surface an immediate Schema Definition Error naming the unsupported `xs:` tag.
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: XML Schema construct 'xs:{}' is not supported in DFDL",
                                child_local
                            ),
                        ));
                    }
                    if depth == 2 && child_local == "union" {
                        // Entered `<xs:union>`; inspect optional whitespace-separated `@memberTypes`.
                        in_union = true;
                        if let Some(member_types) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "memberTypes")
                            .map(|a| &a.value[..])
                        {
                            // Preserve the full `memberTypes` list on metadata for union lowering.
                            props.meta_mut().union_member_types = Some(String::from(member_types));
                            // Use the first listed member type as the representative AST type for the union.
                            if let Some(first_type) = member_types.split_whitespace().next() {
                                // Resolve the first member QName in the current `<xs:union>` XML scope.
                                let (parsed_type, _) = self.parse_xsd_type_name_in_scope(
                                    reader,
                                    first_type,
                                    xsd_prefixes,
                                );
                                match parsed_type {
                                    // First member is a built-in XSD simple type.
                                    XsdType::Simple(p) => {
                                        xsd_type = XsdType::Simple(p);
                                        has_type_def = true;
                                    }
                                    // First member is a named schema type; resolve through prior global simple types.
                                    XsdType::Complex(ref q) => {
                                        // Attempt immediate lookup through prior named simple types; if
                                        // forward-referenced, record `union_member_base` for lowering.
                                        if let Some(nsts) = named_simple_types {
                                            let resolved = resolve_named_simple_base_in_slice(
                                                nsts, reader, q,
                                            );
                                            if resolved.is_none() {
                                                // Defer resolution of forward-declared union member type to lowering.
                                                props.meta_mut().union_member_base =
                                                    Some(String::from(first_type));
                                            }
                                            // Fall back to `String` temporarily when the named base is forward-declared.
                                            xsd_type =
                                                resolved.unwrap_or(XsdType::Simple(DfdlSimpleType::String));
                                            has_type_def = true;
                                        }
                                    }
                                    // Any other resolved `XsdType` variant is stored verbatim.
                                    other => {
                                        xsd_type = other;
                                        has_type_def = true;
                                    }
                                }
                            }
                        }
                    } else if in_union && depth == 3 && child_local == "simpleType" {
                        // Start collecting facets/enumerations for an inline union member into its own store.
                        // Snapshot all in-scope XML namespaces so member facets/patterns resolve prefixes properly.
                        let mut ms = PropertyStore::new();
                        ms.update_namespaces(&reader.in_scope_namespace_bindings());
                        union_member_store = Some(ms);
                    } else if depth == 2 && child_local == "restriction" {
                        // Direct `<xs:restriction>` under `<xs:simpleType>`: resolve `@base`.
                        in_direct_restriction = true;
                        if let Some(base) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "base")
                            .map(|a| &a.value[..])
                        {
                            // Leading or trailing whitespace in `@base` is invalid for an xs:QName reference.
                            if base.starts_with(char::is_whitespace)
                                || base.ends_with(char::is_whitespace)
                            {
                                // Reject whitespace-padded QNames instead of silently trimming them.
                                let msg = alloc::format!(
                                    "Schema Definition Error: Failed to resolve base property reference for xs:restriction: '{}'",
                                    base
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            // Classify `@base` as built-in XSD simple type or named schema type.
                            let (parsed_st_type, is_xsd) =
                                self.parse_xsd_type_name_in_scope(reader, base, xsd_prefixes);
                            // Preserve exact XSD subtype flags for downstream facet validation.
                            if is_xsd {
                                let local_base = base.split_once(':').map_or(base, |(_, l)| l);
                                // Track raw numeric type (`decimal`/`integer`/`nonNegativeInteger`) for facet checks.
                                if matches!(local_base, "decimal" | "integer" | "nonNegativeInteger") {
                                    props.meta_mut().xsd_raw_type = Some(String::from(local_base));
                                } else if local_base == "anyURI" {
                                    // Preserve URI type flag for runtime validation.
                                    props.meta_mut().xsd_any_uri = true;
                                }
                            }
                            // Built-in `xs:*` names that did not map to a DFDL simple type are unknown XSD bases.
                            if is_xsd && matches!(parsed_st_type, XsdType::Complex(_)) {
                                // E.g. `xs:duration` or `xs:nonExistent` is not in the DFDL simple type set.
                                let msg = alloc::format!(
                                    "Schema Definition Error: Unknown base type for xs:restriction: '{}'",
                                    base
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                            // Store resolved base type and raw QName string.
                            xsd_type = parsed_st_type;
                            base_type_name = Some(String::from(base));
                            has_type_def = true;
                        } else {
                            // Defer missing-base SDE until after facet validation in pre-resolution.
                            props.meta_mut().restriction_missing_base = true;
                        }
                    } else if in_union && child_local == "restriction" {
                        // `<xs:restriction>` inside an inline `<xs:simpleType>` member of `<xs:union>`.
                        if let Some(base) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "base")
                            .map(|a| &a.value[..])
                        {
                            // Resolve the member restriction's `@base` QName against in-scope namespaces.
                            let (parsed, _) =
                                self.parse_xsd_type_name_in_scope(reader, base, xsd_prefixes);
                            match parsed {
                                // Built-in simple base: adopt it if global lookup is enabled or no type is set yet.
                                XsdType::Simple(p) => {
                                    if named_simple_types.is_some() || !has_type_def {
                                        xsd_type = XsdType::Simple(p);
                                        has_type_def = true;
                                    }
                                }
                                XsdType::Complex(ref q) => {
                                    // Resolve named member base if global simple types are available.
                                    if let Some(nsts) = named_simple_types {
                                        let resolved =
                                            resolve_named_simple_base_in_slice(nsts, reader, q);
                                        // Only record `union_member_base` for the first unresolved member reference.
                                        if resolved.is_none()
                                            && props.meta().union_member_base.is_none()
                                        {
                                            props.meta_mut().union_member_base =
                                                Some(String::from(base));
                                        }
                                        // Temporarily fall back to `String` when forward-referenced.
                                        xsd_type =
                                            resolved.unwrap_or(XsdType::Simple(DfdlSimpleType::String));
                                        has_type_def = true;
                                    }
                                }
                                // Non-simple member types are ignored in simple union base selection.
                                _ => {}
                            }
                            // Keep the first discovered base name as representative for error messages.
                            if base_type_name.is_none() {
                                base_type_name = Some(String::from(base));
                            }
                        }
                    } else if (in_direct_restriction || union_member_store.is_some())
                        && matches!(
                            child_local,
                            // Value-space ordering bounds.
                            "minInclusive"
                                | "maxInclusive"
                                | "minExclusive"
                                | "maxExclusive"
                                // Lexical regex and discrete enumeration facets.
                                | "pattern"
                                | "enumeration"
                                // String/hexBinary character-or-byte length bounds.
                                | "minLength"
                                | "maxLength"
                                // Decimal precision and scale facets.
                                | "totalDigits"
                                | "fractionDigits"
                                // Exact string/hexBinary length (normalized to `xsdLength`).
                                | "length"
                        )
                    {
                        // Constraining facet child inside `<xs:restriction>`: extract `@value` and
                        // record it on the inline union member store (if inside a union) or `props`.
                        if let Some(val) = attributes
                            .iter()
                            .find(|a| a.name.local_name == "value")
                            .map(|a| &a.value[..])
                        {
                            // Union member facets stay isolated in `union_member_store` until `</xs:simpleType>`.
                            let is_inline_union_member = union_member_store.is_some();
                            // Select either the active union-member store or the enclosing simpleType store.
                            let target_store = union_member_store.as_mut().unwrap_or(props);
                            if child_local == "enumeration" {
                                // Append allowed enumeration lexical value to the active store.
                                target_store.add_enumeration(val)?;
                                // Validate and register `dfdlx:repValues` / `dfdlx:repValueRanges` on top-level/element enums.
                                // Inline union members do not participate in `dfdlx:repType` enum representation mapping.
                                if !is_inline_union_member {
                                    parse_and_validate_enumeration_rep_attributes(
                                        attributes,
                                        val,
                                        target_store,
                                        seen_rep_items,
                                    )?;
                                }
                            } else if child_local == "pattern" {
                                // Combine multiple `<xs:pattern>` siblings within a single restriction via regex OR (`|`).
                                // Wrapping each branch in parentheses preserves operator precedence across alternations.
                                let combined = match target_store.get_property("pattern") {
                                    Some(prev) => alloc::format!("({})|({})", prev, val),
                                    None => String::from(val),
                                };
                                // Persist combined regex pattern on the store (ignoring redundant return status).
                                let _ = target_store.set_property("pattern", &combined);
                            } else {
                                // Map XSD `length` facet to `xsdLength` so it does not collide with `dfdl:length`.
                                let prop_name = if child_local == "length" {
                                    "xsdLength"
                                } else {
                                    child_local
                                };
                                // Record scalar facet (`minInclusive`, `maxLength`, `totalDigits`, etc.) on the store.
                                let _ = target_store.set_property(prop_name, val);
                            }
                        }
                    } else if matches!(child_local, "annotation" | "appinfo" | "format") {
                        // Delegate annotation container parsing; `parse_annotation_container` consumes
                        // the matching closing tag, so decrement `depth` back afterward.
                        // Simple types cannot define global variables, formats, or escape schemes, so use dummy sinks.
                        let mut dummy_vars = Vec::new();
                        let mut dummy_fmts = Vec::new();
                        let mut dummy_schemes = Vec::new();
                        // Attribute format annotations to `xs:restriction` when directly inside one, else `xs:simpleType`.
                        let (annot_comp, comp_has_fmt): (Option<&str>, &mut bool) =
                            if in_direct_restriction {
                                (Some("xs:restriction"), rest_has_fmt)
                            } else {
                                (Some("xs:simpleType"), st_has_fmt)
                            };
                        // Bind annotation output targets to `props` so `dfdl:format` properties attach to the type.
                        let mut targets = super::AnnotationParseTargets {
                            // Target property store for the simple type / restriction.
                            store: props,
                            // Unused global declaration sinks.
                            defined_vars: &mut dummy_vars,
                            defined_formats: &mut dummy_fmts,
                            defined_escape_schemes: &mut dummy_schemes,
                            // Forward validation diagnostics to caller's error accumulator.
                            validation_errors,
                            // Track whether `<dfdl:format>` appeared at simpleType vs restriction scope.
                            has_format_annotation: comp_has_fmt,
                            owner_name,
                        };
                        self.parse_annotation_container(
                            reader,
                            child_local,
                            &mut targets,
                            annot_comp,
                            ctx,
                        )?;
                        // Balance `depth` since `parse_annotation_container` consumed this container's end tag.
                        depth = depth.saturating_sub(1);
                    }
                }
                XmlEvent::EndElement { name: ref end_n, .. } => {
                    // Decrement depth on every closing tag inside `<xs:simpleType>`.
                    depth = depth.saturating_sub(1);
                    // Depth reaching 0 means we just consumed the closing `</xs:simpleType>`.
                    if depth == 0 {
                        break;
                    }
                    if end_n.local_name == "restriction" && depth == 1 {
                        // Exited direct `<xs:restriction>` back into `<xs:simpleType>`.
                        in_direct_restriction = false;
                    } else if end_n.local_name == "simpleType" && depth == 2 && in_union {
                        // Commit the completed inline union member store to the parent union property store.
                        if let Some(ms) = union_member_store.take() {
                            props.add_union_member(ms);
                        }
                    } else if end_n.local_name == "union" && depth == 1 {
                        // Exited `<xs:union>` back into `<xs:simpleType>`.
                        in_union = false;
                    }
                }
                // Ignore text, whitespace, and comments inside `<xs:simpleType>`.
                _ => {}
            }
        }

        // Return the parsed simple-type summary to `parse_element_node` or global simple-type parser.
        Ok(SimpleTypeBodyResult {
            // Resolved simple primitive or named base type.
            xsd_type,
            // Raw `@base` QName string from `<xs:restriction>` if present.
            base_type_name,
            // True when a concrete restriction base or union member established a type definition.
            has_type_def,
        })
    }

    /// Parses an XSD type reference string with a pre-resolved XMLSchema-namespace flag.
    ///
    /// Splits `type_name` (trimmed) on `:` into an optional prefix and local name.
    /// When `is_xsd_ns` is `true`, built-in DFDL-supported XML Schema Part 2 simple
    /// types (`int`, `long`, `integer`, `nonNegativeInteger`, `short`, `byte`,
    /// `unsigned*`, `boolean`, `float`, `double`, `hexBinary`, `dateTime`, `date`,
    /// `time`, `decimal`, `string`, `anyURI`) map to `XsdType::Simple(_)`.
    /// Otherwise returns `XsdType::Complex(QName)` so downstream resolution can look
    /// up user-defined global simple or complex types (or report an unknown `xs:*` type).
    ///
    /// # Edge Cases
    ///
    /// - Surrounding whitespace in `type_name` is trimmed before splitting on `':'`.
    /// - Returns `XsdType::Complex(QName)` when `is_xsd_ns` is `false` OR when `name`
    ///   is not one of the 19 supported DFDL built-in simple types (allowing callers
    ///   to distinguish unknown `xs:*` types when `is_xsd_ns == true`).
    /// - `xs:anyURI` maps to `DfdlSimpleType::String` here; callers preserve URI
    ///   semantics separately via `PropertyStoreMeta::xsd_any_uri`.
    ///
    /// # Arguments
    ///
    /// - `type_name`: Raw QName string (e.g. `"xs:int"`, `"tns:Header"`).
    /// - `is_xsd_ns`: Pre-computed flag indicating whether the QName's namespace is
    ///   `http://www.w3.org/2001/XMLSchema`.
    ///
    /// # Returns
    ///
    /// `XsdType::Simple` for recognized DFDL built-in primitive/derived types, or
    /// `XsdType::Complex(QName)` for user-defined or unrecognized type names.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (§3 Built-in datatypes)
    pub(crate) fn parse_xsd_type_name_resolved(
        &self,
        type_name: &str,
        is_xsd_ns: bool,
    ) -> XsdType {
        // Split optional namespace prefix from local type name after trimming surrounding whitespace.
        let clean = type_name.trim();
        // Extract `(Some(prefix), local)` or `(None, local)` for QName construction.
        let (prefix_opt, name) = if let Some((p, l)) = clean.split_once(':') {
            (Some(p), l)
        } else {
            (None, clean)
        };

        // Only match built-in type names when the prefix/default namespace actually resolves to XMLSchema.
        if is_xsd_ns {
            // Map all 19 DFDL-supported XML Schema Part 2 simple types to `DfdlSimpleType`.
            match name {
                // Signed 32-bit integer (`[-2^31, 2^31 - 1]`).
                "int" => return XsdType::Simple(DfdlSimpleType::Int),
                // Signed 64-bit integer (`[-2^63, 2^63 - 1]`).
                "long" => return XsdType::Simple(DfdlSimpleType::Long),
                // Arbitrary-precision signed integer (`xs:integer`).
                "integer" => return XsdType::Simple(DfdlSimpleType::Integer),
                // Arbitrary-precision non-negative integer (`xs:nonNegativeInteger`, `>= 0`).
                "nonNegativeInteger" => return XsdType::Simple(DfdlSimpleType::NonNegativeInteger),
                // Signed 16-bit integer (`[-32768, 32767]`).
                "short" => return XsdType::Simple(DfdlSimpleType::Short),
                // Signed 8-bit integer (`[-128, 127]`).
                "byte" => return XsdType::Simple(DfdlSimpleType::Byte),
                // Unsigned 32-bit integer (`[0, 2^32 - 1]`).
                "unsignedInt" => return XsdType::Simple(DfdlSimpleType::UnsignedInt),
                // Unsigned 64-bit integer (`[0, 2^64 - 1]`).
                "unsignedLong" => return XsdType::Simple(DfdlSimpleType::UnsignedLong),
                // Unsigned 16-bit integer (`[0, 65535]`).
                "unsignedShort" => return XsdType::Simple(DfdlSimpleType::UnsignedShort),
                // Unsigned 8-bit integer (`[0, 255]`).
                "unsignedByte" => return XsdType::Simple(DfdlSimpleType::UnsignedByte),
                // Logical boolean (`true` / `false` / `1` / `0`).
                "boolean" => return XsdType::Simple(DfdlSimpleType::Boolean),
                // IEEE 754 single-precision 32-bit floating-point number.
                "float" => return XsdType::Simple(DfdlSimpleType::Float),
                // IEEE 754 double-precision 64-bit floating-point number.
                "double" => return XsdType::Simple(DfdlSimpleType::Double),
                // Raw byte sequence represented lexically as uppercase hex pairs.
                "hexBinary" => return XsdType::Simple(DfdlSimpleType::HexBinary),
                // ISO 8601 combined calendar date and time of day.
                "dateTime" => return XsdType::Simple(DfdlSimpleType::DateTime),
                // ISO 8601 calendar date without time of day.
                "date" => return XsdType::Simple(DfdlSimpleType::Date),
                // ISO 8601 time of day without calendar date.
                "time" => return XsdType::Simple(DfdlSimpleType::Time),
                // Arbitrary-precision base-10 decimal number.
                "decimal" => return XsdType::Simple(DfdlSimpleType::Decimal),
                // DFDL represents `xs:anyURI` values in the infoset as strings (with `xsd_any_uri` metadata).
                "string" | "anyURI" => {
                    return XsdType::Simple(DfdlSimpleType::String);
                }
                // Fall through to `XsdType::Complex` for unknown/unsupported `xs:*` type names.
                _ => {}
            }
        }

        // Unmatched or non-XSD QNames remain `XsdType::Complex(QName)` for later type-table resolution.
        // Namespace URI is left `None` here and resolved against in-scope bindings during lowering.
        XsdType::Complex(QName::new(
            String::from(name),
            prefix_opt.map(String::from),
            None,
        ))
    }

    /// Resolves whether `type_name` refers to an XSD built-in simpleType in the current XML scope.
    ///
    /// Consults `reader` for the active prefix binding (or default namespace when
    /// `type_name` is unprefixed), falling back to `xsd_prefixes` when the prefix
    /// is declared at schema root level.
    ///
    /// # Arguments
    ///
    /// - `reader`: Active `XmlReader` holding current in-scope namespace bindings.
    /// - `type_name`: QName string to parse and classify.
    /// - `xsd_prefixes`: Known XSD namespace prefixes from the enclosing `<xs:schema>`.
    ///
    /// # Returns
    ///
    /// Tuple `(parsed_type, is_xsd)` where `is_xsd` indicates whether `type_name`
    /// resolved to the `http://www.w3.org/2001/XMLSchema` namespace.
    ///
    /// # Resolution Order
    ///
    /// 1. If `type_name` contains `prefix:local`, check `reader.resolve_prefix(prefix)`
    ///    against the canonical XML Schema URI, falling back to `xsd_prefixes`.
    /// 2. If `type_name` is unprefixed, classify as XSD only when the current default
    ///    namespace (`xmlns="..."`) on `reader` equals `http://www.w3.org/2001/XMLSchema`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    pub(crate) fn parse_xsd_type_name_in_scope(
        &self,
        reader: &XmlReader,
        type_name: &str,
        xsd_prefixes: &[String],
    ) -> (XsdType, bool) {
        // Trim surrounding XML whitespace on attribute values before splitting `prefix:local`.
        let clean = type_name.trim();
        // Check whether an unprefixed QName inherits the XML Schema namespace from `xmlns="..."`.
        let default_ns_is_xsd =
            reader.resolve_default_ns() == Some("http://www.w3.org/2001/XMLSchema");
        // Check explicit prefix binding first, then fall back to `xsd_prefixes` or default ns.
        let is_xsd = match clean.split_once(':') {
            // Prefixed type: verify against active reader scope or document-level XSD prefixes.
            Some((p, _)) => {
                reader.resolve_prefix(p) == Some("http://www.w3.org/2001/XMLSchema")
                    || xsd_prefixes.iter().any(|xp| xp == p)
            }
            // Unprefixed type: only built-in XSD when the default namespace is XMLSchema.
            None => default_ns_is_xsd,
        };
        (self.parse_xsd_type_name_resolved(clean, is_xsd), is_xsd)
    }

    /// Parses `type_name` using precomputed `xsd_prefixes` and a `default_ns_is_xsd` flag.
    ///
    /// Lightweight variant of `parse_xsd_type_name_in_scope` for callers that do not
    /// hold an `XmlReader` at the current element scope (e.g., cached attribute values).
    ///
    /// # Arguments
    ///
    /// - `type_name`: Raw QName string to parse.
    /// - `xsd_prefixes`: Prefixes bound to the XML Schema namespace.
    /// - `default_ns_is_xsd`: Whether unprefixed names inherit the XML Schema namespace.
    ///
    /// # Returns
    ///
    /// Resolved `XsdType::Simple` or `XsdType::Complex(QName)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    pub(crate) fn parse_xsd_type_name_with_default(
        &self,
        type_name: &str,
        xsd_prefixes: &[String],
        default_ns_is_xsd: bool,
    ) -> XsdType {
        // Normalize surrounding whitespace before QName prefix inspection.
        let clean = type_name.trim();
        // Classify as XSD built-in namespace via explicit `xsd_prefixes` or default namespace flag.
        let is_xsd_ns = match clean.split_once(':') {
            // Prefixed QName: matches if the prefix is in the schema's declared `xsd_prefixes`.
            Some((p, _)) => xsd_prefixes.iter().any(|xp| xp == p),
            // Unprefixed QName: matches only when caller indicates default `xmlns` is XMLSchema.
            None => default_ns_is_xsd,
        };
        self.parse_xsd_type_name_resolved(clean, is_xsd_ns)
    }

    /// Parses `type_name` assuming the default XML namespace is not XMLSchema.
    ///
    /// Convenience wrapper around `parse_xsd_type_name_with_default` with
    /// `default_ns_is_xsd = false`.
    ///
    /// # Arguments
    ///
    /// - `type_name`: Raw QName string to parse.
    /// - `xsd_prefixes`: Prefixes bound to the XML Schema namespace.
    ///
    /// # Returns
    ///
    /// Resolved `XsdType::Simple` or `XsdType::Complex(QName)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    pub(crate) fn parse_xsd_type_name(&self, type_name: &str, xsd_prefixes: &[String]) -> XsdType {
        // Assume unprefixed types are user-defined unless default namespace is explicitly checked.
        self.parse_xsd_type_name_with_default(type_name, xsd_prefixes, false)
    }
}

/// Recorded physical representation entry for a single `<xs:enumeration>` facet.
///
/// Stored across all `<xs:enumeration>` siblings within an `<xs:restriction>` so
/// `parse_and_validate_enumeration_rep_attributes` can reject overlapping integer
/// values or intervals in `dfdlx:repValues` and `dfdlx:repValueRanges`.
///
/// # Tuple Fields
///
/// - `Single(val, raw_token)`: `val` is the parsed `i64` discrete physical value,
///   and `raw_token` is the original lexical token for diagnostic messages.
/// - `Range(low, high, raw_pair)`: `[low, high]` is the inclusive `i64` interval
///   (`low <= high`), and `raw_pair` is `"<low> <high>"` for overlap errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RepRangeOrVal {
    /// Single discrete representation integer `(value, raw_token)` from `dfdlx:repValues`.
    Single(i64, String),
    /// Closed integer interval `(low, high, raw_pair_string)` from `dfdlx:repValueRanges` with `low <= high`.
    Range(i64, i64, String),
}

/// Parses, validates, and registers `dfdlx:repValues` and `dfdlx:repValueRanges`
/// attributes on an `<xs:enumeration value="...">` facet.
///
/// Enforces Daffodil's DFDLX enumeration-to-representation mapping invariants:
/// - `dfdlx:repValueRanges` must contain an even number of whitespace-separated `i64`
///   tokens forming closed `[low, high]` pairs with `low <= high`.
/// - `dfdlx:repValues` must contain at least one whitespace-separated `i64` token.
/// - Neither singletons nor closed intervals may overlap any previously seen entry
///   in `seen_rep_items` across all `<xs:enumeration>` facets of the restriction.
/// - Registers each mapping into `st_props` via `add_enumeration_rep`, expanding
///   ranges individually when `high - low <= 100_000` (and recording the lower bound
///   token otherwise to prevent unbounded compile-time memory expansion).
///
/// # Two-Pass Validation & Registration
///
/// 1. **Pass 1 (`repValueRanges` validation)**: Parses whitespace-separated `(low, high)`
///    integer pairs, checks `low <= high`, and rejects overlaps with any prior entry
///    in `seen_rep_items`.
/// 2. **Pass 2 (`repValues` validation)**: Parses whitespace-separated `i64` tokens,
///    rejects overlaps with prior singletons or ranges, and enforces non-emptiness.
/// 3. **Registration**: Only after both validation passes succeed without error are
///    entries committed into `st_props` via `add_enumeration_rep`, avoiding partial
///    store mutation on schema definition errors.
///
/// # Error Precedence
///
/// 1. `dfdlx:repValueRanges` odd token count -> non-integer token -> `low > high` -> overlap.
/// 2. `dfdlx:repValues` non-integer token -> overlap -> empty token list.
/// 3. Property store registration (`values_attr` followed by `ranges_attr`).
///
/// # Memory Safety
///
/// Large ranges where `high.saturating_sub(low) > 100_000` (such as `0 2147483647`)
/// are validated for overlaps symbolically without expanding millions of discrete
/// entries into `PropertyStore`, preventing compile-time OOM on pathological schemas.
///
/// # Arguments
///
/// - `attributes`: Attributes on the `<xs:enumeration>` start element.
/// - `val`: Logical enumeration string from `value="..."`.
/// - `st_props`: Target `PropertyStore` receiving `add_enumeration_rep` entries.
/// - `seen_rep_items`: Mutable accumulator of `(enum_val, RepRangeOrVal)` pairs across siblings.
///
/// # Returns
///
/// `Ok(())` when attributes are absent or valid and disjoint; `Err(DFDLError)` with
/// `DFDLErrorKind::SchemaDefinition` on malformed integer tokens, odd range counts,
/// inverted ranges (`low > high`), empty `repValues`, or overlapping values/ranges.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (DFDLX schema extensions context)
pub(crate) fn parse_and_validate_enumeration_rep_attributes(
    attributes: &[Attribute],
    val: &str,
    st_props: &mut PropertyStore,
    seen_rep_items: &mut Vec<(String, RepRangeOrVal)>,
) -> DFDLResult<()> {
    // Locate `dfdlx:repValueRanges` (or unprefixed / `dfdl:`-prefixed fallback) on `<xs:enumeration>`.
    // Accepts `dfdlx:` (standard extension), `dfdl:` (legacy schemas), or unprefixed attributes on facets.
    let ranges_attr = attributes.iter().find(|a| {
        // Match DFDLX namespace, DFDL namespace, or unprefixed attribute on `<xs:enumeration>`.
        (is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix)
            || is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix)
            || (a.name.namespace.is_none() && a.name.prefix.is_none()))
            && a.name.local_name == "repValueRanges"
    });
    if let Some(attr) = ranges_attr {
        // Tokenize whitespace-delimited integer endpoints `[low_0, high_0, low_1, high_1, ...]`.
        let tokens: Vec<&str> = attr.value.split_whitespace().collect();
        // Range specifications consist of `[low, high]` pairs, so token count must be even.
        if !tokens.len().is_multiple_of(2) {
            // An odd number of tokens leaves an unpaired lower bound.
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdlx:repValueRanges must have an even number of values",
            ));
        }
        // Iterate each `(low, high)` integer pair in the whitespace-delimited range list.
        for chunk in tokens.chunks(2) {
            // Guard against unreachable non-2 slices while keeping code panic-free.
            let (Some(&c0), Some(&c1)) = (chunk.first(), chunk.get(1)) else {
                continue;
            };
            // Parse lower bound as signed 64-bit integer.
            let low: i64 = c0.parse().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Could not parse value in dfdlx:repValueRanges as integer",
                )
            })?;
            // Parse upper bound as signed 64-bit integer.
            let high: i64 = c1.parse().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Could not parse value in dfdlx:repValueRanges as integer",
                )
            })?;
            // Closed interval must be non-empty (`low <= high`).
            if low > high {
                // Inverted intervals such as `"10 5"` are invalid per DFDLX repValueRanges semantics.
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: In dfdlx:repValueRanges, low value must be less than or equal to high value",
                ));
            }
            // Format canonical `"low high"` pair string for overlap error diagnostics.
            let range_str = alloc::format!("{} {}", c0, c1);
            // Verify `[low, high]` is disjoint from every previously recorded singleton or range.
            for (_, existing) in seen_rep_items.iter() {
                match existing {
                    // Overlap check against a prior discrete `repValues` integer `s`: `low <= s <= high`.
                    RepRangeOrVal::Single(s, raw) => {
                        if *s >= low && *s <= high {
                            // Report the colliding range and discrete `repValues` token.
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValueRanges '{}' and dfdlx:repValues '{}'",
                                range_str, raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    // Closed-interval overlap check against `[el, eh]`: `low <= eh && high >= el`.
                    RepRangeOrVal::Range(el, eh, raw) => {
                        if low <= *eh && high >= *el {
                            // Report both overlapping `[low, high]` range pairs.
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValueRanges '{}' and dfdlx:repValueRanges '{}'",
                                range_str, raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
            // Record validated interval so subsequent tokens/siblings detect overlaps against it.
            seen_rep_items.push((String::from(val), RepRangeOrVal::Range(low, high, range_str)));
        }
    }

    // Locate `dfdlx:repValues` on `<xs:enumeration>`.
    // Matches `dfdlx:`, `dfdl:`, or unprefixed attribute form consistently with `repValueRanges`.
    let values_attr = attributes.iter().find(|a| {
        // Match DFDLX namespace, DFDL namespace, or unprefixed attribute on `<xs:enumeration>`.
        (is_dfdlx_ns(a.name.namespace.as_deref(), a.name.prefix)
            || is_dfdl_ns(a.name.namespace.as_deref(), a.name.prefix)
            || (a.name.namespace.is_none() && a.name.prefix.is_none()))
            && a.name.local_name == "repValues"
    });
    if let Some(attr) = values_attr {
        // Track whether at least one whitespace-separated token appeared (NonEmptyList guard).
        let mut has_token = false;
        for tok in attr.value.split_whitespace() {
            has_token = true;
            // Parse discrete representation value as signed 64-bit integer.
            let v: i64 = tok.parse().map_err(|_| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: Could not parse value in dfdlx:repValues as integer",
                )
            })?;
            // Reject duplicate or range-covered singleton representation values.
            for (_, existing) in seen_rep_items.iter() {
                match existing {
                    // Exact equality check against an earlier discrete `repValues` integer.
                    RepRangeOrVal::Single(s, raw) => {
                        if *s == v {
                            // Duplicate representation value across or within enumerations causes ambiguity on unparse/parse.
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValues '{}' and dfdlx:repValues '{}'",
                                tok, raw
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    // Containment check against an earlier closed `[el, eh]` interval.
                    RepRangeOrVal::Range(el, eh, raw) => {
                        if v >= *el && v <= *eh {
                            // Point `v` falls inside an already-claimed `repValueRanges` interval.
                            let msg = alloc::format!(
                                "Schema Definition Error: Overlapping dfdlx:repValueRanges '{}' and dfdlx:repValues '{}'",
                                raw, tok
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                }
            }
            // Record validated singleton so subsequent tokens or sibling enums check against it.
            seen_rep_items.push((String::from(val), RepRangeOrVal::Single(v, String::from(tok))));
        }
        // Empty `dfdlx:repValues=""` violates DFDL's NonEmptyList requirement.
        if !has_token {
            // Whitespace-only or empty `repValues` attribute is rejected even when no integer parse failed.
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: '' is not a valid value for 'NonEmptyListofDFDLStringLiteralOrNonEmptyListOfInteger'",
            ));
        }
    }

    // Register validated discrete `repValues` tokens into the simple type's property store.
    // Executed only after all overlap checks pass so failed validations leave `st_props` untouched.
    if let Some(attr) = values_attr {
        for tok in attr.value.split_whitespace() {
            // Bind physical token `tok` to logical enumeration `val`.
            st_props.add_enumeration_rep(val, tok);
        }
    }

    // Register validated `repValueRanges` intervals into the simple type's property store,
    // capping explicit enumeration expansion at 100,000 integers per range to bound memory.
    if let Some(attr) = ranges_attr {
        for chunk in attr.value.split_whitespace().collect::<Vec<_>>().chunks(2) {
            // Re-extract validated `(low, high)` bounds for registration.
            if let (Some(&c0), Some(&c1)) = (chunk.first(), chunk.get(1)) {
                if let (Ok(low), Ok(high)) = (c0.parse::<i64>(), c1.parse::<i64>()) {
                    // Use `saturating_sub` to guard against signed `i64` overflow across negative-to-positive spans.
                    if high.saturating_sub(low) <= 100_000 {
                        // Materialize each integer in `[low, high]` for fast runtime lookup.
                        for r in low..=high {
                            // Format integer value lexically and associate it with logical `val`.
                            let r_str = alloc::format!("{}", r);
                            st_props.add_enumeration_rep(val, &r_str);
                        }
                    } else {
                        // Store only the lower-bound token when expansion exceeds the 100k safety cap.
                        st_props.add_enumeration_rep(val, c0);
                    }
                }
            }
        }
    }

    Ok(())
}

