//! Iterative backtracking Virtual Machine for DFDL 1.0 Section 19 regular expressions.
//!
//! Executes bytecode [`Program`]s compiled by [`crate::compiler`] with full support for:
//! - Possessive quantifiers and atomic groups `(?>...)` via atomic backtrack pruning
//! - Positive/negative lookahead (`(?=...)`, `(?!...)`) and bounded lookbehind (`(?<=...)`, `(?<!...)`)
//! - Numbered and named backreferences (`\1`, `\k<name>`) with `UNICODE_CASE` folding
//! - Accurate Java 7 / ICU boundary anchors (`^`, `$`, `\A`, `\Z`, `\z`, `\G`, `\b`, `\B`)
//! - Zero-width infinite-loop protection and configurable step budgets against ReDoS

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

/// Reusable working buffers for iterative backtracking VM invocations.
#[derive(Debug, Clone, Default)]
pub(crate) struct VmScratch {
    slots: Vec<Option<usize>>,
    counters: Vec<u32>,
    guards: Vec<Option<usize>>,
    undo_log: Vec<UndoEntry>,
    atomic_stack: Vec<usize>,
    backtrack_stack: Vec<BacktrackFrame>,
}

impl VmScratch {
    /// Creates an empty [`VmScratch`] with zero initial heap allocations.
    pub(crate) const fn new() -> Self {
        Self {
            slots: Vec::new(),
            counters: Vec::new(),
            guards: Vec::new(),
            undo_log: Vec::new(),
            atomic_stack: Vec::new(),
            backtrack_stack: Vec::new(),
        }
    }

    /// Allocates empty scratch buffers sized for `program`.
    pub(crate) fn for_program(program: &Program) -> Self {
        let mut s = Self::new();
        s.prepare_for(program, None);
        s
    }

    /// Resets scratch registers for `program` in place without deallocating buffer capacity.
    pub(crate) fn prepare_for(&mut self, program: &Program, initial_slots: Option<&[Option<usize>]>) {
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

/// Searches `text` starting at UTF-8 offsets `start..=text.len()` until first match,
/// reusing caller-supplied `scratch` buffers to avoid heap allocations across matches.
///
/// # Errors
/// Returns [`MatchError::StepLimitExceeded`] if total steps exceed `max_steps`.
pub(crate) fn vm_search_from_with_scratch(
    program: &Program,
    text: &str,
    min_start: usize,
    max_steps: usize,
    scratch: &mut VmScratch,
) -> Result<Option<VmSlots>, MatchError> {
    let mut steps_remaining = max_steps;

    let mut pos = min_start.min(text.len());
    while pos <= text.len() {
        let next_ch = text.get(pos..).and_then(|s| s.chars().next());
        let prefix_ok = match &program.start_prefilter {
            StartPrefilter::None => true,
            prefilter => next_ch.is_some_and(|ch| prefilter.matches_char(ch)),
        };
        if prefix_ok && text.is_char_boundary(pos) {
            if let Some(matched) = run_vm_at(
                program,
                text,
                pos,
                min_start,
                None,
                None,
                scratch,
                &mut steps_remaining,
                max_steps,
            )? {
                return Ok(Some(matched));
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
    run_vm_at(
        program,
        text,
        start,
        start,
        required_end,
        None,
        scratch,
        &mut steps_remaining,
        max_steps,
    )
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

/// Core iterative backtracking VM loop executing `program` at `start_pos` using `scratch`.
#[allow(clippy::too_many_arguments)]
fn run_vm_at(
    program: &Program,
    text: &str,
    start_pos: usize,
    anchor_g_pos: usize,
    required_end: Option<usize>,
    initial_slots: Option<&[Option<usize>]>,
    scratch: &mut VmScratch,
    steps_remaining: &mut usize,
    step_limit: usize,
) -> Result<Option<VmSlots>, MatchError> {
    scratch.prepare_for(program, initial_slots);
    let slots = &mut scratch.slots;
    let counters = &mut scratch.counters;
    let guards = &mut scratch.guards;
    let undo_log = &mut scratch.undo_log;
    let atomic_stack = &mut scratch.atomic_stack;
    let backtrack_stack = &mut scratch.backtrack_stack;

    let mut pc: usize = 0;
    let mut pos: usize = start_pos;

    loop {
        if *steps_remaining == 0 {
            return Err(MatchError::StepLimitExceeded { limit: step_limit });
        }
        *steps_remaining = steps_remaining.saturating_sub(1);

        let instr = program.instructions.get(pc);
        let mut failed = false;

        match instr {
            Some(Instruction::Match) => {
                if required_end.is_none_or(|req| req == pos) {
                    return Ok(Some(slots.clone()));
                }
                failed = true;
            }
            Some(Instruction::Char {
                ch,
                case_insensitive,
            }) => {
                let next_ch = text.get(pos..).and_then(|s| s.chars().next());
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
                let next_ch = text.get(pos..).and_then(|s| s.chars().next());
                match next_ch {
                    Some(actual) if class_contains(cls, actual) => {
                        pos = pos.saturating_add(actual.len_utf8());
                        pc = pc.saturating_add(1);
                    }
                    _ => failed = true,
                }
            }
            Some(Instruction::Anchor(kind)) => {
                if eval_anchor(*kind, text, pos, anchor_g_pos) {
                    pc = pc.saturating_add(1);
                } else {
                    failed = true;
                }
            }
            Some(Instruction::Jump(target)) => {
                pc = *target;
            }
            Some(Instruction::Split { first, second }) => {
                backtrack_stack.push(BacktrackFrame {
                    pc: *second,
                    pos,
                    undo_len: undo_log.len(),
                    atomic_len: atomic_stack.len(),
                });
                pc = *first;
            }
            Some(Instruction::SaveSlot(slot_idx)) => {
                if let Some(slot) = slots.get_mut(*slot_idx) {
                    undo_log.push(UndoEntry::Slot {
                        slot: *slot_idx,
                        prev: *slot,
                    });
                    *slot = Some(pos);
                }
                pc = pc.saturating_add(1);
            }
            Some(Instruction::Backref {
                index,
                case_insensitive,
            }) => {
                if let Some(new_pos) = eval_backref(slots, *index, *case_insensitive, text, pos) {
                    pos = new_pos;
                    pc = pc.saturating_add(1);
                } else {
                    failed = true;
                }
            }
            Some(Instruction::AtomicPush) => {
                atomic_stack.push(backtrack_stack.len());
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
                    undo_log.push(UndoEntry::Counter {
                        cid: *cid,
                        prev: *counter,
                    });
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
                    backtrack_stack.push(BacktrackFrame {
                        pc: *body_pc,
                        pos,
                        undo_len: undo_log.len(),
                        atomic_len: atomic_stack.len(),
                    });
                    pc = *next_pc;
                } else {
                    backtrack_stack.push(BacktrackFrame {
                        pc: *next_pc,
                        pos,
                        undo_len: undo_log.len(),
                        atomic_len: atomic_stack.len(),
                    });
                    pc = *body_pc;
                }
            }
            Some(Instruction::ZeroWidthGuardStart { gid }) => {
                if let Some(guard) = guards.get_mut(*gid) {
                    undo_log.push(UndoEntry::Guard {
                        gid: *gid,
                        prev: *guard,
                    });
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
                    undo_log.push(UndoEntry::Counter {
                        cid: *cid,
                        prev: *counter,
                    });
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
                let ok = eval_lookaround(
                    *kind,
                    sub_program,
                    *min_chars,
                    *max_chars,
                    text,
                    pos,
                    anchor_g_pos,
                    slots,
                    undo_log,
                    steps_remaining,
                    step_limit,
                )?;
                if ok {
                    pc = pc.saturating_add(1);
                } else {
                    failed = true;
                }
            }
            None => failed = true,
        }

        if failed {
            let Some(frame) = backtrack_stack.pop() else {
                return Ok(None);
            };
            while undo_log.len() > frame.undo_len {
                if let Some(entry) = undo_log.pop() {
                    match entry {
                        UndoEntry::Slot { slot, prev } => {
                            if let Some(s) = slots.get_mut(slot) {
                                *s = prev;
                            }
                        }
                        UndoEntry::Counter { cid, prev } => {
                            if let Some(c) = counters.get_mut(cid) {
                                *c = prev;
                            }
                        }
                        UndoEntry::Guard { gid, prev } => {
                            if let Some(g) = guards.get_mut(gid) {
                                *g = prev;
                            }
                        }
                    }
                }
            }
            if atomic_stack.len() > frame.atomic_len {
                atomic_stack.truncate(frame.atomic_len);
            }
            pc = frame.pc;
            pos = frame.pos;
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
#[allow(clippy::too_many_arguments)]
fn eval_lookaround(
    kind: LookaroundKind,
    sub_program: &Program,
    min_chars: usize,
    max_chars: usize,
    text: &str,
    pos: usize,
    anchor_g_pos: usize,
    slots: &mut [Option<usize>],
    undo_log: &mut Vec<UndoEntry>,
    steps_remaining: &mut usize,
    step_limit: usize,
) -> Result<bool, MatchError> {
    match kind {
        LookaroundKind::PositiveLookahead => {
            let mut sub_scratch = VmScratch::for_program(sub_program);
            if let Some(new_slots) = run_vm_at(
                sub_program,
                text,
                pos,
                anchor_g_pos,
                None,
                Some(slots),
                &mut sub_scratch,
                steps_remaining,
                step_limit,
            )? {
                apply_slot_updates(slots, &new_slots, undo_log);
                Ok(true)
            } else {
                Ok(false)
            }
        }
        LookaroundKind::NegativeLookahead => {
            let mut sub_scratch = VmScratch::for_program(sub_program);
            let matched = run_vm_at(
                sub_program,
                text,
                pos,
                anchor_g_pos,
                None,
                Some(slots),
                &mut sub_scratch,
                steps_remaining,
                step_limit,
            )?;
            Ok(matched.is_none())
        }
        LookaroundKind::PositiveLookbehind => {
            let candidates = collect_lookbehind_starts(text, pos, min_chars, max_chars);
            let mut sub_scratch = VmScratch::for_program(sub_program);
            for start_pos in candidates {
                if let Some(new_slots) = run_vm_at(
                    sub_program,
                    text,
                    start_pos,
                    anchor_g_pos,
                    Some(pos),
                    Some(slots),
                    &mut sub_scratch,
                    steps_remaining,
                    step_limit,
                )? {
                    apply_slot_updates(slots, &new_slots, undo_log);
                    return Ok(true);
                }
            }
            Ok(false)
        }
        LookaroundKind::NegativeLookbehind => {
            let candidates = collect_lookbehind_starts(text, pos, min_chars, max_chars);
            let mut sub_scratch = VmScratch::for_program(sub_program);
            for start_pos in candidates {
                if run_vm_at(
                    sub_program,
                    text,
                    start_pos,
                    anchor_g_pos,
                    Some(pos),
                    Some(slots),
                    &mut sub_scratch,
                    steps_remaining,
                    step_limit,
                )?
                .is_some()
                {
                    return Ok(false);
                }
            }
            Ok(true)
        }
    }
}

/// Records changed capture slots from a positive lookaround into the parent `undo_log`.
fn apply_slot_updates(
    slots: &mut [Option<usize>],
    new_slots: &[Option<usize>],
    undo_log: &mut Vec<UndoEntry>,
) {
    for (idx, (curr, &next)) in slots.iter_mut().zip(new_slots.iter()).enumerate() {
        if *curr != next {
            undo_log.push(UndoEntry::Slot {
                slot: idx,
                prev: *curr,
            });
            *curr = next;
        }
    }
}

/// Collects candidate start byte offsets ending at `pos` for char counts `min_chars..=max_chars`.
fn collect_lookbehind_starts(
    text: &str,
    pos: usize,
    min_chars: usize,
    max_chars: usize,
) -> Vec<usize> {
    let Some(prefix) = text.get(..pos) else {
        return Vec::new();
    };
    let mut rev_offsets = Vec::new();
    rev_offsets.push(pos);
    for (byte_off, _) in prefix.char_indices().rev() {
        rev_offsets.push(byte_off);
        if rev_offsets.len() > max_chars {
            break;
        }
    }

    let mut out = Vec::new();
    let max_idx = max_chars.min(rev_offsets.len().saturating_sub(1));
    let mut k = min_chars;
    while k <= max_idx {
        if let Some(&byte_off) = rev_offsets.get(k) {
            out.push(byte_off);
        }
        k = k.saturating_add(1);
    }
    out
}
