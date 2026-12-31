//! Binary and decimal codecs shared across `dfdl-core`.
//!
//! This module groups low-level physical representation codecs used by both the
//! parser and unparser when converting between wire encodings and Infoset values.
//!
//! Normative reference: [DFDL 1.0 §13.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570164), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172).

/// Binary boolean decoding helper (`DFDL 1.0 §13.10`).
pub mod boolean;
/// Arbitrary-precision decimal string scaling, structural decomposition, and comparison helpers.
pub mod decimal;
/// IBM System/390 hexadecimal floating-point (HFP) 32-bit and 64-bit codecs.
pub mod ibm390;
/// IBM/mainframe packed decimal, BCD, and IBM 4690 nibble/digit codecs.
pub mod packed;

pub use boolean::decode_binary_boolean_bits;
