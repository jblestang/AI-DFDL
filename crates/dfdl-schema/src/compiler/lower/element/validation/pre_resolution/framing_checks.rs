//! Pre-resolution representation, implicit/explicit length, and framing property checks.
//!
//! This module implements static Schema Definition Error (SDE) validation for element
//! representation, length determination, skip alignment, and delimiter rules before IR
//! lowering resolves expressions into runtime descriptors.
//!
//! # Validation Passes
//!
//! - `SchemaCompiler::validate_pre_resolution_representation_lengths`: checks property
//!   compatibility across `dfdlx:objectKind`, `dfdl:representation`, `dfdl:lengthKind`,
//!   `dfdl:lengthUnits`, `dfdl:terminator`, `dfdl:trailingSkip`, and `xs:hexBinary` encodings.
//! - `SchemaCompiler::validate_pre_resolution_required_lengths`: checks mandatory presence of
//!   `dfdl:lengthKind`, `dfdl:representation`, paired `dfdl:leadingSkip`/`dfdl:trailingSkip`,
//!   and `dfdl:length` when `lengthKind="explicit"`.
//!
//! # Property Lookup Layers
//!
//! Each check intentionally selects among three property views depending on DFDL inheritance rules:
//! - `elem_scope`: full scoped resolution (enclosing default formats + element/type overrides),
//!   used for properties that inherit from `dfdl:format` defaults (`representation`, `encoding`,
//!   `leadingSkip`, `trailingSkip`, `length`, `binaryNumberRep`, `binaryCalendarRep`).
//! - `effective_elem_props`: non-default property chain merged across element, `ref`, and
//!   named `simpleType` definitions, used when checking whether a property was explicitly targeted
//!   (`lengthKind`, `inputValueCalc`, `repType`, XSD facets `minLength`/`maxLength`/`xsdLength`).
//! - `elem.properties`: direct annotation on the `<xs:element>` AST node alone, used for complex
//!   elements under `DFDL-12-039R` so inherited `lengthKind="explicit"` defaults do not fail
//!   complex containers.
//!
//! # Key Invariants
//!
//! - Elements with `dfdl:inputValueCalc` (`has_ivc = true`) are computed purely in the infoset
//!   and therefore skip physical bitstream framing and length-compatibility checks (except
//!   unsupported `dfdlx:objectKind="chars"`).
//! - All failures return `DFDLErrorKind::SchemaDefinition` (`SDE`) immediately without mutating
//!   schema or compiler state.
//!
//! # Spec Rules Enforced
//!
//! - `DFDL-12-160R`: binary `lengthKind="delimited"` restricted to packed/BCD/IBM-4690 formats.
//! - `DFDL-12-067R`: text calendar types cannot use `lengthKind="implicit"`.
//! - `DFDL-5-063R`: implicit-length `xs:string` / `xs:hexBinary` require fixed length or equal facets.
//! - `DFDL-12-039R`: `lengthKind="explicit"` requires `dfdl:length` on non-ref target elements.
//!
//! # Normative References
//!
//! [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143),
//! [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144),
//! [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149),
//! [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150),
//! [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_hir::ir::CompiledType;
use dfdl_hir::properties::{PropertyScope, PropertyStore};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::{XsdElement, XsdSchema};

impl SchemaCompiler<'_> {
    /// Validates representation, length-kind, delimiter, and encoding compatibility for an element.
    ///
    /// Inspects `dfdlx:objectKind` extensions first (rejecting `"chars"` unconditionally and
    /// enforcing byte/bit length rules for `"bytes"` BLOBs), then, when `!has_ivc`, checks static
    /// incompatibilities across `representation`, `lengthKind`, `textNumberRep`, `binaryNumberRep`,
    /// `binaryCalendarRep`, XSD length facets, `trailingSkip`/`terminator`, and `xs:hexBinary`
    /// encoding/unit requirements.
    ///
    /// # Arguments
    ///
    /// * `elem` - Element AST node providing the element local name and local `properties`.
    /// * `compiled_type` - Resolved simple or complex IR type for `elem`.
    /// * `effective_elem_props` - Merged non-default properties across element, ref, and simpleType.
    /// * `elem_scope` - Scoped property resolver including default format values.
    /// * `has_ivc` - `true` when `dfdl:inputValueCalc` is present, exempting physical framing checks.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when all applicable representation, length-kind, delimiter, and encoding
    /// combinations are statically valid (or bypassed because `has_ivc` is `true` and
    /// `dfdlx:objectKind` is not `"chars"`).
    ///
    /// # Edge Cases
    ///
    /// - `dfdlx:objectKind="chars"` is rejected even when `has_ivc` is `true`, whereas
    ///   `dfdlx:objectKind="bytes"` skips `lengthKind`/`lengthUnits` checks when `has_ivc` is `true`.
    /// - `repType` / `dfdlx:repType` bypasses the `DFDL-5-063R` implicit facet check because the
    ///   referenced representation type supplies the physical byte/bit width.
    /// - Non-numeric `trailingSkip` strings are ignored here and validated elsewhere during
    ///   expression/integer resolution.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` if any static framing or representation rule fails:
    /// - `dfdlx:objectKind="chars"` (unsupported) or `"bytes"` without `explicit`/`prefixed` byte/bit length.
    /// - `textNumberRep="zoned"` paired with `xs:float` or `xs:double`.
    /// - `representation="binary"` with `lengthKind="delimited"` for non-packed/BCD types (`DFDL-12-160R`).
    /// - `representation="text"` with `lengthKind="implicit"` on calendar types (`DFDL-12-067R`).
    /// - `lengthKind="implicit"` on `xs:string` or `xs:hexBinary` (without `repType`) missing equal
    ///   `minLength`/`maxLength` facets or `xsdLength`/`length` (`DFDL-5-063R`).
    /// - Unimplemented `lengthKind="endOfParent"`.
    /// - `lengthKind="delimited"` with `trailingSkip > 0` and no `terminator`, or standalone `%ES;` / `%WSP*;`.
    /// - `xs:hexBinary` with `lengthUnits="characters"` (`explicit`/`prefixed`) or non-ISO-8859-1
    ///   encoding (`delimited`/`pattern`).
    ///
    /// # Normative References
    ///
    /// [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056),
    /// [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073),
    /// [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149),
    /// [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150),
    /// [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152),
    /// [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154),
    /// [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155),
    /// [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157),
    /// [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165),
    /// [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168),
    /// [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173),
    /// [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179).
    pub(super) fn validate_pre_resolution_representation_lengths(
        &self,
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
        has_ivc: bool,
    ) -> DFDLResult<()> {
        // Check Daffodil `dfdlx:objectKind` extension properties; fall back from `elem_scope` to
        // `effective_elem_props` so un-scoped element/simpleType properties are also caught.
        if let Some(obj_kind) = elem_scope
            .get_property(PropertyKey::ObjectKind)
            .or_else(|| effective_elem_props.get_property(PropertyKey::ObjectKind))
        {
            // Character-stream CLOBs (`objectKind="chars"`) are not supported, even with `inputValueCalc`.
            if obj_kind == "chars" {
                // Report the element's local name in the SDE diagnostic.
                let msg = alloc::format!(
                    "Schema Definition Error: objectKind='chars' is not supported on element '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            // Binary BLOBs (`objectKind="bytes"`) that read/write the bitstream must have bounded
            // byte/bit length (`explicit` or `prefixed`); character-unit lengths are disallowed.
            if obj_kind == "bytes" && !has_ivc {
                // Check both typed `PropertyKey::LengthKind` in scope and raw `"lengthKind"` in
                // effective properties; empty string triggers the SDE below if neither is present.
                let lk = elem_scope
                    .get_property(PropertyKey::LengthKind)
                    .or_else(|| effective_elem_props.get_property("lengthKind"))
                    .unwrap_or("");
                if lk != "explicit" && lk != "prefixed" {
                    // Reject implicit, delimited, pattern, and endOfParent lengths for binary BLOBs.
                    let msg = alloc::format!(
                        "Schema Definition Error: Elements with dfdlx:objectKind='bytes' must have dfdl:lengthKind='explicit' or 'prefixed' on element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                }
                // `lengthUnits` defaults to `"bytes"` per DFDL; `"bits"` and `"bytes"` are valid
                // for BLOBs, while `"characters"` is rejected because BLOBs are unencoded octets.
                let lu = elem_scope
                    .get_property(PropertyKey::LengthUnits)
                    .or_else(|| effective_elem_props.get_property("lengthUnits"))
                    .unwrap_or("bytes");
                // Emit an SDE if character length units were requested on the binary BLOB.
                if lu == "characters" {
                    let msg = alloc::format!(
                        "Schema Definition Error: lengthKind 'explicit' with lengthUnits 'characters' is not allowed for blob on element '{}'",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::IncompatiblePropertyForType,
                        &msg,
                    ));
                }
            }
        }

        // Physical representation and length-kind compatibility checks only apply when the element
        // has a bitstream representation (`!has_ivc`) and a resolved `lengthKind`.
        if !has_ivc {
            if let Some(lk) = elem_scope.get_property(PropertyKey::LengthKind) {
                // DFDL `representation` defaults to `"text"` when omitted from scope.
                let rep = elem_scope
                    .get_property(PropertyKey::Representation)
                    .unwrap_or("text");

                // DFDL §13.6: Zoned decimal text representation (`textNumberRep="zoned"`) only
                // supports fixed-point/integer numeric types, not IEEE `xs:float` or `xs:double`.
                // `textNumberRep` defaults to `"standard"` when omitted from scope.
                if rep == "text"
                    && elem_scope
                        .get_property(PropertyKey::TextNumberRep)
                        .unwrap_or("standard")
                        == "zoned"
                    && matches!(
                        compiled_type,
                        CompiledType::Simple(DfdlSimpleType::Float | DfdlSimpleType::Double)
                    )
                {
                    // Distinguish `xs:float` vs `xs:double` in the diagnostic message.
                    let type_label = match compiled_type {
                        CompiledType::Simple(DfdlSimpleType::Float) => "xs:float",
                        _ => "xs:double",
                    };
                    let msg = alloc::format!(
                        "Schema Definition Error: textNumberRep=\"zoned\" cannot be used with {} (not allowed) on element '{}'",
                        type_label,
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(dfdl_core::SdeKind::InvalidZonedConfig, &msg));
                }

                // DFDL-12-160R (§12.3.4): `lengthKind="delimited"` with `representation="binary"` is
                // valid only for packed/BCD numeric and calendar representations whose trailing sign
                // nibble or delimiter makes value termination unambiguous.
                if rep == "binary" && lk == "delimited" {
                    let is_disallowed = match compiled_type {
                        // Binary IEEE floats and booleans never support delimited framing.
                        CompiledType::Simple(
                            DfdlSimpleType::Float
                            | DfdlSimpleType::Double
                            | DfdlSimpleType::Boolean,
                        ) => true,
                        // Binary integers and decimals require a packed/BCD `binaryNumberRep`;
                        // default `"binary"` (two's complement / IEEE) cannot be delimited.
                        CompiledType::Simple(
                            DfdlSimpleType::Byte
                            | DfdlSimpleType::Short
                            | DfdlSimpleType::Int
                            | DfdlSimpleType::Long
                            | DfdlSimpleType::UnsignedByte
                            | DfdlSimpleType::UnsignedShort
                            | DfdlSimpleType::UnsignedInt
                            | DfdlSimpleType::UnsignedLong
                            | DfdlSimpleType::Decimal
                            | DfdlSimpleType::Integer
                            | DfdlSimpleType::NonNegativeInteger,
                        ) => {
                            // Resolve `binaryNumberRep` from scope, defaulting to standard `"binary"`.
                            let bin_num_rep = elem_scope
                                .get_property(PropertyKey::BinaryNumberRep)
                                .unwrap_or("binary");
                            // Only self-terminating packed/BCD encodings support `lengthKind="delimited"`.
                            !matches!(bin_num_rep, "packed" | "bcd" | "ibm4690Packed")
                        }
                        // Binary calendars require a packed/BCD `binaryCalendarRep` (matches `resolution::calendar` default `"bcd"`).
                        CompiledType::Simple(
                            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime,
                        ) => {
                            // Resolve `binaryCalendarRep` from scope, defaulting to `"bcd"` consistently with `dfdl-core`.
                            let bin_cal_rep = elem_scope
                                .get_property(PropertyKey::BinaryCalendarRep)
                                .unwrap_or("bcd");
                            // Only packed/BCD calendar formats can be delimited without explicit length.
                            !matches!(bin_cal_rep, "packed" | "bcd" | "ibm4690Packed")
                        }
                        // Binary strings, hexBinary, and complex types are handled elsewhere or allowed.
                        _ => false,
                    };

                    // Surface `DFDL-12-160R` violation if the binary type is not packed/BCD.
                    if is_disallowed {
                        let msg = alloc::format!(
                            "Schema Definition Error: Binary data elements cannot have lengthKind='delimited' (DFDL-12-160R; lengthKind='delimited' only supported for packed binary formats.) on element '{}'",
                            elem.name.local_name
                        );
                        return Err(DFDLError::sde(
                            dfdl_core::SdeKind::IncompatiblePropertyForType,
                            &msg,
                        ));
                    }
                }

                // DFDL-12-067R (§12.3.2): Text calendar elements (`xs:date`, `xs:time`, `xs:dateTime`)
                // have pattern-dependent widths and cannot use `lengthKind="implicit"`.
                if rep == "text"
                    && lk == "implicit"
                    && matches!(
                        compiled_type,
                        CompiledType::Simple(
                            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
                        )
                    )
                {
                    let msg = alloc::format!(
                        "Schema Definition Error: Calendar element '{}' with representation='text' cannot have lengthKind='implicit' (DFDL-12-067R)",
                        elem.name.local_name
                    );
                    return Err(DFDLError::sde(
                        dfdl_core::SdeKind::InvalidCalendarConfig,
                        &msg,
                    ));
                }

                // Elements backed by `repType` / `dfdlx:repType` derive their physical length from the
                // representation type rather than XSD string/hexBinary length facets. Check both
                // `effective_elem_props` and direct `elem.properties` under unprefixed and prefixed keys.
                let has_rep_type = effective_elem_props.get_property("repType").is_some()
                    || effective_elem_props.get_property("dfdlx:repType").is_some()
                    || elem.properties.get_property("repType").is_some()
                    || elem.properties.get_property("dfdlx:repType").is_some();

                // DFDL-5-063R (§12.3.2): For `xs:string` and `xs:hexBinary` with `lengthKind="implicit"`
                // (and no `repType`), length must be fixed via `xs:length` or equal `minLength`/`maxLength` facets.
                if lk == "implicit"
                    && !has_rep_type
                    && matches!(
                        compiled_type,
                        CompiledType::Simple(DfdlSimpleType::String | DfdlSimpleType::HexBinary)
                    )
                {
                    // Parse XSD `minLength` and `maxLength` facets as unsigned lengths (chars for string, bytes for hexBinary).
                    // Non-numeric or expression values yield `None` and trigger the missing-facet error below.
                    let min_l = effective_elem_props
                        .get_property("minLength")
                        .and_then(|s| s.parse::<usize>().ok());
                    let max_l = effective_elem_props
                        .get_property("maxLength")
                        .and_then(|s| s.parse::<usize>().ok());
                    // Check XSD `length` / `maxLength` facets (never `dfdl:length` property) for
                    // `lengthKind="implicit"` (`AUD-H10`).
                    let explicit_l = effective_elem_props
                        .get_property("xsdLength")
                        .and_then(|s| s.parse::<usize>().ok());
                    // Only enforce `minLength == maxLength` when no explicit `xs:length`/`dfdl:length` exists.
                    if explicit_l.is_none() {
                        match (min_l, max_l) {
                            (Some(min), Some(max)) => {
                                // Fixed implicit length requires `minLength == maxLength`.
                                if min != max {
                                    // Emit type-specific diagnostic wording expected by HexBinary (octet count)
                                    // vs String (character/byte count depending on `lengthUnits`) tests.
                                    let msg = if matches!(
                                        compiled_type,
                                        CompiledType::Simple(DfdlSimpleType::HexBinary)
                                    ) {
                                        alloc::format!(
                                            "Schema Definition Error: MinLength facet ({}) must be less than or equal to maxLength facet ({}) (minLength and maxLength must be equal for type HexBinary when lengthKind='implicit') on element '{}'",
                                            min, max, elem.name.local_name
                                        )
                                    } else {
                                        alloc::format!(
                                            "Schema Definition Error: MinLength facet ({}) must be less than or equal to maxLength facet ({}) and equal for lengthKind='implicit' on element '{}'",
                                            min, max, elem.name.local_name
                                        )
                                    };
                                    return Err(DFDLError::sde(
                                        dfdl_core::SdeKind::InvalidFacetRestriction,
                                        &msg,
                                    ));
                                }
                            }
                            // Missing or non-numeric `minLength` / `maxLength` leaves implicit length undefined.
                            _ => {
                                let msg = alloc::format!(
                                    "Schema Definition Error: For xs:string or xs:hexBinary with lengthKind='implicit', both minLength and maxLength facets must be specified and must be equal (DFDL-5-063R) on element '{}'",
                                    elem.name.local_name
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::InvalidFacetRestriction,
                                    &msg,
                                ));
                            }
                        }
                    }
                }

                // Delimited-length checks (§12.2, §12.3.4): validate `trailingSkip` and `terminator` entities.
                if lk == "delimited" {
                    // Non-zero `trailingSkip` requires a non-empty `terminator` marking where content ends
                    // before trailing alignment/skip bytes are consumed.
                    if let Some(ts_str) = effective_elem_props.get_property("trailingSkip") {
                        // Ignore unparseable/expression values here; check only positive integer skip counts.
                        if let Ok(ts) = ts_str.parse::<usize>() {
                            // Treat missing or whitespace-only `terminator` values as undefined.
                            if ts > 0
                                && effective_elem_props
                                    .get_property("terminator")
                                    .is_none_or(|t| t.trim().is_empty())
                            {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Property terminator must be defined when trailingSkip > 0 and lengthKind='delimited' on element '{}'",
                                    elem.name.local_name
                                );
                                return Err(DFDLError::sde(
                                    dfdl_core::SdeKind::MissingRequiredProperty,
                                    &msg,
                                ));
                            }
                        }
                    }
                    // Reject empty-matching delimiter entities in `dfdl:terminator` under `lengthKind="delimited"`
                    // (`%ES;` matches empty string; `%WSP*;` matches zero or more whitespace characters).
                    // Check both the entire string and whitespace-delimited alternative tokens because
                    // DFDL allows a space-separated list of candidate terminator expressions.
                    if let Some(term) = effective_elem_props.get_property("terminator") {
                        // `%ES;` alone in a delimited terminator list would match immediately at zero length.
                        if term == "%ES;" || term.split_whitespace().any(|t| t == "%ES;") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:terminator cannot contain own %ES; when lengthKind='delimited' (ES entity cannot appear on its own) on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                        // `%WSP*;` alone can match zero characters and cannot delimit an unbounded value.
                        if term == "%WSP*;" || term.split_whitespace().any(|t| t == "%WSP*;") {
                            let msg = alloc::format!(
                                "Schema Definition Error: dfdl:terminator cannot contain %WSP*; by itself when lengthKind='delimited' on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                }

                // `xs:hexBinary` (§13.15) represents raw octets: reject character-based length units for
                // explicit/prefixed lengths and require 1:1 byte-preserving ISO-8859-1 for delimited/pattern scans.
                if matches!(
                    compiled_type,
                    CompiledType::Simple(DfdlSimpleType::HexBinary)
                ) {
                    // Explicit or prefixed `xs:hexBinary` elements must measure length in bytes/bits, not characters,
                    // because hexBinary values represent raw binary octets rather than encoded text.
                    if let Some(lu) = effective_elem_props.get_property("lengthUnits") {
                        if lu == "characters" && matches!(lk, "explicit" | "prefixed") {
                            let msg = alloc::format!(
                                "Schema Definition Error: lengthKind 'explicit' with lengthUnits 'characters' is not allowed for xs:hexBinary on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::IncompatiblePropertyForType,
                                &msg,
                            ));
                        }
                    }
                    // Delimited or regex-pattern `xs:hexBinary` scans decode bytes as text, so only ISO-8859-1
                    // guarantees a lossless 1-to-1 mapping for arbitrary octet values `0x00..=0xFF`.
                    if lk == "delimited" || lk == "pattern" {
                        // `encoding` defaults to `"UTF-8"` if unspecified, which fails the ISO-8859-1 requirement.
                        let enc = elem_scope
                            .get_property(PropertyKey::Encoding)
                            .unwrap_or("UTF-8");
                        // Perform case-insensitive comparison to accept `"ISO-8859-1"`, `"iso-8859-1"`, etc.
                        if !enc.eq_ignore_ascii_case("iso-8859-1") {
                            let msg = alloc::format!(
                                "Schema Definition Error: xs:hexBinary with dfdl:lengthKind=\"{}\" must have dfdl:encoding=\"ISO-8859-1\", but found encoding '{}' on element '{}'",
                                lk,
                                enc,
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
                        }
                    }
                }
            }
        }

        // No static representation or length-kind incompatibility detected.
        Ok(())
    }

    /// Validates mandatory presence of required length, representation, and skip properties.
    ///
    /// Enforces five static presence invariants prior to IR lowering:
    /// 1. Simple elements without `inputValueCalc` must define `dfdl:lengthKind`.
    /// 2. Non-string, non-hexBinary simple elements (without `inputValueCalc` or `repType`) must
    ///    define `dfdl:representation`.
    /// 3. On non-ref elements without `inputValueCalc`, `dfdl:leadingSkip` and `dfdl:trailingSkip`
    ///    must be symmetrically defined whenever either is present.
    /// 4. On non-ref elements without `inputValueCalc` or `repType`, `lengthKind="explicit"`
    ///    requires `dfdl:length` (`DFDL-12-039R`).
    ///
    /// # Arguments
    ///
    /// * `schema` - Schema AST scanned to list searched document names in missing-`lengthKind` diagnostics.
    /// * `elem` - Element AST node providing local name, direct `properties`, and `(source_line, source_col)`.
    /// * `is_ref` - `true` for `<xs:element ref="..."/>`; skips local `leadingSkip`/`trailingSkip`/`length` presence checks.
    /// * `compiled_type` - Resolved simple or complex IR type for `elem`.
    /// * `effective_elem_props` - Merged non-default properties inherited across element, ref, and simpleType.
    /// * `elem_scope` - Full scoped property resolver including default formats.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when every required framing/length property for `elem` is present or
    /// exempted (e.g., via `inputValueCalc`, `repType`, `is_ref`, or `String`/`HexBinary` defaults).
    ///
    /// # Edge Cases
    ///
    /// - On `<xs:element ref="..."/>` (`is_ref = true`), `leadingSkip`, `trailingSkip`, and
    ///   `explicit` `length` checks are deferred to the referenced global element declaration.
    /// - Complex elements check `elem.properties` directly for `lengthKind="explicit"` rather
    ///   than `effective_elem_props` (`DFDL-12-039R`) so a surrounding default format does not
    ///   falsely demand `dfdl:length` on sequence/choice containers.
    /// - Missing `lengthKind` diagnostics strip `"doc:"` prefixes, directory paths, and synthetic
    ///   `"anon*"` keys before formatting the searched-locations list.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when any required property is missing from scope.
    ///
    /// # Normative References
    ///
    /// [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144),
    /// [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150),
    /// [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151),
    /// [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159),
    /// [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212).
    pub(super) fn validate_pre_resolution_required_lengths(
        &self,
        schema: &XsdSchema,
        elem: &XsdElement,
        is_ref: bool,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
    ) -> DFDLResult<()> {
        // Every physical simple element (no `inputValueCalc`) must resolve `dfdl:lengthKind`.
        // Complex types are excluded here because their length can derive from child elements.
        if matches!(compiled_type, CompiledType::Simple(_))
            && effective_elem_props.get_property("lengthKind").is_none()
            && effective_elem_props
                .get_property("inputValueCalc")
                .is_none()
        {
            // Collect deduplicated, sorted (`BTreeSet`) source document basenames searched during
            // property resolution so the SDE message mirrors Daffodil's searched-locations diagnostic.
            let mut searched_docs: alloc::collections::BTreeSet<alloc::string::String> =
                alloc::collections::BTreeSet::new();
            // Normalize a raw `doc_key` or path to its basename, ignoring empty and synthetic `anon*` entries.
            let mut push_doc = |raw: &str| {
                // Strip internal `"doc:"` URI prefix and extract only the trailing filename segment.
                let clean = raw.strip_prefix("doc:").unwrap_or(raw);
                let base = clean.rsplit('/').next().unwrap_or(clean);
                // Exclude empty keys and synthetic anonymous schema keys (`anon*`).
                if !base.is_empty() && !base.starts_with("anon") {
                    searched_docs.insert(alloc::string::String::from(base));
                }
            };
            // Gather document keys from:
            // 1. The element declaration itself.
            if let Some(dk) = elem.properties.meta().doc_key.as_deref() {
                push_doc(dk);
            }
            // 2. Document-level `<dfdl:format>` definitions in the schema.
            for (_, df) in &schema.doc_formats {
                if let Some(dk) = df.meta().doc_key.as_deref() {
                    push_doc(dk);
                }
            }
            // 3. Global top-level `<xs:element>` declarations.
            for top_el in &schema.top_level_elements {
                if let Some(dk) = top_el.properties.meta().doc_key.as_deref() {
                    push_doc(dk);
                }
            }
            // 4. Named `<xs:simpleType>` definitions.
            for st in &schema.named_simple_types {
                if let Some(dk) = st.local_props.meta().doc_key.as_deref() {
                    push_doc(dk);
                }
            }
            // 5. The primary compiler input filename, if recorded.
            if let Some(ref sname) = self.source_name {
                push_doc(sname);
            }
            // Format sorted basenames into a comma-separated list, or fall back to generic wording
            // when no named schema documents were recorded.
            let docs_str = if searched_docs.is_empty() {
                alloc::string::String::from("element and format definitions")
            } else {
                searched_docs
                    .into_iter()
                    .collect::<alloc::vec::Vec<_>>()
                    .join(", ")
            };
            let msg = alloc::format!(
                "Schema Definition Error: Required DFDL property 'lengthKind' is not defined for element '{}'. Non-default Properties searched in {}.",
                elem.name.local_name,
                docs_str
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::MissingRequiredProperty,
                &msg,
            ));
        }

        // Non-string, non-hexBinary simple elements (numbers, booleans, calendars) require an
        // explicit `dfdl:representation` in scope unless computed via `inputValueCalc` or `repType`
        // (since `xs:string` and `xs:hexBinary` have unambiguous text/binary defaults).
        // Checking `elem_scope` respects inherited `dfdl:format` defaults.
        if matches!(
            compiled_type,
            CompiledType::Simple(st)
                if !matches!(st, DfdlSimpleType::String | DfdlSimpleType::HexBinary)
        ) && effective_elem_props
            .get_property("inputValueCalc")
            .is_none()
            && effective_elem_props.get_property("repType").is_none()
            && effective_elem_props.get_property("dfdlx:repType").is_none()
            && elem_scope
                .get_property(PropertyKey::Representation)
                .is_none()
        {
            let msg = alloc::format!(
                "Schema Definition Error: Property representation is not defined for element '{}'",
                elem.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::MissingRequiredProperty,
                &msg,
            ));
        }

        // DFDL §12.1: If `trailingSkip` is defined (locally or in scope), `leadingSkip` must also
        // be defined in scope on non-ref physical elements. Both `effective_elem_props` and
        // `elem_scope` are checked for `trailingSkip` to catch non-default and default sources.
        // Element references (`is_ref = true`) defer skip validation to the target element.
        if !is_ref
            && effective_elem_props
                .get_property("inputValueCalc")
                .is_none()
            && elem_scope.get_property(PropertyKey::LeadingSkip).is_none()
            && (effective_elem_props.get_property("trailingSkip").is_some()
                || elem_scope.get_property(PropertyKey::TrailingSkip).is_some())
        {
            // Uses Daffodil-compatible multi-line static SDE text for missing `leadingSkip`.
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: Property leadingSkip is not defined.\nNon-default properties were combined from these locations...\nDefault properties were taken from these locations...",
            ));
        }

        // DFDL §12.1: Symmetric counterpart—if `leadingSkip` is defined (locally or in scope),
        // `trailingSkip` must also be defined in scope on non-ref physical elements.
        // Again, `is_ref` and `inputValueCalc` elements are exempted.
        if !is_ref
            && effective_elem_props
                .get_property("inputValueCalc")
                .is_none()
            && elem_scope.get_property(PropertyKey::TrailingSkip).is_none()
            && (effective_elem_props.get_property("leadingSkip").is_some()
                || elem_scope.get_property(PropertyKey::LeadingSkip).is_some())
        {
            // Uses Daffodil-compatible multi-line static SDE text for missing `trailingSkip`.
            return Err(DFDLError::sde_static(dfdl_core::SdeKind::InvalidPropertyValue,
                "Schema Definition Error: Property trailingSkip is not defined.\nNon-default properties were combined from these locations...\nDefault properties were taken from these locations...",
            ));
        }

        // DFDL-12-039R: simple elements check element/ref/simpleType; complex elements check only
        // their own annotation so a default/ref lengthKind='explicit' does not spuriously fail containers.
        let explicit_missing_target = if matches!(compiled_type, CompiledType::Simple(_)) {
            // Simple types inherit `lengthKind="explicit"` from merged element/ref/simpleType properties.
            effective_elem_props.get_property("lengthKind") == Some("explicit")
        } else {
            // Complex types only require `dfdl:length` if `lengthKind="explicit"` is directly on the element.
            elem.properties.get_property("lengthKind") == Some("explicit")
        };
        // Require `dfdl:length` whenever `lengthKind="explicit"` targets this element without
        // `inputValueCalc` or `repType` (and not an element `ref`, whose target carries `length`).
        if !is_ref
            && effective_elem_props
                .get_property("inputValueCalc")
                .is_none()
            && effective_elem_props.get_property("repType").is_none()
            && explicit_missing_target
            && elem_scope.get_property(PropertyKey::Length).is_none()
        {
            // Attach optional source filename and 1-based `(line, column)` location when available.
            let src_part = self
                .source_name
                .as_deref()
                .map_or_else(alloc::string::String::new, |s| {
                    alloc::format!(" in '{}'", s)
                });
            // Only format line/column when both coordinates were captured by the XSD parser.
            let lc_part = match (
                elem.properties.meta().source_line,
                elem.properties.meta().source_col,
            ) {
                (Some(l), Some(c)) => alloc::format!(" at line {} column {}", l, c),
                _ => alloc::string::String::new(),
            };
            // Use static error allocation when neither filename nor line/column metadata exists.
            if src_part.is_empty() && lc_part.is_empty() {
                return Err(DFDLError::sde_static(
                    dfdl_core::SdeKind::General,
                    "Schema Definition Error: Property length is not defined.",
                ));
            }
            // Otherwise emit a dynamically formatted SDE containing source file and position.
            let msg = alloc::format!(
                "Schema Definition Error: Property length is not defined.{}{}",
                src_part,
                lc_part
            );
            return Err(DFDLError::sde(dfdl_core::SdeKind::General, &msg));
        }

        // All required framing, representation, skip, and explicit-length properties are satisfied.
        Ok(())
    }
}
