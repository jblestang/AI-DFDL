//! Pre-resolution facet, base/type conflict, and occurrence-count checks.
//!
//! Normative reference: [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199).

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::{PropertyKey, PropertyScope, PropertyStore};
use dfdl_core::schema::ir::CompiledType;

use crate::compiler::{validate_simple_type_facets, SchemaCompiler};
use crate::xsd_ast::XsdElement;

impl SchemaCompiler<'_> {
    pub(super) fn validate_pre_resolution_facets_and_occurs(
        &self,
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
    ) -> DFDLResult<()> {
        if let CompiledType::Simple(st) = *compiled_type {
            validate_simple_type_facets(st, effective_elem_props, &elem.name.local_name, self.invalid_restriction_policy)?;
        }

        if effective_elem_props.meta().restriction_missing_base {
            let msg = alloc::format!(
                "Schema Definition Error: xs:restriction must specify a 'base' attribute (on element '{}')",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if effective_elem_props.meta().type_and_inline_conflict {
            let msg = alloc::format!(
                "Schema Definition Error: xs:element '{}' cannot specify both 'type' attribute and an inline type definition",
                elem.name.local_name
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }

        if effective_elem_props.meta().xsd_any_uri {
            let obj_kind = elem_scope
                .get_property(PropertyKey::ObjectKind)
                .or_else(|| effective_elem_props.get_property(PropertyKey::ObjectKind));
            if obj_kind == Some("chars") {
                let msg = alloc::format!(
                    "Schema Definition Error: objectKind='chars' is not supported. (on element '{}')",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
            if obj_kind != Some("bytes") {
                let msg = alloc::format!(
                    "Schema Definition Error: Type xs:anyURI requires dfdlx:objectKind='bytes' on element '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        if let Some(max_occ) = elem.max_occurs {
            if elem.min_occurs > max_occ {
                let msg = alloc::format!(
                    "Schema Definition Error: minOccurs ({}) cannot be greater than maxOccurs ({}) on element '{}'",
                    elem.min_occurs,
                    max_occ,
                    elem.name.local_name
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        let is_array = elem.max_occurs.is_none() || elem.max_occurs > Some(1);
        let is_optional_or_array = is_array || elem.min_occurs == 0;
        if is_optional_or_array {
            if let Some(ock) = effective_elem_props.get_property("occursCountKind") {
                match ock {
                    "fixed" => {
                        if elem.max_occurs != Some(elem.min_occurs) {
                            let max_disp = match elem.max_occurs {
                                Some(m) => alloc::format!("{}", m),
                                None => alloc::string::String::from("unbounded"),
                            };
                            let msg = alloc::format!(
                                "Schema Definition Error: occursCountKind='fixed' requires minOccurs ({}) and maxOccurs ({}) to be equal on element '{}'",
                                elem.min_occurs,
                                max_disp,
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    "expression" => {
                        if effective_elem_props.get_property("occursCount").is_none() {
                            let msg = alloc::format!(
                                "Schema Definition Error: occursCountKind='expression' requires dfdl:occursCount to be defined on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                        }
                    }
                    "implicit" | "parsed" => {}
                    "stopValue" => {}
                    _ => {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid occursCountKind '{}' on element '{}'",
                            ock,
                            elem.name.local_name
                        );
                        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                    }
                }
            }
        }

        Ok(())
    }
}
