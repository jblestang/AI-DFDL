//! DFDL Information Set (Infoset) module re-exporting `dfdl-infoset` data types
//! alongside `dfdl-core`'s path-aware `InfosetBuilder` and `query` modules.

pub use dfdl_infoset::{arena, calendar, events, iso_calendar, pua, state, value};
/// In-memory Infoset tree (`dfdl_infoset::tree`), `InfosetBuilder`, and `query` navigation.
pub mod tree;

pub use arena::{
    ArenaBytesSpan, ArenaCheckpoint, ArenaChildBatch, ArenaChildIter, ArenaDirectBatchWriter,
    ArenaElementState, ArenaNameId, ArenaNode, ArenaNodeId, ArenaValue, InfosetArena,
    ARENA_CONTIGUOUS_FLAG_MASK, ARENA_NONE,
};
pub use calendar::{
    BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime, CalendarTime,
    CalendarTz, IsoStackBuf, TZ_NONE_SENTINEL,
};
pub use events::{InfosetEvent, InfosetEventSink, InfosetSource};
pub use pua::{remap_pua_to_raw_chars, remap_pua_to_raw_chars_legacy, remap_raw_chars_to_pua};
pub use state::ElementState;
pub use tree::{
    InfosetBuilder, InfosetBuilderQueryExt, InfosetCheckpoint, InfosetDocument,
    InfosetDocumentQueryExt, InfosetElement, InfosetNode, InfosetTreeSource,
};
pub use value::{DfdlSimpleType, DfdlValue};
