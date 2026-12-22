//! Low-allocation streaming Infoset events and I/O pipeline interfaces.
//!
//! Provides `InfosetEvent`, `InfosetEventSink`, and `InfosetSource` traits for
//! DFDL parse and unparse execution, decoupling the parser/unparser engines
//! from concrete Infoset backends (in-memory trees, XML writers, or custom
//! streaming consumers).
//!
//! # Key Invariants
//!
//! - Every stream is bracketed by `InfosetEvent::StartDocument` and
//!   `InfosetEvent::EndDocument`.
//! - Complex containers pair each `InfosetEvent::StartElement` with a matching
//!   `InfosetEvent::EndElement` carrying the same `QName`.
//! - Simple elements are emitted as a single leaf event (`SimpleValue`,
//!   `EmptyValue`, or `NilValue`) rather than `StartElement`/`EndElement` pairs.
//!
//! # Normative References (GFD-R-P.240)
//!
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Information Items: Document & Element)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054) (DFDL Information Item Order)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)

use crate::value::DfdlValue;
use dfdl_types::error::DFDLResult;
use dfdl_types::QName;

/// Low-allocation streaming event representation for DFDL Infoset streams.
///
/// Models document boundaries, complex element containers, and atomic simple
/// element leaves (valued, empty, or nilled) emitted during parsing or consumed
/// during unparsing.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179)
#[derive(Debug, Clone, PartialEq)]
pub enum InfosetEvent {
    /// Start of an Infoset document stream, preceding the single root element.
    StartDocument,
    /// End of an Infoset document stream, following the closing root element.
    EndDocument,
    /// Entry into a complex element container (or explicit element wrapper).
    StartElement {
        /// Qualified name of the element being opened.
        name: QName,
        /// `true` when the element represents a nilled complex item (`xsi:nil="true"`).
        is_nil: bool,
    },
    /// Exit from the matching `StartElement` complex container.
    EndElement {
        /// Qualified name of the element being closed.
        name: QName,
    },
    /// Atomic simple element carrying a typed scalar value.
    SimpleValue {
        /// Qualified name of the simple element.
        name: QName,
        /// Typed scalar value payload parsed from or unparsed to the data stream.
        value: DfdlValue,
    },
    /// Present simple element whose logical value is empty (distinct from nil and absent).
    EmptyValue {
        /// Qualified name of the empty element.
        name: QName,
    },
    /// Present element whose logical value is nil per `dfdl:nilKind` / `dfdl:nilValue`.
    NilValue {
        /// Qualified name of the nilled element.
        name: QName,
    },
}

/// Abstract event sink interface for receiving streaming Infoset events during parsing.
///
/// Implementations may materialize an in-memory `InfosetDocument`, stream
/// serialized XML/JSON, or validate event structure on the fly.
pub trait InfosetEventSink {
    /// Receives and processes a single streaming `InfosetEvent`.
    ///
    /// # Arguments
    ///
    /// * `event` - Next Infoset event produced by the DFDL parser.
    ///
    /// # Returns
    ///
    /// `Ok(())` when the event is accepted and processed.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` if the sink encounters an unexpected event order,
    /// encoding/serialization failure, or resource limit violation.
    fn push_event(&mut self, event: InfosetEvent) -> DFDLResult<()>;
}

/// Abstract event source interface for producing streaming Infoset events during unparsing.
///
/// Implementations yield events in pre-order document traversal so the unparser
/// can serialize physical representations without requiring a full DOM in memory.
pub trait InfosetSource {
    /// Advances the stream and yields the next `InfosetEvent`.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(event))` when another event is available.
    /// - `Ok(None)` when the Infoset stream has reached end-of-document.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` if reading or validating the underlying Infoset
    /// input fails (for example, malformed XML or invalid lexical values).
    fn next_event(&mut self) -> DFDLResult<Option<InfosetEvent>>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// Verifies construction and structural pattern matching for all seven `InfosetEvent` variants.
    #[test]
    fn test_infoset_event_construction() {
        // Arrange: construct a local QName and one instance of each InfosetEvent variant.
        let qn = QName::local("root");
        let ev1 = InfosetEvent::StartDocument;
        let ev2 = InfosetEvent::EndDocument;
        let ev3 = InfosetEvent::StartElement {
            name: qn.clone(),
            is_nil: false,
        };
        let ev4 = InfosetEvent::EndElement { name: qn.clone() };
        let ev5 = InfosetEvent::SimpleValue {
            name: qn.clone(),
            value: DfdlValue::Long(42),
        };
        let ev6 = InfosetEvent::EmptyValue { name: qn.clone() };
        let ev7 = InfosetEvent::NilValue { name: qn };

        // Assert: confirm equality on unit variants and variant shapes on payload variants.
        assert_eq!(ev1, InfosetEvent::StartDocument);
        assert_eq!(ev2, InfosetEvent::EndDocument);
        assert!(matches!(
            ev3,
            InfosetEvent::StartElement { is_nil: false, .. }
        ));
        assert!(matches!(ev4, InfosetEvent::EndElement { .. }));
        assert!(matches!(ev5, InfosetEvent::SimpleValue { .. }));
        assert!(matches!(ev6, InfosetEvent::EmptyValue { .. }));
        assert!(matches!(ev7, InfosetEvent::NilValue { .. }));
    }
}
