//! DFDL Information Set (Infoset) module.
//!
//! Aligned with DFDL 1.0 §4 and §5.1.
//!
//! Normative reference: [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049), [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051), [DFDL 1.0 §4.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570055).

pub mod events;
pub mod pua;
pub mod state;
pub mod tree;
pub mod value;

pub use events::{InfosetEvent, InfosetEventSink, InfosetSource};
pub use pua::{remap_pua_to_raw_chars, remap_raw_chars_to_pua};
pub use state::ElementState;
pub use tree::{
    InfosetBuilder, InfosetCheckpoint, InfosetDocument, InfosetElement, InfosetNode,
    InfosetTreeSource,
};
pub use value::{DfdlSimpleType, DfdlValue};
