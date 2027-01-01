//! Pull-streaming symmetric TX adapter (`MessageSink`) over [`dfdl_core::io::BytePusher`].
//!
//! Mirrors `dfdl_parser::MessageStream` for outgoing frames while keeping the
//! library 100% `#![no_std]` + `alloc` with zero `std::io` or socket dependency.
//!
//! # Architecture
//! ```text
//!   InfosetDocument
//!         │  UnparserEngine::unparse_document (reusing VecByteSink allocation)
//!         ▼
//!   BitWriter<VecByteSink> -> Vec<u8>
//!         │  dfdl_core::io::push_all
//!         ▼
//!   BytePusher (TCP / UART / ring buffer / test sink)
//! ```
//!
//! # Key Invariants
//! - Reuses a single internal [`VecByteSink`] across calls to avoid repeated
//!   heap allocations on steady-state streaming sessions.
//! - Handles partial transport writes transparently via [`push_all`].
//! - Maps transport disconnections (including `Written(0)`) to
//!   [`SendOutcome::Disconnected`] without masking real unparse or schema errors.

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::InfosetDocument;
use dfdl_core::io::{
    push_all, BitOrder, BitWriter, ByteOrder, BytePusher, DisconnectReason, VecByteSink,
};
use dfdl_core::kernel::layer::LayerRegistry;
use dfdl_core::kernel::ValidationMode;
use dfdl_core::limits::ResourceLimits;
use dfdl_sir::SemanticSchema;

use crate::UnparserEngine;

/// Outcome of transmitting a serialized [`InfosetDocument`] via [`MessageSink::send_document`].
#[derive(Debug)]
pub enum SendOutcome {
    /// Entire serialized frame was accepted by the underlying [`BytePusher`].
    Sent {
        /// Number of wire bytes written for this frame.
        bytes: usize,
        /// Non-fatal validation diagnostics accumulated during unparsing.
        validation_errors: Vec<DFDLError>,
    },
    /// Transport disconnected before the complete frame could be transmitted.
    Disconnected(DisconnectReason),
}

/// Symmetric TX counterpart to `dfdl_parser::MessageStream` over any [`BytePusher`].
///
/// Serializes each [`InfosetDocument`] using a compiled [`SemanticSchema`] and
/// streams all resulting wire bytes through [`push_all`] while reusing its
/// internal staging buffer across messages.
pub struct MessageSink<'a, W: BytePusher> {
    /// Compiled DFDL schema describing a single outgoing message (PDU).
    schema: &'a SemanticSchema,
    /// Underlying synchronous byte pusher.
    pusher: W,
    /// Runtime safety limits forwarded to each [`UnparserEngine`] invocation.
    limits: ResourceLimits,
    /// DFDL validation mode applied while unparsing each outgoing message.
    validation_mode: ValidationMode,
    /// Optional isolated layer registry for `#![no_std]` `dfdlx:layer` resolution.
    layer_registry: Option<&'a LayerRegistry>,
    /// Reusable staging buffer avoiding per-message heap reallocation.
    sink: VecByteSink,
    /// Total number of complete frames handed off to `pusher`.
    messages_sent: u64,
    /// Cumulative number of wire bytes written across all sent frames.
    total_bytes_sent: u64,
}

impl<'a, W: BytePusher> MessageSink<'a, W> {
    /// Creates a new [`MessageSink`] wrapping `pusher` with default limits and validation off.
    #[inline]
    #[must_use]
    pub fn new(schema: &'a SemanticSchema, pusher: W) -> Self {
        Self {
            schema,
            pusher,
            limits: ResourceLimits::default(),
            validation_mode: ValidationMode::Off,
            layer_registry: None,
            sink: VecByteSink::new(),
            messages_sent: 0,
            total_bytes_sent: 0,
        }
    }

    /// Configures runtime safety limits applied to every unparsed message.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: ResourceLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configures DFDL validation mode applied while unparsing outgoing messages.
    #[inline]
    #[must_use]
    pub fn with_validation_mode(mut self, mode: ValidationMode) -> Self {
        self.validation_mode = mode;
        self
    }

    /// Attaches an isolated [`LayerRegistry`] for `dfdlx:layer` resolution (works in `#![no_std]`).
    #[inline]
    #[must_use]
    pub fn with_layer_registry(mut self, registry: &'a LayerRegistry) -> Self {
        self.layer_registry = Some(registry);
        self
    }

    /// Returns the total number of complete messages successfully transmitted.
    #[inline]
    #[must_use]
    pub const fn messages_sent(&self) -> u64 {
        self.messages_sent
    }

    /// Returns the cumulative number of bytes written across all transmitted messages.
    #[inline]
    #[must_use]
    pub const fn total_bytes_sent(&self) -> u64 {
        self.total_bytes_sent
    }

    /// Returns a mutable reference to the underlying [`BytePusher`].
    #[inline]
    pub fn pusher_mut(&mut self) -> &mut W {
        &mut self.pusher
    }

    /// Consumes this [`MessageSink`] and returns the underlying [`BytePusher`].
    #[inline]
    pub fn into_inner(self) -> W {
        self.pusher
    }

    /// Unparses `doc` into the reused staging buffer and writes all resulting bytes to `pusher`.
    ///
    /// # Arguments
    /// * `doc` - Logical infoset document to serialize and transmit.
    ///
    /// # Errors
    /// Propagates any schema definition, unparse, or implementation-limit [`DFDLError`].
    /// Transport-level closures are returned as `Ok(SendOutcome::Disconnected(reason))`.
    pub fn send_document(&mut self, doc: &InfosetDocument) -> DFDLResult<SendOutcome> {
        // Clear prior frame bytes while retaining allocated vector capacity.
        self.sink.clear();
        // Temporarily move the staging sink into `BitWriter` without reallocating.
        let staging = core::mem::replace(&mut self.sink, VecByteSink::new());
        let mut writer = BitWriter::new(
            staging,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Execute unparsing inside a scoped block so `writer` is always recovered cleanly.
        let unparse_res = {
            let mut engine = UnparserEngine::new(self.schema, &mut writer).with_limits(self.limits);
            engine.set_validation_mode(self.validation_mode);
            // Attach isolated `#![no_std]` layer registry when configured.
            if let Some(reg) = self.layer_registry {
                engine = engine.with_layer_registry(reg);
            }
            let res = engine.unparse_document(doc);
            let errs = engine.validation_errors().to_vec();
            res.map(|()| errs)
        };

        // Ensure any trailing sub-byte bits are flushed before reclaiming the buffer.
        let validation_errors = match unparse_res {
            Ok(errs) => errs,
            Err(err) => {
                // Reclaim staging capacity even on unparse errors.
                self.sink = writer.into_sink();
                return Err(err);
            }
        };
        if let Err(err) = writer.flush() {
            // Reclaim staging capacity even on flush errors.
            self.sink = writer.into_sink();
            return Err(err);
        }
        // Reclaim the populated staging buffer before calling `push_all`.
        self.sink = writer.into_sink();
        let bytes = self.sink.as_slice();

        // Stream all bytes through `push_all`, handling partial writes automatically.
        match push_all(&mut self.pusher, bytes) {
            Ok(()) => {
                let sent_len = bytes.len();
                // Update lifetime counters using saturating arithmetic.
                self.messages_sent = self.messages_sent.saturating_add(1);
                self.total_bytes_sent = self.total_bytes_sent.saturating_add(sent_len as u64);
                Ok(SendOutcome::Sent {
                    bytes: sent_len,
                    validation_errors,
                })
            }
            Err(reason) => Ok(SendOutcome::Disconnected(reason)),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use dfdl_core::infoset::{DfdlSimpleType, DfdlValue, ElementState, InfosetElement};
    use dfdl_core::io::PushResult;
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledType, LengthKind, LengthUnits, Representation, ResolvedProperties,
        TermKind,
    };

    /// Builds a minimal 2-byte big-endian `xs:unsignedShort` schema.
    fn build_u16_schema() -> SemanticSchema {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            ..ResolvedProperties::default()
        };
        let root_id = b
            .add_term_with_props(
                QName::local("val"),
                TermKind::Element(CompiledElement {
                    name: QName::local("val"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        b.set_root(root_id);
        b.build_semantic().unwrap()
    }

    /// Builds an infoset document containing `<val>{v}</val>`.
    fn make_u16_doc(v: u16) -> InfosetDocument {
        InfosetDocument::with_root(InfosetElement {
            name: QName::local("val"),
            state: ElementState::Value(DfdlValue::UnsignedShort(v)),
            children: Vec::new(),
            is_hidden: false,
            nil_attribute: None,
            location: None,
        })
    }

    /// Test pusher emitting at most 1 byte per call and optionally disconnecting.
    struct OneBytePusher {
        out: Vec<u8>,
        disconnect_after: Option<usize>,
    }

    impl BytePusher for OneBytePusher {
        fn push(&mut self, src: &[u8]) -> PushResult {
            if let Some(limit) = self.disconnect_after {
                if self.out.len() >= limit {
                    return PushResult::Disconnected(DisconnectReason::PeerReset);
                }
            }
            if let Some(&first) = src.first() {
                self.out.push(first);
                PushResult::Written(1)
            } else {
                PushResult::Written(0)
            }
        }
    }

    #[test]
    fn test_message_sink_partial_writes_and_disconnect() {
        let schema = build_u16_schema();
        let mut sink = MessageSink::new(
            &schema,
            OneBytePusher {
                out: Vec::new(),
                disconnect_after: None,
            },
        );
        match sink.send_document(&make_u16_doc(0x1234)).unwrap() {
            SendOutcome::Sent {
                bytes,
                validation_errors,
            } => {
                assert_eq!(bytes, 2);
                assert!(validation_errors.is_empty());
            }
            other => panic!("expected Sent, got {other:?}"),
        }
        match sink.send_document(&make_u16_doc(0xABCD)).unwrap() {
            SendOutcome::Sent { bytes, .. } => assert_eq!(bytes, 2),
            other => panic!("expected Sent, got {other:?}"),
        }
        assert_eq!(sink.messages_sent(), 2);
        assert_eq!(sink.total_bytes_sent(), 4);
        assert_eq!(sink.into_inner().out, [0x12, 0x34, 0xAB, 0xCD]);

        // Disconnect mid-frame returns SendOutcome::Disconnected(PeerReset).
        let mut fail_sink = MessageSink::new(
            &schema,
            OneBytePusher {
                out: Vec::new(),
                disconnect_after: Some(1),
            },
        );
        assert!(matches!(
            fail_sink.send_document(&make_u16_doc(0xCAFE)).unwrap(),
            SendOutcome::Disconnected(DisconnectReason::PeerReset)
        ));
        assert_eq!(fail_sink.messages_sent(), 0);
    }
}
