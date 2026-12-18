//! Unit and conformance tests for internal delimiter parsing, escape schemes,
//! pattern framing, and nil-value handling in `ParserEngine`.
//!
//! # Architecture Role
//!
//! This test module groups parser-internal tests that construct synthetic
//! `SchemaBuilder` schemas and `BitReader` streams directly, exercising
//! delimiter tokenization, multi-encoding scanning, escape-character and
//! escape-block unescaping, and nil delimiter interactions without full XSD
//! compilation overhead.
//!
//! # Key Invariants
//!
//! - Multi-byte and variable-width encodings (`UTF-8`, `UTF-16BE`, `EBCDIC`)
//!   respect code-unit boundaries when scanning for delimiters and `%NL;`
//!   classes.
//! - Whitespace delimiter classes (`%WSP*;`, `%WSP+;`, `%WSP;`) follow DFDL
//!   greedy matching rules, and delimiter matching preserves `BitReader`
//!   positions on mismatch.
//! - Escape schemes (`EscapeCharacter` and `EscapeBlock`) apply only to
//!   `xs:string` elements and interact cleanly with trimming, padding, and
//!   nil-value delimiter policies.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL String Literals)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Character Entities)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Character Class Entities)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties Common to Delimiters)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimited Length Kind)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types: Escape Schemes)
//! - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nil Value Processing)

/// Core unit and regression tests for delimiter entity tokenization, compiled
/// multi-encoding delimiter peeking (`UTF-8`, `UTF-16BE`, `EBCDIC`), sub-byte
/// `LengthUnits::Bits` framing, `endOfParent` boundaries, and terminator stack
/// deduplication.
mod basics;

/// Conformance tests covering delimiter whitespace backtracking (`%WSP*;%NL;`),
/// `EscapeCharacter` and `EscapeBlock` unescaping, regex `pattern` framing,
/// and `NilValueDelimiterPolicy` edge cases.
mod pu3_escapes;

/// Wave PU14 parser conformance tests verifying `EscapeBlock` applicability
/// (`xs:string` only), trailing non-pad rejection after `escapeBlockEnd`,
/// and delimiter/escape/nil interactions.
mod wave_conformance;
