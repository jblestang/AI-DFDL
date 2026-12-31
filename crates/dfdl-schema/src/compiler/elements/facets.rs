//! XSD simple-type facet validation and named base-type resolution.
//!
//! Validates constraining facets (`minInclusive`, `maxInclusive`, `minExclusive`,
//! `maxExclusive`, `length`, `minLength`, `maxLength`, `totalDigits`,
//! `fractionDigits`, `pattern`, `enumeration`) according to
//! `InvalidRestrictionPolicy`.

use alloc::string::String;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::XmlReader;

use crate::compiler::InvalidRestrictionPolicy;
use crate::xsd_ast::XsdType;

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
pub(super) fn resolve_named_simple_base_in_slice(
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

