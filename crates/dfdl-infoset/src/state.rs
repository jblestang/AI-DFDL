//! DFDL Element Information Item semantic value states.
//!
//! Defines `ElementState` (`Value`, `Empty`, `Nil`, `NoValue`, and `Absent`) to
//! distinguish every representation and presence state an element can hold in
//! the DFDL Infoset.
//!
//! # Architecture Role
//!
//! `ElementState` is stored on `InfosetElement::state` in the owned Infoset
//! tree:
//! - During parsing, `InfosetBuilder` maps incoming `InfosetEvent` items to
//!   `ElementState::Value`, `ElementState::Empty`, `ElementState::Nil`, or
//!   `ElementState::NoValue` (for non-nilled complex element containers).
//! - During expression and slot evaluation, only `ElementState::Value` yields a
//!   `SlotValue`; all other states evaluate to `SlotValue::Unavailable`.
//! - During unparsing, `InfosetTreeSource` emits `SimpleValue`, `EmptyValue`,
//!   `NilValue`, or `StartElement`/`EndElement` events according to the state,
//!   while omitting `ElementState::Absent` nodes.
//!
//! # Key Invariants
//!
//! - Simple elements carry `Value`, `Empty`, `Nil`, or `Absent`.
//! - Complex element containers carry `NoValue` (or `Nil` when nilled).
//! - `Empty`, `Nil`, `NoValue`, and `Absent` are semantically distinct and must
//!   not be conflated with an empty string scalar `Value(DfdlValue::String(""))`.
//!
//! # Normative References (GFD-R-P.240)
//!
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050) ("No Value")
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Information Items: Document & Element)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
//! - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)

use crate::value::DfdlValue;

/// Represents the semantic value and presence state of a DFDL Element
/// Information Item.
///
/// DFDL distinguishes between an element that carries a typed scalar value,
/// an element with empty representation, a nilled element, a complex element
/// container with child elements, and an absent occurrence. Separating these
/// states avoids ambiguity during default-value processing, nil checking,
/// expression evaluation, and unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108)
/// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
#[derive(Debug, Clone, PartialEq)]
pub enum ElementState {
    /// Element is present in the Infoset and holds a typed scalar `DfdlValue`.
    ///
    /// Produced by simple-element parsing (or `InfosetEvent::SimpleValue`) and
    /// unparsed via `InfosetEvent::SimpleValue`. This is the only state that
    /// resolves to a concrete `SlotValue` during expression slot reads.
    Value(DfdlValue),
    /// Element is present in the Infoset with an empty representation.
    ///
    /// Used when an empty representation is parsed under the schema's empty
    /// value policy rather than producing a defaulted `Value`. Emits
    /// `InfosetEvent::EmptyValue` when serialized from an Infoset tree.
    Empty,
    /// Element is present in the Infoset and explicitly nilled
    /// (`xsi:nil="true"` or matching `dfdl:nilValue`).
    ///
    /// During tree serialization (`InfosetTreeSource`), `ElementState::Nil` emits
    /// `InfosetEvent::NilValue`. Complex containers marked `ElementState::NoValue`
    /// with `nil_attribute == Some(true)` emit `StartElement { is_nil: true }` +
    /// `EndElement` with no children per GFD-R-P.240 §4.2.
    Nil,
    /// Complex element container is present in the tree and has no scalar
    /// value of its own.
    ///
    /// Child elements are held in `InfosetElement::children`. During tree
    /// serialization, this state emits `InfosetEvent::StartElement` (`is_nil`
    /// set from `nil_attribute == Some(true)`), traverses children when not
    /// nilled, and closes with `InfosetEvent::EndElement`.
    NoValue,
    /// Element occurrence is absent / missing from the Infoset.
    ///
    /// Represents an omitted optional or unpopulated element. Skipped without
    /// emitting events by `InfosetTreeSource` during unparse serialization.
    Absent,
}

impl ElementState {
    /// Returns `true` if the element holds a scalar payload (`ElementState::Value`).
    ///
    /// # Arguments
    ///
    /// - `&self`: The element state to inspect.
    ///
    /// # Returns
    ///
    /// `true` only for `ElementState::Value(_)`; `false` for `Empty`, `Nil`,
    /// `NoValue`, and `Absent`.
    #[must_use]
    pub const fn is_value(&self) -> bool {
        // Match any typed `DfdlValue` payload, excluding empty/nil/container/absent states.
        matches!(self, Self::Value(_))
    }

    /// Returns `true` if the element is nilled (`ElementState::Nil`).
    ///
    /// # Arguments
    ///
    /// - `&self`: The element state to inspect.
    ///
    /// # Returns
    ///
    /// `true` only for `ElementState::Nil`; `false` for all other states.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
    #[must_use]
    pub const fn is_nil(&self) -> bool {
        // Nil elements are distinct from both `Empty` and `Absent` per DFDL §9.2/§13.15.
        matches!(self, Self::Nil)
    }

    /// Returns `true` if the element has an empty representation (`ElementState::Empty`).
    ///
    /// # Arguments
    ///
    /// - `&self`: The element state to inspect.
    ///
    /// # Returns
    ///
    /// `true` only for `ElementState::Empty`; `false` for `Value`, `Nil`,
    /// `NoValue`, and `Absent`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570109)
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
    #[must_use]
    pub const fn is_empty_value(&self) -> bool {
        // Only `Empty` matches; an empty string `Value` or `NoValue` container returns `false`.
        matches!(self, Self::Empty)
    }

    /// Returns `true` if the element is absent from the Infoset (`ElementState::Absent`).
    ///
    /// # Arguments
    ///
    /// - `&self`: The element state to inspect.
    ///
    /// # Returns
    ///
    /// `true` only for `ElementState::Absent`; `false` for all present states.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121)
    #[must_use]
    pub const fn is_absent(&self) -> bool {
        // `Absent` denotes a non-existent occurrence rather than an empty or nilled item.
        matches!(self, Self::Absent)
    }

    /// Compares two [`ElementState`] values using bit-exact scalar semantics (`NaN == NaN`,
    /// `-0.0 != +0.0`) across all five variants (`R2-M02`).
    #[must_use]
    pub fn bitwise_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Value(a), Self::Value(b)) => a.bitwise_eq(b),
            (Self::Empty, Self::Empty)
            | (Self::Nil, Self::Nil)
            | (Self::NoValue, Self::NoValue)
            | (Self::Absent, Self::Absent) => true,
            _ => false,
        }
    }
}

/// Unit tests verifying mutual exclusivity across `ElementState` predicates.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Verifies that each `ElementState` predicate matches only its
    /// corresponding variant and distinguishes `NoValue` from `Value`.
    #[test]
    fn test_element_state_distinctions() {
        // Arrange: construct one representative instance for each of the five states.
        let st_val = ElementState::Value(DfdlValue::Int(10));
        let st_empty = ElementState::Empty;
        let st_nil = ElementState::Nil;
        let st_absent = ElementState::Absent;
        let st_noval = ElementState::NoValue;

        // Assert: a populated scalar value satisfies `is_value` and not `is_nil`.
        assert!(st_val.is_value());
        assert!(!st_val.is_nil());

        // Assert: non-value states satisfy their respective predicates, and `NoValue` is not a scalar value.
        assert!(st_empty.is_empty_value());
        assert!(st_nil.is_nil());
        assert!(st_absent.is_absent());
        assert!(!st_noval.is_value());
    }
}
