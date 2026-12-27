//! `dfdl-kernel`: Direction-agnostic DFDL 1.0 runtime execution primitives.
//!
//! Extracted from `dfdl-core` so ICU calendar formatting, `jiff` timezone resolution, number
//! pattern normalization, coercion, delimiter matching, and framing helpers live in one focused
//! `#![no_std]` + `alloc` crate above `dfdl-core` and `dfdl-sir`.
//!
//! # Key Invariants
//!
//! - Zero `unsafe` code anywhere in the crate (`#![forbid(unsafe_code)]`).
//! - `#![no_std]` compatible by default, requiring only `core` and `alloc`.
//! - Sole workspace owner of `icu_datetime`, `icu_locale_*`, `icu_provider`, and `jiff`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Overview of Parsing and Unparsing)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, Delimiters, and Length)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types: Numbers, Booleans, Calendars)

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

/// Direction-agnostic runtime helpers shared by `dfdl-parser`, `dfdl-unparser`, `dfdl-expression`, and `dfdl-hir`.
pub mod shared;

pub use shared::{
    binary_scalar, calendar, coercion, delimiters, escape, fixed_binary, framing, iso_calendar,
    nibble, numbers, rounding, runtime,
};
