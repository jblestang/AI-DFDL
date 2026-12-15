//! DFDL §12.3: Length Calculation Properties (`lengthKind`, `length`, `lengthUnits`, `lengthPattern`, `prefixLengthType`).
//!
//! Normative reference: [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150), [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157).

use alloc::string::{String, ToString};
use alloc::sync::Arc;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::schema::ir::{DfdlProp, LengthKind, LengthUnits, PrefixLengthDescriptor};

use super::super::store::PropertyStore;

/// Intermediate resolved properties for §12.3 Length Calculation.
pub(super) struct LengthProps {
    pub length_kind: LengthKind,
    pub length: Option<usize>,
    pub length_prop: Option<DfdlProp<usize>>,
    pub raw_length_expr_unparsed: Option<String>,
    pub length_units: LengthUnits,
    pub length_pattern: Option<String>,
    pub length_pattern_regex: Option<Arc<crate::pattern::DfdlRegex>>,
    pub prefix_length_type: Option<PrefixLengthDescriptor>,
    pub prefix_includes_prefix_length: bool,
}

/// Resolves §12.3 length calculation properties.
pub(super) fn resolve_length(
    store: &PropertyStore,
    parent: Option<&PropertyStore>,
) -> DFDLResult<LengthProps> {
    let default_lk = if store.get_property("length").is_some() {
        "explicit"
    } else {
        "implicit"
    };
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
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let length_pattern = store.get_property("lengthPattern").map(String::from);

    let mut precompiled_lp: Option<Arc<crate::pattern::DfdlRegex>> = None;
    if length_kind == LengthKind::Pattern {
        let lp_str = length_pattern.as_deref().unwrap_or("");
        if lp_str.is_empty() {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                "dfdl:lengthPattern property missing when lengthKind='pattern'",
            ));
        }
        match crate::pattern::DfdlRegex::new(lp_str) {
            Ok(re) => precompiled_lp = Some(Arc::new(re)),
            Err(e) => {
                let msg = alloc::format!(
                    "Schema Definition Error: InvalidRegex: '{}' is not a valid regular expression: {}",
                    lp_str, e
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    } else if let Some(ref lp_str) = length_pattern {
        if !lp_str.is_empty() {
            if let Ok(re) = crate::pattern::DfdlRegex::new(lp_str) {
                precompiled_lp = Some(Arc::new(re));
            }
        }
    }

    let len_str = store.get_property("length");
    let (length, length_expr) = if let Some(s) = len_str {
        match crate::expr::PropertySyntax::parse(s) {
            crate::expr::PropertySyntax::Expression(_) => (None, Some(s.to_string())),
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                return Err(crate::expr::PropertySyntax::unterminated_error(unterminated));
            }
            crate::expr::PropertySyntax::Literal(lit) => {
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

    if let Some(l_str) = store.get_property("length") {
        if let Ok(val) = l_str.trim().parse::<i64>() {
            if val < 0 {
                let msg = alloc::format!(
                    "Runtime Schema Definition Error: dfdl:length cannot be negative: {}",
                    val
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }
    }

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
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    };

    let prefix_length_type = store
        .get_property("prefixLengthType")
        .map(PrefixLengthDescriptor::for_builtin);

    let prefix_includes_prefix_length =
        match store.resolve_property(parent, "prefixIncludesPrefixLength", "no") {
            "yes" => true,
            "no" => false,
            other => {
                let msg = alloc::format!(
                    "Schema Definition Error: Invalid value '{}' for property 'prefixIncludesPrefixLength'. Must be 'yes' or 'no'.",
                    other
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        };

    let length_prop = if let Some(s) = len_str {
        if let Ok(p) = DfdlProp::parse_with(s, |raw| {
            raw.trim().parse::<usize>().map_err(|e| {
                DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &alloc::format!("Invalid length constant '{}': {}", raw, e),
                )
            })
        }) {
            Some(p)
        } else if length_kind == LengthKind::Explicit {
            Some(DfdlProp::parse_with(s, |raw| {
                raw.trim().parse::<usize>().map_err(|e| {
                    DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!("Invalid length constant '{}': {}", raw, e),
                    )
                })
            })?)
        } else {
            None
        }
    } else {
        None
    };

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
