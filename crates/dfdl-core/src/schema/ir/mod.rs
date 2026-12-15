//! Compiled Schema Intermediate Representation (IR).
//!
//! Provides immutable, executable schema graph components independent of XML DOM structures.
//! Aligned with DFDL 1.0 §§5–8 semantic model.
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132).

extern crate alloc;

mod calendar_pattern;
mod delimiter;
mod enums;
mod escape;
mod facets;
mod number_pattern;
pub(crate) mod path_match;
mod path_validation;
mod properties;
pub(crate) mod schema;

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
pub use schema::{
    CompiledChoice, CompiledElement, CompiledSchema, CompiledSequence, CompiledTerm, CompiledType,
    TermKind,
};
