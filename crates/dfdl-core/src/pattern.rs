//! DFDL 1.0 Section 19 regular-expression engine re-export.
//!
//! # Architecture Role
//! Exposes the standalone `#![no_std]` `dfdl_regex` crate inside `dfdl_core::pattern`
//! for use by `dfdl:lengthKind="pattern"` scanning, `dfdl:assert` / `dfdl:discriminator`
//! with `testKind="pattern"`, and XML Schema `xs:pattern` facet validation.
//!
//! # Normative References
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) (DFDL Regular Expressions)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` and `dfdl:discriminator`)
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) (`dfdl:lengthKind="pattern"`)
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) (Regular Expression Syntax and Table 68)
//! - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)

// Re-export the compiled pattern handle, scratch buffers, options, capture views,
// validation helper, and diagnostic error/warning types from `dfdl_regex`.
pub use dfdl_regex::{
    is_valid_dfdl_regex, Captures, CompileOptions, DfdlRegex, Match, MatchError, RegexError,
    RegexErrorKind, RegexScratch, RegexWarning,
};
