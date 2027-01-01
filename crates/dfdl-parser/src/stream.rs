//! Pull-streaming message session (`MessageStream`) and transport-agnostic
//! multi-layer protocol routing (`LayeredRouter`).
//!
//! Built directly on [`dfdl_core::io::StreamingByteSource`] so framing is
//! driven 100% by the compiled DFDL schema (fixed/explicit/prefixed lengths,
//! delimiters, and `dfdlx:layer` transforms) with zero re-parsing and zero
//! `std::io` dependency.
//!
//! # Architecture
//! - [`MessageStream`] presents one unified API for both byte streams
//!   ([`StreamMode::Stream`], e.g., TCP) and discrete packets
//!   ([`StreamMode::Datagram`], e.g., UDP/L2). Between messages on an open
//!   stream, consumed bytes are discarded and the logical offset is rebased
//!   so memory stays O(1 PDU) over infinite connections.
//! - [`LayeredRouter`] decodes decoupled protocol stacks
//!   (`L0 -> L1 -> ... -> Lk`) from any parsed outer [`InfosetDocument`],
//!   independent of whether the outer frame came from TCP, UDP, or memory.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult, ErrorClass};
use dfdl_core::infoset::{DfdlValue, ElementState, InfosetDocument, InfosetElement, InfosetNode};
use dfdl_core::io::{
    BitOrder, BitReader, ByteOrder, BytePuller, DisconnectReason, SliceByteSource,
    StreamingByteSource, StreamingConfig,
};
use dfdl_core::kernel::layer::LayerRegistry;
use dfdl_core::limits::ResourceLimits;
use dfdl_core::ParseKind;
use dfdl_sir::semantic::SemanticSchema;

use crate::{ParserEngine, ValidationMode};

/// Framing boundary semantics enforced by [`MessageStream`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamMode {
    /// Continuous byte stream (e.g., TCP): parses one message at a time without
    /// requiring EOF and compacts consumed bytes between messages.
    #[default]
    Stream,
    /// Discrete packet/datagram (e.g., UDP, L2 frame): enforces full consumption
    /// of the payload (rejecting trailing leftover bytes) and yields at most one message.
    Datagram,
}

/// Summary emitted when a [`MessageStream`] closes cleanly or abruptly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisconnectReport {
    /// Transport-reported disconnection reason.
    pub reason: DisconnectReason,
    /// Total number of complete messages decoded prior to disconnection.
    pub messages_decoded: u64,
    /// Cumulative number of bytes consumed from the underlying puller.
    pub total_bytes_consumed: u64,
    /// Unparsed bytes left buffered when disconnection occurred (`> 0` on truncation).
    pub trailing_bytes: usize,
}

/// Outcome of polling the next message from [`MessageStream`].
#[derive(Debug)]
pub enum StreamItem<T> {
    /// A complete message was decoded.
    Message(T),
    /// The transport disconnected cleanly between messages (`trailing_bytes == 0`).
    Disconnected(DisconnectReport),
    /// The transport disconnected mid-message before the frame could finish.
    TruncatedDisconnect {
        /// Diagnostic report capturing reason and byte counts.
        report: DisconnectReport,
        /// Underlying parse error describing what data was missing.
        error: DFDLError,
    },
}

/// Unified pull-streaming message decoder for TCP-like streams and UDP-like datagrams.
///
/// The DFDL schema itself defines frame boundaries; no external `FramingHint` is required.
pub struct MessageStream<'a, P: BytePuller> {
    /// Compiled DFDL schema describing a single top-level message (PDU).
    schema: &'a SemanticSchema,
    /// Pull-streaming bit reader preserving sub-byte alignment and backtracking state.
    reader: BitReader<StreamingByteSource<P>>,
    /// Stream vs. strict single-datagram framing semantics.
    mode: StreamMode,
    /// Runtime safety limits forwarded to each [`ParserEngine`] invocation.
    limits: ResourceLimits,
    /// DFDL validation mode forwarded to each [`ParserEngine`] invocation.
    validation_mode: ValidationMode,
    /// Optional isolated layer registry for `#![no_std]` `dfdlx:layer` resolution.
    layer_registry: Option<&'a LayerRegistry>,
    /// Number of complete messages emitted so far.
    messages_decoded: u64,
    /// Prevents reading a second message after consuming a single datagram.
    datagram_consumed: bool,
}

impl<'a, P: BytePuller> MessageStream<'a, P> {
    /// Creates a stream-mode decoder using default buffering bounds.
    #[inline]
    #[must_use]
    pub fn new(schema: &'a SemanticSchema, puller: P) -> Self {
        Self::with_config(
            schema,
            puller,
            StreamMode::Stream,
            StreamingConfig::default(),
        )
    }

    /// Creates a strict datagram-mode decoder enforcing exact payload consumption.
    #[inline]
    #[must_use]
    pub fn new_datagram(schema: &'a SemanticSchema, puller: P) -> Self {
        Self::with_config(
            schema,
            puller,
            StreamMode::Datagram,
            StreamingConfig::default(),
        )
    }

    /// Creates a decoder with explicit [`StreamMode`] and [`StreamingConfig`].
    #[must_use]
    pub fn with_config(
        schema: &'a SemanticSchema,
        puller: P,
        mode: StreamMode,
        config: StreamingConfig,
    ) -> Self {
        let source = StreamingByteSource::with_config(puller, config);
        let reader = BitReader::new(
            source,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        Self {
            schema,
            reader,
            mode,
            limits: ResourceLimits::default(),
            validation_mode: ValidationMode::Off,
            layer_registry: None,
            messages_decoded: 0,
            datagram_consumed: false,
        }
    }

    /// Configures runtime safety limits applied to every decoded message.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: ResourceLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configures DFDL validation mode applied to every decoded message.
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

    /// Returns the number of complete messages decoded so far.
    #[inline]
    #[must_use]
    pub const fn messages_decoded(&self) -> u64 {
        self.messages_decoded
    }

    /// Returns the cumulative number of bytes logically consumed from the transport.
    #[inline]
    #[must_use]
    pub fn total_bytes_consumed(&self) -> u64 {
        self.reader.source().total_bytes_consumed()
    }

    /// Returns the current number of bytes retained inside the sliding window buffer.
    #[inline]
    #[must_use]
    pub fn buffered_bytes(&self) -> usize {
        self.reader.source().buffered_bytes()
    }

    /// Returns the observed disconnection reason once EOF/disconnect has occurred.
    #[inline]
    #[must_use]
    pub fn disconnect_reason(&self) -> Option<DisconnectReason> {
        self.reader.source().disconnect_reason()
    }

    /// Consumes this session and returns the underlying [`BytePuller`].
    #[inline]
    pub fn into_inner(self) -> P {
        self.reader.into_source().into_inner()
    }

    /// Decodes the next message directly into `sink`, returning validation diagnostics.
    ///
    /// # Framing Behavior
    /// - [`StreamMode::Stream`]: invokes [`ParserEngine::parse_one_into_sink`] (leaving
    ///   subsequent bytes unread), then compacts and rebases the sliding window so memory
    ///   stays O(1 PDU) even over long-lived TCP connections.
    /// - [`StreamMode::Datagram`]: invokes [`ParserEngine::parse_into_sink`] (enforcing
    ///   strict full consumption with zero trailing garbage) and marks the datagram spent.
    ///
    /// # Disconnection Semantics
    /// - Clean EOF before the first byte of a message yields [`StreamItem::Disconnected`].
    /// - EOF/disconnect mid-message (`InsufficientData` / `DelimiterMismatch`) rewinds
    ///   prefetched whole bytes and yields [`StreamItem::TruncatedDisconnect`] with the
    ///   exact number of incomplete buffered bytes in `report.trailing_bytes`.
    /// - Buffer-cap breaches always surface as `LimitKind::OutOfMemory`.
    ///
    /// # Errors
    /// Propagates non-truncation parse errors, schema errors, and `ImplementationLimit`.
    pub fn next_into_sink(
        &mut self,
        sink: &mut dyn dfdl_core::infoset::ParseInfosetSink,
    ) -> DFDLResult<StreamItem<Vec<DFDLError>>> {
        // Datagram sessions yield at most one packet payload.
        if self.mode == StreamMode::Datagram && self.datagram_consumed {
            return Ok(StreamItem::Disconnected(self.make_disconnect_report(0)));
        }
        // Check for clean EOF/disconnect before entering the parser engine.
        if self.reader.is_at_eof() {
            // Surface anti-DoS cap breach rather than pretending the peer closed cleanly.
            if self.reader.is_limit_exceeded() {
                return Err(DFDLError::limit_static(
                    dfdl_core::LimitKind::OutOfMemory,
                    "Implementation Limit: Streaming byte source buffer limit exceeded",
                ));
            }
            return Ok(StreamItem::Disconnected(self.make_disconnect_report(0)));
        }

        // Run one parser pass using caller-configured limits, validation, and layer registry.
        let res = {
            let mut engine = ParserEngine::new(self.schema, &mut self.reader);
            engine.set_limits(self.limits);
            engine.set_validation_mode(self.validation_mode);
            // Attach isolated layer registry when provided for `#![no_std]` layer lookup.
            if let Some(reg) = self.layer_registry {
                engine = engine.with_layer_registry(reg);
            }
            match self.mode {
                StreamMode::Stream => engine.parse_one_into_sink(sink),
                StreamMode::Datagram => engine.parse_into_sink(sink),
            }
        };

        match res {
            Ok(val_errs) => {
                // Record completed message before compacting window state.
                self.messages_decoded = self.messages_decoded.saturating_add(1);
                match self.mode {
                    StreamMode::Datagram => {
                        // Prevent a second parse attempt after a valid datagram.
                        self.datagram_consumed = true;
                    }
                    StreamMode::Stream => {
                        // Discard consumed frame bytes while keeping unread tail intact.
                        self.compact_after_message()?;
                    }
                }
                Ok(StreamItem::Message(val_errs))
            }
            Err(err) => {
                // Always prioritize fatal buffer-limit errors over parse errors.
                if self.reader.is_limit_exceeded() {
                    return Err(DFDLError::limit_static(
                        dfdl_core::LimitKind::OutOfMemory,
                        "Implementation Limit: Streaming byte source buffer limit exceeded",
                    ));
                }
                // Classify EOF/disconnect mid-frame as `TruncatedDisconnect` instead of hard error.
                let is_truncation = matches!(
                    err.class(),
                    ErrorClass::Parse(ParseKind::InsufficientData | ParseKind::DelimiterMismatch)
                );
                if is_truncation && self.reader.source().disconnect_reason().is_some() {
                    // Rewind prefetched bytes so `buffered_bytes()` reflects all incomplete bytes.
                    let _ = self.reader.rewind_whole_bytes();
                    let trailing = self.reader.source().buffered_bytes();
                    return Ok(StreamItem::TruncatedDisconnect {
                        report: self.make_disconnect_report(trailing),
                        error: err,
                    });
                }
                Err(err)
            }
        }
    }

    /// Decodes the next message into an owned [`InfosetDocument`].
    pub fn next_document(&mut self) -> DFDLResult<StreamItem<(InfosetDocument, Vec<DFDLError>)>> {
        let mut builder = dfdl_core::infoset::InfosetBuilder::with_limits(self.limits);
        match self.next_into_sink(&mut builder)? {
            StreamItem::Message(val_errs) => {
                let doc = builder.take_document()?;
                Ok(StreamItem::Message((doc, val_errs)))
            }
            StreamItem::Disconnected(report) => Ok(StreamItem::Disconnected(report)),
            StreamItem::TruncatedDisconnect { report, error } => {
                Ok(StreamItem::TruncatedDisconnect { report, error })
            }
        }
    }

    /// Returns a mutable reference to the underlying [`BytePuller`].
    #[inline]
    pub fn puller_mut(&mut self) -> &mut P {
        self.reader.source_mut().puller_mut()
    }

    /// Rewinds prefetched whole bytes from `BitReader` before discarding consumed window bytes.
    ///
    /// Preserves any prefetched bytes belonging to the next PDU and any sub-byte remainder.
    fn compact_after_message(&mut self) -> DFDLResult<()> {
        self.reader.rewind_whole_bytes()?;
        if self.reader.is_byte_aligned() {
            self.reader.source_mut().discard_consumed_and_rebase();
        } else {
            self.reader.discard_before_current();
        }
        Ok(())
    }

    /// Builds a [`DisconnectReport`] snapshot from the current session counters.
    fn make_disconnect_report(&self, trailing_bytes: usize) -> DisconnectReport {
        DisconnectReport {
            reason: self
                .reader
                .source()
                .disconnect_reason()
                .unwrap_or(DisconnectReason::GracefulEof),
            messages_decoded: self.messages_decoded,
            total_bytes_consumed: self.reader.source().total_bytes_consumed(),
            trailing_bytes,
        }
    }
}

/// One decoded protocol layer inside a [`DecodedStack`].
#[derive(Debug)]
pub struct DecodedLayer {
    /// Human-readable schema name associated with this protocol layer.
    pub schema_name: String,
    /// Parsed DFDL infoset document for this layer.
    pub document: InfosetDocument,
    /// Non-fatal validation diagnostics collected while parsing this layer.
    pub validation_errors: Vec<DFDLError>,
}

/// Ordered protocol stack decoded from outer layer (`layers[0]`) to innermost payload.
#[derive(Debug)]
pub struct DecodedStack {
    /// Decoded layers from outermost (`0`) to innermost (`len - 1`).
    pub layers: Vec<DecodedLayer>,
}

/// Routing rule telling [`LayeredRouter`] how to descend from an outer document into an inner schema.
#[derive(Debug, Clone)]
pub struct RouteRule<'a> {
    /// Human-readable name for the inner protocol layer.
    pub inner_name: String,
    /// Compiled inner DFDL schema.
    pub inner_schema: &'a SemanticSchema,
    /// Optional local element name inside the *inner* document carrying a further nested `xs:hexBinary` payload.
    pub next_payload_field: Option<String>,
    /// Optional local element name inside the *inner* document acting as the routing key for the next hop.
    pub next_key_field: Option<String>,
    /// Optional recursive routing table keyed by the stringified scalar value of `next_key_field`.
    pub next_routes: BTreeMap<String, RouteRule<'a>>,
    /// Optional unconditional fallback route when `next_key_field` is absent or unmatched.
    pub next_default: Option<alloc::boxed::Box<RouteRule<'a>>>,
}

impl<'a> RouteRule<'a> {
    /// Creates a leaf routing rule with no further inner encapsulation.
    #[must_use]
    pub fn leaf(inner_name: impl Into<String>, inner_schema: &'a SemanticSchema) -> Self {
        Self {
            inner_name: inner_name.into(),
            inner_schema,
            next_payload_field: None,
            next_key_field: None,
            next_routes: BTreeMap::new(),
            next_default: None,
        }
    }

    /// Configures unconditional nesting into `next` via `payload_field`.
    #[must_use]
    pub fn then_unconditional(mut self, payload_field: impl Into<String>, next: Self) -> Self {
        self.next_payload_field = Some(payload_field.into());
        self.next_default = Some(alloc::boxed::Box::new(next));
        self
    }

    /// Configures discriminator-routed nesting using `key_field` and `payload_field`.
    #[must_use]
    pub fn then_routed(
        mut self,
        key_field: impl Into<String>,
        payload_field: impl Into<String>,
        routes: BTreeMap<String, Self>,
    ) -> Self {
        self.next_key_field = Some(key_field.into());
        self.next_payload_field = Some(payload_field.into());
        self.next_routes = routes;
        self
    }
}

/// Transport-agnostic multi-layer protocol decoder operating on parsed [`InfosetDocument`]s.
///
/// Works identically whether the outer layer originated from TCP (`StreamMode::Stream`),
/// UDP (`StreamMode::Datagram`), or an in-memory buffer.
pub struct LayeredRouter<'a> {
    /// Name recorded for the outermost (`layers[0]`) protocol layer.
    outer_name: String,
    /// Local element name holding the outermost `xs:hexBinary` payload.
    payload_field: String,
    /// Optional local element name holding the routing discriminator key.
    key_field: Option<String>,
    /// Discriminator-keyed routing map for the first inner hop.
    routes: BTreeMap<String, RouteRule<'a>>,
    /// Default unconditional route when `key_field` is unset or unmatched.
    default_route: Option<RouteRule<'a>>,
    /// Maximum recursive encapsulation depth (prevents unbounded recursion).
    max_depth: usize,
    /// Runtime safety limits applied when parsing each inner layer.
    limits: ResourceLimits,
    /// Validation mode applied when parsing each inner layer.
    validation_mode: ValidationMode,
    /// Optional isolated layer registry for `dfdlx:layer` resolution inside inner schemas.
    layer_registry: Option<&'a LayerRegistry>,
}

impl<'a> LayeredRouter<'a> {
    /// Creates an unconditional outer-to-inner router (`outer[payload_field] -> rule`).
    #[must_use]
    pub fn unconditional(
        outer_name: impl Into<String>,
        payload_field: impl Into<String>,
        rule: RouteRule<'a>,
    ) -> Self {
        Self {
            outer_name: outer_name.into(),
            payload_field: payload_field.into(),
            key_field: None,
            routes: BTreeMap::new(),
            default_route: Some(rule),
            max_depth: 16,
            limits: ResourceLimits::default(),
            validation_mode: ValidationMode::Off,
            layer_registry: None,
        }
    }

    /// Creates a key-routed outer-to-inner router (`outer[key_field] => routes[key]` over `outer[payload_field]`).
    #[must_use]
    pub fn routed(
        outer_name: impl Into<String>,
        key_field: impl Into<String>,
        payload_field: impl Into<String>,
        routes: BTreeMap<String, RouteRule<'a>>,
    ) -> Self {
        Self {
            outer_name: outer_name.into(),
            payload_field: payload_field.into(),
            key_field: Some(key_field.into()),
            routes,
            default_route: None,
            max_depth: 16,
            limits: ResourceLimits::default(),
            validation_mode: ValidationMode::Off,
            layer_registry: None,
        }
    }

    /// Sets the maximum allowed nesting depth (defaults to `16`).
    #[inline]
    #[must_use]
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth.max(1);
        self
    }

    /// Sets runtime safety limits applied to inner layer parses.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: ResourceLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Sets validation mode applied to inner layer parses.
    #[inline]
    #[must_use]
    pub fn with_validation_mode(mut self, mode: ValidationMode) -> Self {
        self.validation_mode = mode;
        self
    }

    /// Attaches an isolated [`LayerRegistry`] for inner schema layers.
    #[inline]
    #[must_use]
    pub fn with_layer_registry(mut self, registry: &'a LayerRegistry) -> Self {
        self.layer_registry = Some(registry);
        self
    }

    /// Decodes all matching inner protocol layers starting from `outer_doc`.
    ///
    /// Repeatedly extracts the configured `xs:hexBinary` payload field, selects the next
    /// [`RouteRule`] (by discriminator key or unconditional default), parses that payload
    /// with the inner schema, and appends the resulting [`DecodedLayer`] to [`DecodedStack`].
    ///
    /// # Errors
    /// - Returns `LimitKind::General` if recursion depth reaches `self.max_depth`.
    /// - Propagates any parse, validation, or schema error from an inner schema parse.
    pub fn decode_nested(
        &self,
        outer_doc: InfosetDocument,
        outer_val_errs: Vec<DFDLError>,
    ) -> DFDLResult<DecodedStack> {
        let mut layers = Vec::new();
        // Resolve first hop route before moving `outer_doc` into `layers`.
        let next_rule = self.pick_route(
            &outer_doc,
            self.key_field.as_deref(),
            &self.routes,
            self.default_route.as_ref(),
        );
        // Copy outermost payload bytes only when a matching inner route exists.
        let mut cur_payload = next_rule
            .as_ref()
            .and_then(|_| extract_field_bytes(&outer_doc, &self.payload_field).map(<[u8]>::to_vec));
        layers.push(DecodedLayer {
            schema_name: self.outer_name.clone(),
            document: outer_doc,
            validation_errors: outer_val_errs,
        });

        let mut active_rule = next_rule;
        // Depth starts at 1 because `outer_doc` already occupies `layers[0]`.
        let mut depth = 1usize;
        while let (Some(rule), Some(payload_bytes)) = (active_rule, cur_payload.take()) {
            // Guard against cyclic or overly deep protocol encapsulation chains.
            if depth >= self.max_depth {
                return Err(DFDLError::limit_static(
                    dfdl_core::LimitKind::General,
                    "Implementation Limit: Multi-layer protocol nesting exceeded max_depth",
                ));
            }
            // Parse inner payload strictly as a standalone bounded slice (rejecting trailing bytes).
            let src = SliceByteSource::new(&payload_bytes);
            let mut reader =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut engine = ParserEngine::new(rule.inner_schema, &mut reader);
            engine.set_limits(self.limits);
            engine.set_validation_mode(self.validation_mode);
            // Forward optional `#![no_std]` layer registry to inner schemas as well.
            if let Some(reg) = self.layer_registry {
                engine = engine.with_layer_registry(reg);
            }
            let (inner_doc, inner_errs) = engine.parse_document_with_diagnostics()?;

            // Inspect inner document for any further encapsulation hop.
            let next = rule.next_payload_field.as_deref().and_then(|pf| {
                let picked = self.pick_route(
                    &inner_doc,
                    rule.next_key_field.as_deref(),
                    &rule.next_routes,
                    rule.next_default.as_deref(),
                )?;
                let bytes = extract_field_bytes(&inner_doc, pf).map(<[u8]>::to_vec)?;
                Some((picked, bytes))
            });
            layers.push(DecodedLayer {
                schema_name: rule.inner_name.clone(),
                document: inner_doc,
                validation_errors: inner_errs,
            });
            depth = depth.saturating_add(1);
            // Advance loop state to the next inner hop or terminate cleanly.
            if let Some((next_r, next_bytes)) = next {
                active_rule = Some(next_r);
                cur_payload = Some(next_bytes);
            } else {
                active_rule = None;
            }
        }
        Ok(DecodedStack { layers })
    }

    /// Selects a routing target by key value or falls back to `default`.
    ///
    /// Returns `None` when neither the key lookup nor a default route matches.
    fn pick_route<'r>(
        &self,
        doc: &InfosetDocument,
        key_field: Option<&str>,
        routes: &'r BTreeMap<String, RouteRule<'a>>,
        default: Option<&'r RouteRule<'a>>,
    ) -> Option<&'r RouteRule<'a>> {
        // Attempt key-based dispatch first when a discriminator field is configured.
        if let Some(kf) = key_field {
            if let Some(key) = extract_field_key(doc, kf) {
                if let Some(matched) = routes.get(&key) {
                    return Some(matched);
                }
            }
        }
        // Fall back to unconditional/default route if present.
        default
    }
}

/// Depth-first search for the first element matching `local_name` inside `doc`.
///
/// Uses an explicit stack instead of recursion so deeply nested infosets cannot overflow
/// the call stack on constrained targets.
fn find_element<'a>(doc: &'a InfosetDocument, local_name: &str) -> Option<&'a InfosetElement> {
    let root = doc.root.as_ref()?;
    let mut stack: Vec<&'a InfosetElement> = Vec::new();
    stack.push(root);
    while let Some(elem) = stack.pop() {
        // Return the earliest matching element encountered in document order.
        if elem.name.local_name == local_name {
            return Some(elem);
        }
        // Push children in reverse order so leftmost matching child is visited first.
        for child in elem.children.iter().rev() {
            let InfosetNode::Element(ce) = child;
            stack.push(ce);
        }
    }
    None
}

/// Extracts raw bytes from the first `xs:hexBinary` element named `local_name`.
///
/// Returns `None` if the element is absent, nilled, empty, or not `DfdlValue::HexBinary`.
#[must_use]
pub fn extract_field_bytes<'a>(doc: &'a InfosetDocument, local_name: &str) -> Option<&'a [u8]> {
    let elem = find_element(doc, local_name)?;
    // Accept only populated `HexBinary` leaf values as nested protocol payloads.
    match &elem.state {
        ElementState::Value(DfdlValue::HexBinary(bytes)) => Some(bytes.as_slice()),
        _ => None,
    }
}

/// Extracts a canonical string routing key from the first scalar element named `local_name`.
///
/// Supports string, decimal, and fixed-width signed/unsigned integer scalars so callers can
/// route on numeric tags (e.g., EtherType, message ID) or textual protocol codes uniformly.
#[must_use]
pub fn extract_field_key(doc: &InfosetDocument, local_name: &str) -> Option<String> {
    let elem = find_element(doc, local_name)?;
    let ElementState::Value(val) = &elem.state else {
        return None;
    };
    // Canonicalize supported scalar types to base-10 string keys.
    match val {
        DfdlValue::String(s) => Some(s.clone()),
        DfdlValue::UnsignedByte(v) => Some(v.to_string()),
        DfdlValue::UnsignedShort(v) => Some(v.to_string()),
        DfdlValue::UnsignedInt(v) => Some(v.to_string()),
        DfdlValue::UnsignedLong(v) => Some(v.to_string()),
        DfdlValue::Byte(v) => Some(v.to_string()),
        DfdlValue::Short(v) => Some(v.to_string()),
        DfdlValue::Int(v) => Some(v.to_string()),
        DfdlValue::Long(v) => Some(v.to_string()),
        DfdlValue::Decimal(s) => Some(s.clone()),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use dfdl_core::infoset::DfdlSimpleType;
    use dfdl_core::io::{PullResult, SlicePuller};
    use dfdl_core::types::QName;
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, LengthKind, LengthUnits, Representation,
        ResolvedProperties, TermKind,
    };

    /// Builds a simple binary frame schema: `tag: u8`, `body: hexBinary[2]`.
    fn build_fixed_frame_schema() -> SemanticSchema {
        let mut b = SchemaBuilder::new();
        let props = ResolvedProperties {
            representation: Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            bit_order: BitOrder::MostSignificantBitFirst,
            length_kind: LengthKind::Implicit,
            length_units: LengthUnits::Bytes,
            ..ResolvedProperties::default()
        };
        let tag_id = b
            .add_term_with_props(
                QName::local("tag"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tag"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props.clone(),
            )
            .unwrap();
        let mut body_props = props.clone();
        body_props.length_kind = LengthKind::Explicit;
        body_props.length = Some(2);
        let body_id = b
            .add_term_with_props(
                QName::local("body"),
                TermKind::Element(CompiledElement {
                    name: QName::local("body"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::HexBinary),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                body_props,
            )
            .unwrap();
        let seq_id = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![tag_id, body_id],
                }),
                props.clone(),
            )
            .unwrap();
        let root_id = b
            .add_term_with_props(
                QName::local("Frame"),
                TermKind::Element(CompiledElement {
                    name: QName::local("Frame"),
                    type_ir: CompiledType::Complex(seq_id),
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

    /// Builds a 2-byte leaf schema: `val: u16`.
    fn build_leaf_u16_schema() -> SemanticSchema {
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

    /// Puller that yields `prefix` and then reports `PeerReset`.
    struct ResetAfterPuller<'a> {
        data: &'a [u8],
        sent: bool,
    }

    impl BytePuller for ResetAfterPuller<'_> {
        fn pull(&mut self, dst: &mut [u8]) -> PullResult {
            if self.sent {
                return PullResult::Disconnected(DisconnectReason::PeerReset);
            }
            self.sent = true;
            let n = self.data.len().min(dst.len());
            if let (Some(src), Some(out)) = (self.data.get(..n), dst.get_mut(..n)) {
                out.copy_from_slice(src);
            }
            PullResult::Bytes(n)
        }
    }

    #[test]
    fn test_message_stream_mode_datagram_and_peer_reset() {
        let schema = build_fixed_frame_schema();

        // Stream mode decodes 2 coalesced frames fed 1 byte at a time.
        let wire = [0x01u8, 0xAA, 0xBB, 0x02, 0xCC, 0xDD];
        let mut s = MessageStream::new(&schema, SlicePuller::with_chunk_size(&wire, 1));
        let StreamItem::Message((d1, _)) = s.next_document().unwrap() else {
            panic!("expected msg 1");
        };
        let StreamItem::Message((d2, _)) = s.next_document().unwrap() else {
            panic!("expected msg 2");
        };
        assert_eq!(extract_field_key(&d1, "tag").as_deref(), Some("1"));
        assert_eq!(extract_field_bytes(&d1, "body"), Some(&[0xAA, 0xBB][..]));
        assert_eq!(extract_field_key(&d2, "tag").as_deref(), Some("2"));
        assert_eq!(extract_field_bytes(&d2, "body"), Some(&[0xCC, 0xDD][..]));
        assert!(matches!(
            s.next_document().unwrap(),
            StreamItem::Disconnected(DisconnectReport {
                reason: DisconnectReason::GracefulEof,
                messages_decoded: 2,
                total_bytes_consumed: 6,
                trailing_bytes: 0,
            })
        ));

        // Datagram mode accepts exact single frame, then reports Disconnected.
        let single = [0x09u8, 0x11, 0x22];
        let mut dg = MessageStream::new_datagram(&schema, SlicePuller::new(&single));
        assert!(matches!(
            dg.next_document().unwrap(),
            StreamItem::Message(_)
        ));
        assert!(matches!(
            dg.next_document().unwrap(),
            StreamItem::Disconnected(_)
        ));

        // PeerReset mid-frame emits TruncatedDisconnect with exact trailing_bytes.
        let partial = [0x07u8, 0x99];
        let mut pr = MessageStream::new(
            &schema,
            ResetAfterPuller {
                data: &partial,
                sent: false,
            },
        );
        match pr.next_document().unwrap() {
            StreamItem::TruncatedDisconnect { report, .. } => {
                assert_eq!(report.reason, DisconnectReason::PeerReset);
                assert_eq!(report.messages_decoded, 0);
                assert_eq!(report.trailing_bytes, 2);
            }
            other => panic!("expected TruncatedDisconnect, got {other:?}"),
        }
    }

    #[test]
    fn test_layered_router_unconditional_routed_and_max_depth() {
        let outer = build_fixed_frame_schema();
        let leaf = build_leaf_u16_schema();
        let wire = [0x05u8, 0x12, 0x34];

        // 1. Unconditional route.
        let mut s = MessageStream::new_datagram(&outer, SlicePuller::new(&wire));
        let StreamItem::Message((doc, errs)) = s.next_document().unwrap() else {
            panic!("expected outer doc");
        };
        let router = LayeredRouter::unconditional("L0", "body", RouteRule::leaf("L1", &leaf));
        let stack = router.decode_nested(doc, errs).unwrap();
        assert_eq!(stack.layers.len(), 2);
        let val_key = stack
            .layers
            .get(1)
            .and_then(|l| extract_field_key(&l.document, "val"));
        assert_eq!(val_key.as_deref(), Some("4660")); // 0x1234

        // 2. Key-routed with max_depth=1 triggers ImplementationLimit.
        let mut s2 = MessageStream::new_datagram(&outer, SlicePuller::new(&wire));
        let StreamItem::Message((doc2, errs2)) = s2.next_document().unwrap() else {
            panic!("expected outer doc 2");
        };
        let mut routes = BTreeMap::new();
        routes.insert(String::from("5"), RouteRule::leaf("L1", &leaf));
        let routed = LayeredRouter::routed("L0", "tag", "body", routes).with_max_depth(1);
        let err = routed.decode_nested(doc2, errs2).unwrap_err();
        assert_eq!(
            err.kind,
            dfdl_core::error::DFDLErrorKind::ImplementationLimit
        );
    }
}
