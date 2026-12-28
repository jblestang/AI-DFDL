//! Iterative backtracking Virtual Machine for DFDL 1.0 Section 19 regular expressions.
//!
//! # Architecture Role
//!
//! Executes bytecode [`Program`]s compiled by [`crate::compiler`] over UTF-8 `&str` inputs
//! without recursing on the native call stack for regex backtracking. All search and anchored
//! matching entry points allocate or reuse `VmScratch` frame buffers so callers can evaluate
//! many patterns or inputs with minimal heap allocation in `#![no_std]` + `alloc` environments.
//!
//! Supported DFDL Section 19 constructs:
//! - Possessive quantifiers (`*+`, `++`, `?+`, `{n,m}+`) and atomic groups `(?>...)` via
//!   atomic backtrack-stack barrier pruning
//! - Positive/negative lookahead (`(?=...)`, `(?!...)`) and bounded lookbehind
//!   (`(?<=...)`, `(?<!...)`) via isolated child `VmScratchFrame` execution
//! - Numbered and named backreferences (`\1`, `\k<name>`) with `UNICODE_CASE` simple folding
//! - Java 7 / ICU boundary anchors (`^`, `$`, `\A`, `\Z`, `\z`, `\G`, `\b`, `\B`) including
//!   `\r\n` grapheme cluster awareness and non-multiline trailing terminator handling
//! - Zero-width infinite-loop protection and configurable step budgets against ReDoS
//!
//! # Key Invariants
//!
//! - **UTF-8 byte offsets**: All positions (`pos`, `min_start`, `start`, `required_end`,
//!   `anchor_g_pos`, and capture slots) are 0-based UTF-8 byte indices into `text`, always
//!   positioned on valid Unicode scalar boundaries.
//! - **Capture slot layout**: `slots` stores `(capture_count + 1) * 2` entries; group `0`
//!   (overall match span) occupies `slots[0..2]` and 1-based group `i` occupies
//!   `slots[2 * i .. 2 * i + 2]`.
//! - **Transactional backtracking**: Every mutation to `slots`, `counters`, or `guards`
//!   records its prior value onto `undo_log` before overwriting, allowing `backtrack_frame`
//!   to restore exact VM register state when popping a `BacktrackFrame`.
//! - **Bounded resources**: [`DEFAULT_MAX_BACKTRACK_FRAMES`], [`DEFAULT_MAX_UNDO_ENTRIES`],
//!   `MAX_LOOKAROUND_DEPTH`, and caller-supplied `max_steps` prevent catastrophic
//!   backtracking stalls and unbounded heap growth.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074) — Regular expressions in DFDL properties
//! - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) — Length kind `pattern` matching semantics
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — DFDL regular expression language and Java 7 / ICU subset
//! - [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234) — Conformance and error handling

use alloc::vec::Vec;

use crate::ast::{AnchorKind, LookaroundKind};
use crate::compiler::{Instruction, Program, StartPrefilter};
use crate::error::MatchError;
use crate::unicode::{
    chars_equal_case_insensitive, class_contains, is_line_terminator, is_unicode_word_char,
};

/// Result returned by VM capture execution: `slots[0..2]` is overall match span.
///
/// Each capturing group `i` (`0..=capture_count`) maps to a pair of 0-based UTF-8 byte
/// offsets: `slots[2 * i]` is the inclusive start offset and `slots[2 * i + 1]` is the
/// exclusive end offset. Unmatched or unset groups retain `None` in their slot pair.
pub type VmSlots = Vec<Option<usize>>;

/// Undo record restored on backtrack to revert VM registers cleanly.
///
/// Every register mutation in `run_vm_at` and `apply_slot_updates` appends an `UndoEntry`
/// to `undo_log` prior to modifying the register. When backtracking pops a
/// [`BacktrackFrame`], entries above `bt.undo_len` are popped in reverse LIFO order so
/// nested mutations inside failed branches are undone accurately.
#[derive(Debug, Clone, Copy)]
enum UndoEntry {
    /// Restore capture slot `slot` (0-based index into `VmScratchFrame::slots`) to `prev` (`Option<usize>`).
    Slot { slot: usize, prev: Option<usize> },
    /// Restore loop counter `cid` (0-based index into `VmScratchFrame::counters`) to `prev` (`u32`).
    Counter { cid: usize, prev: u32 },
    /// Restore zero-width guard `gid` (0-based index into `VmScratchFrame::guards`) to `prev` (`Option<usize>`).
    Guard { gid: usize, prev: Option<usize> },
}

/// Backtrack choice frame pushed at `Split` and `CounterBranch` instructions.
///
/// Captures the alternate execution branch alongside the exact undo-log and atomic-barrier
/// watermarks needed to restore VM state if the primary branch fails.
#[derive(Debug, Clone, Copy)]
struct BacktrackFrame {
    /// Target instruction PC to resume on backtrack.
    pc: usize,
    /// Input byte position at the time the split occurred.
    pos: usize,
    /// Length of the undo log at split time.
    undo_len: usize,
    /// Depth of the atomic barrier stack at split time.
    atomic_len: usize,
}

/// Maximum lookaround nesting depth permitted during VM execution.
///
/// Prevents unbounded native call-stack recursion when lookahead or lookbehind assertions
/// contain further nested lookarounds (for example `(?=a(?=b(?=c...)))`). Depth `0` is
/// the top-level match; depths `1..=MAX_LOOKAROUND_DEPTH` are child lookaround frames.
const MAX_LOOKAROUND_DEPTH: usize = 32;

/// Maximum backtrack choice frames and undo log entries re-exported from `compiler`
/// so `compiler` does not depend on `vm` while keeping `vm::DEFAULT_*` paths stable.
pub use crate::compiler::{DEFAULT_MAX_BACKTRACK_FRAMES, DEFAULT_MAX_UNDO_ENTRIES};

/// Appends `val` to `vec` while enforcing an explicit upper bound and fallible allocation.
///
/// Guards against both logical capacity blowup (`vec.len() >= max_len`) and physical OOM
/// via `Vec::try_reserve(1)`, converting either failure into [`MatchError::BacktrackLimitExceeded`]
/// instead of aborting the process.
///
/// # Arguments
///
/// * `vec` - Target buffer (`backtrack_stack`, `undo_log`, or `atomic_stack`).
/// * `val` - Value to push onto the end of `vec`.
/// * `max_len` - Maximum permitted element count before rejecting the push.
///
/// # Returns
///
/// `Ok(())` once `val` has been appended.
///
/// # Errors
///
/// Returns [`MatchError::BacktrackLimitExceeded`] if `vec.len() >= max_len` or if
/// `vec.try_reserve(1)` cannot allocate additional backing storage.
#[inline]
fn try_push_bounded<T>(vec: &mut Vec<T>, val: T, max_len: usize) -> Result<(), MatchError> {
    // Reject pushes that would exceed the configured per-frame capacity ceiling.
    if vec.len() >= max_len {
        return Err(MatchError::BacktrackLimitExceeded { limit: max_len });
    }
    // Use fallible reservation so `#![no_std]` + `alloc` callers never panic on OOM.
    vec.try_reserve(1)
        .map_err(|_| MatchError::BacktrackLimitExceeded {
            limit: vec.capacity(),
        })?;
    vec.push(val);
    Ok(())
}

/// Reusable per-depth VM register buffers.
///
/// Depth `0` holds the top-level match state, while depths `1..=MAX_LOOKAROUND_DEPTH`
/// hold isolated register sets for nested lookahead and lookbehind evaluations. Buffers
/// are cleared and resized in place across invocations to preserve heap capacity.
#[derive(Debug, Clone, Default)]
struct VmScratchFrame {
    /// Capture slot offsets (`(capture_count + 1) * 2` entries; `2 * i` start, `2 * i + 1` end).
    slots: Vec<Option<usize>>,
    /// Per-repetition iteration counters (`program.counter_count` entries).
    counters: Vec<u32>,
    /// Per-repetition zero-width progress guards (`program.guard_count` entries).
    guards: Vec<Option<usize>>,
    /// LIFO log of register mutations used to revert state on backtrack.
    undo_log: Vec<UndoEntry>,
    /// Stack of `backtrack_stack` watermarks pushed by `Instruction::AtomicPush`.
    atomic_stack: Vec<usize>,
    /// Stack of unexplored alternative execution paths pushed at choice points.
    backtrack_stack: Vec<BacktrackFrame>,
    /// Candidate lookbehind start byte offsets collected in ascending character-count order.
    lookbehind_starts: Vec<usize>,
}

impl VmScratchFrame {
    /// Resets all register and stack buffers in this frame for a new run of `program`.
    ///
    /// Existing vector capacities are retained so repeated matches do not reallocate. When
    /// `initial_slots` is `Some`, its entries seed the frame's capture slots (used by
    /// lookarounds so inner backreferences can observe outer captures); missing trailing
    /// slots are padded with `None`.
    ///
    /// # Arguments
    ///
    /// * `program` - Bytecode program whose register counts (`capture_count`, `counter_count`,
    ///   `guard_count`) size this frame.
    /// * `initial_slots` - Optional pre-existing capture slot slice inherited from a parent
    ///   frame during lookaround evaluation.
    fn prepare_for(&mut self, program: &Program, initial_slots: Option<&[Option<usize>]>) {
        // Allocate 2 slots (start, end) per group including implicit overall group 0.
        let slot_len = program.capture_count.saturating_add(1).saturating_mul(2);
        self.slots.clear();
        if let Some(init) = initial_slots {
            // Seed with parent capture slots so backreferences inside lookarounds work.
            self.slots.extend_from_slice(init);
            if self.slots.len() < slot_len {
                self.slots.resize(slot_len, None);
            }
        } else {
            self.slots.resize(slot_len, None);
        }
        // Reset all repetition counters to 0 and clear zero-width loop guards.
        self.counters.clear();
        self.counters.resize(program.counter_count, 0);
        self.guards.clear();
        self.guards.resize(program.guard_count, None);
        // Empty transient stacks while retaining their allocated backing buffers.
        self.undo_log.clear();
        self.atomic_stack.clear();
        self.backtrack_stack.clear();
    }
}

/// Reusable working buffers for iterative backtracking VM invocations and nested lookarounds.
///
/// Callers may hold one `VmScratch` across multiple search/match calls to amortize all
/// register and stack allocations to zero after warm-up.
#[derive(Debug, Clone, Default)]
pub(crate) struct VmScratch {
    /// Per-nesting-depth VM register frames (`frames[0]` is top-level; `frames[1..]` are lookarounds).
    frames: Vec<VmScratchFrame>,
    /// Reusable scratch buffer storing reverse character-boundary byte offsets for lookbehind.
    lookbehind_rev: Vec<usize>,
}

impl VmScratch {
    /// Creates an empty [`VmScratch`] with zero initial heap allocations.
    ///
    /// # Returns
    ///
    /// An empty [`VmScratch`] ready to be lazily sized on first [`Self::prepare_for`] call.
    pub(crate) const fn new() -> Self {
        Self {
            frames: Vec::new(),
            lookbehind_rev: Vec::new(),
        }
    }

    /// Allocates empty scratch buffers sized for `program`.
    ///
    /// # Arguments
    ///
    /// * `program` - Compiled bytecode program whose register counts determine frame size.
    ///
    /// # Returns
    ///
    /// A [`VmScratch`] with depth-0 registers initialized for `program`.
    pub(crate) fn for_program(program: &Program) -> Self {
        let mut s = Self::new();
        s.prepare_for(program, None);
        s
    }

    /// Resets depth-0 scratch registers for `program` in place without deallocating buffer capacity.
    ///
    /// # Arguments
    ///
    /// * `program` - Compiled bytecode program to prepare depth-0 registers for.
    /// * `initial_slots` - Optional initial capture slot offsets (typically `None` at depth 0).
    pub(crate) fn prepare_for(
        &mut self,
        program: &Program,
        initial_slots: Option<&[Option<usize>]>,
    ) {
        // Lazily allocate the depth-0 frame on first use.
        if self.frames.is_empty() {
            self.frames.push(VmScratchFrame::default());
        }
        if let Some(frame0) = self.frames.first_mut() {
            frame0.prepare_for(program, initial_slots);
        }
    }
}

/// Immutable execution environment shared across backtracking frames for a single match attempt.
///
/// Bundling these read-only references keeps the [`run_vm_at`] signature compact and
/// ensures lookaround sub-programs share the same `\G` (`anchor_g_pos`) and step budget limit.
struct VmRunEnv<'a> {
    /// Compiled bytecode program currently being interpreted.
    program: &'a Program,
    /// Full UTF-8 input string being matched against.
    text: &'a str,
    /// 0-based byte offset where the `\G` (`EndOfPrevMatch`) anchor is defined to match.
    anchor_g_pos: usize,
    /// Original step limit configured by the caller (used verbatim in [`MatchError::StepLimitExceeded`]).
    step_limit: usize,
    /// Maximum backtrack choice frames permitted on `backtrack_stack` / `atomic_stack`.
    max_backtrack_frames: usize,
    /// Maximum undo-log entries permitted on `undo_log`.
    max_undo_entries: usize,
}

/// Lookaround sub-program specification passed to [`eval_lookaround`].
///
/// Groups the lookaround instruction operands together with the parent VM's position and
/// execution context so [`eval_lookaround`] stays well-typed and easy to invoke.
struct LookaroundCall<'a> {
    /// Direction (ahead vs. behind) and polarity (positive vs. negative) of the assertion.
    kind: LookaroundKind,
    /// Standalone compiled bytecode for the assertion body (omits group 0 framing).
    sub_program: &'a Program,
    /// Minimum character length for lookbehind scanning (`0` for lookaheads).
    min_chars: usize,
    /// Maximum character length for lookbehind scanning (`0` for lookaheads).
    max_chars: usize,
    /// Full UTF-8 input string shared with the parent VM.
    text: &'a str,
    /// Current 0-based UTF-8 byte offset in `text` where the lookaround is evaluated.
    pos: usize,
    /// `\G` anchor byte offset propagated from the top-level match call.
    anchor_g_pos: usize,
    /// Configured maximum step budget propagated for diagnostic reporting.
    step_limit: usize,
    /// Propagated backtrack-frame ceiling from the parent regex program.
    max_backtrack_frames: usize,
    /// Propagated undo-log ceiling from the parent regex program.
    max_undo_entries: usize,
}

/// Searches `text` starting at UTF-8 offsets `min_start..=text.len()` until first match,
/// reusing caller-supplied `scratch` buffers to avoid heap allocations across matches.
///
/// Advances character-by-character from `min_start` (clamped to `text.len()`) up to and
/// including the empty position at EOF (`text.len()`), filtering candidate positions via
/// `program.start_prefilter` before resetting `scratch` and invoking [`run_vm_at`]. The
/// `\G` anchor position is fixed to `min_start` for the entire search.
///
/// # Arguments
///
/// * `program` - Compiled bytecode program to execute.
/// * `text` - UTF-8 input string to search.
/// * `min_start` - 0-based UTF-8 byte offset at which searching begins (also used as `\G`).
/// * `max_steps` - Maximum total VM instruction steps permitted across all candidate starts.
/// * `scratch` - Reusable VM scratch buffers cleared in place at each candidate start.
///
/// # Returns
///
/// `Ok(Some(slots))` for the leftmost match found at or after `min_start`, or `Ok(None)`
/// if no offset in `min_start..=text.len()` matches.
///
/// # Errors
///
/// Returns [`MatchError::StepLimitExceeded`] if total steps exceed `max_steps`,
/// [`MatchError::LookaroundDepthExceeded`] if nested lookarounds exceed `MAX_LOOKAROUND_DEPTH`,
/// or [`MatchError::BacktrackLimitExceeded`] if backtrack/undo capacity is exceeded.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Leftmost match search and `\G` semantics
pub(crate) fn vm_search_from_with_scratch(
    program: &Program,
    text: &str,
    min_start: usize,
    max_steps: usize,
    scratch: &mut VmScratch,
) -> Result<Option<VmSlots>, MatchError> {
    // Share a single step budget across all candidate start positions to bound total work.
    let mut steps_remaining = max_steps;
    let env = VmRunEnv {
        program,
        text,
        anchor_g_pos: min_start,
        step_limit: max_steps,
        max_backtrack_frames: program.max_backtrack_frames,
        max_undo_entries: program.max_undo_entries,
    };

    // Clamp `min_start` to `text.len()` so out-of-range offsets safely become an EOF check.
    let mut pos = min_start.min(text.len());
    while pos <= text.len() {
        // Peek the next scalar value (`None` when `pos == text.len()` or `pos` is non-boundary).
        let next_ch = text.get(pos..).and_then(|s| s.chars().next());
        let prefix_ok = match &program.start_prefilter {
            StartPrefilter::None => true,
            prefilter => next_ch.is_some_and(|ch| prefilter.matches_char(ch)),
        };
        // Only launch the VM at valid UTF-8 character boundaries whose first char passes prefilter.
        if prefix_ok && text.is_char_boundary(pos) {
            scratch.prepare_for(program, None);
            let mut touched_end = false;
            if run_vm_at(
                &env,
                pos,
                None,
                0,
                scratch,
                &mut steps_remaining,
                &mut touched_end,
            )? {
                return Ok(scratch.frames.first().map(|f| f.slots.clone()));
            }
        }
        // Stop once EOF (`next_ch == None`) has been tested for zero-width matches.
        let Some(ch) = next_ch else {
            break;
        };
        // Advance by the exact UTF-8 byte width of `ch` to remain on scalar boundaries.
        pos = pos.saturating_add(ch.len_utf8());
    }

    Ok(None)
}

/// Searches `text` starting at UTF-8 offsets `min_start..=text.len()` until first match.
///
/// Allocates a `VmScratch` sized for `program` and delegates to
/// `vm_search_from_with_scratch`, reusing those buffers across candidate start offsets.
///
/// # Arguments
///
/// * `program` - Compiled bytecode program to execute.
/// * `text` - UTF-8 input string to search.
/// * `min_start` - 0-based UTF-8 byte offset at which searching begins (also used as `\G`).
/// * `max_steps` - Maximum total VM instruction steps permitted across the search.
///
/// # Returns
///
/// `Ok(Some(slots))` for the first (leftmost) match, or `Ok(None)` if no match exists.
///
/// # Errors
///
/// Returns [`MatchError::StepLimitExceeded`] if total steps exceed `max_steps`,
/// [`MatchError::LookaroundDepthExceeded`] if nested lookarounds exceed `MAX_LOOKAROUND_DEPTH`,
/// or [`MatchError::BacktrackLimitExceeded`] if backtrack/undo capacity is exceeded.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Unanchored search semantics
pub fn vm_search_from(
    program: &Program,
    text: &str,
    min_start: usize,
    max_steps: usize,
) -> Result<Option<VmSlots>, MatchError> {
    // Pre-size depth-0 scratch buffers once for all candidate positions in this search.
    let mut scratch = VmScratch::for_program(program);
    vm_search_from_with_scratch(program, text, min_start, max_steps, &mut scratch)
}

/// Matches `program` anchored strictly at byte offset `start` in `text`,
/// reusing caller-supplied `scratch` buffers.
///
/// Unlike [`vm_search_from_with_scratch`], this function does not advance `start` on
/// mismatch. When `required_end` is `Some(end_pos)`, [`Instruction::Match`] succeeds only
/// if the VM ends strictly at `end_pos` (used for full-string `matches()` and `xs:pattern`
/// validation as well as DFDL `lengthKind="pattern"` full-field assertions).
///
/// # Arguments
///
/// * `program` - Compiled bytecode program to execute.
/// * `text` - UTF-8 input string to match against.
/// * `start` - 0-based UTF-8 byte offset where the match must begin (also used as `\G`).
/// * `required_end` - Optional 0-based UTF-8 byte offset where the match must end.
/// * `max_steps` - Maximum VM instruction steps permitted for this match attempt.
/// * `scratch` - Reusable VM scratch buffers reset in place before execution.
///
/// # Returns
///
/// `Ok(Some(slots))` if `program` matches starting at `start` (and ending at `required_end`
/// when specified), or `Ok(None)` otherwise.
///
/// # Errors
///
/// Returns [`MatchError::StepLimitExceeded`] if step budget `max_steps` is exhausted,
/// [`MatchError::LookaroundDepthExceeded`] if nested lookarounds exceed `MAX_LOOKAROUND_DEPTH`,
/// or [`MatchError::BacktrackLimitExceeded`] if backtrack/undo capacity is exceeded.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) — Anchored pattern length matching at current stream position
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Full-input and prefix-anchored matching
pub(crate) fn vm_match_anchored_with_scratch(
    program: &Program,
    text: &str,
    start: usize,
    required_end: Option<usize>,
    max_steps: usize,
    scratch: &mut VmScratch,
) -> Result<Option<VmSlots>, MatchError> {
    let (slots, _touched_end) = vm_match_anchored_with_scratch_and_eof_probe(
        program,
        text,
        start,
        required_end,
        max_steps,
        scratch,
    )?;
    Ok(slots)
}

/// Matches `program` anchored at `start`, returning only whether a match succeeded without
/// cloning capture slots onto the heap.
pub(crate) fn vm_is_match_anchored_with_scratch(
    program: &Program,
    text: &str,
    start: usize,
    required_end: Option<usize>,
    max_steps: usize,
    scratch: &mut VmScratch,
) -> Result<bool, MatchError> {
    let mut steps_remaining = max_steps;
    let mut touched_end = false;
    let env = VmRunEnv {
        program,
        text,
        anchor_g_pos: start,
        step_limit: max_steps,
        max_backtrack_frames: program.max_backtrack_frames,
        max_undo_entries: program.max_undo_entries,
    };
    scratch.prepare_for(program, None);
    run_vm_at(
        &env,
        start,
        required_end,
        0,
        scratch,
        &mut steps_remaining,
        &mut touched_end,
    )
}

/// Matches `program` anchored at `start`, returning both capture slots and whether evaluation
/// observed or reached the end of `text` (`touched_end`).
///
/// Windowed lookahead callers (e.g., `dfdl:lengthKind="pattern"` and pattern assertions) use
/// `touched_end` to distinguish a definitive match/mismatch inside the prefix window from an
/// outcome that could change if more bytes were read from the underlying stream (`AUD-03`).
pub(crate) fn vm_match_anchored_with_scratch_and_eof_probe(
    program: &Program,
    text: &str,
    start: usize,
    required_end: Option<usize>,
    max_steps: usize,
    scratch: &mut VmScratch,
) -> Result<(Option<VmSlots>, bool), MatchError> {
    let mut steps_remaining = max_steps;
    let mut touched_end = false;
    // Set `\G` to `start` so anchored prefix matches recognize the start of this attempt.
    let env = VmRunEnv {
        program,
        text,
        anchor_g_pos: start,
        step_limit: max_steps,
        max_backtrack_frames: program.max_backtrack_frames,
        max_undo_entries: program.max_undo_entries,
    };
    scratch.prepare_for(program, None);
    let matched = run_vm_at(
        &env,
        start,
        required_end,
        0,
        scratch,
        &mut steps_remaining,
        &mut touched_end,
    )?;
    if matched {
        Ok((scratch.frames.first().map(|f| f.slots.clone()), touched_end))
    } else {
        Ok((None, touched_end))
    }
}

/// Matches `program` anchored strictly at byte offset `start` in `text`.
///
/// If `required_end` is `Some(end_pos)`, backtracking continues until the overall match ends
/// strictly at `end_pos` (used for full-string matches such as `a|ab` on `"ab"`).
///
/// # Arguments
///
/// * `program` - Compiled bytecode program to execute.
/// * `text` - UTF-8 input string to match against.
/// * `start` - 0-based UTF-8 byte offset where the match must begin (also used as `\G`).
/// * `required_end` - Optional 0-based UTF-8 byte offset where the match must end.
/// * `max_steps` - Maximum VM instruction steps permitted for this match attempt.
///
/// # Returns
///
/// `Ok(Some(slots))` if an anchored match succeeds, or `Ok(None)` otherwise.
///
/// # Errors
///
/// Returns [`MatchError::StepLimitExceeded`] if step budget `max_steps` is exhausted,
/// [`MatchError::LookaroundDepthExceeded`] if nested lookarounds exceed `MAX_LOOKAROUND_DEPTH`,
/// or [`MatchError::BacktrackLimitExceeded`] if backtrack/undo capacity is exceeded.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155) — Anchored pattern matching
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Alternation ordering and full-string matching
pub fn vm_match_anchored(
    program: &Program,
    text: &str,
    start: usize,
    required_end: Option<usize>,
    max_steps: usize,
) -> Result<Option<VmSlots>, MatchError> {
    let mut scratch = VmScratch::for_program(program);
    vm_match_anchored_with_scratch(program, text, start, required_end, max_steps, &mut scratch)
}

/// Pops one backtrack frame from `frame`, reverting slot/counter/guard edits via `undo_log`.
///
/// Replays `undo_log` entries in reverse order down to `bt.undo_len` so all capture slots,
/// loop counters, and zero-width guards return to their exact state when the choice point
/// was pushed, and truncates `atomic_stack` back to `bt.atomic_len`.
///
/// # Arguments
///
/// * `frame` - Active [`VmScratchFrame`] whose choice stack and undo log are rolled back.
///
/// # Returns
///
/// `Some((pc, pos))` giving the next instruction PC and byte offset to try, or `None`
/// if `backtrack_stack` is empty (meaning the current match attempt has completely failed).
fn backtrack_frame(frame: &mut VmScratchFrame) -> Option<(usize, usize)> {
    let bt = frame.backtrack_stack.pop()?;
    // Replay undo entries in reverse LIFO order back to the watermark saved at split time.
    while frame.undo_log.len() > bt.undo_len {
        if let Some(entry) = frame.undo_log.pop() {
            match entry {
                UndoEntry::Slot { slot, prev } => {
                    if let Some(s) = frame.slots.get_mut(slot) {
                        *s = prev;
                    }
                }
                UndoEntry::Counter { cid, prev } => {
                    if let Some(c) = frame.counters.get_mut(cid) {
                        *c = prev;
                    }
                }
                UndoEntry::Guard { gid, prev } => {
                    if let Some(g) = frame.guards.get_mut(gid) {
                        *g = prev;
                    }
                }
            }
        }
    }
    // Discard any nested atomic barrier watermarks pushed after this backtrack frame.
    if frame.atomic_stack.len() > bt.atomic_len {
        frame.atomic_stack.truncate(bt.atomic_len);
    }
    Some((bt.pc, bt.pos))
}

/// Core iterative backtracking VM loop executing `env.program` at `start_pos` using `scratch.frames[depth]`.
///
/// Interprets [`Instruction`] opcodes starting at `pc = 0` and byte offset `pos = start_pos`,
/// decrementing `*steps_remaining` on every dispatched instruction. Lookaround instructions
/// break out of the mutable borrow on `scratch.frames[depth]` so [`eval_lookaround`] can
/// safely access `scratch.frames[depth + 1]` and `scratch.lookbehind_rev`.
///
/// # Arguments
///
/// * `env` - Shared immutable run context (`program`, `text`, `anchor_g_pos`, `step_limit`).
/// * `start_pos` - Initial 0-based UTF-8 byte offset in `env.text`.
/// * `required_end` - Optional 0-based UTF-8 byte offset required at [`Instruction::Match`].
/// * `depth` - Nesting depth (`0` for top-level, `1..=MAX_LOOKAROUND_DEPTH` for lookarounds).
/// * `scratch` - Reusable multi-depth VM scratch buffers.
/// * `steps_remaining` - Shared mutable step budget decremented across all frames and depths.
///
/// # Returns
///
/// `Ok(true)` if an execution path reached [`Instruction::Match`] (respecting `required_end`),
/// leaving capture offsets in `scratch.frames[depth].slots`; `Ok(false)` if all backtrack
/// alternatives were exhausted without matching.
///
/// # Errors
///
/// Returns [`MatchError::StepLimitExceeded`] when `*steps_remaining == 0`,
/// [`MatchError::LookaroundDepthExceeded`] if a nested lookaround exceeds `MAX_LOOKAROUND_DEPTH`,
/// or [`MatchError::BacktrackLimitExceeded`] when stack/undo capacities are reached.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Ordered alternation, possessive/atomic pruning, zero-width loops, and lookarounds
fn run_vm_at(
    env: &VmRunEnv<'_>,
    start_pos: usize,
    required_end: Option<usize>,
    depth: usize,
    scratch: &mut VmScratch,
    steps_remaining: &mut usize,
    touched_end: &mut bool,
) -> Result<bool, MatchError> {
    let mut pc: usize = 0;
    let mut pos: usize = start_pos;

    loop {
        // Enforce deterministic step budget before dispatching each VM instruction.
        if *steps_remaining == 0 {
            return Err(MatchError::StepLimitExceeded {
                limit: env.step_limit,
            });
        }
        *steps_remaining = steps_remaining.saturating_sub(1);

        let instr = env.program.instructions.get(pc);
        let mut failed = false;
        // Deferred lookaround request executed after releasing the mutable borrow on `scratch.frames[depth]`.
        let mut lookaround_req: Option<(LookaroundKind, &Program, usize, usize)> = None;

        {
            let Some(frame) = scratch.frames.get_mut(depth) else {
                return Ok(false);
            };
            let slots = &mut frame.slots;
            let counters = &mut frame.counters;
            let guards = &mut frame.guards;
            let undo_log = &mut frame.undo_log;
            let atomic_stack = &mut frame.atomic_stack;
            let backtrack_stack = &mut frame.backtrack_stack;

            match instr {
                Some(Instruction::Match) => {
                    // Record when a successful match reaches the end of the provided buffer so
                    // windowed callers know whether additional stream bytes could alter it.
                    if pos >= env.text.len() {
                        *touched_end = true;
                    }
                    // In full-string or lookbehind mode (`required_end == Some`), reject partial prefixes.
                    if required_end.is_none_or(|req| req == pos) {
                        return Ok(true);
                    }
                    failed = true;
                }
                Some(Instruction::Char {
                    ch,
                    case_insensitive,
                }) => {
                    // Decode the next UTF-8 scalar value and compare directly or under `UNICODE_CASE`.
                    let next_ch = env.text.get(pos..).and_then(|s| s.chars().next());
                    match next_ch {
                        Some(actual)
                            if (*case_insensitive && chars_equal_case_insensitive(*ch, actual))
                                || (!*case_insensitive && *ch == actual) =>
                        {
                            pos = pos.saturating_add(actual.len_utf8());
                            pc = pc.saturating_add(1);
                        }
                        None => {
                            // Reading past the end of `env.text` depends on EOF / window boundary.
                            *touched_end = true;
                            failed = true;
                        }
                        _ => failed = true,
                    }
                }
                Some(Instruction::Class(cls)) => {
                    // Test the next UTF-8 scalar against the resolved Unicode character class ranges.
                    let next_ch = env.text.get(pos..).and_then(|s| s.chars().next());
                    match next_ch {
                        Some(actual) if class_contains(cls, actual) => {
                            pos = pos.saturating_add(actual.len_utf8());
                            pc = pc.saturating_add(1);
                        }
                        None => {
                            // Class matching at EOF depends on whether more bytes follow.
                            *touched_end = true;
                            failed = true;
                        }
                        _ => failed = true,
                    }
                }
                Some(Instruction::Anchor(kind)) => {
                    // End/boundary anchors near the end of `env.text` depend on whether `text` ends at true EOF.
                    // Non-multiline `$` and `\Z` inspect up to a trailing `\r\n` (2 B) or `\u{2028}`/`\u{2029}` (3 B).
                    let anchor_touches_end = match *kind {
                        AnchorKind::EndOfInput
                        | AnchorKind::EndOfLine { multiline: true }
                        | AnchorKind::WordBoundary
                        | AnchorKind::NonWordBoundary
                        | AnchorKind::StartOfLine { multiline: true } => pos >= env.text.len(),
                        AnchorKind::EndOfLine { multiline: false } | AnchorKind::EndOfInputLine => {
                            env.text.len().saturating_sub(pos) <= 3
                        }
                        _ => false,
                    };
                    if anchor_touches_end {
                        *touched_end = true;
                    }
                    // Anchors consume zero bytes and either advance `pc` or trigger backtracking.
                    if eval_anchor(*kind, env.text, pos, env.anchor_g_pos) {
                        pc = pc.saturating_add(1);
                    } else {
                        failed = true;
                    }
                }
                Some(Instruction::Jump(target)) => {
                    pc = *target;
                }
                Some(Instruction::Split { first, second }) => {
                    // Commit `second` onto the backtrack stack and immediately follow `first`.
                    try_push_bounded(
                        backtrack_stack,
                        BacktrackFrame {
                            pc: *second,
                            pos,
                            undo_len: undo_log.len(),
                            atomic_len: atomic_stack.len(),
                        },
                        env.max_backtrack_frames,
                    )?;
                    pc = *first;
                }
                Some(Instruction::SaveSlot(slot_idx)) => {
                    // Log prior slot value only when a backtrack frame exists to revert it.
                    if let Some(slot) = slots.get_mut(*slot_idx) {
                        if !backtrack_stack.is_empty() {
                            try_push_bounded(
                                undo_log,
                                UndoEntry::Slot {
                                    slot: *slot_idx,
                                    prev: *slot,
                                },
                                env.max_undo_entries,
                            )?;
                        }
                        *slot = Some(pos);
                    }
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::Backref {
                    index,
                    case_insensitive,
                }) => {
                    // Match captured text for 1-based group `index` starting at `pos`, debiting `steps_remaining`.
                    if let Some(new_pos) = eval_backref(
                        slots,
                        *index,
                        *case_insensitive,
                        env,
                        pos,
                        steps_remaining,
                        touched_end,
                    )? {
                        pos = new_pos;
                        pc = pc.saturating_add(1);
                    } else {
                        failed = true;
                    }
                }
                Some(Instruction::AtomicPush) => {
                    // Record current backtrack stack height as an atomic/possessive barrier.
                    try_push_bounded(
                        atomic_stack,
                        backtrack_stack.len(),
                        env.max_backtrack_frames,
                    )?;
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::AtomicPop) => {
                    // Prune all choice frames created inside the atomic group/possessive quantifier;
                    // drop undo_log completely if no outer backtrack frame remains.
                    if let Some(barrier_len) = atomic_stack.pop() {
                        if backtrack_stack.len() > barrier_len {
                            backtrack_stack.truncate(barrier_len);
                        }
                        if backtrack_stack.is_empty() {
                            undo_log.clear();
                        }
                    }
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::CounterInit(cid)) => {
                    // Save previous loop counter only when a backtrack frame exists to revert it.
                    if let Some(counter) = counters.get_mut(*cid) {
                        if !backtrack_stack.is_empty() {
                            try_push_bounded(
                                undo_log,
                                UndoEntry::Counter {
                                    cid: *cid,
                                    prev: *counter,
                                },
                                env.max_undo_entries,
                            )?;
                        }
                        *counter = 0;
                    }
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::CounterBranch {
                    cid,
                    min,
                    max,
                    reluctant,
                    body_pc,
                    next_pc,
                }) => {
                    let count = counters.get(*cid).copied().unwrap_or(0);
                    if count < *min {
                        // Mandatory minimum iterations remain: enter body without pushing a choice.
                        pc = *body_pc;
                    } else if max.is_some_and(|m| count >= m) {
                        // Upper bound reached: exit loop without pushing a choice.
                        pc = *next_pc;
                    } else if *reluctant {
                        // Reluctant quantifier: try exiting to `next_pc` first, save `body_pc` for backtrack.
                        try_push_bounded(
                            backtrack_stack,
                            BacktrackFrame {
                                pc: *body_pc,
                                pos,
                                undo_len: undo_log.len(),
                                atomic_len: atomic_stack.len(),
                            },
                            env.max_backtrack_frames,
                        )?;
                        pc = *next_pc;
                    } else {
                        // Greedy/possessive quantifier: enter `body_pc` first, save `next_pc` for backtrack.
                        try_push_bounded(
                            backtrack_stack,
                            BacktrackFrame {
                                pc: *next_pc,
                                pos,
                                undo_len: undo_log.len(),
                                atomic_len: atomic_stack.len(),
                            },
                            env.max_backtrack_frames,
                        )?;
                        pc = *body_pc;
                    }
                }
                Some(Instruction::ZeroWidthGuardStart { gid }) => {
                    // Record cursor byte offset; only log undo entry when a backtrack frame exists.
                    if let Some(guard) = guards.get_mut(*gid) {
                        if !backtrack_stack.is_empty() {
                            try_push_bounded(
                                undo_log,
                                UndoEntry::Guard {
                                    gid: *gid,
                                    prev: *guard,
                                },
                                env.max_undo_entries,
                            )?;
                        }
                        *guard = Some(pos);
                    }
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::ZeroWidthGuardCheck { gid, cid, min }) => {
                    let count = counters.get(*cid).copied().unwrap_or(0);
                    let prev_pos = guards.get(*gid).and_then(|g| *g);
                    // Once mandatory iterations (`count >= min`) are satisfied, an iteration that
                    // consumed zero bytes (`prev_pos == Some(pos)`) must fail to prevent spinning.
                    if count >= *min && prev_pos == Some(pos) {
                        failed = true;
                    } else {
                        pc = pc.saturating_add(1);
                    }
                }
                Some(Instruction::CounterIncJump { cid, loop_head_pc }) => {
                    // Log prior counter value only when a backtrack frame exists, increment saturatingly,
                    // and loop back to `CounterBranch`.
                    if let Some(counter) = counters.get_mut(*cid) {
                        if !backtrack_stack.is_empty() {
                            try_push_bounded(
                                undo_log,
                                UndoEntry::Counter {
                                    cid: *cid,
                                    prev: *counter,
                                },
                                env.max_undo_entries,
                            )?;
                        }
                        *counter = counter.saturating_add(1);
                    }
                    pc = *loop_head_pc;
                }
                Some(Instruction::Lookaround {
                    kind,
                    sub_program,
                    min_chars,
                    max_chars,
                }) => {
                    // Defer evaluation until after dropping `frame` so child depth `depth + 1` can be borrowed.
                    lookaround_req = Some((*kind, sub_program, *min_chars, *max_chars));
                }
                None => failed = true,
            }
        }

        // Execute deferred lookaround assertion with full mutable access to `scratch`.
        if let Some((kind, sub_program, min_chars, max_chars)) = lookaround_req {
            let call = LookaroundCall {
                kind,
                sub_program,
                min_chars,
                max_chars,
                text: env.text,
                pos,
                anchor_g_pos: env.anchor_g_pos,
                step_limit: env.step_limit,
                max_backtrack_frames: env.max_backtrack_frames,
                max_undo_entries: env.max_undo_entries,
            };
            if eval_lookaround(&call, depth, scratch, steps_remaining, touched_end)? {
                pc = pc.saturating_add(1);
            } else {
                failed = true;
            }
        }

        // On any instruction mismatch, pop the most recent backtrack frame or fail the match.
        if failed {
            let Some(frame) = scratch.frames.get_mut(depth) else {
                return Ok(false);
            };
            let Some((next_pc, next_pos)) = backtrack_frame(frame) else {
                return Ok(false);
            };
            pc = next_pc;
            pos = next_pos;
        }
    }
}

/// Evaluates a zero-width boundary anchor against Java 7 / ICU Unicode rules.
///
/// Implements the exact Java/ICU anchor semantics required by DFDL Section 19:
/// - `\A` / `\z` match strictly at `0` / `text.len()`.
/// - `\G` matches strictly at `anchor_g_pos` (start of current search/match).
/// - `^` (`StartOfLine`) matches at `0`, or after any line terminator when `multiline` is
///   `true` (excluding the interior of `\r\n` and excluding EOF).
/// - `$` (`EndOfLine`) matches at `text.len()`, before any line terminator when `multiline`
///   is `true` (excluding the interior of `\r\n`), or before a single trailing line terminator
///   at EOF when `multiline` is `false`.
/// - `\Z` (`EndOfInputLine`) matches at `text.len()` or before a single trailing line terminator.
/// - `\b` / `\B` classify Unicode word characters via `is_unicode_word_char` (`UNICODE_CHARACTER_CLASS`).
///
/// # Arguments
///
/// * `kind` - Specific boundary anchor flavor (including baked-in `multiline` flag).
/// * `text` - Full UTF-8 input string.
/// * `pos` - Current 0-based UTF-8 byte offset in `text`.
/// * `anchor_g_pos` - 0-based UTF-8 byte offset of the `\G` previous-match-end anchor.
///
/// # Returns
///
/// `true` if the zero-width anchor holds at `pos`, `false` otherwise.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Boundary matchers (`^`, `$`, `\A`, `\Z`, `\z`, `\G`, `\b`, `\B`)
fn eval_anchor(kind: AnchorKind, text: &str, pos: usize, anchor_g_pos: usize) -> bool {
    match kind {
        AnchorKind::StartOfInput => pos == 0,
        AnchorKind::EndOfInput => pos == text.len(),
        AnchorKind::EndOfPrevMatch => pos == anchor_g_pos,
        AnchorKind::StartOfLine { multiline } => {
            if pos == 0 {
                return true;
            }
            // Non-multiline `^` matches only at byte 0; multiline `^` never matches at EOF.
            if !multiline || pos == text.len() {
                return false;
            }
            // In multiline mode, match after any line terminator (and not between `\r` and `\n`, nor at EOF).
            let prev = text.get(..pos).and_then(|s| s.chars().next_back());
            let curr = text.get(pos..).and_then(|s| s.chars().next());
            if prev == Some('\r') && curr == Some('\n') {
                return false;
            }
            prev.is_some_and(is_line_terminator)
        }
        AnchorKind::EndOfLine { multiline } => {
            if pos == text.len() {
                return true;
            }
            let curr = text.get(pos..).and_then(|s| s.chars().next());
            let prev = text.get(..pos).and_then(|s| s.chars().next_back());
            if multiline {
                // Never split a `\r\n` CRLF pair in multiline `$` matching.
                if prev == Some('\r') && curr == Some('\n') {
                    return false;
                }
                curr.is_some_and(is_line_terminator)
            } else {
                // Non-multiline `$` in Java/ICU matches before a final line terminator just before EOF.
                matches_before_final_line_terminator(text, pos)
            }
        }
        AnchorKind::EndOfInputLine => {
            // `\Z` behaves like non-multiline `$`: EOF or immediately before final line terminator.
            pos == text.len() || matches_before_final_line_terminator(text, pos)
        }
        AnchorKind::WordBoundary | AnchorKind::NonWordBoundary => {
            // Out-of-bounds sides (before byte 0 or at EOF) are treated as non-word characters.
            let left_is_word = text
                .get(..pos)
                .and_then(|s| s.chars().next_back())
                .is_some_and(is_unicode_word_char);
            let right_is_word = text
                .get(pos..)
                .and_then(|s| s.chars().next())
                .is_some_and(is_unicode_word_char);
            // Word boundary holds strictly when wordness differs across `pos`.
            let is_boundary = left_is_word != right_is_word;
            if kind == AnchorKind::WordBoundary {
                is_boundary
            } else {
                !is_boundary
            }
        }
    }
}

/// Checks if `pos` sits immediately before a single trailing `\r\n` or line terminator at EOF.
///
/// Treats `\r\n` as a single atomic terminator sequence and checks all single-code-point
/// line terminators recognized by [`is_line_terminator`] (`\n`, `\r`, `\u{0085}`, `\u{2028}`,
/// `\u{2029}`). Used by both non-multiline `$` and `\Z`.
///
/// # Arguments
///
/// * `text` - Full UTF-8 input string.
/// * `pos` - 0-based UTF-8 byte offset to test.
///
/// # Returns
///
/// `true` when `text[pos..]` is exactly `"\r\n"` or a single [`is_line_terminator`] scalar.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Java 7 / ICU `$` and `\Z` final-terminator behavior
fn matches_before_final_line_terminator(text: &str, pos: usize) -> bool {
    let Some(tail) = text.get(pos..) else {
        return false;
    };
    // Match `\r\n` atomically before testing single-character terminators.
    if tail == "\r\n" {
        return true;
    }
    let mut chars = tail.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    // Succeed only if `tail` consists of one line-terminator character and nothing after it.
    is_line_terminator(first) && chars.next().is_none()
}

/// Mutable step budget threaded through regex VM helpers so lookbehind and backref loops
/// enforce `step_limit` identically to the main bytecode dispatch loop (`AUD-03`).
struct StepBudget<'a> {
    remaining: &'a mut usize,
    limit: usize,
}

impl StepBudget<'_> {
    #[inline]
    fn debit(&mut self) -> Result<(), MatchError> {
        if *self.remaining == 0 {
            return Err(MatchError::StepLimitExceeded { limit: self.limit });
        }
        *self.remaining = self.remaining.saturating_sub(1);
        Ok(())
    }
}

/// Matches a backreference to capture group `index` at `pos`, returning the new byte offset.
///
/// Looks up the start/end byte offsets of 1-based capturing group `index` in `slots`.
/// Following Java/DFDL semantics, an unset capturing group (e.g. a branch that did not
/// execute or a forward reference before capture) unconditionally fails to match (`None`).
/// When `case_insensitive` is `true`, comparison proceeds Unicode scalar by scalar via
/// [`chars_equal_case_insensitive`] so characters with different UTF-8 byte lengths
/// (e.g., ASCII `'k'` vs `'K'` Kelvin sign, or `'ß'`/`'ſ'` folding) advance `pos` by the
/// target slice's actual byte length.
///
/// # Arguments
///
/// * `slots` - Current VM capture slot table (`2 * index` start, `2 * index + 1` end).
/// * `index` - 1-based capture group number.
/// * `case_insensitive` - Whether `(?i)` `UNICODE_CASE` simple folding is active.
/// * `text` - Full UTF-8 input string.
/// * `pos` - Current 0-based UTF-8 byte offset in `text`.
///
/// # Returns
///
/// `Some(new_pos)` with the updated UTF-8 byte offset after consuming the matched substring,
/// or `None` if the group is unset, out of range, or the text at `pos..` does not match.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Backreferences (`\n`, `\k<name>`) and `UNICODE_CASE`
fn eval_backref(
    slots: &[Option<usize>],
    index: usize,
    case_insensitive: bool,
    env: &VmRunEnv<'_>,
    pos: usize,
    steps_remaining: &mut usize,
    touched_end: &mut bool,
) -> Result<Option<usize>, MatchError> {
    let text = env.text;
    let mut budget = StepBudget {
        remaining: steps_remaining,
        limit: env.step_limit,
    };
    // Compute `(2 * index, 2 * index + 1)` with overflow protection.
    let Some(start_slot) = index.checked_mul(2) else {
        return Ok(None);
    };
    let Some(end_slot) = start_slot.checked_add(1) else {
        return Ok(None);
    };
    let Some(&Some(s)) = slots.get(start_slot) else {
        return Ok(None);
    };
    let Some(&Some(e)) = slots.get(end_slot) else {
        return Ok(None);
    };
    let (Some(captured), Some(tail)) = (text.get(s..e), text.get(pos..)) else {
        return Ok(None);
    };

    if !case_insensitive {
        // Debit one VM step per compared byte so large backreferences cannot bypass `max_steps` (`AUD-03`).
        let cap_bytes = captured.as_bytes();
        let tail_bytes = tail.as_bytes();
        let mut i: usize = 0;
        while i < cap_bytes.len() {
            budget.debit()?;
            let Some(&tb) = tail_bytes.get(i) else {
                // Reached end of input before completing the backreference match.
                *touched_end = true;
                return Ok(None);
            };
            if cap_bytes.get(i) != Some(&tb) {
                return Ok(None);
            }
            i = i.saturating_add(1);
        }
        let end_pos = pos.saturating_add(captured.len());
        if end_pos >= text.len() {
            *touched_end = true;
        }
        return Ok(Some(end_pos));
    }

    // Compare scalar-by-scalar under `UNICODE_CASE` because folded pairs may differ in UTF-8 byte length.
    let mut cap_chars = captured.chars();
    let mut tail_chars = tail.chars();
    let mut advanced: usize = 0;
    loop {
        match (cap_chars.next(), tail_chars.next()) {
            (None, _) => {
                let end_pos = pos.saturating_add(advanced);
                if end_pos >= text.len() {
                    *touched_end = true;
                }
                return Ok(Some(end_pos));
            }
            (Some(_), None) => {
                *touched_end = true;
                return Ok(None);
            }
            (Some(c1), Some(c2)) => {
                budget.debit()?;
                if !chars_equal_case_insensitive(c1, c2) {
                    return Ok(None);
                }
                advanced = advanced.saturating_add(c2.len_utf8());
            }
        }
    }
}

/// Evaluates positive/negative lookahead and bounded lookbehind sub-programs.
///
/// Allocates or reuses `scratch.frames[depth + 1]`, seeds the child's capture slots from
/// the parent frame so backreferences inside the assertion see prior captures, and runs
/// [`run_vm_at`] on `call.sub_program`:
/// - **Positive lookahead (`(?=...)`)**: runs anchored at `call.pos` with `required_end = None`
///   and propagates any updated capture slots into the parent's `undo_log` on success.
/// - **Negative lookahead (`(?!...)`)**: succeeds iff running at `call.pos` fails; inner
///   captures are never propagated.
/// - **Lookbehind (`(?<=...)`, `(?<!...)`)**: collects valid UTF-8 start offsets
///   `min_chars..=max_chars` characters before `call.pos` via [`collect_lookbehind_starts`],
///   then tests each start offset with `required_end = Some(call.pos)` so the sub-program
///   must end strictly at `call.pos`. Positive lookbehind stops at the first matching start
///   and propagates captures; negative lookbehind succeeds iff every candidate fails.
///
/// # Arguments
///
/// * `call` - Lookaround instruction specification and parent cursor context.
/// * `depth` - Current parent VM nesting depth (`0..=MAX_LOOKAROUND_DEPTH`).
/// * `scratch` - Multi-depth reusable VM scratch buffers.
/// * `steps_remaining` - Shared step budget decremented across child VM execution.
///
/// # Returns
///
/// `Ok(true)` if the zero-width lookaround assertion holds at `call.pos`, `Ok(false)` if it fails.
///
/// # Errors
///
/// Returns [`MatchError::LookaroundDepthExceeded`] if `depth + 1 > MAX_LOOKAROUND_DEPTH`,
/// or propagates [`MatchError::StepLimitExceeded`] / [`MatchError::BacktrackLimitExceeded`]
/// from the child VM execution or slot-undo propagation.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Positive/negative lookahead and bounded lookbehind assertions
fn eval_lookaround(
    call: &LookaroundCall<'_>,
    depth: usize,
    scratch: &mut VmScratch,
    steps_remaining: &mut usize,
    touched_end: &mut bool,
) -> Result<bool, MatchError> {
    // Enforce hard nesting cap before growing `scratch.frames`.
    let child_depth = depth.saturating_add(1);
    if child_depth > MAX_LOOKAROUND_DEPTH {
        return Err(MatchError::LookaroundDepthExceeded {
            limit: MAX_LOOKAROUND_DEPTH,
        });
    }
    while scratch.frames.len() <= child_depth {
        scratch.frames.push(VmScratchFrame::default());
    }

    // Seed child slots with parent's current captures while resetting child counters/stacks.
    let prepare_child = |scratch: &mut VmScratch| {
        let (left, right) = scratch.frames.split_at_mut(child_depth);
        if let (Some(parent), Some(child)) = (left.last(), right.first_mut()) {
            child.prepare_for(call.sub_program, Some(&parent.slots));
        }
    };
    // Commit capture updates from a succeeding positive lookaround into the parent's undo log.
    let propagate_child_slots = |scratch: &mut VmScratch| -> Result<(), MatchError> {
        let (left, right) = scratch.frames.split_at_mut(child_depth);
        if let (Some(parent), Some(child)) = (left.last_mut(), right.first()) {
            apply_slot_updates(
                &mut parent.slots,
                &child.slots,
                &mut parent.undo_log,
                call.max_undo_entries,
                !parent.backtrack_stack.is_empty(),
            )?;
        }
        Ok(())
    };

    // Child sub-program sees the same input string, `\G` anchor, step limit, and stack caps.
    let sub_env = VmRunEnv {
        program: call.sub_program,
        text: call.text,
        anchor_g_pos: call.anchor_g_pos,
        step_limit: call.step_limit,
        max_backtrack_frames: call.max_backtrack_frames,
        max_undo_entries: call.max_undo_entries,
    };

    match call.kind {
        LookaroundKind::PositiveLookahead => {
            prepare_child(scratch);
            if run_vm_at(
                &sub_env,
                call.pos,
                None,
                child_depth,
                scratch,
                steps_remaining,
                touched_end,
            )? {
                propagate_child_slots(scratch)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        LookaroundKind::NegativeLookahead => {
            prepare_child(scratch);
            let matched = run_vm_at(
                &sub_env,
                call.pos,
                None,
                child_depth,
                scratch,
                steps_remaining,
                touched_end,
            )?;
            // Negative lookahead discards any partial child slots and inverts the match boolean.
            Ok(!matched)
        }
        LookaroundKind::PositiveLookbehind | LookaroundKind::NegativeLookbehind => {
            // Enumerate all candidate UTF-8 byte offsets `min_chars..=max_chars` before `call.pos`,
            // debiting `steps_remaining` for each scanned character (`AUD-03`).
            if let Some(frame) = scratch.frames.get_mut(depth) {
                let mut budget = StepBudget {
                    remaining: steps_remaining,
                    limit: call.step_limit,
                };
                collect_lookbehind_starts(
                    call.text,
                    call.pos,
                    call.min_chars,
                    call.max_chars,
                    &mut scratch.lookbehind_rev,
                    &mut frame.lookbehind_starts,
                    &mut budget,
                )?;
            }
            let num_starts = scratch
                .frames
                .get(depth)
                .map_or(0, |f| f.lookbehind_starts.len());
            let is_positive = matches!(call.kind, LookaroundKind::PositiveLookbehind);

            for idx in 0..num_starts {
                let Some(start_pos) = scratch
                    .frames
                    .get(depth)
                    .and_then(|f| f.lookbehind_starts.get(idx).copied())
                else {
                    break;
                };
                prepare_child(scratch);
                // Require the lookbehind sub-program to end strictly at `call.pos`.
                if run_vm_at(
                    &sub_env,
                    start_pos,
                    Some(call.pos),
                    child_depth,
                    scratch,
                    steps_remaining,
                    touched_end,
                )? {
                    if is_positive {
                        propagate_child_slots(scratch)?;
                        return Ok(true);
                    }
                    // A single matching candidate falsifies a negative lookbehind immediately.
                    return Ok(false);
                }
            }
            // No candidate matched: positive fails (`false`), negative succeeds (`true`).
            Ok(!is_positive)
        }
    }
}

/// Records changed capture slots from a positive lookaround into the parent `undo_log`.
///
/// Only slots whose `Option<usize>` offset changed during the lookaround are logged and
/// updated, so parent backtracking past the lookaround instruction cleanly reverts those
/// captures just like ordinary `SaveSlot` instructions.
///
/// # Arguments
///
/// * `slots` - Mutable capture slot slice of the parent [`VmScratchFrame`].
/// * `new_slots` - Final capture slot slice produced by the succeeding child lookaround.
/// * `undo_log` - Parent frame's undo log receiving one [`UndoEntry::Slot`] per changed slot.
///
/// # Returns
///
/// `Ok(())` once all modified slots are logged and applied.
///
/// # Errors
///
/// Returns [`MatchError::BacktrackLimitExceeded`] if appending to `undo_log` exceeds
/// [`DEFAULT_MAX_UNDO_ENTRIES`] or fails fallible memory reservation.
fn apply_slot_updates(
    slots: &mut [Option<usize>],
    new_slots: &[Option<usize>],
    undo_log: &mut Vec<UndoEntry>,
    max_undo_entries: usize,
    record_undo: bool,
) -> Result<(), MatchError> {
    for (idx, (curr, &next)) in slots.iter_mut().zip(new_slots.iter()).enumerate() {
        if *curr != next {
            // Log original parent value only when an outer backtrack frame exists.
            if record_undo {
                try_push_bounded(
                    undo_log,
                    UndoEntry::Slot {
                        slot: idx,
                        prev: *curr,
                    },
                    max_undo_entries,
                )?;
            }
            *curr = next;
        }
    }
    Ok(())
}

/// Collects candidate start byte offsets ending at `pos` for char counts `min_chars..=max_chars`
/// into reusable buffers without intermediate allocations.
///
/// Scans `text[..pos]` backward by Unicode scalar boundaries using `char_indices().rev()`,
/// stopping as soon as `max_chars` characters have been collected (plus `pos` itself at
/// index `0` for `0`-char lookbehinds). Emits offsets into `out` in ascending character-count
/// order (`k = min_chars ..= min(max_chars, available_chars)`), which matches Java's
/// closest-to-cursor search order for positive lookbehind.
///
/// # Arguments
///
/// * `text` - Full UTF-8 input string.
/// * `pos` - 0-based UTF-8 byte offset where the lookbehind match must end.
/// * `min_chars` - Minimum number of Unicode scalar values the lookbehind can match.
/// * `max_chars` - Maximum number of Unicode scalar values the lookbehind can match.
/// * `rev_offsets` - Reusable temporary buffer indexed by backward character count `k`.
/// * `out` - Output buffer populated with valid candidate start byte offsets.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229) — Bounded-length lookbehind evaluation
fn collect_lookbehind_starts(
    text: &str,
    pos: usize,
    min_chars: usize,
    max_chars: usize,
    rev_offsets: &mut Vec<usize>,
    out: &mut Vec<usize>,
    budget: &mut StepBudget<'_>,
) -> Result<(), MatchError> {
    rev_offsets.clear();
    out.clear();
    // Bail out safely if `pos` is out of bounds or not on a UTF-8 character boundary.
    let Some(prefix) = text.get(..pos) else {
        return Ok(());
    };
    // Index 0 corresponds to 0 characters before `pos` (the offset `pos` itself).
    rev_offsets.push(pos);
    for (byte_off, _) in prefix.char_indices().rev() {
        // Debit one step per scanned character so wide bounded lookbehinds respect `max_steps` (`AUD-03`).
        budget.debit()?;
        rev_offsets.push(byte_off);
        // Stop once indices `0..=max_chars` (at most `max_chars + 1` entries) are recorded.
        if rev_offsets.len() > max_chars {
            break;
        }
    }

    // Emit candidate start offsets for character counts in `min_chars..=max_chars` available before `pos`.
    let max_idx = max_chars.min(rev_offsets.len().saturating_sub(1));
    let mut k = min_chars;
    while k <= max_idx {
        budget.debit()?;
        if let Some(&byte_off) = rev_offsets.get(k) {
            out.push(byte_off);
        }
        k = k.saturating_add(1);
    }
    Ok(())
}
