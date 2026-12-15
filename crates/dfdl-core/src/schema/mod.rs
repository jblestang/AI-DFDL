//! Compiled Schema Intermediate Representation (IR) module.
//!
//! Aligned with DFDL 1.0 §§5–8 semantic model.
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100).

pub mod builder;
pub mod ir;
pub mod semantic;

pub use builder::{validate_schema_ir, SchemaBuilder};
pub use ir::{
    CompiledChoice, CompiledElement, CompiledSchema, CompiledSequence, CompiledTerm, CompiledType,
    EmptyElementParsePolicy, LengthKind, NodeId, Representation, ResolvedProperties, TermKind,
    AlignmentKind,
};
pub use semantic::{
    BitLengthBounds, EffectFlags, PhysicalCodecPlan, Presence, SemanticSchema, TermAnalysis,
};
