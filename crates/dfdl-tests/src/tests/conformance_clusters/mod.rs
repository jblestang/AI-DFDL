//! Grouped conformance cluster and regression tests across categories 1–5.
//!
//! # Architecture Role
//!
//! Acts as the hub module for clustered conformance and regression tests inside
//! `crates/dfdl-tests`. It re-exports the common `dfdl_core` and `dfdl_xml`
//! test prelude via `pub(super) use` so all child test modules share consistent
//! imports for bitstream I/O, infoset builders/events, resource limits, spec
//! metadata, and checked arithmetic helpers.
//!
//! # Key Invariants
//!
//! - All shared imports are scoped to `pub(super)` so internal test helpers do
//!   not leak outside `conformance_clusters`.
//! - Child modules partition regressions by scope: legacy clusters,
//!   Categories 2–5 TDML subsets, expressions/groups, and explicit/choice
//!   length boundaries.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Conformance).
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (TDML test suites).

/// Error kind enumeration asserted by negative parse/compile/unparse tests.
pub(super) use dfdl_core::error::DFDLErrorKind;
/// Streaming infoset event types and sinks/sources for parser/unparser checks.
pub(super) use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink, InfosetSource};
/// Element value/state representation inside the parsed infoset tree.
pub(super) use dfdl_core::infoset::state::ElementState;
/// Tree-based infoset builder and traversal source used in direct engine tests.
pub(super) use dfdl_core::infoset::tree::{InfosetBuilder, InfosetTreeSource};
/// Simple-type descriptors and typed runtime DFDL values.
pub(super) use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
/// Bit-level stream reader and writer over `ByteSource` / `ByteSink`.
pub(super) use dfdl_core::io::bitstream::{BitReader, BitWriter};
/// Fixed-buffer and growable-vector byte sinks for unparser tests.
pub(super) use dfdl_core::io::sink::{FixedSliceByteSink, VecByteSink};
/// Bounded and in-memory slice byte sources for parser tests.
pub(super) use dfdl_core::io::source::{BoundedSource, SliceByteSource};
/// Core I/O ordering, sink/source, and backtracking checkpoint traits.
pub(super) use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
/// Configurable parser/unparser depth and allocation resource caps.
pub(super) use dfdl_core::limits::ResourceLimits;
/// Schema AST node identifier type.
pub(super) use dfdl_core::schema::types::NodeId;
/// DFDL 1.0 conformance level and feature profile descriptors.
pub(super) use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
/// Strongly typed bit/byte offsets, infoset paths, QNames, and source locations.
pub(super) use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
/// Overflow-checked arithmetic and bounds-checked slice helpers for test fixtures.
pub(super) use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
/// XML reader resource limits for TDML and infoset XML parsing tests.
pub(super) use dfdl_xml::limits::XmlReaderLimits;
/// Streaming XML event and reader types from `dfdl-xml`.
pub(super) use dfdl_xml::{XmlEvent, XmlReader};


/// Apache Daffodil TDML Category 2 through 5 conformance regression clusters.
mod categories_2_to_5;
/// Legacy inline parser/codec clusters and targeted Daffodil TDML regressions.
mod clusters_legacy;
/// DFDL expression, variable, group, framing, and delimiter regression tests.
mod expressions_and_groups;
/// Length-unit, `dfdl:choiceLength`, and boundary regression tests.
mod lengths_and_boundaries;
