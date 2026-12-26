# AI-DFDL Bytecode Instruction Sets & Operands

This document specifies every bytecode instruction set, operator, operand layout, bit-packing convention, side-table, and backend lowering contract in AI-DFDL.

---

## 1. Overview & Compilation Pipeline

AI-DFDL compiles DFDL schemas through HIR and SIR (`SemanticSchema`) into four distinct, purpose-built instruction layers:

| Instruction Layer | Primary Source | Instruction Type | Stride / Size | Crate Safety | Execution Backends |
|---|---|---|---|---|---|
| **Linear Bytecode Plan** (parse & unparse) | [bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/bytecode.rs) | `ParseOp` (23 ops), `UnparseOp` (18 ops) | Rust enum tape (`Box<[Op]>`) | `#![no_std]`, `#![forbid(unsafe_code)]` | Safe VM (`dfdl-parser`, `dfdl-unparser`) & Cranelift JIT (`dfdl-jit` `JitLinearCodec`) |
| **Fused Aligned Binary Sub-ISA** | [bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/bytecode.rs), [sequence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/sequence.rs) | `FusedAlignedOp` + `AlignedScalarOp` (27 ops) | **`16 B`** (`#[repr(C)]`, 8 / 128 B line) | `#![no_std]`, `#![forbid(unsafe_code)]` | Safe direct loop & Cranelift native codegen (`dfdl-jit`) |
| **DFDL Expression Bytecode** | [expr_plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/expr_plan.rs) | `ExprOp` (32 ops) inside `BoundExprOp` | Rust enum tape (`max_stack <= 64`) | `#![no_std]`, `#![forbid(unsafe_code)]` | Safe stack VM (`dfdl-expression::vm`) |
| **Portable Validator Bytecode** | [bytecode_vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/bytecode_vm.rs), [plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/plan.rs) | `ValidatorBytecodeOp` + `VmOp` (15 opcodes) | **`16 B`** (`#[repr(C)]`, 8 / 128 B line) | `#![no_std]`, `#![forbid(unsafe_code)]` | Pure safe Rust VM (no JIT / no Cranelift) |

```mermaid
flowchart LR
    XSD["XSD / DFDL Schema"] --> HIR["HIR (dfdl-hir)"]
    HIR --> SIR["SIR: SemanticSchema (dfdl-sir)"]

    SIR --> LBP["LinearBytecodePlan (ParseOp / UnparseOp)"]
    SIR --> FAO["FusedAlignedOp (16 B) + AlignedScalarOp"]
    SIR --> EP["BoundExprOp / ExprProgram (ExprOp)"]
    SIR --> VP["ValidatorPlan (ValidatorOp)"]

    LBP --> PVM["Safe Bytecode VM (dfdl-parser / dfdl-unparser)"]
    FAO --> PVM
    LBP --> JIT["Cranelift JitLinearCodec (dfdl-jit, native)"]
    FAO --> JIT

    EP --> EVM["Expression Stack VM (dfdl-expression)"]
    VP --> VBC["ValidatorBytecode (16 B VmOp)"]
    VBC --> VVM["Portable Validator VM (dfdl-validator, no JIT)"]
```

---

## 2. Linear Bytecode Plan (`dfdl-sir::semantic::bytecode`)

Source: [crates/dfdl-sir/src/semantic/bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/bytecode.rs)

### 2.1 VM Resource Bounds & Direct-Root Bypass

| Constant | Value | Purpose |
|---|---:|---|
| `MAX_BYTECODE_VM_FRAMES` | `8` | Maximum nested complex element frames (`EnterComplex` / `ExitComplex`). |
| `MAX_BYTECODE_VM_LOOPS` | `4` | Maximum nested array loop frames (`Loop*Begin` / `LoopEnd`). |
| `MAX_BYTECODE_VM_POUS` | `4` | Maximum nested speculative Point-of-Uncertainty checkpoints (`PushPoU` / `PopPoU`). |

When an entire schema lowers to `[EnterComplex, RunFixedBinarySeq, ExitComplex, Halt]`, `LinearBytecodePlan::direct_fixed_root` stores a `DirectFixedRootPlan` so both the safe VM and `JitLinearCodec` bypass the frame stack completely:

| Field | Type | Description |
|---|---|---|
| `root_term_id` | `NodeId` | Root complex element schema term. |
| `root_qname_idx` | `u16` | Index into `LinearBytecodePlan::qnames`. |
| `seq_term_id` | `NodeId` | Fused fixed-binary sequence term directly under root. |
| `name_table_idx` | `u16` | Index into `fixed_seq_name_ids` and `fixed_seq_fused_ops`. |
| `align_bits` | `u16` | Root entry alignment in bits (`>= 1`). |
| `bit_order` | `BitOrder` | Effective root bitstream bit order. |

### 2.2 `ParseOp` Instruction Set (23 Operators)

Executed iteratively against `InfosetArena`. In `JitLinearCodec` ([crates/dfdl-jit/src/bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/bytecode.rs)), compilation requires `parse_eligible && unparse_eligible && !has_pous`; any unsupported opcode, non-ASCII byte, invalid boolean/BCD value, leftover input, or location-tracking request bails out with return code `-1` to the safe VM for canonical `DFDLError` diagnostics.

| Operator | Operands | Runtime Effect | `JitLinearCodec` |
|---|---|---|---|
| `EnterComplex` | `term_id: NodeId`, `qname_idx: u16`, `align_bits: u16`, `leading_skip_bits: u32`, `initiator: Option<StaticDelimId>`, `bit_order: BitOrder`, `expected_bits: Option<u32>` | Applies alignment/skip/initiator, pushes a complex `ArenaNode` and active frame (optional `FixedBits` limit). | Yes (MSB-first, byte-aligned, static ASCII initiator) |
| `ExitComplex` | `qname_idx: u16`, `trailing_skip_bits: u32` | Closes the active complex frame, restores outer limit, skips trailing bits. | Yes (byte-aligned trailing skip) |
| `ApplyFraming` | `align_bits: u16`, `skip_bits: u32`, `bit_order: BitOrder` | Applies non-element alignment, skip, and bit-order framing. | Yes (MSB-first, byte-aligned) |
| `ConsumeInitiator` | `term_id: NodeId`, `delim_id: StaticDelimId` | Matches and consumes a static initiator delimiter. | Yes (static ASCII literal) |
| `RunFixedBinarySeq` | `seq_term_id: NodeId`, `name_table_idx: u16` | Executes `fixed_seq_fused_ops[name_table_idx]` directly into `InfosetArena` with `ARENA_FLAG_CHILDREN_CONTIGUOUS`. | Yes (direct check on `AlignedScalarOp`, no `semantic_term` reach-back) |
| `ParseSimpleElement` | `term_id: NodeId`, `qname_idx: u16` | Parses one direct-arena-eligible simple element occurrence. | Yes (`classify_simple_term` scalars) |
| `ChoiceLookAhead` | `choice_term_id: NodeId`, `table_idx: u16` | Dispatches a `dfdlx:lookAhead`-keyed `xs:choice` via `lookahead_tables[table_idx]`. | Yes (inline dispatch) |
| `LoopFixedBegin` | `count: u32`, `end_pc: u32` | Starts a fixed-count loop (`0..count`); jumps to `end_pc` if `count == 0`. | Yes |
| `LoopExprBegin` | `term_id: NodeId`, `end_pc: u32` | Evaluates `occursCount` expression (`occursCountKind="expression"`). | Yes (`../sibling` count path) |
| `LoopDotPatternBegin` | `term_id: NodeId`, `min_occurs: u32`, `max_occurs: Option<u32>`, `end_pc: u32` | Starts a `testPattern="."` repeating complex element loop. | Yes (enforces `min_occurs` / `max_occurs`) |
| `LoopEnd` | `begin_pc: u32` | Decrements / re-checks innermost loop and jumps back to `begin_pc` while occurrences remain. | Yes |
| `ParseDelimitedScalar` | `term_id: NodeId`, `qname_idx: u16`, `kind: BytecodeDelimScalarKind`, `stop_byte: u8`, `has_stop_byte: bool`, `stop_on_nl: bool`, `allow_eof: bool` | Parses one delimited scalar field (e.g., CSV) directly into `InfosetArena`. | Bailout (`-1` → safe VM) |
| `ConsumeByte` | `byte: u8` | Consumes one static 7-bit ASCII byte (separator or terminator). | Bailout (`-1` → safe VM) |
| `ConsumeNl` | `can_be_missing: bool` | Consumes `%NL;` (`\r\n`, `\n`, or `\r`), allowing EOF when `can_be_missing` is `true`. | Bailout (`-1` → safe VM) |
| `EvalInputValueCalc` | `term_id: NodeId`, `qname_idx: u16`, `expr_id: ExprId`, `simple_type: DfdlSimpleType` | Evaluates `dfdl:inputValueCalc` and coerces into `simple_type` directly on `InfosetArena`. | Bailout (`-1` → safe VM) |
| `ParseDynLenString` | `term_id: NodeId`, `qname_idx: u16`, `length_expr_id: ExprId`, `encoding: EncodingKind`, `replace_invalid: bool` | Evaluates dynamic byte length and decodes `xs:string` directly into `InfosetArena`. | Bailout (`-1` → safe VM) |
| `PushPoU` | `fail_pc: u32` | Pushes a speculative Point-of-Uncertainty checkpoint jumping to `fail_pc` on recoverable error. | Excluded (`has_pous == true` disables JIT) |
| `EvalDiscriminator` | `expr_id: ExprId` | Evaluates a discriminator expression; marks active PoU resolved on truthy EBV. | Excluded (`has_pous == true` disables JIT) |
| `PopPoU` | *(none)* | Pops and commits the innermost PoU checkpoint. | Excluded (`has_pous == true` disables JIT) |
| `FailChoice` | `choice_term_id: NodeId` | Raises a `Parse` error when all speculative `xs:choice` branches fail. | Excluded (`has_pous == true` disables JIT) |
| `Jump` | `target: u32` | Unconditional jump to bytecode PC `target`. | Yes |
| `CallGeneral` | `term_id: NodeId` | Hybrid escape delegating an ineligible subtree to `ParserEngine`. | Bailout (`-1` → safe VM) |
| `Halt` | *(none)* | Terminates parse bytecode execution cleanly. | Yes |

### 2.3 `UnparseOp` Instruction Set (18 Operators)

| Operator | Operands | Runtime Effect | `JitLinearCodec` |
|---|---|---|---|
| `EnterComplex` | `term_id: NodeId`, `qname_idx: u16`, `align_bits: u16`, `leading_skip_bits: u32`, `fill_byte: u8`, `initiator: Option<StaticDelimId>`, `bit_order: BitOrder`, `expected_bits: Option<u32>` | Matches complex `ArenaNode`, writes alignment/skip fill and initiator, enters children (using contiguous slice fast path when `ARENA_FLAG_CHILDREN_CONTIGUOUS` is set). | Yes (MSB-first, byte-aligned, static ASCII initiator) |
| `ExitComplex` | `qname_idx: u16`, `trailing_skip_bits: u32`, `fill_byte: u8` | Verifies child exhaustion, pads `FixedBits` remainder and trailing skip with `fill_byte`, pops frame. | Yes (byte-aligned) |
| `ApplyFraming` | `align_bits: u16`, `skip_bits: u32`, `fill_byte: u8`, `bit_order: BitOrder` | Emits alignment and skip fill bytes outside element boundaries. | Yes (MSB-first, byte-aligned) |
| `WriteInitiator` | `term_id: NodeId`, `delim_id: StaticDelimId` | Writes a static initiator delimiter. | Yes (static ASCII literal) |
| `RunFixedBinarySeq` | `seq_term_id: NodeId`, `name_table_idx: u16` | Encodes `fixed_seq_fused_ops[name_table_idx]` directly from contiguous `ArenaNode` slice. | Yes (requires contiguous slice + folded tag/name guard) |
| `UnparseSimpleElement` | `term_id: NodeId`, `qname_idx: u16` | Encodes one direct-arena-eligible simple element occurrence (supports `fn:count(../item)` OVC in JIT). | Yes (`classify_simple_term` scalars) |
| `ChoiceSelect` | `choice_term_id: NodeId`, `table_idx: u16` | Selects branch PC via `unparse_choice_tables[table_idx]`. | Yes (inline `qname_idx` dispatch) |
| `LoopFixedBegin` | `count: u32`, `min_occurs: u32`, `max_occurs: Option<u32>`, `term_id: NodeId`, `end_pc: u32` | Begins fixed-count unparse loop over `count` occurrences. | Yes |
| `LoopArenaCountBegin` | `term_id: NodeId`, `qname_idx: u16`, `min_occurs: u32`, `max_occurs: Option<u32>`, `is_expr_array: bool`, `end_pc: u32` | Loops while active arena frame has matching `qname_idx` children (supports `occursCountKind="expression"` arrays, GFD.240 §16.1.4). | Yes |
| `LoopEnd` | `begin_pc: u32` | Continues innermost unparse loop back to `begin_pc` while occurrences remain. | Yes |
| `UnparseDelimitedScalar` | `term_id: NodeId`, `qname_idx: u16`, `kind: BytecodeDelimScalarKind` | Encodes one delimited scalar field directly from `InfosetArena`. | Bailout (`-1` → safe VM) |
| `WriteByte` | `byte: u8` | Writes one static ASCII byte (separator or terminator). | Bailout (`-1` → safe VM) |
| `WriteNl` | `output_nl: BytecodeNewLine` | Writes pre-resolved `%NL;` sequence (`Lf` = `\n`, `CrLf` = `\r\n`, `Cr` = `\r`). | Bailout (`-1` → safe VM) |
| `SkipInputValueCalc` | `qname_idx: u16` | Consumes an optional `dfdl:inputValueCalc` node without emitting wire bits (GFD.240 §17.1). | Bailout (`-1` → safe VM) |
| `UnparseDynLenString` | `term_id: NodeId`, `qname_idx: u16`, `length_expr_id: ExprId`, `encoding: EncodingKind`, `replace_invalid: bool`, `fill_byte: u8` | Encodes dynamic explicit-byte-length `xs:string`, padding shortfall with `fill_byte`. | Bailout (`-1` → safe VM) |
| `Jump` | `target: u32` | Unconditional jump to bytecode PC `target`. | Yes |
| `CallGeneral` | `term_id: NodeId` | Hybrid escape delegating an ineligible subtree to `UnparserEngine`. | Bailout (`-1` → safe VM) |
| `Halt` | *(none)* | Terminates unparse bytecode execution cleanly. | Yes |

### 2.4 Helper Operand Enums & `LinearBytecodePlan` Side-Tables

- **`BytecodeDelimScalarKind`:**
  - `String { encoding: EncodingKind, replace_invalid: bool }` — unescaped delimited `xs:string`, no trim/pad.
  - `TextInt { simple_type: DfdlSimpleType, encoding: EncodingKind, lax: bool, grouping_size: u8, grouping_sep: u8 }` — base-10 text integer (`xs:byte`..`xs:unsignedLong`).
- **`BytecodeNewLine`:** `Lf` (`\n`), `CrLf` (`\r\n`), `Cr` (`\r`).
- **`LinearBytecodePlan` side-tables & metadata:**
  - `qnames: Arc<[QName]>` — shared name table bound once per `InfosetArena` (`Arc::ptr_eq` reuse, zero atomic traffic on warm runs).
  - `fixed_seq_name_ids: Box<[Box<[u32]>]>` — pre-interned `qnames` indices aligned to `fb.steps`.
  - `fixed_seq_fused_ops: Box<[Box<[FusedAlignedOp]>]>` — 16-byte fused aligned scalar steps (empty when ineligible).
  - `lookahead_tables: Box<[BytecodeLookAheadTable]>` — each entry carries `BytecodeLookAheadEntry { branch_id: NodeId, target_pc: u32 }` plus a self-contained `spec: Option<BytecodeLookAheadSpec>` (`lookahead: CompiledLookAheadDispatch`, `key_ranges: Box<[ChoiceKeyRange]>`) so `dfdl-parser`'s VM and `dfdl-jit` dispatch without `semantic_term(choice_term_id)` lookups.
  - `unparse_choice_tables: Box<[BytecodeUnparseChoiceTable]>` — each entry is `BytecodeUnparseChoiceEntry { branch_id: NodeId, target_pc: u32, first_qname_idx: Option<u16> }`.
  - `loop_expr_specs: Box<[BytecodeLoopExprSpec]>` — sorted by `term_id`, carrying `min_occurs`, `max_occurs`, `occurs_count_kind`, `sibling_count_qname_idx`, and `ovc_count_sibling_qname_idx` so `dfdl-jit` skips repeated `expr_plan` walks.
  - `simple_byte_sizes: Box<[(NodeId, u32, u32)]>` — sorted `(term_id, slab_bytes, wire_bytes)` estimates for `ParseOp::ParseSimpleElement` operands.
  - Shared static framing helper: [`crates/dfdl-sir/src/semantic/static_layout.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/static_layout.rs) (`apply_static_alignment`, `check_static_bit_order_change`, `static_explicit_or_implicit_bit_width`) reused by both `dfdl-validator` and `dfdl-jit`.
  - Depth bounds: `max_parse_frame_depth`, `max_parse_loop_depth`, `max_unparse_frame_depth`, `max_unparse_loop_depth` (`u8`).
  - Flags: `has_general_calls`, `has_pous`, `parse_eligible`, `unparse_eligible` (`bool`).

---

## 3. Fused Aligned Binary Sub-ISA (`FusedAlignedOp` & `AlignedScalarOp`)

Sources: [crates/dfdl-sir/src/semantic/bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/bytecode.rs), [crates/dfdl-sir/src/semantic/sequence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/sequence.rs)

### 3.1 `#[repr(C)] FusedAlignedOp` (16 Bytes)

Replaces the legacy 10-byte `AlignedFixedOp { byte_offset: u16, byte_len: u16, repeat_count: u16, op: AlignedScalarOp }` plus a separate `name_ids[i]` lookup so every step indexes with a single `lsl #4` shift (8 ops per `128 B` cache line):

| Offset | Field | Type | Size | Meaning |
|---:|---|---|---:|---|
| `0` | `name_id` | `u32` | `4 B` | Pre-interned `LinearBytecodePlan::qnames` index. |
| `4` | `step_bytes` | `u32` | `4 B` | Total wire bytes for this step (`byte_len * repeat_count`). |
| `8` | `byte_len` | `u16` | `2 B` | Wire byte width per occurrence (`>= 1`). |
| `10` | `repeat_count` | `u16` | `2 B` | Exact occurrence count (`>= 1`). |
| `12` | `op` | `AlignedScalarOp` | `4 B` | Pre-specialized scalar decode/encode tag and payload. |

### 3.2 `AlignedScalarOp` Variants (27 Operators)

Both `size_of::<AlignedScalarOp>() == 4` and `size_of::<FusedAlignedOp>() == 16` are enforced by compile-time assertions. Standalone `SimpleElement` classification (`classify_aligned_simple_term`) and static ASCII initiator lookup (`static_ascii_initiator_bytes`) live in [crates/dfdl-sir/src/semantic/bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/bytecode.rs) and are reused directly by `dfdl-jit` (no local `resolve_jit_fused_ops` or `classify_simple_term`).

| Variant | Payload Fields | Wire Type / Endianness | `JitLinearCodec` Notes |
|---|---|---|---|
| `U8` / `I8` | *(none)* | `xs:unsignedByte` / `xs:byte` (1 B) | Direct `ldrb`/`strb`. |
| `U16Be` / `U16Le` | *(none)* | `xs:unsignedShort` (2 B BE / LE) | Unaligned load/store + `bswap` if opposite host endian. |
| `I16Be` / `I16Le` | *(none)* | `xs:short` (2 B BE / LE) | Unaligned load/store + `bswap`. |
| `U32Be` / `U32Le` | *(none)* | `xs:unsignedInt` (4 B BE / LE) | Running pointers + hoisted header constants in `repeat_count > 1` loops. |
| `I32Be` / `I32Le` | *(none)* | `xs:int` (4 B BE / LE) | Same as `U32*`. |
| `U64Be` / `U64Le` | *(none)* | `xs:unsignedLong` (8 B BE / LE) | Unaligned 64-bit load/store + `bswap`. |
| `I64Be` / `I64Le` | *(none)* | `xs:long` (8 B BE / LE) | Same as `U64*`. |
| `F32Be` / `F32Le` | *(none)* | IEEE-754 `xs:float` (4 B BE / LE) | Bit-preserving `I32` load/store + `bswap`. |
| `F64Be` / `F64Le` | *(none)* | IEEE-754 `xs:double` (8 B BE / LE) | Bit-preserving `I64` load/store + `bswap`. |
| `BoolU8` | `true_rep: u8`, `false_rep: u8` | 1 B binary `xs:boolean` | Exact match check; bails out (`-1`) on any other byte. |
| `BoolGeneral` | *(none)* | Multi-byte / wide binary boolean fallback | Bails out (`-1`) to safe VM. |
| `AsciiPlain` | `replace_invalid: bool` | Fixed-length ASCII (no trim/pad) | Bitwise-OR `0x80` check; bails out on non-ASCII. |
| `AsciiTrimRight` | `trim_pad: u8`, `pad: u8`, `replace_invalid: bool` | Left/none-justified fixed-length ASCII | Right-trims `trim_pad` on parse; right-pads `pad` on unparse. |
| `AsciiPadRight` | `pad: u8`, `replace_invalid: bool` | Left/none-justified fixed-length ASCII (e.g., FakeTDL `pad = 'X'`) | No parse trim; right-pads `pad` on unparse. Handled inline in safe VM & JIT. |
| `AsciiTrimOnly` | `trim_pad: u8`, `replace_invalid: bool` | Left/none-justified fixed-length ASCII | Right-trims `trim_pad` on parse; no unparse pad. Handled inline in safe VM & JIT. |
| `AsciiGeneral` | *(none)* | General fixed-length ASCII fallback (right/center justification) | Bails out (`-1`) to safe cold handler. |
| `BcdTimeHms` | `hour12: bool` | 3 B strict packed-BCD `xs:time` (`HHmmss` / `hhmmss`) | Validates nibbles `0..=9` and ranges (`01..=12` for 12h, `00..=23` for 24h, `00..=59` min/sec). |
| `BcdGeneral` | `calendar_id: CalendarPlanId` | General strict packed-BCD calendar fallback | Bails out (`-1`) to safe VM. |

### 3.3 Target `#[repr(C)] ArenaNode` ABI (56 Bytes)

Locked by compile-time `size_of` / `offset_of!` assertions in both [crates/dfdl-infoset/src/arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-infoset/src/arena.rs) and [crates/dfdl-jit/src/bytecode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/bytecode.rs):

| Offset | Field | Type | Notes |
|---:|---|---|---|
| `0..32` | `state` | `ArenaElementState` (`#[repr(C, u8)]`) | Discriminant at `0`: `Value=0`, `Empty=1`, `Nil=2`, `NoValue=3`, `Absent=4`. `ArenaValue` (`24 B`) tag at `8`, payload at `16`. |
| `32..36` | `parent` | `u32` | `ARENA_NONE = u32::MAX` for root. |
| `36..40` | `first_child` | `u32` | Packed with `parent` in one 64-bit LE store by `emit_store_leaf_header`. |
| `40..44` | `last_child` | `u32` | `ARENA_NONE` on leaves. |
| `44..48` | `next_sibling` | `u32` | Packed with `last_child` in one 64-bit LE store. |
| `48..52` | `child_count` | `u32` | `0` on leaves. |
| `52..56` | `name_and_flags` | `u32` | Bits `0..24`: `ArenaNameId` (`0x00FF_FFFF`); bits `24..32`: flags (`bit 0` hidden, `bit 1` has nil attr, `bit 2` nil val, `bit 3` `ARENA_FLAG_CHILDREN_CONTIGUOUS`). Packed with `child_count` in one 64-bit LE store. |

`ArenaValue` discriminants (`#[repr(C, u8)]`, `24 B`): `String=0`, `Int=1`, `Long=2`, `Short=3`, `Byte=4`, `UnsignedLong=5`, `UnsignedInt=6`, `UnsignedShort=7`, `UnsignedByte=8`, `Boolean=9`, `Float=10`, `Double=11`, `HexBinary=12`, `DateTime=13`, `Date=14`, `Time=15`, `DateTimeRaw=16`, `DateRaw=17`, `TimeRaw=18`, `Decimal=19`.

---

## 4. DFDL Expression Bytecode (`dfdl-sir::semantic::expr_plan`)

Source: [crates/dfdl-sir/src/semantic/expr_plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/expr_plan.rs)

### 4.1 `BoundExprOp` Pre-Bound Fast-Path Tiers

Before emitting bytecode, Pass 3 classifies common expression shapes into zero-overhead `BoundExprOp` variants:

| Variant | Payload | Description |
|---|---|---|
| `Literal` | `DfdlValue` | Bare literal (e.g., `{ 4 }`, `{ 'UTF-8' }`). |
| `VarSlotLoad` | `VarSlot` | Pre-resolved O(1) variable reference. |
| `LookAheadU64` | `offset: usize`, `bits: usize`, `cast_to_string: bool` | Bounded constant `dfdlx:lookAhead(offset, bits)` (`bits <= 64`, `offset + bits <= 512`). |
| `SelfEqLiteral` | `DfdlValue` | `. = literal` or `literal = .` predicate with zero path resolution. |
| `Bytecode` | `Box<ExprProgram>` | General stack-VM bytecode program (arithmetic, branches, relative paths, queries, length functions). |

`ExprProgram` contains: `ops: Box<[ExprOp]>` (non-empty), `consts: Box<[DfdlValue]>`, `names: Box<[Box<str>]>`, and `max_stack: u16` (`<= 64`). `LengthFnUnits` encodes `Bits`, `Bytes`, or `Characters`.

### 4.2 `ExprOp` Stack-VM Instruction Set (32 Operators)

#### Loads & Node Queries

| Operator | Operands | Stack Effect | Semantics |
|---|---|---|---|
| `PushConst` | `idx: u16` | `→ val` | Pushes `consts[idx]`. |
| `LoadVar` | `slot: VarSlot` | `→ val` | Pushes pre-resolved variable slot. |
| `LoadSelf` | *(none)* | `→ val` | Pushes current context element value (`.`). |
| `LoadRelPath` | `up: u8`, `name_start: u16`, `step_count: u8` | `→ val` | Pushes value at `../^up/names[name_start..+step_count]`. |
| `CountRelPath` | `up: u8`, `name_start: u16`, `step_count: u8` | `→ Long` | Pushes `fn:count(...)` for relative path. |
| `ExistsRelPath` | `up: u8`, `name_start: u16`, `step_count: u8` | `→ Bool` | Pushes `fn:exists(...)` for relative path. |
| `EmptyRelPath` | `up: u8`, `name_start: u16`, `step_count: u8` | `→ Bool` | Pushes `fn:empty(...)` for relative path. |
| `ValueLengthRelPath` | `up: u8`, `name_start: u16`, `step_count: u8`, `units: LengthFnUnits` | `→ len` | Pushes `dfdl:valueLength(path, units)`. |
| `ContentLengthRelPath` | `up: u8`, `name_start: u16`, `step_count: u8`, `units: LengthFnUnits` | `→ len` | Pushes `dfdl:contentLength(path, units)`. |
| `LookAhead` | `offset: u16`, `bits: u8` | `→ uint` | Pushes `dfdlx:lookAhead(offset, bits)` (`bits <= 64`). |
| `OccursIndex` | *(none)* | `→ Long` | Pushes `dfdl:occursIndex()`. |

#### Unary & Binary Arithmetic

| Operator | Operands | Stack Effect | Semantics |
|---|---|---|---|
| `UnaryNeg` | *(none)* | `x → -x` | Unary arithmetic negation. |
| `UnaryNot` | *(none)* | `x → !x` | Logical negation (`fn:not(x)`). |
| `Add` | *(none)* | `lhs, rhs → lhs + rhs` | Addition. |
| `Sub` | *(none)* | `lhs, rhs → lhs - rhs` | Subtraction. |
| `Mul` | *(none)* | `lhs, rhs → lhs * rhs` | Multiplication. |
| `Div` | *(none)* | `lhs, rhs → lhs div rhs` | Floating/decimal division. |
| `Idiv` | *(none)* | `lhs, rhs → lhs idiv rhs` | Integer division. |
| `Mod` | *(none)* | `lhs, rhs → lhs mod rhs` | Remainder (`mod`). |

#### Comparisons, Casts & Control Flow

| Operator | Operands | Stack Effect | Semantics |
|---|---|---|---|
| `Eq` / `Ne` / `Lt` / `Le` / `Gt` / `Ge` | *(none)* | `lhs, rhs → Bool` | XPath value comparisons (`eq`, `ne`, `lt`, `le`, `gt`, `ge`). |
| `CastToString` | *(none)* | `x → String` | Casts top-of-stack to `xs:string`. |
| `CastToInt` | *(none)* | `x → Int` | Casts top-of-stack to `xs:int`. |
| `CastToLong` | *(none)* | `x → Long` | Casts top-of-stack to `xs:long`. |
| `CastToUnsignedInt` | *(none)* | `x → UInt` | Casts top-of-stack to `xs:unsignedInt`. |
| `CastToBoolean` | *(none)* | `x → Bool` | Casts top-of-stack to `xs:boolean` via EBV. |
| `JumpIfFalse` | `target: u16` | `cond →` | Pops `cond`; if XPath EBV is `false`, sets `pc = target`. |
| `Jump` | `target: u16` | `→` | Unconditionally sets `pc = target`. |

---

## 5. Portable Validator Bytecode (`dfdl-validator::bytecode_vm`)

Sources: [crates/dfdl-validator/src/bytecode_vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/bytecode_vm.rs), [crates/dfdl-validator/src/plan.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-validator/src/plan.rs)

`dfdl-validator` is **100% pure safe Rust** (`#![no_std]`, `#![forbid(unsafe_code)]`) with **no JIT**. High-level `ValidatorOp` nodes (`SkipCheckedBits`, `CheckScalar`, `FixedArrayLoop`, `TaggedChoice`) are lowered once at plan-compile time into a flat tape of 16-byte `ValidatorBytecodeOp` instructions.

### 5.1 Exact-Length Fast-Path Elisions

When `ValidatorPlan::exact_wire_bits == Some(bits)` is **byte-aligned** and **choice-free**:
- A single upfront `input.len() >= exact_bytes` check verifies bounds for the whole message (short inputs fall back coldly to `exec_ops` so `ProcessingFailure` still reports the exact first truncated field and bit offset).
- All `ValidatorOp::SkipCheckedBits` instructions are **elided completely**.
- All unconstrained, unretained IEEE-754 `Float32` / `Float64` checks are **elided completely** (every bit pattern is valid).
- Unsigned 64-bit integers with `fixed`, `enumeration`, `range`, or `rep_values` stay on `exec_ops` `i128` fallback (`FallbackOp`) so values above `i64::MAX` are never truncated.

### 5.2 `#[repr(C)] ValidatorBytecodeOp` Layout (16 Bytes)

| Offset | Field | Type | Size | Description |
|---:|---|---|---:|---|
| `0` | `op` | `u8` | `1 B` | Opcode tag (`VmOp as u8`, matched via `const OP_*` literals). |
| `1` | `aux` | `u8` | `1 B` | Width/endian/signed flags or inline ASCII enum count + flag. |
| `2` | `arg_u16` | `u16` | `2 B` | Secondary operand (e.g., byte length for `CheckAscii` / `Check*Fixed`). |
| `4` | `byte_off` | `u32` | `4 B` | 0-based byte offset in `input`, or table/op index for `FixedArrayCheck` / `FallbackOp`. |
| `8` | `term_id` | `u32` | `4 B` | Owning schema `NodeId.0` for diagnostics. |
| `12` | `payload` | `u32` | `4 B` | Inline immediate value, packed `(off, len)`, or side-table index. |

### 5.3 Bit-Field Encodings

#### `aux` Byte Flags (Integer / Float Ops)

| Bits | Constant | Meaning |
|---|---|---|
| `0..=1` | `INT_WIDTH_MASK = 0x03` | `INT_WIDTH_1 = 0` (1 B), `INT_WIDTH_2 = 1` (2 B), `INT_WIDTH_4 = 2` (4 B), `INT_WIDTH_8 = 3` (8 B). |
| `2` | `INT_BIG_ENDIAN = 1 << 2` | `1` = big-endian, `0` = little-endian. |
| `3` | `INT_SIGNED = 1 << 3` | `1` = signed two's complement, `0` = unsigned. |
| `4` | `INT_UNCONSTRAINED_ERROR_ASCII = 1 << 4` | On `CheckAsciiU8Enum4`: `1` raises `NonAsciiChar` processing error if byte `>= 0x80`. |
| `0..=2` | `aux & 0x07` | On `CheckAsciiU8Enum4`: inline enum value count (`1..=4`). |

#### `CheckBoolU8` `payload: u32` Packing

| Byte / Bit | Constant | Meaning |
|---|---|---|
| Byte 0 (`0..=7`) | `true_rep` | Wire byte value representing `true`. |
| Byte 1 (`8..=15`) | `false_rep` | Wire byte value representing `false`. |
| Byte 2, bit 0 (`16`) | `BOOL_HAS_TRUE_REP = 1 << 0` | `true_rep` is specified. |
| Byte 2, bit 1 (`17`) | `BOOL_HAS_FALSE_REP = 1 << 1` | `false_rep` is specified. |
| Byte 2, bit 2 (`18`) | `BOOL_HAS_FIXED = 1 << 2` | Element carries `xs:element/@fixed`. |
| Byte 2, bit 3 (`19`) | `BOOL_FIXED_VAL = 1 << 3` | Expected boolean value when `BOOL_HAS_FIXED` is set. |

### 5.4 `VmOp` Instruction Set (15 Opcodes)

Dispatched inside `exec_single_bc_op` (called from `exec_bytecode_exact`). Arms are ordered by telemetry hotness; `OP_HALT` returns `Ok(false)` directly inside the `match` to eliminate a separate pre-match branch per instruction.

| Code | `VmOp` / `const` Name | Operand Decoding | Side-Table | Effect / Error |
|---:|---|---|---|---|
| `0` | `CheckU8Fixed` (`OP_CHECK_U8_FIXED`) | `payload as u8` = expected byte | — | Records `FixedValue` issue if `input[byte_off] != payload`. |
| `1` | `CheckIntFixed` (`OP_CHECK_INT_FIXED`) | `aux` = int layout, `payload` = idx | `const_i64[payload]` | Records `FixedValue` issue on mismatch. |
| `2` | `CheckIntRange` (`OP_CHECK_INT_RANGE`) | `aux` = int layout, `payload` = idx | `ranges_i64[payload]` | Records `Facet` issue if outside `CompactI64Range`. |
| `3` | `CheckIntRepValues` (`OP_CHECK_INT_REP_VALUES`) | `aux` = int layout, `payload` = `lo \| (len << 16)` | `int_lists[lo..lo+len]` | Returns `Err(InvalidRepValue)` on miss (`dfdlx:repValues`). |
| `4` | `CheckIntEnum` (`OP_CHECK_INT_ENUM`) | `aux` = int layout, `payload` = `lo \| (len << 16)` | `int_lists[lo..lo+len]` | Records `Facet` issue on miss (`xs:enumeration`). |
| `5` | `CheckBoolU8` (`OP_CHECK_BOOL_U8`) | `payload` = packed `(true_rep, false_rep, flags)` | — | Returns `Err(InvalidBooleanRep)` on invalid byte; records `FixedValue` if fixed mismatch. |
| `6` | `CheckAscii` (`OP_CHECK_ASCII`) | `arg_u16` = byte length | — | Bitwise-OR `0x80` check for `len <= 8` (`is_ascii()` for longer); `Err(NonAsciiChar)` on failure. |
| `7` | `CheckAsciiU8Enum4` (`OP_CHECK_ASCII_U8_ENUM4`) | `aux` = `count \| err_flag`, `payload` = 4 LE ASCII bytes | *(none — inline!)* | Optional `NonAsciiChar` check + linear scan of `count` inline bytes; records `Facet` issue on miss. |
| `8` | `CheckBytesFixed` (`OP_CHECK_BYTES_FIXED`) | `arg_u16` = byte len, `payload` = idx | `byte_slices[payload]` → `const_bytes` | Records `FixedValue` issue if slice differs. |
| `9` | `CheckAsciiFixed` (`OP_CHECK_ASCII_FIXED`) | `arg_u16` = byte len, `payload` = idx | `byte_slices[payload]` → `const_bytes` | Same check path as `CheckBytesFixed`. |
| `10` | `CheckFloatRange` (`OP_CHECK_FLOAT_RANGE`) | `aux` = width/endian (`f32`/`f64`), `payload` = idx | `ranges_f64[payload]` | Rejects `NaN` and out-of-range values with `Facet` issue. |
| `11` | `RetainSlotInt` (`OP_RETAIN_SLOT_INT`) | `aux` = int layout, `payload` = `ValueSlotId.0` | — | Stores `CompactScalar::{Signed,Unsigned}` into runtime slot. |
| `12` | `FixedArrayCheck` (`OP_FIXED_ARRAY_CHECK`) | `byte_off` = spec idx | `array_specs[byte_off]` | Loops `0..count`, executing `elem_op` at `start_byte + i * stride_bytes`. |
| `13` | `FallbackOp` (`OP_FALLBACK_OP`) | `byte_off` = index into `plan.ops()` | `plan.ops()[byte_off]` | Delegates one op (e.g., `u64 > i64::MAX`, multi-byte enum, choice) to `exec_ops`. |
| `14` | `Halt` (`OP_HALT`) | *(none)* | — | Returns `Ok(false)` to terminate execution cleanly. |

### 5.5 `ValidatorBytecode` Side-Tables

| Field | Type | Description |
|---|---|---|
| `ops` | `Box<[ValidatorBytecodeOp]>` | Linear instruction tape terminated by `VmOp::Halt`. |
| `exact_bytes` | `Option<usize>` | Fixed byte length when choice-free and byte-aligned. |
| `const_i64` | `Box<[i64]>` | Constant pool for `CheckIntFixed`. |
| `ranges_i64` | `Box<[CompactI64Range]>` | `has_flags` bits: `1` = `min_inc`, `2` = `max_inc`, `4` = `min_exc`, `8` = `max_exc`. |
| `ranges_f64` | `Box<[ScalarRange]>` | Floating-point range descriptors for `CheckFloatRange`. |
| `int_lists` | `Box<[i64]>` | Packed integer lists indexed by `payload = lo \| (len << 16)`. |
| `const_bytes` / `byte_slices` | `Box<[u8]>` / `Box<[(u32, u32)]>` | Raw expected byte payloads for `CheckBytesFixed` / `CheckAsciiFixed`. |
| `array_specs` | `Box<[BytecodeArraySpec]>` | `{ start_byte: u32, stride_bytes: u32, count: u32, elem_op: ValidatorBytecodeOp }`. |
| `all_native` | `bool` | `true` when zero `FallbackOp` instructions were emitted. |

### 5.6 Worked Example: FakeTDL 64B Track (`6 × 16 B = 96 B`)

For `fakeTDL` Track ([fakeTDLType.dfdl.xsd](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-benchmark/assets/schemas/fakeTDLType.dfdl.xsd), [fakeTDL-field-types.dfdl.xsd](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-benchmark/assets/schemas/fakeTDL-field-types.dfdl.xsd)), exact-length compilation elides all `SkipCheckedBits` and unconstrained `xs:float` fields (`sourceLat`, `sourceLon`, `lat`, `lon`), leaving **6 instructions = 96 bytes** (fits inside a single `128 B` Apple M2 cache line):

| PC | Field | `VmOp` | Operands |
|---:|---|---|---|
| `0` | `source` | `CheckAscii` | `arg_u16 = 8` (strict 7-bit ASCII check) |
| `1` | `mustAck` | `CheckBoolU8` | `payload` packs `true_rep`, `false_rep`, `BOOL_HAS_TRUE_REP \| BOOL_HAS_FALSE_REP` |
| `2` | `trackNum` | `CheckAscii` | `arg_u16 = 8` (strict 7-bit ASCII check) |
| `3` | `pointType` | `CheckAsciiU8Enum4` | `aux = 3 \| INT_UNCONSTRAINED_ERROR_ASCII`, `payload = b"SWE\0"` (inline, zero side-table load) |
| `4` | `quality` | `CheckAsciiU8Enum4` | `aux = 2 \| INT_UNCONSTRAINED_ERROR_ASCII`, `payload = b"EA\0\0"` (inline, zero side-table load) |
| `5` | *(end)* | `Halt` | Returns `Ok(false)` cleanly |
