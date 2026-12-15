//! Iterative backtracking Virtual Machine for DFDL 1.0 Section 19 regular expressions.
//!
//! Executes bytecode [`Program`]s compiled by [`crate::compiler`] with full support for:
//! - Possessive quantifiers and atomic groups `(?>...)` via atomic backtrack pruning
//! - Positive/negative lookahead (`(?=...)`, `(?!...)`) and bounded lookbehind (`(?<=...)`, `(?<!...)`)
//! - Numbered and named backreferences (`\1`, `\k<name>`) with `UNICODE_CASE` folding
//! - Accurate Java 7 / ICU boundary anchors (`^`, `$`, `\A`, `\Z`, `\z`, `\G`, `\b`, `\B`)
//! - Zero-width infinite-loop protection and configurable step budgets against ReDoS
//!
//! Normative reference: [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [DFDL 1.0 §12.3.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570155), [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234).

use alloc::vec::Vec;

use crate::ast::{AnchorKind, LookaroundKind};
use crate::compiler::{Instruction, Program, StartPrefilter};
use crate::error::MatchError;
use crate::unicode::{
    chars_equal_case_insensitive, class_contains, is_line_terminator, is_unicode_word_char,
};

/// Result returned by VM capture execution: `slots[0..2]` is overall match span.
pub type VmSlots = Vec<Option<usize>>;

/// Undo record restored on backtrack to revert VM registers cleanly.
#[derive(Debug, Clone, Copy)]
enum UndoEntry {
    /// Restore capture slot `slot` to `prev`.
    Slot { slot: usize, prev: Option<usize> },
    /// Restore loop counter `cid` to `prev`.
    Counter { cid: usize, prev: u32 },
    /// Restore zero-width guard `gid` to `prev`.
    Guard { gid: usize, prev: Option<usize> },
}

/// Backtrack choice frame pushed at `Split` and `CounterBranch` instructions.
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
const MAX_LOOKAROUND_DEPTH: usize = 32;

/// Maximum backtrack choice frames permitted on `backtrack_stack` per VM frame (OOM guard).
pub const DEFAULT_MAX_BACKTRACK_FRAMES: usize = 4_194_304;

/// Maximum undo log entries permitted on `undo_log` per VM frame (OOM guard).
pub const DEFAULT_MAX_UNDO_ENTRIES: usize = 8_388_608;

#[inline]
fn try_push_bounded<T>(
    vec: &mut Vec<T>,
    val: T,
    max_len: usize,
) -> Result<(), MatchError> {
    if vec.len() >= max_len {
        return Err(MatchError::BacktrackLimitExceeded { limit: max_len });
    }
    vec.try_reserve(1)
        .map_err(|_| MatchError::BacktrackLimitExceeded { limit: vec.capacity() })?;
    vec.push(val);
    Ok(())
}

/// Reusable per-depth VM register buffers.
#[derive(Debug, Clone, Default)]
struct VmScratchFrame {
    slots: Vec<Option<usize>>,
    counters: Vec<u32>,
    guards: Vec<Option<usize>>,
    undo_log: Vec<UndoEntry>,
    atomic_stack: Vec<usize>,
    backtrack_stack: Vec<BacktrackFrame>,
    lookbehind_starts: Vec<usize>,
}

impl VmScratchFrame {
    fn prepare_for(&mut self, program: &Program, initial_slots: Option<&[Option<usize>]>) {
        let slot_len = program.capture_count.saturating_add(1).saturating_mul(2);
        self.slots.clear();
        if let Some(init) = initial_slots {
            self.slots.extend_from_slice(init);
            if self.slots.len() < slot_len {
                self.slots.resize(slot_len, None);
            }
        } else {
            self.slots.resize(slot_len, None);
        }
        self.counters.clear();
        self.counters.resize(program.counter_count, 0);
        self.guards.clear();
        self.guards.resize(program.guard_count, None);
        self.undo_log.clear();
        self.atomic_stack.clear();
        self.backtrack_stack.clear();
    }
}

/// Reusable working buffers for iterative backtracking VM invocations and nested lookarounds.
#[derive(Debug, Clone, Default)]
pub(crate) struct VmScratch {
    frames: Vec<VmScratchFrame>,
    lookbehind_rev: Vec<usize>,
}

impl VmScratch {
    /// Creates an empty [`VmScratch`] with zero initial heap allocations.
    pub(crate) const fn new() -> Self {
        Self {
            frames: Vec::new(),
            lookbehind_rev: Vec::new(),
        }
    }

    /// Allocates empty scratch buffers sized for `program`.
    pub(crate) fn for_program(program: &Program) -> Self {
        let mut s = Self::new();
        s.prepare_for(program, None);
        s
    }

    /// Resets depth-0 scratch registers for `program` in place without deallocating buffer capacity.
    pub(crate) fn prepare_for(&mut self, program: &Program, initial_slots: Option<&[Option<usize>]>) {
        if self.frames.is_empty() {
            self.frames.push(VmScratchFrame::default());
        }
        if let Some(frame0) = self.frames.first_mut() {
            frame0.prepare_for(program, initial_slots);
        }
    }
}

/// Immutable execution environment shared across backtracking frames for a single match attempt.
struct VmRunEnv<'a> {
    program: &'a Program,
    text: &'a str,
    anchor_g_pos: usize,
    step_limit: usize,
}

/// Lookaround sub-program specification passed to [`eval_lookaround`].
struct LookaroundCall<'a> {
    kind: LookaroundKind,
    sub_program: &'a Program,
    min_chars: usize,
    max_chars: usize,
    text: &'a str,
    pos: usize,
    anchor_g_pos: usize,
    step_limit: usize,
}

/// Searches `text` starting at UTF-8 offsets `start..=text.len()` until first match,
/// reusing caller-supplied `scratch` buffers to avoid heap allocations across matches.
///
/// # Errors
/// Returns [`MatchError::StepLimitExceeded`] if total steps exceed `max_steps`, or
/// [`MatchError::LookaroundDepthExceeded`] if nested lookarounds exceed `MAX_LOOKAROUND_DEPTH`.
pub(crate) fn vm_search_from_with_scratch(
    program: &Program,
    text: &str,
    min_start: usize,
    max_steps: usize,
    scratch: &mut VmScratch,
) -> Result<Option<VmSlots>, MatchError> {
    let mut steps_remaining = max_steps;
    let env = VmRunEnv {
        program,
        text,
        anchor_g_pos: min_start,
        step_limit: max_steps,
    };

    let mut pos = min_start.min(text.len());
    while pos <= text.len() {
        let next_ch = text.get(pos..).and_then(|s| s.chars().next());
        let prefix_ok = match &program.start_prefilter {
            StartPrefilter::None => true,
            prefilter => next_ch.is_some_and(|ch| prefilter.matches_char(ch)),
        };
        if prefix_ok && text.is_char_boundary(pos) {
            scratch.prepare_for(program, None);
            if run_vm_at(&env, pos, None, 0, scratch, &mut steps_remaining)? {
                return Ok(scratch.frames.first().map(|f| f.slots.clone()));
            }
        }
        let Some(ch) = next_ch else {
            break;
        };
        pos = pos.saturating_add(ch.len_utf8());
    }

    Ok(None)
}

/// Searches `text` starting at UTF-8 offsets `start..=text.len()` until first match.
///
/// Reuses internal scratch buffers across candidate start offsets.
///
/// # Errors
/// Returns [`MatchError::StepLimitExceeded`] if total steps exceed `max_steps`.
pub fn vm_search_from(
    program: &Program,
    text: &str,
    min_start: usize,
    max_steps: usize,
) -> Result<Option<VmSlots>, MatchError> {
    let mut scratch = VmScratch::for_program(program);
    vm_search_from_with_scratch(program, text, min_start, max_steps, &mut scratch)
}

/// Matches `program` anchored strictly at byte offset `start` in `text`,
/// reusing caller-supplied `scratch` buffers.
///
/// # Errors
/// Returns [`MatchError::StepLimitExceeded`] if step budget `max_steps` is exhausted.
pub(crate) fn vm_match_anchored_with_scratch(
    program: &Program,
    text: &str,
    start: usize,
    required_end: Option<usize>,
    max_steps: usize,
    scratch: &mut VmScratch,
) -> Result<Option<VmSlots>, MatchError> {
    let mut steps_remaining = max_steps;
    let env = VmRunEnv {
        program,
        text,
        anchor_g_pos: start,
        step_limit: max_steps,
    };
    scratch.prepare_for(program, None);
    if run_vm_at(&env, start, required_end, 0, scratch, &mut steps_remaining)? {
        Ok(scratch.frames.first().map(|f| f.slots.clone()))
    } else {
        Ok(None)
    }
}

/// Matches `program` anchored strictly at byte offset `start` in `text`.
///
/// If `required_end` is `Some(end_pos)`, backtracking continues until the overall match ends
/// strictly at `end_pos` (used for full-string matches such as `a|ab` on `"ab"`).
///
/// # Errors
/// Returns [`MatchError::StepLimitExceeded`] if step budget `max_steps` is exhausted.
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
fn backtrack_frame(frame: &mut VmScratchFrame) -> Option<(usize, usize)> {
    let bt = frame.backtrack_stack.pop()?;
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
    if frame.atomic_stack.len() > bt.atomic_len {
        frame.atomic_stack.truncate(bt.atomic_len);
    }
    Some((bt.pc, bt.pos))
}

/// Core iterative backtracking VM loop executing `env.program` at `start_pos` using `scratch.frames[depth]`.
fn run_vm_at(
    env: &VmRunEnv<'_>,
    start_pos: usize,
    required_end: Option<usize>,
    depth: usize,
    scratch: &mut VmScratch,
    steps_remaining: &mut usize,
) -> Result<bool, MatchError> {
    let mut pc: usize = 0;
    let mut pos: usize = start_pos;

    loop {
        if *steps_remaining == 0 {
            return Err(MatchError::StepLimitExceeded {
                limit: env.step_limit,
            });
        }
        *steps_remaining = steps_remaining.saturating_sub(1);

        let instr = env.program.instructions.get(pc);
        let mut failed = false;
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
                    if required_end.is_none_or(|req| req == pos) {
                        return Ok(true);
                    }
                    failed = true;
                }
                Some(Instruction::Char {
                    ch,
                    case_insensitive,
                }) => {
                    let next_ch = env.text.get(pos..).and_then(|s| s.chars().next());
                    match next_ch {
                        Some(actual)
                            if (*case_insensitive && chars_equal_case_insensitive(*ch, actual))
                                || (!*case_insensitive && *ch == actual) =>
                        {
                            pos = pos.saturating_add(actual.len_utf8());
                            pc = pc.saturating_add(1);
                        }
                        _ => failed = true,
                    }
                }
                Some(Instruction::Class(cls)) => {
                    let next_ch = env.text.get(pos..).and_then(|s| s.chars().next());
                    match next_ch {
                        Some(actual) if class_contains(cls, actual) => {
                            pos = pos.saturating_add(actual.len_utf8());
                            pc = pc.saturating_add(1);
                        }
                        _ => failed = true,
                    }
                }
                Some(Instruction::Anchor(kind)) => {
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
                    try_push_bounded(
                        backtrack_stack,
                        BacktrackFrame {
                            pc: *second,
                            pos,
                            undo_len: undo_log.len(),
                            atomic_len: atomic_stack.len(),
                        },
                        DEFAULT_MAX_BACKTRACK_FRAMES,
                    )?;
                    pc = *first;
                }
                Some(Instruction::SaveSlot(slot_idx)) => {
                    if let Some(slot) = slots.get_mut(*slot_idx) {
                        try_push_bounded(
                            undo_log,
                            UndoEntry::Slot {
                                slot: *slot_idx,
                                prev: *slot,
                            },
                            DEFAULT_MAX_UNDO_ENTRIES,
                        )?;
                        *slot = Some(pos);
                    }
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::Backref {
                    index,
                    case_insensitive,
                }) => {
                    if let Some(new_pos) =
                        eval_backref(slots, *index, *case_insensitive, env.text, pos)
                    {
                        pos = new_pos;
                        pc = pc.saturating_add(1);
                    } else {
                        failed = true;
                    }
                }
                Some(Instruction::AtomicPush) => {
                    try_push_bounded(atomic_stack, backtrack_stack.len(), DEFAULT_MAX_BACKTRACK_FRAMES)?;
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::AtomicPop) => {
                    if let Some(barrier_len) = atomic_stack.pop() {
                        if backtrack_stack.len() > barrier_len {
                            backtrack_stack.truncate(barrier_len);
                        }
                    }
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::CounterInit(cid)) => {
                    if let Some(counter) = counters.get_mut(*cid) {
                        try_push_bounded(
                            undo_log,
                            UndoEntry::Counter {
                                cid: *cid,
                                prev: *counter,
                            },
                            DEFAULT_MAX_UNDO_ENTRIES,
                        )?;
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
                        pc = *body_pc;
                    } else if max.is_some_and(|m| count >= m) {
                        pc = *next_pc;
                    } else if *reluctant {
                        try_push_bounded(
                            backtrack_stack,
                            BacktrackFrame {
                                pc: *body_pc,
                                pos,
                                undo_len: undo_log.len(),
                                atomic_len: atomic_stack.len(),
                            },
                            DEFAULT_MAX_BACKTRACK_FRAMES,
                        )?;
                        pc = *next_pc;
                    } else {
                        try_push_bounded(
                            backtrack_stack,
                            BacktrackFrame {
                                pc: *next_pc,
                                pos,
                                undo_len: undo_log.len(),
                                atomic_len: atomic_stack.len(),
                            },
                            DEFAULT_MAX_BACKTRACK_FRAMES,
                        )?;
                        pc = *body_pc;
                    }
                }
                Some(Instruction::ZeroWidthGuardStart { gid }) => {
                    if let Some(guard) = guards.get_mut(*gid) {
                        try_push_bounded(
                            undo_log,
                            UndoEntry::Guard {
                                gid: *gid,
                                prev: *guard,
                            },
                            DEFAULT_MAX_UNDO_ENTRIES,
                        )?;
                        *guard = Some(pos);
                    }
                    pc = pc.saturating_add(1);
                }
                Some(Instruction::ZeroWidthGuardCheck { gid, cid, min }) => {
                    let count = counters.get(*cid).copied().unwrap_or(0);
                    let prev_pos = guards.get(*gid).and_then(|g| *g);
                    if count >= *min && prev_pos == Some(pos) {
                        failed = true;
                    } else {
                        pc = pc.saturating_add(1);
                    }
                }
                Some(Instruction::CounterIncJump { cid, loop_head_pc }) => {
                    if let Some(counter) = counters.get_mut(*cid) {
                        try_push_bounded(
                            undo_log,
                            UndoEntry::Counter {
                                cid: *cid,
                                prev: *counter,
                            },
                            DEFAULT_MAX_UNDO_ENTRIES,
                        )?;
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
                    lookaround_req = Some((*kind, sub_program, *min_chars, *max_chars));
                }
                None => failed = true,
            }
        }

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
            };
            if eval_lookaround(&call, depth, scratch, steps_remaining)? {
                pc = pc.saturating_add(1);
            } else {
                failed = true;
            }
        }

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
fn eval_anchor(kind: AnchorKind, text: &str, pos: usize, anchor_g_pos: usize) -> bool {
    match kind {
        AnchorKind::StartOfInput => pos == 0,
        AnchorKind::EndOfInput => pos == text.len(),
        AnchorKind::EndOfPrevMatch => pos == anchor_g_pos,
        AnchorKind::StartOfLine { multiline } => {
            if pos == 0 {
                return true;
            }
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
            pos == text.len() || matches_before_final_line_terminator(text, pos)
        }
        AnchorKind::WordBoundary | AnchorKind::NonWordBoundary => {
            let left_is_word = text
                .get(..pos)
                .and_then(|s| s.chars().next_back())
                .is_some_and(is_unicode_word_char);
            let right_is_word = text
                .get(pos..)
                .and_then(|s| s.chars().next())
                .is_some_and(is_unicode_word_char);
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
fn matches_before_final_line_terminator(text: &str, pos: usize) -> bool {
    let Some(tail) = text.get(pos..) else {
        return false;
    };
    if tail == "\r\n" {
        return true;
    }
    let mut chars = tail.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    is_line_terminator(first) && chars.next().is_none()
}

/// Matches a backreference to capture group `index` at `pos`, returning the new byte offset.
fn eval_backref(
    slots: &[Option<usize>],
    index: usize,
    case_insensitive: bool,
    text: &str,
    pos: usize,
) -> Option<usize> {
    let start_slot = index.checked_mul(2)?;
    let end_slot = start_slot.checked_add(1)?;
    let cap_start = *slots.get(start_slot)?;
    let cap_end = *slots.get(end_slot)?;
    let (s, e) = (cap_start?, cap_end?);
    let captured = text.get(s..e)?;
    let tail = text.get(pos..)?;

    if !case_insensitive {
        if tail.starts_with(captured) {
            return Some(pos.saturating_add(captured.len()));
        }
        return None;
    }

    let mut cap_chars = captured.chars();
    let mut tail_chars = tail.chars();
    let mut advanced: usize = 0;
    loop {
        match (cap_chars.next(), tail_chars.next()) {
            (None, _) => return Some(pos.saturating_add(advanced)),
            (Some(_), None) => return None,
            (Some(c1), Some(c2)) => {
                if !chars_equal_case_insensitive(c1, c2) {
                    return None;
                }
                advanced = advanced.saturating_add(c2.len_utf8());
            }
        }
    }
}

/// Evaluates positive/negative lookahead and bounded lookbehind sub-programs.
fn eval_lookaround(
    call: &LookaroundCall<'_>,
    depth: usize,
    scratch: &mut VmScratch,
    steps_remaining: &mut usize,
) -> Result<bool, MatchError> {
    let child_depth = depth.saturating_add(1);
    if child_depth > MAX_LOOKAROUND_DEPTH {
        return Err(MatchError::LookaroundDepthExceeded {
            limit: MAX_LOOKAROUND_DEPTH,
        });
    }
    while scratch.frames.len() <= child_depth {
        scratch.frames.push(VmScratchFrame::default());
    }

    let prepare_child = |scratch: &mut VmScratch| {
        let (left, right) = scratch.frames.split_at_mut(child_depth);
        if let (Some(parent), Some(child)) = (left.last(), right.first_mut()) {
            child.prepare_for(call.sub_program, Some(&parent.slots));
        }
    };
    let propagate_child_slots = |scratch: &mut VmScratch| -> Result<(), MatchError> {
        let (left, right) = scratch.frames.split_at_mut(child_depth);
        if let (Some(parent), Some(child)) = (left.last_mut(), right.first()) {
            apply_slot_updates(&mut parent.slots, &child.slots, &mut parent.undo_log)?;
        }
        Ok(())
    };

    let sub_env = VmRunEnv {
        program: call.sub_program,
        text: call.text,
        anchor_g_pos: call.anchor_g_pos,
        step_limit: call.step_limit,
    };

    match call.kind {
        LookaroundKind::PositiveLookahead => {
            prepare_child(scratch);
            if run_vm_at(&sub_env, call.pos, None, child_depth, scratch, steps_remaining)? {
                propagate_child_slots(scratch)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        LookaroundKind::NegativeLookahead => {
            prepare_child(scratch);
            let matched =
                run_vm_at(&sub_env, call.pos, None, child_depth, scratch, steps_remaining)?;
            Ok(!matched)
        }
        LookaroundKind::PositiveLookbehind | LookaroundKind::NegativeLookbehind => {
            if let Some(frame) = scratch.frames.get_mut(depth) {
                collect_lookbehind_starts(
                    call.text,
                    call.pos,
                    call.min_chars,
                    call.max_chars,
                    &mut scratch.lookbehind_rev,
                    &mut frame.lookbehind_starts,
                );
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
                if run_vm_at(
                    &sub_env,
                    start_pos,
                    Some(call.pos),
                    child_depth,
                    scratch,
                    steps_remaining,
                )? {
                    if is_positive {
                        propagate_child_slots(scratch)?;
                        return Ok(true);
                    }
                    return Ok(false);
                }
            }
            Ok(!is_positive)
        }
    }
}

/// Records changed capture slots from a positive lookaround into the parent `undo_log`.
fn apply_slot_updates(
    slots: &mut [Option<usize>],
    new_slots: &[Option<usize>],
    undo_log: &mut Vec<UndoEntry>,
) -> Result<(), MatchError> {
    for (idx, (curr, &next)) in slots.iter_mut().zip(new_slots.iter()).enumerate() {
        if *curr != next {
            try_push_bounded(
                undo_log,
                UndoEntry::Slot {
                    slot: idx,
                    prev: *curr,
                },
                DEFAULT_MAX_UNDO_ENTRIES,
            )?;
            *curr = next;
        }
    }
    Ok(())
}

/// Collects candidate start byte offsets ending at `pos` for char counts `min_chars..=max_chars`
/// into reusable buffers without intermediate allocations.
fn collect_lookbehind_starts(
    text: &str,
    pos: usize,
    min_chars: usize,
    max_chars: usize,
    rev_offsets: &mut Vec<usize>,
    out: &mut Vec<usize>,
) {
    rev_offsets.clear();
    out.clear();
    let Some(prefix) = text.get(..pos) else {
        return;
    };
    rev_offsets.push(pos);
    for (byte_off, _) in prefix.char_indices().rev() {
        rev_offsets.push(byte_off);
        if rev_offsets.len() > max_chars {
            break;
        }
    }

    let max_idx = max_chars.min(rev_offsets.len().saturating_sub(1));
    let mut k = min_chars;
    while k <= max_idx {
        if let Some(&byte_off) = rev_offsets.get(k) {
            out.push(byte_off);
        }
        k = k.saturating_add(1);
    }
}
