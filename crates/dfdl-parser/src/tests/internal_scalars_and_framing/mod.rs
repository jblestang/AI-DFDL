//! Internal parser regression suite for scalar representations, framing, and delimiters.
//!
//! This module groups kernel-level unit and round-trip tests that construct typed
//! `SchemaBuilder` IR trees directly (`CompiledElement`, `CompiledSequence`,
//! `CompiledChoice`, and `ResolvedProperties`) and drive `ParserEngine`,
//! `UnparserEngine`, `BitReader`, and `BitWriter` over in-memory byte buffers.
//! Isolating the kernel this way allows targeted testing of bit-level framing,
//! delimiter scoping, encoding switches, and scalar edge cases without XML schema
//! front-end overhead.
//!
//! # Architecture & Submodules
//!
//! - `scalars`: delimiter tokenization and rollback, binary/text scalar edge cases,
//!   alignment/bit-order transitions, point-of-uncertainty backtracking, and ASCII
//!   integer fast-path coverage.
//! - `wave_pu12_pu21`: Wave PU12 (Domain 1 framing, dynamic `dfdl:encoding` /
//!   `dfdl:byteOrder`, `leadingSkip`, prefixed lengths) and Wave PU21 (Domain 4 text
//!   number patterns, lax `Inf`/`NaN`, boolean parity, and runtime separator
//!   distinctness checks).
//! - `wave_pu24_pu36`: Wave PU24 and Wave PU36 (Domain 1 I/O, framing, layers,
//!   odd-nibble and over-64-bit binary or UTF-8 prefixed lengths, `LengthKind::Pattern`
//!   MTA/encoding-error rules, and `contentLength(..., 'characters')` scoping).
//!
//! # Key Invariants Tested
//!
//! - **Delimiter & Framing Scoping**: explicit-length containers suspend outer
//!   separators, `leadingSkip` and Mandatory Text Alignment (`MTA`) execute in
//!   spec-defined order relative to `dfdl:bitOrder`, and dynamic `delim_encoding`
//!   overrides are restored on element exit.
//! - **Backtracking & Occurrence Semantics**: recoverable runtime errors in
//!   `dfdl:inputValueCalc` inside undiscriminated choices roll back bitstream and
//!   infoset state; nil matching precedes `emptyElementParsePolicy="treatAsAbsent"`.
//! - **Scalar & Prefix Parity**: text number patterns, non-decimal bases, custom
//!   booleans, and binary/text `prefixLengthType` descriptors round-trip consistently
//!   across `ParserEngine` and `UnparserEngine`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Element Defaults, Nil, and Empty Policies)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, and Bit Order)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (LengthKind and Framing Modes)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Text Boolean Representation)
//! - [Apache Daffodil Layers](https://daffodil.apache.org/layers/) (Layer Framework Semantics)

/// Core scalar parsing, delimiter rollback, framing, alignment, backtracking, and ASCII integer fast-path tests.
mod scalars;

/// Wave PU12 (Domain 1 framing/encoding) and Wave PU21 (Domain 4 text number/boolean) regression tests.
mod wave_pu12_pu21;

/// Wave PU24 and Wave PU36 (Domain 1 I/O, layers, prefix lengths, and pattern-length) regression tests.
mod wave_pu24_pu36;
