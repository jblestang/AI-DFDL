//! Bytecode compiler and static validator for DFDL 1.0 Section 19 regular expressions
//! and W3C XML Schema 1.0 `xs:pattern` facets.
//!
//! # Architecture Role
//!
//! This module sits between [`crate::parser`] (which produces a validated [`AstNode`] tree)
//! and [`crate::vm`] (which executes the resulting [`Program`] on UTF-8 `&str` inputs).
//! Compilation proceeds in two stages:
//!
//! 1. **Static semantic validation**:
//!    - [`validate_xsd_pattern`] enforces W3C XML Schema 1.0 Part 2 Appendix F restrictions
//!      for `xs:pattern` facets and rewrites unescaped `^`/`$` anchors into literal characters.
//!    - [`validate_lookbehinds`] / [`compute_lookbehind_bounds`] enforces DFDL/Java-compatible
//!      finite-length lookbehind rules, rejecting unbounded repetitions and backreferences
//!      inside `(?<=...)` and `(?<!...)`.
//! 2. **Linear bytecode emission**:
//!    - [`compile_vm`] lowers [`AstNode`] trees via `VmCompiler` into a flat vector of
//!      [`Instruction`]s, allocating 1-based capture slot pairs (`2 * i`, `2 * i + 1`),
//!      loop counter registers, and zero-width loop progress guards.
//!    - `detect_start_prefilter` inspects the entry instructions of the compiled [`Program`]
//!      to synthesize an optional [`StartPrefilter`] (`SingleChar` or 256-bit `AsciiBitmap`)
//!      for accelerating unanchored scans.
//!
//! # Key Invariants
//!
//! - **Group 0 framing**: Top-level programs emitted by [`compile_vm`] always bracket the
//!   pattern with `SaveSlot(0)` and `SaveSlot(1)` before `Match`, whereas lookaround
//!   sub-programs emitted by `compile_sub_program` omit group 0 saves so inner capture
//!   updates can propagate without clobbering the outer match span.
//! - **Zero-width loop safety**: Every repetition allocates both a counter register and a
//!   zero-width progress guard (`ZeroWidthGuardStart` / `ZeroWidthGuardCheck`) so nullable
//!   bodies cannot spin indefinitely once `min` mandatory iterations are satisfied.
//! - **Panic-free compilation**: All jump/branch backpatching and register allocations check
//!   bounds and integer overflow explicitly, returning [`RegexError`] on failure.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074)
//! - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
//! - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)

use alloc::format;
use alloc::vec::Vec;
use regex_syntax::hir::ClassUnicode;

/// Maximum backtrack choice frames permitted on `backtrack_stack` per VM frame (OOM guard).
///
/// Bounds worst-case heap consumption on pathological patterns before step exhaustion or
/// allocator failure can trigger a panic in `#![no_std]` + `alloc` environments.
pub const DEFAULT_MAX_BACKTRACK_FRAMES: usize = 65_536;

/// Maximum undo log entries permitted on `undo_log` per VM frame (OOM guard).
///
/// Set higher than [`DEFAULT_MAX_BACKTRACK_FRAMES`] because a single choice branch may
/// update multiple capture slots, loop counters, and zero-width guards before backtracking.
pub const DEFAULT_MAX_UNDO_ENTRIES: usize = 131_072;

use crate::ast::{AnchorKind, AstNode, LookaroundKind, QuantifierKind};
use crate::error::RegexError;

/// Maximum upper bound (in Unicode scalar values) accepted inside a static lookbehind
/// expression.
///
/// Prevents combinatorial or excessive backward scanning when unboundedness is disguised
/// as an arbitrarily large explicit quantifier (e.g., `(?<=a{0,1000000})`). Measured in
/// characters rather than UTF-8 bytes because [`crate::vm`] steps backward character-by-character.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
const MAX_LOOKBEHIND_CHARS: usize = 65_536;

/// Start-character prefilter derived from compiled VM instructions.
///
/// Used by unanchored search loops in [`crate::vm`] to reject non-matching candidate
/// start offsets in `O(1)` time before resetting scratch registers and entering the
/// backtracking interpreter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPrefilter {
    /// No prefilter available (e.g., zero-width anchor/lookaround start, optional leading
    /// quantifier, non-ASCII character class, or branch graph exceeding the depth limit).
    None,
    /// Pattern unconditionally begins with a single exact Unicode scalar value (case-sensitive).
    SingleChar(char),
    /// Pattern unconditionally begins with an ASCII byte whose bit is set in this 256-bit
    /// little-endian bitset (`4 * 64` bits covering byte values `0..=255`, with bits
    /// `0..=127` populated for ASCII characters and ranges).
    AsciiBitmap([u64; 4]),
}

impl StartPrefilter {
    /// Returns `true` if `ch` is permitted as the first character of a match.
    ///
    /// # Arguments
    ///
    /// * `ch` - Next Unicode scalar value at the candidate start byte offset in the input.
    ///
    /// # Returns
    ///
    /// `true` when `ch` satisfies the prefilter constraint (always `true` for
    /// [`StartPrefilter::None`]), or `false` if no match can possibly begin with `ch`.
    #[inline]
    #[must_use]
    pub fn matches_char(&self, ch: char) -> bool {
        match self {
            Self::None => true,
            Self::SingleChar(req) => ch == *req,
            Self::AsciiBitmap(bits) => {
                // Reject non-ASCII scalars immediately because only ASCII bytes (0..=127)
                // are ever recorded in the bitmap by `collect_ascii_bitmap`.
                if !ch.is_ascii() {
                    return false;
                }
                let b = ch as u8;
                // Partition the 8-bit ASCII value into a 64-bit word index (0..=3) and bit offset (0..=63).
                let word = (b / 64) as usize;
                let bit = b % 64;
                bits.get(word).is_some_and(|&w| (w & (1u64 << bit)) != 0)
            }
        }
    }
}

/// Bytecode program executed by [`crate::vm`].
///
/// Encapsulates a linear [`Instruction`] sequence together with static register counts
/// and an optional [`StartPrefilter`]. Instances are immutable after compilation and may be
/// shared across evaluations using caller-provided [`crate::RegexScratch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Linear instruction buffer indexed by 0-based program counter (`pc`).
    pub instructions: Vec<Instruction>,
    /// Total number of explicit capturing groups (excluding implicit group 0).
    ///
    /// The VM allocates `(capture_count + 1) * 2` slot entries so group `i` occupies
    /// start slot `2 * i` and end slot `2 * i + 1`.
    pub capture_count: usize,
    /// Number of loop counter registers (`u32`) allocated for repetitions in this program.
    pub counter_count: usize,
    /// Number of zero-width progress guard registers (`Option<usize>`) allocated for repetitions.
    pub guard_count: usize,
    /// Start-character prefilter for accelerated unanchored search.
    pub start_prefilter: StartPrefilter,
    /// Maximum backtrack choice frames permitted on the VM backtrack stack.
    pub max_backtrack_frames: usize,
    /// Maximum undo-log entries permitted on the VM undo stack.
    pub max_undo_entries: usize,
}

/// Single instruction in the DFDL Section 19 backtracking VM.
///
/// Executed iteratively by [`crate::vm`] using explicit backtrack, undo, and atomic
/// barrier stacks so deeply nested patterns cannot overflow the native call stack.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instruction {
    /// Matches a single character (optionally under `UNICODE_CASE` simple case folding).
    Char {
        /// Expected Unicode scalar value.
        ch: char,
        /// Whether Unicode simple case folding is active at this literal.
        case_insensitive: bool,
    },
    /// Matches a single character against a resolved [`ClassUnicode`] set.
    Class(ClassUnicode),
    /// Zero-width boundary assertion (`^`, `$`, `\A`, `\Z`, `\z`, `\G`, `\b`, `\B`).
    Anchor(AnchorKind),
    /// Unconditional jump to target instruction index (`pc`).
    Jump(usize),
    /// Nondeterministic branch: try `first` immediately and push a backtrack frame for `second`.
    Split {
        /// Preferred instruction PC attempted first.
        first: usize,
        /// Fallback instruction PC pushed onto the backtrack stack.
        second: usize,
    },
    /// Records the current input UTF-8 byte offset into capture slot `slot` (logging the
    /// previous slot value on the undo stack for clean backtracking).
    SaveSlot(usize),
    /// Matches the exact substring currently captured by 1-based group `index`
    /// (optionally under Unicode simple case folding). Fails if the group is unset.
    Backref {
        /// 1-based capture group index.
        index: usize,
        /// Whether Unicode simple case folding applies during substring comparison.
        case_insensitive: bool,
    },
    /// Pushes the current backtrack stack length onto the atomic barrier stack, isolating
    /// choices made inside `(?>...)` or possessive quantifiers until [`Instruction::AtomicPop`].
    AtomicPush,
    /// Pops the top atomic barrier and truncates the backtrack stack back to that depth,
    /// discarding all intermediate choice points without undoing committed registers.
    AtomicPop,
    /// Logs the prior counter value and resets loop counter `cid` to `0` before entering a loop.
    CounterInit(usize),
    /// Evaluates loop continuation for counter `cid`:
    /// - if `count < min`: jump directly to `body_pc` (mandatory iteration)
    /// - if `max == Some(m) && count >= m`: jump directly to `next_pc` (upper bound reached)
    /// - otherwise: push a backtrack frame and branch between `body_pc` and `next_pc`
    ///   according to `reluctant`.
    CounterBranch {
        /// Loop counter register index (`0..counter_count`).
        cid: usize,
        /// Minimum required repetitions before the loop may exit.
        min: u32,
        /// Optional inclusive maximum repetitions (`None` for unbounded `*`/`+`/`{n,}`).
        max: Option<u32>,
        /// `true` for reluctant/lazy quantifiers (`*?`, `+?`), `false` for greedy/possessive.
        reluctant: bool,
        /// Instruction PC of the loop body start (`ZeroWidthGuardStart`).
        body_pc: usize,
        /// Instruction PC immediately following the repetition construct.
        next_pc: usize,
    },
    /// Records the current input UTF-8 byte offset into zero-width guard `gid` before
    /// executing a repetition body, logging the previous guard state for backtracking.
    ZeroWidthGuardStart {
        /// Guard register index (`0..guard_count`).
        gid: usize,
    },
    /// Fails and backtracks if the current iteration made zero progress
    /// (`guards[gid] == Some(pos)`) once mandatory repetitions (`counters[cid] >= min`)
    /// have already been satisfied, preventing infinite zero-width repetition loops.
    ZeroWidthGuardCheck {
        /// Guard register index (`0..guard_count`).
        gid: usize,
        /// Associated loop counter register index (`0..counter_count`).
        cid: usize,
        /// Minimum required repetitions copied from the enclosing [`Instruction::CounterBranch`].
        min: u32,
    },
    /// Logs the prior counter value, increments counter `cid` (saturating), and jumps back
    /// to `loop_head_pc` (`CounterBranch`).
    CounterIncJump {
        /// Loop counter register index (`0..counter_count`).
        cid: usize,
        /// Instruction PC of the loop header [`Instruction::CounterBranch`].
        loop_head_pc: usize,
    },
    /// Evaluates a compiled lookaround sub-program at the current input byte offset.
    ///
    /// Positive lookarounds propagate inner capture updates back to the parent VM frame;
    /// lookbehinds scan candidate start positions `min_chars..=max_chars` scalar values
    /// before the current offset.
    Lookaround {
        /// Lookaround direction (ahead/behind) and polarity (positive/negative).
        kind: LookaroundKind,
        /// Standalone compiled sub-program for the lookaround body.
        sub_program: Program,
        /// Minimum character length for lookbehind scanning (`0` for lookaheads).
        min_chars: usize,
        /// Maximum character length for lookbehind scanning (`0` for lookaheads).
        max_chars: usize,
    },
    /// Signals match completion (verifying `required_end` in full-string anchored mode).
    Match,
}

/// Validates lookbehinds statically and compiles `root` into a [`Program`] for [`crate::vm`].
///
/// Runs [`validate_lookbehinds`] before lowering the AST via [`compile_vm`], ensuring
/// every lookbehind sub-expression has statically bounded character length and contains
/// no backreferences.
///
/// # Arguments
///
/// * `root` - Root [`AstNode`] produced by [`crate::parser::parse`].
/// * `capture_count` - Number of explicit capturing groups (excluding group 0).
///
/// # Returns
///
/// A compiled [`Program`] ready for anchored or unanchored VM execution.
///
/// # Errors
///
/// Returns [`RegexError`] if any lookbehind contains unbounded repetitions, exceeds
/// `MAX_LOOKBEHIND_CHARS`, contains backreferences, or if bytecode emission hits an
/// internal register/slot overflow or unresolved named backreference.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
pub fn compile_ast(root: &AstNode, capture_count: usize) -> Result<Program, RegexError> {
    // Validate lookbehind constraints up front so callers receive a deterministic
    // `InvalidLookbehind` error even inside branches that might not be emitted first.
    validate_lookbehinds(root)?;
    compile_vm(root, capture_count)
}

/// Validates that `node` conforms to W3C XML Schema 1.0 Part 2 Appendix F (as used by `xs:pattern`).
///
/// Performs an iterative traversal over `node` and normalizes unescaped `^` and `$`
/// anchors into literal characters, because XML Schema patterns are implicitly anchored
/// to the entire lexical value and define no line/input boundary anchors.
///
/// Rejects constructs outside Appendix F: lookarounds, atomic groups, non-capturing/flag
/// groups, possessive/reluctant quantifiers, boundary/input anchors (`\b`, `\B`, `\A`, `\z`,
/// `\Z`, `\G`), and numbered/named backreferences.
///
/// # Arguments
///
/// * `node` - Mutable root [`AstNode`] to validate and normalize in place.
///
/// # Errors
///
/// Returns [`RegexError`] with [`crate::RegexErrorKind::DisallowedConstruct`] if any
/// construct forbidden by XML Schema 1.0 Part 2 Appendix F is encountered.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074)
/// - [XML Schema 1.0 Regular Expressions](https://www.w3.org/TR/xmlschema-2/#regexs)
pub fn validate_xsd_pattern(node: &mut AstNode) -> Result<(), RegexError> {
    // Use an explicit heap stack instead of recursion so arbitrarily nested ASTs
    // cannot overflow the native thread stack during validation.
    let mut stack = Vec::new();
    stack.push(node);
    while let Some(curr) = stack.pop() {
        match curr {
            AstNode::Empty | AstNode::Literal { .. } | AstNode::Class(_) => {}
            AstNode::Anchor(kind) => match kind {
                // In W3C XML Schema regexes, `^` and `$` are ordinary literal characters
                // rather than line or string anchors.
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
                // All remaining boundary/input anchors (\b, \B, \A, \z, \Z, \G) are non-XSD.
                _ => {
                    return Err(RegexError::disallowed(
                        "Boundary and input anchors are not supported in W3C XML Schema xs:pattern facets",
                        0,
                    ));
                }
            },
            AstNode::Concat(subs) | AstNode::Alternation(subs) => {
                // Queue child nodes for iterative inspection.
                for s in subs.iter_mut() {
                    stack.push(s);
                }
            }
            AstNode::Group { sub, .. } => {
                // Plain parentheses `(...)` are permitted in Appendix F; inspect inner body.
                stack.push(sub.as_mut());
            }
            AstNode::NonCapturingGroup(_) => {
                return Err(RegexError::disallowed(
                    "Non-capturing or flag groups are not supported in W3C XML Schema xs:pattern facets",
                    0,
                ));
            }
            AstNode::Repetition { sub, kind, .. } => {
                // Appendix F only allows greedy quantifiers (`?`, `*`, `+`, `{n,m}`).
                if matches!(
                    *kind,
                    QuantifierKind::Possessive | QuantifierKind::Reluctant
                ) {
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
///
/// Traverses the entire AST (including lookaheads, since a lookahead may itself wrap a
/// lookbehind) and delegates bound verification for `PositiveLookbehind` and
/// `NegativeLookbehind` subtrees to [`compute_lookbehind_bounds`].
///
/// # Arguments
///
/// * `node` - AST node subtree to inspect.
///
/// # Errors
///
/// Returns [`RegexError`] with [`crate::RegexErrorKind::InvalidLookbehind`] if any
/// lookbehind has unbounded length, exceeds `MAX_LOOKBEHIND_CHARS`, or contains a
/// backreference.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
pub fn validate_lookbehinds(node: &AstNode) -> Result<(), RegexError> {
    match node {
        AstNode::Empty | AstNode::Literal { .. } | AstNode::Class(_) | AstNode::Anchor(_) => Ok(()),
        // Backreferences outside lookbehind are valid; inside lookbehind they are rejected
        // by `compute_lookbehind_bounds`.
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
            // Validate nested lookarounds first so inner lookbehinds are checked even when
            // enclosed in a lookahead or another lookbehind.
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

/// Computes `(min_chars, max_chars)` in Unicode scalar values for a lookbehind body,
/// rejecting unbounded repetitions and backreferences inside lookbehind.
///
/// Matches Java 7 / ICU finite-length lookbehind semantics: every branch and repetition
/// inside `(?<=...)` or `(?<!...)` must have a statically known maximum character length
/// bounded by `MAX_LOOKBEHIND_CHARS`.
///
/// # Arguments
///
/// * `node` - Inner body [`AstNode`] of a positive or negative lookbehind.
///
/// # Returns
///
/// Tuple `(min_chars, max_chars)` giving the minimum and maximum number of Unicode scalar
/// values (`char`s, not UTF-8 bytes) the lookbehind body can consume.
///
/// # Errors
///
/// Returns [`RegexError`] with [`crate::RegexErrorKind::InvalidLookbehind`] if `node`
/// contains a backreference, an unbounded repetition over a non-empty sub-expression, an
/// arithmetic overflow, or exceeds `MAX_LOOKBEHIND_CHARS`.
///
/// # Normative References
///
/// - [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229)
pub fn compute_lookbehind_bounds(node: &AstNode) -> Result<(usize, usize), RegexError> {
    match node {
        // Anchors and empty nodes never consume input characters.
        AstNode::Empty | AstNode::Anchor(_) => Ok((0, 0)),
        // Literals and character classes always match exactly one Unicode scalar value.
        AstNode::Literal { .. } | AstNode::Class(_) => Ok((1, 1)),
        // Backreferences depend on runtime capture lengths and are disallowed in lookbehind.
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
                // Guard against large explicit concatenations forcing huge backward scans.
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
            // An empty alternation matches zero characters; otherwise span all branch bounds.
            if subs.is_empty() {
                Ok((0, 0))
            } else {
                Ok((min_all, max_all))
            }
        }
        AstNode::Repetition { sub, min, max, .. } => {
            let (s_min, s_max) = compute_lookbehind_bounds(sub)?;
            // Purely zero-width sub-expressions (e.g. anchors or nested lookarounds) remain
            // zero-width even under unbounded quantifiers.
            if s_max == 0 {
                return Ok((0, 0));
            }
            // Non-empty repetitions inside lookbehind must have an explicit upper bound.
            let Some(m) = max else {
                return Err(RegexError::lookbehind(
                    "Lookbehind group does not have an obvious maximum length",
                    None,
                ));
            };
            let min_u = *min as usize;
            let max_u = *m as usize;
            let total_min = s_min.saturating_mul(min_u);
            // Detect `usize` multiplication overflow before checking `MAX_LOOKBEHIND_CHARS`.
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
/// Wraps the pattern in `SaveSlot(0)` / `SaveSlot(1)` for overall match span capture,
/// appends [`Instruction::Match`], and computes [`Program::start_prefilter`].
///
/// # Arguments
///
/// * `root` - Validated root [`AstNode`] to compile.
/// * `capture_count` - Number of explicit capturing groups (excluding group 0).
///
/// # Returns
///
/// A self-contained [`Program`] with register counts and start-character prefilter.
///
/// # Errors
///
/// Returns [`RegexError`] if any lookbehind constraint fails during sub-program compilation,
/// if register/slot limits overflow, or if an unresolved [`AstNode::NamedBackref`] remains.
pub fn compile_vm(root: &AstNode, capture_count: usize) -> Result<Program, RegexError> {
    let mut compiler = VmCompiler {
        instructions: Vec::new(),
        counter_count: 0,
        guard_count: 0,
    };

    // Frame the entire pattern with group 0 start/end slots so `slots[0..2]` always
    // captures the full match span `[start, end)`.
    compiler.instructions.push(Instruction::SaveSlot(0));
    compiler.emit_node(root)?;
    compiler.instructions.push(Instruction::SaveSlot(1));
    compiler.instructions.push(Instruction::Match);

    // Synthesize a start-character prefilter from the finalized linear instruction buffer.
    let start_prefilter = detect_start_prefilter(&compiler.instructions);

    Ok(Program {
        instructions: compiler.instructions,
        capture_count,
        counter_count: compiler.counter_count,
        guard_count: compiler.guard_count,
        start_prefilter,
        max_backtrack_frames: DEFAULT_MAX_BACKTRACK_FRAMES,
        max_undo_entries: DEFAULT_MAX_UNDO_ENTRIES,
    })
}

/// Sets a single ASCII byte bit inside a 256-bit prefilter bitmap.
///
/// # Arguments
///
/// * `bitmap` - Four 64-bit words representing byte values `0..=255`.
/// * `b` - Byte value whose bit should be marked as a valid starting byte.
#[inline]
fn set_ascii_bit(bitmap: &mut [u64; 4], b: u8) {
    let word = (b / 64) as usize;
    let bit = b % 64;
    if let Some(slot) = bitmap.get_mut(word) {
        *slot |= 1u64 << bit;
    }
}

/// Collects leading ASCII start bytes across up to 8 nested alternation/branch hops.
///
/// Walks forward from `pc` through zero-width prologue instructions, mandatory loop
/// entries, jumps, and splits. Returns `true` only if every reachable path begins with
/// an ASCII `Char` or an all-ASCII `Class`, populating `bitmap` with all permitted bytes.
///
/// # Arguments
///
/// * `instructions` - Compiled bytecode slice to inspect.
/// * `pc` - Current instruction index along this branch path.
/// * `depth` - Current branch-nesting depth (capped at `8` to bound compile-time work).
/// * `bitmap` - Accumulator bitmap updated in place with allowed ASCII start bytes.
///
/// # Returns
///
/// `true` if all explored entry paths are guaranteed to start with an ASCII byte in
/// `bitmap`; `false` if any path is zero-width, non-ASCII, too deeply nested, or unknown.
fn collect_ascii_bitmap(
    instructions: &[Instruction],
    mut pc: usize,
    depth: u8,
    bitmap: &mut [u64; 4],
) -> bool {
    // Abort prefiltering if branching exceeds 8 hops (also prevents infinite recursion
    // on cyclic bytecode graphs).
    if depth > 8 {
        return false;
    }
    loop {
        match instructions.get(pc) {
            // Skip zero-width bookkeeping instructions that precede the first consumed char.
            Some(
                Instruction::SaveSlot(_)
                | Instruction::AtomicPush
                | Instruction::CounterInit(_)
                | Instruction::ZeroWidthGuardStart { .. },
            ) => {
                pc = pc.saturating_add(1);
            }
            // Mandatory repetition (`min >= 1`) must execute its body at least once, so the
            // pattern's first character must satisfy `body_pc`.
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
            // Both alternation branches must be ASCII-prefilterable for the union bitmap
            // to remain sound (no false negatives).
            Some(Instruction::Split { first, second }) => {
                return collect_ascii_bitmap(instructions, *first, depth.saturating_add(1), bitmap)
                    && collect_ascii_bitmap(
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
                // Under `UNICODE_CASE`, ASCII `'k'`/`'K'` folds with `U+212A` (Kelvin sign)
                // and `'s'`/`'S'` folds with `U+017F` (long s), so skip `AsciiBitmap` prefiltering
                // to prevent false negatives (`AUD-09`).
                if *case_insensitive && matches!(b.to_ascii_lowercase(), b'k' | b's') {
                    return false;
                }
                // Record both ASCII cases when case-insensitive matching is active.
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
                // Reject empty classes or classes containing any non-ASCII code points (> 0x7F).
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
            // Anchors, lookarounds, backreferences, Match, and optional loops (`min == 0`)
            // cannot guarantee a fixed ASCII first byte.
            _ => return false,
        }
    }
}

/// Extracts a fast start-character or ASCII-bitmap prefilter when unconditionally sound.
///
/// Advances past leading zero-width prologue instructions and mandatory (`min >= 1`)
/// repetition headers to locate the first character-consuming instruction.
///
/// # Arguments
///
/// * `instructions` - Finalized bytecode instruction slice of a [`Program`].
///
/// # Returns
///
/// [`StartPrefilter::SingleChar`] for an unconditional exact character,
/// [`StartPrefilter::AsciiBitmap`] when all reachable entry branches start with ASCII bytes,
/// or [`StartPrefilter::None`] otherwise.
fn detect_start_prefilter(instructions: &[Instruction]) -> StartPrefilter {
    let mut pc = 0usize;
    loop {
        match instructions.get(pc) {
            // Advance past zero-width setup opcodes that do not consume input.
            Some(
                Instruction::SaveSlot(_)
                | Instruction::AtomicPush
                | Instruction::CounterInit(_)
                | Instruction::ZeroWidthGuardStart { .. },
            ) => {
                pc = pc.saturating_add(1);
            }
            // Enter mandatory loops (`min >= 1`) directly since at least one iteration is required.
            Some(Instruction::CounterBranch { min, body_pc, .. }) if *min >= 1 => {
                pc = *body_pc;
            }
            _ => break,
        }
    }
    match instructions.get(pc) {
        // Exact case-sensitive leading scalar (supports any Unicode character, not just ASCII).
        Some(Instruction::Char {
            ch,
            case_insensitive: false,
        }) => StartPrefilter::SingleChar(*ch),
        // Case-insensitive literal, character class, or split: attempt ASCII bitmap synthesis.
        Some(Instruction::Char { .. } | Instruction::Class(_) | Instruction::Split { .. }) => {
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
    /// Accumulated linear bytecode instruction buffer.
    instructions: Vec<Instruction>,
    /// Next available loop counter register index (`0..`).
    counter_count: usize,
    /// Next available zero-width progress guard register index (`0..`).
    guard_count: usize,
}

impl VmCompiler {
    /// Allocates a fresh loop counter register ID.
    ///
    /// # Returns
    ///
    /// The newly assigned 0-based counter index.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] with [`crate::RegexErrorKind::CompilationFailed`] if
    /// `counter_count` overflows `usize`.
    fn alloc_counter(&mut self) -> Result<usize, RegexError> {
        let id = self.counter_count;
        self.counter_count = self.counter_count.checked_add(1).ok_or_else(|| {
            RegexError::compilation_failed("Loop counter register limit exceeded")
        })?;
        Ok(id)
    }

    /// Allocates a fresh zero-width guard register ID.
    ///
    /// # Returns
    ///
    /// The newly assigned 0-based guard index.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] with [`crate::RegexErrorKind::CompilationFailed`] if
    /// `guard_count` overflows `usize`.
    fn alloc_guard(&mut self) -> Result<usize, RegexError> {
        let id = self.guard_count;
        self.guard_count = self.guard_count.checked_add(1).ok_or_else(|| {
            RegexError::compilation_failed("Zero-width guard register limit exceeded")
        })?;
        Ok(id)
    }

    /// Returns the instruction PC that the next pushed [`Instruction`] will occupy.
    #[inline]
    fn current_pc(&self) -> usize {
        self.instructions.len()
    }

    /// Patches an existing placeholder instruction at `pc` via mutable slice lookup
    /// without panicking.
    ///
    /// # Arguments
    ///
    /// * `pc` - Previously recorded index into `self.instructions`.
    /// * `instr` - Replacement instruction with resolved jump/branch targets.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] with [`crate::RegexErrorKind::CompilationFailed`] if `pc`
    /// is out of bounds.
    fn patch(&mut self, pc: usize, instr: Instruction) -> Result<(), RegexError> {
        let slot = self.instructions.get_mut(pc).ok_or_else(|| {
            RegexError::compilation_failed("Internal compiler error: invalid patch PC")
        })?;
        *slot = instr;
        Ok(())
    }

    /// Compiles an [`AstNode`] sequentially into `self.instructions`.
    ///
    /// # Arguments
    ///
    /// * `node` - AST node to lower into VM bytecode.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] on capture slot arithmetic overflow, lookbehind validation or
    /// compilation failure, register exhaustion, or unresolved [`AstNode::NamedBackref`].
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
                // Map 1-based capture group `index` to slot pair `[2 * index, 2 * index + 1]`.
                let start_slot = index
                    .checked_mul(2)
                    .ok_or_else(|| RegexError::compilation_failed("Capture slot index overflow"))?;
                let end_slot = start_slot
                    .checked_add(1)
                    .ok_or_else(|| RegexError::compilation_failed("Capture slot index overflow"))?;
                self.instructions.push(Instruction::SaveSlot(start_slot));
                self.emit_node(sub)?;
                self.instructions.push(Instruction::SaveSlot(end_slot));
                Ok(())
            }
            AstNode::NonCapturingGroup(sub) => self.emit_node(sub),
            AstNode::AtomicGroup(sub) => {
                // Bracket the atomic sub-expression so choices created inside are pruned on exit.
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
                // Only lookbehinds need backward character scan bounds; lookaheads scan from `pos`.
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
            // Parser resolution pass must replace every `NamedBackref` with `Backref` prior to compilation.
            AstNode::NamedBackref { name, offset, .. } => Err(RegexError::backreference(
                format!("Unresolved named backreference <{name}>"),
                Some(*offset),
            )),
        }
    }

    /// Emits ordered left-to-right alternation `b0 | b1 | ... | bn`.
    ///
    /// Chains a `Split` + trailing `Jump` for each leading branch and emits the final
    /// branch inline without an extra `Jump`, then backpatches all trailing `Jump`s to the
    /// join point `after_pc`.
    ///
    /// # Arguments
    ///
    /// * `subs` - Slice of alternation branch AST nodes in priority order.
    ///
    /// # Errors
    ///
    /// Propagates any compilation error from emitting branches or backpatching jumps.
    fn emit_alternation(&mut self, subs: &[AstNode]) -> Result<(), RegexError> {
        let Some((last, head)) = subs.split_last() else {
            return Ok(());
        };
        // Fast path for single-branch alternations: emit directly without Split/Jump overhead.
        if head.is_empty() {
            return self.emit_node(last);
        }

        let mut end_jumps = Vec::with_capacity(head.len());
        for branch in head {
            // Emit placeholder Split; `first` runs `branch` immediately, `second` tries next branch.
            let split_pc = self.current_pc();
            self.instructions.push(Instruction::Split {
                first: 0,
                second: 0,
            });
            let first_pc = self.current_pc();
            self.emit_node(branch)?;
            // Emit placeholder Jump to skip remaining branches once this branch succeeds.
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

        // Emit the final branch directly so it falls through naturally to `after_pc`.
        self.emit_node(last)?;
        let after_pc = self.current_pc();
        for jpc in end_jumps {
            self.patch(jpc, Instruction::Jump(after_pc))?;
        }
        Ok(())
    }

    /// Emits counter-managed loop bytecode for bounded and unbounded quantifiers.
    ///
    /// Emits the bytecode layout:
    /// ```text
    /// [AtomicPush]                (if Possessive)
    /// CounterInit(cid)
    /// head: CounterBranch(cid, min, max, reluctant, body_pc, next_pc)
    /// body: ZeroWidthGuardStart(gid)
    ///       <sub bytecode>
    ///       ZeroWidthGuardCheck(gid, cid, min)
    ///       CounterIncJump(cid, head)
    /// next: [AtomicPop]           (if Possessive)
    /// ```
    ///
    /// # Arguments
    ///
    /// * `sub` - Repeated body AST node.
    /// * `min` - Minimum required repetitions.
    /// * `max` - Optional inclusive upper bound (`None` means unbounded).
    /// * `kind` - Greedy, reluctant, or possessive quantifier strategy.
    ///
    /// # Errors
    ///
    /// Returns [`RegexError`] on register allocation overflow, sub-node compilation failure,
    /// or instruction backpatching failure.
    fn emit_repetition(
        &mut self,
        sub: &AstNode,
        min: u32,
        max: Option<u32>,
        kind: QuantifierKind,
    ) -> Result<(), RegexError> {
        // Possessive quantifiers lock in their greedy match by discarding loop backtrack frames.
        if kind == QuantifierKind::Possessive {
            self.instructions.push(Instruction::AtomicPush);
        }

        let cid = self.alloc_counter()?;
        let gid = self.alloc_guard()?;
        self.instructions.push(Instruction::CounterInit(cid));

        // Emit placeholder loop header; `body_pc` and `next_pc` are backpatched below.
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
        // Record `pos` before body execution to detect zero-width repetitions after `min`.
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

/// Compiles a standalone sub-program for lookarounds without overwriting outer group 0 slots.
///
/// Unlike [`compile_vm`], this helper omits `SaveSlot(0)` and `SaveSlot(1)` so evaluating
/// a lookaround in a child VM frame leaves the parent match's overall `[start, end)` span
/// intact while still preserving any 1-based capture groups declared inside `sub`.
///
/// # Arguments
///
/// * `sub` - Lookaround body AST node.
///
/// # Returns
///
/// A [`Program`] whose `capture_count` is `0` (child frame inherits parent slot buffer
/// length) and whose `instructions` end with [`Instruction::Match`].
///
/// # Errors
///
/// Propagates any [`RegexError`] from [`VmCompiler::emit_node`].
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
        // Parent VM frame supplies the full slot slice sized to the outer `capture_count`.
        capture_count: 0,
        counter_count: compiler.counter_count,
        guard_count: compiler.guard_count,
        start_prefilter,
        max_backtrack_frames: DEFAULT_MAX_BACKTRACK_FRAMES,
        max_undo_entries: DEFAULT_MAX_UNDO_ENTRIES,
    })
}
