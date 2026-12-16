//! Compiled Schema Intermediate Representation (IR) module.
//!
//! Aligned with DFDL 1.0 §§5–8 semantic model.
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100).

#[cfg(feature = "frontend-hir")]
#[doc(hidden)]
pub mod builder;
#[cfg(not(feature = "frontend-hir"))]
#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub(crate) mod builder;

#[cfg(feature = "frontend-hir")]
#[doc(hidden)]
pub mod ir;
#[cfg(not(feature = "frontend-hir"))]
#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub(crate) mod ir;

#[cfg_attr(not(feature = "frontend-hir"), allow(dead_code))]
pub mod semantic;
pub mod types;

#[cfg(feature = "frontend-hir")]
#[doc(hidden)]
pub use builder::SchemaBuilder;

pub use ir::ResolvedProperties;
pub use semantic::{
    BitLengthBounds, EffectFlags, PhysicalCodecPlan, Presence, SemanticSchema, SemanticTerm,
    SemanticTermKind, TermAnalysis,
};
pub use types::{AlignmentKind, EmptyElementParsePolicy, LengthKind, NodeId, Representation};
