//! Direction-agnostic shared helpers for parsing, unparsing, expression evaluation,
//! schema validation, and infoset representation.
//!
//! This module sits strictly below `kernel::parser` and `kernel::unparser` so
//! `infoset`, `expr`, and `schema` never depend upward on either execution engine.

pub(crate) mod calendar;
pub(crate) mod coercion;
pub(crate) mod delimiters;
pub(crate) mod framing;
pub(crate) mod iso_calendar;
pub(crate) mod numbers;
pub(crate) mod rounding;
