//! Owned DFDL Infoset tree data model re-exported from `dfdl-infoset`, plus
//! `InfosetBuilder` and `query` navigation (which operate on `crate::types::InfosetPath`).

pub use dfdl_infoset::tree::*;

// XPath/DFDL path evaluation against completed trees and active builder stacks.
#[doc(hidden)]
pub mod query;

pub(crate) use query::path_step_from_qname;
pub use query::{InfosetArenaQueryExt, InfosetBuilderQueryExt, InfosetDocumentQueryExt};

#[cfg(test)]
// Unit tests for tree construction, queries, checkpoints, serialization, and hidden stripping.
mod tests;
