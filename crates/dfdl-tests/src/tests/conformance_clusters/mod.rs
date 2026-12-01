//! Grouped conformance cluster and regression tests across categories 1–5.

pub(super) use dfdl_core::error::DFDLErrorKind;
pub(super) use dfdl_core::infoset::events::{InfosetEvent, InfosetEventSink, InfosetSource};
pub(super) use dfdl_core::infoset::state::ElementState;
pub(super) use dfdl_core::infoset::tree::{InfosetBuilder, InfosetTreeSource};
pub(super) use dfdl_core::infoset::value::{DfdlSimpleType, DfdlValue};
pub(super) use dfdl_core::io::bitstream::{BitReader, BitWriter};
pub(super) use dfdl_core::io::sink::{FixedSliceByteSink, VecByteSink};
pub(super) use dfdl_core::io::source::{BoundedSource, SliceByteSource};
pub(super) use dfdl_core::io::traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
pub(super) use dfdl_core::limits::ResourceLimits;
pub(super) use dfdl_core::schema::builder::SchemaBuilder;
pub(super) use dfdl_core::schema::ir::{
    CompiledElement, CompiledSequence, CompiledType, NodeId, TermKind,
};
pub(super) use dfdl_core::spec::{ConformanceLevel, FeatureProfile, DFDL_1_0_BASELINE};
pub(super) use dfdl_core::types::{BitOffset, ByteOffset, InfosetPath, QName, SourceLocation};
pub(super) use dfdl_core::util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, get_checked, get_slice_checked,
};
pub(super) use dfdl_xml::limits::XmlReaderLimits;
pub(super) use dfdl_xml::{XmlEvent, XmlReader};


mod categories_2_to_5;
mod clusters_legacy;
mod expressions_and_groups;
mod lengths_and_boundaries;
