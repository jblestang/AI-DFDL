//! DFDL §12.3: Length Calculation Properties (`lengthKind`, `length`, `lengthUnits`, `lengthPattern`, `prefixLengthType`).
//!
//! Resolves length-calculation properties from a `PropertyStore` into `LengthProps`, which
//! `PropertyStore::to_resolved_properties_with_limits` distributes across `ResolvedProperties`
//! and `ColdExtProperties`.
//!
//! # Architecture Role & Invariants
//!
//! - **Default `lengthKind` inference**: If `dfdl:length` is explicitly set locally on `store`,
//!   the fallback default for `lengthKind` becomes `"explicit"` rather than `"implicit"`;
//!   otherwise `PropertyStore::resolve_property` inherits from `parent` or defaults to `"implicit"`.
//! - **Regex precompilation**: When `lengthKind="pattern"`, `dfdl:lengthPattern` is mandatory,
//!   non-empty, and must compile as a `DfdlRegex` (raising a `SchemaDefinition` error otherwise).
//!   For other `lengthKind` values, any non-empty `lengthPattern` is precompiled on a best-effort
//!   basis so unused inherited/auxiliary patterns do not break unrelated elements.
//! - **Expression vs. constant `length`**: `dfdl:length` is classified via `PropertySyntax::parse`
//!   to catch unterminated `{ ...` expressions immediately and reject negative integer literals
//!   (`i64 < 0`). `length_prop` is parsed strictly via `DfdlProp::parse_with` (enforcing `usize`
//!   for constants or valid XPath syntax for expressions) when `lengthKind="explicit"`; for
//!   non-explicit length kinds, an unparseable `length` falls back to `length_prop = None` while
//!   preserving `raw_length_expr_unparsed` for downstream diagnostics or deferred evaluation.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Expression Syntax)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property Scoping)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Length Calculation Properties)
//! - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`lengthKind`)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`length`)
//! - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`lengthKind="prefixed"`, `prefixLengthType`, `prefixIncludesPrefixLength`)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`lengthKind="pattern"`, `lengthPattern`)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (`lengthUnits`)

use alloc::string::{String, ToString};
use alloc::sync::Arc;

use crate::ir::{DfdlProp, LengthKind, LengthUnits, PrefixLengthDescriptor};
use dfdl_types::error::{DFDLError, DFDLResult};

use super::super::store::PropertyStore;

/// Intermediate resolved properties for DFDL §12.3 Length Calculation.
///
/// Transient transfer struct produced by `resolve_length` and consumed by
/// `PropertyStore::to_resolved_properties_with_limits` to populate `ResolvedProperties`,
/// `ColdExtProperties`, and `calc::ExternalExprRefs`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
pub(super) struct LengthProps {
    /// Strategy for determining an element's or group's data representation length.
    ///
    /// One of `Explicit`, `Implicit`, `Prefixed`, `Delimited`, `Pattern`, or `EndOfParent`
    /// per [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151).
    pub length_kind: LengthKind,
    /// Constant non-negative length extracted from a literal `dfdl:length` attribute.
    ///
    /// Units are given by `length_units` (`bits`, `bytes`, or `characters`); `None` when
    /// `dfdl:length` is omitted, holds a DFDL `{ expr }`, or is not a `usize` literal.
    pub length: Option<usize>,
    /// Pre-parsed `dfdl:length` property holding either a `usize` constant or compiled XPath AST.
    ///
    /// Guaranteed `Some(...)` when `length_kind == LengthKind::Explicit` and `dfdl:length` is set.
    pub length_prop: Option<DfdlProp<usize>>,
    /// Raw `dfdl:length` expression or unparsed literal retained when `length_prop` is `None`.
    ///
    /// Passed into `calc::ExternalExprRefs` so expression compilation can inspect non-explicit cases.
    pub raw_length_expr_unparsed: Option<String>,
    /// Unit in which `length` is measured (`bits`, `bytes`, or `characters`).
    ///
    /// Defaults to `LengthUnits::Bytes` per [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157).
    pub length_units: LengthUnits,
    /// Raw `dfdl:lengthPattern` regular expression string when specified locally on `store`.
    pub length_pattern: Option<String>,
    /// Precompiled `DfdlRegex` for `length_pattern`, wrapped in `Arc` for cheap schema sharing.
    ///
    /// Always `Some(...)` when `length_kind == LengthKind::Pattern`.
    pub length_pattern_regex: Option<Arc<dfdl_core::pattern::DfdlRegex>>,
    /// Descriptor for the integer prefix type (`dfdl:prefixLengthType`) when `lengthKind="prefixed"`.
    ///
    /// Built via `PrefixLengthDescriptor::for_builtin` from the raw XSD built-in type QName.
    pub prefix_length_type: Option<PrefixLengthDescriptor>,
    /// Whether the length prefix value counts the bytes/bits of the prefix itself (`yes` -> `true`).
    ///
    /// Defaults to `false` (`"no"`) per [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154).
    pub prefix_includes_prefix_length: bool,
}

/// Resolves DFDL §12.3 length calculation properties from `store` and optional `parent`.
///
/// Inheritable properties (`lengthKind`, `lengthUnits`, `prefixIncludesPrefixLength`) fall back
/// to `parent` and Compat-mode fallbacks (DFDL 1.0 §10 forbids implicit defaults under `StrictDfdl10`), whereas element-specific properties (`length`, `lengthPattern`,
/// `prefixLengthType`) are read locally from `store`.
///
/// # Arguments
///
/// - `store`: Local `PropertyStore` for the schema component being compiled.
/// - `parent`: Optional enclosing `PropertyStore` supplying inherited format properties.
///
/// # Returns
///
/// A populated `LengthProps` struct with validated length enums, optional precompiled regex,
/// and parsed constant or expression representations of `dfdl:length`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - `lengthKind` is not one of `explicit`, `implicit`, `prefixed`, `delimited`, `pattern`,
///   or `endOfParent`.
/// - `lengthKind="pattern"` and `dfdl:lengthPattern` is missing, empty, or an invalid regex.
/// - `dfdl:length` contains an unterminated `{` expression, a negative integer (`i64 < 0`),
///   or (when `lengthKind="explicit"`) an unparseable constant or invalid XPath expression.
/// - `lengthUnits` is not `bits`, `bytes`, or `characters`.
/// - `prefixIncludesPrefixLength` is not `yes` or `no`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
/// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154)
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155)
/// - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157)
pub(super) fn resolve_length(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<LengthProps> {
    // Infer `"explicit"` as the default `lengthKind` when a local `dfdl:length` is present.
    let default_lk = if store.get_property("length").is_some() {
        "explicit"
    } else {
        "implicit"
    };
    // Resolve `lengthKind` along local -> parent -> inferred default.
    let lk_str = store.resolve_property(parent, "lengthKind", default_lk);
    let length_kind = match lk_str {
        "explicit" => LengthKind::Explicit,
        "implicit" => LengthKind::Implicit,
        "prefixed" => LengthKind::Prefixed,
        "delimited" => LengthKind::Delimited,
        "pattern" => LengthKind::Pattern,
        "endOfParent" => LengthKind::EndOfParent,
        _ => {
            let msg = alloc::format!("Invalid lengthKind property: {}", lk_str);
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Read local `lengthPattern` (not inherited) and precompile into `DfdlRegex` when applicable.
    let length_pattern = store.get_property("lengthPattern").map(String::from);

    let mut precompiled_lp: Option<Arc<dfdl_core::pattern::DfdlRegex>> = None;
    if length_kind == LengthKind::Pattern {
        // DFDL §12.3.5 requires a non-empty, valid regular expression when `lengthKind="pattern"`.
        let lp_str = length_pattern.as_deref().unwrap_or("");
        if lp_str.is_empty() {
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidRegex,
                "dfdl:lengthPattern property missing when lengthKind='pattern'",
            ));
        }
        match dfdl_core::pattern::DfdlRegex::new(lp_str) {
            Ok(re) => precompiled_lp = Some(Arc::new(re)),
            Err(e) => {
                let msg = alloc::format!(
                    "Schema Definition Error: InvalidRegex: '{}' is not a valid regular expression: {}",
                    lp_str, e
                );
                return Err(DFDLError::sde(dfdl_types::SdeKind::InvalidRegex, &msg));
            }
        }
    } else if let Some(ref lp_str) = length_pattern {
        // Best-effort precompilation when `lengthPattern` is present on non-pattern elements.
        if !lp_str.is_empty() {
            if let Ok(re) = dfdl_core::pattern::DfdlRegex::new(lp_str) {
                precompiled_lp = Some(Arc::new(re));
            }
        }
    }

    // Classify local `dfdl:length` syntax into constant `usize`, expression string, or unterminated error.
    let len_str = store.get_property("length");
    let (length, length_expr) = if let Some(s) = len_str {
        match dfdl_core::expr::PropertySyntax::parse(s) {
            // Retain full `{ ... }` expression text for downstream `DfdlProp` / `ExternalExprRefs`.
            dfdl_core::expr::PropertySyntax::Expression(_) => (None, Some(s.to_string())),
            // Unclosed `{` is a static Schema Definition Error regardless of `lengthKind`.
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(
                    unterminated,
                ));
            }
            // Literal value: extract `usize` if valid, otherwise keep `lit` for error reporting or non-explicit fallback.
            dfdl_core::expr::PropertySyntax::Literal(lit) => {
                if let Ok(val) = lit.trim().parse::<usize>() {
                    (Some(val), None)
                } else {
                    (None, Some(lit.to_string()))
                }
            }
        }
    } else {
        (None, None)
    };

    // Guard explicitly against negative integer literals (which fail `usize` parsing silently above).
    if let Some(l_str) = store.get_property("length") {
        if let Ok(val) = l_str.trim().parse::<i64>() {
            if val < 0 {
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: dfdl:length cannot be negative: {}",
                    val
                );
                return Err(DFDLError::sde(dfdl_types::SdeKind::RuntimeSde, &msg));
            }
        }
    }

    // Resolve `lengthUnits` (Compat-mode fallback `"bytes"`; DFDL 1.0 §10 requires explicit definition under `StrictDfdl10`).
    let lu_str = store.resolve_property(parent, "lengthUnits", "bytes");
    let length_units = match lu_str {
        "bits" => LengthUnits::Bits,
        "bytes" => LengthUnits::Bytes,
        "characters" => LengthUnits::Characters,
        other => {
            let msg = alloc::format!(
                "Schema Definition Error: Invalid value '{}' for property 'lengthUnits'. Must be 'bits', 'bytes', or 'characters'.",
                other
            );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Resolve optional `prefixLengthType` descriptor for built-in XSD numeric types.
    // Non-built-in QNames (e.g. `tns:myPrefixType`) are intentionally left as `None` here
    // because `dfdl-schema` resolves user-defined simpleTypes in a later pass (`SF-06`).
    let prefix_length_type = store
        .get_property("prefixLengthType")
        .and_then(|name| PrefixLengthDescriptor::try_for_builtin(name).ok());

    // Resolve whether the binary/text prefix length includes the prefix's own storage size.
    let prefix_includes_prefix_length = match store.resolve_property(
        parent,
        "prefixIncludesPrefixLength",
        "no",
    ) {
        "yes" => true,
        "no" => false,
        other => {
            let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'prefixIncludesPrefixLength'. Must be 'yes' or 'no'.",
                    other
                );
            return Err(DFDLError::sde(
                dfdl_types::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }
    };

    // Parse `length` into `DfdlProp<usize>`; enforce errors only when `lengthKind="explicit"`.
    let length_prop = if let Some(s) = len_str {
        if let Ok(p) = DfdlProp::parse_with(s, |raw| {
            raw.trim().parse::<usize>().map_err(|e| {
                DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &alloc::format!("Invalid length constant '{}': {}", raw, e),
                )
            })
        }) {
            Some(p)
        } else if length_kind == LengthKind::Explicit {
            // Re-run under `Explicit` to surface the exact `SchemaDefinition` parse error.
            Some(DfdlProp::parse_with(s, |raw| {
                raw.trim().parse::<usize>().map_err(|e| {
                    DFDLError::sde(
                        dfdl_types::SdeKind::InvalidPropertyValue,
                        &alloc::format!("Invalid length constant '{}': {}", raw, e),
                    )
                })
            })?)
        } else {
            // Non-explicit length kinds ignore unparseable `length` attributes here.
            None
        }
    } else {
        None
    };

    // Preserve raw expression/literal string if `length_prop` remained `None`.
    let raw_length_expr_unparsed = if length_prop.is_none() {
        length_expr
    } else {
        None
    };

    Ok(LengthProps {
        length_kind,
        length,
        length_prop,
        raw_length_expr_unparsed,
        length_units,
        length_pattern,
        length_pattern_regex: precompiled_lp,
        prefix_length_type,
        prefix_includes_prefix_length,
    })
}
