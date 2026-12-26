//! Pre-resolution facet, XSD declaration conflict, `xs:anyURI`, and occurrence-count checks.
//!
//! # Architecture Role
//!
//! First pre-resolution validation pass invoked by `validate_element_pre_resolution` inside
//! `crates::compiler::lower::element::validation::pre_resolution`. Runs directly against the
//! element's `XsdElement` AST node, its `CompiledType`, and raw `PropertyStore` metadata flags
//! before full property inheritance is lowered into `ResolvedProperties`.
//!
//! # Key Invariants
//!
//! - Simple-type constraining facets are validated using `SchemaCompiler::invalid_restriction_policy`.
//! - `xs:anyURI` elements (flagged via `PropertyStoreMeta::xsd_any_uri`) require
//!   `dfdlx:objectKind="bytes"`; `"chars"` and omitted/other values are rejected.
//! - `dfdl:occursCountKind` rules are evaluated only for optional or repeating elements
//!   (`minOccurs == 0`, `maxOccurs > 1`, or `maxOccurs` unbounded / `None`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058) (Simple type restrictions and facets)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Element declarations and occurrence attributes)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and optional elements)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind` and `occursCount`)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Element `type` vs inline type and `restriction/@base`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining facets and `xs:anyURI`)

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_hir::ir::CompiledType;
use dfdl_hir::properties::{PropertyScope, PropertyStore};

use crate::compiler::{validate_simple_type_facets, SchemaCompiler};
use crate::xsd_ast::XsdElement;

/// Pre-resolution static checks for simple-type facets, XSD structural conflicts, and occurrence counts.
impl SchemaCompiler<'_> {
    /// Validates simple-type facets, XSD declaration invariants, `xs:anyURI`, and occurrence bounds.
    ///
    /// Performs six ordered pre-resolution checks on `elem`:
    /// 1. **Simple-type facets**: Delegates to `validate_simple_type_facets` for `CompiledType::Simple`
    ///    using `self.invalid_restriction_policy`.
    /// 2. **Missing restriction base**: Rejects `<xs:restriction>` declarations lacking a `base` attribute.
    /// 3. **Type vs. inline conflict**: Rejects `<xs:element>` declarations specifying both `type="..."`
    ///    and an inline `<xs:simpleType>` or `<xs:complexType>` definition.
    /// 4. **`xs:anyURI` object kind**: When `xsd_any_uri` is flagged, enforces `dfdlx:objectKind="bytes"`
    ///    and explicitly rejects `objectKind="chars"`.
    /// 5. **Occurrence bounds**: Ensures `elem.min_occurs <= max_occ` whenever `elem.max_occurs` is
    ///    bounded (`Some(max_occ)`).
    /// 6. **`occursCountKind` consistency**: For optional or repeating elements (`min_occurs == 0`,
    ///    `max_occurs > Some(1)`, or `max_occurs.is_none()`), checks `"fixed"` equality, `"expression"`
    ///    requiring `dfdl:occursCount`, `"implicit"`/`"parsed"`/`"stopValue"` validity, and rejects
    ///    unknown `occursCountKind` values.
    ///
    /// # Arguments
    ///
    /// * `&self` - Compiler context providing `invalid_restriction_policy`.
    /// * `elem` - Parsed `<xs:element>` AST node providing `name`, `min_occurs`, and `max_occurs`
    ///   (`None` represents `maxOccurs="unbounded"`).
    /// * `compiled_type` - Pre-resolved `CompiledType` used to dispatch simple-type facet checks.
    /// * `effective_elem_props` - Merged effective `PropertyStore` and `PropertyStoreMeta` flags.
    /// * `elem_scope` - Lexical `PropertyScope` chain checked first when resolving `PropertyKey::ObjectKind`.
    ///
    /// # Returns
    ///
    /// `Ok(())` when all facet, structural, `xs:anyURI`, and occurrence checks pass.
    ///
    /// # Errors
    ///
    /// Returns `Err(DFDLError)` with `DFDLErrorKind::SchemaDefinition` on any invalid facet,
    /// missing `restriction/@base`, conflicting `type`/inline definition, invalid `xs:anyURI`
    /// `objectKind`, `minOccurs > maxOccurs`, or invalid/inconsistent `occursCountKind`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059)
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199)
    pub(super) fn validate_pre_resolution_facets_and_occurs(
        &self,
        elem: &XsdElement,
        compiled_type: &CompiledType,
        effective_elem_props: &PropertyStore,
        elem_scope: &PropertyScope<'_>,
    ) -> DFDLResult<()> {
        // Validate XSD constraining facets for simple-type elements under the configured restriction policy.
        if let CompiledType::Simple(st) = *compiled_type {
            validate_simple_type_facets(
                st,
                effective_elem_props,
                &elem.name.local_name,
                self.invalid_restriction_policy,
            )?;
        }

        // Reject `<xs:restriction>` definitions whose `base` attribute was omitted during parsing.
        if effective_elem_props.meta().restriction_missing_base {
            let msg = alloc::format!(
                "Schema Definition Error: xs:restriction must specify a 'base' attribute (on element '{}')",
                elem.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidFacetRestriction,
                &msg,
            ));
        }

        // Reject elements that declare both a `type` attribute and an inline anonymous type child.
        if effective_elem_props.meta().type_and_inline_conflict {
            let msg = alloc::format!(
                "Schema Definition Error: xs:element '{}' cannot specify both 'type' attribute and an inline type definition",
                elem.name.local_name
            );
            return Err(DFDLError::sde(
                dfdl_core::SdeKind::InvalidPropertyValue,
                &msg,
            ));
        }

        // `xs:anyURI` uses Daffodil's `dfdlx:objectKind="bytes"` extension and does not support `"chars"`.
        if effective_elem_props.meta().xsd_any_uri {
            // Check lexical `elem_scope` before falling back to `effective_elem_props`.
            let obj_kind = elem_scope
                .get_property(PropertyKey::ObjectKind)
                .or_else(|| effective_elem_props.get_property(PropertyKey::ObjectKind));
            if obj_kind == Some("chars") {
                let msg = alloc::format!(
                    "Schema Definition Error: objectKind='chars' is not supported. (on element '{}')",
                    elem.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
            if obj_kind != Some("bytes") {
                let msg = alloc::format!(
                    "Schema Definition Error: Type xs:anyURI requires dfdlx:objectKind='bytes' on element '{}'",
                    elem.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }

        // Validate `minOccurs <= maxOccurs`; `None` denotes `unbounded`, which is always valid.
        if let Some(max_occ) = elem.max_occurs {
            if elem.min_occurs > max_occ {
                let msg = alloc::format!(
                    "Schema Definition Error: minOccurs ({}) cannot be greater than maxOccurs ({}) on element '{}'",
                    elem.min_occurs,
                    max_occ,
                    elem.name.local_name
                );
                return Err(DFDLError::sde(
                    dfdl_core::SdeKind::InvalidPropertyValue,
                    &msg,
                ));
            }
        }

        // An element is an array if unbounded (`None`) or `maxOccurs > 1`; optional if `minOccurs == 0`.
        let is_array = elem.max_occurs.is_none() || elem.max_occurs > Some(1);
        let is_optional_or_array = is_array || elem.min_occurs == 0;
        // `dfdl:occursCountKind` constraints apply only to optional or repeating elements.
        if is_optional_or_array {
            if let Some(ock) = effective_elem_props.get_property("occursCountKind") {
                match ock {
                    // `"fixed"` requires a bounded exact count where `minOccurs == maxOccurs`.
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
                            return Err(DFDLError::sde(
                                dfdl_core::SdeKind::InvalidPropertyValue,
                                &msg,
                            ));
                        }
                    }
                    // `"expression"` requires an accompanying `dfdl:occursCount` expression property.
                    "expression" => {
                        if effective_elem_props.get_property("occursCount").is_none() {
                            let msg = alloc::format!(
                                "Schema Definition Error: occursCountKind='expression' requires dfdl:occursCount to be defined on element '{}'",
                                elem.name.local_name
                            );
                            return Err(DFDLError::sde(dfdl_core::SdeKind::ExpressionSyntax, &msg));
                        }
                    }
                    // `"implicit"`, `"parsed"`, and `"stopValue"` need no extra pre-resolution properties here.
                    "implicit" | "parsed" => {}
                    "stopValue" => {}
                    // Reject any unrecognized `dfdl:occursCountKind` enumeration value.
                    _ => {
                        let msg = alloc::format!(
                            "Schema Definition Error: Invalid occursCountKind '{}' on element '{}'",
                            ock,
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

        Ok(())
    }
}
