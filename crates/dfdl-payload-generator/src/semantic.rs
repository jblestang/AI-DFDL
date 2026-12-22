//! Semantic anomaly injector for DFDL payloads.
//!
//! Generates payloads that violate logical schema rules and data contracts
//! while keeping the physical wire framing valid so a parser reaches schema
//! validation rather than failing during syntactic framing:
//! - Out-of-bounds facet constraints (`minInclusive`, `maxInclusive`, `totalDigits`)
//! - Disallowed enumeration values (`xs:enumeration`)
//! - Unmatched choice dispatch keys (`dfdl:choiceDispatchKey`)
//! - Failed DFDL assertions (`dfdl:assert`)
//! - Type and lexical pattern violations
//!
//! # Architecture & Key Invariants
//!
//! Unlike syntactic mutations in `syntax.rs` (which corrupt serialized bytes),
//! `SemanticAnomalyInjector` mutates an in-memory `InfosetDocument` prior to
//! unparsing. Key invariants:
//! - Element lookup matches `element.name.local_name` (namespace-agnostic) in
//!   depth-first pre-order, stopping at the first match.
//! - When `target_name` is absent from the Infoset tree, `apply` falls back to
//!   mutating the first leaf element with `DfdlValue::UnsignedByte(250)`.
//! - Existing `ElementState::Value` variants are preserved via best-effort
//!   coercion (for example, parsing numeric strings or narrowing `Long` values)
//!   so the unparser still emits the expected physical field width.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (DFDL Information Set)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Types and Facets)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` and `dfdl:discriminator`)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Calculated Values and Expressions)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets)

use dfdl_core::infoset::state::ElementState;
use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::infoset::value::DfdlValue;

/// Specific category of semantic mutation to apply to an `InfosetDocument`.
///
/// Each variant targets an element by XML local name and supplies an invalid
/// `DfdlValue` (or lexical string) designed to parse cleanly at the physical
/// layer while failing XML Schema facet checks, fixed-value invariants, or
/// `dfdl:assert` expressions.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Types and Facets)
/// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:enumeration`, `minInclusive`, `maxInclusive`)
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticAnomaly {
    /// Injects a value that violates an `xs:enumeration` facet.
    ///
    /// When the targeted element currently holds an unsigned integer
    /// `DfdlValue`, `mutate_element_value` attempts to parse `invalid_value`
    /// as that integer type before falling back to `DfdlValue::String`.
    WrongEnum {
        /// Local name (without namespace prefix) of the target Infoset element.
        target_name: String,
        /// Lexical enumeration value outside the schema's allowed value set.
        invalid_value: String,
    },
    /// Injects a numeric or string value that exceeds or falls below min/max facets.
    FacetOutOfBounds {
        /// Local name (without namespace prefix) of the target Infoset element.
        target_name: String,
        /// Out-of-bounds `DfdlValue` violating range, length, or digit facets.
        invalid_value: DfdlValue,
    },
    /// Injects an invalid value for an expected constant or `fixed` field.
    ///
    /// `expected_value` is retained for diagnostic reporting and test
    /// metadata; only `invalid_value` is written into the Infoset tree.
    WrongConstantValue {
        /// Local name (without namespace prefix) of the target Infoset element.
        target_name: String,
        /// Expected constant value declared by the schema (metadata only).
        expected_value: DfdlValue,
        /// Corrupted value written to violate the constant or `fixed` constraint.
        invalid_value: DfdlValue,
    },
    /// Injects a value that triggers a `dfdl:assert` expression failure.
    FailedAssert {
        /// Local name (without namespace prefix) of the target Infoset element.
        target_name: String,
        /// Value causing the schema's `dfdl:assert` test expression to evaluate to false.
        failing_value: DfdlValue,
    },
}

/// Stateless mutator that injects semantic anomalies into an `InfosetDocument`.
///
/// Used both for dedicated semantic test generation (`apply`) and for
/// pre-unparse discriminator tampering (`mutate_element_value`) when building
/// `SyntaxAnomaly::WrongDispatchKey` payloads.
pub struct SemanticAnomalyInjector;

impl SemanticAnomalyInjector {
    /// Mutates an `InfosetDocument` in-place according to the specified semantic anomaly.
    ///
    /// Searches the Infoset tree for the anomaly's `target_name` and replaces
    /// its value while preserving numeric storage width where possible. If no
    /// element matches `target_name`, falls back to mutating the first leaf
    /// element with `DfdlValue::UnsignedByte(250)`.
    ///
    /// # Arguments
    ///
    /// * `doc` - Mutable `InfosetDocument` constructed from a valid schema tree.
    /// * `anomaly` - Semantic violation descriptor naming the target element and payload value.
    ///
    /// # Returns
    ///
    /// `false` if `doc.root` is `None`; otherwise `true` (even when `target_name`
    /// is absent and the fallback leaf mutation runs).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (DFDL Information Set)
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Types and Facets)
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
    pub fn apply(doc: &mut InfosetDocument, anomaly: &SemanticAnomaly) -> bool {
        // An empty document without a root element cannot hold any Infoset nodes to mutate.
        let Some(ref mut root) = doc.root else {
            return false;
        };

        // Dispatch by anomaly kind to update the named target element in depth-first order.
        let applied = match anomaly {
            SemanticAnomaly::WrongEnum {
                target_name,
                invalid_value,
            } => Self::mutate_element_value(
                root,
                target_name,
                DfdlValue::String(invalid_value.clone()),
            ),

            SemanticAnomaly::FacetOutOfBounds {
                target_name,
                invalid_value,
            } => Self::mutate_element_value(root, target_name, invalid_value.clone()),

            SemanticAnomaly::WrongConstantValue {
                target_name,
                invalid_value,
                ..
            } => Self::mutate_element_value(root, target_name, invalid_value.clone()),

            SemanticAnomaly::FailedAssert {
                target_name,
                failing_value,
            } => Self::mutate_element_value(root, target_name, failing_value.clone()),
        };

        // Fall back to a sentinel leaf mutation when the schema lacks the requested target name.
        if !applied {
            Self::mutate_first_leaf(root, DfdlValue::UnsignedByte(250));
        }
        true
    }

    /// Mutates the first leaf element encountered in depth-first pre-order traversal.
    ///
    /// A node is treated as a leaf when `element.children` is empty. If the leaf
    /// currently holds an `ElementState::Value`, an `UnsignedByte` replacement
    /// is widened to match `UnsignedShort`, `UnsignedInt`, or `Float` so the
    /// unparser preserves the original physical bit/byte width.
    ///
    /// # Arguments
    ///
    /// * `element` - Root of the Infoset subtree to search.
    /// * `new_val` - Fallback `DfdlValue` to inject into the first leaf.
    ///
    /// # Returns
    ///
    /// `true` if a leaf element was found and mutated; `false` if no leaf exists
    /// (unreachable in practice because every non-empty subtree has a leaf).
    fn mutate_first_leaf(element: &mut InfosetElement, new_val: DfdlValue) -> bool {
        // Leaf reached: adapt UnsignedByte sentinel to existing numeric variant when possible.
        if element.children.is_empty() {
            if let ElementState::Value(ref existing) = element.state {
                // Keep the original DfdlValue width so serialization does not fail type checks.
                let adapted = match (existing, &new_val) {
                    (DfdlValue::UnsignedByte(_), DfdlValue::UnsignedByte(b)) => {
                        DfdlValue::UnsignedByte(*b)
                    }
                    (DfdlValue::UnsignedShort(_), DfdlValue::UnsignedByte(b)) => {
                        DfdlValue::UnsignedShort(*b as u16)
                    }
                    (DfdlValue::UnsignedInt(_), DfdlValue::UnsignedByte(b)) => {
                        DfdlValue::UnsignedInt(*b as u32)
                    }
                    (DfdlValue::Float(_), DfdlValue::UnsignedByte(b)) => {
                        DfdlValue::Float(*b as f32)
                    }
                    _ => new_val,
                };
                element.state = ElementState::Value(adapted);
            } else {
                // Overwrite non-value states (such as nilled or unset) directly.
                element.state = ElementState::Value(new_val);
            }
            return true;
        }

        // Recurse depth-first across child elements until the first leaf is mutated.
        for child in &mut element.children {
            let InfosetNode::Element(ref mut child_elem) = child;
            if Self::mutate_first_leaf(child_elem, new_val.clone()) {
                return true;
            }
        }
        false
    }

    /// Recursively searches for an element by XML local name and updates its value.
    ///
    /// Performs a depth-first pre-order traversal matching `element.name.local_name`
    /// against `target_name` (ignoring namespaces) and mutates only the first
    /// matching element. When the element already has `ElementState::Value`,
    /// compatible `String`, `Long`, or `UnsignedByte` payloads are coerced to the
    /// existing `DfdlValue` numeric variant (using truncating `as` casts for `Long`
    /// so boundary-pushing test values fit the physical field width).
    ///
    /// # Arguments
    ///
    /// * `element` - Root of the Infoset subtree to search and mutate in-place.
    /// * `target_name` - Exact local name of the element to modify.
    /// * `new_val` - Replacement `DfdlValue` to assign (or coerce into the existing type).
    ///
    /// # Returns
    ///
    /// `true` if a matching element was found and updated; `false` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) (Infoset Element Information Items)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (`dfdl:choiceDispatchKey` target mutation)
    pub fn mutate_element_value(
        element: &mut InfosetElement,
        target_name: &str,
        new_val: DfdlValue,
    ) -> bool {
        // Match on local_name regardless of target namespace prefix.
        if element.name.local_name == target_name {
            if let ElementState::Value(ref existing) = element.state {
                // Coerce lexical enum strings or wide Long inputs to match the element's wire type.
                let adapted = match (existing, &new_val) {
                    // Parse numeric WrongEnum strings into unsigned integers when valid; else keep String.
                    (DfdlValue::UnsignedByte(_), DfdlValue::String(s)) => s
                        .parse::<u8>()
                        .map(DfdlValue::UnsignedByte)
                        .unwrap_or(new_val),
                    (DfdlValue::UnsignedShort(_), DfdlValue::String(s)) => s
                        .parse::<u16>()
                        .map(DfdlValue::UnsignedShort)
                        .unwrap_or(new_val),
                    (DfdlValue::UnsignedInt(_), DfdlValue::String(s)) => s
                        .parse::<u32>()
                        .map(DfdlValue::UnsignedInt)
                        .unwrap_or(new_val),
                    // Narrow i64 test values via truncating casts to preserve target integer width.
                    (DfdlValue::UnsignedByte(_), DfdlValue::Long(n)) => {
                        DfdlValue::UnsignedByte(*n as u8)
                    }
                    (DfdlValue::UnsignedShort(_), DfdlValue::Long(n)) => {
                        DfdlValue::UnsignedShort(*n as u16)
                    }
                    (DfdlValue::UnsignedInt(_), DfdlValue::Long(n)) => {
                        DfdlValue::UnsignedInt(*n as u32)
                    }
                    // Widen UnsignedByte inputs to UnsignedShort when targeting a 16-bit field.
                    (DfdlValue::UnsignedShort(_), DfdlValue::UnsignedByte(b)) => {
                        DfdlValue::UnsignedShort(*b as u16)
                    }
                    // Convert Long inputs to f32 when targeting a single-precision float element.
                    (DfdlValue::Float(_), DfdlValue::Long(n)) => DfdlValue::Float(*n as f32),
                    _ => new_val,
                };
                element.state = ElementState::Value(adapted);
            } else {
                // Target currently has no Value state; assign the new value directly without coercion.
                element.state = ElementState::Value(new_val);
            }
            return true;
        }

        // Continue pre-order traversal across child elements; stop after the first match.
        for child_node in &mut element.children {
            let InfosetNode::Element(ref mut child_elem) = child_node;
            if Self::mutate_element_value(child_elem, target_name, new_val.clone()) {
                return true;
            }
        }

        false
    }
}
