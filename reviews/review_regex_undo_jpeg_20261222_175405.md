# Code & Domain Review — `dfdl-regex` O(1) `undo_log` & `JPEG-main::IMG_2308`

- **Timestamp:** `20261222_175405`
- **Branch / Base commit:** `chore/remove-unused-crates` (base `af7a5dba7db54a1b9298641b097802d50af34972`, uncommitted working tree preserved per user instruction)
- **Domains:** Rust (`#![no_std]` + `alloc`), Regex VM / ReDoS defense, DFDL 1.0 (`dfdl:lengthPattern` & `MAX_PATTERN_LOOKAHEAD_BYTES`), Operational Safety
- **Scope:** Resolve `JPEG-main::IMG_2308` (`dfdl:lengthPattern="[\x00-\xFF]*?(?=\xFF+[\x01-\xFE])"` over 1.0 MiB JPEG scan data) and align regex VM step defaults across `dfdl-regex` and `dfdl-types`.

## 1. Root Cause Analysis

1. **Unnecessary `undo_log` growth on linear reluctant scans (`crates/dfdl-regex/src/vm.rs`):**
   - For reluctant patterns with a lookahead such as `[\x00-\xFF]*?(?=\xFF+[\x01-\xFE])`, each failed lookahead step pops its split frame back to an empty `backtrack_stack`.
   - Previously, `SaveSlot`, `CounterInit`, `ZeroWidthGuardStart`, `CounterIncJump`, and `apply_slot_updates` unconditionally appended `UndoEntry` records even when `backtrack_stack.is_empty()`.
   - Because no backtrack frame existed to ever replay those entries, `undo_log` grew linearly with input length and tripped `DEFAULT_MAX_UNDO_ENTRIES = 131_072` on `IMG_2308.JPG`.
2. **Clamped step budget (`crates/dfdl-regex/src/lib.rs:106,711`):**
   - `DfdlRegex::try_match_prefix_len_with_scratch_and_steps` enforces defense-in-depth via `let effective_steps = self.options.max_steps.min(max_steps);`.
   - Raising `ResourceLimits::max_regex_steps` alone had no effect on pre-compiled schema regexes while `dfdl_regex::DEFAULT_MAX_STEPS` remained `1_000_000`, because a full 1 MiB `MAX_PATTERN_LOOKAHEAD_BYTES` scan requires >1M VM instruction dispatches (under `16_000_000` at ~15 VM steps/byte).

## 2. Changes Made

| File | Change |
| --- | --- |
| [vm.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L695-L700), [L740-L742](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L740-L742), [L748-L750](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L748-L750), [L808-L810](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L808-L810), [L837-L839](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L837-L839), [L1155-L1162](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L1155-L1162), [L1277-L1288](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/vm.rs#L1277-L1288) | Guarded `undo_log` pushes on `!backtrack_stack.is_empty()`, cleared `undo_log` on `AtomicPop` when `backtrack_stack` becomes empty, and threaded `record_undo: bool` into `apply_slot_updates`. |
| [limits.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-types/src/limits.rs#L47-L49), [L128-L129](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-types/src/limits.rs#L128-L129) | Calibrated `ResourceLimits::max_regex_steps` default to `16_000_000` (1 MiB `MAX_PATTERN_LOOKAHEAD_BYTES`). |
| [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs#L102-L110) | Aligned `DEFAULT_MAX_STEPS` to `16_000_000` while retaining `self.options.max_steps.min(max_steps)` defense-in-depth. |
| [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/lib.rs#L1459-L1503) | Updated `backtrack_stack_limit_prevents_unbounded_growth` to assert `DEFAULT_MAX_BACKTRACK_FRAMES` (`65_536`) and added `reluctant_scan_uses_constant_undo_log_and_preserves_capture_rollback` (using `try_captures` + `Captures::get(0)` / `get(1).is_none()`). |
| [OPERATIONAL_LIMITS.md](file:///Users/jean-baptiste/AI-DFDL/OPERATIONAL_LIMITS.md#L39), [L51](file:///Users/jean-baptiste/AI-DFDL/OPERATIONAL_LIMITS.md#L51) | Updated `max_regex_steps` to `16_000_000` and replaced the `IMG_2308` failure note with the O(1) empty-`backtrack_stack` behavior and `JPEG` 6/6 + `JPEG-main` 2/2 status. |
| [ARCHITECTURE.md](file:///Users/jean-baptiste/AI-DFDL/ARCHITECTURE.md#L127) | Updated `max_regex_steps` default to `16_000_000`. |

## 3. Domain Review & Safety Verification

### Regex VM Soundness Invariant
- `undo_log` is only ever consumed inside `backtrack_frame` (`vm.rs:535-540`), which immediately returns `None` if `frame.backtrack_stack.pop()` is `None`.
- Skipping `try_push_bounded(undo_log, ...)` when `backtrack_stack.is_empty()` cannot lose any rollback state: no prior `BacktrackFrame` exists whose `undo_len` watermark could be replayed.
- Any subsequent `Split` instruction captures `undo_len: undo_log.len()` at split time; mutations executed after that `Split` observe `!backtrack_stack.is_empty()` and record entries strictly above that watermark, preserving exact LIFO rollback on backtrack.
- `AtomicPop` truncates `backtrack_stack` to `barrier_len`; when `backtrack_stack.is_empty()` afterwards, all entries in `undo_log` are unreachable dead history and `undo_log.clear()` safely releases them.
- `propagate_child_slots` calls `apply_slot_updates(..., !parent.backtrack_stack.is_empty())`, preserving parent rollback whenever the parent itself has active choice frames.

### ReDoS & Resource Bound Review
- `DEFAULT_MAX_STEPS = 16_000_000` remains half of the pre-Wave-2 `32_000_000` budget and still bounds catastrophic backtracking cleanly via `MatchError::StepLimitExceeded`.
- `self.options.max_steps.min(max_steps)` remains intact, so callers passing tighter `ResourceLimits::max_regex_steps` or `CompileOptions::max_steps` continue to clamp execution strictly.
- `DEFAULT_MAX_BACKTRACK_FRAMES = 65_536` and `DEFAULT_MAX_UNDO_ENTRIES = 131_072` remain enforced, and `backtrack_stack_limit_prevents_unbounded_growth` explicitly verifies that `a*b` stops at `65_536` frames.
- `#![no_std]` + `alloc` compatibility is preserved across all 16 core crates.

### Observations / Low-Severity Remarks
- **R1 (Low — doc comment):** Module/struct doc comments at `crates/dfdl-regex/src/vm.rs:28-30` and `crates/dfdl-regex/src/vm.rs:60-61` still read "Every mutation ... records its prior value onto `undo_log`". In a future cleanup, refine them to note "when `backtrack_stack` is non-empty". No functional impact.
- **R2 (Out-of-scope, pre-existing):** `cargo deny check advisories` fails locally only on `cargo-deny 0.18.5` (unsupported CVSS 4.0 in `RUSTSEC-2026-0073.md`); `cargo audit 0.23.0` passed in Phase 4 with 0 advisories. `thumbv7m-none-eabi` is not installed locally; 24h continuous fuzz soak was excluded per user instruction.
- **R3 (Performance note, non-blocking):** `test_dfdlschema_jpeg` completes in `87.81s` release (dominated by `IMG_2308.JPG`'s 1 MiB reluctant regex scan). An optional future optimization could add a fast path for `[\x00-\xFF]*?(?=\xFF+[\x01-\xFE])`-shaped literal scans if JPEG throughput becomes a requirement.

## 4. Verification Results

All commands exited `0`:

| Gate | Command / Target | Result |
| --- | --- | --- |
| Regex unit tests | `cargo test -p dfdl-regex --lib` | `22 passed; 0 failed` (`0.11s`) |
| JPEG DFDLSchemas | `cargo test --release -p dfdl-tests tests::dfdl_schemas::test_dfdlschema_jpeg -- --exact --nocapture` | `JPEG: total=6, passed=6, xfailed=0, failed=0`; `JPEG-main: total=2, passed=2, xfailed=0, failed=0` (`87.81s`) |
| Formatting | `cargo fmt --all && cargo fmt --all -- --check` | Exit `0` |
| Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | Exit `0` |
| Supply chain (deny) | `cargo deny check licenses bans sources` | `bans ok, licenses ok, sources ok` (Exit `0`) |
| Supply chain (vet) | `cargo vet --locked` | `Vetting Succeeded (29 fully audited, 82 exempted)` (Exit `0`) |
| `#![no_std]` check | `cargo check --no-default-features` (16 core crates) | Exit `0` |
| Workspace tests | `cargo test --workspace -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg` | `77` binaries: `1361 passed; 0 failed; 9 ignored; 4 filtered` (Exit `0`) |
| Official TDML (release) | `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | `4687` total: `4608 passed (98.3%)`, `79 xfailed (1.7%)`, `0 failed (0.0%)` (`8.82s`, Exit `0`) |
| Repo graph | `graft build` | `509/509` files parsed (Exit `0`) |

## 5. Git Status

Working tree intentionally left **uncommitted** (no `git commit` or `git tag` executed) for user review.
