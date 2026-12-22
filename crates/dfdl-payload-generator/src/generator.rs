//! Unified payload generation coordinator and exhaustive test matrix builder.
//!
//! Orchestrates valid, syntactically mutated, and semantically mutated payload generation,
//! and writes the resulting packets to PCAP captures.
//!
//! # Architecture Role
//!
//! `PayloadGenerator` acts as the top-level facade of `dfdl-payload-generator`, composing:
//! - `SchemaAnalysis` to discover choice branches, enumerations, numeric bounds, constant fields,
//!   and explicit length fields from a compiled `SemanticSchema` without protocol hardcoding.
//! - `ValidPayloadBuilder` to construct conforming `InfosetDocument` trees and unparse them to bytes.
//! - `SyntaxAnomalyInjector` and `SemanticAnomalyInjector` to inject physical-layer framing/bitstream
//!   defects and logical-layer schema/facet violations respectively.
//! - `PcapWriter` to encapsulate generated payloads into Ethernet/IPv4/UDP or raw PCAP streams.
//!
//! # Key Invariants
//!
//! - **Deterministic PRNG state**: `PayloadGenerator` holds a non-`Copy` `FastPrng` and passes
//!   `&mut self.prng` into every `ValidPayloadBuilder` call so successive payloads are distinct.
//!   `self.prng` directly.
//! - **Strict budget enforcement**: `GenerationLimits` bounds message counts, per-payload byte
//!   lengths (via post-unparse truncation), and cumulative output stream/PCAP byte sizes.
//! - **Optional wire fixup**: An optional `post_processor` hook runs immediately after DFDL
//!   unparsing (inside `ValidPayloadBuilder`) to recompute wire checksums or framing lengths.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset)
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema and Annotations)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in Datatypes and Facets)

use std::io::Write;

use dfdl_core::error::DFDLResult;
use dfdl_core::infoset::value::DfdlValue;
use dfdl_sir::SemanticSchema;

use crate::pcap::{LinkType, NetworkConfig, PcapWriter, TransportProtocol};
use crate::prng::FastPrng;
use crate::schema_walk::SchemaAnalysis;
use crate::semantic::{SemanticAnomaly, SemanticAnomalyInjector};
use crate::syntax::{SyntaxAnomaly, SyntaxAnomalyInjector};
use crate::valid::{GenerationConfig, ValidPayloadBuilder};

/// Mode and classification of generated payload test cases.
///
/// Distinguishes schema-conforming test cases from negative test cases targeting either
/// physical-layer parser framing (`SyntaxAnomaly`) or logical Infoset validation (`SemanticAnomaly`).
///
/// # Normative References
///
/// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Validation and Facets)
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Physical Representation)
#[derive(Debug, Clone, PartialEq)]
pub enum PayloadMode {
    /// Valid payload strictly conforming to DFDL schema syntax and semantics.
    ///
    /// Expects both DFDL parsing and schema validation to succeed.
    Valid,
    /// Syntactically invalid payload (framing, length, or bitstream corruption).
    ///
    /// Expects physical-layer DFDL parsing (or choice dispatch resolution) to fail.
    SyntaxAnomaly(SyntaxAnomaly),
    /// Semantically invalid payload (facet, enum, or dispatch key violation).
    ///
    /// Unparsed from a mutated Infoset so framing remains structurally intact while
    /// logical constraints (facets, enumerations, constants, or assertions) are violated.
    SemanticAnomaly(SemanticAnomaly),
}

/// Generated test case payload with full provenance and metadata.
///
/// Captures the synthesized wire bytes alongside a unique test identifier, human-readable
/// diagnostic description, and expected parse/validation outcome (`PayloadMode`).
#[derive(Debug, Clone)]
pub struct GeneratedPayload {
    /// Distinct test identifier (e.g. `"VALID_BRANCH_0"` or `"SEMANTIC_WRONG_ENUM_terminalState"`).
    ///
    /// Used as a stable label for reporting, logging, and test-matrix filtering.
    pub name: String,
    /// Detailed diagnostic description of the payload.
    ///
    /// Documents which choice branch, boundary condition, or injected anomaly produced `bytes`.
    pub description: String,
    /// Operational mode and classification.
    ///
    /// Records whether the payload is expected to be valid or carry a specific syntactic or semantic defect.
    pub mode: PayloadMode,
    /// Raw binary payload octets.
    ///
    /// Produced by unparsing a DFDL Infoset (and optionally mutating the resulting byte buffer);
    /// may be truncated to `GenerationLimits::max_payload_size` if configured.
    pub bytes: Vec<u8>,
}

/// Configuration for controlling generation volume and data size budgets.
///
/// All bounds are optional (`None` means unconstrained). When multiple bounds are set,
/// generation stops as soon as the earliest applicable limit is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GenerationLimits {
    /// Maximum number of messages/packets to generate.
    ///
    /// `None` indicates no explicit message count limit. A value of `Some(0)` permits
    /// zero messages/packets to be emitted.
    pub max_messages: Option<usize>,
    /// Maximum cumulative size in bytes (for PCAP file or payload stream).
    ///
    /// Once this threshold would be exceeded (including the 24-byte PCAP global header
    /// and 16-byte per-packet headers when writing PCAPs), generation terminates.
    pub max_total_size: Option<usize>,
    /// Maximum allowed size in bytes for an individual payload.
    ///
    /// Payloads exceeding this size will be truncated to fit (`bytes.truncate(max_p)`),
    /// which may produce a truncated wire frame if set below the schema's natural length.
    pub max_payload_size: Option<usize>,
}

impl GenerationLimits {
    /// Creates a new default (unconstrained) limits specification.
    ///
    /// # Returns
    ///
    /// A `GenerationLimits` instance with all optional limits set to `None`.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new unconstrained limits specification.
    ///
    /// Equivalent to [`GenerationLimits::new`] and [`GenerationLimits::default`], provided
    /// for fluent readability at call sites.
    ///
    /// # Returns
    ///
    /// A `GenerationLimits` instance with all optional limits set to `None`.
    #[inline]
    #[must_use]
    pub fn unlimited() -> Self {
        Self::default()
    }

    /// Creates limits specifying a maximum number of messages.
    ///
    /// # Arguments
    ///
    /// * `count` - Maximum number of messages or packets permitted (`Some(count)`).
    ///
    /// # Returns
    ///
    /// A `GenerationLimits` with `max_messages` set and size limits left as `None`.
    #[inline]
    #[must_use]
    pub fn with_message_count(count: usize) -> Self {
        Self {
            max_messages: Some(count),
            ..Default::default()
        }
    }

    /// Creates limits specifying a maximum total generated size in bytes.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Cumulative byte budget across the generated stream or PCAP file.
    ///
    /// # Returns
    ///
    /// A `GenerationLimits` with `max_total_size` set and other limits left as `None`.
    #[inline]
    #[must_use]
    pub fn with_max_size(max_bytes: usize) -> Self {
        Self {
            max_total_size: Some(max_bytes),
            ..Default::default()
        }
    }

    /// Sets the maximum number of messages.
    ///
    /// # Arguments
    ///
    /// * `count` - Maximum number of messages or packets to generate.
    ///
    /// # Returns
    ///
    /// Updated `GenerationLimits` by value for builder chaining.
    #[inline]
    #[must_use]
    pub fn max_messages(mut self, count: usize) -> Self {
        self.max_messages = Some(count);
        self
    }

    /// Sets the maximum total generated size in bytes.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Cumulative byte budget across emitted payloads or PCAP records.
    ///
    /// # Returns
    ///
    /// Updated `GenerationLimits` by value for builder chaining.
    #[inline]
    #[must_use]
    pub fn max_total_size(mut self, max_bytes: usize) -> Self {
        self.max_total_size = Some(max_bytes);
        self
    }

    /// Sets the maximum size for an individual payload in bytes.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Per-payload byte cap; longer payloads are truncated.
    ///
    /// # Returns
    ///
    /// Updated `GenerationLimits` by value for builder chaining.
    #[inline]
    #[must_use]
    pub fn max_payload_size(mut self, max_bytes: usize) -> Self {
        self.max_payload_size = Some(max_bytes);
        self
    }
}

/// Execution report providing metrics on generated messages and data volume.
///
/// Returned by PCAP streaming and export methods so callers can inspect how many
/// packets were written and which limit (if any) halted emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GenerationReport {
    /// Number of messages/packets successfully written or emitted.
    pub message_count: usize,
    /// Total bytes generated (including the 24-byte global header and 16-byte packet headers for PCAP).
    pub total_bytes: usize,
    /// Indicates whether generation stopped due to reaching `max_messages` or the requested packet `count`.
    pub reached_message_limit: bool,
    /// Indicates whether generation stopped due to reaching `max_total_size`.
    pub reached_size_limit: bool,
}

/// Unified DFDL payload generator.
///
/// Holds a borrowed compiled [`SemanticSchema`], precomputed [`SchemaAnalysis`], deterministic
/// PRNG state, PCAP writer configuration, generation budgets, and an optional post-unparse hook.
///
/// # Normative References
///
/// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema)
/// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
pub struct PayloadGenerator<'a> {
    /// Compiled DFDL schema graph driving Infoset construction and unparsing.
    schema: &'a SemanticSchema,
    /// Static schema structural summary (choice branches, enums, bounds, length and constant fields).
    analysis: SchemaAnalysis,
    /// Deterministic pseudo-random number generator used for value synthesis and byte-level noise.
    prng: FastPrng,
    /// Serializer writing 24-byte global headers and encapsulated Ethernet/IPv4/UDP or raw packets.
    pcap_writer: PcapWriter,
    /// Optional message-count, cumulative-size, and per-payload truncation budgets.
    limits: GenerationLimits,
    /// Optional callback invoked on unparsed payload octets to fix up wire checksums or framing lengths.
    post_processor: Option<fn(&mut [u8])>,
}

impl<'a> PayloadGenerator<'a> {
    /// Creates a new payload generator for the given compiled schema.
    ///
    /// Performs an upfront [`SchemaAnalysis::analyze`] traversal over `schema` and initializes
    /// the PCAP writer with `LinkType::Ethernet`, unconstrained [`GenerationLimits`], and no
    /// wire post-processor.
    ///
    /// # Arguments
    ///
    /// * `schema` - Compiled DFDL `SemanticSchema` describing the target binary format.
    /// * `seed` - Seed initializing the deterministic `FastPrng` for reproducible payload synthesis.
    ///
    /// # Returns
    ///
    /// A configured `PayloadGenerator` bound to the lifetime `'a` of `schema`.
    pub fn new(schema: &'a SemanticSchema, seed: u64) -> Self {
        // Analyze the schema once upfront so suite builders can reuse branch, enum, and facet metadata.
        let analysis = SchemaAnalysis::analyze(schema);
        let prng = FastPrng::new(seed);
        // Default to Ethernet link-layer framing (LinkType 1) for standard PCAP tooling compatibility.
        let pcap_writer = PcapWriter::new(LinkType::Ethernet);
        Self {
            schema,
            analysis,
            prng,
            pcap_writer,
            limits: GenerationLimits::default(),
            post_processor: None,
        }
    }

    /// Attaches an optional protocol-specific wire post-processor applied after unparsing.
    ///
    /// The callback receives the mutable unparsed byte slice (e.g. `stanag5602_wire_fixup`)
    /// before per-payload truncation or PCAP encapsulation.
    ///
    /// # Arguments
    ///
    /// * `hook` - Function pointer mutating serialized wire octets in place.
    ///
    /// # Returns
    ///
    /// Updated `PayloadGenerator` with the post-processor registered.
    #[inline]
    #[must_use]
    pub fn with_post_processor(mut self, hook: fn(&mut [u8])) -> Self {
        self.post_processor = Some(hook);
        self
    }

    /// Configures generation limits for controlling message count and data size.
    ///
    /// Replaces any previously set [`GenerationLimits`] on this generator.
    ///
    /// # Arguments
    ///
    /// * `limits` - Complete [`GenerationLimits`] configuration to apply.
    ///
    /// # Returns
    ///
    /// Updated `PayloadGenerator` for fluent builder chaining.
    #[inline]
    #[must_use]
    pub fn with_limits(mut self, limits: GenerationLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Configures the maximum number of messages to generate.
    ///
    /// # Arguments
    ///
    /// * `count` - Upper bound on emitted payloads or PCAP packets.
    ///
    /// # Returns
    ///
    /// Updated `PayloadGenerator` with `limits.max_messages` set to `Some(count)`.
    #[inline]
    #[must_use]
    pub fn with_max_messages(mut self, count: usize) -> Self {
        self.limits.max_messages = Some(count);
        self
    }

    /// Configures the maximum total cumulative generated size in bytes.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Cumulative byte budget for PCAP captures or valid payload sequences.
    ///
    /// # Returns
    ///
    /// Updated `PayloadGenerator` with `limits.max_total_size` set to `Some(max_bytes)`.
    #[inline]
    #[must_use]
    pub fn with_max_total_size(mut self, max_bytes: usize) -> Self {
        self.limits.max_total_size = Some(max_bytes);
        self
    }

    /// Configures the maximum individual payload size in bytes.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Per-payload byte cap; payloads exceeding this length are truncated.
    ///
    /// # Returns
    ///
    /// Updated `PayloadGenerator` with `limits.max_payload_size` set to `Some(max_bytes)`.
    #[inline]
    #[must_use]
    pub fn with_max_payload_size(mut self, max_bytes: usize) -> Self {
        self.limits.max_payload_size = Some(max_bytes);
        self
    }

    /// Mutably configures generation limits.
    ///
    /// # Arguments
    ///
    /// * `limits` - New [`GenerationLimits`] value replacing the current limits.
    #[inline]
    pub fn set_limits(&mut self, limits: GenerationLimits) {
        self.limits = limits;
    }

    /// Mutably sets the maximum message count limit.
    ///
    /// # Arguments
    ///
    /// * `count` - Optional message limit (`None` clears the bound).
    #[inline]
    pub fn set_max_messages(&mut self, count: Option<usize>) {
        self.limits.max_messages = count;
    }

    /// Mutably sets the maximum total size limit in bytes.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Optional cumulative byte budget (`None` clears the bound).
    #[inline]
    pub fn set_max_total_size(&mut self, max_bytes: Option<usize>) {
        self.limits.max_total_size = max_bytes;
    }

    /// Mutably sets the maximum individual payload size limit in bytes.
    ///
    /// # Arguments
    ///
    /// * `max_bytes` - Optional per-payload byte cap (`None` clears the bound).
    #[inline]
    pub fn set_max_payload_size(&mut self, max_bytes: Option<usize>) {
        self.limits.max_payload_size = max_bytes;
    }

    /// Returns the currently configured generation limits.
    ///
    /// # Returns
    ///
    /// A copy of the active [`GenerationLimits`].
    #[inline]
    #[must_use]
    pub fn limits(&self) -> GenerationLimits {
        self.limits
    }

    /// Returns a mutable reference to the generation limits.
    ///
    /// # Returns
    ///
    /// Exclusive reference to `self.limits` for in-place modification.
    #[inline]
    pub fn limits_mut(&mut self) -> &mut GenerationLimits {
        &mut self.limits
    }

    /// Accesses schema analysis results.
    ///
    /// # Returns
    ///
    /// Shared reference to the precomputed [`SchemaAnalysis`] for this generator's schema.
    pub fn analysis(&self) -> &SchemaAnalysis {
        &self.analysis
    }

    /// Generates a single valid payload with default configuration.
    ///
    /// Uses [`GenerationConfig::default`] (random choice branch, 1 array occurrence, nominal
    /// non-boundary values) and labels the result `"VALID_NOMINAL"`.
    ///
    /// # Returns
    ///
    /// A [`GeneratedPayload`] tagged with [`PayloadMode::Valid`].
    ///
    /// # Errors
    ///
    /// Propagates any schema traversal or DFDL unparsing error from [`Self::generate_valid_with_config`].
    pub fn generate_valid(&mut self) -> DFDLResult<GeneratedPayload> {
        self.generate_valid_with_config(
            GenerationConfig::default(),
            "VALID_NOMINAL",
            "Valid nominal payload",
        )
    }

    /// Generates a valid payload with specified configuration.
    ///
    /// Builds a schema-conforming Infoset DOM via [`ValidPayloadBuilder`], serializes it to
    /// wire octets, applies `self.post_processor` (if attached), and enforces `limits.max_payload_size`
    /// by truncating excess trailing bytes.
    ///
    /// # Arguments
    ///
    /// * `config` - [`GenerationConfig`] controlling branch choice, array count, boundary mode, and payload cap.
    /// * `name` - Distinct test identifier stored on the returned [`GeneratedPayload`].
    /// * `description` - Human-readable diagnostic summary describing the test case.
    ///
    /// # Returns
    ///
    /// A [`GeneratedPayload`] with `mode == PayloadMode::Valid` and serialized wire octets.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` if `ValidPayloadBuilder::generate_bytes` fails (for example, missing
    /// root element or unparser serialization failure).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (Infoset Representation)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Type Unparsing)
    pub fn generate_valid_with_config(
        &mut self,
        mut config: GenerationConfig,
        name: &str,
        description: &str,
    ) -> DFDLResult<GeneratedPayload> {
        // Inherit generator-level per-payload cap only when caller left config.max_payload_size unset.
        if config.max_payload_size.is_none() {
            config.max_payload_size = self.limits.max_payload_size;
        }
        let mut builder =
            ValidPayloadBuilder::new(self.schema, &self.analysis, &mut self.prng, config)
                .with_post_processor(self.post_processor);
        let mut bytes = builder.generate_bytes()?;
        // Enforce post-unparse byte cap directly in case the unparsed frame or post-processor exceeded it.
        if let Some(max_p) = self.limits.max_payload_size {
            if bytes.len() > max_p {
                bytes.truncate(max_p);
            }
        }
        Ok(GeneratedPayload {
            name: name.to_string(),
            description: description.to_string(),
            mode: PayloadMode::Valid,
            bytes,
        })
    }

    /// Generates a syntactically invalid payload by corrupting a valid base payload or dispatch key.
    ///
    /// Uses two distinct injection strategies depending on the [`SyntaxAnomaly`] variant:
    /// - [`SyntaxAnomaly::WrongDispatchKey`] mutates the discriminator element inside a valid
    ///   Infoset DOM before unparsing so framing stays valid while choice dispatch fails at parse time.
    /// - All other variants generate a valid baseline payload first and then apply byte/bit-level
    ///   mutations via [`SyntaxAnomalyInjector::apply`].
    ///
    /// # Arguments
    ///
    /// * `anomaly` - Specific [`SyntaxAnomaly`] descriptor to inject.
    ///
    /// # Returns
    ///
    /// A [`GeneratedPayload`] tagged with [`PayloadMode::SyntaxAnomaly`], truncated to
    /// `limits.max_payload_size` if configured.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` if baseline Infoset construction, valid generation, or unparsing fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and Delimiters)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
    pub fn generate_syntax_anomaly(
        &mut self,
        anomaly: SyntaxAnomaly,
    ) -> DFDLResult<GeneratedPayload> {
        match anomaly {
            SyntaxAnomaly::WrongDispatchKey {
                ref discriminator_name,
                ref invalid_key,
            } => {
                // Build a valid Infoset first so all non-discriminator framing remains parseable up to the choice.
                let mut config = GenerationConfig::default();
                if config.max_payload_size.is_none() {
                    config.max_payload_size = self.limits.max_payload_size;
                }
                let mut builder =
                    ValidPayloadBuilder::new(self.schema, &self.analysis, &mut self.prng, config)
                        .with_post_processor(self.post_processor);
                let mut doc = builder.build_infoset()?;
                // Overwrite the discriminator element value in-place; ignore missing target if schema lacks it.
                if let Some(ref mut root) = doc.root {
                    let _ = SemanticAnomalyInjector::mutate_element_value(
                        root,
                        discriminator_name,
                        invalid_key.clone(),
                    );
                }
                // Re-unparse the mutated Infoset (including any wire fixup hook) into malformed-choice bytes.
                let mut bytes = builder.unparse_to_bytes(&doc)?;
                // Clamp individual payload size after unparsing when max_payload_size is active.
                if let Some(max_p) = self.limits.max_payload_size {
                    if bytes.len() > max_p {
                        bytes.truncate(max_p);
                    }
                }

                let desc = format!(
                    "Syntactic anomaly: invalid choice dispatch key {:?} for discriminator '{}'",
                    invalid_key, discriminator_name
                );
                Ok(GeneratedPayload {
                    name: format!("SYNTAX_DISPATCH_KEY_{}", discriminator_name),
                    description: desc,
                    mode: PayloadMode::SyntaxAnomaly(anomaly),
                    bytes,
                })
            }
            _ => {
                // Generate a conforming byte stream first, then apply physical-layer corruption via PRNG.
                let valid_payload = self.generate_valid()?;
                let mut corrupted_bytes =
                    SyntaxAnomalyInjector::apply(&valid_payload.bytes, &anomaly, &mut self.prng);
                // Re-apply payload cap because TrailingGarbage or BitMisaligned can grow the buffer.
                if let Some(max_p) = self.limits.max_payload_size {
                    if corrupted_bytes.len() > max_p {
                        corrupted_bytes.truncate(max_p);
                    }
                }

                let desc = format!("Syntactic anomaly: {:?}", anomaly);
                Ok(GeneratedPayload {
                    name: format!("SYNTAX_{:?}", anomaly),
                    description: desc,
                    mode: PayloadMode::SyntaxAnomaly(anomaly),
                    bytes: corrupted_bytes,
                })
            }
        }
    }

    /// Generates a semantically invalid payload by mutating an Infoset DOM before serialization.
    ///
    /// Constructs a valid Infoset tree, applies [`SemanticAnomalyInjector::apply`] to violate
    /// an enumeration, facet bound, constant value, or assertion, and unparses the modified tree
    /// so physical framing stays well-formed while logical validation fails.
    ///
    /// # Arguments
    ///
    /// * `anomaly` - Specific [`SemanticAnomaly`] descriptor targeting an Infoset element.
    ///
    /// # Returns
    ///
    /// A [`GeneratedPayload`] tagged with [`PayloadMode::SemanticAnomaly`], truncated to
    /// `limits.max_payload_size` if configured.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` if Infoset construction or unparsing of the mutated DOM fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Types and Facets)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Enumeration and Range Facets)
    pub fn generate_semantic_anomaly(
        &mut self,
        anomaly: SemanticAnomaly,
    ) -> DFDLResult<GeneratedPayload> {
        // Inherit generator per-payload size limit when using default GenerationConfig.
        let mut config = GenerationConfig::default();
        if config.max_payload_size.is_none() {
            config.max_payload_size = self.limits.max_payload_size;
        }
        let mut builder =
            ValidPayloadBuilder::new(self.schema, &self.analysis, &mut self.prng, config)
                .with_post_processor(self.post_processor);
        let mut doc = builder.build_infoset()?;
        // Inject semantic violation (falls back to first leaf mutation if named target is absent).
        let _ = SemanticAnomalyInjector::apply(&mut doc, &anomaly);
        let mut bytes = builder.unparse_to_bytes(&doc)?;
        // Enforce per-payload truncation cap after unparsing.
        if let Some(max_p) = self.limits.max_payload_size {
            if bytes.len() > max_p {
                bytes.truncate(max_p);
            }
        }

        let desc = format!("Semantic anomaly: {:?}", anomaly);
        Ok(GeneratedPayload {
            name: format!("SEMANTIC_{:?}", anomaly),
            description: desc,
            mode: PayloadMode::SemanticAnomaly(anomaly),
            bytes,
        })
    }

    /// Generates an exhaustive test matrix covering:
    /// - Every choice branch
    /// - Range boundaries (min/max)
    /// - Syntactic corruptions (truncation, length mismatches, framing corruption, bit misalignments)
    /// - Semantic corruptions (invalid enums, out-of-range facets, unmatched dispatch keys)
    ///
    /// # Returns
    ///
    /// A `Vec<GeneratedPayload>` ordered from valid coverage cases through syntactic anomalies to
    /// semantic anomalies, stopping early if `limits.max_messages` is reached. Per-branch and
    /// per-anomaly generation failures in optional discovery loops are skipped so remaining
    /// coverage cases still run, while core syntactic primitives propagate errors.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` if baseline valid generation (when no choice branches exist) or
    /// mandatory syntactic anomaly generation (truncation, trailing garbage, length mismatch,
    /// bit misalignment) fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Validation Facets)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Explicit Lengths)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Branches and Dispatch)
    pub fn generate_exhaustive_suite(&mut self) -> DFDLResult<Vec<GeneratedPayload>> {
        let mut suite = Vec::new();
        // Clone discovered schema metadata up front to release immutable borrows on `self.analysis`.
        let choice_branches = self.analysis.choice_branches.clone();
        let enum_fields = self.analysis.enum_fields.clone();
        let bounded_fields = self.analysis.bounded_fields.clone();
        let limits = self.limits;

        // Helper closure enforcing `limits.max_messages` before appending each generated test case.
        let try_push = |suite: &mut Vec<GeneratedPayload>, payload: GeneratedPayload| -> bool {
            if let Some(max_m) = limits.max_messages {
                if suite.len() >= max_m {
                    return false;
                }
            }
            suite.push(payload);
            true
        };

        // 1. Valid Payloads covering EVERY Choice Branch
        for branch in &choice_branches {
            let cfg = GenerationConfig {
                preferred_branch_index: Some(branch.branch_index),
                ..Default::default()
            };
            let name = format!("VALID_CHOICE_BRANCH_{}", branch.branch_index);
            let desc = format!(
                "Valid payload exercising choice branch {} (key: {:?})",
                branch.branch_index, branch.branch_key
            );
            // Skip any branch that cannot be synthesized cleanly (e.g. unresolvable sub-schema), continuing coverage.
            if let Ok(payload) = self.generate_valid_with_config(cfg, &name, &desc) {
                if !try_push(&mut suite, payload) {
                    return Ok(suite);
                }
            }
        }

        // 2. Valid Nominal Payload if no choice branches exist
        if suite.is_empty() {
            let nominal = self.generate_valid()?;
            if !try_push(&mut suite, nominal) {
                return Ok(suite);
            }
        }

        // 3. Valid Boundary Values (min/max facets)
        let boundary_cfg = GenerationConfig {
            use_boundary_values: true,
            ..Default::default()
        };
        if let Ok(payload) = self.generate_valid_with_config(
            boundary_cfg,
            "VALID_FACET_BOUNDARIES",
            "Valid payload testing facet boundary extremes",
        ) {
            if !try_push(&mut suite, payload) {
                return Ok(suite);
            }
        }

        // 4. Syntactic Anomalies: Truncations (4-byte multi-field cut and 1-byte off-by-one EOF cut)
        let p_trunc4 = self.generate_syntax_anomaly(SyntaxAnomaly::Truncated { cut_bytes: 4 })?;
        if !try_push(&mut suite, p_trunc4) {
            return Ok(suite);
        }
        let p_trunc1 = self.generate_syntax_anomaly(SyntaxAnomaly::Truncated { cut_bytes: 1 })?;
        if !try_push(&mut suite, p_trunc1) {
            return Ok(suite);
        }

        // 5. Syntactic Anomalies: Trailing Garbage / Overflow
        let p_garbage =
            self.generate_syntax_anomaly(SyntaxAnomaly::TrailingGarbage { garbage_bytes: 8 })?;
        if !try_push(&mut suite, p_garbage) {
            return Ok(suite);
        }

        // 6. Syntactic Anomalies: Declared Header / Prefix Length Mismatches
        // Fall back to byte offset 0 and 2-byte width when no explicit length field was discovered.
        let (len_offset, len_width) = if let Some(len_field) = self.analysis.find_length_field() {
            (len_field.estimated_offset, len_field.estimated_width.max(1))
        } else {
            (0, 2)
        };
        // Inject both positive (+16 bytes, causes EOF overrun) and negative (-10 bytes, causes under-read).
        let p_len1 = self.generate_syntax_anomaly(SyntaxAnomaly::DeclaredLengthMismatch {
            field_offset: len_offset,
            field_width: len_width,
            delta: 16,
        })?;
        if !try_push(&mut suite, p_len1) {
            return Ok(suite);
        }
        let p_len2 = self.generate_syntax_anomaly(SyntaxAnomaly::DeclaredLengthMismatch {
            field_offset: len_offset,
            field_width: len_width,
            delta: -10,
        })?;
        if !try_push(&mut suite, p_len2) {
            return Ok(suite);
        }

        // 7. Syntactic Anomalies: Bitstream Misalignment (3-bit shift desynchronizes byte-aligned fields)
        let p_bit = self.generate_syntax_anomaly(SyntaxAnomaly::BitMisaligned { extra_bits: 3 })?;
        if !try_push(&mut suite, p_bit) {
            return Ok(suite);
        }

        // 8. Syntactic Anomalies: Unmatched Choice Dispatch Key (Syntactic branch resolution failure)
        for (discriminator_name, valid_keys) in self.analysis.find_choice_discriminators() {
            // Synthesize an out-of-set numeric key (+99 above max) when all known keys are ASCII digits;
            // otherwise use a sentinel string unmatched by any branch key.
            let invalid_key = if valid_keys
                .iter()
                .all(|s| s.chars().all(|c| c.is_ascii_digit()))
            {
                let max_key = valid_keys
                    .iter()
                    .filter_map(|s| s.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0);
                DfdlValue::UnsignedInt((max_key.saturating_add(99)) as u32)
            } else {
                DfdlValue::String("__INVALID_DISPATCH_KEY__".to_string())
            };

            let anomaly = SyntaxAnomaly::WrongDispatchKey {
                discriminator_name,
                invalid_key,
            };
            if let Ok(payload) = self.generate_syntax_anomaly(anomaly) {
                if !try_push(&mut suite, payload) {
                    return Ok(suite);
                }
            }
        }

        // 9. Semantic Anomalies: Wrong Enum Values
        for field in &enum_fields {
            // Match numeric vs textual enumeration representation so unparsing succeeds while facet validation fails.
            let invalid_enum = if field
                .enumerations
                .iter()
                .all(|s| s.chars().all(|c| c.is_ascii_digit()))
            {
                let max_val = field
                    .enumerations
                    .iter()
                    .filter_map(|s| s.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0);
                (max_val.saturating_add(99)).to_string()
            } else {
                "INVALID_ENUM_ANOMALY".to_string()
            };
            let anomaly = SemanticAnomaly::WrongEnum {
                target_name: field.name.clone(),
                invalid_value: invalid_enum,
            };
            if let Ok(payload) = self.generate_semantic_anomaly(anomaly) {
                if !try_push(&mut suite, payload) {
                    return Ok(suite);
                }
            }
        }

        // 10. Semantic Anomalies: Out-of-bounds Facets
        for field in &bounded_fields {
            // Prefer exceeding `max_inclusive` by +10, else dipping below `min_inclusive` by -10, with string/long fallbacks.
            let invalid_val = if let Some(ref max_s) = field.max_inclusive {
                if let Ok(max_num) = max_s.parse::<i64>() {
                    DfdlValue::Long(max_num.saturating_add(10))
                } else {
                    DfdlValue::String("999999".into())
                }
            } else if let Some(ref min_s) = field.min_inclusive {
                if let Ok(min_num) = min_s.parse::<i64>() {
                    DfdlValue::Long(min_num.saturating_sub(10))
                } else {
                    DfdlValue::String("0".into())
                }
            } else {
                DfdlValue::Long(9999)
            };

            let anomaly = SemanticAnomaly::FacetOutOfBounds {
                target_name: field.name.clone(),
                invalid_value: invalid_val,
            };
            if let Ok(payload) = self.generate_semantic_anomaly(anomaly) {
                if !try_push(&mut suite, payload) {
                    return Ok(suite);
                }
            }
        }

        // 11. Semantic Anomalies: Wrong Constant / Fixed Values
        for (field, expected_val) in self.analysis.find_constant_fields() {
            // Perturb fixed/constant scalar values with wrapping arithmetic (+99) to preserve integer bit-width.
            let invalid_val = match &expected_val {
                DfdlValue::UnsignedByte(b) => DfdlValue::UnsignedByte(b.wrapping_add(99)),
                DfdlValue::UnsignedShort(s) => DfdlValue::UnsignedShort(s.wrapping_add(99)),
                DfdlValue::UnsignedInt(i) => DfdlValue::UnsignedInt(i.wrapping_add(99)),
                DfdlValue::UnsignedLong(l) => DfdlValue::UnsignedLong(l.wrapping_add(99)),
                DfdlValue::Byte(b) => DfdlValue::Byte(b.wrapping_add(99)),
                DfdlValue::Short(s) => DfdlValue::Short(s.wrapping_add(99)),
                DfdlValue::Int(i) => DfdlValue::Int(i.wrapping_add(99)),
                DfdlValue::Long(l) => DfdlValue::Long(l.wrapping_add(99)),
                DfdlValue::String(s) => DfdlValue::String(format!("{}_INVALID_CONST", s)),
                _ => DfdlValue::UnsignedByte(255),
            };

            let anomaly = SemanticAnomaly::WrongConstantValue {
                target_name: field.name.clone(),
                expected_value: expected_val,
                invalid_value: invalid_val,
            };
            if let Ok(payload) = self.generate_semantic_anomaly(anomaly) {
                if !try_push(&mut suite, payload) {
                    return Ok(suite);
                }
            }
        }

        // 12. Ensure at least one semantic anomaly is present in the exhaustive suite (if limits allow)
        // Guarantees negative semantic coverage even for schemas lacking enums, bounds, or fixed values.
        if !suite
            .iter()
            .any(|p| matches!(p.mode, PayloadMode::SemanticAnomaly(_)))
        {
            let target_name = self
                .analysis
                .all_elements
                .first()
                .map(|e| e.name.clone())
                .unwrap_or_else(|| "element".to_string());
            let anomaly = SemanticAnomaly::FacetOutOfBounds {
                target_name,
                invalid_value: DfdlValue::UnsignedByte(255),
            };
            if let Ok(payload) = self.generate_semantic_anomaly(anomaly) {
                let _ = try_push(&mut suite, payload);
            }
        }

        Ok(suite)
    }

    /// Writes payloads to a PCAP stream with network encapsulation, cycling through `payloads`
    /// up to `count` packets (or one complete pass if `count == 0`), strictly respecting
    /// configured message count and total size limits.
    ///
    /// Timestamps start at Unix epoch `1_700_000_000.000000` and advance by `10_000` microseconds
    /// (`10` ms) per packet. Cumulative size accounting includes the 24-byte PCAP global header,
    /// each 16-byte PCAP packet record header, and the encapsulated frame clamped by
    /// `self.pcap_writer.snaplen`.
    ///
    /// # Arguments
    ///
    /// * `w` - Destination [`std::io::Write`] stream receiving the binary PCAP data.
    /// * `payloads` - Non-empty or empty slice of pre-generated payloads to cycle through.
    /// * `count` - Target packet count (`0` means emit `payloads.len()` packets once).
    /// * `config` - Ethernet/IPv4 addressing used when `transport` is [`TransportProtocol::Udp`].
    /// * `transport` - Encapsulation mode (`Raw` or `Udp` with 42-byte Ethernet+IPv4+UDP header).
    ///
    /// # Returns
    ///
    /// A [`GenerationReport`] detailing packets written, total PCAP byte length, and whether
    /// message-count or byte-size limits stopped emission.
    ///
    /// # Errors
    ///
    /// Propagates any [`std::io::Error`] from writing the global header or encapsulated packets
    /// (including `InvalidInput` if a UDP payload exceeds `65_507` octets).
    pub fn write_cycled_pcap<W: Write>(
        &self,
        w: &mut W,
        payloads: &[GeneratedPayload],
        count: usize,
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> std::io::Result<GenerationReport> {
        let mut report = GenerationReport::default();
        // Standard libpcap global file header size in octets.
        const PCAP_GLOBAL_HEADER_LEN: usize = 24;

        // Abort before writing any bytes if `max_total_size` cannot fit even the 24-byte global header.
        if let Some(max_bytes) = self.limits.max_total_size {
            if max_bytes < PCAP_GLOBAL_HEADER_LEN {
                report.reached_size_limit = true;
                return Ok(report);
            }
        }

        self.pcap_writer.write_header(w)?;
        report.total_bytes = PCAP_GLOBAL_HEADER_LEN;

        // With an empty payload slice, return a valid empty PCAP containing only the global header.
        if payloads.is_empty() {
            return Ok(report);
        }

        // Determine target packet count: explicit `count` if > 0, else one pass over `payloads`, capped by `max_messages`.
        let target_count = if count > 0 {
            match self.limits.max_messages {
                Some(m) => count.min(m),
                None => count,
            }
        } else {
            match self.limits.max_messages {
                Some(m) => payloads.len().min(m),
                None => payloads.len(),
            }
        };

        // Synthetic monotonic PCAP timestamps starting at 2023-11-14T22:13:20Z (+10 ms per packet).
        let mut sec = 1_700_000_000u32;
        let mut usec = 0u32;

        for i in 0..target_count {
            // Wrap index modulo `payloads.len()` using checked arithmetic.
            let Some(idx) = i.checked_rem(payloads.len()) else {
                break;
            };
            let Some(payload) = payloads.get(idx) else {
                break;
            };
            // Guard against `max_messages == Some(0)` or reaching the limit prior to writing.
            if let Some(max_msg) = self.limits.max_messages {
                if report.message_count >= max_msg {
                    report.reached_message_limit = true;
                    break;
                }
            }

            // Compute encapsulated frame size: Ethernet (14) + IPv4 (20) + UDP (8) = 42 bytes for UDP.
            let frame_len = match transport {
                TransportProtocol::Raw => payload.bytes.len(),
                TransportProtocol::Udp { .. } => payload.bytes.len().saturating_add(42),
            };
            // Account for the 16-byte PCAP packet record header plus captured frame bytes up to `snaplen`.
            let packet_record_len =
                16usize.saturating_add(frame_len.min(self.pcap_writer.snaplen as usize));

            // Stop prior to writing the next packet if appending it would exceed `max_total_size`.
            if let Some(max_bytes) = self.limits.max_total_size {
                if report.total_bytes.saturating_add(packet_record_len) > max_bytes {
                    report.reached_size_limit = true;
                    break;
                }
            }

            self.pcap_writer.write_encapsulated_packet(
                w,
                sec,
                usec,
                config,
                transport,
                &payload.bytes,
            )?;

            report.total_bytes = report.total_bytes.saturating_add(packet_record_len);
            report.message_count = report.message_count.saturating_add(1);

            // Exit immediately after the packet that hits `max_messages`.
            if let Some(max_msg) = self.limits.max_messages {
                if report.message_count >= max_msg {
                    report.reached_message_limit = true;
                    break;
                }
            }

            // Advance synthetic packet timestamp by 10 ms, rolling microseconds over into seconds at 1,000,000 us.
            usec = usec.saturating_add(10_000);
            if usec >= 1_000_000 {
                sec = sec.saturating_add(1);
                usec = 0;
            }
        }

        // Flag `reached_message_limit` when either the requested `count` or `max_messages` was satisfied.
        if (count > 0 && report.message_count >= count)
            || self
                .limits
                .max_messages
                .is_some_and(|m| report.message_count >= m)
        {
            report.reached_message_limit = true;
        }

        Ok(report)
    }

    /// Writes all payloads to a PCAP stream with network encapsulation, strictly respecting
    /// configured message count and total size limits.
    ///
    /// Delegates to [`Self::write_cycled_pcap`] with `count = payloads.len()` so every payload
    /// is emitted at most once in slice order.
    ///
    /// # Arguments
    ///
    /// * `w` - Destination [`std::io::Write`] stream.
    /// * `payloads` - Slice of generated payloads to serialize into PCAP packets.
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// A [`GenerationReport`] summarizing emitted packet count, byte total, and limit flags.
    ///
    /// # Errors
    ///
    /// Propagates any [`std::io::Error`] encountered while writing the PCAP stream.
    pub fn write_pcap<W: Write>(
        &self,
        w: &mut W,
        payloads: &[GeneratedPayload],
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> std::io::Result<GenerationReport> {
        self.write_cycled_pcap(w, payloads, payloads.len(), config, transport)
    }

    /// Converts generated payloads into a standalone PCAP file byte vector.
    ///
    /// Convenience wrapper over [`Self::write_pcap`] writing into an in-memory `Vec<u8>`.
    ///
    /// # Arguments
    ///
    /// * `payloads` - Slice of generated payloads to package into a PCAP buffer.
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// Complete PCAP byte buffer containing the global header and encapsulated packet records.
    ///
    /// # Errors
    ///
    /// Propagates any [`std::io::Error`] returned by [`Self::write_pcap`].
    pub fn export_pcap_bytes(
        &self,
        payloads: &[GeneratedPayload],
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.write_pcap(&mut bytes, payloads, config, transport)?;
        Ok(bytes)
    }

    /// Converts generated payloads into a standalone PCAP file byte vector along with its generation report.
    ///
    /// # Arguments
    ///
    /// * `payloads` - Slice of generated payloads to package into a PCAP buffer.
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// A tuple `(bytes, report)` pairing the serialized PCAP buffer with its [`GenerationReport`].
    ///
    /// # Errors
    ///
    /// Propagates any [`std::io::Error`] returned by [`Self::write_pcap`].
    pub fn export_pcap_with_report(
        &self,
        payloads: &[GeneratedPayload],
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> std::io::Result<(Vec<u8>, GenerationReport)> {
        let mut bytes = Vec::new();
        let report = self.write_pcap(&mut bytes, payloads, config, transport)?;
        Ok((bytes, report))
    }

    /// Generates a suite of exclusively valid payloads covering the schema exhaustively:
    /// - Every choice branch discovered in the schema
    /// - Nominal payloads
    /// - Range boundaries (min/max facet values)
    /// - Array occurrence variations (min_occurs, nominal, max_occurs)
    ///
    /// Respects `max_messages` limits if configured.
    ///
    /// # Returns
    ///
    /// A `Vec<GeneratedPayload>` where every element has `mode == PayloadMode::Valid`,
    /// bounded by `self.limits.max_messages`. Individual branch, boundary, or array-count
    /// failures are skipped via `if let Ok(...)` rather than aborting the suite.
    ///
    /// # Errors
    ///
    /// Never fails directly in the current implementation (`Ok(suite)`), returning `DFDLResult`
    /// for signature consistency with other suite generators.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Facets)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Occurs and Array Elements)
    pub fn generate_valid_suite(&mut self) -> DFDLResult<Vec<GeneratedPayload>> {
        let mut suite = Vec::new();
        // Snapshot discovered choice branches to avoid borrowing `self.analysis` across `&mut self` calls.
        let choice_branches = self.analysis.choice_branches.clone();

        // 1. Valid Payloads covering EVERY Choice Branch
        for branch in &choice_branches {
            // Abort early if `max_messages` cap has already been filled.
            if let Some(max_m) = self.limits.max_messages {
                if suite.len() >= max_m {
                    return Ok(suite);
                }
            }
            let cfg = GenerationConfig {
                preferred_branch_index: Some(branch.branch_index),
                ..Default::default()
            };
            let name = format!("VALID_CHOICE_BRANCH_{}", branch.branch_index);
            let desc = format!(
                "Valid payload exercising choice branch {} (name: '{}', key: {:?})",
                branch.branch_index, branch.branch_name, branch.branch_key
            );
            if let Ok(payload) = self.generate_valid_with_config(cfg, &name, &desc) {
                suite.push(payload);
            }
        }

        // 2. Valid Nominal Payload
        // Emit a default-configured nominal message when message budget remains.
        if self.limits.max_messages.is_none_or(|m| suite.len() < m) {
            if let Ok(nominal) = self.generate_valid() {
                suite.push(nominal);
            }
        }

        // 3. Valid Boundary Values (min/max facets)
        // Exercise inclusive/exclusive schema boundary extremes when message budget remains.
        if self.limits.max_messages.is_none_or(|m| suite.len() < m) {
            let boundary_cfg = GenerationConfig {
                use_boundary_values: true,
                ..Default::default()
            };
            if let Ok(payload) = self.generate_valid_with_config(
                boundary_cfg,
                "VALID_FACET_BOUNDARIES",
                "Valid payload testing facet boundary extremes",
            ) {
                suite.push(payload);
            }
        }

        // 4. Valid Array Occurrences Variations
        // Probe single-element and multi-element array cardinalities (1, 2, 3 occurrences).
        for count in [1, 2, 3] {
            if let Some(max_m) = self.limits.max_messages {
                if suite.len() >= max_m {
                    return Ok(suite);
                }
            }
            let arr_cfg = GenerationConfig {
                array_occurrences: count,
                ..Default::default()
            };
            let name = format!("VALID_ARRAY_OCCURRENCES_{}", count);
            let desc = format!("Valid payload with {} array occurrences", count);
            if let Ok(payload) = self.generate_valid_with_config(arr_cfg, &name, &desc) {
                suite.push(payload);
            }
        }

        Ok(suite)
    }

    /// Generates a sequence of valid payloads respecting configured message and size limits.
    ///
    /// Produces up to `min(count, max_messages)` sequentially named packets (`VALID_PACKET_0`,
    /// `VALID_PACKET_1`, ...) using [`GenerationConfig::default`], stopping before appending any
    /// payload that would push cumulative raw payload bytes over `limits.max_total_size`.
    ///
    /// # Arguments
    ///
    /// * `count` - Desired number of valid payloads prior to `max_messages` and `max_total_size` caps.
    ///
    /// # Returns
    ///
    /// A `Vec<GeneratedPayload>` containing the valid payloads that fit within configured budgets.
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLError` from [`Self::generate_valid_with_config`].
    pub fn generate_valid_sequence(&mut self, count: usize) -> DFDLResult<Vec<GeneratedPayload>> {
        // Clamp requested count to `limits.max_messages` before preallocating.
        let target_count = match self.limits.max_messages {
            Some(m) => count.min(m),
            None => count,
        };
        let mut suite = Vec::with_capacity(target_count);
        let mut cumulative_bytes = 0usize;

        for i in 0..target_count {
            let name = format!("VALID_PACKET_{}", i);
            let desc = format!("Valid payload sequence packet #{}", i);
            let payload =
                self.generate_valid_with_config(GenerationConfig::default(), &name, &desc)?;

            // Stop prior to pushing if adding this payload's raw bytes would exceed `max_total_size`.
            if let Some(max_total) = self.limits.max_total_size {
                if cumulative_bytes.saturating_add(payload.bytes.len()) > max_total {
                    break;
                }
            }
            cumulative_bytes = cumulative_bytes.saturating_add(payload.bytes.len());
            suite.push(payload);
        }
        Ok(suite)
    }

    /// Generates a valid PCAP capture containing exclusively valid, schema-compliant packets,
    /// respecting configured message count and total size limits.
    ///
    /// If `count == 0` and `limits.max_messages` is `None`, generates the exhaustive valid suite.
    /// If `count > 0` or `limits.max_messages` is `Some`, generates up to `count` (or `max_messages`) valid packets.
    /// In all cases, generation stops immediately once `max_total_size` is reached.
    ///
    /// # Arguments
    ///
    /// * `w` - Destination [`std::io::Write`] stream receiving the PCAP capture.
    /// * `count` - Packet count (`0` with `max_messages == None` triggers [`Self::generate_valid_suite`]).
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// A [`GenerationReport`] reflecting actual packets written and limit enforcement.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` from payload synthesis or wraps any PCAP [`std::io::Error`] into
    /// `DFDLErrorKind::Unparse`.
    pub fn write_valid_pcap<W: Write>(
        &mut self,
        w: &mut W,
        count: usize,
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> DFDLResult<GenerationReport> {
        // Select between exhaustive schema coverage (when unconstrained count==0) or a packet sequence.
        let payloads = if count == 0 && self.limits.max_messages.is_none() {
            self.generate_valid_suite()?
        } else {
            let target_count = if count > 0 {
                count
            } else {
                self.limits.max_messages.unwrap_or(10)
            };
            let mut seq = Vec::with_capacity(target_count);
            for i in 0..target_count {
                let name = format!("VALID_PACKET_{}", i);
                let desc = format!("Valid payload sequence packet #{}", i);
                let p =
                    self.generate_valid_with_config(GenerationConfig::default(), &name, &desc)?;
                let p_len = p.bytes.len();
                seq.push(p);

                // Early exit optimization if size limit is far exceeded
                // Estimate 24-byte global header + N * (p_len + 16-byte record header + 42-byte UDP/IP/Eth framing).
                if let Some(max_s) = self.limits.max_total_size {
                    let approx_pcap_size =
                        24usize.saturating_add(seq.len().saturating_mul(p_len.saturating_add(58)));
                    if approx_pcap_size > max_s.saturating_add(p_len.saturating_add(58)) {
                        break;
                    }
                }
            }
            seq
        };
        // Delegate final byte-exact truncation/limit accounting to `write_pcap`, mapping IO errors to `Unparse`.
        self.write_pcap(w, &payloads, config, transport)
            .map_err(|e| {
                dfdl_core::error::DFDLError::new(
                    dfdl_core::error::DFDLErrorKind::Unparse,
                    &e.to_string(),
                )
            })
    }

    /// Exports an exclusively valid PCAP capture directly as a byte vector.
    ///
    /// # Arguments
    ///
    /// * `count` - Packet count (`0` with `max_messages == None` exports the full valid suite).
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// Serialized PCAP file octets containing exclusively [`PayloadMode::Valid`] packets.
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLError` returned by [`Self::write_valid_pcap`].
    pub fn export_valid_pcap_bytes(
        &mut self,
        count: usize,
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> DFDLResult<Vec<u8>> {
        let mut buf = Vec::new();
        self.write_valid_pcap(&mut buf, count, config, transport)?;
        Ok(buf)
    }

    /// Exports an exclusively valid PCAP capture directly as a byte vector along with its generation report.
    ///
    /// # Arguments
    ///
    /// * `count` - Packet count (`0` with `max_messages == None` exports the full valid suite).
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// A tuple `(bytes, report)` containing the PCAP buffer and its [`GenerationReport`].
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLError` returned by [`Self::write_valid_pcap`].
    pub fn export_valid_pcap_with_report(
        &mut self,
        count: usize,
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> DFDLResult<(Vec<u8>, GenerationReport)> {
        let mut buf = Vec::new();
        let report = self.write_valid_pcap(&mut buf, count, config, transport)?;
        Ok((buf, report))
    }

    /// Generates an exhaustive PCAP capture exercising valid, syntactic, and semantic cases,
    /// cycling through the test suite up to `count` packets (or one complete pass if `count == 0`),
    /// strictly respecting configured message count and total size limits.
    ///
    /// # Arguments
    ///
    /// * `w` - Destination [`std::io::Write`] stream receiving the PCAP capture.
    /// * `count` - Target packet count (`0` writes one complete pass of the exhaustive suite).
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// A [`GenerationReport`] detailing packets emitted and whether any limit halted output.
    ///
    /// # Errors
    ///
    /// Returns a `DFDLError` from [`Self::generate_exhaustive_suite`] or wraps any PCAP
    /// [`std::io::Error`] into `DFDLErrorKind::Unparse`.
    pub fn write_exhaustive_pcap<W: Write>(
        &mut self,
        w: &mut W,
        count: usize,
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> DFDLResult<GenerationReport> {
        // Synthesize the complete positive/negative test matrix, then stream/cycle it into PCAP.
        let suite = self.generate_exhaustive_suite()?;
        self.write_cycled_pcap(w, &suite, count, config, transport)
            .map_err(|e| {
                dfdl_core::error::DFDLError::new(
                    dfdl_core::error::DFDLErrorKind::Unparse,
                    &e.to_string(),
                )
            })
    }

    /// Exports an exhaustive PCAP capture directly as a byte vector.
    ///
    /// # Arguments
    ///
    /// * `count` - Target packet count (`0` exports one complete pass of the exhaustive suite).
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// Serialized PCAP file octets covering valid, syntactic-anomaly, and semantic-anomaly cases.
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLError` returned by [`Self::write_exhaustive_pcap`].
    pub fn export_exhaustive_pcap_bytes(
        &mut self,
        count: usize,
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> DFDLResult<Vec<u8>> {
        let mut buf = Vec::new();
        self.write_exhaustive_pcap(&mut buf, count, config, transport)?;
        Ok(buf)
    }

    /// Exports an exhaustive PCAP capture directly as a byte vector along with its generation report.
    ///
    /// # Arguments
    ///
    /// * `count` - Target packet count (`0` exports one complete pass of the exhaustive suite).
    /// * `config` - Network layer MAC/IPv4 addressing for UDP encapsulation.
    /// * `transport` - Transport encapsulation (`Raw` or `Udp`).
    ///
    /// # Returns
    ///
    /// A tuple `(bytes, report)` pairing the exhaustive PCAP buffer with its [`GenerationReport`].
    ///
    /// # Errors
    ///
    /// Propagates any `DFDLError` returned by [`Self::write_exhaustive_pcap`].
    pub fn export_exhaustive_pcap_with_report(
        &mut self,
        count: usize,
        config: &NetworkConfig,
        transport: &TransportProtocol,
    ) -> DFDLResult<(Vec<u8>, GenerationReport)> {
        let mut buf = Vec::new();
        let report = self.write_exhaustive_pcap(&mut buf, count, config, transport)?;
        Ok((buf, report))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod aud017_tests {
    use super::*;

    /// Verifies `AUD-017`: `generate_valid_sequence(5)` advances `FastPrng` state across
    /// iterations and emits distinct pseudorandom payloads rather than 5 identical copies.
    #[test]
    fn test_aud017_generate_valid_sequence_advances_prng() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/">
                <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                             alignment="1" alignmentUnits="bits" lengthKind="implicit" lengthUnits="bytes"
                             encoding="US-ASCII" encodingErrorPolicy="error" fillByte="%#r00;"
                             binaryNumberRep="binary" binaryNumberCheckPolicy="lax" sequenceKind="ordered" initiatedContent="no"
                             initiator="" terminator="" separator="" floating="no"
                             leadingSkip="0" trailingSkip="0"/>
            </xs:appinfo></xs:annotation>
            <xs:element name="Msg"><xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:unsignedInt"/>
                <xs:element name="b" type="xs:unsignedInt"/>
            </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#;
        let schema = dfdl_schema::SchemaCompiler::new()
            .compile_str(xsd)
            .expect("compile schema");
        let mut gen = PayloadGenerator::new(&schema, 42);
        let seq = gen.generate_valid_sequence(5).expect("generate 5");
        assert_eq!(seq.len(), 5);
        let unique: std::collections::BTreeSet<&[u8]> =
            seq.iter().map(|p| p.bytes.as_slice()).collect();
        assert!(
            unique.len() > 1,
            "expected distinct payloads, got {:?}",
            seq
        );
    }
}
