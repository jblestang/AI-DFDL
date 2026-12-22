//! Core domain types and path vocabulary facade.
//!
//! Foundation identifiers, offsets, and `QName` live in `dfdl_types`.
//! Path AST types (`PathAxis`, `StepTarget`, `PathStep`, `InfosetPath`) live in `crate::expr::path`
//! so `expr` has zero dependency back-edge on `crate::types`.

pub use crate::expr::path::*;
pub use dfdl_types::types::*;
