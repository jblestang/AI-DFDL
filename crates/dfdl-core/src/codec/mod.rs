//! Binary and decimal codecs shared across `dfdl-core`.
//!
//! This module groups low-level physical representation codecs used by both the
//! parser and unparser when converting between wire encodings and Infoset values.
//!
//! Normative reference: [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170).

/// Arbitrary-precision decimal string scaling, structural decomposition, and comparison helpers.
pub(crate) mod decimal;
/// IBM System/390 hexadecimal floating-point (HFP) 32-bit and 64-bit codecs.
pub(crate) mod ibm390;
/// IBM/mainframe packed decimal, BCD, and zoned decimal nibble/digit codecs.
pub(crate) mod packed;
