//! Utility and evaluation functions for DFDL property lowering and type coercions.
//!
//! Normative reference: [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057), [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095).

use alloc::string::String;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::expr::PropertyStore;
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::types::QName;

/// Rejects duplicate `setVariable` or `newVariableInstance` declarations sharing a variable QName
/// across combined component layers (OGF DFDL v1.0 §8.3, §7.8).
pub(in crate::compiler::lower) fn check_var_distinctness(
    a: &PropertyStore,
    b: &PropertyStore,
) -> DFDLResult<()> {
    for (qa, _) in a.set_variables() {
        if b.set_variables()
            .iter()
            .any(|(qb, _)| qa.namespace == qb.namespace && qa.local_name == qb.local_name)
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: Variables set by setVariable must be distinct at the same location: {}",
                    qa.local_name
                ),
            ));
        }
    }
    for (qa, _) in a.new_variable_instances() {
        if b.new_variable_instances()
            .iter()
            .any(|(qb, _)| qa.namespace == qb.namespace && qa.local_name == qb.local_name)
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: newVariableInstances must all be distinct within the same scope: {}",
                    qa.local_name
                ),
            ));
        }
    }
    Ok(())
}

/// Parses an XSD `default` / `fixed` attribute value on an element declaration.
/// Unlike `parse_default_value` (used for DFDL variable defaults), `{...}` is never
/// evaluated as an expression and `xs:string` whitespace is preserved verbatim.
pub(crate) fn parse_element_default_value(
    val_str: &str,
    simple_type: DfdlSimpleType,
) -> Option<DfdlValue> {
    if simple_type == DfdlSimpleType::String {
        return Some(DfdlValue::String(String::from(val_str)));
    }
    let fallback_val = DfdlValue::String(String::from(val_str));
    simple_type.coerce_value(&fallback_val)
}

pub(crate) fn parse_default_value(
    val_str: &str,
    simple_type: DfdlSimpleType,
    vmap: Option<&VariableMap>,
) -> Option<DfdlValue> {
    match dfdl_core::expr::PropertySyntax::parse(val_str) {
        dfdl_core::expr::PropertySyntax::Expression(body) => {
            if let Ok(ast) = dfdl_core::expr::parse_expr(body) {
                let root_path = dfdl_core::types::InfosetPath::root();
                let mut ctx = dfdl_core::expr::ExprContext::with_variable_map(
                    None,
                    &root_path,
                    &[],
                    vmap,
                );
                if let Ok(val) = dfdl_core::expr::eval_expr(&ast, &mut ctx) {
                    if let Some(coerced) = simple_type.coerce_value(&val) {
                        return Some(coerced);
                    }
                }
            }
            None
        }
        dfdl_core::expr::PropertySyntax::Literal(lit) => {
            let fallback_val = DfdlValue::String(String::from(lit.trim()));
            simple_type.coerce_value(&fallback_val)
        }
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(_) => None,
    }
}

/// Returns whether the given layer transform name is a supported/registered DFDL layer.
///
/// Supported layers include official Daffodil standard extension layers
/// (byte swapping, line folding, base64, AIS payload armoring, IPv4 checksum,
/// check digit, boundary mark, gzip) and test suite layers (bomb out layer, simple test layers,
/// all types layer).
#[must_use]
pub fn is_known_layer(layer_name: &str) -> bool {
    let parsed = QName::parse(layer_name);
    let clean = parsed.local_name.as_str();
    dfdl_core::kernel::layer::is_known_layer(clean)
}

/// Derives the `parent_props` passed to child components under DFDL §8.1 lexical scoping:
/// preserves the enclosing schema default format (`parent_props`), document-key / namespace
/// metadata, structural `is_hidden` / `hiddenGroupRef` / `parseUnparsePolicy` propagation, and
/// (for separated sequences) the immediate enclosing `separator` for escape-conflict validation
/// — without leaking local component format properties (`encoding`, `byteOrder`, `ignoreCase`,
/// `length`, etc.).
pub(super) fn lexical_child_parent_props(
    parent_props: &dfdl_core::expr::PropertyStore,
    local_props: &dfdl_core::expr::PropertyStore,
    enclosing_separator: Option<&str>,
) -> dfdl_core::expr::PropertyStore {
    let mut out = parent_props.clone();
    if let Some(ref dk) = local_props.meta().doc_key {
        out.meta_mut().doc_key = Some(dk.clone());
    }
    if let Some(ref tns) = local_props.meta().target_ns {
        out.meta_mut().target_ns = Some(tns.clone());
    }
    for meta_key in [
        "hiddenGroupRef",
        "hidden",
        "is_hidden_group",
        "is_hidden",
        "parseUnparsePolicy",
    ] {
        if let Some(val) = local_props.get_property(meta_key) {
            let _ = out.set_property(meta_key, val);
        }
    }
    if !local_props.in_scope_namespaces().is_empty() {
        out.update_namespaces(local_props.in_scope_namespaces());
    }
    if let Some(sep) = enclosing_separator {
        let _ = out.set_property("separator", sep);
    } else {
        out.remove_property("separator");
    }
    out
}

/// Extracts only non-format structural parent context (`hiddenGroupRef`, `hidden`,
/// `is_hidden_group`, `is_hidden`, `parseUnparsePolicy`, and `in_scope_namespaces`)
/// for `to_resolved_properties_with_limits` without leaking `separator` or any
/// DFDL formatting property into descendant resolution.
pub(super) fn structural_parent_context(
    parent_props: &dfdl_core::expr::PropertyStore,
) -> dfdl_core::expr::PropertyStore {
    let mut ctx = dfdl_core::expr::PropertyStore::new();
    for key in [
        "hiddenGroupRef",
        "hidden",
        "is_hidden_group",
        "is_hidden",
        "parseUnparsePolicy",
    ] {
        if let Some(val) = parent_props.get_property(key) {
            let _ = ctx.set_property(key, val);
        }
    }
    if !parent_props.in_scope_namespaces().is_empty() {
        ctx.update_namespaces(parent_props.in_scope_namespaces());
    }
    ctx
}
