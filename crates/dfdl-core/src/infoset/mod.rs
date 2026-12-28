//! DFDL Information Set (Infoset) module re-exporting `dfdl-infoset` data types
//! alongside `dfdl-core`'s path-aware `InfosetBuilder` and `query` modules.

pub use dfdl_infoset::{arena, calendar, events, iso_calendar, pua, state, value};
/// Unified zero-copy borrowed handle (`InfosetNodeRef`) over tree and arena nodes.
pub mod node_ref;
/// Unified streaming parse sink (`ParseInfosetSink`, `NullInfosetSink`, `SinkCheckpoint`).
pub mod sink;
/// In-memory Infoset tree (`dfdl_infoset::tree`), `InfosetBuilder`, and `query` navigation.
pub mod tree;

pub use arena::{
    ArenaBytesSpan, ArenaCheckpoint, ArenaChildBatch, ArenaChildIter, ArenaElementState,
    ArenaNameId, ArenaNode, ArenaNodeId, ArenaValue, InfosetArena, InfosetArenaSource, ARENA_NONE,
};
pub use calendar::{
    BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime, CalendarTime,
    CalendarTz, IsoStackBuf,
};
pub use events::{InfosetEvent, InfosetEventSink, InfosetSource};
pub use node_ref::{InfosetChildrenIter, InfosetNodeRef};
pub use pua::{remap_pua_to_raw_chars, remap_pua_to_raw_chars_legacy, remap_raw_chars_to_pua};
pub use sink::{
    LastChildSummary, NullInfosetSink, NullSinkCheckpoint, ParseInfosetSink, SinkCheckpoint,
};
pub use state::ElementState;
pub use tree::{
    InfosetArenaQueryExt, InfosetBuilder, InfosetBuilderQueryExt, InfosetCheckpoint,
    InfosetDocument, InfosetDocumentQueryExt, InfosetElement, InfosetNode, InfosetTreeSource,
};
pub use value::{DfdlSimpleType, DfdlValue};
