//! Compiled Schema Intermediate Representation (IR).
//!
//! Provides immutable, executable schema graph components independent of XML DOM structures.
//! Aligned with DFDL 1.0 §§5–8 semantic model.

extern crate alloc;

mod calendar_pattern;
mod delimiter;
mod enums;
mod escape;
mod facets;
mod number_pattern;
mod path_validation;
mod properties;
mod schema;

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests;

pub use calendar_pattern::*;
pub use delimiter::*;
pub use enums::*;
pub use escape::*;
pub use facets::*;
pub use number_pattern::*;
pub use properties::*;
pub use schema::*;
