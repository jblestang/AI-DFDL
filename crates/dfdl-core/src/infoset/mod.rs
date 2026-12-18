//! DFDL Information Set (Infoset) module.
//!
//! Provides the core data model, streaming event pipeline, element lifecycle
//! tracking, and XML 1.0 character-escaping utilities for the DFDL Infoset,
//! aligned with DFDL 1.0 §4 and §5.1.
//!
//! # Architecture
//!
//! - `events`: Low-allocation push/pull streaming traits (`InfosetEventSink`,
//!   `InfosetSource`) and event variants (`InfosetEvent`) decoupling parser and
//!   unparser execution from concrete Infoset storage.
//! - `tree`: In-memory `InfosetDocument` tree, `InfosetBuilder`, and
//!   `InfosetCheckpoint` rollback support for speculative Points of Uncertainty.
//! - `value`: Typed scalar representation (`DfdlValue`) and XSD/DFDL simple
//!   type tags (`DfdlSimpleType`).
//! - `state`: Element occurrence and evaluation lifecycle state (`ElementState`).
//! - `pua`: Unicode Private Use Area (PUA) remapping for XML-disallowed control
//!   characters and non-characters.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
//! - [DFDL 1.0 §4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)
//! - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051)
//! - [DFDL 1.0 §4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570054)
//! - [DFDL 1.0 §4.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570055)
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)

/// Flat, reusable arena Infoset (`InfosetArena`) with zero steady-state allocations.
pub mod arena;
/// Compact lossless binary calendar types (`CalendarDate`, `CalendarTime`, `CalendarDateTime`).
pub mod calendar;
/// Streaming Infoset events (`InfosetEvent`) and sink/source traits.
pub mod events;
/// Unicode Private Use Area (PUA) remapping for XML-illegal characters.
pub mod pua;
/// Element lifecycle state tracking for Infoset nodes.
pub mod state;
/// In-memory Infoset tree, builder, checkpoints, and tree-to-event adapter.
pub mod tree;
/// Typed scalar simple values (`DfdlValue`) and simple type descriptors.
pub mod value;

// Re-export primary Infoset streaming, state, tree, PUA, and value primitives.
pub use arena::{
    ArenaBytesSpan, ArenaCheckpoint, ArenaChildIter, ArenaElementState, ArenaNode, ArenaNodeId,
    ArenaValue, InfosetArena, ARENA_NONE,
};
pub use calendar::{
    BinaryDate, BinaryDateTime, BinaryTime, CalendarDate, CalendarDateTime, CalendarTime,
    CalendarTz, IsoStackBuf,
};
pub use events::{InfosetEvent, InfosetEventSink, InfosetSource};
pub use pua::{remap_pua_to_raw_chars, remap_raw_chars_to_pua};
pub use state::ElementState;
pub use tree::{
    InfosetBuilder, InfosetCheckpoint, InfosetDocument, InfosetElement, InfosetNode,
    InfosetTreeSource,
};
pub use value::{DfdlSimpleType, DfdlValue};
