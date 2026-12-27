//! Direction-agnostic shared helpers for parsing, unparsing, expression evaluation,
//! schema validation, and infoset representation.
//!
//! This module sits strictly below `kernel::parser` and `kernel::unparser` so
//! `infoset`, `expr`, and `schema` never depend upward on either execution engine.
//!
//! Normative reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

pub mod binary_scalar;
pub mod calendar;
pub mod coercion;
pub mod delimiters;
pub mod escape;
pub mod fixed_binary;
pub mod framing;
pub mod nibble;
pub use dfdl_infoset::iso_calendar;
pub use escape::CompiledEscapeSchemeExt;
pub mod numbers;
pub mod rounding;
pub mod runtime;
