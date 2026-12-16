//! `dfdl-payload-generator` — Schema-driven DFDL payload and PCAP capture generator.
//!
//! Generates authentic binary payloads conforming to any DFDL schema, with exhaustive coverage
//! of:
//! - Valid payloads across all choice branches and facet boundaries
//! - Syntactically invalid payloads (truncations, framing errors, length mismatches, bit misalignment)
//! - Semantically invalid payloads (out-of-bounds facets, wrong enums, unmatched dispatch keys, failed asserts)
//! - Direct export to PCAP capture format with Ethernet, IPv4, and UDP encapsulation.
//!
//! Standard reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131).

pub mod generator;
pub mod pcap;
pub mod prng;
pub mod schema_walk;
pub mod semantic;
pub mod syntax;
pub mod valid;

pub use generator::{
    GeneratedPayload, GenerationLimits, GenerationReport, PayloadGenerator, PayloadMode,
};
pub use pcap::{LinkType, NetworkConfig, PcapFile, PcapPacket, PcapWriter, TransportProtocol};
pub use prng::FastPrng;
pub use schema_walk::{AnalyzedElementType, ChoiceBranchTarget, ElementFieldInfo, SchemaAnalysis};
pub use semantic::{SemanticAnomaly, SemanticAnomalyInjector};
pub use syntax::{SyntaxAnomaly, SyntaxAnomalyInjector};
pub use valid::{stanag5602_wire_fixup, GenerationConfig, ValidPayloadBuilder};
