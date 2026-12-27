//! XSD type QName resolution and enumeration `dfdlx:repValues`/`repValueRanges` parsing.

use super::*;
use crate::annotation::is_dfdlx_ns;
use crate::xsd_ast::XsdType;
use alloc::string::String;
use alloc::vec::Vec;
use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;
use dfdl_xml::{Attribute, XmlReader};

impl SchemaCompiler<'_> {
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
    pub(crate) fn parse_xsd_type_name_resolved(&self, type_name: &str, is_xsd_ns: bool) -> XsdType {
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
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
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
                DFDLError::sde(dfdl_core::SdeKind::General,
                    "Schema Definition Error: Could not parse value in dfdlx:repValueRanges as integer",
                )
            })?;
            // Parse upper bound as signed 64-bit integer.
            let high: i64 = c1.parse().map_err(|_| {
                DFDLError::sde(dfdl_core::SdeKind::General,
                    "Schema Definition Error: Could not parse value in dfdlx:repValueRanges as integer",
                )
            })?;
            // Closed interval must be non-empty (`low <= high`).
            if low > high {
                // Inverted intervals such as `"10 5"` are invalid per DFDLX repValueRanges semantics.
                return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidPropertyValue,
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
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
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
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                    }
                }
            }
            // Record validated interval so subsequent tokens/siblings detect overlaps against it.
            seen_rep_items.push((
                String::from(val),
                RepRangeOrVal::Range(low, high, range_str),
            ));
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
                DFDLError::sde(
                    dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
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
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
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
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                }
            }
            // Record validated singleton so subsequent tokens or sibling enums check against it.
            seen_rep_items.push((
                String::from(val),
                RepRangeOrVal::Single(v, String::from(tok)),
            ));
        }
        // Empty `dfdlx:repValues=""` violates DFDL's NonEmptyList requirement.
        if !has_token {
            // Whitespace-only or empty `repValues` attribute is rejected even when no integer parse failed.
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::EmptyNonEmptyStringLiteral,
                "Schema Definition Error: '' is not a valid value for 'NonEmptyListofDFDLStringLiteralOrNonEmptyListOfInteger'",
            ));
        }
    }

    // Register validated discrete `repValues` tokens into the simple type's property store.
    // Executed only after all overlap checks pass so failed validations leave `st_props` untouched.
    if let Some(attr) = values_attr {
        for tok in attr.value.split_whitespace() {
            // Bind physical token `tok` to logical enumeration `val`.
            st_props.add_enumeration_rep(val, tok)?;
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
                            st_props.add_enumeration_rep(val, &r_str)?;
                        }
                    } else {
                        // Store only the lower-bound token when expansion exceeds the 100k safety cap.
                        st_props.add_enumeration_rep(val, c0)?;
                    }
                }
            }
        }
    }

    Ok(())
}
