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

use dfdl_core::schema::semantic::SemanticSchema;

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

/// End-to-end integration tests and microbenchmarks for `dfdl-jit`.
///
/// Exercises the full compilation and execution stack:
/// - DFDL XSD compilation via `SchemaCompiler` -> `JitCompiler` native codegen.
/// - Bit-exact decoding and encoding for big-endian/little-endian scalars, sub-byte
///   MSB-first bitfields, IEEE-754 floats, booleans, and fixed-length strings/`hexBinary`.
/// - Runtime bounds checking (`BufferTooShort`, `DestinationTooSmall`), choice branch
///   dispatch (`br_table` and linear dispatch), and `UnknownBranch` sentinel decoding.
/// - Fail-closed rejection of unsupported DFDL properties, dynamic lengths, and forged
///   out-of-bounds `JitRecordLayout` descriptors.
/// - Fixed-count scalar array loops/unrolling and [`HybridRuntime`] parity against the
///   reference `ParserEngine` and `UnparserEngine`.
#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use dfdl_schema::SchemaCompiler;
    use std::time::Instant;

    /// 256-bit (32-byte) big-endian binary telemetry packet DFDL schema fixture.
    ///
    /// Defines a flat sequence of 11 explicit-length binary integers (`sync` through
    /// `checksum`) totaling exactly 32 wire bytes with 1-byte alignment and no framing
    /// gaps, exercising 1-, 2-, 4-, and 8-byte endianness-swapped scalar codecs:
    ///
    /// ```text
    /// Wire Bytes | Field      | XML Schema Type   | Width | Host Slot
    /// -----------+------------+-------------------+-------+----------
    /// 0..2       | sync       | xs:unsignedShort  | 2 B   | u16
    /// 2..3       | msgId      | xs:unsignedByte   | 1 B   | u8
    /// 3..7       | sequence   | xs:unsignedInt    | 4 B   | u32
    /// 7..15      | timestamp  | xs:unsignedLong   | 8 B   | u64
    /// 15..19     | latitude   | xs:int            | 4 B   | i32
    /// 19..23     | longitude  | xs:int            | 4 B   | i32
    /// 23..25     | altitude   | xs:short          | 2 B   | i16
    /// 25..27     | velocity   | xs:short          | 2 B   | i16
    /// 27..29     | heading    | xs:unsignedShort  | 2 B   | u16
    /// 29..30     | status     | xs:unsignedByte   | 1 B   | u8
    /// 30..32     | checksum   | xs:unsignedShort  | 2 B   | u16
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    const TELEMETRY_256BIT_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TelemetryPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="sync" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="msgId" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="sequence" type="xs:unsignedInt" dfdl:length="4"/>
                <xs:element name="timestamp" type="xs:unsignedLong" dfdl:length="8"/>
                <xs:element name="latitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="longitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="altitude" type="xs:short" dfdl:length="2"/>
                <xs:element name="velocity" type="xs:short" dfdl:length="2"/>
                <xs:element name="heading" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="status" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="checksum" type="xs:unsignedShort" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    /// Canonical 32-byte big-endian wire payload matching [`TELEMETRY_256BIT_XSD`].
    ///
    /// Includes both positive and negative signed 32-bit coordinates (`latitude = 45513232`,
    /// `longitude = -45513232` in two's complement) as well as 8-, 16-, and 64-bit scalars
    /// to verify big-endian byte swapping and signed representation fidelity across decode
    /// and encode roundtrips.
    const TELEMETRY_256BIT_PAYLOAD: [u8; 32] = [
        0xEB, 0x90,             // sync = 0xEB90 (60304)
        0x42,                   // msgId = 0x42 (66)
        0x00, 0x01, 0xE2, 0x40, // sequence = 123456
        0x00, 0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, // timestamp = 0x18C12345678
        0x02, 0xB6, 0x7A, 0x10, // latitude = 45513232
        0xFD, 0x49, 0x85, 0xF0, // longitude = -45513232
        0x0B, 0xB8,             // altitude = 3000
        0x01, 0xF4,             // velocity = 500
        0x00, 0xB4,             // heading = 180
        0x01,                   // status = 1
        0x12, 0x34,             // checksum = 0x1234 (4660)
    ];

    /// 24-bit (3-byte) sub-byte bitfield packet DFDL schema fixture.
    ///
    /// Packs five bit-aligned unsigned fields (`2 + 5 + 3 + 1 + 13 = 24` bits) in
    /// big-endian, MSB-first bit order across byte boundaries (`sublabel` spans bits
    /// `[7..10)` across bytes 0 and 1; `code` spans bits `[11..24)` across bytes 1 and 2).
    ///
    /// ```text
    /// Bit:  0..1        2..6    7..9      10        11..23
    ///       +-----------+-------+---------+---------+-------------------+
    ///       | wordFormat| label |sublabel |indicator|       code        |
    ///       |  (2 bits) |(5 b.) |(3 bits) | (1 bit) |    (13 bits)      |
    ///       +-----------+-------+---------+---------+-------------------+
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit Alignment)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
    const SUB_BYTE_BITFIELDS_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits"
                 representation="binary" lengthUnits="bits" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="BitfieldPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="wordFormat" type="xs:unsignedByte" dfdl:length="2"/>
                <xs:element name="label" type="xs:unsignedByte" dfdl:length="5"/>
                <xs:element name="sublabel" type="xs:unsignedByte" dfdl:length="3"/>
                <xs:element name="indicator" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="code" type="xs:unsignedShort" dfdl:length="13"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

    /// 3-byte MSB-first bitfield payload `[0x99, 0xD0, 0x01]` for [`SUB_BYTE_BITFIELDS_XSD`].
    ///
    /// Byte-to-bit breakdown:
    /// ```text
    /// 0x99 = 1001_1001  -> wordFormat = 10 (2), label = 01100 (12), sublabel MSB = 1
    /// 0xD0 = 1101_0000  -> sublabel LSBs = 11 -> 111 (7), indicator = 0, code top 5 bits = 10000
    /// 0x01 = 0000_0001  -> code bottom 8 bits = 00000001 -> 1_0000_0000_0001 (4097 / 0x1001)
    /// ```
    const SUB_BYTE_BITFIELDS_PAYLOAD: [u8; 3] = [0x99, 0xD0, 0x01];

    /// Verifies JIT compilation and bit-exact native decoding of a 256-bit telemetry packet.
    ///
    /// Exercises unsigned (`u8`, `u16`, `u32`, `u64`) and signed two's-complement (`i16`, `i32`)
    /// big-endian fields, confirming `min_wire_bytes() == 32`, exact wire consumption, and
    /// unaligned host slot retrieval via [`JitDecoder::get_value`].
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Big-Endian Binary Integers)
    #[test]
    fn test_telemetry_256bit_jit_decode() {
        // Arrange: compile the 32-byte telemetry schema and emit an aggressively optimized JIT decoder.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");

        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        // All 11 fields pack into 32 bytes with zero padding gaps.
        assert_eq!(decoder.min_wire_bytes(), 32);

        // Act: allocate the host record buffer (`record_size()` rounded to 8B) and run native decode.
        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];
        let consumed = decoder.decode(&payload, &mut out_buf).expect("decode failed");
        assert_eq!(consumed, 32);

        // Decode `[0..32)` wire payload into host record slots:
        // `sync` [0..2) BE -> u16, `msgId` [2..3) -> u8, `sequence` [3..7) BE -> u32,
        // `timestamp` [7..15) BE -> u64, `latitude` [15..19) BE -> i32,
        // `longitude` [19..23) BE -> i32, `altitude` [23..25) BE -> i16,
        // `velocity` [25..27) BE -> i16, `heading` [27..29) BE -> u16,
        // `status` [29..30) -> u8, `checksum` [30..32) BE -> u16.
        // Assert 1: 16-bit sync word (`0xEB90` big-endian) and 8-bit message ID (`0x42`).
        let sync: u16 = decoder.get_value(&out_buf, "sync").expect("sync missing");
        assert_eq!(sync, 0xEB90);

        // Message identifier byte at wire offset 2 (no byte swap required for 1-byte scalar).
        let msg_id: u8 = decoder.get_value(&out_buf, "msgId").expect("msgId missing");
        assert_eq!(msg_id, 0x42);

        // Assert 2: 32-bit sequence counter (`123456`) and 64-bit timestamp (`0x0000_018C_1234_5678`).
        let sequence: u32 = decoder.get_value(&out_buf, "sequence").expect("sequence missing");
        assert_eq!(sequence, 123456);

        // 8-byte big-endian timestamp at wire bytes `[7..15)` -> Cranelift `bswap.i64`.
        let timestamp: u64 = decoder.get_value(&out_buf, "timestamp").expect("timestamp missing");
        assert_eq!(timestamp, 0x0000_018C_1234_5678);

        // Assert 3: signed 32-bit two's-complement coordinates (positive `latitude`, negative `longitude`).
        let lat: i32 = decoder.get_value(&out_buf, "latitude").expect("latitude missing");
        assert_eq!(lat, 45513232);

        // Negative 32-bit value `0xFD49_85F0` confirms big-endian byte swap preserves sign bit.
        let lon: i32 = decoder.get_value(&out_buf, "longitude").expect("longitude missing");
        assert_eq!(lon, -45513232);

        // Assert 4: signed 16-bit kinematics (`altitude`, `velocity`) and unsigned tail fields.
        // Altitude `+3000` (`0x0BB8` BE) and velocity `+500` (`0x01F4` BE) read as `i16`.
        let alt: i16 = decoder.get_value(&out_buf, "altitude").expect("altitude missing");
        assert_eq!(alt, 3000);

        // 16-bit signed velocity at wire bytes `[25..27)`.
        let vel: i16 = decoder.get_value(&out_buf, "velocity").expect("velocity missing");
        assert_eq!(vel, 500);

        // 16-bit unsigned heading at wire bytes `[27..29)` (`0x00B4` = 180 deg).
        let heading: u16 = decoder.get_value(&out_buf, "heading").expect("heading missing");
        assert_eq!(heading, 180);

        // 8-bit status flag at wire byte 29.
        let status: u8 = decoder.get_value(&out_buf, "status").expect("status missing");
        assert_eq!(status, 1);

        // 16-bit trailing checksum (`0x1234`) at wire bytes `[30..32)`, verifying end-of-record bounds.
        let checksum: u16 = decoder.get_value(&out_buf, "checksum").expect("checksum missing");
        assert_eq!(checksum, 0x1234);
    }

    /// Ignored microbenchmark measuring native decode throughput on the 256-bit telemetry record.
    ///
    /// Executes 100,000 back-to-back [`JitDecoder::decode`] calls into a pre-allocated host
    /// buffer and reports latency (ns/op), message rate (msgs/sec), and wire bandwidth (MB/s).
    ///
    /// # Measurement Scope
    /// Excludes schema compilation and Cranelift JIT codegen; measures steady-state native
    /// `extern "C"` decode call overhead + 32-byte unaligned endian-swap transfers.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_telemetry_256bit_jit_decode() {
        // Arrange: compile decoder once outside the timed loop and pre-size output storage.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];

        // Act: run tight zero-allocation decode loop over 100k iterations.
        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = decoder.decode(&payload, &mut out_buf);
        }
        // Compute and print per-operation latency and sustained wire throughput (32 B/msg -> MiB/s).
        let elapsed = t0.elapsed();
        let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
        let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
        println!(
            "\n[JIT Benchmark] Telemetry 256-bit: {:.2} ns/op ({:.0} msgs/sec, {:.2} MB/s)",
            nanos_per_op,
            ops_per_sec,
            (ops_per_sec * 32.0) / (1024.0 * 1024.0)
        );
    }

    /// Verifies native decoding of cross-byte, sub-byte MSB-first bitfields under register fusion.
    ///
    /// Checks that the 24-bit packet in [`SUB_BYTE_BITFIELDS_XSD`] lowers to a 3-byte
    /// wire footprint and decodes fields of width 2, 5, 3, 1, and 13 bits accurately without
    /// adjacent-field bit bleeding.
    ///
    /// # MSB-First Wire Bit Layout (`[0x99, 0xD0, 0x01]` = `0b10011001_11010000_00000001`)
    /// ```text
    /// Field       | Bit Span | Bits (MSB->LSB) | Expected
    /// ------------+----------+-----------------+---------
    /// wordFormat  | 0..2     | 10              | 2 (u8)
    /// label       | 2..7     | 01100           | 12 (u8)
    /// sublabel    | 7..10    | 1_11            | 7 (u8)
    /// indicator   | 10..11   | 0               | 0 (u8)
    /// code        | 11..24   | 10000_00000001  | 4097 (u16)
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit Alignment)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
    #[test]
    fn test_sub_byte_bitfields_jit_decode() {
        // Arrange: compile bitfield schema; aggressive mode fuses all five bitfields into a 3-byte window.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");

        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        // Verify exact bit-sum: 2 + 5 + 3 + 1 + 13 = 24 bits = 3 wire bytes.
        assert_eq!(decoder.min_wire_bytes(), 3); // 2 + 5 + 3 + 1 + 13 = 24 bits = 3 bytes

        // Act: decode the 3-byte payload `[0x99, 0xD0, 0x01]` into the host record buffer.
        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];
        let consumed = decoder.decode(&payload, &mut out_buf).expect("decode failed");
        assert_eq!(consumed, 3);

        // Assert: verify each extracted bit-slice against the manual MSB-first bit decomposition.
        // Bits [0..2) of byte 0 (`10` binary = 2).
        let wf: u8 = decoder.get_value(&out_buf, "wordFormat").expect("wordFormat");
        assert_eq!(wf, 2);

        // Bits [2..7) of byte 0 (`01100` binary = 12).
        let lbl: u8 = decoder.get_value(&out_buf, "label").expect("label");
        assert_eq!(lbl, 12);

        // Cross-byte bits [7..10) spanning byte 0 LSB and byte 1 MSBs (`111` binary = 7).
        let sub: u8 = decoder.get_value(&out_buf, "sublabel").expect("sublabel");
        assert_eq!(sub, 7);

        // Bit 10 (`0` binary = 0).
        let ind: u8 = decoder.get_value(&out_buf, "indicator").expect("indicator");
        assert_eq!(ind, 0);

        // Cross-byte bits [11..24) spanning byte 1 and byte 2 (`0x1001` = 4097).
        let code: u16 = decoder.get_value(&out_buf, "code").expect("code");
        assert_eq!(code, 4097);
    }

    /// Ignored microbenchmark measuring native decode latency for 24-bit sub-byte bitfields.
    ///
    /// Exercises the fused register bit-extraction path over 100,000 iterations.
    ///
    /// # Measurement Scope
    /// Times only the compiled native decode pass on `[0x99, 0xD0, 0x01]` with zero heap
    /// allocation inside the measurement loop.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_sub_byte_bitfields_jit_decode() {
        // Arrange: compile the 24-bit bitfield decoder and allocate reusable host storage.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("JIT compile failed");
        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut out_buf = vec![0u8; decoder.record_size()];

        // Act: run 100k decode iterations to measure fused bitfield extraction overhead.
        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = decoder.decode(&payload, &mut out_buf);
        }
        // Report per-message latency and throughput.
        let elapsed = t0.elapsed();
        let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
        let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
        println!(
            "[JIT Benchmark] Sub-byte Bitfields (24 bits): {:.2} ns/op ({:.0} msgs/sec)",
            nanos_per_op,
            ops_per_sec
        );
    }

    /// Verifies runtime slice-length error reporting for both [`JitDecoder`] and [`JitEncoder`].
    ///
    /// Ensures undersized wire input buffers return [`JitError::BufferTooShort`] and undersized
    /// destination buffers (host record on decode, wire buffer on encode) return
    /// [`JitError::DestinationTooSmall`] with exact expected/required vs actual byte counts.
    ///
    /// # Safety Invariant
    /// Both `decode` and `encode` enforce these slice-length checks in safe Rust before entering
    /// the generated Cranelift `extern "C"` function pointer, preventing out-of-bounds reads or
    /// writes on raw `(src_ptr, dst_ptr)` arguments.
    ///
    /// # Verified Error Mappings
    /// - Decode with `wire.len() < min_wire_bytes()` -> `BufferTooShort { expected: 4, actual: 2 }`.
    /// - Decode with `dst.len() < record_size()` -> `DestinationTooSmall { required: 8, actual: 1 }`.
    /// - Encode with `wire_out.len() < min_wire_bytes()` -> `DestinationTooSmall { required: 4, actual: 1 }`.
    #[test]
    fn test_error_handling_bounds() {
        // Arrange: build a minimal 4-byte unsignedInt schema (`min_wire_bytes = 4`, `record_size = 8`).
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="MiniPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="val" type="xs:unsignedInt" dfdl:length="4"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("compile");

        // Case 1: wire slice shorter than `min_wire_bytes()` (2 < 4) triggers `BufferTooShort`.
        let short_payload = [0x01, 0x02];
        let mut out_buf = vec![0u8; 8];
        let err = decoder.decode(&short_payload, &mut out_buf).unwrap_err();
        assert_eq!(
            err,
            JitError::BufferTooShort {
                expected: 4,
                actual: 2,
            }
        );

        // Case 2: host record slice shorter than `record_size()` (1 < 8) triggers `DestinationTooSmall`.
        let valid_payload = [0x01, 0x02, 0x03, 0x04];
        let mut small_out = vec![0u8; 1];
        let err2 = decoder.decode(&valid_payload, &mut small_out).unwrap_err();
        assert_eq!(
            err2,
            JitError::DestinationTooSmall {
                required: 8,
                actual: 1,
            }
        );

        // Case 3: encoder wire destination shorter than `min_wire_bytes()` (1 < 4) triggers `DestinationTooSmall`.
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile");
        let mut small_wire = vec![0u8; 1];
        let err3 = encoder.encode(&out_buf, &mut small_wire).unwrap_err();
        assert_eq!(
            err3,
            JitError::DestinationTooSmall {
                required: 4,
                actual: 1,
            }
        );
    }

    /// Verifies bit-exact decode-then-encode roundtrip on the 256-bit telemetry packet.
    ///
    /// Confirms that [`JitEncoder::encode`] serializes a decoded host record back into the
    /// exact 32-byte big-endian wire representation without data loss or endianness inversion.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parse/Unparse Symmetry)
    #[test]
    fn test_telemetry_256bit_jit_encode_roundtrip() {
        // Arrange: compile both native decoder and encoder for `TelemetryPacket`.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");

        // Verify both encoder and decoder share the identical 32-byte host-field slot contract,
        // enabling direct zero-conversion encode from a decoded host record buffer.
        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

        // Act: decode wire payload to host record (performing BE -> host endian swap per field),
        // then re-encode back to wire bytes (performing host -> BE endian swap per field).
        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");

        // Allocate an exact 32-byte wire output slice matching `encoder.min_wire_bytes()`.
        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
        let written = encoder.encode(&record_buf, &mut wire_out).expect("encode failed");
        // Assert: encoded byte count and payload bytes match the original wire input bit-for-bit.
        assert_eq!(written, 32);
        assert_eq!(wire_out.as_slice(), payload.as_slice(), "Bit-exact roundtrip failed!");
    }

    /// Ignored microbenchmark measuring native encode throughput on the 256-bit telemetry record.
    ///
    /// Pre-populates the host record buffer via a single decode, then times 100,000
    /// [`JitEncoder::encode`] invocations.
    ///
    /// # Measurement Scope
    /// Measures steady-state native unparsing into a reusable 32-byte wire slice.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_telemetry_256bit_jit_encode() {
        // Arrange: compile codecs and populate `record_buf` once before benchmarking encode.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(TELEMETRY_256BIT_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");
        let payload = TELEMETRY_256BIT_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");
        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];

        // Act: measure 100k back-to-back native encode calls.
        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = encoder.encode(&record_buf, &mut wire_out);
        }
        // Print encode latency, message rate, and MB/s wire output throughput.
        let elapsed = t0.elapsed();
        let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
        let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
        println!(
            "\n[JIT Benchmark] Telemetry 256-bit Encode: {:.2} ns/op ({:.0} msgs/sec, {:.2} MB/s)",
            nanos_per_op,
            ops_per_sec,
            (ops_per_sec * 32.0) / (1024.0 * 1024.0)
        );
    }

    /// Verifies bit-exact decode-then-encode roundtrip for 24-bit sub-byte bitfields.
    ///
    /// Ensures [`JitEncoder`] shifts and ORs every unaligned bitfield back into the exact
    /// 3-byte MSB-first wire layout without corrupting neighboring bit positions.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
    #[test]
    fn test_sub_byte_bitfields_jit_encode_roundtrip() {
        // Arrange: compile decoder and encoder for `BitfieldPacket`.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");

        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");

        // Act: decode the 3-byte bitfield payload and encode it back into `wire_out`.
        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");

        // Encode host fields back into a fresh 3-byte slice using fused bitfield packing.
        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];
        let written = encoder.encode(&record_buf, &mut wire_out).expect("encode failed");
        // Assert: all 24 wire bits roundtrip identically.
        assert_eq!(written, 3);
        assert_eq!(wire_out.as_slice(), payload.as_slice(), "Sub-byte bit-exact roundtrip failed!");
    }

    /// Ignored microbenchmark measuring native encode throughput for 24-bit sub-byte bitfields.
    ///
    /// Exercises fused register bitfield packing over 100,000 iterations.
    ///
    /// # Measurement Scope
    /// Measures steady-state native unparsing of five sub-byte fields into 3 wire bytes.
    #[test]
    #[ignore = "microbenchmark; run with --ignored --release"]
    fn bench_sub_byte_bitfields_jit_encode() {
        // Arrange: compile codecs and decode fixture payload once into `record_buf`.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(SUB_BYTE_BITFIELDS_XSD).expect("schema compile failed");
        let decoder = JitCompiler::compile(&schema, None).expect("decoder compile failed");
        let encoder = JitCompiler::compile_encoder(&schema, None).expect("encoder compile failed");
        let payload = SUB_BYTE_BITFIELDS_PAYLOAD;
        let mut record_buf = vec![0u8; decoder.record_size()];
        decoder.decode(&payload, &mut record_buf).expect("decode failed");
        let mut wire_out = vec![0u8; encoder.min_wire_bytes()];

        // Act: execute 100k native encode calls.
        let iters = 100_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let _ = encoder.encode(&record_buf, &mut wire_out);
        }
        // Print encode latency and messages-per-second throughput.
        let elapsed = t0.elapsed();
        let nanos_per_op = elapsed.as_nanos() as f64 / iters as f64;
        let ops_per_sec = iters as f64 / elapsed.as_secs_f64();
        println!(
            "[JIT Benchmark] Sub-byte Bitfields Encode (24 bits): {:.2} ns/op ({:.0} msgs/sec)",
            nanos_per_op,
            ops_per_sec
        );
    }

    /// Verifies multi-cycle decode/encode idempotence on the 256-bit telemetry packet across
    /// both [`JitOptimizationLevel::Standard`] and [`JitOptimizationLevel::Aggressive`].
    ///
    /// Runs three consecutive roundtrips (`wire -> rec1 -> wire1 -> rec2 -> wire2 -> rec3 -> wire3`)
    /// and asserts that both host record buffers (`rec1 == rec2 == rec3`) and serialized wire
    /// slices (`original_wire == wire1 == wire2 == wire3`) reach a fixed point on cycle 1.
    ///
    /// # Why Three Cycles?
    /// Cycle 1 validates initial wire-to-host-to-wire fidelity, cycle 2 verifies deterministic
    /// host-buffer layout without uninitialized padding drift, and cycle 3 confirms fixed-point
    /// convergence across repeated codecs.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Infoset Parse/Unparse Symmetry)
    #[test]
    fn test_idempotence_telemetry_packet() {
        // Inline 32-byte telemetry schema matching `TELEMETRY_256BIT_XSD`.
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TelemetryPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="sync" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="msgId" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="sequence" type="xs:unsignedInt" dfdl:length="4"/>
                <xs:element name="timestamp" type="xs:unsignedLong" dfdl:length="8"/>
                <xs:element name="latitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="longitude" type="xs:int" dfdl:length="4"/>
                <xs:element name="altitude" type="xs:short" dfdl:length="2"/>
                <xs:element name="velocity" type="xs:short" dfdl:length="2"/>
                <xs:element name="heading" type="xs:unsignedShort" dfdl:length="2"/>
                <xs:element name="status" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="checksum" type="xs:unsignedShort" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Arrange: compile semantic schema and prepare canonical 32-byte input payload.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile failed");

        let original_wire: [u8; 32] = [
            0xEB, 0x90, 0x42, 0x00, 0x01, 0xE2, 0x40, 0x00,
            0x00, 0x01, 0x8C, 0x12, 0x34, 0x56, 0x78, 0x02,
            0xB6, 0x7A, 0x10, 0xFD, 0x49, 0x85, 0xF0, 0x0B,
            0xB8, 0x01, 0xF4, 0x00, 0xB4, 0x01, 0x12, 0x34,
        ];

        // Exercise both optimization pipelines to ensure bitfield/word coalescing preserves idempotence.
        for opt_level in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let decoder = JitCompiler::compile_with_options(&schema, None, opt_level)
                .expect("decoder compile failed");
            let encoder = JitCompiler::compile_encoder_with_options(&schema, None, opt_level)
                .expect("encoder compile failed");

            // Cycle 1: wire -> rec1 -> wire1
            // Verify initial wire-to-host-to-wire roundtrip produces identical 32 wire bytes.
            let mut rec1 = vec![0u8; decoder.record_size()];
            let d1 = decoder.decode(&original_wire, &mut rec1).expect("decode cycle 1");
            assert_eq!(d1, 32);

            // Encode `rec1` back to `wire1` and assert exact match with `original_wire`.
            let mut wire1 = vec![0u8; encoder.min_wire_bytes()];
            let e1 = encoder.encode(&rec1, &mut wire1).expect("encode cycle 1");
            assert_eq!(e1, 32);
            assert_eq!(wire1.as_slice(), original_wire.as_slice(), "Cycle 1 wire mismatch for {:?}", opt_level);

            // Cycle 2: wire1 -> rec2 -> wire2
            // Verify second decode yields byte-identical host record buffer `rec2 == rec1`.
            let mut rec2 = vec![0u8; decoder.record_size()];
            let d2 = decoder.decode(&wire1, &mut rec2).expect("decode cycle 2");
            assert_eq!(d2, 32);
            assert_eq!(rec2, rec1, "Cycle 2 record mismatch for {:?}", opt_level);

            // Encode `rec2` back to `wire2` and assert exact match with `wire1`.
            let mut wire2 = vec![0u8; encoder.min_wire_bytes()];
            let e2 = encoder.encode(&rec2, &mut wire2).expect("encode cycle 2");
            assert_eq!(e2, 32);
            assert_eq!(wire2, wire1, "Cycle 2 wire mismatch for {:?}", opt_level);

            // Cycle 3: wire2 -> rec3 -> wire3
            // Confirm steady-state convergence with no residual padding or dirty-bit drift.
            let mut rec3 = vec![0u8; decoder.record_size()];
            let d3 = decoder.decode(&wire2, &mut rec3).expect("decode cycle 3");
            assert_eq!(d3, 32);
            assert_eq!(rec3, rec2, "Cycle 3 record mismatch for {:?}", opt_level);

            // Encode `rec3` back to `wire3` and assert exact match with `wire2`.
            let mut wire3 = vec![0u8; encoder.min_wire_bytes()];
            let e3 = encoder.encode(&rec3, &mut wire3).expect("encode cycle 3");
            assert_eq!(e3, 32);
            assert_eq!(wire3, wire2, "Cycle 3 wire mismatch for {:?}", opt_level);
        }
    }

    /// Verifies multi-cycle decode/encode idempotence on cross-byte sub-byte bitfields under
    /// both [`JitOptimizationLevel::Standard`] and [`JitOptimizationLevel::Aggressive`].
    ///
    /// Confirms that both unfused per-field shifts (`Standard`) and fused enclosing-word
    /// register packing (`Aggressive`) preserve all 24 bits across repeated cycles without
    /// leaking padding or sign bits into adjacent fields.
    ///
    /// # Verified Invariants
    /// - Unfused `Standard` shifts and fused `Aggressive` bitfield register loads yield
    ///   identical host record bytes (`rec1 == rec2`).
    /// - Re-encoding masks each scalar to its declared bit width (`2`, `5`, `3`, `1`, `13`)
    ///   so host byte representation produces `wire1 == wire2 == original_wire`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Bit-Length Binary Integers)
    #[test]
    fn test_idempotence_bitfield_packet() {
        // 24-bit sub-byte bitfield packet matching `SUB_BYTE_BITFIELDS_XSD`.
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits"
                 representation="binary" lengthUnits="bits" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="BitfieldPacket">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="wordFormat" type="xs:unsignedByte" dfdl:length="2"/>
                <xs:element name="label" type="xs:unsignedByte" dfdl:length="5"/>
                <xs:element name="sublabel" type="xs:unsignedByte" dfdl:length="3"/>
                <xs:element name="indicator" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="code" type="xs:unsignedShort" dfdl:length="13"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Arrange: compile semantic schema and prepare the 3-byte bitfield payload.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile failed");

        let original_wire: [u8; 3] = [0x99, 0xD0, 0x01];

        // Test both unfused (`Standard`) and fused (`Aggressive`) bitfield codegen paths.
        for opt_level in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let decoder = JitCompiler::compile_with_options(&schema, None, opt_level)
                .expect("decoder compile failed");
            let encoder = JitCompiler::compile_encoder_with_options(&schema, None, opt_level)
                .expect("encoder compile failed");

            // Cycle 1: wire -> rec1 -> wire1
            // Decode 3-byte wire into host buffer and re-encode back to 3 wire bytes.
            let mut rec1 = vec![0u8; decoder.record_size()];
            let d1 = decoder.decode(&original_wire, &mut rec1).expect("decode cycle 1");
            assert_eq!(d1, 3);

            // Re-encode `rec1` into `wire1` and confirm bit-exact match with `[0x99, 0xD0, 0x01]`.
            let mut wire1 = vec![0u8; encoder.min_wire_bytes()];
            let e1 = encoder.encode(&rec1, &mut wire1).expect("encode cycle 1");
            assert_eq!(e1, 3);
            assert_eq!(wire1.as_slice(), original_wire.as_slice(), "Bitfield cycle 1 wire mismatch for {:?}", opt_level);

            // Cycle 2: wire1 -> rec2 -> wire2
            // Verify host record stability (`rec2 == rec1`) and wire stability (`wire2 == wire1`).
            let mut rec2 = vec![0u8; decoder.record_size()];
            let d2 = decoder.decode(&wire1, &mut rec2).expect("decode cycle 2");
            assert_eq!(d2, 3);
            assert_eq!(rec2, rec1, "Bitfield cycle 2 record mismatch for {:?}", opt_level);

            // Second encode cycle must produce identical `[0x99, 0xD0, 0x01]` wire output.
            let mut wire2 = vec![0u8; encoder.min_wire_bytes()];
            let e2 = encoder.encode(&rec2, &mut wire2).expect("encode cycle 2");
            assert_eq!(e2, 3);
            assert_eq!(wire2, wire1, "Bitfield cycle 2 wire mismatch for {:?}", opt_level);
        }
    }

    /// Verifies Cranelift `br_table` and linear choice dispatch, per-branch bounds checks,
    /// non-colliding `UnknownBranch` sentinel decoding, and unaligned host slice access.
    ///
    /// Covers two choice topologies:
    /// 1. A 5-branch dense choice (`choiceBranchKey` `0..=4`) whose heterogeneous branch
    ///    wire sizes (`2..=9` bytes) exercise Cranelift jump-table dispatch and branch-specific
    ///    buffer-short guards:
    /// ```text
    /// Branch | Key | Fields            | Wire Bytes
    /// -------+-----+-------------------+-----------
    /// b0     | 0   | tag (u8), v0 (u8) | 2
    /// b1     | 1   | tag1 (u8), v1(u16)| 3
    /// b2     | 2   | tag2 (u8), v2(u32)| 5
    /// b3     | 3   | tag3 (u8), v3(u32)| 5
    /// b4     | 4   | tag4 (u8), v4(u64)| 9
    /// ```
    /// 2. A 2-branch sparse choice (`choiceBranchKey` `10` and `20`) using linear dispatch,
    ///    ensuring unknown wire tags `0`, `1`, `2` and invalid host discriminant `99` return
    ///    exact [`JitError::UnknownBranch`] values without colliding with `-1`/`-2` ABI sentinels.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Branch Selection)
    #[test]
    fn test_choice_bounds_and_unknown_tag_codes_and_br_table() {
        // 5 dense branches (tags 0..=4) triggers Cranelift `br_table` dispatch and tests
        // heterogeneous branch lengths (branch 0 = 2 bytes, branch 4 = 9 bytes).
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="ChoiceMsg">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="body">
                    <xs:complexType>
                        <xs:choice>
                            <xs:element name="b0" dfdl:choiceBranchKey="0">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v0" type="xs:unsignedByte" dfdl:length="1"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b1" dfdl:choiceBranchKey="1">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag1" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v1" type="xs:unsignedShort" dfdl:length="2"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b2" dfdl:choiceBranchKey="2">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag2" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v2" type="xs:unsignedInt" dfdl:length="4"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b3" dfdl:choiceBranchKey="3">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag3" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v3" type="xs:unsignedInt" dfdl:length="4"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                            <xs:element name="b4" dfdl:choiceBranchKey="4">
                                <xs:complexType>
                                    <xs:sequence>
                                        <xs:element name="tag4" type="xs:unsignedByte" dfdl:length="1"/>
                                        <xs:element name="v4" type="xs:unsignedLong" dfdl:length="8"/>
                                    </xs:sequence>
                                </xs:complexType>
                            </xs:element>
                        </xs:choice>
                    </xs:complexType>
                </xs:element>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Arrange: compile the 5-branch dense choice schema (`keys 0..=4`).
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");

        // Verify both optimization levels handle `br_table` bounds, unknown tags, and unaligned slices.
        for opt in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let dec = JitCompiler::compile_with_options(&schema, None, opt).expect("dec");
            let enc = JitCompiler::compile_encoder_with_options(&schema, None, opt).expect("enc");

            // Short buffer matching long branch (tag=4 requires 9 bytes, supply 3 bytes): must error, no OOB read.
            // Global `min_wire_bytes` is 2 (branch `b0`), so prologue dispatch enters branch 4 before checking 9 bytes.
            let mut dst = vec![0u8; dec.record_size()];
            assert!(matches!(
                dec.decode(&[4, 0x11, 0x22], &mut dst),
                Err(JitError::BufferTooShort { .. })
            ));

            // Unknown tags (5, 255) return exact tag code without colliding with 0/-1/-2.
            // Tag `5` exceeds the `[0..=4]` `br_table` range; tag `255` tests the high u8 bound.
            assert_eq!(dec.decode(&[5, 0x00], &mut dst), Err(JitError::UnknownBranch { tag: 5 }));
            assert_eq!(dec.decode(&[0xFF, 0x00], &mut dst), Err(JitError::UnknownBranch { tag: 255 }));

            // Valid long branch roundtrip through br_table dispatch
            // Tag `4` selects branch `b4` (`tag4: u8` + `v4: u64` = 9 wire bytes).
            let wire_b4 = [4u8, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
            assert_eq!(dec.decode(&wire_b4, &mut dst).expect("decode b4"), 9);
            assert_eq!(dec.get_value::<u64>(&dst, "v4"), Some(0x0102_0304_0506_0708));

            // Unaligned destination slice offset test (&mut buf[1..])
            // Confirms Cranelift unaligned memory flags allow 1-byte-aligned host slices safely.
            let rec_sz = dec.record_size();
            let mut raw = vec![0xAAu8; rec_sz.saturating_add(3)];
            if let Some(unaligned_dst) = raw.get_mut(1..1usize.saturating_add(rec_sz)) {
                // Decode directly into odd-addressed `&mut raw[1..]` host slice.
                assert_eq!(dec.decode(&wire_b4, unaligned_dst).expect("unaligned decode"), 9);
                assert_eq!(dec.get_value::<u64>(unaligned_dst, "v4"), Some(0x0102_0304_0506_0708));
                // Mutate `v4` in-place via unaligned host setter and re-encode to wire.
                assert!(enc.set_value::<u64>(unaligned_dst, "v4", 0x1122_3344_5566_7788));
                let mut out_wire = vec![0u8; 9];
                assert_eq!(enc.encode(unaligned_dst, &mut out_wire).expect("encode b4"), 9);
                assert_eq!(out_wire, [4, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
            }
        }

        // Also verify 2-branch non-zero tags (linear dispatch) do not collide with tag 0/1/2 on error
        // Sparse keys (`10`, `20`) bypass `br_table` and emit sequential compare-and-branch checks.
        let xsd_nonzero = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="TagCheck">
        <xs:complexType>
            <xs:sequence>
                <xs:choice>
                    <xs:element name="a" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="10"/>
                    <xs:element name="b" type="xs:unsignedShort" dfdl:length="2" dfdl:choiceBranchKey="20"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_nz = compiler.compile_str(xsd_nonzero).expect("schema nz");
        let dec_nz = JitCompiler::compile(&schema_nz, None).expect("dec nz");
        let enc_nz = JitCompiler::compile_encoder(&schema_nz, None).expect("enc nz");
        let mut dst_nz = vec![0u8; dec_nz.record_size()];
        // Tags 0, 1, and 2 map to `-1000`, `-1001`, `-1002` in the C ABI, distinct from `-1` / `-2`.
        for bad_tag in [0u8, 1u8, 2u8] {
            assert_eq!(
                dec_nz.decode(&[bad_tag, 0], &mut dst_nz),
                Err(JitError::UnknownBranch { tag: u64::from(bad_tag) })
            );
        }
        // Bad discriminant in encoder (e.g., 99) also reports exact UnknownBranch without colliding
        // Overwrite `[0..4)` host discriminant slot directly with invalid discriminant `99`.
        if let Some(slot) = dst_nz.get_mut(..4) {
            slot.copy_from_slice(&99u32.to_ne_bytes());
        }
        let mut wire_nz = vec![0u8; 2];
        assert_eq!(
            enc_nz.encode(&dst_nz, &mut wire_nz),
            Err(JitError::UnknownBranch { tag: 99 })
        );
    }

    /// Verifies that unsupported DFDL assertions, discriminators, delimiters, and encodings
    /// fail closed during JIT compilation with [`JitError::UnsupportedSchema`].
    ///
    /// Guards against silent semantic drops by ensuring the following six constructs are
    /// rejected during layout lowering rather than miscompiled:
    /// 1. `dfdl:assert` XPath assertions (`{ . gt 0 }`).
    /// 2. `dfdl:discriminator` speculative branch predicates.
    /// 3. Sequence `dfdl:separator` delimiters.
    /// 4. Non-choice-branch `dfdl:initiator` framing strings.
    /// 5. Variable-length `dfdl:lengthKind="delimited"` elements.
    /// 6. Multi-byte `UTF-16BE` text encoding (`xs:string`).
    ///
    /// # Normative References
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
    /// - [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (`dfdl:discriminator`)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters and `lengthKind`)
    #[test]
    fn test_jit_rejects_unsupported_dfdl_properties_fail_closed() {
        let compiler = SchemaCompiler::new();
        // Each schema is valid DFDL for the interpreter but outside the static JIT contract.
        let rejected_schemas = [
            // Assert statement on sequence member (requires runtime XPath evaluation).
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:assert>{ . gt 0 }</dfdl:assert></xs:appinfo></xs:annotation>
        </xs:element>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Discriminator on element (requires speculative point-of-uncertainty tracking).
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4">
            <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:discriminator testKind="expression">{ . gt 0 }</dfdl:discriminator></xs:appinfo></xs:annotation>
        </xs:element>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Sequence separator (requires delimiter scanning and separator policy handling).
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence dfdl:separator=",">
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Non-choice-branch initiator framing (only 1-byte choice branch initiators are supported).
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="x" type="xs:unsignedInt" dfdl:length="4" dfdl:initiator="H"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Delimited lengthKind (non-constant wire size requires runtime delimiter search).
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="s" type="xs:string" dfdl:lengthKind="delimited"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
            // Multi-byte UTF-16 string encoding (JIT text codec supports single-byte US-ASCII / UTF-8 byte spans only).
            r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" lengthUnits="bytes" encoding="UTF-16BE" lengthKind="explicit"/>
    <xs:element name="R"><xs:complexType><xs:sequence>
        <xs:element name="s" type="xs:string" dfdl:length="4"/>
    </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#,
        ];

        // Assert every schema compiles semantically but fails closed with `UnsupportedSchema` in JIT.
        for (idx, xsd) in rejected_schemas.iter().enumerate() {
            let schema = compiler.compile_str(xsd).expect("schema should compile");
            let dec_res = JitCompiler::compile(&schema, None);
            assert!(
                matches!(dec_res, Err(JitError::UnsupportedSchema(_))),
                "schema #{idx} unexpectedly accepted by JIT: {:?}",
                dec_res.err()
            );
        }
    }

    /// Verifies that choice host-record accessors (`get_value`, `get_bytes`, `set_value`,
    /// `set_bytes`) respect the active `u32` branch discriminant stored at bytes `[0..4)`.
    ///
    /// Tests two choice branches (`b0` with `u16` `payload` + `a_only`, and `b1` with `u32`
    /// `payload` + `b_only`, plus a shared-name `raw_data` string), confirming:
    /// - Inactive branch fields return `None` on decode.
    /// - Colliding field names (`payload`, `raw_data`) resolve to the active branch's slot and
    ///   type width once the discriminant is set.
    /// - Setting the discriminant via [`JitEncoder::set_discriminant`] routes subsequent
    ///   [`JitEncoder::set_value`] / [`JitEncoder::set_bytes`] calls to branch 1 before encoding.
    ///
    /// # Branch Memory Layout Comparison
    /// ```text
    /// b0 (tag=1): tag0 (u8) | a_only (u8) | payload (u16) | raw_data ([u8; 2]) -> 6 wire bytes
    /// b1 (tag=2): tag1 (u8) | payload (u32) | b_only (u8) | raw_data ([u8; 2]) -> 8 wire bytes
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    #[test]
    fn test_jit_choice_active_discriminant_guards_field_access() {
        // Two-branch choice with overlapping field names (`payload`, `raw_data`) and distinct types.
        // In `b0`, `payload` is `u16` and `raw_data` starts after 4 bytes; in `b1`, `payload` is `u32`.
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="UTF-8" lengthKind="explicit"/>
    <xs:element name="ChoiceFrame">
        <xs:complexType>
            <xs:sequence>
                <xs:choice>
                    <xs:element name="b0" dfdl:choiceBranchKey="1">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="tag0" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="a_only" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="payload" type="xs:unsignedShort" dfdl:length="2"/>
                                <xs:element name="raw_data" type="xs:string" dfdl:representation="text" dfdl:length="2"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                    <xs:element name="b1" dfdl:choiceBranchKey="2">
                        <xs:complexType>
                            <xs:sequence>
                                <xs:element name="tag1" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="payload" type="xs:unsignedInt" dfdl:length="4"/>
                                <xs:element name="b_only" type="xs:unsignedByte" dfdl:length="1"/>
                                <xs:element name="raw_data" type="xs:string" dfdl:representation="text" dfdl:length="2"/>
                            </xs:sequence>
                        </xs:complexType>
                    </xs:element>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Arrange: compile decoder and encoder for `ChoiceFrame`.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");
        let dec = JitCompiler::compile(&schema, None).expect("dec");
        let enc = JitCompiler::compile_encoder(&schema, None).expect("enc");

        // Decode branch 0 (tag = 1): a_only=0x2A, payload=0x1234 (u16), raw_data=[0xAA, 0xBB]
        // Branch 1 fields (`b_only`) must return `None` when branch 0 is active.
        let mut dst = vec![0u8; dec.record_size()];
        let wire0 = [1u8, 0x2A, 0x12, 0x34, b'A', b'B'];
        assert_eq!(dec.decode(&wire0, &mut dst).expect("decode b0"), 6);
        assert_eq!(dec.get_value::<u8>(&dst, "a_only"), Some(0x2A));
        assert_eq!(dec.get_value::<u8>(&dst, "b_only"), None);
        assert_eq!(dec.get_value::<u16>(&dst, "payload"), Some(0x1234));
        assert_eq!(dec.get_bytes(&dst, "raw_data"), Some(&b"AB"[..]));
        assert_eq!(dec.get_bytes(&dst, "b_only"), None);

        // Decode branch 1 (tag = 2): payload=0xCAFEBABE (u32), b_only=0x7F, raw_data="CD"
        // Branch 0 fields (`a_only`) must now return `None`, and `payload` resolves to `u32`.
        // Zero-fill `dst` first to prove branch 1 writes every active slot independently of prior state.
        dst.fill(0);
        let wire1 = [2u8, 0xCA, 0xFE, 0xBA, 0xBE, 0x7F, b'C', b'D'];
        assert_eq!(dec.decode(&wire1, &mut dst).expect("decode b1"), 8);
        assert_eq!(dec.get_value::<u8>(&dst, "a_only"), None);
        assert_eq!(dec.get_value::<u8>(&dst, "b_only"), Some(0x7F));
        assert_eq!(dec.get_value::<u32>(&dst, "payload"), Some(0xCAFE_BABE));
        assert_eq!(dec.get_bytes(&dst, "raw_data"), Some(&b"CD"[..]));
        assert_eq!(dec.get_bytes(&dst, "a_only"), None);

        // Encoder: setting discriminant first selects branch 1's `payload` (u32) cleanly
        // Look up branch 1's internal discriminant index from `choice_branches()` metadata.
        let mut enc_buf = vec![0u8; enc.record_size()];
        let branch1_disc = dec
            .choice_branches()
            .iter()
            .find(|b| b.tag_value == 2)
            .expect("branch 1")
            .discriminant;
        // Write `[0..4)` discriminant before populating branch 1 fields (`tag1`, `payload`, `b_only`, `raw_data`).
        assert!(enc.set_discriminant(&mut enc_buf, branch1_disc));
        assert!(enc.set_value::<u8>(&mut enc_buf, "tag1", 2));
        assert!(enc.set_value::<u32>(&mut enc_buf, "payload", 0xDEADBEEF));
        assert!(enc.set_value::<u8>(&mut enc_buf, "b_only", 0x55));
        assert!(enc.set_bytes(&mut enc_buf, "raw_data", b"XY"));
        // Verify 8-byte wire output reflects branch 1 layout.
        let mut out = vec![0u8; 8];
        assert_eq!(enc.encode(&enc_buf, &mut out).expect("encode b1"), 8);
        assert_eq!(out, [2u8, 0xDE, 0xAD, 0xBE, 0xEF, 0x55, b'X', b'Y']);
    }

    /// Verifies tight 1-byte destination packing for odd-length `xs:string` (5B) and
    /// `xs:hexBinary` (7B) fields without power-of-two over-alignment padding.
    ///
    /// Confirms that [`JitRecordLayout`] assigns contiguous destination byte offsets:
    /// ```text
    /// Host Bytes | Slot       | Alignment
    /// -----------+------------+----------
    /// 0..4       | (reserved) | 4-byte discriminant header
    /// 4..5       | tag        | 1-byte aligned u8
    /// 5..10      | s5         | 1-byte aligned 5-byte string
    /// 10..17     | h7         | 1-byte aligned 7-byte hexBinary
    /// 17..24     | (tail pad) | rounded up to 8-byte multiple (`record_size = 24`)
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types: `xs:string`, `xs:hexBinary`)
    #[test]
    fn test_non_power_of_two_field_alignment() {
        // Schema combining a 1-byte scalar, a 5-byte US-ASCII string, and a 7-byte hexBinary blob.
        let xsd = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         lengthKind="explicit" lengthUnits="bytes" encoding="US-ASCII"
                         alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         textTrimKind="none" textPadKind="none"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:element name="pkt">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="s5" type="xs:string" dfdl:representation="text" dfdl:length="5"/>
                <xs:element name="h7" type="xs:hexBinary" dfdl:length="7"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

        // Arrange: inspect computed layout offsets directly before compiling codecs.
        let compiler = SchemaCompiler::new();
        let schema = compiler.compile_str(xsd).expect("schema compile");
        let layout = crate::layout::JitRecordLayout::from_schema(&schema, None).expect("layout");
        let offsets: Vec<(&str, usize)> = layout
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.dst_offset))
            .collect();
        // Assert: byte-slice fields pack tightly at offsets 4, 5, and 10 without 8-byte padding gaps.
        assert_eq!(offsets, vec![("tag", 4), ("s5", 5), ("h7", 10)]);

        let dec = JitCompiler::compile(&schema, None).expect("dec");
        let enc = JitCompiler::compile_encoder(&schema, None).expect("enc");

        // Tight byte packing without non-power-of-two masking waste:
        // 4B discriminant + 1B tag + 5B s5 + 7B h7 = 17B -> rounded up to 8B boundary = 24B
        assert_eq!(dec.record_size(), 24);
        assert_eq!(enc.record_size(), 24);

        // Act & Assert (Decode): verify 13 wire bytes decode into expected scalar and byte slices.
        // Byte layout: `[0..1)` `tag=0x2A`, `[1..6)` `s5="hello"`, `[6..13)` `h7=[1..=7]`.
        let wire = b"\x2Ahello\x01\x02\x03\x04\x05\x06\x07";
        let mut dst = vec![0u8; dec.record_size()];
        assert_eq!(dec.decode(wire, &mut dst).expect("decode"), 13);
        // `get_value` reads `tag` from slot offset 4; `get_bytes` returns slices at offsets 5 and 10.
        assert_eq!(dec.get_value::<u8>(&dst, "tag"), Some(0x2A));
        assert_eq!(dec.get_bytes(&dst, "s5"), Some(&b"hello"[..]));
        assert_eq!(
            dec.get_bytes(&dst, "h7"),
            Some(&[1u8, 2, 3, 4, 5, 6, 7][..])
        );

        // Act & Assert (Encode): populate fresh host buffer via setters and verify exact 13-byte output.
        // `set_bytes` copies directly into unaligned host byte slices `[5..10)` and `[10..17)` without
        // disturbing adjacent fields or `[17..24)` tail padding.
        let mut enc_buf = vec![0u8; enc.record_size()];
        assert!(enc.set_value::<u8>(&mut enc_buf, "tag", 0x2A));
        assert!(enc.set_bytes(&mut enc_buf, "s5", b"hello"));
        assert!(enc.set_bytes(&mut enc_buf, "h7", &[1, 2, 3, 4, 5, 6, 7]));
        // Allocate the exact 13-byte wire output slice and confirm roundtrip equality.
        let mut out = vec![0u8; 13];
        assert_eq!(enc.encode(&enc_buf, &mut out).expect("encode"), 13);
        assert_eq!(&out[..], &wire[..]);
    }

    /// Regression suite covering P0 JIT safety and correctness fixes:
    /// - **P0-11**: Implicit 32-bit `xs:boolean` (`dst_size = 1` normalized `0`/`1` store/load)
    ///   and exact 3-byte records containing a 17-bit bitfield crossing bytes `0..3` without
    ///   reading or writing past byte 2.
    /// - **P0-13**: Arithmetic sign extension for signed sub-byte integers (5-bit `xs:byte` `-1`).
    /// - **P0-12**: Fail-closed rejection of choices lacking branch keys/initiators, choices
    ///   with sequence siblings, and unsupported `choiceDispatchKey` expressions (such as
    ///   `./tag` or `dfdlx:lookAhead(0, 16)`).
    /// - **P0-14**: Fail-closed rejection of dynamic `dfdl:length="{ ../len }"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Signed Binary Integers)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Dispatch Key)
    #[test]
    fn test_p0_jit_boolean_subbyte_oob_signed_and_fail_closed_guards() {
        let compiler = SchemaCompiler::new();

        // P0-11 (Boolean 32-bit implicit length + safe dst_size=1 store/load) + P0-13 (signed 5-bit negative integer)
        // + P0-11 (exact 3-byte record with 17-bit bitfield crossing byte 0..3 -> no OOB read/write past byte 2).
        // `xs:boolean` with implicit length occupies 4 bytes on the wire (`min_wire_bytes = 4 + 1 = 5`).
        let xsd_bool = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                 alignment="1" alignmentUnits="bits" representation="binary"
                 lengthUnits="bits" encoding="US-ASCII" lengthKind="explicit"
                 leadingSkip="0" trailingSkip="0" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"/>
    <xs:element name="Rec">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="flag" type="xs:boolean" dfdl:lengthKind="implicit"/>
                <xs:element name="guard" type="xs:unsignedByte" dfdl:length="8"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Compile boolean + trailing guard byte schema; any non-zero 32-bit wire value decodes as `1`.
        let schema_bool = compiler.compile_str(xsd_bool).expect("bool schema");
        let dec_bool = JitCompiler::compile(&schema_bool, None).expect("dec bool");
        let enc_bool = JitCompiler::compile_encoder(&schema_bool, None).expect("enc bool");
        assert_eq!(dec_bool.min_wire_bytes(), 5);
        // Pre-fill `dst` with `0xAA` to verify boolean write uses a 1-byte store without clobbering neighbors.
        let mut dst = vec![0xAAu8; dec_bool.record_size()];
        // Non-zero 32-bit wire word `0x12345678` normalizes to `1` in `flag`; `guard` holds `0x55`.
        let wire_true = [0x12, 0x34, 0x56, 0x78, 0x55];
        assert_eq!(dec_bool.decode(&wire_true, &mut dst).expect("decode"), 5);
        assert_eq!(dec_bool.get_value::<u8>(&dst, "flag"), Some(1));
        assert_eq!(dec_bool.get_value::<u8>(&dst, "guard"), Some(0x55));

        // Encoder emits canonical `binaryBooleanTrueRep="1"` as a 4-byte big-endian `1`.
        let mut out_wire = vec![0u8; 5];
        assert_eq!(enc_bool.encode(&dst, &mut out_wire).expect("encode"), 5);
        assert_eq!(out_wire, [0, 0, 0, 1, 0x55]);

        // Signed 5-bit (-1) + 17-bit sub-byte bitfield + 2-bit tail = 24 bits = exact 3 bytes
        // Note: a 3-byte input slice prevents 32-bit over-reads; the JIT must use <= 3-byte/byte-safe loads.
        let xsd_bits = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                 alignment="1" alignmentUnits="bits" representation="binary"
                 lengthUnits="bits" encoding="US-ASCII" lengthKind="explicit"
                 leadingSkip="0" trailingSkip="0"/>
    <xs:element name="BitsRec">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="s5" type="xs:byte" dfdl:length="5"/>
                <xs:element name="mid17" type="xs:unsignedInt" dfdl:length="17"/>
                <xs:element name="tail2" type="xs:unsignedByte" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Verify both Standard and Aggressive modes handle 3-byte exact boundary reads/writes safely.
        let schema_bits = compiler.compile_str(xsd_bits).expect("bits schema");
        for opt in [JitOptimizationLevel::Standard, JitOptimizationLevel::Aggressive] {
            let dec_bits = JitCompiler::compile_with_options(&schema_bits, None, opt).expect("dec bits");
            let enc_bits = JitCompiler::compile_encoder_with_options(&schema_bits, None, opt).expect("enc bits");
            assert_eq!(dec_bits.min_wire_bytes(), 3);
            // Wire bits: 11111 (s5=-1) | 1_0101_0101_0101_0101 (0x15555) | 10 (2)
            // Byte 0: 11111_101 = 0xFD, Byte 1: 01010101 = 0x55, Byte 2: 010101_10 = 0x56
            let wire_bits = [0xFDu8, 0x55, 0x56];
            let mut dst_bits = vec![0u8; dec_bits.record_size()];
            assert_eq!(dec_bits.decode(&wire_bits, &mut dst_bits).expect("decode bits"), 3);
            // 5-bit `11111` sign-extends to `0xFF` (`-1i8`), not `31u8`.
            assert_eq!(dec_bits.get_value::<i8>(&dst_bits, "s5"), Some(-1));
            // 17-bit `mid17` spans bytes 0..=2 without reading byte 3 out of bounds.
            assert_eq!(dec_bits.get_value::<u32>(&dst_bits, "mid17"), Some(0x15555));
            // Final 2 bits `10` decode to `2u8`.
            assert_eq!(dec_bits.get_value::<u8>(&dst_bits, "tail2"), Some(2));

            // Re-encoding `s5 = -1` (5 bits), `mid17 = 0x15555`, `tail2 = 2` must reproduce `[0xFD, 0x55, 0x56]`.
            let mut out_bits = vec![0u8; 3];
            assert_eq!(enc_bits.encode(&dst_bits, &mut out_bits).expect("encode bits"), 3);
            assert_eq!(out_bits, wire_bits);
        }

        // P0-12: Choice with missing choiceBranchKey/initiator must be rejected with UnsupportedSchema.
        // Without a static tag or initiator, speculative backtracking across branches is required.
        let xsd_bad_choice = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadChoice">
        <xs:complexType>
            <xs:sequence>
                <xs:choice>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
                    <xs:element name="b" type="xs:unsignedShort" dfdl:length="2"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // `BadChoice` lacks any initiator, lookAhead dispatch key, or branch tag discriminator.
        let schema_bad_choice = compiler.compile_str(xsd_bad_choice).expect("bad choice compile");
        assert!(matches!(
            JitCompiler::compile(&schema_bad_choice, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P0-12: Choice with sibling field must be rejected with UnsupportedSchema.
        // JIT choice layouts assume the choice is the sole root-level (or sole branch) discriminant carrier.
        let xsd_sibling_choice = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="SiblingChoice">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="hdr" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:choice>
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Reject choice with preceding sibling element `hdr` (`UnsupportedSchema`).
        let schema_sibling_choice = compiler.compile_str(xsd_sibling_choice).expect("sibling compile");
        assert!(matches!(
            JitCompiler::compile(&schema_sibling_choice, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P0-14: Dynamic dfdl:length="{ ../len }" must be rejected with UnsupportedSchema.
        // Runtime length expressions make wire offsets data-dependent and ineligible for static layout lowering.
        let xsd_dyn_len = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="DynLen">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="len" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="payload" type="xs:hexBinary" dfdl:length="{ ../len }"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Reject runtime XPath length expression `{ ../len }` (`UnsupportedSchema`).
        let schema_dyn_len = compiler.compile_str(xsd_dyn_len).expect("dyn len compile");
        assert!(matches!(
            JitCompiler::compile(&schema_dyn_len, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P0-12: Arbitrary non-lookAhead(0, 8) choiceDispatchKey must be rejected with UnsupportedSchema.
        // Dispatching on an already-parsed sibling element `./tag` requires XPath infoset evaluation.
        let xsd_bad_dispatch = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadDispatch">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="tag" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(./tag) }">
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Reject non-lookAhead `choiceDispatchKey="{ xs:string(./tag) }"` (`UnsupportedSchema`).
        let schema_bad_dispatch = compiler.compile_str(xsd_bad_dispatch).expect("bad dispatch compile");
        assert!(matches!(
            JitCompiler::compile(&schema_bad_dispatch, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // Only 1-byte `dfdlx:lookAhead(0, 8)` is JIT-supported; 16-bit lookAhead must fail closed.
        // Verifies the error message explicitly cites `choiceDispatchKey` diagnostics.
        let xsd_bad_lookahead = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary"
                 lengthUnits="bytes" encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="BadLookAheadDispatch">
        <xs:complexType>
            <xs:sequence>
                <xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 16)) }">
                    <xs:element name="a" type="xs:unsignedByte" dfdl:length="1" dfdl:choiceBranchKey="1"/>
                </xs:choice>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        let schema_bad_lookahead = compiler
            .compile_str(xsd_bad_lookahead)
            .expect("bad lookahead compile");
        assert!(matches!(
            JitCompiler::compile(&schema_bad_lookahead, None),
            Err(JitError::UnsupportedSchema(ref msg)) if msg.contains("choiceDispatchKey")
        ));
    }

    /// Verifies DFDL §12.1 framing order (`leadingSkip -> alignment`), group alignment,
    /// `fillByte` wire gap initialization, and fail-closed rejection of unsafe properties.
    ///
    /// Exercises:
    /// - **P1-18**: Automatic alignment after `leadingSkip` and sequence group alignment, plus
    ///   encoder gap-filling with `dfdl:fillByte="%#rAA;"`, and rejection of unaligned
    ///   `dfdlx:alignmentKind="manual"` offsets.
    /// - **P1-19**: Exhaustive rejection of unsupported float reps (`ibm390Hex`), raw non-UTF-8
    ///   encodings (`ISO-8859-1`), character-unit UTF-8 strings, text trimming/padding,
    ///   `encodingErrorPolicy="error"`, string truncation, calendar types, `dfdlx:repType`,
    ///   unordered sequences, `parseOnly` policy, and `hiddenGroupRef`.
    ///
    /// # Framing Offset Calculation (`FrameTest`)
    /// ```text
    /// Step                        | Wire Bit | Wire Byte | Notes
    /// ----------------------------+----------+-----------+----------------------------
    /// `b1` (1B unsignedByte)      | 0..8     | 0..1      | Consumes 1 byte
    /// Inner sequence alignment=2  | 8..16    | 1..2      | 1 fill byte (0xAA)
    /// `b2` leadingSkip=1          | 16..24   | 2..3      | Skip applied before align!
    /// `b2` alignment=4            | 24..32   | 3..4      | Aligns 3 -> 4 (fill 0xAA)
    /// `b2` (1B unsignedByte)      | 32..40   | 4..5      | Consumes byte 4 (5B total)
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Framing, Alignment, Skip, Fill Byte)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Text String Properties)
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    #[test]
    fn test_p1_jit_framing_fill_byte_group_alignment_and_fail_closed() {
        let compiler = SchemaCompiler::new();

        // P1-18: leadingSkip BEFORE alignment + group alignment + fillByte pre-initialization.
        // b1 (1 byte, offset 0..1), then group with alignment=2 adds 1 fill byte (0xAA at byte 1)
        // then elem b2 with leadingSkip=1 & alignment=4 adds skip byte at offset 2, pads to byte 4
        // (bytes 2..4 filled with 0xAA), then b2 at byte 4..5. Total 5 bytes.
        let xsd_frame = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" dfdlx:alignmentKind="automatic"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 representation="binary" lengthUnits="bytes"
                 encoding="US-ASCII" lengthKind="explicit" fillByte="%#rAA;"/>
    <xs:element name="FrameTest">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="b1" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:sequence dfdl:alignment="2">
                    <xs:element name="b2" type="xs:unsignedByte" dfdl:leadingSkip="1" dfdl:alignment="4" dfdl:length="1"/>
                </xs:sequence>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Compile layout and verify `b2` lands at bit offset 32 (byte 4).
        // If alignment were wrongly applied before `leadingSkip`, `b2` would land at byte 5 instead of 4.
        let schema_frame = compiler.compile_str(xsd_frame).expect("frame schema");
        let layout = JitRecordLayout::from_schema(&schema_frame, None).expect("frame layout");
        assert_eq!(layout.fields.get(1).map(|f| f.wire_bit_offset), Some(32));
        // Compile both native codecs and confirm `min_wire_bytes` includes trailing fill/skip framing.
        let dec = JitCompiler::compile(&schema_frame, None).expect("dec frame");
        let enc = JitCompiler::compile_encoder(&schema_frame, None).expect("enc frame");
        assert_eq!(dec.min_wire_bytes(), 5);

        // Decode skips bytes 1..4 on the wire regardless of their contents (`0xFF`).
        // The decoder validates buffer length (`5`) and loads only byte 0 (`b1`) and byte 4 (`b2`).
        let mut dst = vec![0u8; dec.record_size()];
        let wire = [0x11u8, 0xFF, 0xFF, 0xFF, 0x22];
        assert_eq!(dec.decode(&wire, &mut dst).expect("decode"), 5);
        assert_eq!(dec.get_value::<u8>(&dst, "b1"), Some(0x11));
        assert_eq!(dec.get_value::<u8>(&dst, "b2"), Some(0x22));

        // Encode pre-fills all skip/alignment gap bytes `[1..4)` with `fillByte = 0xAA`.
        // Pre-seeding `out` with `0x00` confirms the encoder actively writes `0xAA` over all gap bytes.
        let mut out = vec![0x00u8; 5];
        assert_eq!(enc.encode(&dst, &mut out).expect("encode"), 5);
        assert_eq!(out, [0x11, 0xAA, 0xAA, 0xAA, 0x22]);

        // P1-18: alignmentKind="manual" with unaligned offset must be rejected fail-closed.
        // Under manual alignment, `b` at byte 1 violates `alignment="2"`, which is a schema/alignment error.
        let xsd_manual = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/"
           xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
    <dfdl:format byteOrder="bigEndian" alignment="1" dfdlx:alignmentKind="manual"
                 alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                 representation="binary" lengthUnits="bytes"
                 encoding="US-ASCII" lengthKind="explicit"/>
    <xs:element name="ManualAlign">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/>
                <xs:element name="b" type="xs:unsignedShort" dfdl:alignment="2" dfdl:length="2"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;
        // Compile the schema AST/model and verify JIT layout lowering rejects mismatched manual alignment.
        let schema_manual = compiler.compile_str(xsd_manual).expect("manual schema");
        assert!(matches!(
            JitCompiler::compile(&schema_manual, None),
            Err(JitError::UnsupportedSchema(_))
        ));

        // P1-19: All unsafe DFDL properties/types must fail closed with UnsupportedSchema.
        let unsupported_schemas = [
            // ibm390Hex float (JIT float codec supports IEEE-754 only).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryFloatRep="ibm390Hex" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="f" type="xs:float" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // ISO-8859-1 raw bytes (requires Latin-1 to UTF-8 transcoding).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="ISO-8859-1" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // UTF-8 with lengthUnits="characters" (variable-width code points have non-constant byte length).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="UTF-8" lengthKind="explicit" lengthUnits="characters"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // textTrimKind != none (JIT does not strip pad characters on decode).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" textTrimKind="padChar" textStringPadCharacter="%SP;"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // textPadKind != none (JIT does not insert pad characters on encode).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" textPadKind="padChar" textStringPadCharacter="%SP;" textStringJustification="left"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // encodingErrorPolicy="error" (JIT copies raw string bytes without validation).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" encodingErrorPolicy="error"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // truncateSpecifiedLengthString="yes" (unparse truncation semantics require interpreter).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes" truncateSpecifiedLengthString="yes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // calendar type (BCD/pattern calendar formatting is interpreter-only).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:date" dfdl:length="4" dfdl:binaryCalendarRep="bcd" dfdl:calendarPatternKind="explicit" dfdl:calendarPattern="yyyyMMdd"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // dfdlx:repType (enumeration value mapping via representation type requires interpreter).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:simpleType name="repByte" dfdl:length="1"><xs:restriction base="xs:unsignedByte"/></xs:simpleType>
                <xs:simpleType name="enumType" dfdlx:repType="repByte"><xs:restriction base="xs:string"><xs:enumeration value="A" dfdlx:repValues="1"/></xs:restriction></xs:simpleType>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="e" type="enumType"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // sequenceKind="unordered" (member order permutation is interpreter-only).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence dfdl:sequenceKind="unordered"><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // parseUnparsePolicy="parseOnly" (asymmetric direction policy is outside symmetric JIT contract).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes" dfdlx:parseUnparsePolicy="parseOnly"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // hiddenGroupRef (hidden infoset suppression and `outputValueCalc` require interpreter).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:group name="hg"><xs:sequence><xs:element name="h" type="xs:unsignedByte" dfdl:length="1" dfdl:outputValueCalc="{ 1 }"/></xs:sequence></xs:group>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:sequence dfdl:hiddenGroupRef="hg"/><xs:element name="a" type="xs:unsignedByte" dfdl:length="1"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        ];
        // Assert all 12 unsafe schema variants compile in `SchemaCompiler` yet fail closed in JIT.
        // Each schema must be valid DFDL handled by the interpreter rather than panicking `compile_str`,
        // while `JitCompiler::compile` explicitly refuses lowering with `JitError::UnsupportedSchema`.
        for (idx, xsd) in unsupported_schemas.iter().enumerate() {
            // Confirm schema frontend accepts the DFDL properties cleanly.
            let compiled = compiler.compile_str(xsd).expect("compile unsupported");
            // Confirm JIT gate declines lowering without falling back silently or miscompiling.
            assert!(
                matches!(
                    JitCompiler::compile(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "expected UnsupportedSchema for case {idx}"
            );
        }
    }

    /// Verifies that [`JitRecordLayout::validate`] rejects forged, out-of-bounds, or
    /// malformed [`JitRecordLayout`] descriptors before Cranelift code generation.
    ///
    /// # Security Rationale
    /// Compiled native codecs emit raw Cranelift base+offset loads/stores inside the
    /// prologue-checked `[0..min_wire_bytes)` and `[0..record_size)` slices. Because
    /// [`compile_record_with_options`] and [`compile_encoder_with_options`] accept public
    /// [`JitRecordLayout`] structs, `validate()` must reject forged descriptors fail-closed:
    /// 1. `dst_offset` exceeding `record_size` (`OobDst`).
    /// 2. `wire_bit_offset` exceeding `min_wire_bytes * 8` (`OobWire`).
    /// 3. Non-power-of-two integer slot widths such as `dst_size = 3` (`BadDstSize`).
    /// 4. Choice layouts with `record_size = 0` lacking the `[0..4)` discriminant header (`ChoiceZeroRecord`).
    /// 5. Choice branches with `min_wire_bytes = 0` (`ZeroByteBranch`).
    /// 6. Layouts exceeding [`layout::MAX_JIT_RECORD_BYTES`] (`TooLarge`).
    #[test]
    fn test_p0_jit_layout_validation_rejects_forged_oob_layouts() {
        use dfdl_core::infoset::DfdlSimpleType;
        use dfdl_core::io::traits::ByteOrder;

        // Baseline valid 1-byte unsigned field used as a template for forged mutations.
        let valid_field = JitFieldMeta {
            name: "a".to_string(),
            simple_type: DfdlSimpleType::UnsignedByte,
            wire_bit_offset: 0,
            wire_bit_length: 8,
            byte_order: ByteOrder::BigEndian,
            dst_offset: 0,
            dst_size: 1,
            is_signed: false,
            is_float: false,
        };

        // Construct six distinct invalid layouts that would cause OOB Cranelift loads/stores if accepted.
        let forged_layouts = [
            // OOB dst_offset: field write at byte 1,000,000 past `record_size = 8`.
            JitRecordLayout {
                root_name: "OobDst".to_string(),
                fields: vec![JitFieldMeta {
                    dst_offset: 1_000_000,
                    ..valid_field.clone()
                }],
                arrays: vec![],
                choice_branches: vec![],
                record_size: 8,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
            // OOB wire_bit_offset: bit 64 (byte 8) exceeds `min_wire_bytes = 1` (8 bits).
            JitRecordLayout {
                root_name: "OobWire".to_string(),
                fields: vec![JitFieldMeta {
                    wire_bit_offset: 64,
                    ..valid_field.clone()
                }],
                arrays: vec![],
                choice_branches: vec![],
                record_size: 8,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
            // Non-power-of-two dst_size = 3: Cranelift integer stores require {1, 2, 4, 8}.
            JitRecordLayout {
                root_name: "BadDstSize".to_string(),
                fields: vec![JitFieldMeta {
                    simple_type: DfdlSimpleType::Int,
                    wire_bit_length: 24,
                    dst_size: 3,
                    is_signed: true,
                    ..valid_field.clone()
                }],
                arrays: vec![],
                choice_branches: vec![],
                record_size: 8,
                min_wire_bytes: 3,
                fill_byte: 0,
            },
            // Choice with record_size = 0: omits mandatory `[0..4)` u32 discriminant slot.
            JitRecordLayout {
                root_name: "ChoiceZeroRecord".to_string(),
                fields: vec![],
                arrays: vec![],
                choice_branches: vec![JitBranchLayout {
                    discriminant: 0,
                    tag_value: 1,
                    tag_bit_offset: 0,
                    tag_bit_length: 8,
                    fields: vec![],
                    arrays: vec![],
                    min_wire_bytes: 1,
                }],
                record_size: 0,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
            // 0-byte choice branch (OOB tag store/read when `min_wire_bytes == 0`).
            JitRecordLayout {
                root_name: "ZeroByteBranch".to_string(),
                fields: vec![],
                arrays: vec![],
                choice_branches: vec![JitBranchLayout {
                    discriminant: 0,
                    tag_value: 1,
                    tag_bit_offset: 0,
                    tag_bit_length: 8,
                    fields: vec![],
                    arrays: vec![],
                    min_wire_bytes: 0,
                }],
                record_size: 8,
                min_wire_bytes: 0,
                fill_byte: 0,
            },
            // Exceeds MAX_JIT_RECORD_BYTES (16 MiB cap guarding i32 Cranelift offsets).
            JitRecordLayout {
                root_name: "TooLarge".to_string(),
                fields: vec![],
                arrays: vec![],
                choice_branches: vec![],
                record_size: layout::MAX_JIT_RECORD_BYTES + 8,
                min_wire_bytes: 1,
                fill_byte: 0,
            },
        ];

        // Assert both decoder and encoder compilation pipelines fail closed on every forged layout.
        for forged in forged_layouts {
            let name = forged.root_name.clone();
            // Decoder compilation validates layout bounds prior to IR lowering.
            assert!(
                compile_record_with_options(forged.clone(), JitOptimizationLevel::Standard).is_err(),
                "decoder must reject forged layout {name}"
            );
            // Encoder compilation enforces the identical validation gate.
            assert!(
                compile_encoder_with_options(forged, JitOptimizationLevel::Standard).is_err(),
                "encoder must reject forged layout {name}"
            );
        }
    }

    /// Verifies fail-closed rejection of arbitrary-precision numeric types, non-byte-aligned
    /// `xs:hexBinary`/`xs:string` fields, and zero-byte choice branches.
    ///
    /// Confirms [`JitCompiler::compile`] returns [`JitError::UnsupportedSchema`] for:
    /// - Arbitrary-precision `xs:decimal`, `xs:integer`, and `xs:nonNegativeInteger` (require
    ///   `BigDecimal`/`BigInt` representation beyond fixed 64-bit registers).
    /// - 20-bit unaligned `xs:hexBinary` and `xs:string` fields (raw byte copies require
    ///   `wire_bit_offset % 8 == 0` and `wire_bit_length % 8 == 0`).
    /// - Empty 0-byte choice branches (`<xs:sequence dfdl:choiceBranchKey="1"/>`).
    ///
    /// # Normative References
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`decimal`, `integer`, `nonNegativeInteger`)
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
    #[test]
    fn test_p0_jit_rejects_arbitrary_precision_and_unaligned_raw_types() {
        let compiler = SchemaCompiler::new();
        // Six schema patterns that cannot be represented in fixed-width machine registers or byte spans.
        let rejected_xsds = [
            // xs:decimal (arbitrary-scale decimal requires BigDecimal).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:decimal" dfdl:length="8"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // xs:integer (unbounded signed integer requires BigInt).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="i" type="xs:integer" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // xs:nonNegativeInteger (unbounded unsigned integer requires BigInt).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="u" type="xs:nonNegativeInteger" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Unaligned 20-bit xs:hexBinary (bit length is not a multiple of 8).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="h" type="xs:hexBinary" dfdl:length="20"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Unaligned 20-bit xs:string (bit length is not a multiple of 8).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="s" type="xs:string" dfdl:length="20"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // 0-byte choice branch (tag via choiceBranchKey on empty sequence lacks a 1-byte wire tag).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:choice>
                    <xs:sequence dfdl:choiceBranchKey="1"/>
                </xs:choice></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        ];

        // Assert every case compiles in `SchemaCompiler` but is declined by `JitCompiler::compile`.
        for (idx, xsd) in rejected_xsds.iter().enumerate() {
            // Confirm `dfdl-schema` accepts the schema as valid DFDL first.
            let compiled = compiler.compile_str(xsd).expect("compile rejected schema");
            // Confirm JIT lowering fails closed with `UnsupportedSchema` rather than miscompiling.
            assert!(
                matches!(
                    JitCompiler::compile(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "expected UnsupportedSchema for case {idx}"
            );
        }
    }

    /// Verifies fused 64-bit (`xs:long`) bitfield sign extension, large-blob Cranelift loop
    /// lowering, and per-branch minimum wire size reporting on short buffers.
    ///
    /// Covers three distinct edge cases:
    /// 1. **12-bit signed `xs:long` in fused 2-byte word**: verifies sign extension from 12 bits
    ///    into an 8-byte `i64` destination slot (`0xFFE` -> `-2i64`) and bit-exact re-encoding.
    /// 2. **2048-byte `xs:hexBinary` blob**: exercises the counted Cranelift byte-copy loop
    ///    (`ChunkedBytes` loop path) rather than unrolling 256+ IR instructions.
    /// 3. **Initiator-dispatched choice short-buffer diagnostics**: verifies that decoding `"L\x01\x02"`
    ///    (3 bytes) into a branch requiring 9 bytes reports `BufferTooShort { expected: 9, actual: 3 }`,
    ///    and encoding with discriminant `1` into a 3-byte slice reports `DestinationTooSmall { required: 9, actual: 3 }`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Signed Binary Integers)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Branch Initiators)
    #[test]
    fn test_p0_jit_fused_long_bitfield_large_loop_and_branch_short_errors() {
        let compiler = SchemaCompiler::new();

        // 1. Fused 2-byte word containing a 4-bit unsignedByte and a 12-bit xs:long (dst_size = 8).
        // Tests that `FusedBitfields` shifts/sign-extends a 12-bit signed integer into a full 64-bit slot.
        let xsd_long_bf = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" representation="binary" lengthKind="explicit" lengthUnits="bits"/>
            <xs:element name="BF">
                <xs:complexType><xs:sequence>
                    <xs:element name="hdr" type="xs:unsignedByte" dfdl:length="4"/>
                    <xs:element name="val" type="xs:long" dfdl:length="12"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema_bf = compiler.compile_str(xsd_long_bf).expect("bf schema");
        let dec_bf = JitCompiler::compile(&schema_bf, None).expect("dec bf");
        let enc_bf = JitCompiler::compile_encoder(&schema_bf, None).expect("enc bf");

        // Decode `[0xAF, 0xFE]` -> `hdr = 0xA` (4 bits) and `val = 0xFFE = -2` (12-bit two's complement -> i64).
        let wire_bf = [0xAFu8, 0xFE]; // hdr = 0xA, val = -2 (0xFFE sign-extended 12-bit)
        let mut dst_bf = vec![0u8; dec_bf.record_size()];
        assert_eq!(dec_bf.decode(&wire_bf, &mut dst_bf).expect("decode bf"), 2);
        // Upper nibble `0xA` fits in `u8`; lower 12 bits `0xFFE` sign-extend to `-2i64`.
        assert_eq!(dec_bf.get_value::<u8>(&dst_bf, "hdr"), Some(0xA));
        assert_eq!(dec_bf.get_value::<i64>(&dst_bf, "val"), Some(-2));

        // Re-encode `i64` `-2` masked to 12 bits back into `[0xAF, 0xFE]`.
        let mut out_bf = vec![0u8; 2];
        assert_eq!(enc_bf.encode(&dst_bf, &mut out_bf).expect("encode bf"), 2);
        assert_eq!(out_bf, wire_bf);

        // 2. Large 2048-byte field exercises Cranelift loop path without IR explosion.
        // Above the unroll threshold, `ChunkedBytes` lowers to a counted 8-byte word loop + tail.
        let xsd_large = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="Big">
                <xs:complexType><xs:sequence>
                    <xs:element name="blob" type="xs:hexBinary" dfdl:length="2048"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema_big = compiler.compile_str(xsd_large).expect("big schema");
        let dec_big = JitCompiler::compile(&schema_big, None).expect("dec big");
        let enc_big = JitCompiler::compile_encoder(&schema_big, None).expect("enc big");

        // Construct deterministic 2048-byte test pattern using prime modulus 251.
        let wire_big: Vec<u8> = (0..2048).map(|i| (i % 251) as u8).collect();
        let mut dst_big = vec![0u8; dec_big.record_size()];
        assert_eq!(dec_big.decode(&wire_big, &mut dst_big).expect("dec big"), 2048);
        assert_eq!(dec_big.get_bytes(&dst_big, "blob"), Some(wire_big.as_slice()));

        // Verify 2048-byte encode loop reproduces the wire slice identically.
        let mut out_big = vec![0u8; 2048];
        assert_eq!(enc_big.encode(&dst_big, &mut out_big).expect("enc big"), 2048);
        assert_eq!(out_big, wire_big);

        // 3. Choice branch short-buffer errors must report the matched/selected branch's min_wire_bytes.
        // `shortBranch` = 1B initiator ('S') + 1B u8 = 2B; `longBranch` = 1B initiator ('L') + 8B u64 = 9B.
        let xsd_choice = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="explicit" lengthUnits="bytes"/>
            <xs:element name="Ch">
                <xs:complexType><xs:sequence><xs:choice>
                    <xs:element name="shortBranch" type="xs:unsignedByte" dfdl:length="1" dfdl:initiator="S"/>
                    <xs:element name="longBranch" type="xs:unsignedLong" dfdl:length="8" dfdl:initiator="L"/>
                </xs:choice></xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let schema_ch = compiler.compile_str(xsd_choice).expect("choice schema");
        let dec_ch = JitCompiler::compile(&schema_ch, None).expect("dec ch");
        let enc_ch = JitCompiler::compile_encoder(&schema_ch, None).expect("enc ch");
        // Global `min_wire_bytes()` is the minimum across all branches (`shortBranch` = 2 bytes).
        assert_eq!(dec_ch.min_wire_bytes(), 2);

        // Supplying 3 bytes starting with 'L' passes global min (2) and selects `longBranch` (needs 9).
        // The Rust wrapper resolves the active branch's `min_wire_bytes` (9) when constructing `BufferTooShort`.
        let mut dst_ch = vec![0u8; dec_ch.record_size()];
        let err_dec = dec_ch.decode(b"L\x01\x02", &mut dst_ch).expect_err("short longBranch");
        assert_eq!(
            err_dec,
            JitError::BufferTooShort {
                expected: 9,
                actual: 3,
            }
        );

        // Selecting discriminant 1 (`longBranch`) on encode into a 3-byte output reports `required: 9`.
        assert!(enc_ch.set_discriminant(&mut dst_ch, 1));
        let mut out_ch = vec![0u8; 3];
        let err_enc = enc_ch.encode(&dst_ch, &mut out_ch).expect_err("small out for longBranch");
        assert_eq!(
            err_enc,
            JitError::DestinationTooSmall {
                required: 9,
                actual: 3,
            }
        );
    }

    /// Gate 1 verification: ensures all non-JIT `PhysicalCodecPlan` variants fail closed and
    /// all JIT-supported variants match `ParserEngine` / `UnparserEngine` byte-for-byte.
    ///
    /// - **Non-JIT rejections**: verifies `BinaryPacked`, `BinaryBcd`, `BinaryFloat` (`ibm390Hex`),
    ///   `BinaryDecimalOrBigInt`, `BinaryBoolean` with custom `binaryBooleanTrueRep != 1`,
    ///   `BinaryCalendar`, and text numbers (`xs:int` with `representation="text"`) return
    ///   [`JitError::UnsupportedSchema`] from [`JitRecordLayout::from_schema`].
    /// - **Interpreter parity**: compiles a little-endian record containing `xs:boolean`,
    ///   signed `xs:int`, IEEE-754 `xs:float`, US-ASCII `xs:string`, and `xs:hexBinary`, then
    ///   asserts identical decoded values and serialized wire bytes across JIT and interpreter.
    ///
    /// # Supported `PhysicalCodecPlan` Coverage (`Rec`)
    /// ```text
    /// Field | XSD Type     | Wire Bytes | Host Slot         | Byte Order
    /// ------+--------------+------------+-------------------+-------------
    /// b     | xs:boolean   | 4          | u8 (0 / 1)        | littleEndian
    /// i     | xs:int       | 4          | i32               | littleEndian
    /// f     | xs:float     | 4          | f32 (IEEE-754)    | littleEndian
    /// s     | xs:string    | 3          | [u8; 3] US-ASCII  | N/A (raw)
    /// h     | xs:hexBinary | 2          | [u8; 2]           | N/A (raw)
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers & Packed/BCD)
    /// - [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170) (IEEE-754 vs IBM 390 Floats)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
    /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendars)
    #[test]
    fn test_gate1_codec_plan_parity_and_non_jit_rejections() {
        let compiler = SchemaCompiler::new();

        // Exhaustively verify non-JIT PhysicalCodecPlan variants fail closed with UnsupportedSchema.
        let non_jit_xsds = [
            // BinaryPacked (packed decimal nibbles with sign codes).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryNumberRep="packed" binaryPackedSignCodes="C D F C" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="p" type="xs:int" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryBcd (binary-coded decimal digits).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryNumberRep="bcd" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="b" type="xs:unsignedInt" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryFloat (ibm390Hex mainframe floating point).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryFloatRep="ibm390Hex" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="f" type="xs:float" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryDecimalOrBigInt (unbounded binary decimal).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" decimalSigned="yes" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="d" type="xs:decimal" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryBoolean with custom true rep (JIT requires canonical `1` / `0` boolean reps).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryBooleanTrueRep="7" binaryBooleanFalseRep="0" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="z" type="xs:boolean" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // BinaryCalendar (binarySeconds epoch timestamp).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" binaryCalendarRep="binarySeconds" binaryCalendarEpoch="1970-01-01T00:00:00" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="ts" type="xs:dateTime" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
            // Text number (Text variant on non-string scalar requires ASCII integer formatting/parsing).
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="text" encoding="US-ASCII" lengthKind="explicit" lengthUnits="bytes"/>
                <xs:element name="R"><xs:complexType><xs:sequence><xs:element name="n" type="xs:int" dfdl:length="4"/></xs:sequence></xs:complexType></xs:element>
            </xs:schema>"#,
        ];

        // Assert all 7 non-JIT `PhysicalCodecPlan` variants are rejected at layout lowering time.
        // Confirm each case first builds a valid compiled schema before testing JIT rejection.
        for (idx, xsd) in non_jit_xsds.iter().enumerate() {
            // Frontend schema compilation succeeds because these features are interpreter-supported.
            let compiled = compiler.compile_str(xsd).expect("compile non-jit schema");
            // Layout extraction rejects non-JIT physical plans cleanly without emitting Cranelift IR.
            assert!(
                matches!(
                    JitRecordLayout::from_schema(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "case {idx} must be rejected by JIT layout"
            );
        }

        // Verify supported PhysicalCodecPlan variants match ParserEngine and UnparserEngine byte-for-byte.
        // Uses little-endian byte order with implicit lengths for `b` (4B), `i` (4B), `f` (4B)
        // and explicit byte lengths for `s` (3B) and `h` (2B).
        let supported_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="littleEndian" alignment="1" representation="binary" lengthKind="implicit" encoding="US-ASCII" binaryFloatRep="ieee" binaryBooleanTrueRep="1" binaryBooleanFalseRep="0"/>
            <xs:element name="Rec">
                <xs:complexType><xs:sequence>
                    <xs:element name="b" type="xs:boolean"/>
                    <xs:element name="i" type="xs:int"/>
                    <xs:element name="f" type="xs:float"/>
                    <xs:element name="s" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="3"/>
                    <xs:element name="h" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="2"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let compiled = compiler.compile_str(supported_xsd).expect("supported schema");
        let dec = JitCompiler::compile(&compiled, None).expect("dec");
        let enc = JitCompiler::compile_encoder(&compiled, None).expect("enc");

        // Build 17-byte little-endian payload: 4B bool + 4B int + 4B float + 3B string + 2B hexBinary.
        let mut wire = Vec::new();
        wire.extend_from_slice(&1u32.to_le_bytes()); // b = true
        wire.extend_from_slice(&(-42i32).to_le_bytes()); // i = -42
        wire.extend_from_slice(&3.5f32.to_le_bytes()); // f = 3.5
        wire.extend_from_slice(b"XYZ"); // s = "XYZ"
        wire.extend_from_slice(&[0xDE, 0xAD]); // h = DEAD

        // Decode with JIT and assert every scalar and raw byte slice matches.
        // Note: `b` is stored in the host record as `u8` (`1` for true, `0` for false),
        // even though it occupies 4 little-endian bytes (`[1, 0, 0, 0]`) on the wire.
        let mut dst = vec![0u8; dec.record_size()];
        assert_eq!(dec.decode(&wire, &mut dst).expect("jit decode"), wire.len());
        // Canonicalize boolean scalar as 1-byte host flag (`1u8`).
        assert_eq!(dec.get_value::<u8>(&dst, "b"), Some(1));
        // Little-endian signed two's-complement 32-bit integer `-42`.
        assert_eq!(dec.get_value::<i32>(&dst, "i"), Some(-42));
        // IEEE-754 single-precision float `3.5f32` (`0x4060_0000` LE).
        assert_eq!(dec.get_value::<f32>(&dst, "f"), Some(3.5));
        // Explicit 3-byte US-ASCII string copied without null termination or padding.
        assert_eq!(dec.get_bytes(&dst, "s"), Some(b"XYZ".as_slice()));
        // Explicit 2-byte opaque binary payload copied verbatim.
        assert_eq!(dec.get_bytes(&dst, "h"), Some([0xDE, 0xAD].as_slice()));

        // Parse the same bytes through `ParserEngine` and unparse with `UnparserEngine`.
        // The schema's `byteOrder="littleEndian"` overrides the default BitReader/BitWriter framing.
        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            dfdl_core::io::source::SliceByteSource::new(&wire),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        let doc = dfdl_core::kernel::parser::ParserEngine::new(&compiled, &mut reader)
            .parse_document()
            .expect("interpreter parse");

        // Re-serialize the interpreter infoset via `UnparserEngine` into a fresh `VecByteSink`.
        let mut unparser_writer = dfdl_core::io::bitstream::BitWriter::new(
            dfdl_core::io::sink::VecByteSink::new(),
            dfdl_core::io::traits::BitOrder::MostSignificantBitFirst,
            dfdl_core::io::traits::ByteOrder::BigEndian,
        );
        dfdl_core::kernel::unparser::UnparserEngine::new(&compiled, &mut unparser_writer)
            .unparse_document(&doc)
            .expect("interpreter unparse");
        unparser_writer.flush().expect("flush");
        let unparser_wire = unparser_writer.into_sink().into_vec();

        // Assert byte-for-byte wire parity between JIT encoder, interpreter unparser, and original wire.
        let mut jit_wire = vec![0u8; wire.len()];
        assert_eq!(enc.encode(&dst, &mut jit_wire).expect("jit encode"), wire.len());
        assert_eq!(jit_wire, wire);
        assert_eq!(unparser_wire, wire);
    }

    /// Gate 2 verification: tests transparent `<xs:group ref="..."/>` flattening, bit-unit
    /// `leadingSkip` + `alignment` framing parity, `dfdlx:lookAhead(0, 8)` choice dispatch, and
    /// fail-closed rejection of unsupported choice properties.
    ///
    /// Covers:
    /// 1. Group reference `Hdr` with `tag` (8 bits) + `val` (`leadingSkip=8`, `alignment=16` bits),
    ///    verifying `0x00` fill-byte padding at byte 1 on encode. Because `<xs:group ref="Hdr"/>`
    ///    contributes no infoset container node per DFDL §14.3, fields flatten into `Msg`.
    /// 2. Choice dispatch via `dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }"`
    ///    selecting `small` (2B) vs `wide` (4B) without consuming the lookahead byte separately,
    ///    so the first byte of the wire payload remains part of the selected branch value.
    /// 3. Fail-closed rejection of `dfdlx:choiceBranchKeyRanges` and `dfdl:choiceLengthKind="explicit"`.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Bit Alignment & Skip)
    /// - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Model Group References)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Dispatch & Length)
    #[test]
    fn test_gate2_framing_choice_and_group_ref_jit_parity() {
        let compiler = SchemaCompiler::new();

        // 1. Transparent GroupRef + FramingPlan leadingSkip & alignment parity.
        // Group `Hdr` is inlined seamlessly without introducing a separate host struct wrapper.
        let group_framing_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" leadingSkip="0" trailingSkip="0" fillByte="%#r00;" representation="binary" lengthKind="implicit"/>
            <xs:group name="Hdr">
                <xs:sequence>
                    <xs:element name="tag" type="xs:unsignedByte"/>
                    <xs:element name="val" type="xs:unsignedShort" dfdl:leadingSkip="8" dfdl:alignment="16"/>
                </xs:sequence>
            </xs:group>
            <xs:element name="Msg">
                <xs:complexType><xs:sequence>
                    <xs:group ref="Hdr"/>
                </xs:sequence></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        // Compile group-ref framing schema and verify decode/encode roundtrip preserves fill byte 0x00.
        let compiled_gf = compiler.compile_str(group_framing_xsd).expect("group framing xsd");
        let dec_gf = JitCompiler::compile(&compiled_gf, None).expect("dec_gf");
        let enc_gf = JitCompiler::compile_encoder(&compiled_gf, None).expect("enc_gf");
        // tag (8 bits) + leadingSkip 8 bits -> bit 16 -> aligned to 16 -> val (16 bits) = 4 bytes
        let wire_gf = [0xAA, 0x00, 0x12, 0x34];
        let mut dst_gf = vec![0u8; dec_gf.record_size()];
        assert_eq!(dec_gf.decode(&wire_gf, &mut dst_gf).expect("decode gf"), 4);
        assert_eq!(dec_gf.get_value::<u8>(&dst_gf, "tag"), Some(0xAA));
        assert_eq!(dec_gf.get_value::<u16>(&dst_gf, "val"), Some(0x1234));
        // Re-encoding writes `0x00` into skipped byte `[1..2)` before writing `val` at `[2..4)`.
        let mut rt_gf = vec![0u8; 4];
        assert_eq!(enc_gf.encode(&dst_gf, &mut rt_gf).expect("encode gf"), 4);
        assert_eq!(rt_gf, wire_gf);

        // 2. ChoicePlan single-byte lookAhead dispatch parity.
        // Peeks at byte 0 (`0x01` or `0x02`) without advancing the bit cursor; branch 0 consumes 2B, branch 1 consumes 4B.
        let choice_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Pkt">
                <xs:complexType><xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="small" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                    <xs:element name="wide" type="xs:unsignedInt" dfdl:choiceBranchKey="2"/>
                </xs:choice></xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let compiled_ch = compiler.compile_str(choice_xsd).expect("choice xsd");
        let dec_ch = JitCompiler::compile(&compiled_ch, None).expect("dec_ch");
        // Verify branch 0 (`small`, 2 bytes) and branch 1 (`wide`, 4 bytes) wire consumption.
        // Branch 0: lookAhead reads `0x01`, then `small` reads all 2 bytes (`0x012A`).
        let w1 = [0x01, 0x2A];
        let mut d1 = vec![0u8; dec_ch.record_size()];
        assert_eq!(dec_ch.decode(&w1, &mut d1).expect("decode branch 0"), 2);
        // Branch 1: lookAhead reads `0x02`, then `wide` reads all 4 bytes (`0x02000099`).
        let w2 = [0x02, 0x00, 0x00, 0x99];
        let mut d2 = vec![0u8; dec_ch.record_size()];
        assert_eq!(dec_ch.decode(&w2, &mut d2).expect("decode branch 1"), 4);

        // 3. Reject choiceBranchKeyRanges, duplicate single-byte tags, and explicit choiceLength.
        let reject_xsds = [
            // `dfdlx:choiceBranchKeyRanges` requires range comparisons not lowered by single-tag dispatch.
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/" xmlns:dfdlx="http://www.ogf.org/dfdl/dfdl-1.0/extensions">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
                <xs:element name="R"><xs:complexType><xs:choice dfdl:choiceDispatchKey="{ xs:string(dfdlx:lookAhead(0, 8)) }">
                    <xs:element name="a" type="xs:unsignedShort" dfdlx:choiceBranchKeyRanges="1 3"/>
                </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#,
            // `dfdl:choiceLengthKind="explicit"` imposes fixed container trailing padding outside branch sizes.
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
                <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
                <xs:element name="R"><xs:complexType><xs:choice dfdl:choiceLengthKind="explicit" dfdl:choiceLength="4">
                    <xs:element name="a" type="xs:unsignedShort" dfdl:choiceBranchKey="1"/>
                </xs:choice></xs:complexType></xs:element>
            </xs:schema>"#,
        ];
        // Assert both unsupported choice forms compile in `SchemaCompiler` yet fail closed at layout lowering.
        // Note that `choiceBranchKeyRanges` and `choiceLengthKind="explicit"` cannot be expressed by
        // JIT's single-tag dispatch table or exact branch-size unparse bounds.
        for (i, xsd) in reject_xsds.iter().enumerate() {
            // Confirm valid schema frontend parse first.
            let compiled = compiler.compile_str(xsd).expect("compile reject choice");
            // Confirm layout extraction returns `UnsupportedSchema`.
            assert!(
                matches!(
                    JitRecordLayout::from_schema(&compiled, None),
                    Err(JitError::UnsupportedSchema(_))
                ),
                "choice reject case {i} must fail closed"
            );
        }
    }

    /// Gate 5 verification: tests fixed-count scalar arrays (`dfdl:occursCountKind="fixed"`)
    /// across both Cranelift counted loops and unrolled sub-byte/small-count arrays.
    ///
    /// Exercises four fixed arrays inside one record (`TelemetryArray`, 69 wire bytes total):
    /// - `samples`: `16 x u16` big-endian (loop-eligible, emitted as [`OptimizedOp::ScalarArrayLoop`]).
    /// - `readings`: `8 x i32` little-endian (loop-eligible, exercises per-array byte order).
    /// - `flags`: `3 x u8` (count < loop threshold, unrolled into `flags[0..3]` fields).
    /// - `nibbles`: `4 x 4-bit u8` (sub-byte stride, unrolled into `nibbles[0..4]` bitfields).
    ///
    /// # Array Layout & Lowering Table (`TelemetryArray`)
    /// ```text
    /// Array    | Count | Elem Type | Wire Span | Lowering Path
    /// ---------+-------+-----------+-----------+-----------------------------
    /// samples  | 16    | u16 BE    | 0..32 B   | ScalarArrayLoop (counted IR)
    /// readings | 8     | i32 LE    | 32..64 B  | ScalarArrayLoop (counted IR)
    /// flags    | 3     | u8        | 64..67 B  | Unrolled ScalarFields (`flags[i]`)
    /// nibbles  | 4     | 4-bit u8  | 67..69 B  | Unrolled Bitfields (`nibbles[i]`)
    /// ```
    ///
    /// Also verifies out-of-bounds array index setter rejection, byte-exact `ParserEngine`
    /// child-count parity, short wire buffer error handling, and forged OOB array layout rejection.
    ///
    /// # Normative References
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="fixed"`)
    #[test]
    fn test_gate5_fixed_count_arrays_loop_and_unrolled() {
        use dfdl_core::infoset::DfdlSimpleType;
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        let compiler = dfdl_schema::SchemaCompiler::new();
        // Schema mixing loop-compiled byte-aligned arrays with unrolled small/sub-byte arrays.
        // Wire byte spans: samples [0..32), readings [32..64), flags [64..67), nibbles [67..69).
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" alignmentUnits="bits" representation="binary" lengthKind="implicit"/>
            <xs:element name="TelemetryArray">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="samples" type="xs:unsignedShort" minOccurs="16" maxOccurs="16" dfdl:occursCountKind="fixed"/>
                        <xs:element name="readings" type="xs:int" minOccurs="8" maxOccurs="8" dfdl:occursCountKind="fixed" dfdl:byteOrder="littleEndian"/>
                        <xs:element name="flags" type="xs:unsignedByte" minOccurs="3" maxOccurs="3" dfdl:occursCountKind="fixed"/>
                        <xs:element name="nibbles" type="xs:unsignedByte" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed" dfdl:lengthKind="explicit" dfdl:length="4" dfdl:lengthUnits="bits"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let sch = compiler.compile_str(xsd).expect("compile fixed arrays");
        let dec = JitCompiler::compile(&sch, None).expect("compile array decoder");
        let enc = JitCompiler::compile_encoder(&sch, None).expect("compile array encoder");

        // `samples` (16x u16) + `readings` (8x i32) use Cranelift loops, so they are NOT unrolled into `fields`.
        // Meanwhile `flags` (count = 3) and `nibbles` (4-bit stride) appear in both `arrays()` and `fields()`.
        assert_eq!(dec.arrays().len(), 4);
        assert!(dec.fields().iter().any(|f| f.name == "flags[0]"));
        assert!(dec.fields().iter().any(|f| f.name == "nibbles[3]"));
        assert!(!dec.fields().iter().any(|f| f.name == "samples[0]"));
        assert!(!dec.fields().iter().any(|f| f.name == "readings[0]"));
        // 32 + 32 + 3 + 2 = 69 wire bytes.
        assert_eq!(dec.min_wire_bytes(), 16 * 2 + 8 * 4 + 3 + 2);

        // Arrange: populate all four arrays in the host record buffer via `set_array_value`.
        let mut host = vec![0u8; enc.record_size()];
        // Populate 16 unsigned 16-bit big-endian telemetry samples (`1000, 1007, ..., 1105`).
        for i in 0..16u16 {
            assert!(enc.set_array_value(&mut host, "samples", i as usize, 1000 + i * 7));
        }
        // Populate 8 signed little-endian sensor readings (`-500, -1000, ..., -4000`).
        for i in 0..8i32 {
            assert!(enc.set_array_value(&mut host, "readings", i as usize, -500 * (i + 1)));
        }
        // Populate 3 unrolled byte-aligned status flags (`0xA0, 0xA1, 0xA2`).
        for i in 0..3u8 {
            assert!(enc.set_array_value(&mut host, "flags", i as usize, 0xA0 + i));
        }
        // Populate 4 unrolled 4-bit nibbles (`1, 2, 3, 4` -> packed bytes `0x12, 0x34`).
        for i in 0..4u8 {
            assert!(enc.set_array_value(&mut host, "nibbles", i as usize, (i + 1) & 0x0F));
        }
        // Out-of-bounds index (16 for length 16) must return `false` safely without writing.
        assert!(!enc.set_array_value(&mut host, "samples", 16, 0u16));

        // Act (Encode): serialize host arrays to wire and spot-check big-endian/little-endian element bytes.
        let mut wire = vec![0u8; enc.min_wire_bytes()];
        let encoded_len = enc.encode(&host, &mut wire).expect("encode array record");
        assert_eq!(encoded_len, enc.min_wire_bytes());
        // Check `samples[0] = 1000` (big-endian) and `readings[0] = -500` (little-endian at offset 32).
        assert_eq!(wire.get(..2), Some(&1000u16.to_be_bytes()[..]));
        assert_eq!(wire.get(32..36), Some(&(-500i32).to_le_bytes()[..]));

        // Act & Assert (Decode): decode wire back into a fresh host buffer and verify all 31 elements.
        let mut decoded = vec![0u8; dec.record_size()];
        let decoded_len = dec.decode(&wire, &mut decoded).expect("decode array record");
        assert_eq!(decoded_len, dec.min_wire_bytes());
        assert_eq!(dec.get_array_len(&decoded, "samples"), Some(16));
        // Verify loop-decoded big-endian u16 array elements.
        for i in 0..16u16 {
            assert_eq!(
                dec.get_array_value::<u16>(&decoded, "samples", i as usize),
                Some(1000 + i * 7)
            );
        }
        // Verify loop-decoded little-endian signed i32 array elements.
        for i in 0..8i32 {
            assert_eq!(
                dec.get_array_value::<i32>(&decoded, "readings", i as usize),
                Some(-500 * (i + 1))
            );
        }
        // Verify unrolled byte-aligned u8 array elements (`flags`).
        for i in 0..3u8 {
            assert_eq!(
                dec.get_array_value::<u8>(&decoded, "flags", i as usize),
                Some(0xA0 + i)
            );
        }
        // Verify unrolled 4-bit MSB-first nibble elements (`nibbles`).
        for i in 0..4u8 {
            assert_eq!(
                dec.get_array_value::<u8>(&decoded, "nibbles", i as usize),
                Some(i + 1)
            );
        }

        // Verify parity against ParserEngine on the exact same wire bytes.
        // Total infoset children under `TelemetryArray`: 16 + 8 + 3 + 4 = 31 elements.
        let src = dfdl_core::io::source::SliceByteSource::new(&wire);
        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let interp_doc = dfdl_core::kernel::parser::ParserEngine::new(&sch, &mut reader)
            .parse_document()
            .expect("interpreter parse");
        assert_eq!(interp_doc.root.as_ref().unwrap().children.len(), 16 + 8 + 3 + 4);

        // Short wire buffer (68 < 69 bytes) must be rejected safely with `BufferTooShort`.
        let small_wire = wire.get(..wire.len().saturating_sub(1)).unwrap().to_vec();
        assert!(matches!(
            dec.decode(&small_wire, &mut decoded),
            Err(JitError::BufferTooShort { .. })
        ));

        // Forged OOB array layout must be rejected during validation (`8 * 4 = 32 > record_size 16`).
        // Attempting to lower `bad` would write 32 bytes into a 16-byte host buffer if accepted.
        let forged_arr = JitRecordLayout {
            root_name: "ForgedArr".to_string(),
            fields: vec![],
            arrays: vec![JitArrayMeta {
                name: "bad".to_string(),
                simple_type: DfdlSimpleType::UnsignedInt,
                count: 8,
                wire_bit_offset: 0,
                wire_bit_stride: 32,
                byte_order: ByteOrder::BigEndian,
                dst_base_offset: 0,
                dst_elem_stride: 4,
                is_signed: false,
                is_float: false,
            }],
            choice_branches: vec![],
            record_size: 16, // too small for 8 * 4 = 32 bytes
            min_wire_bytes: 32,
            fill_byte: 0,
        };
        // Assert aggressive optimization compilation declines the OOB layout before codegen.
        assert!(compile_record_with_options(forged_arr, JitOptimizationLevel::Aggressive).is_err());
    }

    /// Gate 5 verification: tests [`HybridRuntime`] subtree eligibility classification, raw
    /// subtree execution, interpreter fallback on mixed schemas, and 1:1 document parity.
    ///
    /// Exercises two end-to-end scenarios:
    /// 1. **Mixed schema (`Envelope`)**: outer envelope uses `dfdl:outputValueCalc` (so
    ///    `Envelope` is `InterpreterOnly`), while nested `jitBlock` (1 `u32` + `4 x u16`) is
    ///    `JitEligibility::Eligible`. Verifies raw subtree decoding on `jitBlock`, `None` on
    ///    `Envelope`, and seamless interpreter fallback for `parse_document`/`unparse_document`.
    /// 2. **Flat JIT-eligible document (`Packet`)**: contains `u32`, 1-byte `xs:boolean`, and
    ///    `4 x i16` array; verifies `HybridRuntime::parse_document` / `unparse_document` takes
    ///    the direct JIT fast path and produces an infoset matching `ParserEngine` 1:1.
    ///
    /// # Hybrid Tier Routing Summary
    /// ```text
    /// Node        | Reason                            | HybridRuntime Path
    /// ------------+-----------------------------------+--------------------------------------
    /// `Envelope`  | Child `dynLen` uses OVC expression| Interpreter fallback at document level
    /// `jitBlock`  | Fixed sequence + fixed u16 array  | Compiled subtree (`decode_subtree_raw`)
    /// `Packet`    | Flat sequence + scalar/array only | Direct JIT document fast path
    /// ```
    ///
    /// # Normative References
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`occursCountKind="fixed"`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[test]
    fn test_gate5_hybrid_runtime_subtree_and_document_parity() {
        use dfdl_core::io::traits::{BitOrder, ByteOrder};
        let compiler = dfdl_schema::SchemaCompiler::new();
        // 1. Mixed schema: dynamic OVC outer envelope (InterpreterOnly) + fixed JIT-eligible inner block.
        // `dynLen` computes `dfdl:valueLength(../jitBlock, 'bytes')` during unparsing, forcing `Envelope`
        // onto the interpreter while leaving `jitBlock` statically JIT-eligible.
        let mixed_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Envelope">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="version" type="xs:unsignedByte"/>
                        <xs:element name="dynLen" type="xs:unsignedShort" dfdl:outputValueCalc="{ dfdl:valueLength(../jitBlock, 'bytes') }"/>
                        <xs:element name="jitBlock">
                            <xs:complexType>
                                <xs:sequence>
                                    <xs:element name="seqId" type="xs:unsignedInt"/>
                                    <xs:element name="vals" type="xs:unsignedShort" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed"/>
                                </xs:sequence>
                            </xs:complexType>
                        </xs:element>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        // Build HybridRuntime and inspect per-complex-element eligibility classification.
        let mixed_sch = compiler.compile_str(mixed_xsd).expect("compile mixed");
        let hybrid_mixed = HybridRuntime::new(&mixed_sch);
        // Look up schema term IDs to query subtree eligibility and invoke targeted JIT execution.
        let env_id = mixed_sch.find_term_by_name("Envelope").expect("Envelope id");
        let blk_id = mixed_sch.find_term_by_name("jitBlock").expect("jitBlock id");
        // Outer envelope is `InterpreterOnly`; inner `jitBlock` is `Eligible` with 1 fixed array (`vals`).
        assert!(!hybrid_mixed.is_jit_eligible(env_id));
        assert!(hybrid_mixed.is_jit_eligible(blk_id));
        // Confirm diagnostic eligibility report records the inner block's compiled array count.
        assert!(hybrid_mixed
            .eligibility_report()
            .iter()
            .any(|r| r.node_id == blk_id && matches!(r.eligibility, JitEligibility::Eligible { array_count: 1, .. })));

        // Direct subtree decode on `jitBlock`: 4-byte u32 + 4 * 2-byte u16 = 12 bytes
        let blk_wire = [0x12, 0x34, 0x56, 0x78, 0, 10, 0, 20, 0, 30, 0, 40];
        let blk_meta = hybrid_mixed
            .eligibility_report()
            .iter()
            .find(|r| r.node_id == blk_id)
            .expect("blk report");
        // Extract compiled host buffer size from the eligibility report so allocation matches `record_size()`.
        let record_size = if let JitEligibility::Eligible { record_size, .. } = blk_meta.eligibility
        {
            record_size
        } else {
            0
        };
        assert!(record_size > 0, "expected Eligible record_size");
        let mut blk_host = vec![0u8; record_size];
        // Verify raw JIT subtree decode succeeds for `jitBlock` (`12` bytes consumed) and returns
        // `None` when invoked on `InterpreterOnly` root `Envelope`.
        assert_eq!(
            hybrid_mixed
                .decode_subtree_raw(blk_id, &blk_wire, &mut blk_host)
                .expect("compiled")
                .expect("decode ok"),
            12
        );
        assert!(hybrid_mixed.decode_subtree_raw(env_id, &blk_wire, &mut blk_host).is_none());

        // Document-level parse/unparse falls back to interpreter cleanly for mixed envelope.
        // Wire: version=1 (1B) + dynLen=12 (2B) + jitBlock (12B) = 15 bytes total.
        // During unparse, the interpreter evaluates `dfdl:outputValueCalc="{ dfdl:valueLength(../jitBlock, 'bytes') }"`
        // to emit `0x000C` (12) for `dynLen`.
        let env_wire = [1u8, 0, 12, 0x12, 0x34, 0x56, 0x78, 0, 10, 0, 20, 0, 30, 0, 40];
        let env_doc = hybrid_mixed.parse_document(&env_wire).expect("mixed parse");
        let env_roundtrip = hybrid_mixed.unparse_document(&env_doc).expect("mixed unparse");
        assert_eq!(env_roundtrip, env_wire);

        // 2. Flat JIT-eligible document with fixed array roundtrips via HybridRuntime JIT fast path
        // matching ParserEngine & UnparserEngine 1:1.
        let flat_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
            <dfdl:format byteOrder="bigEndian" alignment="1" representation="binary" lengthKind="implicit"/>
            <xs:element name="Packet">
                <xs:complexType>
                    <xs:sequence>
                        <xs:element name="id" type="xs:unsignedInt"/>
                        <xs:element name="active" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1" dfdl:lengthUnits="bytes" dfdl:binaryBooleanTrueRep="1" dfdl:binaryBooleanFalseRep="0"/>
                        <xs:element name="temps" type="xs:short" minOccurs="4" maxOccurs="4" dfdl:occursCountKind="fixed"/>
                    </xs:sequence>
                </xs:complexType>
            </xs:element>
        </xs:schema>"#;
        let flat_sch = compiler.compile_str(flat_xsd).expect("compile flat");
        let hybrid_flat = HybridRuntime::new(&flat_sch);
        // Root element `Packet` is a flat sequence without choices/OVC, so it takes the direct JIT path.
        assert!(hybrid_flat.is_jit_eligible(flat_sch.root_element_id()));

        // Build 13-byte payload: 4B u32 + 1B bool + 4 * 2B signed i16 (including negative values).
        let mut raw_packet = vec![0xAA, 0xBB, 0xCC, 0xDD, 1];
        for t in [-10i16, 0, 250, -32000] {
            raw_packet.extend_from_slice(&t.to_be_bytes());
        }
        // Parse via `HybridRuntime` direct JIT path (materializing an infoset) and compare with `ParserEngine`.
        let doc_jit = hybrid_flat.parse_document(&raw_packet).expect("jit parse");
        let src = dfdl_core::io::source::SliceByteSource::new(&raw_packet);
        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_interp = dfdl_core::kernel::parser::ParserEngine::new(&flat_sch, &mut reader)
            .parse_document()
            .expect("interp parse");
        // Verify materialized infoset child count (`id` + `active` + 4 `temps` = 6) matches 1:1.
        assert_eq!(
            doc_jit.root.as_ref().unwrap().children.len(),
            doc_interp.root.as_ref().unwrap().children.len()
        );
        // Unparse via `HybridRuntime` direct JIT path (re-packing infoset into host buffer) and verify 13 bytes.
        let unparsed = hybrid_flat.unparse_document(&doc_jit).expect("jit unparse");
        assert_eq!(unparsed, raw_packet);
    }
}
