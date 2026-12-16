//! Direction-agnostic shared helpers for parsing, unparsing, expression evaluation,
//! schema validation, and infoset representation.
//!
//! This module sits strictly below `kernel::parser` and `kernel::unparser` so
//! `infoset`, `expr`, and `schema` never depend upward on either execution engine.
//!
//! Normative reference: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158).

pub(crate) mod binary_scalar;
pub(crate) mod calendar;
pub(crate) mod coercion;
pub(crate) mod delimiters;
pub(crate) mod framing;
pub(crate) mod iso_calendar;
pub(crate) mod numbers;
pub(crate) mod rounding;
