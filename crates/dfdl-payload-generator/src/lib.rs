//! `dfdl-payload-generator` — Schema-driven DFDL payload and PCAP capture generator.
//!
//! Generates binary payloads conforming to any compiled DFDL schema (`SemanticSchema`),
//! along with controlled negative test cases and packet capture serialization:
//! - Valid payloads across discovered choice branches, array bounds, and facet boundaries
//! - Syntactically invalid payloads (truncations, trailing garbage, length mismatches, framing corruption, bit misalignment)
//! - Semantically invalid payloads (out-of-bounds facets, wrong enumerations, wrong constants, unmatched dispatch keys, failed asserts)
//! - Direct export to libpcap/tcpdump PCAP captures with Ethernet, IPv4, and UDP encapsulation
//!
//! # Architecture & Pipeline
//!
//! 1. [`schema_walk`]: Introspects a compiled `SemanticSchema` to map choice branches, array bounds,
//!    facets, delimiters, and explicit length bindings without protocol-specific assumptions.
//! 2. [`valid`]: Synthesizes well-formed DFDL Infoset trees and unparses them into binary payloads
//!    via `UnparserEngine`.
//! 3. [`syntax`] & [`semantic`]: Inject physical-layer framing defects or logical schema violations
//!    against valid baseline artifacts.
//! 4. [`generator`]: Coordinates the end-to-end test matrix under `GenerationLimits` and emits
//!    `GeneratedPayload` records and `GenerationReport` summaries.
//! 5. [`pcap`]: Encapsulates generated payloads into `PcapFile` / `PcapWriter` streams.
//!
//! # Key Invariants
//!
//! - **Deterministic**: Seeded via [`FastPrng`] (`SplitMix64` / `XorShift64*`) using saturating/wrapping
//!   integer arithmetic with no panics on seed `0`.
//! - **Schema-agnostic**: All branch targets and field constraints are derived dynamically from
//!   `SemanticSchema` metadata rather than hardcoded protocol names.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (The DFDL Infoset)
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Components)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Validation)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and Optional Elements)

/// Unified payload generation coordinator, test matrix builder, and generation limits/reporting.
pub mod generator;
/// Zero-dependency libpcap/tcpdump capture file and Ethernet/IPv4/UDP packet encapsulation writer.
pub mod pcap;
/// Deterministic 64-bit pseudo-random number generator (`FastPrng`) for reproducible synthesis.
pub mod prng;
/// Compiled DFDL schema traversal for discovering choices, facets, delimiters, and length bindings.
pub mod schema_walk;
/// Logical-layer anomaly injector violating facets, enumerations, constants, assertions, or dispatch keys.
pub mod semantic;
/// Physical-layer anomaly injector introducing truncation, framing, length, and bit-alignment defects.
pub mod syntax;
/// Valid DFDL Infoset synthesis and binary unparsing via `UnparserEngine`.
pub mod valid;

// Re-export coordinator types and payload classification enums.
pub use generator::{
    GeneratedPayload, GenerationLimits, GenerationReport, PayloadGenerator, PayloadMode,
};
// Re-export PCAP framing, addressing, and capture writer types.
pub use pcap::{LinkType, NetworkConfig, PcapFile, PcapPacket, PcapWriter, TransportProtocol};
// Re-export deterministic PRNG for caller-controlled seed management.
pub use prng::FastPrng;
// Re-export schema introspection outputs and element/choice descriptors.
pub use schema_walk::{AnalyzedElementType, ChoiceBranchTarget, ElementFieldInfo, SchemaAnalysis};
// Re-export semantic anomaly definitions and mutator.
pub use semantic::{SemanticAnomaly, SemanticAnomalyInjector};
// Re-export syntactic anomaly definitions and mutator.
pub use syntax::{SyntaxAnomaly, SyntaxAnomalyInjector};
// Re-export valid payload builder, generation configuration, and wire-level fixup helper.
pub use valid::{stanag5602_wire_fixup, GenerationConfig, ValidPayloadBuilder};
