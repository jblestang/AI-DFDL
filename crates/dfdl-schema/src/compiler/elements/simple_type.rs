//! Simple-type base resolution, facet validation, and anonymous/named body parsing.

use super::*;
use super::{
    parse_and_validate_enumeration_rep_attributes, SimpleTypeBodyArgs, SimpleTypeBodyResult,
};
use alloc::string::String;
use alloc::vec::Vec;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{XmlEvent, XmlReader};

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
            .or_else(|| {
                if q.prefix.is_none() {
                    reader.resolve_default_ns()
                } else {
                    None
                }
            })
            .map(String::from);
    }
    let mut cur_loc = q.local_name.clone();
    // Bounded traversal (max 32 hops) prevents infinite loops on cyclic type derivations.
    for _ in 0..32 {
        // Prefer an exact (local_name, namespace) match; fall back to local_name only for unqualified lookups.
        let nst = named_simple_types
            .iter()
            .find(|st| {
                st.name.local_name == cur_loc && st.name.namespace.as_deref() == cur_ns.as_deref()
            })
            .or_else(|| {
                // Only fall back to local-name-only matching when no namespace URI was resolved.
                if cur_ns.is_none() {
                    named_simple_types
                        .iter()
                        .find(|st| st.name.local_name == cur_loc)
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
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidFacetRestriction,
            &msg,
        ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
            }
            // Non-numeric literal cannot be parsed as positiveInteger.
            Err(_) => {
                // Report syntactically invalid `totalDigits` literal (e.g. `"abc"` or `"1.5"`).
                let msg = alloc::format!(
                    "Schema Definition Error: Value '{}' is not facet-valid with respect to minInclusive '1' for type 'positiveInteger' (totalDigits facet value '{}' is not a valid positive integer) on element '{}'",
                    td_str, td_str, elem_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
            }
            // Non-numeric literal cannot be parsed as integer.
            Err(_) => {
                // Report non-integer `fractionDigits` literal (e.g. `"1.2"` or `"none"`).
                let msg = alloc::format!(
                    "Schema Definition Error: '{}' is not a valid value for 'integer' (fractionDigits) on element '{}'",
                    fd_str, elem_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
        // Lower character/octet bound (`minLength`) is invalid on numeric, boolean, and temporal types.
        if props.get_property("minLength").is_some() {
            // Include `xsd_type_lower` to mirror standard XSD facet diagnostic wording.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'minLength' is not valid for type '{:?}' (facets minLength and maxLength are not allowed on type derived from {}) on element '{}'",
                st, xsd_type_lower, elem_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
        // Upper character/octet bound (`maxLength`) is invalid on numeric, boolean, and temporal types.
        if props.get_property("maxLength").is_some() {
            // Include `xsd_type_lower` to mirror standard XSD facet diagnostic wording.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'maxLength' is not valid for type '{:?}' (facets minLength and maxLength are not allowed on type derived from {}) on element '{}'",
                st, xsd_type_lower, elem_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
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
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }
        // Integer types implicitly fix fractionDigits to 0 per XSD Part 2 §3.3.13.
        if is_integer_kind && fd_str.trim().parse::<i64>() != Ok(0) {
            // Any non-zero `fractionDigits` on an integer subtype violates XSD Part 2 §3.3.13.
            let msg = alloc::format!(
                "Schema Definition Error: Facet 'fractionDigits' is not valid for type '{:?}' with value '{}' (must be '0' for integer types) on element '{}'",
                st, fd_str, elem_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidFacetRestriction,
            &msg,
        ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
            }
            // Reject unparseable or out-of-range `u32` values.
            Err(_) => {
                // Overflowing `u32` or non-digit characters cannot specify a valid digit count.
                let msg = alloc::format!(
                    "Schema Definition Error: totalDigits facet value '{}' is not a valid positive integer on element '{}'",
                    td_str, elem_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidFacetRestriction,
                                &msg,
                            ));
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
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidFacetRestriction,
                        &msg,
                    ));
                }
            } else {
                // Non-integer literal in length facet.
                let msg = alloc::format!(
                    "Schema Definition Error: '{}' is not a valid value for 'integer' ({}) on element '{}'",
                    raw_l, facet_key, elem_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidFacetRestriction,
            &msg,
        ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidFacetRestriction,
                        &msg,
                    ));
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
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidFacetRestriction,
            &msg,
        ));
    }
    if props.get_property("maxInclusive").is_some() && props.get_property("maxExclusive").is_some()
    {
        // Ambiguous upper bound: cannot be simultaneously closed (`<=`) and open (`<`).
        let msg = alloc::format!(
            "Schema Definition Error: maxInclusive and maxExclusive cannot both be specified on element '{}'",
            elem_name
        );
        return Err(DFDLError::sde(
            dfdl_core::SdeKind::InvalidFacetRestriction,
            &msg,
        ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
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
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidFacetRestriction,
                    &msg,
                ));
            }
        }
    }

    Ok(())
}

impl SchemaCompiler<'_> {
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
        while let Some(sub_ev) = crate::compiler::next_schema_event(reader)? {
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
                        props.update_namespaces(
                            &reader
                                .try_current_element_namespace_bindings()
                                .map_err(crate::xml_error_to_dfdl)?,
                        )?;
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
                        return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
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
                                            let resolved =
                                                resolve_named_simple_base_in_slice(nsts, reader, q);
                                            if resolved.is_none() {
                                                // Defer resolution of forward-declared union member type to lowering.
                                                props.meta_mut().union_member_base =
                                                    Some(String::from(first_type));
                                            }
                                            // Fall back to `String` temporarily when the named base is forward-declared.
                                            xsd_type = resolved
                                                .unwrap_or(XsdType::Simple(DfdlSimpleType::String));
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
                        ms.update_namespaces(&reader.in_scope_namespace_bindings())?;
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
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidFacetRestriction,
                                    &msg,
                                ));
                            }
                            // Classify `@base` as built-in XSD simple type or named schema type.
                            let (parsed_st_type, is_xsd) =
                                self.parse_xsd_type_name_in_scope(reader, base, xsd_prefixes);
                            // Preserve exact XSD subtype flags for downstream facet validation.
                            if is_xsd {
                                let local_base = base.split_once(':').map_or(base, |(_, l)| l);
                                // Track raw numeric type (`decimal`/`integer`/`nonNegativeInteger`) for facet checks.
                                if matches!(
                                    local_base,
                                    "decimal" | "integer" | "nonNegativeInteger"
                                ) {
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
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidFacetRestriction,
                                    &msg,
                                ));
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
                                        xsd_type = resolved
                                            .unwrap_or(XsdType::Simple(DfdlSimpleType::String));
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
                                target_store.set_property("pattern", &combined)?;
                            } else {
                                // Map XSD `length` facet to `xsdLength` so it does not collide with `dfdl:length`.
                                let prop_name = if child_local == "length" {
                                    "xsdLength"
                                } else {
                                    child_local
                                };
                                // Record scalar facet (`minInclusive`, `maxLength`, `totalDigits`, etc.) on the store.
                                target_store.set_property(prop_name, val)?;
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
                XmlEvent::EndElement {
                    name: ref end_n, ..
                } => {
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
                            props.try_add_union_member(ms)?;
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
}
