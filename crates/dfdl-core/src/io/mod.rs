//! Transactional Bit and Byte I/O substrate module.
//!
//! Aligned with DFDL 1.0 §9.2 Data Syntax Grammar.
//!
//! Normative reference: [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108), [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144).

pub mod bitstream;
pub mod byte_order;
pub mod sink;
pub mod source;
pub mod traits;

pub use bitstream::{BitReader, BitWriter};
pub use byte_order::{order_integer_bytes, order_integer_bytes_unparse};
pub use sink::{FixedSliceByteSink, VecByteSink};
pub use source::{BoundedSource, SliceByteSource};
pub use traits::{BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
