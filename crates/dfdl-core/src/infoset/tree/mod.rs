//! Owned DFDL Infoset tree data model re-exported from `dfdl-infoset`, plus
//! `InfosetBuilder` and `query` navigation (which operate on `crate::types::InfosetPath`).

pub use dfdl_infoset::tree::*;

// Streaming Infoset builder and checkpoint/rollback support for speculative parsing.
mod builder;
// XPath/DFDL path evaluation against completed trees and active builder stacks.
#[doc(hidden)]
pub mod query;

pub use builder::{InfosetBuilder, InfosetCheckpoint};
pub use query::InfosetDocumentQueryExt;

#[cfg(test)]
// Unit tests for tree construction, queries, checkpoints, serialization, and hidden stripping.
mod tests;
