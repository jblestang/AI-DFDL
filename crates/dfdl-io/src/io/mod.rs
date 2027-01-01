//! Transactional Bit and Byte I/O substrate module.
//!
//! Aligned with DFDL 1.0 §9.2 Data Syntax Grammar, providing deterministic,
//! backtracking-capable stream primitives for parsing and unparsing binary and
//! textual data.
//!
//! # Architecture
//! - `traits`: Core I/O traits (`ByteSource`, `ByteSink`), ordering enums
//!   (`ByteOrder`, `BitOrder`), and transactional `Checkpoint` snapshots.
//! - `bitstream`: Bit-addressed `BitReader` and `BitWriter` adapters handling
//!   sub-byte bit offsets, bit ordering, and rollback checkpoints.
//! - `source`: Byte-aligned input implementations (`SliceByteSource`, `BoundedSource`)
//!   with zero-copy slice peeking and explicit-length region enforcement.
//! - `sink`: Byte-aligned output implementations (`FixedSliceByteSink`, `VecByteSink`)
//!   with rollback truncation and fallible allocation.
//! - `byte_order`: Arbitrary-width (`1..=64` bits) integer byte-order reordering
//!   helpers for parsing and unparsing.
//!
//! # Key Invariants
//! - All `ByteSource` and `ByteSink` seek operations (`set_position`) require
//!   byte-aligned `BitOffset` values (multiples of 8 bits).
//! - Speculative parsing and unparsing rely on `Checkpoint` and `set_position`
//!   rollbacks without allocating or mutating state beyond active cursors.
//! - Allocation and index arithmetic use fallible/checked operations to prevent
//!   panics or OOM aborts on malformed inputs.
//!
//! # Normative References
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Data Syntax Grammar)
//! - [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139) (Byte Order)
//! - [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140) (Bit Order)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Length Units and Framing)

// Submodules composing the transactional bit and byte I/O layer.
pub mod bitstream;
pub mod byte_order;
pub mod sink;
pub mod source;
pub mod stream;
pub mod traits;

// Primary public API re-exports for convenient access from `dfdl_core::io`.
pub use bitstream::{BitReader, BitWriter};
pub use byte_order::{order_integer_bytes, order_integer_bytes_unparse};
pub use sink::{FixedSliceByteSink, VecByteSink};
pub use source::{BoundedSource, SliceByteSource};
pub use stream::{
    push_all, BytePuller, BytePusher, DisconnectReason, PullResult, PushResult, SlicePuller,
    StreamingByteSource, StreamingConfig,
};
pub use traits::{BitCursor, BitOrder, ByteOrder, ByteSink, ByteSource, Checkpoint};
