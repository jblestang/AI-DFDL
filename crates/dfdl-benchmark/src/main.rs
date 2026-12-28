//! Command-line benchmark runner for AI-DFDL latency, allocation, and throughput testing.
//!
//! # Architecture & Execution Modes
//! This binary is the top-level CLI entry point for the `dfdl-benchmark` crate and operates in
//! two mutually exclusive modes selected via command-line arguments:
//! 1. **Standard FakeTDL Benchmark (default)**: Compiles the embedded FakeTDL schemas, verifies
//!    binary roundtrip identity, differential infoset parity, and reference XML conformance across
//!    four execution tiers, and measures p50/p99/mean latency and throughput over `BENCH_ITERS`
//!    (default `10_000`) runs.
//! 2. **Gate Q / Gate E Qualification (`--qualify`)**: Delegates to `workloads::run_qualification`
//!    for structural memory footprint profiling and W1–W6 multi-workload throughput/allocation
//!    telemetry using `BENCH_ITERS` (default `5_000`).
//!
//! # Compared Execution Tiers
//! - **Raw DFDL (Interpreted AST Engine)**: Full schema-driven `ParserEngine` and `UnparserEngine`
//!   constructing and serializing an allocated `InfosetDocument` tree.
//! - **Reusable `InfosetArena` (Direct Execution)**: Schema-driven parse/unparse operating over
//!   preallocated flat arena node pools and a reusable `VecByteSink` to avoid per-message heap
//!   allocations while preserving exact `InfosetDocument` parity.
//! - **Portable Binary Validator (Gate 7A)**: Zero-infoset-tree `PortableValidator` executing a
//!   compiled `ValidatorPlan` over fixed-layout binary messages (`512` bits for `fakeTDLTrack`).
//! - **Native Rust Codecs**: Hand-written zero-interpretation `FakeTdlMessage` and `FakeTdlFile`
//!   encoders/decoders serving as the theoretical lower-bound latency baseline.
//!
//! # Key Invariants
//! - All benchmark assets must pass exact byte-for-byte roundtrip checks, differential
//!   `InfosetArena`-to-`InfosetDocument` parity, and reference XML infoset validation before any
//!   timing loop runs.
//! - `PortableValidator` must both accept the golden `512`-bit Track payload and reject a
//!   single-byte `pointType` enumeration corruption at offset `42`.
//! - Heap allocation tracking via `CountingAlloc` is gated by `workloads::ALLOC_TRACKING` so
//!   untracked latency loops incur only a single relaxed atomic load per allocation.
//!
//! # Normative References
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Schema & Format Properties)
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (The DFDL Infoset)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Validation)
//! - [FakeTDL DFDL Schema](https://github.com/DFDLSchemas/faketdl)

#![deny(missing_docs)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::process::ExitCode;
use std::sync::atomic::Ordering;

/// Lock-free pass-through global allocator recording heap allocation counts and byte volume.
///
/// Wraps `std::alloc::System` and conditionally increments `workloads::ALLOC_COUNT` and
/// `workloads::ALLOC_BYTES` whenever `workloads::ALLOC_TRACKING` is `true`.
///
/// # Design Notes
/// - Uses `Ordering::Relaxed` on all counter updates because `workloads::with_alloc_tracking`
///   synchronizes the measurement window with `Ordering::SeqCst` fences around single-threaded
///   benchmark closures.
/// - Must remain non-allocating itself (no `format!`, `Vec`, or locking that allocates) so
///   tracking hooks never re-enter `GlobalAlloc` recursively.
/// - Deallocations (`dealloc`) are forwarded directly without decrementing counters so callers
///   observe total cumulative allocation pressure rather than net live bytes.
struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    /// Allocates memory via the system allocator and records the request when tracking is enabled.
    ///
    /// # Arguments
    /// - `layout`: Size (bytes, non-zero) and alignment requirements for the requested heap block.
    ///
    /// # Returns
    /// Pointer to the newly allocated uninitialized block, or null if the system allocator fails.
    ///
    /// # Safety
    /// Caller must uphold the `GlobalAlloc::alloc` contract (non-zero size in `layout`).
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Fast-path gate: skip counter updates during untimed or latency-only benchmark loops.
        if dfdl_benchmark::workloads::ALLOC_TRACKING.load(Ordering::Relaxed) {
            dfdl_benchmark::workloads::ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            dfdl_benchmark::workloads::ALLOC_BYTES
                .fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        // SAFETY: Delegates directly to `System::alloc` with the caller-validated `layout`.
        unsafe { System.alloc(layout) }
    }

    /// Releases previously allocated memory back to the system allocator.
    ///
    /// Cumulative allocation counters are intentionally left unchanged on deallocation so
    /// total churn per operation remains observable.
    ///
    /// # Arguments
    /// - `ptr`: Block pointer previously returned by `alloc`, `alloc_zeroed`, or `realloc`.
    /// - `layout`: Exact `Layout` that was used when the block at `ptr` was allocated.
    ///
    /// # Safety
    /// `ptr` must have been allocated by this allocator with the matching `layout`.
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` and `layout` are guaranteed valid by the `GlobalAlloc::dealloc` contract.
        unsafe { System.dealloc(ptr, layout) }
    }

    /// Allocates zero-initialized memory via the system allocator and records it when tracking.
    ///
    /// # Arguments
    /// - `layout`: Size (bytes, non-zero) and alignment requirements for the zero-filled block.
    ///
    /// # Returns
    /// Pointer to the newly allocated zero-initialized block, or null on allocation failure.
    ///
    /// # Safety
    /// Caller must uphold the `GlobalAlloc::alloc_zeroed` contract (non-zero size in `layout`).
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // Record zeroed allocations alongside `alloc` so `Vec`/buffer growth is fully accounted.
        if dfdl_benchmark::workloads::ALLOC_TRACKING.load(Ordering::Relaxed) {
            dfdl_benchmark::workloads::ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            dfdl_benchmark::workloads::ALLOC_BYTES
                .fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        // SAFETY: Delegates directly to `System::alloc_zeroed` with the caller's `layout`.
        unsafe { System.alloc_zeroed(layout) }
    }

    /// Reallocates an existing block via the system allocator and records `new_size` when tracking.
    ///
    /// Records `new_size` (rather than the delta `new_size - layout.size()`) to reflect total
    /// requested allocation volume across buffer growth steps.
    ///
    /// # Arguments
    /// - `ptr`: Pointer to the previously allocated block to resize.
    /// - `layout`: Original `Layout` of the existing allocation at `ptr`.
    /// - `new_size`: Target block size in bytes (non-zero per `GlobalAlloc::realloc` rules).
    ///
    /// # Returns
    /// Pointer to the resized block (possibly relocated), or null if reallocation fails.
    ///
    /// # Safety
    /// `ptr`, `layout`, and `new_size` must satisfy the `GlobalAlloc::realloc` preconditions.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // Track the full `new_size` requested on growth/shrink while `ALLOC_TRACKING` is active.
        if dfdl_benchmark::workloads::ALLOC_TRACKING.load(Ordering::Relaxed) {
            dfdl_benchmark::workloads::ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            dfdl_benchmark::workloads::ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        }
        // SAFETY: Delegates directly to `System::realloc` with the caller-validated arguments.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Process-wide global allocator instance wiring `CountingAlloc` into all Rust heap activity.
#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

use dfdl_benchmark::{
    benchmark_fallible_op, benchmark_op, compile_faketdl_schema, data, format_benchmark_table,
    format_comparison_table, parse_faketdl, roundtrip_faketdl, unparse_faketdl, validate_infoset,
    workloads, FakeTdlFile, FakeTdlMessage,
};
use dfdl_schema::SchemaCompiler;
use dfdl_validator::{PortableValidator, ValidatorConfig, ValidatorPlan};

/// Self-contained 64-byte (`512`-bit) FakeTDL Track DFDL schema for `PortableValidator` (Gate 7A).
///
/// Mirrors the fixed binary wire layout of `test_msg_01.dat` without external schema imports so
/// `SchemaCompiler` and `ValidatorPlan::compile` can lower the schema into a pure fixed-offset
/// validation plan (`BackendProfile::PortableBinaryValidator`).
///
/// # Wire Layout (64 bytes, Big-Endian, Byte-Aligned)
/// - `msgType` (1B, offset 0): `xs:unsignedByte` with `fixed="84"` (`'T'`, checked).
/// - `source` (5B, offset 1): US-ASCII `xs:string` (`dfdl:lengthKind="explicit"`).
/// - `sendTime` (3B, offset 6): `xs:hexBinary` timestamp.
/// - `mustAck` (1B, offset 9): `xs:boolean` (`0`/`1` binary representation).
/// - `messageID` (4B, offset 10), `sourceLat`/`sourceLon` (4B IEEE floats, offsets 14..22),
///   `sourceElev` (2B signed, offset 22).
/// - `trackNum` (5B, offset 24), `time` (3B, offset 29), `lat`/`lon` (4B floats, offsets 32..40),
///   `elev` (2B signed, offset 40).
/// - `pointType` (1B, offset 42): `PointTypeEnum` (`"S"`, `"W"`, or `"E"`, checked).
/// - `quality` (1B, offset 43): `QualityEnum` (`"E"` or `"A"`, checked).
/// - `course`/`speed` (2B unsigned each, offsets 44..48) and `padding` (16B `xs:hexBinary`, offsets 48..64).
///
/// # Validation Semantics
/// Fixed-value and enumeration facets (`msgType`, `pointType`, `quality`) are actively checked
/// during validation, while unconstrained fixed-width scalar/hex fields are skip-checked via
/// constant bit-offset advances so `PortableValidator` avoids constructing an infoset tree.
///
/// # Normative References
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (`dfdl:lengthKind="explicit"`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Binary Integers)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Floats)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary Booleans)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:enumeration`, `fixed`)
const VALIDATOR_FAKETDL_TRACK_XSD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
           xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:annotation>
        <xs:appinfo source="http://www.ogf.org/dfdl/">
            <dfdl:format representation="binary" byteOrder="bigEndian" bitOrder="mostSignificantBitFirst"
                         alignment="1" alignmentUnits="bytes" leadingSkip="0" trailingSkip="0"
                         initiator="" terminator="" separator="" fillByte="%#r00;"
                         sequenceKind="ordered" initiatedContent="no" floating="no"
                         encoding="US-ASCII" encodingErrorPolicy="error" ignoreCase="no"
                         outputNewLine="%LF;" textBidi="no" textPadKind="none" textTrimKind="none"
                         truncateSpecifiedLengthString="no" escapeSchemeRef=""
                         lengthUnits="bytes" binaryNumberRep="binary" binaryNumberCheckPolicy="lax"
                         binaryFloatRep="ieee" binaryBooleanFalseRep="0" binaryBooleanTrueRep="1"
                         lengthKind="implicit"/>
        </xs:appinfo>
    </xs:annotation>
    <xs:simpleType name="PointTypeEnum">
        <xs:restriction base="xs:string">
            <xs:enumeration value="S"/>
            <xs:enumeration value="W"/>
            <xs:enumeration value="E"/>
        </xs:restriction>
    </xs:simpleType>
    <xs:simpleType name="QualityEnum">
        <xs:restriction base="xs:string">
            <xs:enumeration value="E"/>
            <xs:enumeration value="A"/>
        </xs:restriction>
    </xs:simpleType>
    <xs:element name="fakeTDLTrack">
        <xs:complexType>
            <xs:sequence>
                <xs:element name="msgType" type="xs:unsignedByte" fixed="84"/>
                <xs:element name="source" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
                <xs:element name="sendTime" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3"/>
                <xs:element name="mustAck" type="xs:boolean" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="messageID" type="xs:unsignedInt"/>
                <xs:element name="sourceLat" type="xs:float"/>
                <xs:element name="sourceLon" type="xs:float"/>
                <xs:element name="sourceElev" type="xs:short"/>
                <xs:element name="trackNum" type="xs:string" dfdl:lengthKind="explicit" dfdl:length="5"/>
                <xs:element name="time" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="3"/>
                <xs:element name="lat" type="xs:float"/>
                <xs:element name="lon" type="xs:float"/>
                <xs:element name="elev" type="xs:short"/>
                <xs:element name="pointType" type="PointTypeEnum" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="quality" type="QualityEnum" dfdl:lengthKind="explicit" dfdl:length="1"/>
                <xs:element name="course" type="xs:unsignedShort"/>
                <xs:element name="speed" type="xs:unsignedShort"/>
                <xs:element name="padding" type="xs:hexBinary" dfdl:lengthKind="explicit" dfdl:length="16"/>
            </xs:sequence>
        </xs:complexType>
    </xs:element>
</xs:schema>"#;

/// Orchestrates the CLI benchmark workflow, returning a descriptive error on any failure.
///
/// # Execution Modes & Environment Variables
/// - If `--qualify` is present in `std::env::args()`, runs `workloads::run_qualification` with
///   `warmup = 500` and `BENCH_ITERS` (parsed as `usize`, defaulting to `5_000`) and exits early.
/// - Otherwise executes the FakeTDL benchmark pipeline with `warmup = 1_000` and `BENCH_ITERS`
///   (parsed as `usize`, defaulting to `10_000`):
///   1. **Stage `[1/5]`**: Compile `fakeTDL` (64B single frame) and `fakeTDLFile` (192B batch)
///      schemas via `compile_faketdl_schema`.
///   2. **Stage `[2/5]`**: Verify byte-identical roundtrips, `InfosetArena`-to-`InfosetDocument`
///      differential parity, and reference XML infosets across Raw DFDL, `InfosetArena`, Native
///      Rust codecs, and `PortableValidator` (including a negative mutation check at byte `42`).
///   3. **Stage `[3/5]` & `[3b/5]`**: Benchmark Raw DFDL (`ParserEngine`/`UnparserEngine`) and
///      reusable `InfosetArena` direct parse, unparse, and roundtrip on 64B Track and 192B
///      Multi-msg inputs.
///   4. **Stage `[4/5]`**: Benchmark `PortableValidator` (`512`-bit zero-tree validation) and
///      Native Rust encode/decode/roundtrip baselines.
///   5. **Stage `[5/5]`**: Print formatted latency/throughput tables and pairwise Raw-DFDL speedup
///      ratios against `InfosetArena`, `PortableValidator`, and Native Rust codecs.
///
/// # Returns
/// `Ok(())` once schema compilation, correctness verification, benchmarking, and table output
/// complete cleanly (or once `workloads::run_qualification` finishes in `--qualify` mode).
///
/// # Errors
/// Returns `Err(String)` if `--qualify` fails, schema compilation fails, any roundtrip or
/// `InfosetArena` differential parity or XML infoset validation check fails, `PortableValidator`
/// fails either the positive `512`-bit check or negative `pointType` rejection check, or any
/// fallible benchmark closure returns an error.
///
/// # Normative References
/// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Infoset Validation)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Explicit Length)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) (Validation Semantics)
fn run() -> Result<(), String> {
    // Mode switch: `--qualify` runs Gate Q/E structural footprint and W1–W6 workload profiling.
    if std::env::args().any(|a| a == "--qualify") {
        // Gate Q/E uses a shorter 500-iteration warmup across the 6 multi-workload scenarios.
        let warmup = 500;
        // Fall back to 5,000 iterations if BENCH_ITERS is unset or cannot be parsed as `usize`.
        let iterations = std::env::var("BENCH_ITERS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5_000);
        // Delegate directly to `workloads::run_qualification` and bypass the FakeTDL-only pipeline.
        return workloads::run_qualification(warmup, iterations);
    }

    // Print banner for the default FakeTDL 3-tier latency comparison pipeline.
    println!("================================================================================");
    println!("                   AI-DFDL Tactical Messaging Latency Benchmark                  ");
    println!("                   Assets: OpenDFDL & DFDLSchemas / fakeTDL                     ");
    println!("================================================================================\n");

    // Stage [1/5]: Compile both root variants (`fakeTDL` 64B message and `fakeTDLFile` 192B batch).
    println!("[1/5] Compiling FakeTDL schemas...");
    let t0 = std::time::Instant::now();
    // Root element `fakeTDL` represents a single tactical data link message frame.
    let msg_schema =
        compile_faketdl_schema("fakeTDL").map_err(|e| format!("compile 'fakeTDL': {e}"))?;
    // Root element `fakeTDLFile` represents a sequence of concatenated FakeTDL messages.
    let file_schema =
        compile_faketdl_schema("fakeTDLFile").map_err(|e| format!("compile 'fakeTDLFile': {e}"))?;
    // Report combined AST compilation time in milliseconds.
    println!(
        "      Compiled AST schemas in {:.2} ms\n",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    // Stage [2/5]: Correctness gate — verify byte-identical roundtrips and XML infoset fidelity
    // across every engine tier before recording any timing numbers.
    println!("[2/5] Validating data roundtrips and reference XML infosets...");

    // Validate test_msg_01 (Raw DFDL): 64-byte single Track message roundtrip + XML infoset match.
    let (msg_doc, msg_bytes) = roundtrip_faketdl(&msg_schema, data::TEST_MSG_01_DAT)
        .map_err(|e| format!("roundtrip test_msg_01: {e}"))?;
    // Enforce exact wire-level fidelity between original binary input and re-unparsed bytes.
    if msg_bytes.as_slice() != data::TEST_MSG_01_DAT {
        return Err(String::from("test_msg_01 binary roundtrip mismatch"));
    }
    // Enforce DFDL Infoset equivalence against the canonical OpenDFDL reference XML document.
    validate_infoset(&msg_doc, data::TEST_MSG_01_XML)
        .map_err(|e| format!("test_msg_01 XML infoset validation: {e}"))?;
    println!("  [PASS] Raw DFDL: test_msg_01.dat (64B Track) roundtrip & XML verified");

    // Validate test_file_01 (Raw DFDL): 192-byte multi-message file (Track, Identity, Ack).
    let (file_doc, file_bytes) = roundtrip_faketdl(&file_schema, data::TEST_FILE_01_DAT)
        .map_err(|e| format!("roundtrip test_file_01: {e}"))?;
    // Verify multi-message sequence serialization reproduces all 192 input bytes identically.
    if file_bytes.as_slice() != data::TEST_FILE_01_DAT {
        return Err(String::from("test_file_01 binary roundtrip mismatch"));
    }
    // Compare multi-message infoset tree against the reference multi-message XML output.
    validate_infoset(&file_doc, data::TEST_FILE_01_XML)
        .map_err(|e| format!("test_file_01 XML infoset validation: {e}"))?;
    println!("  [PASS] Raw DFDL: test_file_01.dat (192B Multi-msg) roundtrip & XML verified");

    // Pre-allocate reusable `InfosetArena` pools and output sink sized to avoid growth during
    // verification and timed benchmark runs (`64` nodes / `512`B text for single 64B Track;
    // `256` nodes / `2048`B text for 192B 3-message file).
    let mut msg_arena = dfdl_core::infoset::InfosetArena::with_capacity(64, 512);
    let mut file_arena = dfdl_core::infoset::InfosetArena::with_capacity(256, 2048);
    let mut arena_sink = dfdl_core::io::VecByteSink::with_capacity(256);

    // Run direct arena parse+unparse on the 64-byte Track message and reset/overwrite `arena_sink`.
    dfdl_benchmark::roundtrip_faketdl_arena(
        &msg_schema,
        data::TEST_MSG_01_DAT,
        &mut msg_arena,
        &mut arena_sink,
    )
    .map_err(|e| format!("arena roundtrip test_msg_01: {e}"))?;
    // Verify the arena unparser emits the exact 64 input bytes bit-for-bit.
    if arena_sink.as_slice() != data::TEST_MSG_01_DAT {
        return Err(String::from(
            "InfosetArena test_msg_01 binary roundtrip mismatch",
        ));
    }
    // Materialize an `InfosetDocument` view from the populated arena to check structural parity.
    let msg_arena_doc = msg_arena
        .to_document()
        .map_err(|e| format!("msg_arena to_document: {e}"))?;
    // Differential parity gate: arena infoset tree must match the interpreted Raw DFDL tree.
    if msg_arena_doc != msg_doc {
        return Err(String::from(
            "InfosetArena test_msg_01 infoset parity mismatch",
        ));
    }

    // Repeat direct arena roundtrip verification on the 192-byte multi-message `fakeTDLFile`.
    dfdl_benchmark::roundtrip_faketdl_arena(
        &file_schema,
        data::TEST_FILE_01_DAT,
        &mut file_arena,
        &mut arena_sink,
    )
    .map_err(|e| format!("arena roundtrip test_file_01: {e}"))?;
    // Verify all 192 serialized bytes match `TEST_FILE_01_DAT` verbatim.
    if arena_sink.as_slice() != data::TEST_FILE_01_DAT {
        return Err(String::from(
            "InfosetArena test_file_01 binary roundtrip mismatch",
        ));
    }
    // Materialize the 3-record `InfosetDocument` from `file_arena` for differential comparison.
    let file_arena_doc = file_arena
        .to_document()
        .map_err(|e| format!("file_arena to_document: {e}"))?;
    // Confirm the arena-backed parser produces the exact same multi-record tree as Raw DFDL.
    if file_arena_doc != file_doc {
        return Err(String::from(
            "InfosetArena test_file_01 infoset parity mismatch",
        ));
    }
    println!("  [PASS] InfosetArena: test_msg_01.dat (64B) & test_file_01.dat (192B) direct parity verified");

    // Validate Native Rust codec parity on the 64-byte single-message asset.
    let native_msg = FakeTdlMessage::decode(data::TEST_MSG_01_DAT)
        .map_err(|e| format!("native test_msg_01: {e}"))?;
    // Confirm hand-written encoder reproduces the 64-byte Track wire representation verbatim.
    if native_msg.encode().as_slice() != data::TEST_MSG_01_DAT {
        return Err(String::from("native test_msg_01 binary mismatch"));
    }

    // Validate Native Rust codec parity on the 192-byte three-message batch asset.
    let native_file = FakeTdlFile::decode(data::TEST_FILE_01_DAT)
        .map_err(|e| format!("native test_file_01: {e}"))?;
    // Confirm hand-written multi-message encoder reproduces all 192 wire bytes verbatim.
    if native_file.encode().as_slice() != data::TEST_FILE_01_DAT {
        return Err(String::from("native test_file_01 binary mismatch"));
    }

    // Compile and verify Portable Binary Validator (Gate 7A) on exact 64-byte Track layout.
    let val_schema = SchemaCompiler::new()
        .compile_str(VALIDATOR_FAKETDL_TRACK_XSD)
        .map_err(|e| format!("compile validator Track schema: {e}"))?;
    // Lower the compiled Semantic IR into a fixed-offset `ValidatorPlan` or fail on capability gap.
    let val_plan = ValidatorPlan::compile(&val_schema).map_err(|rep| {
        format!(
            "validator capability rejected schema: {:?}",
            rep.first_reason()
        )
    })?;
    // Capture checked vs skip-checked field counts to confirm plan pruning in diagnostic output.
    let val_skipped = val_plan.skipped_field_count();
    let val_checked = val_plan.checked_field_count();
    // Instantiate reusable validator runtime with default issue caps and preallocated slots.
    let mut portable_validator = PortableValidator::new(val_plan, ValidatorConfig::default());
    // Positive check: valid 64-byte Track payload must pass and consume exactly 512 bits.
    let val_ok = portable_validator.validate(data::TEST_MSG_01_DAT);
    // Reject partial reads or unexpected validation errors on the golden Track message.
    if !val_ok.is_valid || val_ok.consumed_bits != 512 {
        return Err(format!(
            "PortableValidator validation mismatch on test_msg_01: valid={}, consumed_bits={}",
            val_ok.is_valid, val_ok.consumed_bits
        ));
    }
    // Negative check: corrupt `pointType` (offset 42) from valid {'S','W','E'} to 'Z' and assert rejection.
    let mut bad_track = [0u8; 64];
    bad_track.copy_from_slice(data::TEST_MSG_01_DAT);
    bad_track[42] = b'Z'; // Invalid pointType enumeration byte
                          // Confirm the validator flags the out-of-enumeration `PointTypeEnum` byte as invalid.
    if portable_validator.validate(&bad_track).is_valid {
        return Err(String::from(
            "PortableValidator failed to reject invalid pointType byte",
        ));
    }
    // Compile and verify IPS v2 Protocol Inspector directly on the REAL upstream `fakeTDL` (64B)
    // and `fakeTDLFile` (192B multi-message with track + identity + dynamic ack/ackID/count) schemas.
    let ips_msg_plan = ValidatorPlan::compile_protocol_inspector(&msg_schema)
        .map_err(|rep| format!("IPS v2 rejected upstream fakeTDL: {:?}", rep.first_reason()))?;
    let ips_file_plan = ValidatorPlan::compile_protocol_inspector(&file_schema).map_err(|rep| {
        format!(
            "IPS v2 rejected upstream fakeTDLFile: {:?}",
            rep.first_reason()
        )
    })?;
    let mut ips_msg = PortableValidator::new(ips_msg_plan, ValidatorConfig::default());
    let mut ips_file = PortableValidator::new(ips_file_plan, ValidatorConfig::default());
    // Warm up regex scratch buffers once before checking zero-alloc steady-state behavior.
    let ips_msg_ok = ips_msg.validate(data::TEST_MSG_01_DAT);
    if !ips_msg_ok.is_valid || ips_msg_ok.consumed_bits != 512 || ips_msg_ok.issues_count != 0 {
        return Err(format!(
            "IPS v2 fakeTDL validation mismatch: valid={}, consumed={}, issues={}, err={:?}",
            ips_msg_ok.is_valid,
            ips_msg_ok.consumed_bits,
            ips_msg_ok.issues_count,
            ips_msg_ok.processing_error
        ));
    }
    let ips_file_ok = ips_file.validate(data::TEST_FILE_01_DAT);
    if !ips_file_ok.is_valid || ips_file_ok.consumed_bits != 1536 || ips_file_ok.issues_count != 0 {
        return Err(format!(
            "IPS v2 fakeTDLFile validation mismatch: valid={}, consumed={}, issues={}, err={:?}",
            ips_file_ok.is_valid,
            ips_file_ok.consumed_bits,
            ips_file_ok.issues_count,
            ips_file_ok.processing_error
        ));
    }
    // Verify 0 heap allocations / 0 bytes in steady state on both upstream schemas.
    let (msg_steady, msg_allocs, msg_bytes) =
        workloads::with_alloc_tracking(|| ips_msg.validate(data::TEST_MSG_01_DAT));
    let (file_steady, file_allocs, file_bytes) =
        workloads::with_alloc_tracking(|| ips_file.validate(data::TEST_FILE_01_DAT));
    if !msg_steady.is_valid || msg_allocs != 0 || msg_bytes != 0 {
        return Err(format!(
            "IPS v2 fakeTDL steady-state alloc regression: valid={}, allocs={msg_allocs}, bytes={msg_bytes}",
            msg_steady.is_valid
        ));
    }
    if !file_steady.is_valid || file_allocs != 0 || file_bytes != 0 {
        return Err(format!(
            "IPS v2 fakeTDLFile steady-state alloc regression: valid={}, allocs={file_allocs}, bytes={file_bytes}",
            file_steady.is_valid
        ));
    }
    // Negative checks on upstream fakeTDL (bad initiator, bad pointType, bad BCD sendTime, bad ack count).
    let mut bad_init = [0u8; 64];
    bad_init.copy_from_slice(data::TEST_MSG_01_DAT);
    bad_init[0] = b'Z';
    if ips_msg.validate(&bad_init).processing_error.map(|e| e.kind)
        != Some(dfdl_validator::ProcessingFailureKind::NoMatchingChoiceBranch)
    {
        return Err(String::from(
            "IPS v2 fakeTDL failed to reject bad initiator byte",
        ));
    }
    if ips_msg.validate(&bad_track).is_valid {
        return Err(String::from(
            "IPS v2 fakeTDL failed to reject invalid pointType byte",
        ));
    }
    let mut bad_bcd = [0u8; 64];
    bad_bcd.copy_from_slice(data::TEST_MSG_01_DAT);
    bad_bcd[7] = 0x69; // invalid BCD minute
    if ips_msg.validate(&bad_bcd).processing_error.map(|e| e.kind)
        != Some(dfdl_validator::ProcessingFailureKind::InvalidBcdCalendar)
    {
        return Err(String::from(
            "IPS v2 fakeTDL failed to reject invalid BCD minute",
        ));
    }
    // Corrupt ack count in message 3 (offset 128 + 14 = 142, u16 BE = 1 -> 13 > maxOccurs=12).
    let mut bad_ack = data::TEST_FILE_01_DAT.to_vec();
    if let Some(slot) = bad_ack.get_mut(143) {
        *slot = 13;
    }
    if ips_file.validate(&bad_ack).is_valid {
        return Err(String::from(
            "IPS v2 fakeTDLFile failed to reject ack count=13 (> maxOccurs=12)",
        ));
    }
    println!(
        "  [PASS] Protocol Inspector v2: upstream fakeTDL (64B) & fakeTDLFile (192B) verified (0 alloc)"
    );
    println!(
        "  [PASS] Portable Validator: 64B Track verified ({val_checked} checked, {val_skipped} skip-checked fields)"
    );
    println!("  [PASS] Native Rust Codec: byte-identical verification on all test assets\n");

    // Configure warmup and timed iteration counts; default to 10,000 if BENCH_ITERS is unset/invalid.
    let warmup = 1_000;
    let iterations = std::env::var("BENCH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000);

    // Stage [3/5]: Measure Raw DFDL interpreted AST engine across parse, unparse, and roundtrip.
    println!("[3/5] Running Raw DFDL (Interpreted AST) benchmarks ({warmup} warmup, {iterations} iters)...");
    // 64B Track: binary -> InfosetDocument via `ParserEngine`.
    let b_raw_msg_parse =
        benchmark_fallible_op("Raw DFDL parse (64B Track)", 64, warmup, iterations, || {
            parse_faketdl(&msg_schema, data::TEST_MSG_01_DAT)
        })?;

    // 64B Track: validated `InfosetDocument` -> binary via `UnparserEngine`.
    let b_raw_msg_unparse = benchmark_fallible_op(
        "Raw DFDL unparse (64B Track)",
        64,
        warmup,
        iterations,
        || unparse_faketdl(&msg_schema, &msg_doc),
    )?;

    // 64B Track: end-to-end parse + unparse latency.
    let b_raw_msg_rt = benchmark_fallible_op(
        "Raw DFDL roundtrip (64B Track)",
        64,
        warmup,
        iterations,
        || roundtrip_faketdl(&msg_schema, data::TEST_MSG_01_DAT),
    )?;

    // 192B Multi-message file: binary -> InfosetDocument across all 3 records.
    let b_raw_file_parse = benchmark_fallible_op(
        "Raw DFDLFile parse (192B Multi)",
        192,
        warmup,
        iterations,
        || parse_faketdl(&file_schema, data::TEST_FILE_01_DAT),
    )?;

    // 192B Multi-message file: `InfosetDocument` -> binary across all 3 records.
    let b_raw_file_unparse = benchmark_fallible_op(
        "Raw DFDLFile unparse (192B Multi)",
        192,
        warmup,
        iterations,
        || unparse_faketdl(&file_schema, &file_doc),
    )?;

    // 192B Multi-message file: end-to-end parse + unparse latency.
    let b_raw_file_rt = benchmark_fallible_op(
        "Raw DFDLFile roundtrip (192B Multi)",
        192,
        warmup,
        iterations,
        || roundtrip_faketdl(&file_schema, data::TEST_FILE_01_DAT),
    )?;

    // Stage [3b/5]: Measure Reusable `InfosetArena` direct parse/unparse/roundtrip across 64B and 192B.
    // Unlike Raw DFDL, `msg_arena`, `file_arena`, and `arena_sink` are cleared and reused in-place
    // on every iteration to isolate schema execution speed from heap allocator overhead.
    println!("\n[3b/5] Running Reusable InfosetArena Direct Execution benchmarks ({warmup} warmup, {iterations} iters)...");
    // 64B Track: binary -> reusable `InfosetArena` pool (parse only).
    let b_arena_msg_parse = benchmark_fallible_op(
        "InfosetArena parse (64B Track)",
        64,
        warmup,
        iterations,
        || dfdl_benchmark::parse_faketdl_arena(&msg_schema, data::TEST_MSG_01_DAT, &mut msg_arena),
    )?;
    // 64B Track: pre-populated `msg_arena` -> reusable `arena_sink` (unparse only).
    let b_arena_msg_unparse = benchmark_fallible_op(
        "InfosetArena unparse (64B Track)",
        64,
        warmup,
        iterations,
        || dfdl_benchmark::unparse_faketdl_arena(&msg_schema, &msg_arena, &mut arena_sink),
    )?;
    // 64B Track: end-to-end arena parse + arena unparse latency.
    let b_arena_msg_rt = benchmark_fallible_op(
        "InfosetArena roundtrip (64B Track)",
        64,
        warmup,
        iterations,
        || {
            dfdl_benchmark::roundtrip_faketdl_arena(
                &msg_schema,
                data::TEST_MSG_01_DAT,
                &mut msg_arena,
                &mut arena_sink,
            )
        },
    )?;
    // 192B Multi-message file: binary -> reusable `file_arena` across all 3 records.
    let b_arena_file_parse = benchmark_fallible_op(
        "InfosetArena File parse (192B Multi)",
        192,
        warmup,
        iterations,
        || {
            dfdl_benchmark::parse_faketdl_arena(
                &file_schema,
                data::TEST_FILE_01_DAT,
                &mut file_arena,
            )
        },
    )?;
    // 192B Multi-message file: pre-populated `file_arena` -> reusable `arena_sink`.
    let b_arena_file_unparse = benchmark_fallible_op(
        "InfosetArena File unparse (192B Multi)",
        192,
        warmup,
        iterations,
        || dfdl_benchmark::unparse_faketdl_arena(&file_schema, &file_arena, &mut arena_sink),
    )?;
    // 192B Multi-message file: end-to-end arena parse + arena unparse latency.
    let b_arena_file_rt = benchmark_fallible_op(
        "InfosetArena File roundtrip (192B Multi)",
        192,
        warmup,
        iterations,
        || {
            dfdl_benchmark::roundtrip_faketdl_arena(
                &file_schema,
                data::TEST_FILE_01_DAT,
                &mut file_arena,
                &mut arena_sink,
            )
        },
    )?;

    // Stage [4/5]: Measure PortableValidator (zero infoset tree) and hand-written Native Rust codecs.
    println!("\n[4/5] Running Portable Validator & Native Rust Codec benchmarks ({warmup} warmup, {iterations} iters)...");
    // 64B Track: reusable zero-infoset-tree validation pass over 512 bits.
    let b_val_msg = benchmark_fallible_op(
        "Portable Validator (64B Track)",
        64,
        warmup,
        iterations,
        || {
            // Re-assert `is_valid` each iteration so regressions inside the timed loop fail loudly.
            let outcome = portable_validator.validate(data::TEST_MSG_01_DAT);
            if outcome.is_valid {
                Ok(outcome)
            } else {
                Err("PortableValidator returned invalid on TEST_MSG_01_DAT")
            }
        },
    )?;

    // IPS v2 on real upstream `fakeTDL` (64B Track) and `fakeTDLFile` (192B Multi-msg).
    let b_ips_msg =
        benchmark_fallible_op("IPS v2 fakeTDL (64B Track)", 64, warmup, iterations, || {
            let outcome = ips_msg.validate(data::TEST_MSG_01_DAT);
            if outcome.is_valid {
                Ok(outcome)
            } else {
                Err("IPS v2 fakeTDL returned invalid on TEST_MSG_01_DAT")
            }
        })?;
    let b_ips_file = benchmark_fallible_op(
        "IPS v2 fakeTDLFile (192B Multi)",
        192,
        warmup,
        iterations,
        || {
            let outcome = ips_file.validate(data::TEST_FILE_01_DAT);
            if outcome.is_valid {
                Ok(outcome)
            } else {
                Err("IPS v2 fakeTDLFile returned invalid on TEST_FILE_01_DAT")
            }
        },
    )?;

    // 64B Track: hand-written native Rust struct decoding.
    let b_native_msg_decode =
        benchmark_fallible_op("Native decode (64B Track)", 64, warmup, iterations, || {
            FakeTdlMessage::decode(data::TEST_MSG_01_DAT)
        })?;

    // `FakeTdlMessage::encode` is infallible, so benchmark via `benchmark_op`.
    let b_native_msg_encode =
        benchmark_op("Native encode (64B Track)", 64, warmup, iterations, || {
            native_msg.encode()
        });

    // 64B Track: native decode + re-encode roundtrip baseline.
    let b_native_msg_rt = benchmark_fallible_op(
        "Native roundtrip (64B Track)",
        64,
        warmup,
        iterations,
        || FakeTdlMessage::decode(data::TEST_MSG_01_DAT).map(|msg| msg.encode()),
    )?;

    // 192B Multi-message file: hand-written native Rust file decoding.
    let b_native_file_decode = benchmark_fallible_op(
        "NativeFile decode (192B Multi)",
        192,
        warmup,
        iterations,
        || FakeTdlFile::decode(data::TEST_FILE_01_DAT),
    )?;

    // `FakeTdlFile::encode` is infallible, so benchmark via `benchmark_op`.
    let b_native_file_encode = benchmark_op(
        "NativeFile encode (192B Multi)",
        192,
        warmup,
        iterations,
        || native_file.encode(),
    );

    // 192B Multi-message file: native decode + re-encode roundtrip baseline.
    let b_native_file_rt = benchmark_fallible_op(
        "NativeFile roundtrip (192B Multi)",
        192,
        warmup,
        iterations,
        || FakeTdlFile::decode(data::TEST_FILE_01_DAT).map(|file| file.encode()),
    )?;

    // Stage [5/5]: Emit formatted per-tier results and pairwise Raw-vs-Fast-Path comparison tables.
    println!("\n[5/5] Benchmark Results & Performance Gap Summary:\n");

    // Table 1: Interpreted Raw DFDL engine metrics (latency percentiles and MB/s throughput).
    println!("--- Raw DFDL (Interpreted AST Engine) Performance ---");
    let raw_results = [
        b_raw_msg_parse.clone(),
        b_raw_msg_unparse.clone(),
        b_raw_msg_rt.clone(),
        b_raw_file_parse.clone(),
        b_raw_file_unparse.clone(),
        b_raw_file_rt.clone(),
    ];
    print!("{}", format_benchmark_table(&raw_results));

    // Table 1b: Reusable `InfosetArena` direct zero-alloc engine metrics.
    println!("\n--- Reusable InfosetArena Direct Execution Performance ---");
    let arena_results = [
        b_arena_msg_parse.clone(),
        b_arena_msg_unparse.clone(),
        b_arena_msg_rt.clone(),
        b_arena_file_parse.clone(),
        b_arena_file_unparse.clone(),
        b_arena_file_rt.clone(),
    ];
    print!("{}", format_benchmark_table(&arena_results));

    // Table 2: Gate 7A Portable Binary Validator & IPS v2 metrics.
    println!("\n--- Portable Binary Validator & IPS v2 Performance (Zero Infoset Tree) ---");
    let val_results = [b_val_msg.clone(), b_ips_msg.clone(), b_ips_file.clone()];
    print!("{}", format_benchmark_table(&val_results));

    // Table 3: Hand-written Native Rust codec baseline metrics.
    println!("\n--- Native Rust Codec Performance ---");
    let native_results = [
        b_native_msg_decode.clone(),
        b_native_msg_encode.clone(),
        b_native_msg_rt.clone(),
        b_native_file_decode.clone(),
        b_native_file_encode.clone(),
        b_native_file_rt.clone(),
    ];
    print!("{}", format_benchmark_table(&native_results));

    // Table 4: Pairwise speedup comparison mapping Raw DFDL baselines (left) against
    // PortableValidator, Native Rust, and Reusable InfosetArena targets (right).
    println!("\n--- Performance Gap Comparison (Raw DFDL vs Portable Validator / Native Rust) ---");
    let comparison_pairs = [
        // Raw AST parse vs zero-infoset Gate 7A validation on 64B Track.
        ("Parse -> Portable Validator", &b_raw_msg_parse, &b_val_msg),
        // Raw AST vs hand-written Native Rust codecs (64B single Track and 192B 3-record File).
        (
            "Parse / Decode (64B Track)",
            &b_raw_msg_parse,
            &b_native_msg_decode,
        ),
        (
            "Unparse / Encode (64B Track)",
            &b_raw_msg_unparse,
            &b_native_msg_encode,
        ),
        ("Roundtrip (64B Track)", &b_raw_msg_rt, &b_native_msg_rt),
        (
            "File Parse / Decode (192B)",
            &b_raw_file_parse,
            &b_native_file_decode,
        ),
        (
            "File Unparse / Encode (192B)",
            &b_raw_file_unparse,
            &b_native_file_encode,
        ),
        ("File Roundtrip (192B)", &b_raw_file_rt, &b_native_file_rt),
        // Raw AST vs reusable `InfosetArena` direct execution across 64B and 192B workloads.
        (
            "Arena Parse / Raw (64B Track)",
            &b_raw_msg_parse,
            &b_arena_msg_parse,
        ),
        (
            "Arena Unparse / Raw (64B Track)",
            &b_raw_msg_unparse,
            &b_arena_msg_unparse,
        ),
        (
            "Arena Roundtrip / Raw (64B Track)",
            &b_raw_msg_rt,
            &b_arena_msg_rt,
        ),
        (
            "Arena File Parse / Raw (192B)",
            &b_raw_file_parse,
            &b_arena_file_parse,
        ),
        (
            "Arena File Unparse / Raw (192B)",
            &b_raw_file_unparse,
            &b_arena_file_unparse,
        ),
        (
            "Arena File Roundtrip / Raw (192B)",
            &b_raw_file_rt,
            &b_arena_file_rt,
        ),
    ];
    print!("{}", format_comparison_table(&comparison_pairs));

    // Confirm all 5 stages completed without validation mismatches or timing failures.
    println!("\nLatency testing, comparison, and data validation completed successfully.");
    Ok(())
}

/// Binary entry point delegating execution to `run` and mapping errors to `ExitCode::FAILURE`.
///
/// Prints any error returned by `run` to `stderr` prefixed with `"Benchmark failed: "` and
/// exits with `ExitCode::FAILURE`; otherwise returns `ExitCode::SUCCESS`.
///
/// # Returns
/// `ExitCode::SUCCESS` (`0`) on clean completion, or `ExitCode::FAILURE` (`1`) when `run` fails.
fn main() -> ExitCode {
    // Surface validation or benchmark failures cleanly to stderr with non-zero exit status.
    if let Err(err) = run() {
        eprintln!("Benchmark failed: {err}");
        return ExitCode::FAILURE;
    }
    // All validation checks and benchmark stages completed cleanly.
    ExitCode::SUCCESS
}
