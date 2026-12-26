//! JIT compiler for DFDL binary formats powered by Cranelift.
//!
//! # Purpose & Architecture Role
//!
//! `dfdl-jit` compiles statically sized DFDL 1.0 binary schemas into native machine code
//! via Cranelift, delivering near-native, zero-heap-allocation decoding and encoding for
//! fixed-layout telemetry packets, sub-byte bitfields, fixed-count scalar arrays, and
//! single-byte-discriminated choice structures.
//!
//! The crate is structured around a five-stage pipeline:
//!
//! 1. **Layout Lowering ([`layout`])**: Flattens a [`SemanticSchema`] into a
//!    [`JitRecordLayout`] containing 0-based wire bit offsets, host record byte offsets,
//!    uniform `dfdl:fillByte` metadata, loop-eligible [`JitArrayMeta`] descriptors, and
//!    [`JitBranchLayout`] alternatives. Any unsupported DFDL construct fails closed with
//!    [`JitError::UnsupportedSchema`].
//! 2. **Optimization Planning ([`optimizer`])**: Lowers field and array descriptors into an
//!    [`OptimizedPlan`] of [`OptimizedOp`] steps, fusing adjacent sub-byte bitfields into
//!    enclosing register words (`1`, `2`, `4`, or `8` bytes) under
//!    [`JitOptimizationLevel::Aggressive`] and coalescing raw byte spans.
//! 3. **Native Codegen & Runtime ([`compiler`])**: Emits `extern "C"` machine-code codecs
//!    for decoding ([`JitDecoder`]) and encoding ([`JitEncoder`]) using unaligned memory
//!    accesses, `br_table` jump tables for dense choice discriminants, and counted loops
//!    for large uniform arrays.
//! 4. **Diagnostics ([`error`])**: Maps compile-time validation/codegen failures and
//!    negative `i64` C-ABI sentinel return codes (`-1`, `-2`, `<= -1000`) to [`JitError`].
//! 5. **Hybrid Interpreter Bridge ([`hybrid`])**: Provides [`HybridRuntime`], which compiles
//!    every JIT-eligible complex element subtree up front and transparently falls back to
//!    `dfdl_core`'s `ParserEngine` / `UnparserEngine` for dynamic or unsupported regions.
//!
//! # Host Record Buffer ABI & Key Invariants
//!
//! ```text
//! Host Record Buffer [0 .. record_size) (1-byte aligned, rounded up to 8-byte multiple)
//! +-------------------+---------------------------------------------------------------+
//! | Bytes [0 .. 4)    | u32 native-endian choice discriminant (reserved on flat recs) |
//! | Bytes [4 .. N)    | Naturally aligned scalar slots & contiguous array elements     |
//! +-------------------+---------------------------------------------------------------+
//! ```
//!
//! - **Fail-Closed Bounds Safety**: Both `record_size` and `min_wire_bytes` are bounded by
//!   `layout::MAX_JIT_RECORD_BYTES` (16 MiB) so all byte and bit offsets fit in signed
//!   32-bit Cranelift displacements without wraparound.
//! - **Sub-Byte Bitfields**: Non-byte-aligned fields require `byteOrder="bigEndian"` and
//!   `bitOrder="mostSignificantBitFirst"` and must fit within a 64-bit window from their
//!   enclosing byte boundary.
//! - **Choice Dispatch**: Supported choices use either 1-byte `dfdl:initiator` tags or
//!   `dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }"` with integer
//!   `dfdl:choiceBranchKey` values; active-branch field accessors guard reads and writes
//!   using the stored `u32` discriminant in `[0..4)`.
//! - **Framing Semantics**: Element and group framing follows the DFDL 1.0 §12.1 order
//!   (`leadingSkip -> alignment -> initiator -> content`) under automatic alignment, with
//!   encoder gap bytes pre-initialized to the schema's uniform `dfdl:fillByte`.
//!
//! # C-ABI Native Codec Contract
//!
//! Every [`JitDecoder`] and [`JitEncoder`] invokes a compiled `extern "C"` function with
//! signature `fn(src_ptr: *const u8, src_len: usize, dst_ptr: *mut u8, dst_len: usize) -> i64`:
//!
//! ```text
//! Return i64       | Meaning
//! -----------------+-----------------------------------------------------------------
//! >= 0             | Exact wire bytes consumed (decode) or written (encode)
//! -1               | Source slice shorter than branch/record minimum (BufferTooShort)
//! -2               | Destination slice smaller than required capacity (DestinationTooSmall)
//! <= -1000         | Unmatched choice tag or discriminant encoded as (-1000 - tag)
//! ```
//!
//! Encoding unknown choice tags relative to `UNKNOWN_BRANCH_ERR_BASE` (`-1000`) ensures
//! tag values `0`, `1`, and `2` never collide with fixed `-1` / `-2` buffer error codes.
//!
//! # Supported DFDL 1.0 Subset vs Fail-Closed Boundaries
//!
//! ```text
//! Feature / Property        | JIT Supported                           | Fails Closed (Interpreter)
//! --------------------------+-----------------------------------------+--------------------------------------
//! Binary integers           | 1..=64-bit signed/unsigned, BE/LE       | Packed, BCD, xs:integer, xs:decimal
//! Binary floats             | IEEE-754 32-bit float & 64-bit double   | ibm390Hex representation
//! Binary booleans           | trueRep=1, falseRep=0 (1..=32-bit)      | Custom true/false rep values
//! Strings & raw bytes       | Byte-aligned fixed US-ASCII/UTF-8, hex  | Delimited, UTF-16, char units, pad/trim
//! Framing & alignment       | Static skip + automatic align + fillByte| alignmentKind="manual", dynamic length
//! Sequence & choice groups  | Ordered sequences, 1-byte tag choices   | Unordered, assertions, hidden groups
//! Arrays                    | Fixed-count scalar & unrolled complex   | Variable/expression occursCountKind
//! ```
//!
//! # Optimization Levels
//!
//! - [`JitOptimizationLevel::Standard`]: Emits unaligned 1/2/4/8-byte word transfers,
//!   chunked byte copies, counted array loops, and per-field sub-byte bitfield shifts.
//! - [`JitOptimizationLevel::Aggressive`]: Adds [`OptimizedOp::FusedBitfields`] register
//!   fusion across consecutive MSB-first sub-byte bitfields sharing a 1..=8-byte enclosing
//!   wire window, eliminating intermediate load/store roundtrips.
//!
//! # Execution & Thread-Safety Contract
//!
//! Compiled [`JitDecoder`] and [`JitEncoder`] instances own their Cranelift `JITModule`
//! executable memory pages for the lifetime of the handle, carry no mutable per-call state,
//! and require only 1-byte alignment on caller-provided `&[u8]` / `&mut [u8]` slices.
//!
//! # Compilation Data Flow
//!
//! ```text
//! SemanticSchema
//!   |-- JitRecordLayout::from_schema / from_subtree
//!   |     |-- Framing (leadingSkip -> alignment -> initiator)
//!   |     |-- Static wire bit offsets & host byte slots
//!   |     +-- Validation (MAX_JIT_RECORD_BYTES, Offset32, alignment)
//!   v
//! JitRecordLayout
//!   |-- JitOptimizer::optimize_fields_and_arrays(opt_level)
//!   v
//! OptimizedPlan (Scalar | ChunkedBytes | FusedBitfields | ScalarArrayLoop)
//!   |-- compile_record_with_options  -> JitDecoder (wire -> host)
//!   +-- compile_encoder_with_options -> JitEncoder (host -> wire)
//! ```
//!
//! # Bit-Ordering, Endianness & Sign-Extension Semantics
//!
//! - **Byte-aligned scalars (`1`, `2`, `4`, `8` bytes)**: Loaded or stored using unaligned
//!   integer/float IR instructions, with byte-swapping applied whenever the schema's
//!   `dfdl:byteOrder` differs from the host target endianness.
//! - **Sub-byte bitfields (`1..=64` bits)**: Restricted to `byteOrder="bigEndian"` and
//!   `bitOrder="mostSignificantBitFirst"`. On decode, the enclosing window is loaded, shifted
//!   right to align the LSB, masked to `wire_bit_length`, and—for signed types (`xs:byte`,
//!   `xs:short`, `xs:int`, `xs:long`)—arithmetically sign-extended via `sshr(shl(val, 64 - w), 64 - w)`.
//! - **Fixed-count arrays**: Uniform byte-aligned scalar arrays (`occursCountKind="fixed"` or
//!   `"implicit"` with `minOccurs == maxOccurs > 1`) meeting loop eligibility lower to a
//!   counted Cranelift loop (`OptimizedOp::ScalarArrayLoop`) capped at `MAX_JIT_ARRAY_ELEMENTS`
//!   (65,536). Small or sub-byte arrays unroll into indexed fields (`name[i]`), and fixed
//!   complex arrays unroll up to `MAX_JIT_COMPLEX_ARRAY_ELEMENTS` (64).
//!
//! # Crate Module Breakdown
//!
//! - [`compiler`]: Cranelift `JITModule` configuration, C-ABI function emission for scalar,
//!   bitfield, byte-slice, choice, and array codecs, plus safe [`JitDecoder`] / [`JitEncoder`]
//!   handles and field/array/discriminant accessors.
//! - [`error`]: Unified [`JitResult`] and [`JitError`] covering schema rejections, IR build
//!   failures, and negative C-ABI sentinel translation (`BufferTooShort`, `DestinationTooSmall`,
//!   `UnknownBranch`).
//! - [`hybrid`]: [`HybridRuntime`] per-complex-element eligibility analyzer, raw subtree
//!   codec dispatch, and transparent `ParserEngine` / `UnparserEngine` document fallback.
//! - [`layout`]: Flattens [`SemanticSchema`] graphs into validated [`JitRecordLayout`]
//!   descriptors with 0-based wire bit offsets, host byte alignment, and `fillByte` metadata.
//! - [`optimizer`]: Lowers layouts into [`OptimizedPlan`] sequences with adjacent sub-byte
//!   bitfield fusion (`FusedBitfields`), raw byte chunking (`ChunkedBytes`), and loops.
//!
//! # Fail-Closed Validation & Memory Safety
//!
//! Every [`JitRecordLayout`] passes [`JitRecordLayout::validate`] before Cranelift IR
//! emission—even when constructed manually via [`compile_record_with_options`] or
//! [`compile_encoder_with_options`]:
//!
//! - All wire bit spans (`wire_bit_offset + wire_bit_length`) must fit within
//!   `min_wire_bytes * 8` (for flat records) or the branch's `min_wire_bytes * 8`.
//! - All host destination slots (`dst_offset + dst_size`) must fit within `record_size`,
//!   with integer/float slots restricted to power-of-two widths `{1, 2, 4, 8}` and
//!   choice branch fields placed at `dst_offset >= 4` to protect the discriminant header.
//! - Sub-byte fields are checked for `(wire_bit_offset % 8) + wire_bit_length <= 64`,
//!   preventing out-of-bounds multi-byte window loads near slice tails.
//! - At runtime, generated prologues verify `src_len` and `dst_len` before any pointer
//!   dereference, returning `-1` or `-2` if the caller's slice is too short.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048) (Processing Errors and Schema Definition Errors)
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (Simple Types)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
//! - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, Skip, Fill Byte)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
//! - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (Binary Floats)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
//! - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Text Strings)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Model Group References)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in Datatypes)

#![deny(missing_docs)]

// Cranelift JIT compiler for `LinearBytecodePlan` and `FusedAlignedOp` targeting `InfosetArena`.
pub mod bytecode;
// Cranelift code generation backend and safe runtime decoder/encoder handles.
pub mod compiler;
// Compile-time and runtime error types (`JitError`, `JitResult`).
pub mod error;
// Hybrid JIT + interpreter runtime with per-subtree eligibility analysis.
pub mod hybrid;
// Schema-to-offset layout lowering, alignment calculation, and safety validation.
pub mod layout;
// Intermediate execution planner for bitfield register fusion and loop selection.
pub mod optimizer;

// Re-export linear bytecode JIT codec targeting `InfosetArena`.
pub use bytecode::{JitLinearCodec, JitParseOut};
// Re-export primary compiler entry points (`compile_record*`, `compile_encoder*`),
// executable codec handles (`JitDecoder`, `JitEncoder`), and the sealed `JitScalar` trait.
pub use compiler::{
    compile_encoder, compile_encoder_with_options, compile_record, compile_record_with_options,
    JitDecoder, JitEncoder, JitScalar,
};
// Re-export unified error and result types (`JitError`, `JitResult`) at the crate root.
pub use error::{JitError, JitResult};
// Re-export hybrid execution runtime (`HybridRuntime`) and per-subtree eligibility reports.
pub use hybrid::{HybridRuntime, JitEligibility, SubtreeEligibility};
// Re-export flattened layout metadata descriptors (`JitRecordLayout`, fields, arrays, branches).
pub use layout::{JitArrayMeta, JitBranchLayout, JitFieldMeta, JitRecordLayout};
// Re-export optimization levels (`Standard`, `Aggressive`), plan IR, and `JitOptimizer`.
pub use optimizer::{JitOptimizationLevel, JitOptimizer, OptimizedOp, OptimizedPlan};

use dfdl_sir::semantic::SemanticSchema;

/// High-level stateless entry point for compiling DFDL [`SemanticSchema`] definitions
/// into native Cranelift decoders and encoders.
///
/// `JitCompiler` combines schema layout extraction ([`JitRecordLayout::from_schema`])
/// with Cranelift code generation ([`compile_record_with_options`] and
/// [`compile_encoder_with_options`]) so callers can obtain ready-to-execute
/// [`JitDecoder`] and [`JitEncoder`] instances without manually managing intermediate
/// layout or optimization steps.
///
/// # Typical Workflow
///
/// ```text
/// 1. Compile XSD/DFDL text via `SchemaCompiler::compile_str` -> `SemanticSchema`.
/// 2. Call `JitCompiler::compile(&schema, None)` -> `JitDecoder`.
/// 3. Allocate a host record buffer of `decoder.record_size()` bytes.
/// 4. Call `decoder.decode(wire_bytes, &mut host_buf)` -> `consumed_bytes`.
/// 5. Read decoded scalars with `decoder.get_value::<T>(&host_buf, name)` or slices via
///    `decoder.get_bytes(&host_buf, name)` (or arrays via `get_array_value`).
/// 6. For unparsing, call `JitCompiler::compile_encoder(&schema, None)` -> `JitEncoder`,
///    populate fields/discriminant/arrays, and call `encoder.encode(&host_buf, &mut wire_out)`.
/// ```
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (DFDL Infoset)
/// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing and Alignment)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
pub struct JitCompiler;

impl JitCompiler {
    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitDecoder`] using
    /// [`JitOptimizationLevel::Aggressive`].
    ///
    /// This is a convenience wrapper around [`Self::compile_with_options`] that enables
    /// sub-byte bitfield register fusion and bounds-check hoisting.
    ///
    /// # Arguments
    /// - `schema`: Compiled semantic DFDL schema produced by `dfdl-schema`.
    /// - `root_name`: Optional local name of the root element to compile; `None` selects
    ///   the schema's primary root element, while `Some(name)` resolves a named global or
    ///   local complex element via `SemanticSchema::find_term_by_name`.
    ///
    /// # Returns
    /// A [`JitDecoder`] owning the compiled native machine code and host layout metadata.
    /// Callers must pass a destination slice of at least `decoder.record_size()` bytes to
    /// [`JitDecoder::decode`].
    ///
    /// # Errors
    /// - [`JitError::UnsupportedSchema`] if the target root or any descendant uses dynamic
    ///   lengths, unsupported types, assertions/discriminators, or invalid choice framing.
    /// - [`JitError::CompilationFailed`] if layout validation or Cranelift IR lowering fails.
    ///
    /// # Memory & Safety
    /// The returned [`JitDecoder`] owns its underlying Cranelift `JITModule` executable pages
    /// and bounds-checks every slice passed to `decode` against `min_wire_bytes` and `record_size`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168)
    pub fn compile(schema: &SemanticSchema, root_name: Option<&str>) -> JitResult<JitDecoder> {
        // Delegate to `compile_with_options` with aggressive bitfield fusion enabled.
        Self::compile_with_options(schema, root_name, JitOptimizationLevel::Aggressive)
    }

    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitDecoder`] with an
    /// explicit [`JitOptimizationLevel`].
    ///
    /// Lowers the target element subtree into a validated [`JitRecordLayout`] and invokes
    /// Cranelift code generation targeting the host CPU ISA to produce a zero-allocation decoder.
    ///
    /// # Arguments
    /// - `schema`: Compiled semantic DFDL schema produced by `dfdl-schema`.
    /// - `root_name`: Optional local name of the root element to compile; `None` selects
    ///   the schema's default root element.
    /// - `opt_level`: Controls whether adjacent sub-byte bitfields are fused into single
    ///   register loads (`Aggressive`) or decoded individually (`Standard`).
    ///
    /// # Returns
    /// A [`JitDecoder`] ready to decode `&[u8]` wire slices into host record buffers.
    ///
    /// # Errors
    /// - [`JitError::UnsupportedSchema`] if `root_name` is missing or the schema lies
    ///   outside the static JIT-supported subset.
    /// - [`JitError::CompilationFailed`] if Cranelift module initialization, IR verification,
    ///   or machine-code linking fails.
    ///
    /// # Preconditions
    /// `schema` must have been validated by `SchemaCompiler`; `root_name`, if provided, must
    /// resolve to a complex element whose static wire footprint does not exceed 16 MiB.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    pub fn compile_with_options(
        schema: &SemanticSchema,
        root_name: Option<&str>,
        opt_level: JitOptimizationLevel,
    ) -> JitResult<JitDecoder> {
        // Lower and validate the schema into static wire/host offsets; fails closed on dynamic features.
        let layout = JitRecordLayout::from_schema(schema, root_name)?;
        // Emit native Cranelift decoder machine code for the validated layout.
        compile_record_with_options(layout, opt_level)
    }

    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitEncoder`] using
    /// [`JitOptimizationLevel::Aggressive`].
    ///
    /// This is a convenience wrapper around [`Self::compile_encoder_with_options`] that
    /// enables sub-byte bitfield register packing and gap pre-filling.
    ///
    /// # Arguments
    /// - `schema`: Compiled semantic DFDL schema produced by `dfdl-schema`.
    /// - `root_name`: Optional local name of the root element to compile; `None` selects
    ///   the schema's primary root element, while `Some(name)` resolves a named complex term.
    ///
    /// # Returns
    /// A [`JitEncoder`] owning the compiled native unparse machine code and host layout metadata.
    /// Callers should allocate a wire output slice of at least `encoder.min_wire_bytes()` bytes
    /// (or the active choice branch's wire size for heterogeneous choices).
    ///
    /// # Errors
    /// - [`JitError::UnsupportedSchema`] if the schema contains constructs unsupported by the JIT.
    /// - [`JitError::CompilationFailed`] if layout bounds validation or Cranelift emission fails.
    ///
    /// # Memory & Safety
    /// Any `leadingSkip` or alignment padding bytes in the output wire slice are explicitly
    /// overwritten with the schema's uniform `dfdl:fillByte` so uninitialized caller buffers
    /// never leak stale bytes onto the wire.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Fill Byte and Framing)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    pub fn compile_encoder(
        schema: &SemanticSchema,
        root_name: Option<&str>,
    ) -> JitResult<JitEncoder> {
        // Delegate to `compile_encoder_with_options` with aggressive bitfield packing enabled.
        Self::compile_encoder_with_options(schema, root_name, JitOptimizationLevel::Aggressive)
    }

    /// Compiles a binary [`SemanticSchema`] into an executable native [`JitEncoder`] with an
    /// explicit [`JitOptimizationLevel`].
    ///
    /// Lowers the target element subtree into a validated [`JitRecordLayout`] and emits
    /// Cranelift machine code that serializes host record buffers back to canonical wire bytes,
    /// initializing any `leadingSkip` or alignment gaps with the schema's `fillByte`.
    ///
    /// # Arguments
    /// - `schema`: Compiled semantic DFDL schema produced by `dfdl-schema`.
    /// - `root_name`: Optional local name of the root element to compile; `None` selects
    ///   the schema's default root element.
    /// - `opt_level`: Controls whether adjacent sub-byte bitfields are packed via single
    ///   register stores (`Aggressive`) or written field-by-field (`Standard`).
    ///
    /// # Returns
    /// A [`JitEncoder`] ready to encode host record buffers into `&mut [u8]` wire slices.
    ///
    /// # Errors
    /// - [`JitError::UnsupportedSchema`] if `root_name` cannot be resolved or the schema
    ///   requires interpreter-only DFDL features.
    /// - [`JitError::CompilationFailed`] if Cranelift IR emission or finalization fails.
    ///
    /// # Choice Branch Preconditions
    /// For schemas containing a choice group, callers must select the active branch via
    /// [`JitEncoder::set_discriminant`] (or reuse a host buffer populated by [`JitDecoder::decode`])
    /// before calling [`JitEncoder::encode`].
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
    pub fn compile_encoder_with_options(
        schema: &SemanticSchema,
        root_name: Option<&str>,
        opt_level: JitOptimizationLevel,
    ) -> JitResult<JitEncoder> {
        // Lower and validate the schema into static wire/host offsets before encoder emission.
        let layout = JitRecordLayout::from_schema(schema, root_name)?;
        // Emit native Cranelift encoder machine code for the validated layout.
        compile_encoder_with_options(layout, opt_level)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests;
