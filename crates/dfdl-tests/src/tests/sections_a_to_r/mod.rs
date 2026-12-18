//! Workspace foundation, XML, bitstream, infoset, compiler, and kernel tests (§§A–R).
//!
//! Organizes the incremental bottom-up integration suite across three thematic
//! submodules (`sections_a_to_f`, `sections_g_to_l`, `sections_m_to_r`) that
//! exercise every architectural layer of `dfdl-core` and `dfdl-schema` before
//! full TDML conformance suites are run.
//!
//! # Normative References
//! - [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039) (DFDL processor overview)
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (Infoset model)
//! - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068) (DFDL schema syntax and XML Schema foundation)
//! - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/)

/// Foundation (§A), checked arithmetic and vocabulary (§B), XML parser hardening (§C),
/// MSBF/LSBF bitstream I/O and transactional checkpoints (§D), infoset state and
/// event-stream roundtrips (§E), and manual schema IR construction (§F).
mod sections_a_to_f;
/// Expression parsing and property inheritance (§G), end-to-end schema compilation (§H),
/// bidirectional parse/unparse kernel (§I), sequences and delimiters (§J),
/// fixed and expression-counted arrays (§K), and choice dispatch/discriminators (§L).
mod sections_g_to_l;
/// Nillable elements (§M), alignment and text trimming (§N), `dfdl:inputValueCalc` (§O),
/// assertions and PoU fallback (§P), hidden group references (§Q), and hardening/conformance (§R).
mod sections_m_to_r;
