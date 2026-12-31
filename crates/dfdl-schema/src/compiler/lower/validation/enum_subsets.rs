//! Simple-type enumeration subset validation across restriction chains.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};

use crate::xsd_ast::{XsdSchema, XsdType};


/// Validates that local `xs:enumeration` facets on restricted named simple types are subsets of their base type's enumerations.
///
/// For every named simple type in `schema.named_simple_types` that declares at
/// least one `enumeration` binding, walks up its `XsdType::Complex` base-type
/// restriction chain until it encounters the nearest ancestor simple type that
/// also defines `enumeration` facets, verifying that every derived value
/// appears in the base enumeration set.
///
/// # Arguments
///
/// * `schema` - Lowered schema containing `named_simple_types`.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if:
/// - A circular `simpleType` restriction chain is detected via `visited`.
/// - Any local enumeration value on a derived type is absent from the nearest
///   ancestor simple type that constrains enumerations.
///
/// # Examples
///
/// ```text
/// BaseType:    enumeration = {"A", "B", "C"}
/// DerivedOk:   restriction(BaseType), enumeration = {"A", "C"}       -> Ok
/// DerivedErr:  restriction(BaseType), enumeration = {"A", "Z"}       -> Error ("Z" missing)
/// CyclicA/B:   CyclicA -> CyclicB -> CyclicA                         -> Error (circular)
/// ```
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
pub(crate) fn validate_simple_type_enumeration_subsets(schema: &XsdSchema) -> DFDLResult<()> {
    for st in &schema.named_simple_types {
        let local_enums: Vec<&str> = st
            .local_props
            .bindings()
            .iter()
            .filter(|b| b.key == "enumeration")
            .map(|b| b.value.as_str())
            .collect();
        // Types without local enumeration facets inherit or leave enumerations unconstrained.
        if local_enums.is_empty() {
            continue;
        }
        let mut curr_type = &st.xsd_type;
        let mut curr_ns_bindings = st.local_props.in_scope_namespaces();
        // Track visited `(namespace, local_name)` pairs to reject cyclic `<xs:restriction>` chains.
        let mut visited: BTreeSet<(Option<String>, String)> = BTreeSet::new();
        visited.insert((
            st.name.namespace.as_deref().map(String::from),
            st.name.local_name.clone(),
        ));
        // Walk the base-type restriction chain as long as the base is a named QName (`XsdType::Complex`).
        while let XsdType::Complex(ref base_q) = curr_type {
            let base_ns = dfdl_core::types::resolve_prefix_namespace(
                base_q.prefix.as_deref(),
                base_q.namespace.as_deref(),
                curr_ns_bindings,
            );
            let visit_key = (base_ns.map(String::from), base_q.local_name.clone());
            // Reject cyclic `<xs:simpleType>` restrictions before looping indefinitely.
            if !visited.insert(visit_key) {
                let msg = alloc::format!(
                    "Schema Definition Error: Circular simpleType restriction detected for '{}'",
                    st.name.local_name
                );
                return Err(DFDLError::sde(dfdl_core::SdeKind::CircularReference, &msg));
            }
            if let Some(base_st) = schema.find_named_simple_type(base_ns, &base_q.local_name) {
                let base_enums: Vec<&str> = base_st
                    .local_props
                    .bindings()
                    .iter()
                    .filter(|b| b.key == "enumeration")
                    .map(|b| b.value.as_str())
                    .collect();
                // Stop at the nearest ancestor that declares enumerations; transitive ancestors were checked on their own pass.
                if !base_enums.is_empty() {
                    for local_val in &local_enums {
                        // Exact string equality against the base `<xs:enumeration value="..."/>` list.
                        if !base_enums.contains(local_val) {
                            let msg = alloc::format!(
                                "Schema Definition Error: Local enumerations must be a subset of base enumerations. Value '{}' on type '{}' is not present in base type '{}'",
                                local_val, st.name.local_name, base_q.local_name
                            );
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidFacetRestriction,
                                &msg,
                            ));
                        }
                    }
                    break;
                }
                // Continue climbing when an intermediate restricted simple type adds no enumeration facets.
                curr_type = &base_st.xsd_type;
                curr_ns_bindings = base_st.local_props.in_scope_namespaces();
            } else {
                // Reached a built-in XSD primitive base type not stored in `named_simple_types`.
                break;
            }
        }
    }
    Ok(())
}

