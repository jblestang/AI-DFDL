//! Owned DFDL Infoset tree data model (`InfosetDocument`, `InfosetBuilder`,
//! `InfosetCheckpoint`) re-exported from `dfdl-infoset`, plus `query` navigation
//! extension traits operating on `crate::types::InfosetPath`.

pub use dfdl_infoset::tree::*;

// XPath/DFDL path evaluation against completed trees and active builder stacks.
#[doc(hidden)]
pub mod query;

pub use query::{InfosetBuilderQueryExt, InfosetDocumentQueryExt};

#[cfg(test)]
// Unit tests for tree construction, queries, checkpoints, serialization, and hidden stripping.
mod tests;
