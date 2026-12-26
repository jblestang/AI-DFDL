//! `dfdl-infoset`: Pure `#![no_std]` DFDL Infoset data model, scalar values, calendars, and arena.
//!
//! Decouples the DFDL 1.0 §4 Information Set representation (`InfosetDocument`, `InfosetArena`,
//! `DfdlValue`, `ElementState`, `InfosetEvent`, binary/ISO calendars, and XML PUA remapping)
//! from `dfdl-core`'s path/query engine and execution kernels. Depends solely on `dfdl-types`.

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

/// Flat, reusable arena Infoset (`InfosetArena`) with zero steady-state allocations.
pub mod arena;
/// Compact lossless binary calendar types (`CalendarDate`, `CalendarTime`, `CalendarDateTime`).
pub mod calendar;
/// Streaming Infoset events (`InfosetEvent`) and sink/source traits.
pub mod events;
/// Shared ISO-8601 / XSD calendar lexical parsing, normalization, and formatting helpers.
pub mod iso_calendar;
/// Unicode Private Use Area (PUA) remapping for XML-illegal characters.
pub mod pua;
/// Primitive and built-in derived simple type descriptors (`DfdlSimpleType`).
pub mod simple_type;
/// Element lifecycle state tracking for Infoset nodes.
pub mod state;
/// In-memory Infoset tree (`InfosetDocument`, `InfosetElement`, `InfosetNode`), walk, and serializer.
pub mod tree;
/// Typed scalar simple values (`DfdlValue`) and simple type descriptors (`DfdlSimpleType`).
pub mod value;

pub use arena::{
    ArenaBytesSpan, ArenaCheckpoint, ArenaChildBatch, ArenaChildIter, ArenaDirectBatchWriter,
    ArenaElementState, ArenaNameId, ArenaNode, ArenaNodeId, ArenaValue, InfosetArena,
    ARENA_CONTIGUOUS_FLAG_MASK, ARENA_FLAGS_SHIFT, ARENA_FLAG_CHILDREN_CONTIGUOUS,
    ARENA_NAME_ID_MASK, ARENA_NONE,
};
pub use calendar::{
    BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime, CalendarTime,
    CalendarTz, IsoStackBuf, TZ_NONE_SENTINEL,
};
pub use events::{InfosetEvent, InfosetEventSink, InfosetSource};
pub use pua::{
    remap_pua_to_raw_chars, remap_pua_to_raw_chars_legacy, remap_raw_chars_to_pua,
    try_remap_pua_to_raw_chars, try_remap_pua_to_raw_chars_legacy, try_remap_raw_chars_to_pua,
};
pub use state::ElementState;
pub use tree::{
    InfosetBuilder, InfosetCheckpoint, InfosetDocument, InfosetElement, InfosetNode,
    InfosetTreeSource, DFDL_INFOSET_VERSION,
};
pub use value::{DfdlSimpleType, DfdlValue};
