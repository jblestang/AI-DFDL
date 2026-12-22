//! Neutral DFDL schema value types, compiled patterns, delimiters, escapes, and facets shared
//! by both Schema IR (HIR) and Semantic IR (SIR) without coupling HIR to SIR.
//!
//! # Architecture Role
//!
//! This module serves as the `no_std`-compatible (`alloc`-only) vocabulary and pre-compiled
//! descriptor layer sitting between schema property resolution and the parser/unparser runtimes.
//! Compiling patterns, delimiters, escape schemes, and facets into immutable, self-contained IR
//! structs here ensures that hot-path execution never re-parses ICU pattern strings, re-splits
//! delimiter entity lists, or re-compiles facet regular expressions.
//!
//! # Key Invariants
//!
//! - **IR Decoupling**: Types defined here depend only on `alloc`, `dfdl_core::encoding`,
//!   `dfdl_core::error`, `dfdl_core::expr::ast`, `dfdl_core::infoset`, `dfdl_core::pattern`, and
//!   `crate::types`; they carry no references to HIR or SIR node graphs.
//! - **Flat Re-export Facade**: All six submodules are private implementation partitions whose
//!   public items are re-exported directly under `schema::common` so downstream crates import
//!   from one stable namespace.
//!
//! # Normative References
//!
//! - Calendar patterns (`calendar_pattern`): [DFDL 1.0 §13.11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570174), [DFDL 1.0 §13.11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570175)
//! - Delimiter tables (`delimiter`): [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150), [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
//! - Core IR enums and descriptors (`enums`): [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132), [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143), [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158)
//! - Escape schemes (`escape`): [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083), [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
//! - Simple-type facets (`facets`): [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059), [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
//! - Number patterns (`number_pattern`): [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166), [DFDL 1.0 §13.6.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570167)

// Required for `String`, `Vec`, `Box`, and `Arc` in `#![no_std]` builds.
extern crate alloc;

// Pest-parsed ICU `calendarPattern` compiler and pre-compiled token IR.
mod calendar_pattern;
// Compile-time DFDL calendar property validators and static IANA timezone table.
pub mod calendar_props;
// Pure value coercion, literal-token parsing, and implicit binary nil sizing helpers.
pub mod coercion;
// Delimiter tokenization, entity resolution, and pre-encoded match tables.
mod delimiter;
// Pure delimiter matching, case folding, whitespace, and unparse piece decoding.
mod delimiter_match;
// Shared DFDL property enums, in-scope delimiter entries, assertions, and descriptors.
mod enums;
// Compiled `dfdl:escapeScheme` definitions and unparse text-escaping helpers.
mod escape;
// XSD simple-type facet constraints, pre-compiled regexes, and validation helpers.
mod facets;
// Pest-parsed ICU `textNumberPattern` compiler and numeric subpattern IR.
mod number_pattern;
// Property string parsers whose types belong to `schema`.
mod property_parsers;

// Re-export all submodule APIs at `schema::common` to keep internal partitioning transparent.
pub use calendar_pattern::*;
pub use calendar_props::{
    is_known_tz_name, is_valid_xs_date_time_epoch, validate_calendar_language_syntax,
    validate_calendar_time_zone,
};
pub use delimiter::*;
pub use delimiter_match::*;
pub use enums::*;
pub use escape::*;
pub use facets::*;
pub use number_pattern::*;
pub use property_parsers::*;
