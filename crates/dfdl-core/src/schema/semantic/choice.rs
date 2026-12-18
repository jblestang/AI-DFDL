//! Precompiled `xs:choice` dispatch plans (`ChoicePlan`) for parse and unparse backends.
//!
//! # Architecture Role
//!
//! During Semantic IR (`SemanticSchema`) lowering, every `TermKind::Choice` node is lowered
//! into an immutable `ChoicePlan` stored on `SemanticTermKind::Choice`. Lowering runs after
//! the `can_be_empty` and `skippable` reachability analyses and expression lowering
//! (`BoundExprOp`) have finished.
//!
//! Precomputing these tables up front eliminates:
//! - Runtime re-parsing and character-entity decoding of `dfdl:choiceBranchKey` and
//!   `dfdl:choiceBranchKeyRanges` whitespace-delimited strings on every parse step.
//! - Recursive per-event branch `QName` graph traversals during unparsing.
//! - Ad-hoc 1-byte discriminator tag extraction in `dfdl-jit`.
//!
//! # Key Invariants
//!
//! - **Declaration-order precedence:** When multiple branches share a literal key, overlap on
//!   a numeric range, or match the same leading visible `QName`, the earliest branch in schema
//!   declaration order wins (`exact_keys` uses first-insertion semantics, `key_ranges` is
//!   scanned in order, `byte_lut` uses `get_or_insert`, and `ChoiceUnparseMatch::Ambiguous`
//!   records `first_branch`).
//! - **Hidden-group exclusion:** Hidden terms (`dfdl:hiddenGroupRef`, `is_hidden`) emit no
//!   infoset events on unparse, so `collect_branch_first_qnames` skips them and ordered
//!   sequences continue scanning past `skippable` or `can_be_empty` members.
//! - **Cycle safety:** Graph traversals guard against recursive group references using a
//!   visited `NodeId` stack.
//! - **Allocation-free unparse lookup:** `unparse_first_elements` is sorted lexicographically
//!   by `(namespace, local_name)` so `ChoicePlan::select_unparse_branch` runs in O(log K)
//!   via binary search without allocating.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
//! - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Properties)
//! - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceBranchKey`)
//! - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceBranchKeyRanges` and Choice Unparsing)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:initiatedContent`)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Unique Particle Attribution)

extern crate alloc;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use crate::schema::ir::{CompiledChoice, CompiledTerm, NodeId, SequenceKind, TermKind};
use crate::types::QName;

/// Pre-parsed inclusive signed integer range from `dfdl:choiceBranchKeyRanges`.
///
/// Each pair of whitespace-separated integer tokens on a choice branch's
/// `dfdl:choiceBranchKeyRanges` property lowers into one `ChoiceKeyRange`. Ranges are
/// evaluated sequentially in schema declaration order after exact string-key lookup fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceBranchKeyRanges`)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceKeyRange {
    /// Inclusive lower bound of the integer key interval (parsed as `i128`; no swapping is
    /// performed if `min > max`, in which case the range matches no keys).
    pub min: i128,
    /// Inclusive upper bound of the integer key interval (matches when `min <= key <= max`).
    pub max: i128,
    /// Zero-based `NodeId` of the target choice branch selected when a dispatch key falls
    /// within `[min, max]`.
    pub branch_id: NodeId,
}

/// Precompiled constant `dfdlx:lookAhead(offset, bits)` dispatch metadata for `xs:choice`.
///
/// Constructed when a choice's `dfdl:choiceDispatchKey` expression lowers to
/// `BoundExprOp::LookAheadU64` with a constant bit offset and a bit width in `1..=64`.
/// Allows parsers and JIT backends to read the lookahead bitfield directly and resolve the
/// target branch without evaluating an XPath/DFDL expression AST or formatting strings.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey` / `dfdl:choiceBranchKey`)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`dfdl:choiceBranchKeyRanges`)
/// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227) (DFDL Extension Functions)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledLookAheadDispatch {
    /// Constant bit offset (in bits, 0-based) ahead of the current stream cursor position.
    pub offset_bits: usize,
    /// Constant bit width read by `dfdlx:lookAhead` (guaranteed in `1..=64`).
    pub bit_count: u8,
    /// Bit order (`MostSignificantBitFirst` or `LeastSignificantBitFirst`) in scope on the
    /// owning `xs:choice`.
    pub bit_order: crate::io::BitOrder,
    /// Byte order (`BigEndian` or `LittleEndian`) in scope on the owning `xs:choice`.
    pub byte_order: crate::io::ByteOrder,
    /// `true` when the `dfdlx:lookAhead` call is wrapped in `xs:string(...)` or `fn:string(...)`.
    pub cast_to_string: bool,
    /// O(1) 256-slot lookup table populated when `bit_count <= 8`, merging canonical integer
    /// `choiceBranchKey` values and `choiceBranchKeyRanges` clamped to `[0, 255]`.
    pub byte_lut: Option<alloc::boxed::Box<[Option<NodeId>; 256]>>,
    /// Sorted `(key, branch_id)` pairs for O(log K) binary-search lookup when `bit_count > 8`.
    /// Empty when `byte_lut` is `Some`.
    pub int_keys: Vec<(u64, NodeId)>,
}

impl CompiledLookAheadDispatch {
    /// Resolves a decoded `u64` lookahead sample against precompiled LUT/binary-search keys and ranges.
    ///
    /// When `bit_count <= 8`, `byte_lut` already fuses both exact canonical keys and numeric
    /// ranges, so an immediate O(1) table lookup suffices. Otherwise (`bit_count > 8`), this
    /// binary-searches `int_keys` first and falls back to scanning `key_ranges` in schema
    /// declaration order.
    ///
    /// # Arguments
    ///
    /// * `raw` - Unsigned integer sample decoded from `offset_bits` for `bit_count` bits.
    /// * `key_ranges` - Choice-level `dfdl:choiceBranchKeyRanges` slice in declaration order
    ///   (unused when `byte_lut` is `Some`).
    ///
    /// # Returns
    ///
    /// `Some(branch_id)` for the first matching branch in declaration order, or `None` if no
    /// canonical key or inclusive range covers `raw`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
    #[inline]
    #[must_use]
    pub fn lookup_u64(&self, raw: u64, key_ranges: &[ChoiceKeyRange]) -> Option<NodeId> {
        // Fast path: for `<= 8`-bit lookahead, exact keys and ranges are pre-merged in `byte_lut`.
        if let Some(ref lut) = self.byte_lut {
            return usize::try_from(raw)
                .ok()
                .and_then(|idx| lut.get(idx).copied().flatten());
        }
        // Wide path (`bit_count > 8`): check exact canonical keys via binary search first.
        if let Ok(pos) = self.int_keys.binary_search_by_key(&raw, |&(k, _)| k) {
            return self.int_keys.get(pos).map(|&(_, id)| id);
        }
        // Fallback: widen to `i128` and test inclusive `choiceBranchKeyRanges` in schema order.
        let key_i128 = i128::from(raw);
        for range in key_ranges {
            if key_i128 >= range.min && key_i128 <= range.max {
                return Some(range.branch_id);
            }
        }
        None
    }
}

/// Parses canonical unsigned base-10 integers matching `u64::fmt` output (`"0"` or `[1-9][0-9]*`).
///
/// Rejecting leading zeros (other than `"0"`), sign prefixes, and whitespace ensures that
/// precompiled integer tables (`byte_lut`, `int_keys`, and `Direct` single-byte tags) only
/// index strings that match `u64::to_string()` byte-for-byte. Non-canonical keys such as
/// `"01"` or `"+1"` remain in `exact_keys` for string dispatch without corrupting integer LUTs.
///
/// # Arguments
///
/// * `k` - Decoded single `choiceBranchKey` token.
///
/// # Returns
///
/// `Some(value)` if `k` is a canonical base-10 `u64` representation, or `None` otherwise.
fn parse_canonical_u64_key(k: &str) -> Option<u64> {
    // Reject empty strings and any token containing signs, whitespace, or non-ASCII digits.
    if k.is_empty() || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Reject multi-digit tokens with leading zeros (e.g., `"00"`, `"07"`) to preserve canonicality.
    if k.len() > 1 && k.starts_with('0') {
        return None;
    }
    k.parse::<u64>().ok()
}

/// Parse-time dispatch strategy for an `xs:choice`.
///
/// Determined statically from the presence of `dfdl:choiceDispatchKey` on the choice term.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choice Dispatch Properties)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:initiatedContent`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceParseDispatch {
    /// Direct dispatch driven by `dfdl:choiceDispatchKey` (no speculative branch backtracking).
    Direct {
        /// Pre-decoded literal branch keys mapped to their first matching branch `NodeId`
        /// in schema declaration order (with DFDL character entities already expanded).
        exact_keys: BTreeMap<String, NodeId>,
        /// Pre-parsed inclusive numeric ranges from `dfdl:choiceBranchKeyRanges` in declaration order.
        key_ranges: Vec<ChoiceKeyRange>,
        /// `true` when `choiceDispatchKey` is a constant literal expression (triggers a Schema
        /// Definition Warning during unparse when selecting a branch dynamically).
        is_constant_dispatch_key: bool,
        /// Raw `dfdl:choiceDispatchKey` literal/expression string when constant, retained for
        /// Schema Definition Warning diagnostics.
        constant_dispatch_key_raw: Option<alloc::boxed::Box<str>>,
        /// Precompiled `dfdlx:lookAhead(offset, bits)` dispatch plan when `choiceDispatchKey`
        /// lowers to `BoundExprOp::LookAheadU64`.
        lookahead: Option<alloc::boxed::Box<CompiledLookAheadDispatch>>,
    },
    /// Sequential point-of-uncertainty branch exploration in schema declaration order.
    Sequential {
        /// `true` when `dfdl:initiatedContent="yes"` applies to direct branches, causing a
        /// branch's initiator match to act as an implicit discriminator.
        initiated_content: bool,
    },
}

/// Per-branch metadata precomputed for `dfdl-jit` and unparser fallback logic.
///
/// Stored in schema declaration order inside `ChoicePlan::branches`.
///
/// # Normative References
///
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChoiceBranchPlan {
    /// Zero-based `NodeId` of this choice branch.
    pub branch_id: NodeId,
    /// Single-byte discriminator tag extracted from `choiceBranchKey` (under `Direct` dispatch,
    /// strictly a single canonical integer token in `0..=255`; under `Sequential` dispatch,
    /// numeric `0..=255`, 1-byte ASCII key, or a 1-byte static `initiator`).
    pub single_byte_tag: Option<u8>,
    /// `true` when the branch declares `dfdl:choiceBranchKeyRanges`.
    pub has_key_ranges: bool,
    /// `true` when this branch can legally produce zero infoset events on unparse (sourced
    /// from the semantic `can_be_empty` analysis).
    pub can_be_empty_on_unparse: bool,
}

/// Outcome of matching an infoset element `QName` against a choice's first-element map.
///
/// Captures whether unparse branch selection by next infoset element is unambiguous or
/// violates Unique Particle Attribution (UPA) across multiple branches.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Unparsing)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Unique Particle Attribution)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceUnparseMatch {
    /// Exactly one choice branch can begin with this element `QName`.
    Unique(NodeId),
    /// Multiple choice branches can begin with this element `QName` (UPA ambiguity on unparse).
    Ambiguous {
        /// First matching branch `NodeId` in schema declaration order.
        first_branch: NodeId,
    },
}

impl ChoiceUnparseMatch {
    /// Returns the winning or first matching branch `NodeId`.
    ///
    /// # Returns
    ///
    /// The unique branch `NodeId` for `Unique`, or `first_branch` in schema declaration order
    /// for `Ambiguous`.
    #[inline]
    #[must_use]
    pub const fn first_branch(&self) -> NodeId {
        match *self {
            Self::Unique(id) | Self::Ambiguous { first_branch: id } => id,
        }
    }
}

/// Sorted lookup entry mapping a first visible infoset element `QName` to its branch match status.
///
/// Stored sorted by `(namespace, local_name)` in `ChoicePlan::unparse_first_elements` to
/// enable allocation-free binary search in `ChoicePlan::select_unparse_branch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnparseBranchEntry {
    /// Optional XML namespace URI (`None` represents an unqualified/no-namespace element).
    namespace: Option<String>,
    /// Element local name (non-empty NCName).
    local_name: String,
    /// Unparse branch resolution status (`Unique` or `Ambiguous`).
    target: ChoiceUnparseMatch,
}

/// Precompiled parse and unparse dispatch plan for a single `TermKind::Choice` term.
///
/// Consolidates direct/sequential parse dispatch tables, JIT single-byte tag metadata,
/// unparse first-element `QName` routing, empty-branch defaults, and explicit choice length
/// constraints into one compact structure.
///
/// # Normative References
///
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (`choiceLengthKind`, `choiceLength`, `choiceDispatchKey`)
/// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`choiceBranchKey`)
/// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`choiceBranchKeyRanges` and Empty Unparsing)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoicePlan {
    /// Parse-time dispatch mode (`Direct` vs `Sequential`).
    pub parse_dispatch: ChoiceParseDispatch,
    /// Ordered metadata for every branch of this choice in schema declaration order.
    pub branches: Vec<ChoiceBranchPlan>,
    /// `true` when two or more branches resolve to the same `ChoiceBranchPlan::single_byte_tag`,
    /// disqualifying naive 1-byte tag table uniqueness in `dfdl-jit`.
    pub has_duplicate_single_byte_tags: bool,
    /// Sorted map of first visible element `QName`s to unparse branch match results.
    unparse_first_elements: Vec<UnparseBranchEntry>,
    /// First branch in schema order that can produce zero infoset events when unparsing,
    /// used as fallback when no infoset element matches the choice.
    pub default_empty_branch: Option<NodeId>,
    /// Declared `dfdl:choiceLengthKind` (`Implicit` or `Explicit`).
    pub choice_length_kind: crate::schema::ir::LengthKind,
    /// Declared constant `dfdl:choiceLength` in bytes when `choice_length_kind` is `Explicit`.
    pub choice_length: Option<usize>,
    /// `true` when `dfdl:initiatedContent="yes"` applies to this choice.
    pub initiated_content: bool,
}

impl ChoicePlan {
    /// Lowers a `CompiledChoice` and its term properties into a `ChoicePlan`.
    ///
    /// Performs a single pass over `choice.branches` in schema declaration order to build:
    /// 1. Parse-time exact keys (`exact_keys`) and numeric ranges (`key_ranges`) when
    ///    `dfdl:choiceDispatchKey` is present.
    /// 2. Per-branch JIT single-byte tags (`single_byte_tag`) and duplicate-tag detection.
    /// 3. The default empty-on-unparse branch (`default_empty_branch`).
    /// 4. The sorted `unparse_first_elements` map with UPA ambiguity tracking.
    /// 5. An optional `CompiledLookAheadDispatch` when `dispatch_bound_op` is a valid
    ///    `BoundExprOp::LookAheadU64`.
    ///
    /// # Arguments
    ///
    /// * `terms` - Full slice of compiled IR terms from the schema.
    /// * `choice_term` - The `CompiledTerm` owning `choice` (supplies resolved properties).
    /// * `choice` - Compiled branch list (`CompiledChoice`) for `choice_term`.
    /// * `can_be_empty` - Slice indexed by `NodeId.0 as usize` indicating whether each term
    ///   can produce zero infoset events on unparse.
    /// * `skippable` - Slice indexed by `NodeId.0 as usize` indicating whether each term can
    ///   be skipped entirely on unparse (e.g., hidden groups or sequences of hidden terms).
    /// * `dispatch_bound_op` - Optional pre-bound expression operation for
    ///   `dfdl:choiceDispatchKey`, if expression lowering succeeded.
    ///
    /// # Returns
    ///
    /// A fully populated `ChoicePlan` ready for parse and unparse execution.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (DFDL Character Entities)
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expressions)
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197)
    #[must_use]
    pub(crate) fn lower(
        terms: &[CompiledTerm],
        choice_term: &CompiledTerm,
        choice: &CompiledChoice,
        can_be_empty: &[bool],
        skippable: &[bool],
        dispatch_bound_op: Option<&crate::schema::semantic::BoundExprOp>,
    ) -> Self {
        let props = &choice_term.properties;
        // Direct dispatch is active whenever either a lowered AST or raw property string exists.
        let has_dispatch_key =
            props.choice_dispatch_key_ast.is_some() || props.choice_dispatch_key.is_some();

        // Detect trivial constant expressions like `{'foo'}`, `{"foo"}`, or `{42}` / `{-1}` so
        // the unparser can emit a Schema Definition Warning (constant choiceDispatchKey).
        let is_constant_dispatch_key =
            props.choice_dispatch_key.as_deref().is_some_and(|cdk| {
                let trimmed = cdk.trim();
                trimmed
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .map(str::trim)
                    .is_some_and(|inner| {
                        !inner.is_empty()
                            && !inner.contains('/')
                            && !inner.contains('$')
                            && ((inner.starts_with('\'') && inner.ends_with('\''))
                                || (inner.starts_with('"') && inner.ends_with('"'))
                                || inner.chars().all(|c| c.is_ascii_digit() || c == '-'))
                    })
            });

        // Accumulators for parse dispatch, JIT single-byte tags, and unparse QName routing.
        let mut exact_keys: BTreeMap<String, NodeId> = BTreeMap::new();
        let mut key_ranges: Vec<ChoiceKeyRange> = Vec::new();
        let mut branch_plans: Vec<ChoiceBranchPlan> = Vec::with_capacity(choice.branches.len());
        let mut seen_tags: Vec<u8> = Vec::new();
        let mut has_duplicate_single_byte_tags = false;

        let mut unparse_map: BTreeMap<(Option<String>, String), ChoiceUnparseMatch> =
            BTreeMap::new();
        let mut default_empty_branch: Option<NodeId> = None;

        // Visit branches strictly in schema declaration order so first-match precedence holds.
        for &branch_id in &choice.branches {
            let b_term_opt = find_term(terms, branch_id);
            let b_can_empty = can_be_empty
                .get(branch_id.0 as usize)
                .copied()
                .unwrap_or(false);
            // Record the earliest branch capable of emitting zero infoset events on unparse.
            if default_empty_branch.is_none() && b_can_empty {
                default_empty_branch = Some(branch_id);
            }

            let mut single_byte_tag = None;
            let mut has_key_ranges = false;
            if let Some(b_term) = b_term_opt {
                if has_dispatch_key {
                    // Decode each whitespace-separated `choiceBranchKey` token (expanding DFDL
                    // entities such as `%SP;`) and keep only the first branch per distinct key.
                    if let Some(ref bk) = b_term.properties.choice_branch_key {
                        for k in bk.split_whitespace() {
                            let decoded =
                                crate::expr::properties::decode_dfdl_character_entities(k);
                            exact_keys.entry(decoded).or_insert(branch_id);
                        }
                    }
                    // Parse `choiceBranchKeyRanges` as consecutive `(min, max)` `i128` pairs,
                    // ignoring trailing odd tokens or non-numeric entries.
                    if let Some(ref br) = b_term.properties.choice_branch_key_ranges {
                        let tokens: Vec<&str> = br.split_whitespace().collect();
                        for chunk in tokens.chunks(2) {
                            if let (Some(c0), Some(c1)) = (chunk.first(), chunk.get(1)) {
                                if let (Ok(r_min), Ok(r_max)) =
                                    (c0.parse::<i128>(), c1.parse::<i128>())
                                {
                                    key_ranges.push(ChoiceKeyRange {
                                        min: r_min,
                                        max: r_max,
                                        branch_id,
                                    });
                                }
                            }
                        }
                    }
                }

                has_key_ranges = b_term.properties.choice_branch_key_ranges.is_some();
                single_byte_tag = if has_dispatch_key {
                    // Under Direct dispatch, only a single numeric `choiceBranchKey` in `0..=255`
                    // maps to a single-byte tag; never coerce 1-char ASCII keys like `"T"` -> `84`.
                    b_term.properties.choice_branch_key.as_deref().and_then(|bk| {
                        let mut it = bk.split_whitespace();
                        match (it.next(), it.next()) {
                            (Some(tok), None) => parse_canonical_u64_key(tok)
                                .and_then(|v| u8::try_from(v).ok()),
                            _ => None,
                        }
                    })
                } else if let Some(ref bk) = b_term.properties.choice_branch_key {
                    // Under Sequential dispatch, accept numeric `0..=255` or a 1-byte ASCII key.
                    let trimmed = bk.trim();
                    if let Ok(num) = trimmed.parse::<u8>() {
                        Some(num)
                    } else if let (true, Some(&b)) =
                        (trimmed.len() == 1 && trimmed.is_ascii(), trimmed.as_bytes().first())
                    {
                        Some(b)
                    } else {
                        None
                    }
                } else if let Some(init) = b_term.properties.initiator_str() {
                    // Otherwise fall back to a 1-byte static initiator for sequential JIT probing.
                    if let (1, Some(&b)) = (init.len(), init.as_bytes().first()) {
                        Some(b)
                    } else {
                        None
                    }
                } else {
                    None
                };
            }

            // Track duplicate single-byte tags so JIT backends know whether byte-tag lookup is 1:1.
            if let Some(tag) = single_byte_tag {
                if seen_tags.contains(&tag) {
                    has_duplicate_single_byte_tags = true;
                } else {
                    seen_tags.push(tag);
                }
            }

            branch_plans.push(ChoiceBranchPlan {
                branch_id,
                single_byte_tag,
                has_key_ranges,
                can_be_empty_on_unparse: b_can_empty,
            });

            // Precompute all first visible element QNames reachable from this branch for O(log N)
            // unparse dispatch and static-topology UPA checking.
            let mut branch_qnames: BTreeSet<(Option<String>, String)> = BTreeSet::new();
            let mut visited: Vec<NodeId> = Vec::new();
            collect_branch_first_qnames(
                terms,
                branch_id,
                can_be_empty,
                skippable,
                &mut visited,
                &mut branch_qnames,
            );
            // Merge this branch's leading QNames into `unparse_map`, promoting duplicates to
            // `Ambiguous` while preserving the earliest `first_branch`.
            for key in branch_qnames {
                match unparse_map.get_mut(&key) {
                    None => {
                        unparse_map.insert(key, ChoiceUnparseMatch::Unique(branch_id));
                    }
                    Some(entry @ ChoiceUnparseMatch::Unique(_)) => {
                        let first = entry.first_branch();
                        *entry = ChoiceUnparseMatch::Ambiguous {
                            first_branch: first,
                        };
                    }
                    Some(ChoiceUnparseMatch::Ambiguous { .. }) => {}
                }
            }
        }

        // Build parse dispatch plan: Direct (with optional LookAhead compilation) vs Sequential.
        let parse_dispatch = if has_dispatch_key {
            let constant_dispatch_key_raw = if is_constant_dispatch_key {
                props.choice_dispatch_key.as_deref().map(alloc::boxed::Box::from)
            } else {
                None
            };
            // Compile constant `dfdlx:lookAhead(offset, bits)` when width is within `1..=64`.
            let lookahead = match dispatch_bound_op {
                Some(crate::schema::semantic::BoundExprOp::LookAheadU64 {
                    offset,
                    bits,
                    cast_to_string,
                }) if (1..=64).contains(bits) => {
                    let bit_count = *bits as u8;
                    // Guard `1u128 << 64` vs `u64::MAX` when computing the representable bit-width cap.
                    let max_val: u128 = if bit_count == 64 {
                        u128::from(u64::MAX)
                    } else {
                        (1u128 << bit_count).saturating_sub(1)
                    };
                    if bit_count <= 8 {
                        // Populate a 256-entry O(1) LUT: exact keys take priority, then ranges
                        // fill unassigned slots via `get_or_insert` in declaration order.
                        let mut lut = alloc::boxed::Box::new([None; 256]);
                        for (k, &bid) in &exact_keys {
                            if let Some(v) = parse_canonical_u64_key(k) {
                                if v <= 255 && u128::from(v) <= max_val {
                                    if let Some(slot) = lut.get_mut(v as usize) {
                                        *slot = Some(bid);
                                    }
                                }
                            }
                        }
                        for kr in &key_ranges {
                            let lo = kr.min.max(0);
                            let hi = kr.max.min(max_val as i128).min(255);
                            if lo <= hi {
                                for v in lo..=hi {
                                    if let Some(slot) = lut.get_mut(v as usize) {
                                        slot.get_or_insert(kr.branch_id);
                                    }
                                }
                            }
                        }
                        Some(alloc::boxed::Box::new(CompiledLookAheadDispatch {
                            offset_bits: *offset,
                            bit_count,
                            bit_order: props.bit_order,
                            byte_order: props.byte_order,
                            cast_to_string: *cast_to_string,
                            byte_lut: Some(lut),
                            int_keys: Vec::new(),
                        }))
                    } else {
                        // Wide lookahead (`bit_count > 8`): collect canonical keys within
                        // `[0, max_val]` and sort by key for binary search.
                        let mut int_keys: Vec<(u64, NodeId)> = Vec::new();
                        for (k, &bid) in &exact_keys {
                            if let Some(v) = parse_canonical_u64_key(k) {
                                if u128::from(v) <= max_val {
                                    int_keys.push((v, bid));
                                }
                            }
                        }
                        int_keys.sort_by_key(|&(k, _)| k);
                        Some(alloc::boxed::Box::new(CompiledLookAheadDispatch {
                            offset_bits: *offset,
                            bit_count,
                            bit_order: props.bit_order,
                            byte_order: props.byte_order,
                            cast_to_string: *cast_to_string,
                            byte_lut: None,
                            int_keys,
                        }))
                    }
                }
                _ => None,
            };
            ChoiceParseDispatch::Direct {
                exact_keys,
                key_ranges,
                is_constant_dispatch_key,
                constant_dispatch_key_raw,
                lookahead,
            }
        } else {
            ChoiceParseDispatch::Sequential {
                initiated_content: props.initiated_content,
            }
        };

        // Drain the `BTreeMap` in sorted `(namespace, local_name)` order into a compact `Vec`.
        let unparse_first_elements = unparse_map
            .into_iter()
            .map(|((namespace, local_name), target)| UnparseBranchEntry {
                namespace,
                local_name,
                target,
            })
            .collect();

        Self {
            parse_dispatch,
            branches: branch_plans,
            has_duplicate_single_byte_tags,
            unparse_first_elements,
            default_empty_branch,
            choice_length_kind: props.choice_length_kind,
            choice_length: props.choice_length,
            initiated_content: props.initiated_content,
        }
    }

    /// Resolves a runtime `choiceDispatchKey` string against precompiled keys and numeric ranges.
    ///
    /// First performs an exact `BTreeMap` lookup against entity-decoded `choiceBranchKey` values.
    /// If no exact key matches, attempts to parse `key` as a signed `i128` integer and checks
    /// each `ChoiceKeyRange` in schema declaration order.
    ///
    /// # Arguments
    ///
    /// * `key` - String result produced by evaluating `dfdl:choiceDispatchKey` at runtime.
    ///
    /// # Returns
    ///
    /// `Some(branch_id)` for the first matching branch, or `None` if `parse_dispatch` is
    /// `Sequential` or if neither `exact_keys` nor `key_ranges` matches `key`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`choiceDispatchKey` / `choiceBranchKey`)
    /// - [DFDL 1.0 §15.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570197) (`choiceBranchKeyRanges`)
    #[must_use]
    pub fn lookup_dispatch_key(&self, key: &str) -> Option<NodeId> {
        // Direct dispatch keys only exist when `dfdl:choiceDispatchKey` is configured.
        let ChoiceParseDispatch::Direct {
            exact_keys,
            key_ranges,
            ..
        } = &self.parse_dispatch
        else {
            return None;
        };
        // Exact string match takes precedence over range matching per DFDL 1.0 §15.1.2/§15.1.3.
        if let Some(&b_id) = exact_keys.get(key) {
            return Some(b_id);
        }
        // Parse as signed `i128` and scan inclusive ranges in schema declaration order.
        let key_num = key.parse::<i128>().ok()?;
        for range in key_ranges {
            if key_num >= range.min && key_num <= range.max {
                return Some(range.branch_id);
            }
        }
        None
    }

    /// Looks up the branch matching an infoset element's `QName` in O(log K) without allocating.
    ///
    /// Binary-searches `unparse_first_elements` (pre-sorted by `(namespace, local_name)`)
    /// using borrowed `&str` slices so the unparser hot path performs zero heap allocations.
    ///
    /// # Arguments
    ///
    /// * `name` - Qualified name (`QName`) of the next visible infoset element to unparse.
    ///
    /// # Returns
    ///
    /// `Some(ChoiceUnparseMatch::Unique(id))` if a single branch can start with `name`,
    /// `Some(ChoiceUnparseMatch::Ambiguous { first_branch })` if multiple branches can start
    /// with `name`, or `None` if no branch can begin with `name`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Unparsing)
    /// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Unique Particle Attribution)
    #[must_use]
    pub fn select_unparse_branch(&self, name: &QName) -> Option<ChoiceUnparseMatch> {
        // Borrow target namespace and local name slices for allocation-free binary search.
        let target_ns = name.namespace.as_deref();
        let target_local = name.local_name.as_str();
        let idx = self
            .unparse_first_elements
            .binary_search_by(|entry| {
                (entry.namespace.as_deref(), entry.local_name.as_str())
                    .cmp(&(target_ns, target_local))
            })
            .ok()?;
        self.unparse_first_elements.get(idx).map(|e| e.target)
    }

    /// Returns `true` when `dfdl:choiceDispatchKey` is a constant literal expression.
    ///
    /// Used by the unparser to decide whether to emit a Schema Definition Warning (SDW) when
    /// a constant dispatch key expression ignores dynamic infoset state.
    ///
    /// # Returns
    ///
    /// `true` iff `parse_dispatch` is `ChoiceParseDispatch::Direct` with
    /// `is_constant_dispatch_key == true`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    #[inline]
    #[must_use]
    pub const fn has_constant_dispatch_key(&self) -> bool {
        matches!(
            self.parse_dispatch,
            ChoiceParseDispatch::Direct {
                is_constant_dispatch_key: true,
                ..
            }
        )
    }

    /// Returns the raw constant `dfdl:choiceDispatchKey` string for warning emission, if any.
    ///
    /// # Returns
    ///
    /// `Some(&str)` containing the raw constant expression string when
    /// `has_constant_dispatch_key()` is `true`, or `None` otherwise.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196)
    #[inline]
    #[must_use]
    pub fn constant_dispatch_key_raw(&self) -> Option<&str> {
        match &self.parse_dispatch {
            ChoiceParseDispatch::Direct {
                constant_dispatch_key_raw,
                ..
            } => constant_dispatch_key_raw.as_deref(),
            ChoiceParseDispatch::Sequential { .. } => None,
        }
    }

    /// Returns `true` when the choice dispatch mode is compatible with JIT tag dispatch.
    ///
    /// `Sequential` choices are always JIT-compatible. `Direct` choices are JIT-compatible
    /// only when `lookahead` is a 0-bit-offset, 8-bit, MSB-first `dfdlx:lookAhead(0, 8)`
    /// formatted as `xs:string` (`cast_to_string == true`) with no `choiceBranchKeyRanges`.
    ///
    /// # Returns
    ///
    /// `true` if `dfdl-jit` can emit specialized tag-dispatch machine code for this choice.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194)
    /// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
    #[inline]
    #[must_use]
    pub fn is_jit_dispatch_compatible(&self) -> bool {
        match &self.parse_dispatch {
            // Sequential choices use speculative branch probing or 1-byte initiator/key tags.
            ChoiceParseDispatch::Sequential { .. } => true,
            // Direct dispatch is JIT-eligible only for byte-aligned 1-byte MSB lookahead without ranges.
            ChoiceParseDispatch::Direct {
                lookahead: Some(la),
                key_ranges,
                ..
            } => {
                la.offset_bits == 0
                    && la.bit_count == 8
                    && matches!(la.bit_order, crate::io::BitOrder::MostSignificantBitFirst)
                    && la.cast_to_string
                    && key_ranges.is_empty()
            }
            // Arbitrary runtime XPath dispatch keys require interpreter/evaluator fallback.
            ChoiceParseDispatch::Direct {
                lookahead: None, ..
            } => false,
        }
    }
}

/// Collects all visible element `QName`s that can initiate `term_id` in the infoset during unparsing.
///
/// Mirrors the exact recursion and hidden-group rules of unparser choice matching:
/// - Hidden terms (`is_hidden`) produce no infoset events and return immediately.
/// - Non-hidden elements contribute their own `QName` and stop further scanning (including
///   elements computed via `dfdl:inputValueCalc`, which still appear in the unparsed infoset).
/// - Unordered sequences (`SequenceKind::Unordered`) collect leading `QName`s from all members.
/// - Ordered sequences (`SequenceKind::Ordered`) collect from each member in order and stop at
///   the first member that is neither `skippable` nor `can_be_empty`.
/// - Nested choices and group references recurse across all branches / targets.
/// - Cycles are broken safely via the `visited` path stack.
///
/// # Arguments
///
/// * `terms` - Full slice of compiled IR terms.
/// * `term_id` - `NodeId` of the term currently being inspected.
/// * `can_be_empty` - Slice indexed by `NodeId.0 as usize` indicating empty-on-unparse capability.
/// * `skippable` - Slice indexed by `NodeId.0 as usize` indicating completely skippable terms.
/// * `visited` - Active recursion stack of `NodeId`s used to prevent infinite loops on cycles.
/// * `out` - Accumulator `BTreeSet` receiving `(namespace, local_name)` tuples.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) (Unique Particle Attribution)
fn collect_branch_first_qnames(
    terms: &[CompiledTerm],
    term_id: NodeId,
    can_be_empty: &[bool],
    skippable: &[bool],
    visited: &mut Vec<NodeId>,
    out: &mut BTreeSet<(Option<String>, String)>,
) {
    // Cycle guard: abort if `term_id` is already on the active recursion stack.
    if visited.contains(&term_id) {
        return;
    }
    let Some(term) = find_term(terms, term_id) else {
        return;
    };
    // Hidden terms emit no infoset events and cannot satisfy an unparse QName match.
    if term.properties.is_hidden {
        return;
    }
    visited.push(term_id);
    match &term.kind {
        // Leaf element: record its visible QName as a valid first element of the branch.
        TermKind::Element(el) => {
            out.insert((
                el.name.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                el.name.local_name.clone(),
            ));
        }
        TermKind::Sequence(seq) => {
            if term.properties.sequence_kind == SequenceKind::Unordered {
                // Unordered sequence: any member may appear first in the infoset.
                for &m_id in &seq.members {
                    collect_branch_first_qnames(terms, m_id, can_be_empty, skippable, visited, out);
                }
            } else {
                // Ordered sequence: advance past a member only if it can be skipped or empty.
                for &m_id in &seq.members {
                    collect_branch_first_qnames(terms, m_id, can_be_empty, skippable, visited, out);
                    let m_slot = m_id.0 as usize;
                    let m_skip = skippable.get(m_slot).copied().unwrap_or(false);
                    let m_empty = can_be_empty.get(m_slot).copied().unwrap_or(false);
                    if !m_skip && !m_empty {
                        break;
                    }
                }
            }
        }
        // Nested choice: any branch of the inner choice can initiate this term.
        TermKind::Choice(ch) => {
            for &b_id in &ch.branches {
                collect_branch_first_qnames(terms, b_id, can_be_empty, skippable, visited, out);
            }
        }
        // Group reference: follow through to the referenced model group definition.
        TermKind::GroupRef(target_id) => {
            collect_branch_first_qnames(terms, *target_id, can_be_empty, skippable, visited, out);
        }
    }
    // Pop from active path so diamond-shaped DAGs can revisit `term_id` via sibling paths.
    let _ = visited.pop();
}

/// Resolves a term by `NodeId` using an O(1) index fast-path when IDs match slice indices.
///
/// Falls back to a linear scan if `terms` is sparse, reordered, or `id.0` does not match the
/// stored `CompiledTerm::id` at that index.
///
/// # Arguments
///
/// * `terms` - Slice of compiled IR terms to search.
/// * `id` - Target `NodeId` to locate.
///
/// # Returns
///
/// `Some(&CompiledTerm)` if a matching term exists in `terms`, or `None` otherwise.
#[inline]
fn find_term(terms: &[CompiledTerm], id: NodeId) -> Option<&CompiledTerm> {
    // O(1) fast path: dense IR arrays store `NodeId(i)` at index `i`.
    if let Some(t) = terms.get(id.0 as usize) {
        if t.id == id {
            return Some(t);
        }
    }
    // Linear fallback for sparse or non-contiguous term slices.
    terms.iter().find(|t| t.id == id)
}

/// Test-only counterpart to `collect_branch_first_qnames` operating on lowered `SemanticTerm`s.
///
/// Validates parity between the `CompiledTerm`-based lowering pass (`ChoicePlan::lower`)
/// and the post-lowering Semantic IR graph (`SemanticTermKind`).
///
/// # Arguments
///
/// * `semantic_terms` - Slot-indexed slice of lowered `SemanticTerm`s.
/// * `term_id` - `NodeId` of the semantic term being traversed.
/// * `skippable` - Slice indexed by `NodeId.0 as usize` marking fully skippable terms.
/// * `visited` - Active recursion path stack for cycle termination.
/// * `out` - Accumulator `BTreeSet` receiving `(namespace, local_name)` tuples.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
#[cfg(test)]
fn collect_branch_first_qnames_semantic(
    semantic_terms: &[Option<super::lowering::SemanticTerm>],
    term_id: NodeId,
    skippable: &[bool],
    visited: &mut Vec<NodeId>,
    out: &mut BTreeSet<(Option<String>, String)>,
) {
    use super::lowering::SemanticTermKind;

    // Cycle guard: prevent infinite recursion on self-referential group structures.
    if visited.contains(&term_id) {
        return;
    }
    let Some(Some(term)) = semantic_terms.get(term_id.0 as usize) else {
        return;
    };
    // Hidden semantic terms never produce infoset events on unparse.
    if term.framing.is_hidden {
        return;
    }
    visited.push(term_id);
    match &term.kind {
        // Simple and complex elements both emit an infoset element event matching `term.name`.
        SemanticTermKind::SimpleElement { .. } | SemanticTermKind::ComplexElement { .. } => {
            out.insert((
                term.name.namespace.as_ref().map(|ns| String::from(ns.as_str())),
                term.name.local_name.clone(),
            ));
        }
        SemanticTermKind::Sequence(seq) => {
            if seq.kind == SequenceKind::Unordered {
                // Unordered sequence: collect first QNames across all members.
                for m in &seq.members {
                    collect_branch_first_qnames_semantic(
                        semantic_terms,
                        m.member_id,
                        skippable,
                        visited,
                        out,
                    );
                }
            } else {
                // Ordered sequence: stop at the first member that is neither skippable nor empty.
                for m in &seq.members {
                    collect_branch_first_qnames_semantic(
                        semantic_terms,
                        m.member_id,
                        skippable,
                        visited,
                        out,
                    );
                    let m_slot = m.member_id.0 as usize;
                    let m_skip = skippable.get(m_slot).copied().unwrap_or(false);
                    let m_empty = semantic_terms
                        .get(m_slot)
                        .and_then(Option::as_ref)
                        .is_some_and(|st| st.analysis.can_be_empty_on_unparse);
                    if !m_skip && !m_empty {
                        break;
                    }
                }
            }
        }
        // Nested choice: recurse into every branch.
        SemanticTermKind::Choice(ch) => {
            for b in &ch.branches {
                collect_branch_first_qnames_semantic(
                    semantic_terms,
                    b.branch_id,
                    skippable,
                    visited,
                    out,
                );
            }
        }
        // Group reference: recurse into `immediate_target`.
        SemanticTermKind::GroupRef(gref) => {
            collect_branch_first_qnames_semantic(
                semantic_terms,
                gref.immediate_target,
                skippable,
                visited,
                out,
            );
        }
    }
    // Pop active stack frame so sibling DAG paths can still inspect `term_id`.
    let _ = visited.pop();
}

/// Test-only helper checking whether `branch_id` can start with `target` in the lowered Semantic IR.
///
/// Recomputes per-term `skippable` flags directly from `semantic_terms` and invokes
/// `collect_branch_first_qnames_semantic` to verify unparse choice-branch matching in tests.
///
/// # Arguments
///
/// * `semantic_terms` - Slot-indexed slice of lowered `SemanticTerm`s.
/// * `branch_id` - `NodeId` of the candidate choice branch.
/// * `target` - Infoset element `QName` to test against the branch's leading visible elements.
///
/// # Returns
///
/// `true` if `target` can appear as the first visible infoset element of `branch_id`.
///
/// # Normative References
///
/// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192)
/// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
#[cfg(test)]
pub(crate) fn branch_matches_qname_for_test(
    semantic_terms: &[Option<super::lowering::SemanticTerm>],
    branch_id: NodeId,
    target: &QName,
) -> bool {
    use super::lowering::SemanticTermKind;

    let slot_len = semantic_terms.len();
    let mut skippable = alloc::vec![false; slot_len];
    let mut visited = Vec::new();
    // Precompute `skippable` for every semantic term (terms that emit zero infoset events unconditionally).
    for term_opt in semantic_terms {
        let Some(term) = term_opt else {
            continue;
        };
        let mut stack = Vec::new();
        /// Recursively determines whether `id` produces no visible infoset elements along all paths.
        fn is_skip(
            semantic_terms: &[Option<super::lowering::SemanticTerm>],
            id: NodeId,
            stack: &mut Vec<NodeId>,
        ) -> bool {
            // Break cycles conservatively by returning `false`.
            if stack.contains(&id) {
                return false;
            }
            let Some(Some(t)) = semantic_terms.get(id.0 as usize) else {
                return false;
            };
            // Any hidden term is unconditionally skippable on unparse.
            if t.framing.is_hidden {
                return true;
            }
            stack.push(id);
            let res = match &t.kind {
                // Non-hidden elements always produce an infoset event when unparsed.
                SemanticTermKind::SimpleElement { .. }
                | SemanticTermKind::ComplexElement { .. } => false,
                // A sequence is skippable iff all of its members are skippable.
                SemanticTermKind::Sequence(s) => s
                    .members
                    .iter()
                    .all(|m| is_skip(semantic_terms, m.member_id, stack)),
                // A choice is skippable if at least one branch is skippable.
                SemanticTermKind::Choice(c) => c
                    .branches
                    .iter()
                    .any(|b| is_skip(semantic_terms, b.branch_id, stack)),
                // A group reference inherits skippability from its immediate target.
                SemanticTermKind::GroupRef(g) => {
                    is_skip(semantic_terms, g.immediate_target, stack)
                }
            };
            let _ = stack.pop();
            res
        }
        if let Some(s) = skippable.get_mut(term.id.0 as usize) {
            *s = is_skip(semantic_terms, term.id, &mut stack);
        }
    }
    // Collect all leading visible QNames reachable from `branch_id` and test membership.
    let mut qnames = BTreeSet::new();
    collect_branch_first_qnames_semantic(
        semantic_terms,
        branch_id,
        &skippable,
        &mut visited,
        &mut qnames,
    );
    let key = (
        target.namespace.as_ref().map(|ns| String::from(ns.as_str())),
        target.local_name.clone(),
    );
    qnames.contains(&key)
}
