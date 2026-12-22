//! Utility and evaluation functions for DFDL property lowering and type coercions.
//!
//! This module sits inside the `dfdl-schema` compiler lowering pass (`compiler::lower`) and
//! provides shared, stateless helpers used when lowering parsed XSD/DFDL schema components into
//! compiled intermediate representation (IR) terms and resolved property sets:
//!
//! 1. **Variable distinctness validation (`check_var_distinctness`)**: Enforces the DFDL schema
//!    definition rule that multiple `dfdl:setVariable` or `dfdl:newVariableInstance` statements
//!    active at the same combined schema component location must not target the same variable
//!    `QName`.
//! 2. **Default and fixed value coercion (`parse_element_default_value`, `parse_default_value`)**:
//!    Converts raw schema attribute text into typed `DfdlValue` instances while preserving the
//!    normative distinction between XSD `default`/`fixed` element attributes (always literal,
//!    preserving `xs:string` whitespace and never evaluating `{...}`) and DFDL variable
//!    `defaultValue` attributes (which allow `{ expr }` evaluation and `{{` escape unwrapping).
//! 3. **Layer registry lookup (`is_known_layer`)**: Resolves optional namespace prefixes via
//!    `QName::parse` and delegates to the core layer registry in `dfdl-core`.
//! 4. **Lexical and structural parent-context propagation (`lexical_child_parent_props`,
//!    `structural_parent_context`)**: Constructs the `PropertyStore` passed down to child terms
//!    and property-resolution calls without leaking non-inherited DFDL formatting properties
//!    (such as `encoding`, `byteOrder`, `ignoreCase`, or `length`) across lexical boundaries.
//!
//! # Key Invariants
//! - All helpers are pure functions over their inputs; none mutate schema-global state.
//! - XSD element `default` and `fixed` attributes are never parsed as DFDL expressions.
//! - Structural propagation forwards only `hiddenGroupRef`, `hidden`, `is_hidden_group`,
//!   `is_hidden`, `parseUnparsePolicy`, in-scope XML namespace bindings, and (only for
//!   `lexical_child_parent_props`) `doc_key`, `target_ns`, and the immediate enclosing
//!   `separator`.
//!
//! # Normative References
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (XSD simple types)
//! - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (Property syntax and QNames)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Expression delimiters and `{{` escaping)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL annotations and variable statements)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping rules for DFDL properties)
//! - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Element `default` and `fixed` values)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer extension transforms)

use alloc::string::String;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::variables::VariableMap;
use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_core::types::QName;
use dfdl_hir::properties::PropertyStore;

/// Rejects duplicate `dfdl:setVariable` or `dfdl:newVariableInstance` declarations sharing a
/// variable `QName` across two combined component property layers.
///
/// When lowering an element declaration with a type reference, a global element reference, or a
/// sequence/group reference, DFDL combines annotation statements from multiple schema locations
/// (for example, element + simpleType or group reference + referenced group). Multiple
/// `setVariable` or `newVariableInstance` annotations targeting the same variable `(namespace,
/// local_name)` at the same effective component location are a Schema Definition Error.
///
/// # Arguments
/// * `a` - First `PropertyStore` layer (typically the local or referencing component's properties).
/// * `b` - Second `PropertyStore` layer (typically the referenced type, global element, or group).
///
/// # Returns
/// `Ok(())` when the `set_variables` and `new_variable_instances` sets of `a` and `b` are
/// pairwise disjoint by `(namespace, local_name)`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if any variable `QName` appears in `set_variables`
/// of both `a` and `b`, or in `new_variable_instances` of both `a` and `b`.
///
/// # Normative References
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (Statement annotations on components)
/// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Combining properties across schema components)
pub(in crate::compiler::lower) fn check_var_distinctness(
    a: &PropertyStore,
    b: &PropertyStore,
) -> DFDLResult<()> {
    // Verify that `dfdl:setVariable` annotations do not collide across the two layers.
    // QNames are compared by resolved `(namespace, local_name)` rather than raw prefix.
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
    // Verify that `dfdl:newVariableInstance` annotations do not collide in the same scope.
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

/// Parses an XSD `default` or `fixed` attribute value on an `<xs:element>` declaration into a
/// typed `DfdlValue`.
///
/// Unlike `parse_default_value` (which is used for `dfdl:defineVariable` defaults and supports
/// `{ expr }` evaluation), XSD `default` and `fixed` attributes are strictly literal XML Schema
/// lexical values: `{...}` is never evaluated as a DFDL expression, and for `xs:string`
/// (`DfdlSimpleType::String`) the attribute text including leading/trailing whitespace is
/// preserved verbatim.
///
/// # Arguments
/// * `val_str` - Raw attribute string from XSD `default="..."` or `fixed="..."`.
/// * `simple_type` - Target `DfdlSimpleType` of the element declaration.
///
/// # Returns
/// `Some(DfdlValue)` when `val_str` is valid for `simple_type` (always `Some` for
/// `DfdlSimpleType::String`), or `None` if `DfdlSimpleType::coerce_value` cannot parse `val_str`
/// into `simple_type`.
///
/// # Normative References
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Supported XSD simple types)
/// - [DFDL 1.0 §9.4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570123) (Element defaults and fixed values)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Simple type lexical representations)
pub(crate) fn parse_element_default_value(
    val_str: &str,
    simple_type: DfdlSimpleType,
) -> Option<DfdlValue> {
    // Fast-path `xs:string`: preserve exact characters and whitespace without invoking coercion.
    if simple_type == DfdlSimpleType::String {
        return Some(DfdlValue::String(String::from(val_str)));
    }
    // For all non-string XSD simple types, wrap as `DfdlValue::String` and delegate lexical
    // parsing/range checks to `DfdlSimpleType::coerce_value`.
    let fallback_val = DfdlValue::String(String::from(val_str));
    simple_type.coerce_value(&fallback_val)
}

/// Parses and optionally evaluates a DFDL `defaultValue` attribute string (such as on
/// `dfdl:defineVariable`) into a typed `DfdlValue`.
///
/// Uses `dfdl_core::expr::PropertySyntax::parse` to classify `val_str`:
/// - `{ expr }` (`PropertySyntax::Expression`): parses and evaluates the XPath 2.0 / DFDL
///   expression against an `ExprContext` anchored at `InfosetPath::root()` with the supplied
///   `VariableMap`, then coerces the resulting `DfdlValue` to `simple_type`.
/// - Literal (`PropertySyntax::Literal`, including `{{`-escaped leading braces): trims
///   surrounding whitespace and coerces the literal string to `simple_type`.
/// - Unterminated (`PropertySyntax::UnterminatedExpression`): returns `None`.
///
/// # Arguments
/// * `val_str` - Raw `defaultValue` string from the DFDL variable definition.
/// * `simple_type` - Declared `DfdlSimpleType` of the variable.
/// * `vmap` - Optional `VariableMap` containing previously resolved variable defaults for
///   cross-variable default expressions during iterative variable resolution.
///
/// # Returns
/// `Some(DfdlValue)` if parsing/evaluation (when applicable) and coercion to `simple_type`
/// succeed; otherwise `None` (for example, when a referenced variable is not yet resolved in
/// `vmap`, the expression syntax is invalid or unterminated, or type coercion fails).
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Expression syntax and `{{` escaping)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (Unterminated expression error rule)
/// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:defineVariable` default values)
/// - [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233) (DFDL Expression Language)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Expression evaluation semantics)
#[cfg(test)]
pub(crate) fn parse_default_value(
    val_str: &str,
    simple_type: DfdlSimpleType,
    vmap: Option<&VariableMap>,
) -> Option<DfdlValue> {
    parse_default_value_with_namespaces(val_str, simple_type, vmap, &[])
}

/// Evaluates a `dfdl:defineVariable` default literal or `{ expr }` using the declaring
/// document's in-scope XML namespace bindings (`AUD-018`).
pub(crate) fn parse_default_value_with_namespaces(
    val_str: &str,
    simple_type: DfdlSimpleType,
    vmap: Option<&VariableMap>,
    namespaces: &[(String, String)],
) -> Option<DfdlValue> {
    match dfdl_core::expr::PropertySyntax::parse(val_str) {
        // `{ expr }`: parse AST and evaluate with root infoset context (no infoset node exists
        // at schema compile time, only previously defined variables in `vmap`).
        dfdl_core::expr::PropertySyntax::Expression(body) => {
            if let Ok(ast) = dfdl_core::expr::parse_expr(body) {
                let root_path = dfdl_core::types::InfosetPath::root();
                let mut ctx =
                    dfdl_expression::ExprContext::with_variable_map(None, &root_path, &[], vmap)
                        .with_namespaces(namespaces);
                if let Ok(val) = dfdl_expression::eval_expr(&ast, &mut ctx) {
                    // Coerce the evaluated expression result to the variable's declared type.
                    if let Some(coerced) = simple_type.coerce_value(&val) {
                        return Some(coerced);
                    }
                }
            }
            // Parsing, evaluation, or type coercion failed (or a referenced variable is pending).
            None
        }
        // Plain literal or `{{`-unescaped literal: trim whitespace and coerce to `simple_type`.
        dfdl_core::expr::PropertySyntax::Literal(lit) => {
            let fallback_val = DfdlValue::String(String::from(lit.trim()));
            simple_type.coerce_value(&fallback_val)
        }
        // Unclosed `{` cannot form a valid literal or expression.
        dfdl_core::expr::PropertySyntax::UnterminatedExpression(_) => None,
    }
}

/// Returns whether the given `dfdlx:layerTransform` name refers to a registered DFDL layer.
///
/// Strips any optional XML namespace prefix via `QName::parse` and checks the `local_name`
/// against `dfdl_core::kernel::layer::is_known_layer`. Supported layers include official
/// Daffodil standard extension layers (byte swapping, line folding, base64, AIS payload
/// armoring, IPv4 checksum, check digit, boundary mark, gzip) and test suite layers (bomb out
/// layer, simple test layers, all types layer).
///
/// # Arguments
/// * `layer_name` - Raw layer transform identifier (prefixed `QName` such as `"tns:gzip"` or
///   unprefixed local name such as `"base64_MIME"`).
///
/// # Returns
/// `true` if the parsed local name is registered in the global `dfdl-core` layer registry;
/// `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570069) (QName syntax)
/// - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Daffodil layer extension framework)
#[must_use]
pub fn is_known_layer(layer_name: &str) -> bool {
    // Strip any namespace prefix so lookup matches the registered layer's local name.
    let parsed = QName::parse(layer_name);
    let clean = parsed.local_name.as_str();
    dfdl_core::kernel::layer::is_known_layer(clean)
}

/// Derives the `parent_props` `PropertyStore` passed down to child components under DFDL
/// lexical scoping.
///
/// Starts from `parent_props` (carrying the enclosing schema's default format and outer
/// structural context) and selectively overlays only non-format metadata and structural
/// propagation properties from `local_props`:
/// - Metadata: `doc_key` and `target_ns` (when present on `local_props`).
/// - Structural properties: `hiddenGroupRef`, `hidden`, `is_hidden_group`, `is_hidden`, and
///   `parseUnparsePolicy`.
/// - Namespace bindings: merges `local_props.in_scope_namespaces()` if non-empty.
/// - Immediate separator: sets `separator` to `enclosing_separator` when `Some`, or removes any
///   inherited `separator` when `None`, so child components can perform escape-conflict checks
///   only against their immediate enclosing separated sequence without leaking outer separators
///   or local format properties (`encoding`, `byteOrder`, `ignoreCase`, `length`, etc.).
///
/// # Arguments
/// * `parent_props` - Enclosing lexical parent `PropertyStore` (schema default format plus
///   outer structural state).
/// * `local_props` - Effective or local `PropertyStore` of the current element, sequence, or
///   choice being lowered.
/// * `enclosing_separator` - `Some(sep)` if the current component is a separated sequence whose
///   immediate children need the enclosing `separator` for delimiter/escape validation; `None`
///   otherwise.
///
/// # Returns
/// A new `PropertyStore` suitable as `parent_props` when lowering direct children.
///
/// # Normative References
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Lexical scoping of DFDL properties)
/// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Non-inheritance of local format properties)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden groups)
pub(super) fn lexical_child_parent_props(
    parent_props: &dfdl_hir::properties::PropertyStore,
    local_props: &dfdl_hir::properties::PropertyStore,
    enclosing_separator: Option<&str>,
) -> dfdl_hir::properties::PropertyStore {
    let mut out = parent_props.clone();
    // Propagate source document key and target namespace metadata when defined locally.
    if let Some(ref dk) = local_props.meta().doc_key {
        out.meta_mut().doc_key = Some(dk.clone());
    }
    if let Some(ref tns) = local_props.meta().target_ns {
        out.meta_mut().target_ns = Some(tns.clone());
    }
    // Forward only structural / policy flags that apply lexically to descendant components,
    // deliberately skipping representation properties such as `encoding` or `byteOrder`.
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
    // Merge any new XML namespace prefix bindings declared on the current component.
    if !local_props.in_scope_namespaces().is_empty() {
        out.update_namespaces(local_props.in_scope_namespaces());
    }
    // Replace or clear `separator` so only an immediate separated sequence exposes its separator
    // to direct children for escape-scheme conflict validation.
    if let Some(sep) = enclosing_separator {
        let _ = out.set_property("separator", sep);
    } else {
        out.remove_property("separator");
    }
    out
}

/// Extracts only non-format structural parent context for
/// `PropertyStore::to_resolved_properties_with_limits` without leaking `separator` or any
/// DFDL formatting property into descendant property resolution.
///
/// Copies only `hiddenGroupRef`, `hidden`, `is_hidden_group`, `is_hidden`,
/// `parseUnparsePolicy`, and non-empty `in_scope_namespaces` from `parent_props` into a fresh
/// `PropertyStore`. Used when resolving an element, sequence, choice, or restriction facet
/// against its own format properties while still preserving hidden-group ancestry and namespace
/// context for expression compilation.
///
/// # Arguments
/// * `parent_props` - Enclosing `PropertyStore` from the parent lowering frame.
///
/// # Returns
/// A minimal `PropertyStore` containing only structural/namespace context and zero format
/// properties.
///
/// # Normative References
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping rules)
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden group propagation)
pub(super) fn structural_parent_context(
    parent_props: &dfdl_hir::properties::PropertyStore,
) -> dfdl_hir::properties::PropertyStore {
    let mut ctx = dfdl_hir::properties::PropertyStore::new();
    // Copy structural flags without carrying over any format property or `separator`.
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
    // Preserve in-scope XML namespaces for QName / XPath resolution on the child component.
    if !parent_props.in_scope_namespaces().is_empty() {
        ctx.update_namespaces(parent_props.in_scope_namespaces());
    }
    ctx
}
