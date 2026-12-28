//! Unified 100%-coverage DFDL protocol-inspection facade (`ProtocolInspector`).
//!
//! # Architecture Role
//!
//! Combines the zero-infoset IPS v2 compiled fast path ([`ValidatorPlan::compile_protocol_inspector`]
//! executed by [`PortableValidator`]) with two general `ParserEngine` fallbacks so **any** valid
//! DFDL 1.0 schema can be inspected/validated cleanly through a single entry point:
//!
//! - [`InspectorBackend::Compiled`]: zero-allocation cursor VM (constants, dynamic lengths,
//!   counted arrays, BCD calendars, assertions, facets).
//! - [`InspectorBackend::GeneralNullSink`]: full `ParserEngine` over [`dfdl_core::infoset::NullInfosetSink`] for
//!   expression-free general schemas (delimited CSV, escape schemes, unordered sequences, hidden
//!   groups, nils, calendars) with zero infoset tree retention.
//! - [`InspectorBackend::GeneralTreeFallback`]: full `ParserEngine` over `InfosetBuilder` for
//!   general schemas requiring XPath expressions or `dfdl:occursStopValue`.
//!
//! # Normative References
//! - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Processing Errors)
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (Validation Errors)
//! - [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121) (Validation Modes)

extern crate alloc;
use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLResult};
use dfdl_core::infoset::NullInfosetSink;
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::ValidationMode;
use dfdl_core::limits::ResourceLimits;
use dfdl_core::util::try_push;
use dfdl_core::{LimitKind, ParseKind, ValidationKind};
use dfdl_parser::{schema_needs_tree_builder_for_sink, ParserEngine};
use dfdl_sir::semantic::SemanticSchema;

use super::engine::{
    PortableValidator, ProcessingFailureKind, ValidatorConfig, DEFAULT_MAX_DYNAMIC_BITS,
    DEFAULT_MAX_DYNAMIC_OCCURS,
};
use super::plan::ValidatorPlan;

/// Selected execution backend used by [`ProtocolInspector`] for a compiled schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorBackend {
    /// Compiled zero-infoset IPS v2 bytecode plan ([`PortableValidator`]).
    Compiled,
    /// Full DFDL `ParserEngine` streaming into a reusable zero-DOM [`dfdl_core::infoset::NullInfosetSink`].
    GeneralNullSink,
    /// Full DFDL `ParserEngine` backed by `InfosetBuilder` (XPath / `occursStopValue`).
    GeneralTreeFallback,
}

/// Unified 100%-DFDL protocol validator combining IPS v2 compiled fast paths with
/// `ParserEngine` (`NullSink` / `TreeSink`) fallback.
pub struct ProtocolInspector<'a> {
    schema: &'a SemanticSchema,
    compiled: Option<PortableValidator>,
    null_sink: NullInfosetSink,
    validation_mode: ValidationMode,
    limits: ResourceLimits,
    max_dynamic_occurs: usize,
    max_dynamic_bits: usize,
}

impl<'a> ProtocolInspector<'a> {
    /// Compiles a [`ProtocolInspector`] for `schema`, preferring the zero-infoset IPS v2
    /// compiled plan and falling back transparently to `ParserEngine` otherwise.
    #[must_use]
    pub fn compile(schema: &'a SemanticSchema) -> Self {
        let compiled = ValidatorPlan::compile_protocol_inspector(schema)
            .ok()
            .map(|plan| PortableValidator::new(plan, ValidatorConfig::default()));
        let limits = ResourceLimits::default();
        Self {
            schema,
            compiled,
            null_sink: NullInfosetSink::with_limits(limits),
            validation_mode: ValidationMode::Limited,
            limits,
            max_dynamic_occurs: DEFAULT_MAX_DYNAMIC_OCCURS,
            max_dynamic_bits: DEFAULT_MAX_DYNAMIC_BITS,
        }
    }

    /// Configures the DFDL validation mode (defaults to [`ValidationMode::Limited`]).
    #[inline]
    #[must_use]
    pub fn with_validation_mode(mut self, mode: ValidationMode) -> Self {
        self.validation_mode = mode;
        self
    }

    /// Configures runtime [`ResourceLimits`] for both `NullInfosetSink` and `ParserEngine`.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: ResourceLimits) -> Self {
        self.limits = limits;
        self.null_sink = NullInfosetSink::with_limits(limits);
        self
    }

    /// Overrides the anti-DoS cap on dynamic array occurrences for the compiled IPS v2 backend.
    #[inline]
    #[must_use]
    pub fn with_max_dynamic_occurs(mut self, cap: usize) -> Self {
        self.max_dynamic_occurs = cap;
        if let Some(v) = self.compiled.take() {
            self.compiled = Some(v.with_max_dynamic_occurs(cap));
        }
        self
    }

    /// Overrides the anti-DoS cap on dynamic explicit bit lengths for the compiled IPS v2 backend.
    #[inline]
    #[must_use]
    pub fn with_max_dynamic_bits(mut self, bits: usize) -> Self {
        self.max_dynamic_bits = bits;
        if let Some(v) = self.compiled.take() {
            self.compiled = Some(v.with_max_dynamic_bits(bits));
        }
        self
    }

    /// Returns the execution backend selected for this schema and validation mode.
    #[inline]
    #[must_use]
    pub fn backend(&self) -> InspectorBackend {
        if self.compiled.is_some() && self.validation_mode != ValidationMode::Off {
            InspectorBackend::Compiled
        } else if !schema_needs_tree_builder_for_sink(self.schema) {
            InspectorBackend::GeneralNullSink
        } else {
            InspectorBackend::GeneralTreeFallback
        }
    }

    /// Inspects `input` bytes and returns collected non-fatal validation errors (empty when valid).
    ///
    /// On [`InspectorBackend::Compiled`], valid traffic performs zero heap allocations.
    pub fn inspect(&mut self, input: &[u8]) -> DFDLResult<Vec<DFDLError>> {
        match self.backend() {
            InspectorBackend::Compiled => {
                let Some(ref mut validator) = self.compiled else {
                    return Err(DFDLError::internal_invariant_static(
                        "ProtocolInspector Compiled backend missing PortableValidator",
                    ));
                };
                let outcome = validator.validate(input);
                if let Some(pe) = outcome.processing_error {
                    return Err(map_processing_failure(pe.kind));
                }
                if outcome.is_valid {
                    return Ok(Vec::new());
                }
                let mut errs = Vec::new();
                for issue in validator.issues() {
                    let msg = alloc::format!(
                        "Validation Error: {:?} on term {} at byte {:?}",
                        issue.kind,
                        issue.term_id.0,
                        issue.byte_pos
                    );
                    try_push(
                        &mut errs,
                        DFDLError::validation(ValidationKind::General, &msg),
                    )?;
                }
                Ok(errs)
            }
            InspectorBackend::GeneralNullSink => {
                let (bit_order, byte_order) = root_stream_order(self.schema);
                let mut reader = BitReader::new(SliceByteSource::new(input), bit_order, byte_order);
                let mut engine =
                    ParserEngine::new(self.schema, &mut reader).with_limits(self.limits);
                engine.set_validation_mode(self.validation_mode);
                engine.parse_into_sink(&mut self.null_sink)
            }
            InspectorBackend::GeneralTreeFallback => {
                let (bit_order, byte_order) = root_stream_order(self.schema);
                let mut reader = BitReader::new(SliceByteSource::new(input), bit_order, byte_order);
                let mut engine =
                    ParserEngine::new(self.schema, &mut reader).with_limits(self.limits);
                engine.set_validation_mode(self.validation_mode);
                engine
                    .parse_document_with_diagnostics()
                    .map(|(_, errs)| errs)
            }
        }
    }

    /// Inspects `input` bytes and promotes the first validation diagnostic to `Err` when
    /// `validation_mode != ValidationMode::Off`.
    pub fn inspect_checked(&mut self, input: &[u8]) -> DFDLResult<()> {
        let mut errs = self.inspect(input)?;
        if self.validation_mode != ValidationMode::Off && !errs.is_empty() {
            return Err(errs.remove(0));
        }
        Ok(())
    }
}

/// Resolves root bitstream `(bit_order, byte_order)` from schema framing metadata.
#[inline]
fn root_stream_order(schema: &SemanticSchema) -> (BitOrder, ByteOrder) {
    schema.root_term().map_or(
        (BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian),
        |t| (t.framing.bit_order, t.framing.byte_order),
    )
}

/// Maps a compact [`ProcessingFailureKind`] to a typed [`DFDLError`].
fn map_processing_failure(kind: ProcessingFailureKind) -> DFDLError {
    match kind {
        ProcessingFailureKind::ImplementationLimit => DFDLError::limit_static(
            LimitKind::TunableLimit,
            "ProtocolInspector hit an implementation limit",
        ),
        ProcessingFailureKind::Truncated => DFDLError::parse_static(
            ParseKind::InsufficientData,
            "Parse Error: Input truncated during protocol inspection",
        ),
        ProcessingFailureKind::LeftoverData => DFDLError::parse_static(
            ParseKind::LeftoverData,
            "Parse Error: Leftover data after protocol inspection",
        ),
        ProcessingFailureKind::NoMatchingChoiceBranch => DFDLError::parse_static(
            ParseKind::ChoiceExhausted,
            "Parse Error: No matching choice branch during protocol inspection",
        ),
        ProcessingFailureKind::InvalidRepValue => DFDLError::parse_static(
            ParseKind::ValueOutOfRange,
            "Parse Error: Invalid repType wire value during protocol inspection",
        ),
        ProcessingFailureKind::InvalidBooleanRep => DFDLError::parse_static(
            ParseKind::ConversionFailed,
            "Parse Error: Invalid binary boolean representation during protocol inspection",
        ),
        ProcessingFailureKind::NonAsciiChar => DFDLError::parse_static(
            ParseKind::EncodingError,
            "Parse Error: Non-ASCII byte during protocol inspection",
        ),
        ProcessingFailureKind::DelimiterMismatch => DFDLError::parse_static(
            ParseKind::DelimiterMismatch,
            "Parse Error: Delimiter or initiator mismatch during protocol inspection",
        ),
        ProcessingFailureKind::InvalidBcdCalendar => DFDLError::parse_static(
            ParseKind::InvalidPackedNibble,
            "Parse Error: Invalid packed-BCD calendar value during protocol inspection",
        ),
        ProcessingFailureKind::InvalidLength => DFDLError::parse_static(
            ParseKind::ValueOutOfRange,
            "Parse Error: Invalid dynamic length or occursCount during protocol inspection",
        ),
        ProcessingFailureKind::AssertionFailed => DFDLError::parse_static(
            ParseKind::AssertionFailed,
            "Parse Error: Assertion failed during protocol inspection",
        ),
        ProcessingFailureKind::AlignmentError => DFDLError::parse_static(
            ParseKind::General,
            "Parse Error: Manual alignment violation during protocol inspection",
        ),
    }
}
