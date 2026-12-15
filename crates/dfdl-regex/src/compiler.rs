//! Compiler for DFDL 1.0 Section 19 regular expressions and W3C XML Schema 1.0 patterns.
//!
//! Performs static lookbehind bounds validation (rejecting unbounded repetitions and
//! backreferences inside `(?<=...)` / `(?<!...)`), optional W3C XML Schema Appendix F validation
//! (rejecting lookarounds, atomic groups, possessive quantifiers, and backreferences for `xs:pattern`),
//! and compiles patterns into native bytecode [`Program`]s for [`crate::vm`].
//!
//! Normative reference: [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs).

use alloc::format;
use alloc::vec::Vec;
use regex_syntax::hir::ClassUnicode;

use crate::ast::{AnchorKind, AstNode, LookaroundKind, QuantifierKind};
use crate::error::RegexError;

/// Maximum upper bound accepted inside a static lookbehind expression if unboundedness is
/// expressed via huge explicit quantifiers, preventing combinatorial candidate scans.
const MAX_LOOKBEHIND_CHARS: usize = 65_536;

/// Start-character prefilter derived from compiled VM instructions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPrefilter {
    /// No prefilter available (zero-width start, non-ASCII class, or complex branch).
    None,
    /// Pattern must begin with a specific Unicode scalar value.
    SingleChar(char),
    /// Pattern must begin with an ASCII byte whose bit is set in the 256-bit bitmap.
    AsciiBitmap([u64; 4]),
}

impl StartPrefilter {
    /// Returns `true` if `ch` is permitted as the first character of a match.
    #[inline]
    #[must_use]
    pub fn matches_char(&self, ch: char) -> bool {
        match self {
            Self::None => true,
            Self::SingleChar(req) => ch == *req,
            Self::AsciiBitmap(bits) => {
                if !ch.is_ascii() {
                    return false;
                }
                let b = ch as u8;
                let word = (b / 64) as usize;
                let bit = b % 64;
                bits.get(word).is_some_and(|&w| (w & (1u64 << bit)) != 0)
            }
        }
    }
}

/// Bytecode program executed by [`crate::vm`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Linear instruction buffer.
    pub instructions: Vec<Instruction>,
    /// Total number of capture groups (excluding group 0).
    pub capture_count: usize,
    /// Number of bounded/unbounded loop counters allocated during execution.
    pub counter_count: usize,
    /// Number of zero-width progress guards allocated during execution.
    pub guard_count: usize,
    /// Start-character prefilter for accelerated unanchored search.
    pub start_prefilter: StartPrefilter,
}

/// Single instruction in the DFDL Section 19 backtracking VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instruction {
    /// Matches a single character (optionally under `UNICODE_CASE` simple case folding).
    Char {
        /// Expected Unicode scalar value.
        ch: char,
        /// Whether Unicode simple case folding is active.
        case_insensitive: bool,
    },
    /// Matches a single character against a resolved [`ClassUnicode`].
    Class(ClassUnicode),
    /// Zero-width boundary assertion (`^`, `$`, `\A`, `\Z`, `\z`, `\G`, `\b`, `\B`).
    Anchor(AnchorKind),
    /// Unconditional jump to target PC.
    Jump(usize),
    /// Nondeterministic branch: try `first` immediately, push backtrack frame for `second`.
    Split {
        /// Preferred branch PC.
        first: usize,
        /// Alternative backtrack branch PC.
        second: usize,
    },
    /// Records the current byte offset into capture slot `slot`.
    SaveSlot(usize),
    /// Matches exact substring captured by group `index` (optionally case-folded).
    Backref {
        /// 1-based capture group index.
        index: usize,
        /// Whether Unicode simple case folding applies.
        case_insensitive: bool,
    },
    /// Pushes current backtrack stack depth as an atomic barrier.
    AtomicPush,
    /// Discards all backtrack frames pushed since matching `AtomicPush`.
    AtomicPop,
    /// Resets loop counter `cid` to 0 before entering repetition.
    CounterInit(usize),
    /// Evaluates loop condition for counter `cid`:
    /// - if `c < min`: jump to `body_pc`
    /// - if `max == Some(m) && c >= m`: jump to `next_pc`
    /// - else: split between `body_pc` and `next_pc` according to `reluctant`.
    CounterBranch {
        /// Loop counter index.
        cid: usize,
        /// Minimum required repetitions.
        min: u32,
        /// Optional maximum repetitions.
        max: Option<u32>,
        /// True for lazy (`*?`), false for greedy/possessive.
        reluctant: bool,
        /// PC of the loop body start.
        body_pc: usize,
        /// PC immediately after the loop.
        next_pc: usize,
    },
    /// Records current input byte offset into zero-width guard `gid` before loop body.
    ZeroWidthGuardStart {
        /// Guard register index.
        gid: usize,
    },
    /// Fails/backtracks if iteration made zero progress (`guard[gid] == Some(pos)`) once
    /// mandatory repetitions (`c >= min`) have already been satisfied.
    ZeroWidthGuardCheck {
        /// Guard register index.
        gid: usize,
        /// Associated loop counter index.
        cid: usize,
        /// Minimum required repetitions from the loop.
        min: u32,
    },
    /// Increments counter `cid` and jumps back to `loop_head_pc`.
    CounterIncJump {
        /// Loop counter index.
        cid: usize,
        /// Loop header PC.
        loop_head_pc: usize,
    },
    /// Evaluates a compiled lookaround sub-program at the current cursor position.
    Lookaround {
        /// Lookaround direction and polarity.
        kind: LookaroundKind,
        /// Compiled sub-program for the lookaround body.
        sub_program: Program,
        /// Minimum character length for lookbehind scanning (0 for lookahead).
        min_chars: usize,
        /// Maximum character length for lookbehind scanning (0 for lookahead).
        max_chars: usize,
    },
    /// Records match completion and halts thread (succeeds).
    Match,
}

/// Validates lookbehinds statically and compiles `root` into a [`Program`] for [`crate::vm`].
///
/// # Errors
/// Returns [`RegexError`] if any lookbehind contains unbounded repetitions or backreferences.
pub fn compile_ast(root: &AstNode, capture_count: usize) -> Result<Program, RegexError> {
    validate_lookbehinds(root)?;
    compile_vm(root, capture_count)
}

/// Validates that `node` conforms to W3C XML Schema 1.0 Part 2 Appendix F (as used by `xs:pattern`).
///
/// Validates W3C XML Schema 1.0 Part 2 Appendix F rules on `xs:pattern` ASTs and converts
/// unescaped `^`/`$` into literal characters (XSD patterns have no line/input anchors).
///
/// Rejects lookarounds, atomic groups, non-capturing groups, possessive/reluctant quantifiers,
/// boundary/input anchors (`\b`, `\B`, `\A`, `\z`, `\Z`, `\G`), and backreferences.
///
/// # Errors
/// Returns [`RegexError`] with [`crate::RegexErrorKind::DisallowedConstruct`] on forbidden constructs.
pub fn validate_xsd_pattern(node: &mut AstNode) -> Result<(), RegexError> {
    let mut stack = Vec::new();
    stack.push(node);
    while let Some(curr) = stack.pop() {
        match curr {
            AstNode::Empty | AstNode::Literal { .. } | AstNode::Class(_) => {}
            AstNode::Anchor(kind) => match kind {
                AnchorKind::StartOfLine { .. } => {
                    *curr = AstNode::Literal {
                        ch: '^',
                        case_insensitive: false,
                    };
                }
                AnchorKind::EndOfLine { .. } => {
                    *curr = AstNode::Literal {
                        ch: '$',
                        case_insensitive: false,
                    };
                }
                _ => {
                    return Err(RegexError::disallowed(
                        "Boundary and input anchors are not supported in W3C XML Schema xs:pattern facets",
                        0,
                    ));
                }
            },
            AstNode::Concat(subs) | AstNode::Alternation(subs) => {
                for s in subs.iter_mut() {
                    stack.push(s);
                }
            }
            AstNode::Group { sub, .. } => {
                stack.push(sub.as_mut());
            }
            AstNode::NonCapturingGroup(_) => {
                return Err(RegexError::disallowed(
                    "Non-capturing or flag groups are not supported in W3C XML Schema xs:pattern facets",
                    0,
                ));
            }
            AstNode::Repetition { sub, kind, .. } => {
                if matches!(*kind, QuantifierKind::Possessive | QuantifierKind::Reluctant) {
                    return Err(RegexError::disallowed(
                        "Possessive and reluctant quantifiers are not supported in W3C XML Schema xs:pattern facets",
                        0,
                    ));
                }
                stack.push(sub.as_mut());
            }
            AstNode::AtomicGroup(_) => {
                return Err(RegexError::disallowed(
                    "Atomic groups are not supported in W3C XML Schema xs:pattern facets",
                    0,
                ));
            }
            AstNode::Lookaround { .. } => {
                return Err(RegexError::disallowed(
                    "Lookarounds are not supported in W3C XML Schema xs:pattern facets",
                    0,
                ));
            }
            AstNode::Backref { .. } | AstNode::NamedBackref { .. } => {
                return Err(RegexError::disallowed(
                    "Backreferences are not supported in W3C XML Schema xs:pattern facets",
                    0,
                ));
            }
        }
    }
    Ok(())
}

/// Recursively validates that every lookbehind node in `node` has bounded character length
/// and contains no backreferences.
pub fn validate_lookbehinds(node: &AstNode) -> Result<(), RegexError> {
    match node {
        AstNode::Empty | AstNode::Literal { .. } | AstNode::Class(_) | AstNode::Anchor(_) => Ok(()),
        AstNode::Backref { .. } | AstNode::NamedBackref { .. } => Ok(()),
        AstNode::Concat(subs) | AstNode::Alternation(subs) => {
            for s in subs {
                validate_lookbehinds(s)?;
            }
            Ok(())
        }
        AstNode::Group { sub, .. }
        | AstNode::NonCapturingGroup(sub)
        | AstNode::AtomicGroup(sub)
        | AstNode::Repetition { sub, .. } => validate_lookbehinds(sub),
        AstNode::Lookaround { kind, sub } => {
            validate_lookbehinds(sub)?;
            if matches!(
                kind,
                LookaroundKind::PositiveLookbehind | LookaroundKind::NegativeLookbehind
            ) {
                let _ = compute_lookbehind_bounds(sub)?;
            }
            Ok(())
        }
    }
}

/// Computes `(min_chars, max_chars)` for a lookbehind body, rejecting unbounded repetitions and
/// backreferences inside lookbehind.
pub fn compute_lookbehind_bounds(node: &AstNode) -> Result<(usize, usize), RegexError> {
    match node {
        AstNode::Empty | AstNode::Anchor(_) => Ok((0, 0)),
        AstNode::Literal { .. } | AstNode::Class(_) => Ok((1, 1)),
        AstNode::Backref { .. } | AstNode::NamedBackref { .. } => Err(RegexError::lookbehind(
            "Backreferences are not supported inside lookbehind expressions",
            None,
        )),
        AstNode::Group { sub, .. }
        | AstNode::NonCapturingGroup(sub)
        | AstNode::AtomicGroup(sub) => compute_lookbehind_bounds(sub),
        AstNode::Lookaround { sub, .. } => {
            // Validate nested lookaround inside lookbehind, itself zero-width!
            validate_lookbehinds(sub)?;
            Ok((0, 0))
        }
        AstNode::Concat(subs) => {
            let mut min_sum: usize = 0;
            let mut max_sum: usize = 0;
            for s in subs {
                let (s_min, s_max) = compute_lookbehind_bounds(s)?;
                min_sum = min_sum.saturating_add(s_min);
                max_sum = max_sum.saturating_add(s_max);
                if max_sum > MAX_LOOKBEHIND_CHARS {
                    return Err(RegexError::lookbehind(
                        "Lookbehind expression exceeds maximum character length",
                        None,
                    ));
                }
            }
            Ok((min_sum, max_sum))
        }
        AstNode::Alternation(subs) => {
            let mut min_all = usize::MAX;
            let mut max_all = 0usize;
            for s in subs {
                let (s_min, s_max) = compute_lookbehind_bounds(s)?;
                min_all = min_all.min(s_min);
                max_all = max_all.max(s_max);
            }
            if subs.is_empty() {
                Ok((0, 0))
            } else {
                Ok((min_all, max_all))
            }
        }
        AstNode::Repetition { sub, min, max, .. } => {
            let (s_min, s_max) = compute_lookbehind_bounds(sub)?;
            if s_max == 0 {
                return Ok((0, 0));
            }
            let Some(m) = max else {
                return Err(RegexError::lookbehind(
                    "Lookbehind group does not have an obvious maximum length",
                    None,
                ));
            };
            let min_u = *min as usize;
            let max_u = *m as usize;
            let total_min = s_min.saturating_mul(min_u);
            let total_max = s_max.checked_mul(max_u).ok_or_else(|| {
                RegexError::lookbehind("Lookbehind maximum length overflow", None)
            })?;
            if total_max > MAX_LOOKBEHIND_CHARS {
                return Err(RegexError::lookbehind(
                    "Lookbehind expression exceeds maximum character length",
                    None,
                ));
            }
            Ok((total_min, total_max))
        }
    }
}

/// Compiles `root` into a bytecode [`Program`] for the iterative backtracking VM.
///
/// # Errors
/// Returns [`RegexError`] if any lookbehind constraint fails during sub-program compilation.
pub fn compile_vm(root: &AstNode, capture_count: usize) -> Result<Program, RegexError> {
    let mut compiler = VmCompiler {
        instructions: Vec::new(),
        counter_count: 0,
        guard_count: 0,
    };

    compiler.instructions.push(Instruction::SaveSlot(0));
    compiler.emit_node(root)?;
    compiler.instructions.push(Instruction::SaveSlot(1));
    compiler.instructions.push(Instruction::Match);

    let start_prefilter = detect_start_prefilter(&compiler.instructions);

    Ok(Program {
        instructions: compiler.instructions,
        capture_count,
        counter_count: compiler.counter_count,
        guard_count: compiler.guard_count,
        start_prefilter,
    })
}

/// Sets a single ASCII byte bit inside a 256-bit prefilter bitmap.
#[inline]
fn set_ascii_bit(bitmap: &mut [u64; 4], b: u8) {
    let word = (b / 64) as usize;
    let bit = b % 64;
    if let Some(slot) = bitmap.get_mut(word) {
        *slot |= 1u64 << bit;
    }
}

/// Collects leading ASCII start bytes across up to 8 nested alternation/branch hops.
fn collect_ascii_bitmap(
    instructions: &[Instruction],
    mut pc: usize,
    depth: u8,
    bitmap: &mut [u64; 4],
) -> bool {
    if depth > 8 {
        return false;
    }
    loop {
        match instructions.get(pc) {
            Some(
                Instruction::SaveSlot(_)
                | Instruction::AtomicPush
                | Instruction::CounterInit(_)
                | Instruction::ZeroWidthGuardStart { .. },
            ) => {
                pc = pc.saturating_add(1);
            }
            Some(Instruction::CounterBranch { min, body_pc, .. }) if *min >= 1 => {
                return collect_ascii_bitmap(
                    instructions,
                    *body_pc,
                    depth.saturating_add(1),
                    bitmap,
                );
            }
            Some(Instruction::Jump(target)) => {
                return collect_ascii_bitmap(
                    instructions,
                    *target,
                    depth.saturating_add(1),
                    bitmap,
                );
            }
            Some(Instruction::Split { first, second }) => {
                return collect_ascii_bitmap(
                    instructions,
                    *first,
                    depth.saturating_add(1),
                    bitmap,
                ) && collect_ascii_bitmap(
                    instructions,
                    *second,
                    depth.saturating_add(1),
                    bitmap,
                );
            }
            Some(Instruction::Char {
                ch,
                case_insensitive,
            }) => {
                if !ch.is_ascii() {
                    return false;
                }
                let b = *ch as u8;
                if *case_insensitive {
                    set_ascii_bit(bitmap, b.to_ascii_lowercase());
                    set_ascii_bit(bitmap, b.to_ascii_uppercase());
                } else {
                    set_ascii_bit(bitmap, b);
                }
                return true;
            }
            Some(Instruction::Class(cls)) => {
                let ranges = cls.ranges();
                if ranges.is_empty() || ranges.iter().any(|r| r.end() > '\x7F') {
                    return false;
                }
                for r in ranges {
                    let start = r.start() as u8;
                    let end = r.end() as u8;
                    for b in start..=end {
                        set_ascii_bit(bitmap, b);
                    }
                }
                return true;
            }
            _ => return false,
        }
    }
}

/// Extracts a fast start-character or ASCII-bitmap prefilter when unconditionally sound.
fn detect_start_prefilter(instructions: &[Instruction]) -> StartPrefilter {
    let mut pc = 0usize;
    loop {
        match instructions.get(pc) {
            Some(
                Instruction::SaveSlot(_)
                | Instruction::AtomicPush
                | Instruction::CounterInit(_)
                | Instruction::ZeroWidthGuardStart { .. },
            ) => {
                pc = pc.saturating_add(1);
            }
            Some(Instruction::CounterBranch { min, body_pc, .. }) if *min >= 1 => {
                pc = *body_pc;
            }
            _ => break,
        }
    }
    match instructions.get(pc) {
        Some(Instruction::Char {
            ch,
            case_insensitive: false,
        }) => StartPrefilter::SingleChar(*ch),
        Some(
            Instruction::Char { .. } | Instruction::Class(_) | Instruction::Split { .. },
        ) => {
            let mut bitmap = [0u64; 4];
            if collect_ascii_bitmap(instructions, pc, 0, &mut bitmap) {
                StartPrefilter::AsciiBitmap(bitmap)
            } else {
                StartPrefilter::None
            }
        }
        _ => StartPrefilter::None,
    }
}

/// Sub-program compiler state tracking emitted instructions and allocated registers.
struct VmCompiler {
    instructions: Vec<Instruction>,
    counter_count: usize,
    guard_count: usize,
}

impl VmCompiler {
    /// Allocates a fresh loop counter register ID.
    fn alloc_counter(&mut self) -> Result<usize, RegexError> {
        let id = self.counter_count;
        self.counter_count = self.counter_count.checked_add(1).ok_or_else(|| {
            RegexError::compilation_failed("Loop counter register limit exceeded")
        })?;
        Ok(id)
    }

    /// Allocates a fresh zero-width guard register ID.
    fn alloc_guard(&mut self) -> Result<usize, RegexError> {
        let id = self.guard_count;
        self.guard_count = self.guard_count.checked_add(1).ok_or_else(|| {
            RegexError::compilation_failed("Zero-width guard register limit exceeded")
        })?;
        Ok(id)
    }

    /// Returns the PC of the next instruction to be pushed.
    #[inline]
    fn current_pc(&self) -> usize {
        self.instructions.len()
    }

    /// Patches an existing instruction at `pc` via mutable slice lookup without panicking.
    fn patch(&mut self, pc: usize, instr: Instruction) -> Result<(), RegexError> {
        let slot = self.instructions.get_mut(pc).ok_or_else(|| {
            RegexError::compilation_failed("Internal compiler error: invalid patch PC")
        })?;
        *slot = instr;
        Ok(())
    }

    /// Compiles an [`AstNode`] sequentially into `self.instructions`.
    fn emit_node(&mut self, node: &AstNode) -> Result<(), RegexError> {
        match node {
            AstNode::Empty => Ok(()),
            AstNode::Literal {
                ch,
                case_insensitive,
            } => {
                self.instructions.push(Instruction::Char {
                    ch: *ch,
                    case_insensitive: *case_insensitive,
                });
                Ok(())
            }
            AstNode::Class(cls) => {
                self.instructions.push(Instruction::Class(cls.clone()));
                Ok(())
            }
            AstNode::Anchor(kind) => {
                self.instructions.push(Instruction::Anchor(*kind));
                Ok(())
            }
            AstNode::Concat(subs) => {
                for s in subs {
                    self.emit_node(s)?;
                }
                Ok(())
            }
            AstNode::Alternation(subs) => self.emit_alternation(subs),
            AstNode::Group { index, sub } => {
                let start_slot = index.checked_mul(2).ok_or_else(|| {
                    RegexError::compilation_failed("Capture slot index overflow")
                })?;
                let end_slot = start_slot.checked_add(1).ok_or_else(|| {
                    RegexError::compilation_failed("Capture slot index overflow")
                })?;
                self.instructions.push(Instruction::SaveSlot(start_slot));
                self.emit_node(sub)?;
                self.instructions.push(Instruction::SaveSlot(end_slot));
                Ok(())
            }
            AstNode::NonCapturingGroup(sub) => self.emit_node(sub),
            AstNode::AtomicGroup(sub) => {
                self.instructions.push(Instruction::AtomicPush);
                self.emit_node(sub)?;
                self.instructions.push(Instruction::AtomicPop);
                Ok(())
            }
            AstNode::Repetition {
                sub,
                min,
                max,
                kind,
            } => self.emit_repetition(sub, *min, *max, *kind),
            AstNode::Lookaround { kind, sub } => {
                let (min_chars, max_chars) = if matches!(
                    kind,
                    LookaroundKind::PositiveLookbehind | LookaroundKind::NegativeLookbehind
                ) {
                    compute_lookbehind_bounds(sub)?
                } else {
                    (0, 0)
                };
                // Compile inner sub-program preserving global capture indices inside sub-program.
                let sub_program = compile_sub_program(sub)?;
                self.instructions.push(Instruction::Lookaround {
                    kind: *kind,
                    sub_program,
                    min_chars,
                    max_chars,
                });
                Ok(())
            }
            AstNode::Backref {
                index,
                case_insensitive,
            } => {
                self.instructions.push(Instruction::Backref {
                    index: *index,
                    case_insensitive: *case_insensitive,
                });
                Ok(())
            }
            AstNode::NamedBackref { name, offset, .. } => Err(RegexError::backreference(
                format!("Unresolved named backreference <{name}>"),
                Some(*offset),
            )),
        }
    }

    /// Emits ordered left-to-right alternation `b0 | b1 | ... | bn`.
    fn emit_alternation(&mut self, subs: &[AstNode]) -> Result<(), RegexError> {
        let Some((last, head)) = subs.split_last() else {
            return Ok(());
        };
        if head.is_empty() {
            return self.emit_node(last);
        }

        let mut end_jumps = Vec::with_capacity(head.len());
        for branch in head {
            let split_pc = self.current_pc();
            self.instructions
                .push(Instruction::Split { first: 0, second: 0 });
            let first_pc = self.current_pc();
            self.emit_node(branch)?;
            let jump_pc = self.current_pc();
            self.instructions.push(Instruction::Jump(0));
            end_jumps.push(jump_pc);
            let second_pc = self.current_pc();
            self.patch(
                split_pc,
                Instruction::Split {
                    first: first_pc,
                    second: second_pc,
                },
            )?;
        }

        self.emit_node(last)?;
        let after_pc = self.current_pc();
        for jpc in end_jumps {
            self.patch(jpc, Instruction::Jump(after_pc))?;
        }
        Ok(())
    }

    /// Emits counter-managed loop bytecode for bounded and unbounded quantifiers.
    fn emit_repetition(
        &mut self,
        sub: &AstNode,
        min: u32,
        max: Option<u32>,
        kind: QuantifierKind,
    ) -> Result<(), RegexError> {
        if kind == QuantifierKind::Possessive {
            self.instructions.push(Instruction::AtomicPush);
        }

        let cid = self.alloc_counter()?;
        let gid = self.alloc_guard()?;
        self.instructions.push(Instruction::CounterInit(cid));

        let head_pc = self.current_pc();
        self.instructions.push(Instruction::CounterBranch {
            cid,
            min,
            max,
            reluctant: kind == QuantifierKind::Reluctant,
            body_pc: 0,
            next_pc: 0,
        });

        let body_pc = self.current_pc();
        self.instructions
            .push(Instruction::ZeroWidthGuardStart { gid });
        self.emit_node(sub)?;
        self.instructions
            .push(Instruction::ZeroWidthGuardCheck { gid, cid, min });
        self.instructions.push(Instruction::CounterIncJump {
            cid,
            loop_head_pc: head_pc,
        });

        let next_pc = self.current_pc();
        self.patch(
            head_pc,
            Instruction::CounterBranch {
                cid,
                min,
                max,
                reluctant: kind == QuantifierKind::Reluctant,
                body_pc,
                next_pc,
            },
        )?;

        if kind == QuantifierKind::Possessive {
            self.instructions.push(Instruction::AtomicPop);
        }

        Ok(())
    }
}

/// Compiles a standalone sub-program (used for lookarounds without overwriting outer group 0 slots).
fn compile_sub_program(sub: &AstNode) -> Result<Program, RegexError> {
    let mut compiler = VmCompiler {
        instructions: Vec::new(),
        counter_count: 0,
        guard_count: 0,
    };
    compiler.emit_node(sub)?;
    compiler.instructions.push(Instruction::Match);
    let start_prefilter = detect_start_prefilter(&compiler.instructions);
    Ok(Program {
        instructions: compiler.instructions,
        capture_count: 0,
        counter_count: compiler.counter_count,
        guard_count: compiler.guard_count,
        start_prefilter,
    })
}
