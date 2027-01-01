//! `dfdl-io`: Transactional `#![no_std]` bit/byte I/O streams and binary numeric codecs.
//!
//! Supplies backtracking-capable `BitReader`/`BitWriter` adapters, `ByteSource`/`ByteSink`
//! abstractions, and low-level physical codecs (`decimal`, `ibm390`, `packed`) depending
//! solely on `dfdl-types`.

#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate alloc;

/// Arbitrary-precision decimal, IBM 390 hex-float, and packed/BCD/IBM4690 codecs.
pub mod codec;
/// Transactional bit- and byte-addressed I/O traits, stream adapters, and checkpoints.
pub mod io;

pub use dfdl_types::{BinaryNumberCheckPolicy, BitOffset, ByteOffset};
pub use io::{
    order_integer_bytes, order_integer_bytes_unparse, push_all, BitCursor, BitOrder, BitReader,
    BitWriter, BoundedSource, ByteOrder, BytePuller, BytePusher, ByteSink, ByteSource, Checkpoint,
    DisconnectReason, FixedSliceByteSink, PullResult, PushResult, SliceByteSource, SlicePuller,
    StreamingByteSource, StreamingConfig, VecByteSink,
};
