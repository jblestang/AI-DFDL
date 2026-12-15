//! `dfdl-core`: Core vocabulary, types, diagnostics, limits, and panic-free utilities.
//!
//! Designed for `#![no_std]` + `alloc` environments.
//!
//! Normative reference: [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039), [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045), [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233).

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

pub(crate) mod codec;
pub mod encoding;
pub mod error;
pub mod expr;
pub mod infoset;
pub mod io;
pub mod kernel;
pub mod limits;
pub mod pattern;
pub mod schema;
pub mod spec;
pub mod types;
pub mod util;

pub use error::{DFDLError, DFDLErrorCode, DFDLErrorKind, DFDLResult, ErrorMessage};
pub use kernel::{ParserEngine, UnparserEngine};
pub use limits::ResourceLimits;
pub use spec::{ConformanceLevel, FeatureProfile, SpecBaseline, DFDL_1_0_BASELINE};
pub use types::{
    BitOffset, ByteOffset, InfosetPath, Namespace, QName, QNameInner, QNameRef, SourceLocation,
    SymbolId,
};
pub use util::{
    checked_add_usize, checked_div_usize, checked_mul_usize, format_i64_stack, format_u64_stack,
    get_checked, get_slice_checked, try_extend_from_slice, try_push,
};
