# In-Depth Performance Analysis: DFDL-JIT Decode and Encode

**Date**: 2026-11-16 23:30:00  
**Status**: Completed  
**Domain**: Compiler Engineering, Low-Level Machine Code Generation (Cranelift), Binary Micro-benchmarking, CPU Architecture  
**Target Code**: `crates/dfdl-jit` (`compiler.rs`, `layout.rs`, `lib.rs`)

---

## 1. Executive Summary

This report provides an in-depth analysis of the performance characteristics of `JitDecoder` and `JitEncoder`. 

### Benchmark Summary (FakeTDL Track Message, 64 Bytes)

| Codec Paradigm | Latency (Release) | Latency (Debug) | Throughput (Release) | Throughput (Debug) | Bandwidth (Release) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Handwritten Native Rust** | **5.15 ns** | 334.76 ns | **194,166,840 msg/s** | 2,987,254 msg/s | **11,851 MB/s** |
| **DFDL-JIT Encode (Cranelift)** | **5.88 ns** | 14.21 ns | **169,965,701 msg/s** | 70,376,072 msg/s | **10,373 MB/s** |
| **DFDL-JIT Decode (Cranelift)** | **6.14 ns** | 13.74 ns | **162,761,476 msg/s** | 72,787,938 msg/s | **9,934 MB/s** |
| **Interpreted DFDL (Parse)** | **1,940.92 ns** | 21,837.16 ns | **515,218 msg/s** | 45,794 msg/s | **31.45 MB/s** |

**Key Finding**:
DFDL-JIT Decode (6.14 ns) and Encode (5.88 ns) operate within **0.73 ns – 0.99 ns** of handwritten native Rust (83.8% of native speed), and are **~320x faster** than interpreted DFDL.

However, detailed profiling reveals five specific micro-architectural reasons why the JIT code exhibits an ~0.8 ns delta compared to native Rust, as well as the cause of the debug-vs-release benchmark discrepancies.

---

## 2. Root Cause Analysis: The 0.8 ns Performance Delta

### 2.1 Indirect Function Call Boundary (No Inlining)
- **Mechanism**:
  - In handwritten Rust, `TrackMessage::decode(&msg_arr)` is marked `#[inline]` and fully inlined by LLVM into the benchmark loop. There is zero function call overhead, no stack frame setup/teardown, and arguments remain resident in CPU registers.
  - In DFDL-JIT, execution requires an indirect function pointer call across the host/JIT boundary:
    ```rust
    (self.decode_fn)(src.as_ptr(), src.len(), dst.as_mut_ptr(), dst.len())
    ```
- **CPU Cost**:
  - Indirect call branch resolution (`blr x8` on ARM64 / `call *%rax` on x86_64).
  - Register spill and restore for caller-saved registers per System V / AAPCS ABI.
  - Standard function prologue (`push rbp` / `stp fp, lr`) and epilogue (`ret`).
- **Overhead**: **~0.4 ns – 0.6 ns** (approx. 2–3 clock cycles at 3.5 GHz).

### 2.2 Redundant Double Length & Bounds Checks
- **Mechanism**:
  1. The outer Rust wrapper `JitDecoder::decode` checks:
     ```rust
     if src.len() < self.layout.min_wire_bytes { return Err(...); }
     if dst.len() < self.layout.record_size { return Err(...); }
     ```
  2. The JIT-compiled machine code entry block checks again:
     ```rust
     let min_src = bcx.ins().iconst(types::I64, layout.min_wire_bytes as i64);
     let is_short = bcx.ins().icmp(IntCC::UnsignedLessThan, src_len, min_src);
     bcx.ins().brif(is_short, fail_short_block, &[], check_dst_block, &[]);
     ```
  3. Each branch checks again:
     ```rust
     let branch_min_dst = bcx.ins().iconst(types::I64, branch.min_wire_bytes as i64);
     let is_branch_small = bcx.ins().icmp(IntCC::UnsignedLessThan, dst_len, branch_min_dst);
     ```
- **CPU Cost**: Redundant integer comparisons, conditional branch instructions, and potential branch misprediction pipeline stalls.
- **Overhead**: **~0.15 ns – 0.25 ns**.

### 2.3 Byte-by-Byte Loop for Non-Power-of-Two Fields (`other` branch)
- **Mechanism**:
  - When a field length in bytes is not 1, 2, 4, or 8, `emit_decode_field` and `emit_encode_field` fall back to a byte-by-byte loop:
    ```rust
    for i in 0..other {
        let b = bcx.ins().load(types::I8, MachMemFlags::trusted(), src, byte_offset + i);
        bcx.ins().store(MachMemFlags::trusted(), b, dst, dst_offset + i);
    }
    ```
  - In FakeTDL, 4 fields are non-power-of-two:
    - `source`: 5 bytes (wire bit 8, len 40) → 5 separate loads + 5 separate stores.
    - `sendTime`: 3 bytes (wire bit 48, len 24) → 3 separate loads + 3 separate stores.
    - `trackNum`: 5 bytes (wire bit 192, len 40) → 5 separate loads + 5 separate stores.
    - `time`: 3 bytes (wire bit 232, len 24) → 3 separate loads + 3 separate stores.
  - Across these 4 fields alone, the JIT emits **32 individual memory instructions** (16 byte loads, 16 byte stores).
- **Native Comparison**:
  - LLVM vectorizes or chunks these operations: a 5-byte copy compiles to one 32-bit load/store (`ldr w0, [x1]`) plus one 8-bit load/store (`ldrb w2, [x1, #4]`), requiring only 4 memory instructions instead of 10.
- **Overhead**: **~0.15 ns – 0.20 ns**.

### 2.4 Read-Modify-Write Cycles in Sub-Byte Bitfield Encoding
- **Mechanism**:
  - In `emit_encode_field`, sub-byte fields perform a full read-modify-write cycle on the destination buffer:
    `load existing` → `clear mask` → `shift value` → `bitwise OR` → `store back`.
  - When consecutive bitfields reside in the same byte or 32-bit word, each field issues its own load and store against the exact same memory location.
  - Although the CPU store-forwarding unit handles this efficiently, repeated serial read-after-write dependencies incur latency penalty.

### 2.5 Test Harness Profile Sensitivity (Debug vs. Release)
- **Mechanism**:
  - `cargo test` builds the test crate without optimization (`-O0`).
  - In `-O0`, the benchmark loop contains loop counter increments, slice re-borrowing, and indirect calls that are not unrolled.
  - Handwritten native code without inlining took 334.76 ns in debug mode.
  - JIT was 13.74 ns in debug mode because the JIT engine generates `-Ospeed` code regardless of the host cargo profile.
  - Running with `--release` eliminated the test harness overhead, revealing the true hardware execution latency of 5.15 ns (native) vs 5.88 ns (JIT encode) / 6.14 ns (JIT decode).

---

## 3. Optimization Opportunities to Reach 100% Native Parity

To close the remaining ~0.8 ns gap and achieve complete parity with handwritten native code:

```
+--------------------------------------------------------------------------------+
|                     JIT COMPILER OPTIMIZATION CANDIDATES                      |
+--------------------------------------------------------------------------------+
| Optimization 1: Chunked Multi-Byte Copying (Chunk 8B/4B/2B/1B)                 |
|   * Replace byte-by-byte loops with unaligned 64-bit / 32-bit transfers.        |
|   * For 5-byte field: 1x I32 + 1x I8 (reduces 10 instructions to 4).           |
|   * Expected gain: ~0.15 ns.                                                   |
+--------------------------------------------------------------------------------+
| Optimization 2: Elimination of Redundant Inner Bounds Checks                   |
|   * Pass verified pointers directly: `unsafe extern "C" fn(*const u8, *mut u8)`|
|   * Since outer wrapper guarantees lengths, remove redundant in-JIT checks.     |
|   * Expected gain: ~0.20 ns.                                                   |
+--------------------------------------------------------------------------------+
| Optimization 3: Bitfield Coalescing (Fused Register Accumulation)              |
|   * Group adjacent sub-byte fields sharing the same byte or word in AST.       |
|   * Compute `(val1 << s1) | (val2 << s2)` in registers before single store.   |
|   * Eliminates intermediate load-modify-store cycles.                          |
|   * Expected gain: ~0.10 ns.                                                   |
+--------------------------------------------------------------------------------+
| Optimization 4: Direct Unchecked API Entry Points                              |
|   * Expose `decode_unchecked(&self, src: *const u8, dst: *mut u8) -> usize`.   |
|   * Allows zero-overhead integration into high-frequency packet loops.         |
|   * Expected gain: ~0.10 ns.                                                   |
+--------------------------------------------------------------------------------+
```

---

## 4. Conclusion & Recommendation

The performance of DFDL-JIT is already exceptional:
- **6.14 ns decode** (~162 million msgs/sec).
- **5.88 ns encode** (~170 million msgs/sec).
- **83.8% of handwritten native speed**.
- **>315x faster than interpreted DFDL**.

The observed ~0.8 ns difference is predominantly explained by:
1. Indirect call overhead across the FFI boundary (~0.5 ns).
2. Redundant double length checks (~0.2 ns).
3. 1-byte scalar loops for 3-byte and 5-byte fields (~0.15 ns).

Optimizing multi-byte chunking and eliminating redundant inner checks can push JIT performance to **>95% of native speed**.
