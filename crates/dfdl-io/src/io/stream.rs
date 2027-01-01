//! Pull-streaming `#![no_std]` byte source and transport-agnostic pull/push traits.
//!
//! Mirrors Apache Daffodil's `InputSourceDataInputStream` / `BucketingInputSource`
//! design without requiring `std::io` or socket types in library code: callers
//! supply a [`BytePuller`] (e.g., a TCP socket adapter in `std`, an RTOS ring
//! buffer, or [`SlicePuller`] for datagrams) and [`StreamingByteSource`] pulls
//! bytes strictly on demand as the DFDL parser requests them.
//!
//! # Architecture
//! ```text
//!   BytePuller (TCP / UART / SlicePuller)
//!         │  pull(&mut [u8]) -> PullResult
//!         ▼
//!   StreamingByteSource<P>   (sliding window + anti-DoS cap + rebase)
//!         │  ByteSource (ensure_available / peek_slice / discard_before)
//!         ▼
//!   BitReader<StreamingByteSource<P>>
//!         │  has_bits / is_at_eof / read_bits / rollback
//!         ▼
//!   ParserEngine (DFDL schema drives exact frame boundaries)
//! ```
//!
//! # Key Invariants
//! - `ensure_available(min_bytes)` stops pulling as soon as `min_bytes` unread
//!   bytes are buffered, preventing deadlocks on request/response protocols.
//! - `peek_slice(n)` and `peek_slice_at(off, n)` return `Some` **only** when
//!   at least `n` bytes are buffered or EOF/disconnect has been reached. Returning
//!   `None` on partial buffers forces delimiter and lookahead matchers onto
//!   their byte-by-byte pull path so delimiters split across packets match cleanly.
//! - `discard_consumed_and_rebase()` reclaims consumed bytes between messages and
//!   resets `base_byte_offset` to `0`, keeping memory O(1 PDU) and preventing
//!   `BitOffset(usize)` overflow over infinite streams (even on 32-bit targets).
//! - Memory growth is strictly bounded by [`StreamingConfig::max_buffer_bytes`]
//!   and uses fallible `try_reserve` allocation; hitting the limit sets
//!   `limit_exceeded` so callers raise `LimitKind::OutOfMemory`.

use alloc::vec::Vec;
use dfdl_types::error::{DFDLError, DFDLResult};
use dfdl_types::util::{checked_add_usize, get_checked, get_slice_checked};
use dfdl_types::{BitOffset, LimitKind, ParseKind};

use crate::io::traits::ByteSource;

/// Transport-agnostic reason explaining why a stream or datagram source ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DisconnectReason {
    /// Clean end-of-stream (e.g., TCP FIN or end of datagram payload).
    GracefulEof,
    /// Remote peer abruptly reset or aborted the connection (e.g., TCP RST).
    PeerReset,
    /// Underlying read/write operation exceeded its configured timeout.
    Timeout,
    /// Local caller or application explicitly closed the connection.
    LocalClose,
    /// Unclassified transport failure carrying an optional OS/driver error code.
    TransportError(i32),
}

/// Outcome of a single [`BytePuller::pull`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullResult {
    /// Read `n` bytes into the prefix of `dst` (`n == 0` is treated as graceful EOF).
    Bytes(usize),
    /// Clean end-of-stream reached with zero additional bytes available.
    Eof,
    /// Transport disconnected before filling `dst`.
    Disconnected(DisconnectReason),
}

/// Outcome of a single [`BytePusher::push`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushResult {
    /// Successfully wrote `n` bytes from the prefix of `src`.
    Written(usize),
    /// Transport disconnected before accepting more bytes.
    Disconnected(DisconnectReason),
}

/// Blocking or synchronous byte puller backing [`StreamingByteSource`].
///
/// Implementations may wrap `std::net::TcpStream`, embedded UART/DMA rings,
/// RTOS queues, or in-memory slices ([`SlicePuller`]).
pub trait BytePuller {
    /// Pulls up to `dst.len()` bytes into `dst`.
    ///
    /// Returning `PullResult::Bytes(0)` is normalized to `PullResult::Eof`.
    fn pull(&mut self, dst: &mut [u8]) -> PullResult;
}

/// Blanket forwarding implementation for mutable references to any [`BytePuller`].
impl<T: BytePuller + ?Sized> BytePuller for &mut T {
    #[inline]
    fn pull(&mut self, dst: &mut [u8]) -> PullResult {
        (**self).pull(dst)
    }
}

/// Symmetric transport-agnostic byte pusher for serialized (unparsed) output frames.
pub trait BytePusher {
    /// Writes up to `src.len()` bytes from `src` to the underlying transport.
    fn push(&mut self, src: &[u8]) -> PushResult;
}

/// Blanket forwarding implementation for mutable references to any [`BytePusher`].
impl<T: BytePusher + ?Sized> BytePusher for &mut T {
    #[inline]
    fn push(&mut self, src: &[u8]) -> PushResult {
        (**self).push(src)
    }
}

/// Loops [`BytePusher::push`] until all bytes of `data` are written or the transport disconnects.
///
/// Handles partial writes by advancing `offset` by `n.min(tail.len())` on every iteration.
/// Treats `PushResult::Written(0)` as `DisconnectReason::TransportError(0)` to prevent
/// infinite loops on misbehaving sinks.
///
/// # Arguments
/// * `pusher` - Mutable reference to a transport implementing [`BytePusher`].
/// * `data` - Complete serialized byte slice to transmit.
///
/// # Errors
/// Returns the [`DisconnectReason`] if the transport disconnects before all bytes are sent.
pub fn push_all<W: BytePusher + ?Sized>(
    pusher: &mut W,
    data: &[u8],
) -> Result<(), DisconnectReason> {
    // Track how many prefix bytes of `data` have already been accepted by `pusher`.
    let mut offset = 0usize;
    while offset < data.len() {
        // Slice remaining untransmitted suffix without panicking.
        let Some(tail) = data.get(offset..) else {
            break;
        };
        match pusher.push(tail) {
            PushResult::Written(0) => {
                // Zero-byte write without EOF/error would spin forever; fail closed.
                return Err(DisconnectReason::TransportError(0));
            }
            PushResult::Written(n) => {
                // Clamp returned byte count to `tail.len()` to guard against buggy pushers.
                offset = offset.saturating_add(n.min(tail.len()));
            }
            PushResult::Disconnected(reason) => return Err(reason),
        }
    }
    Ok(())
}

/// In-memory [`BytePuller`] serving datagrams or deterministically chunked byte slices.
///
/// Enables identical streaming APIs across TCP streams, UDP datagrams, and unit tests.
#[derive(Debug, Clone, Copy)]
pub struct SlicePuller<'a> {
    /// Immutable payload backing this puller.
    data: &'a [u8],
    /// Current 0-based read cursor into `data`.
    pos: usize,
    /// Maximum number of bytes yielded per `pull` call (`>= 1`).
    chunk_size: usize,
}

impl<'a> SlicePuller<'a> {
    /// Creates a puller yielding the entire `data` slice in a single pull (ideal for datagrams).
    #[inline]
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            chunk_size: usize::MAX,
        }
    }

    /// Creates a puller yielding at most `chunk_size` bytes per `pull` call.
    ///
    /// A `chunk_size` of `0` is clamped to `1` so progress is always guaranteed.
    #[inline]
    #[must_use]
    pub const fn with_chunk_size(data: &'a [u8], chunk_size: usize) -> Self {
        let clamped = if chunk_size == 0 { 1 } else { chunk_size };
        Self {
            data,
            pos: 0,
            chunk_size: clamped,
        }
    }
}

impl BytePuller for SlicePuller<'_> {
    /// Copies up to `min(dst.len(), self.chunk_size)` remaining bytes into `dst`.
    fn pull(&mut self, dst: &mut [u8]) -> PullResult {
        let rem = self.data.len().saturating_sub(self.pos);
        if rem == 0 {
            return PullResult::Eof;
        }
        let n = rem.min(dst.len()).min(self.chunk_size);
        let (Some(src_slice), Some(dst_slice)) = (
            self.data.get(self.pos..self.pos.saturating_add(n)),
            dst.get_mut(..n),
        ) else {
            return PullResult::Eof;
        };
        dst_slice.copy_from_slice(src_slice);
        self.pos = self.pos.saturating_add(n);
        PullResult::Bytes(n)
    }
}

/// Configuration bounds for [`StreamingByteSource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamingConfig {
    /// Maximum number of bytes retained simultaneously in the sliding window (anti-DoS cap).
    pub max_buffer_bytes: usize,
    /// Target byte count requested per underlying [`BytePuller::pull`] call.
    pub read_chunk_size: usize,
}

impl Default for StreamingConfig {
    /// Defaults to a 16 MiB sliding-window cap and 4 KiB read chunks.
    fn default() -> Self {
        Self {
            max_buffer_bytes: 16 * 1024 * 1024,
            read_chunk_size: 4096,
        }
    }
}

/// Sliding-window [`ByteSource`] pulling bytes on demand from a [`BytePuller`].
///
/// Tracks an active byte window `[base_byte_offset .. base_byte_offset + buf.len()]`
/// so DFDL points of uncertainty can backtrack across already-pulled packets while
/// `discard_consumed_and_rebase()` releases completed messages between frames.
#[derive(Debug)]
pub struct StreamingByteSource<P: BytePuller> {
    /// Underlying synchronous byte puller.
    puller: P,
    /// Buffered bytes covering `[base_byte_offset .. base_byte_offset + buf.len()]`.
    buf: Vec<u8>,
    /// Logical byte offset corresponding to `buf[0]` since the last rebase.
    base_byte_offset: usize,
    /// Cursor index within `buf` (invariant: `cursor_byte <= buf.len()`).
    cursor_byte: usize,
    /// Total bytes discarded across all compactions/rebases (never overflows on 32-bit targets).
    total_bytes_discarded: u64,
    /// True once EOF or a transport disconnection has been observed.
    eof: bool,
    /// Captured disconnection cause once `eof` becomes `true`.
    disconnect_reason: Option<DisconnectReason>,
    /// True if pulling stopped due to `max_buffer_bytes` or `try_reserve` OOM.
    limit_exceeded: bool,
    /// Window capacity and chunking configuration.
    config: StreamingConfig,
}

impl<P: BytePuller> StreamingByteSource<P> {
    /// Wraps `puller` using [`StreamingConfig::default`].
    #[inline]
    #[must_use]
    pub fn new(puller: P) -> Self {
        Self::with_config(puller, StreamingConfig::default())
    }

    /// Wraps `puller` with an explicit [`StreamingConfig`].
    #[inline]
    #[must_use]
    pub fn with_config(puller: P, config: StreamingConfig) -> Self {
        Self {
            puller,
            buf: Vec::new(),
            base_byte_offset: 0,
            cursor_byte: 0,
            total_bytes_discarded: 0,
            eof: false,
            disconnect_reason: None,
            limit_exceeded: false,
            config: StreamingConfig {
                max_buffer_bytes: config.max_buffer_bytes.max(1),
                read_chunk_size: config.read_chunk_size.max(1),
            },
        }
    }

    /// Returns the observed disconnection reason, if EOF or disconnect has occurred.
    #[inline]
    #[must_use]
    pub const fn disconnect_reason(&self) -> Option<DisconnectReason> {
        self.disconnect_reason
    }

    /// Returns `true` once the puller has signaled EOF or disconnection.
    #[inline]
    #[must_use]
    pub const fn is_eof_reached(&self) -> bool {
        self.eof
    }

    /// Returns the total number of bytes currently held in the sliding buffer.
    #[inline]
    #[must_use]
    pub fn buffered_bytes(&self) -> usize {
        self.buf.len()
    }

    /// Returns the cumulative number of bytes logically consumed since stream creation.
    #[inline]
    #[must_use]
    pub fn total_bytes_consumed(&self) -> u64 {
        self.total_bytes_discarded
            .saturating_add(self.cursor_byte as u64)
    }

    /// Consumes this source and returns the inner [`BytePuller`].
    #[inline]
    pub fn into_inner(self) -> P {
        self.puller
    }

    /// Returns a mutable reference to the inner [`BytePuller`].
    #[inline]
    pub fn puller_mut(&mut self) -> &mut P {
        &mut self.puller
    }

    /// Drains all consumed bytes `[0..cursor_byte]` and resets `base_byte_offset` to `0`.
    ///
    /// Call only at a top-level boundary where no active backtracking checkpoint refers to
    /// positions before the current cursor (e.g., between framed protocol messages).
    /// Any unread tail bytes belonging to subsequent messages remain intact at `buf[0..]`,
    /// preserving stream continuity while reclaiming heap memory back to O(1 PDU).
    ///
    /// # Overflow Safety
    /// Accumulates discarded counts in `total_bytes_discarded: u64` and resets
    /// `base_byte_offset` to `0`, preventing `BitOffset(usize)` saturation even on
    /// long-lived connections running on 32-bit embedded targets.
    pub fn discard_consumed_and_rebase(&mut self) {
        if self.cursor_byte > 0 {
            // Clamp drain distance defensively to `self.buf.len()`.
            let drain_len = self.cursor_byte.min(self.buf.len());
            self.buf.drain(..drain_len);
            // Record discarded bytes in the 64-bit lifetime counter.
            self.total_bytes_discarded =
                self.total_bytes_discarded.saturating_add(drain_len as u64);
            // Reset relative cursor so unread tail starts at index 0.
            self.cursor_byte = 0;
        }
        // Reset logical origin so infinite streams never saturate `BitOffset(usize)`.
        self.base_byte_offset = 0;
    }

    /// Returns unread buffered bytes from `cursor_byte` to `buf.len()`.
    #[inline]
    fn buffered_unread(&self) -> usize {
        // Guard against underflow via saturating subtraction.
        self.buf.len().saturating_sub(self.cursor_byte)
    }

    /// Builds the appropriate error when pulling stops before satisfying `needed_bits`.
    ///
    /// Prioritizes `LimitKind::OutOfMemory` over `ParseKind::InsufficientData` so callers
    /// never confuse an anti-DoS buffer-cap breach with a peer truncation.
    #[cold]
    fn short_read_err(&self, needed_bits: usize, msg: &'static str) -> DFDLError {
        if self.limit_exceeded {
            // Buffer cap or fallible allocation failure is always fatal.
            DFDLError::limit_static(
                LimitKind::OutOfMemory,
                "Implementation Limit: Streaming byte source buffer limit exceeded",
            )
        } else {
            // Attach exact shortage hint so callers know how many bits were requested.
            DFDLError::parse_static(ParseKind::InsufficientData, msg)
                .with_shortage_bits(needed_bits)
        }
    }
}

impl<P: BytePuller> ByteSource for StreamingByteSource<P> {
    /// Pulls chunks on demand until at least `min_bytes` unread bytes are buffered,
    /// EOF/disconnect is reached, or `max_buffer_bytes` / OOM is hit.
    ///
    /// Stops immediately once `buffered_unread() >= min_bytes` so request/response
    /// protocols never block waiting for bytes belonging to a future turn.
    fn ensure_available(&mut self, min_bytes: usize) -> usize {
        // Loop only while demand exceeds buffered unread data and transport remains open.
        while self.buffered_unread() < min_bytes && !self.eof && !self.limit_exceeded {
            let old_len = self.buf.len();
            // Compute remaining headroom before hitting the configured anti-DoS cap.
            let room = self.config.max_buffer_bytes.saturating_sub(old_len);
            if room == 0 {
                // Record limit breach so callers report ImplementationLimit instead of EOF.
                self.limit_exceeded = true;
                break;
            }
            // Pull at most `read_chunk_size`, capped to remaining window headroom.
            let want = self.config.read_chunk_size.min(room);
            // Fallible reservation prevents panics/aborts on embedded or constrained targets.
            if self.buf.try_reserve(want).is_err() {
                self.limit_exceeded = true;
                break;
            }
            // Compute target buffer length with checked arithmetic.
            let new_len = match checked_add_usize(old_len, want) {
                Ok(len) => len,
                Err(_) => {
                    self.limit_exceeded = true;
                    break;
                }
            };
            // Expose an initialized slice directly to the puller to avoid a secondary copy.
            self.buf.resize(new_len, 0);
            let pull_res = match self.buf.get_mut(old_len..new_len) {
                Some(dst) => self.puller.pull(dst),
                None => {
                    // Defensive rollback in case slice range could not be formed.
                    self.buf.truncate(old_len);
                    self.limit_exceeded = true;
                    break;
                }
            };
            match pull_res {
                PullResult::Bytes(0) | PullResult::Eof => {
                    // Normalize zero-byte reads to graceful EOF and drop the unused tail.
                    self.buf.truncate(old_len);
                    self.eof = true;
                    if self.disconnect_reason.is_none() {
                        self.disconnect_reason = Some(DisconnectReason::GracefulEof);
                    }
                }
                PullResult::Bytes(n) => {
                    // Clamp `n` to `want` and shrink buffer down to bytes actually received.
                    let accepted = n.min(want);
                    self.buf.truncate(old_len.saturating_add(accepted));
                }
                PullResult::Disconnected(reason) => {
                    // Drop unused tail and preserve the exact transport disconnect reason.
                    self.buf.truncate(old_len);
                    self.eof = true;
                    if self.disconnect_reason.is_none() {
                        self.disconnect_reason = Some(reason);
                    }
                }
            }
        }
        // Report total unread bytes now resident in the buffer.
        self.buffered_unread()
    }

    /// Reads and consumes the next byte, pulling from the transport if the buffer is empty.
    fn read_byte(&mut self) -> DFDLResult<u8> {
        if self.buffered_unread() == 0 {
            let _ = self.ensure_available(1);
        }
        let b = *get_checked(&self.buf, self.cursor_byte).map_err(|_| {
            self.short_read_err(8, "Unexpected end of data in streaming byte source")
        })?;
        self.cursor_byte = checked_add_usize(self.cursor_byte, 1)?;
        Ok(b)
    }

    /// Reads exactly `dst.len()` bytes, pulling on demand until fulfilled or ended.
    fn read_bytes(&mut self, dst: &mut [u8]) -> DFDLResult<()> {
        if dst.is_empty() {
            return Ok(());
        }
        if self.buffered_unread() < dst.len() {
            let _ = self.ensure_available(dst.len());
        }
        let sub = get_slice_checked(&self.buf, self.cursor_byte, dst.len()).map_err(|_| {
            self.short_read_err(
                dst.len().saturating_mul(8),
                "Unexpected end of data reading byte block from stream",
            )
        })?;
        dst.copy_from_slice(sub);
        self.cursor_byte = checked_add_usize(self.cursor_byte, dst.len())?;
        Ok(())
    }

    /// Returns the current 0-based byte-aligned `BitOffset` relative to the last rebase.
    fn position(&self) -> BitOffset {
        BitOffset(
            self.base_byte_offset
                .saturating_add(self.cursor_byte)
                .saturating_mul(8),
        )
    }

    /// Seeks backward within the retained window or forward (pulling on demand).
    ///
    /// Rejects unaligned bit offsets and offsets strictly before `base_byte_offset`
    /// (already reclaimed by [`Self::discard_consumed_and_rebase`] or
    /// [`ByteSource::discard_before`]).
    fn set_position(&mut self, pos: BitOffset) -> DFDLResult<()> {
        // `ByteSource` positions must always fall on an 8-bit boundary.
        let byte_pos = pos.to_byte_offset().ok_or_else(|| {
            DFDLError::parse_static(
                ParseKind::InputSourceError,
                "Byte source position must be byte-aligned",
            )
        })?;
        // Refuse seeks into bytes already evicted from the sliding window.
        if byte_pos.0 < self.base_byte_offset {
            return Err(DFDLError::parse_static(
                ParseKind::InputSourceError,
                "Attempted to seek before discarded streaming window",
            ));
        }
        // Convert logical offset to an index relative to `self.buf[0]`.
        let rel = byte_pos.0.saturating_sub(self.base_byte_offset);
        if rel > self.buf.len() {
            // Forward skip into unpulled bytes: request exact byte delta from the transport.
            let needed_from_cursor = rel.saturating_sub(self.cursor_byte);
            let _ = self.ensure_available(needed_from_cursor);
        }
        // Commit cursor if the requested offset is now buffered; distinguish cap breach vs EOF.
        if rel <= self.buf.len() {
            self.cursor_byte = rel;
            Ok(())
        } else if self.limit_exceeded {
            Err(DFDLError::limit_static(
                LimitKind::OutOfMemory,
                "Implementation Limit: Streaming byte source buffer limit exceeded",
            ))
        } else {
            Err(DFDLError::parse_static(
                ParseKind::InputSourceError,
                "Attempted to seek past end of streaming byte source",
            ))
        }
    }

    /// Returns currently buffered unread bytes without blocking on the puller.
    fn remaining_bytes(&self) -> usize {
        self.buffered_unread()
    }

    /// Returns a contiguous slice **only** when `max_bytes` are buffered or EOF is reached.
    ///
    /// Returning `None` on partial buffers forces delimiter/lookahead matchers onto
    /// byte-by-byte reads so boundaries split across transport packets match cleanly.
    fn peek_slice(&self, max_bytes: usize) -> Option<&[u8]> {
        // Never expose a truncated slice while additional bytes may still arrive.
        let avail = self.buffered_unread();
        if avail < max_bytes && !self.eof {
            return None;
        }
        // Clamp slice length to available unread bytes.
        let take = avail.min(max_bytes);
        self.buf
            .get(self.cursor_byte..self.cursor_byte.saturating_add(take))
    }

    /// Returns a contiguous slice at `byte_offset` **only** when `max_bytes` are buffered or EOF is reached.
    ///
    /// Returns `None` if `byte_offset` precedes the retained window or lies past `buf.len()`.
    fn peek_slice_at(&self, byte_offset: usize, max_bytes: usize) -> Option<&[u8]> {
        // Translate absolute offset relative to `base_byte_offset`.
        let rel = byte_offset.checked_sub(self.base_byte_offset)?;
        if rel > self.buf.len() {
            return None;
        }
        // Enforce identical partial-buffer guard as `peek_slice`.
        let avail = self.buf.len().saturating_sub(rel);
        if avail < max_bytes && !self.eof {
            return None;
        }
        let take = avail.min(max_bytes);
        self.buf.get(rel..rel.saturating_add(take))
    }

    /// Always returns `true` for `StreamingByteSource`.
    #[inline]
    fn is_streaming(&self) -> bool {
        true
    }

    /// Returns `true` when `max_buffer_bytes` or `try_reserve` stopped further pulling.
    #[inline]
    fn is_limit_exceeded(&self) -> bool {
        self.limit_exceeded
    }

    /// Drops buffered bytes strictly prior to `bit_pos` while preserving logical offsets.
    ///
    /// Clamped to `self.cursor_byte` so unread bytes are never evicted.
    fn discard_before(&mut self, bit_pos: BitOffset) {
        // Convert bit position to whole bytes and compute evictable prefix length.
        let byte_pos = bit_pos.0 / 8;
        let drop_n = byte_pos
            .saturating_sub(self.base_byte_offset)
            .min(self.cursor_byte);
        if drop_n > 0 {
            // Drain evicted bytes and advance base offset without resetting positions.
            self.buf.drain(..drop_n);
            self.base_byte_offset = self.base_byte_offset.saturating_add(drop_n);
            self.cursor_byte = self.cursor_byte.saturating_sub(drop_n);
            self.total_bytes_discarded = self.total_bytes_discarded.saturating_add(drop_n as u64);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// Puller that yields scripted events (`Bytes`, `Disconnected`, `Eof`) for edge-case tests.
    struct ScriptedPuller {
        chunks: Vec<Result<Vec<u8>, DisconnectReason>>,
        idx: usize,
    }

    impl BytePuller for ScriptedPuller {
        fn pull(&mut self, dst: &mut [u8]) -> PullResult {
            let Some(item) = self.chunks.get(self.idx) else {
                return PullResult::Eof;
            };
            match item {
                Ok(bytes) => {
                    let n = bytes.len().min(dst.len());
                    if let (Some(src), Some(out)) = (bytes.get(..n), dst.get_mut(..n)) {
                        out.copy_from_slice(src);
                    }
                    self.idx = self.idx.saturating_add(1);
                    PullResult::Bytes(n)
                }
                Err(reason) => {
                    self.idx = self.idx.saturating_add(1);
                    PullResult::Disconnected(*reason)
                }
            }
        }
    }

    #[test]
    fn test_trickle_reads_peek_and_backtracking() {
        let data = b"ABCD\r\nEF";
        let mut src = StreamingByteSource::with_config(
            SlicePuller::with_chunk_size(data, 1),
            StreamingConfig {
                max_buffer_bytes: 64,
                read_chunk_size: 1,
            },
        );
        // Before pulling anything, peeking >0 bytes while !eof must return None.
        assert_eq!(src.peek_slice(2), None);
        assert_eq!(src.ensure_available(3), 3);
        assert_eq!(src.peek_slice(3), Some(&b"ABC"[..]));
        // Requesting 4 bytes when only 3 are buffered and !eof must return None.
        assert_eq!(src.peek_slice(4), None);
        assert_eq!(src.read_byte().unwrap(), b'A');
        assert_eq!(src.position(), BitOffset(8));

        // Forward seek into unpulled bytes pulls on demand.
        src.set_position(BitOffset(48)).unwrap(); // byte 6 == b'E'
        assert_eq!(src.read_byte().unwrap(), b'E');

        // Backtracking to byte 1 works across previously pulled chunks.
        src.set_position(BitOffset(8)).unwrap();
        assert_eq!(src.read_byte().unwrap(), b'B');

        // Consume through '\n', then rebase while preserving unread tail "EF".
        let mut tail = [0u8; 4];
        src.read_bytes(&mut tail).unwrap();
        assert_eq!(&tail, b"CD\r\n");
        src.discard_consumed_and_rebase();
        assert_eq!(src.position(), BitOffset(0));
        assert_eq!(src.total_bytes_consumed(), 6);
        // Only `b'E'` (byte 6) was pulled by the forward seek; `b'F'` is pulled lazily below.
        assert_eq!(src.buffered_bytes(), 1);
        assert_eq!(src.read_byte().unwrap(), b'E');
        assert_eq!(src.read_byte().unwrap(), b'F');
        assert_eq!(src.ensure_available(1), 0);
        assert_eq!(src.disconnect_reason(), Some(DisconnectReason::GracefulEof));
        // Once EOF is reached, short peek_slice returns remaining slice instead of None.
        assert_eq!(src.peek_slice(4), Some(&[][..]));
    }

    #[test]
    fn test_ensure_available_stops_without_overpulling() {
        let mut pull_count = 0usize;
        struct CountingPuller<'a> {
            calls: &'a mut usize,
        }
        impl BytePuller for CountingPuller<'_> {
            fn pull(&mut self, dst: &mut [u8]) -> PullResult {
                *self.calls = self.calls.saturating_add(1);
                if let Some(first) = dst.first_mut() {
                    *first = 0xAA;
                    PullResult::Bytes(1)
                } else {
                    PullResult::Eof
                }
            }
        }
        let mut src = StreamingByteSource::with_config(
            CountingPuller {
                calls: &mut pull_count,
            },
            StreamingConfig {
                max_buffer_bytes: 16,
                read_chunk_size: 8,
            },
        );
        assert_eq!(src.ensure_available(2), 2);
        assert_eq!(src.buffered_bytes(), 2);
        assert_eq!(pull_count, 2);
    }

    #[test]
    fn test_max_buffer_bytes_and_disconnect_reasons() {
        let mut src = StreamingByteSource::with_config(
            SlicePuller::new(b"1234567890"),
            StreamingConfig {
                max_buffer_bytes: 4,
                read_chunk_size: 8,
            },
        );
        assert_eq!(src.ensure_available(6), 4);
        assert!(src.is_limit_exceeded());
        let mut buf = [0u8; 6];
        let err = src.read_bytes(&mut buf).unwrap_err();
        assert_eq!(
            err.kind,
            dfdl_types::error::DFDLErrorKind::ImplementationLimit
        );

        for reason in [
            DisconnectReason::PeerReset,
            DisconnectReason::Timeout,
            DisconnectReason::LocalClose,
            DisconnectReason::TransportError(104),
        ] {
            let mut s = StreamingByteSource::new(ScriptedPuller {
                chunks: alloc::vec![Ok(b"ab".to_vec()), Err(reason)],
                idx: 0,
            });
            let mut out = [0u8; 4];
            let e = s.read_bytes(&mut out).unwrap_err();
            assert_eq!(e.kind, dfdl_types::error::DFDLErrorKind::Parse);
            assert_eq!(e.shortage_bits(), Some(32));
            assert_eq!(s.disconnect_reason(), Some(reason));
        }
    }

    #[test]
    fn test_push_all_partial_and_disconnect() {
        struct PartialPusher {
            out: Vec<u8>,
            fail_after: Option<usize>,
        }
        impl BytePusher for PartialPusher {
            fn push(&mut self, src: &[u8]) -> PushResult {
                if let Some(limit) = self.fail_after {
                    if self.out.len() >= limit {
                        return PushResult::Disconnected(DisconnectReason::PeerReset);
                    }
                }
                let n = src.len().min(2);
                if let Some(slice) = src.get(..n) {
                    self.out.extend_from_slice(slice);
                }
                PushResult::Written(n)
            }
        }
        let mut p = PartialPusher {
            out: Vec::new(),
            fail_after: None,
        };
        assert_eq!(push_all(&mut p, b"abcdefg"), Ok(()));
        assert_eq!(p.out, b"abcdefg");

        let mut p_fail = PartialPusher {
            out: Vec::new(),
            fail_after: Some(2),
        };
        assert_eq!(
            push_all(&mut p_fail, b"abcdef"),
            Err(DisconnectReason::PeerReset)
        );
    }
}
