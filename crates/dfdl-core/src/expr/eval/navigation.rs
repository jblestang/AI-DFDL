//! XPath path resolution, infoset navigation, OVC lookup, and value-length estimation.
//!
//! # Architecture Role
//!
//! This module sits inside `expr::eval` and provides the core runtime bridge between
//! compiled DFDL path expressions (`InfosetPath` / `PathStep`), the Semantic Intermediate
//! Representation (`SemanticSchema` / `SemanticTerm`), and the infoset tree or active
//! unparser state (`InfosetDocument`, `InfosetBuilder`, `ovc_values`).
//!
//! Specifically, it implements:
//! 1. **Path normalization & axis validation** (`normalize_infoset_path`,
//!    `normalize_plain_infoset_path`): resolves `.` (`self::`) and `..` (`parent::`) steps,
//!    enforces array-only indexing (`[i]` / predicate expressions), rejects unsupported
//!    `attribute::` (`@`) axes, and detects past-root navigation.
//! 2. **Infoset & OVC path resolution** (`resolve_path`, `path_node_exists`,
//!    `eval_ovc_for_path`, `lookup_path_map`, `count_ovc_matches`): resolves path
//!    expressions to `DfdlValue` during both parsing and unparsing, consulting precomputed
//!    or on-demand `dfdl:outputValueCalc` entries, enforcing namespace step policies
//!    (`UnqualifiedPathStepPolicy`), and raising retryable suspension errors when
//!    forward-referenced or self-referencing nodes do not yet have a value.
//! 3. **Element value-length measurement** (`calc_elem_value_length_bits`,
//!    `apply_escape_scheme_for_elem`, `resolve_semantic_term_encoding`): estimates the
//!    encoded bit/byte width of parsed or synthesized infoset elements across text,
//!    escape-scheme, nil, binary, calendar, and complex representations for
//!    `dfdl:valueLength` and unparser suspension checks.
//!
//! # Key Invariants
//!
//! - **Depth-bounded recursion**: Dynamic property and OVC evaluations check
//!   `ctx.depth < MAX_EVAL_DEPTH` before descending into sub-evaluations so cyclic
//!   schemas fail cleanly instead of overflowing the call stack.
//! - **Canonical Clark-key OVC alignment**: OVC map keys are formatted via
//!   `format_ovc_lookup_key` using `ctx.in_scope_namespaces` and
//!   `ctx.unqualified_path_step_policy` so keys produced during path evaluation match
//!   those inserted by `UnparserEngine`.
//! - **Suspension retryability**: Missing nodes, unpopulated values (`NoValue` /
//!   `Absent`), and `truncateSpecifiedLengthString="yes"` circular dependencies return
//!   retryable `DFDLError` instances (`into_suspension_retryable()`) so the unparser
//!   scheduler can suspend and replay once dependencies resolve.
//!
//! # Units & Indexing Conventions
//!
//! - **Array indexing**: XPath and DFDL path predicates are strictly **1-based**
//!   (`[1..N]`). Zero or negative evaluated predicates are normalized to non-matching
//!   string predicates (`"0"`, `"-1"`) so lookups fail cleanly without panicking.
//! - **Value lengths**: `calc_elem_value_length_bits` returns **bits** (converting
//!   bytes by `* 8` and characters via `EncodingKind::char_bits()` or encoded byte width);
//!   the test helper `calc_elem_value_length` divides by `8` to yield whole bytes.
//! - **Namespace scoping**: `in_scope_namespaces` slices are ordered outermost to
//!   innermost; lookups reverse-scan (`.rev()`) so inner `xmlns` declarations shadow outer ones.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and delimiters)
//! - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Escape schemes)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated values / `outputValueCalc`)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path expressions and axes)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (Length and occurrence functions)
//! - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular references and evaluation order)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Location paths and predicates)

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{DFDLError, DFDLErrorKind, DFDLResult};
use crate::expr::ast::ExprAst;
use crate::infoset::state::ElementState;
use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
use crate::infoset::value::DfdlValue;
use crate::types::InfosetPath;
use super::context::ExprContext;
use super::eval_expr;
use super::eval_prop_str_with_ctx;

/// Resolves the effective character encoding for `term` under `ctx` and `current_path`.
///
/// Static encodings are returned directly from `SemanticSchema::term_encoding`. When the
/// schema marks `term` with a dynamic `dfdl:encoding` or `dfdl:byteOrder` expression, or
/// when `term.framing.unsignaled_utf_bits` indicates an unsignaled UTF-16/UTF-32 encoding
/// whose endianness depends on `byteOrder`, this helper evaluates the SIR property ASTs
/// against a derived `ExprContext` anchored at `current_path`.
///
/// # Arguments
///
/// - `sch`: Compiled semantic schema holding framing metadata and dynamic property ASTs.
/// - `term`: Semantic term whose encoding is being resolved.
/// - `ctx`: Optional evaluation context for resolving dynamic `byteOrder` and `encoding`.
/// - `current_path`: Infoset path of the element instance used to anchor relative lookups.
///
/// # Returns
///
/// The resolved `EncodingKind`. Falls back to `sch.term_encoding(term.id)` whenever `ctx`
/// is absent, recursion depth reaches `MAX_EVAL_DEPTH`, or expression evaluation fails.
///
/// # Edge Cases
///
/// - When `term.framing.has_dynamic_encoding` is `false` and `unsignaled_utf_bits` is
///   `16` or `32` (meaning the schema wrote `"UTF-16"` or `"UTF-32"` without an explicit
///   `BE`/`LE` suffix), the returned `EncodingKind` selects `Utf16Le`/`Utf16Be` or
///   `Utf32Le`/`Utf32Be` from the resolved `dfdl:byteOrder` (which may itself be dynamic).
/// - If evaluating dynamic `byteOrder` fails or returns an unrecognized string, the
///   static `term.framing.byte_order` remains in effect.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:encoding`)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`dfdl:byteOrder`)
pub(crate) fn resolve_semantic_term_encoding(
    sch: &crate::schema::semantic::SemanticSchema,
    term: &crate::schema::semantic::SemanticTerm,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> crate::encoding::EncodingKind {
    // Only evaluate dynamic expressions when framing depends on runtime `encoding` or `byteOrder`.
    if term.framing.has_dynamic_encoding || term.framing.unsignaled_utf_bits != 0 {
        if let Some(c) = ctx {
            // Guard against cyclic dynamic property expressions (e.g. encoding referencing `.`).
            if c.depth < super::context::MAX_EVAL_DEPTH {
                // Start from the static byte order; override if `dfdl:byteOrder` is dynamic.
                let mut bo = term.framing.byte_order;
                if term.framing.has_dynamic_byte_order {
                    if let Some(ast) = sch.term_expr_ast(
                        term.id,
                        crate::schema::semantic::ExprOrigin::DynamicProperty("byteOrder"),
                    ) {
                        // Derive a child context at `current_path` so relative paths resolve locally.
                        // Unrecognized or failing `byteOrder` evaluations are ignored so static
                        // `term.framing.byte_order` remains as a safe fallback.
                        let mut sub_ctx = c.derive_for_path(current_path);
                        if let Ok(v) = eval_expr(ast, &mut sub_ctx) {
                            let s = alloc::format!("{}", v);
                            if let Ok(parsed_bo) = crate::expr::properties::parse_byte_order(&s) {
                                bo = parsed_bo;
                            }
                        }
                    }
                }
                if term.framing.has_dynamic_encoding {
                    if let Some(ast) = sch.term_expr_ast(
                        term.id,
                        crate::schema::semantic::ExprOrigin::DynamicProperty("encoding"),
                    ) {
                        // Evaluate dynamic `dfdl:encoding` and combine it with the resolved byte order
                        // for multi-byte UTF encodings lacking an explicit BE/LE suffix.
                        // Unrecognized encoding names fall through to the static schema encoding below.
                        let mut sub_ctx = c.derive_for_path(current_path);
                        if let Ok(v) = eval_expr(ast, &mut sub_ctx) {
                            let s = alloc::format!("{}", v);
                            if let Ok(enc) = crate::encoding::parse_name_with_byte_order(&s, bo) {
                                return enc;
                            }
                        }
                    }
                } else if term.framing.unsignaled_utf_bits != 0 {
                    // Unsignaled UTF-16 / UTF-32 inherits endianness from `dfdl:byteOrder`.
                    return match (term.framing.unsignaled_utf_bits, bo) {
                        // 16-bit UTF-16 paired with little-endian or big-endian byteOrder.
                        (16, crate::io::traits::ByteOrder::LittleEndian) => {
                            crate::encoding::EncodingKind::Utf16Le
                        }
                        (16, crate::io::traits::ByteOrder::BigEndian) => {
                            crate::encoding::EncodingKind::Utf16Be
                        }
                        // 32-bit UTF-32 paired with little-endian or big-endian byteOrder.
                        (32, crate::io::traits::ByteOrder::LittleEndian) => {
                            crate::encoding::EncodingKind::Utf32Le
                        }
                        (32, crate::io::traits::ByteOrder::BigEndian) => {
                            crate::encoding::EncodingKind::Utf32Be
                        }
                        // Any unexpected bit width falls back to the static schema encoding.
                        _ => *sch.term_encoding(term.id),
                    };
                }
            }
        }
    }
    // Default path for static encodings or when dynamic evaluation is unavailable.
    *sch.term_encoding(term.id)
}

/// Computes the encoded byte length of `text` under DFDL encoding `enc`.
///
/// Uses an `O(1)` fast path for UTF-8 and US-ASCII where Rust's UTF-8 string byte length
/// equals the wire byte count, and encodes through `encode_text_string` for all other
/// encodings (e.g. UTF-16, UTF-32, EBCDIC, ISO-8859-1).
///
/// # Arguments
///
/// - `text`: Logical Unicode string to measure.
/// - `enc`: Target DFDL `EncodingKind`.
///
/// # Returns
///
/// Number of bytes required to encode `text` in `enc`.
///
/// # Edge Cases
///
/// - Empty `text` always returns `0`.
/// - Multi-byte UTF-8 characters (`str::len()`) already match the wire byte length for
///   `EncodingKind::Utf8`, whereas `EncodingKind::Ascii` maps non-ASCII scalars according
///   to `encode_text_string` only if ever outside ASCII; `text.len()` assumes valid UTF-8/ASCII.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Character encodings)
#[inline]
pub(crate) fn encoded_text_byte_len(text: &str, enc: &crate::encoding::EncodingKind) -> usize {
    // UTF-8 and ASCII wire bytes match `str::len()` directly without allocating an encoded buffer.
    if matches!(
        enc,
        crate::encoding::EncodingKind::Utf8 | crate::encoding::EncodingKind::Ascii
    ) {
        return text.len();
    }
    // Transcode non-ASCII-superset or multi-byte UTF-8 payloads using the typed encoding.
    crate::encoding::encode_text_string(text, enc).len()
}

/// Computes the encoded bit length of `text` under DFDL encoding `enc`.
///
/// Supports sub-byte character encodings (where `EncodingKind::char_bits()` yields a
/// fixed bit width per character, such as 5-bit/6-bit/7-bit packed charsets) as well as
/// byte-oriented encodings whose bit length is `encoded_text_byte_len(text, enc) * 8`.
///
/// # Arguments
///
/// - `text`: Logical Unicode string to measure.
/// - `enc`: Target DFDL `EncodingKind`.
///
/// # Returns
///
/// Encoded bit length (saturating on `usize` overflow).
///
/// # Edge Cases
///
/// - For sub-byte encodings (`enc.char_bits() == Some(cb)`), each Unicode scalar value
///   in `text.chars()` contributes `cb` bits rather than measuring UTF-8 bytes.
/// - Multiplies with `saturating_mul` so malformed/huge strings cannot wrap `usize`.
///
/// # Normative References
///
/// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Encoding bit widths)
#[inline]
pub(crate) fn encoded_text_bit_len(text: &str, enc: &crate::encoding::EncodingKind) -> usize {
    // Sub-byte encodings measure by Unicode scalar count * fixed bits per character.
    if let Some(cb) = enc.char_bits() {
        text.chars().count().saturating_mul(cb)
    } else {
        // Byte-oriented encodings scale byte length by 8 bits/byte.
        encoded_text_byte_len(text, enc).saturating_mul(8)
    }
}

/// Applies `term`'s `dfdl:escapeScheme` to string `s` for unparsed value-length calculation.
///
/// Used when estimating the physical value length of an unparsed (or synthesized) string
/// element whose stored `DfdlValue::String` holds the logical unescaped text. This helper:
/// 1. Resolves dynamic `dfdl:escapeCharacter` and `dfdl:escapeEscapeCharacter` expressions
///    and decodes DFDL character entities.
/// 2. Collects active delimiters in scope when `term` has `lengthKind='delimited'`: the
///    term's own terminator/separator, enclosing implicit model-group delimiters, and
///    enclosing delimited/implicit/`endOfParent` parent elements, stopping at any bounded
///    explicit choice or non-delimited ancestor (which shields outer delimiters).
/// 3. Escapes `s` with `EscapeScheme::escape_text_with_encoding` under the term's resolved
///    encoding (excluding any initiator, which belongs to framing rather than value length).
///
/// # Arguments
///
/// - `s`: Logical string value before escaping.
/// - `sch`: Optional semantic schema; if `None` or lacking an escape scheme, returns `s`.
/// - `term`: Semantic element term owning the escape scheme.
/// - `current_path`: Infoset path used to evaluate dynamic escape/delimiter expressions.
/// - `ctx`: Optional evaluation context for dynamic expressions.
///
/// # Returns
///
/// The escaped representation of `s`, or `s` unchanged if escaping is inapplicable or fails.
///
/// # Edge Cases
///
/// - Only `LengthKind::Delimited` elements scan ancestor model groups and parent elements
///   for outer delimiters; explicit/implicit/prefixed elements only consider their own framing.
/// - Bounded ancestors (`LengthKind::Explicit`, `LengthKind::Prefixed`, etc.) and bounded
///   explicit `xs:choice` groups shield inner delimited elements from outer delimiters per
///   DFDL §12.2, stopping the upward walk immediately.
/// - Dynamic delimiter expressions (`terminator` / `separator`) that evaluate to `""` or
///   fail evaluation are skipped rather than failing value-length estimation.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiter scoping)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Escape schemes)
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape scheme properties)
pub(crate) fn apply_escape_scheme_for_elem(
    s: &str,
    sch: Option<&crate::schema::semantic::SemanticSchema>,
    term: &crate::schema::semantic::SemanticTerm,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> String {
    // Without a semantic schema or an attached escape scheme, no escaping applies.
    let Some(sch) = sch else {
        return s.to_string();
    };
    let Some(scheme) = sch.term_escape_scheme(term.id) else {
        return s.to_string();
    };
    // Evaluates `escapeCharacter` or `escapeEscapeCharacter`, preferring compiled SIR ASTs
    // and falling back to dynamic property expression evaluation + DFDL entity decoding.
    let eval_escape_char = |raw_opt: Option<&str>,
                            ast_opt: Option<&ExprAst>,
                            esc_key: &'static str|
     -> Option<String> {
        // Try SIR-compiled expression AST first (from either scheme or schema map).
        // `ExprOrigin::EscapeScheme` attaches the lexical namespace scope of the escape
        // scheme definition itself, which may differ from the referencing element's scope.
        let raw = raw_opt?;
        let origin = crate::schema::semantic::ExprOrigin::EscapeScheme(esc_key);
        let sir_ast = ast_opt.or_else(|| sch.term_expr_ast(term.id, origin));
        if let Some(ast) = sir_ast {
            // Respect recursion depth guard before evaluating dynamic escape character AST.
            if let Some(c) = ctx.filter(|c| c.depth < super::context::MAX_EVAL_DEPTH) {
                let mut sub_ctx = c.derive_for_path(current_path).with_current_term(term.id);
                // Bind namespaces declared at the escape scheme definition site.
                let ns = sch.term_origin_namespaces(term.id, origin);
                if !ns.is_empty() {
                    sub_ctx = sub_ctx.with_namespaces(ns);
                }
                if let Ok(v) = eval_expr(ast, &mut sub_ctx) {
                    let s_val = alloc::format!("{}", v);
                    // DFDL character entities (e.g. `%NL;`, `%SP;`, `%#x0A;`) must be decoded
                    // after dynamic expression evaluation.
                    return Some(crate::expr::properties::decode_dfdl_character_entities(&s_val));
                }
            }
            // Fall back to decoding character entities directly from the raw property literal.
            return Some(crate::expr::properties::decode_dfdl_character_entities(raw));
        }
        // Handle non-SIR dynamic `{ ... }` property strings if present.
        if crate::expr::is_expression(raw) {
            let v = eval_prop_str_with_ctx(raw, ctx, current_path)
                .unwrap_or_else(|| raw.to_string());
            Some(crate::expr::properties::decode_dfdl_character_entities(&v))
        } else {
            // Static literals in `EscapeScheme` were already entity-decoded at compile time.
            Some(raw.to_string())
        }
    };
    // Resolve escape character, escape-escape character, and static block delimiters.
    // Note: `escapeBlockStart` and `escapeBlockEnd` are static strings in `EscapeScheme`.
    let eval_ec = eval_escape_char(
        scheme.escape_character.as_deref(),
        scheme.escape_character_ast.as_deref(),
        "escapeCharacter",
    );
    let eval_eec = eval_escape_char(
        scheme.escape_escape_character.as_deref(),
        scheme.escape_escape_character_ast.as_deref(),
        "escapeEscapeCharacter",
    );
    let eval_bs = scheme.escape_block_start.as_deref();
    let eval_be = scheme.escape_block_end.as_deref();
    // Collect `(delimiter_pattern, ignore_case)` pairs active for escape-character scanning.
    // Initiators are omitted because they precede the value rather than terminating it.
    let mut delims: Vec<(String, bool)> = Vec::new();
    // Evaluates static or dynamic terminator/separator on `t`, splits whitespace-separated
    // alternatives, and appends non-empty alternatives with `t.framing.ignore_case` to `out`.
    let push_delim_alts_for_term = |t: &crate::schema::semantic::SemanticTerm,
                                    is_terminator: bool,
                                    target_path: &InfosetPath,
                                    ns: &[(String, String)],
                                    out: &mut Vec<(String, bool)>| {
        // Select either terminator or separator descriptor depending on caller flag.
        let kind = if is_terminator {
            t.framing.terminator
        } else {
            t.framing.separator
        };
        // Resolve the delimiter string from static table or runtime SIR expression.
        let evaluated = match kind {
            crate::schema::semantic::DelimiterKind::None => return,
            crate::schema::semantic::DelimiterKind::Static(sd_id) => {
                // Empty static delimiters do not trigger escaping and are skipped.
                let lit = sch.static_delim(sd_id).map(|sd| sd.raw.as_ref());
                match lit {
                    Some(v) if !v.is_empty() => v.to_string(),
                    _ => return,
                }
            }
            crate::schema::semantic::DelimiterKind::Dynamic => {
                // Map boolean flag to the SIR `ExprOrigin::DynamicProperty` key.
                let prop_name = if is_terminator {
                    "terminator"
                } else {
                    "separator"
                };
                let Some(ast) = sch.term_expr_ast(
                    t.id,
                    crate::schema::semantic::ExprOrigin::DynamicProperty(prop_name),
                ) else {
                    return;
                };
                // Enforce evaluation depth limit before evaluating dynamic delimiter expressions.
                let Some(c) = ctx.filter(|c| c.depth < super::context::MAX_EVAL_DEPTH) else {
                    return;
                };
                // Anchor dynamic delimiter evaluation at `target_path` with term `t`'s bindings.
                let mut sub_ctx = c.derive_for_path(target_path).with_current_term(t.id);
                if !ns.is_empty() {
                    sub_ctx = sub_ctx.with_namespaces(ns);
                }
                match eval_expr(ast, &mut sub_ctx) {
                    Ok(v) => {
                        let s_val = alloc::format!("{}", v);
                        // An empty evaluated delimiter means no delimiter is active.
                        if s_val.is_empty() {
                            return;
                        }
                        s_val
                    }
                    Err(_) => return,
                }
            }
        };
        // DFDL allows whitespace-separated delimiter alternatives in a single property value.
        for alt in crate::kernel::shared::delimiters::split_delimiter_alternatives(&evaluated) {
            if !alt.is_empty() {
                // Pair each concrete alternative with `t`'s case-sensitivity flag.
                out.push((alt, t.framing.ignore_case));
            }
        }
    };
    // Only delimited elements need enclosing delimiter awareness for escapeCharacter/escapeBlock.
    if term.framing.length_kind == crate::schema::types::LengthKind::Delimited {
        let term_ns = sch.term_namespaces(term.id);
        // Include the element's own terminator and separator alternatives first.
        push_delim_alts_for_term(term, true, current_path, term_ns, &mut delims);
        push_delim_alts_for_term(term, false, current_path, term_ns, &mut delims);
        // Walk upward through enclosing model groups and ancestor elements to gather
        // all visible outer terminators and separators.
        let mut child_id = term.id;
        let mut child_path = current_path.clone();
        while let Some(anc_path) = child_path.parent_path() {
            // Stop walking if the ancestor path does not map to a schema term.
            let Some(anc_term) = sch.find_term_by_path(&anc_path) else {
                break;
            };
            let mut stopped_at_bounded = false;
            // Collect enclosing sequence/choice model groups between `anc_term` and `child_id`.
            if let Some(group_id) = anc_term.complex_child_id() {
                // Track visited group IDs to prevent infinite loops on recursive group refs.
                let mut visited = Vec::new();
                let mut chain = Vec::new();
                if crate::kernel::unparser::element::collect_enclosing_group_chain(
                    sch,
                    group_id,
                    child_id,
                    &mut visited,
                    &mut chain,
                ) {
                    // `chain` is ordered innermost -> outermost; stop at bounded explicit choice.
                    for &g_id in &chain {
                        if let Some(g_term) = sch.semantic_term(g_id) {
                            // A choice with explicit length/framing shields outer delimiters.
                            if matches!(
                                g_term.kind,
                                crate::schema::semantic::SemanticTermKind::Choice(_)
                            ) && !matches!(
                                g_term.framing.content_boundary,
                                crate::schema::semantic::ContentBoundary::Implicit
                            ) {
                                stopped_at_bounded = true;
                                break;
                            }
                            let g_ns = sch.term_namespaces(g_id);
                            // Collect both separator and terminator from each enclosing group.
                            push_delim_alts_for_term(g_term, false, &anc_path, g_ns, &mut delims);
                            push_delim_alts_for_term(g_term, true, &anc_path, g_ns, &mut delims);
                        }
                    }
                }
            }
            if stopped_at_bounded {
                break;
            }
            // Only delimited/implicit/endOfParent ancestors expose outer terminators to children.
            if matches!(
                anc_term.framing.length_kind,
                crate::schema::types::LengthKind::Delimited
                    | crate::schema::types::LengthKind::Implicit
                    | crate::schema::types::LengthKind::EndOfParent
            ) {
                // Add ancestor's terminator (not separator, which belongs to the ancestor's
                // parent group) and advance one level upward.
                push_delim_alts_for_term(
                    anc_term,
                    true,
                    &anc_path,
                    sch.term_namespaces(anc_term.id),
                    &mut delims,
                );
                child_id = anc_term.id;
                child_path = anc_path;
            } else {
                // Bounded ancestor shields outer delimiters (DFDL §12.2).
                break;
            }
        }
    }
    // Borrow collected `(delimiter, ignore_case)` tuples and escape using the term's encoding.
    let delim_pairs: Vec<(&str, bool)> = delims.iter().map(|(d, ic)| (d.as_str(), *ic)).collect();
    let eff_enc = resolve_semantic_term_encoding(sch, term, ctx, current_path);
    // Apply escaping under `eff_enc`; return unescaped `s` if scheme fails (e.g. missing char).
    scheme
        .escape_text_with_encoding(
            s,
            eval_ec.as_deref(),
            eval_eec.as_deref(),
            eval_bs,
            eval_be,
            &delim_pairs,
            Some(&eff_enc),
        )
        .unwrap_or_else(|_| s.to_string())
}

/// Resolves `dfdl:length` in `term.framing.length_units` via SIR under `ctx`.
///
/// When `term.framing.has_dynamic_length` is `true`, evaluates the compiled
/// `ExprOrigin::Length` AST against a context derived at `current_path` (with the
/// term's namespace bindings) and converts non-negative integer, decimal, or trimmed
/// numeric-string results into `usize`. When `has_dynamic_length` is `false`, returns
/// `term.framing.explicit_length`.
///
/// # Arguments
///
/// - `sch`: Compiled semantic schema containing length ASTs and namespace bindings.
/// - `term`: Semantic term whose `dfdl:length` property is resolved.
/// - `ctx`: Optional evaluation context (required for dynamic length expressions).
/// - `current_path`: Infoset path used to anchor relative expressions in `dfdl:length`.
///
/// # Returns
///
/// `Some(length)` in `term.framing.length_units` (bits, bytes, or characters), or
/// `None` if `ctx` is absent, `ctx.depth >= MAX_EVAL_DEPTH`, evaluation fails, or the
/// result is negative or non-integral.
///
/// # Edge Cases
///
/// - Signed integers (`Int`, `Long`, `Short`, `Byte`) below `0` return `None`.
/// - `Decimal` values are accepted only when `parse_non_neg_integral_decimal` confirms
///   a non-negative integral value; `String` values are trimmed before parsing `usize`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:length` and `dfdl:lengthUnits`)
fn resolve_term_length_usize(
    sch: &crate::schema::semantic::SemanticSchema,
    term: &crate::schema::semantic::SemanticTerm,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<usize> {
    // Dynamic `{ ... }` length expressions must be evaluated at runtime via SIR.
    if term.framing.has_dynamic_length {
        let ast = sch.term_expr_ast(term.id, crate::schema::semantic::ExprOrigin::Length)?;
        let c = ctx?;
        // Guard against cyclic length expressions exhausting the stack.
        if c.depth >= super::context::MAX_EVAL_DEPTH {
            return None;
        }
        let mut sub_ctx = c.derive_for_path(current_path).with_current_term(term.id);
        let term_ns = sch.term_namespaces(term.id);
        if !term_ns.is_empty() {
            sub_ctx = sub_ctx.with_namespaces(term_ns);
        }
        let val = eval_expr(ast, &mut sub_ctx).ok()?;
        // Accept non-negative integral DfdlValue variants and integral decimal/string forms.
        match val {
            // Signed integers must be >= 0 to represent a physical length.
            DfdlValue::Int(v) if v >= 0 => usize::try_from(v).ok(),
            DfdlValue::Long(v) if v >= 0 => usize::try_from(v).ok(),
            // Unsigned types convert directly if within pointer-width `usize` bounds.
            DfdlValue::UnsignedInt(v) => usize::try_from(v).ok(),
            DfdlValue::UnsignedLong(v) => usize::try_from(v).ok(),
            DfdlValue::UnsignedShort(v) => Some(usize::from(v)),
            DfdlValue::UnsignedByte(v) => Some(usize::from(v)),
            DfdlValue::Short(v) if v >= 0 => usize::try_from(v).ok(),
            DfdlValue::Byte(v) if v >= 0 => usize::try_from(v).ok(),
            // Decimal and String expressions can also supply integer lengths (e.g. xs:integer).
            DfdlValue::Decimal(ref s) => crate::util::parse_non_neg_integral_decimal(s),
            DfdlValue::String(ref s) => s.trim().parse::<usize>().ok(),
            _ => None,
        }
    } else {
        // Static `dfdl:length` was pre-parsed onto the term framing record.
        term.framing.explicit_length
    }
}

/// Evaluates a dynamic string property AST via SIR when present, otherwise returning `fallback`.
///
/// Used for dynamic DFDL properties such as `nilValue`, `textBooleanTrueRep`,
/// `textStandardDecimalSeparator`, `calendarLanguage`, and `calendarTimeZone`.
/// Applies origin-specific namespace bindings from `sch.term_origin_namespaces` and
/// enforces `MAX_EVAL_DEPTH`.
///
/// # Arguments
///
/// - `sch`: Compiled semantic schema holding property ASTs and origin namespaces.
/// - `term_id`: Identifier of the term owning the property.
/// - `origin`: Property origin tag identifying the dynamic DFDL property.
/// - `fallback`: Static fallback string returned when no AST exists or evaluation fails.
/// - `ctx`: Optional evaluation context for dynamic expression evaluation.
/// - `current_path`: Infoset path used to anchor relative path steps.
///
/// # Returns
///
/// `Some(String)` containing the formatted evaluation result or `fallback`, or `None`
/// if neither produced a string.
///
/// # Edge Cases
///
/// - Binds `sch.term_origin_namespaces(term_id, origin)` (rather than the element's own
///   namespaces) because a property inherited from a `<dfdl:format>` definition resolves
///   QName prefixes in that format definition's lexical namespace scope.
/// - Falls back to `fallback` if `ctx` is `None`, at `MAX_EVAL_DEPTH`, or if evaluation errors.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (DFDL expressions in properties)
fn eval_sir_dynamic_str(
    sch: &crate::schema::semantic::SemanticSchema,
    term_id: crate::schema::types::NodeId,
    origin: crate::schema::semantic::ExprOrigin,
    fallback: Option<&str>,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<String> {
    // Prefer the precompiled SIR expression AST for this property origin when available.
    if let Some(ast) = sch.term_expr_ast(term_id, origin) {
        if let Some(c) = ctx.filter(|c| c.depth < super::context::MAX_EVAL_DEPTH) {
            let mut sub_ctx = c.derive_for_path(current_path).with_current_term(term_id);
            // Use the namespaces active at the property declaration site.
            let term_ns = sch.term_origin_namespaces(term_id, origin);
            if !term_ns.is_empty() {
                sub_ctx = sub_ctx.with_namespaces(term_ns);
            }
            if let Ok(v) = eval_expr(ast, &mut sub_ctx) {
                return Some(alloc::format!("{}", v));
            }
        }
    }
    // Fall back to the raw static property string when dynamic evaluation is unavailable.
    fallback.map(String::from)
}

/// Returns `true` when `term` carries an `xs:positiveInteger` style `minExclusive="0"` facet.
///
/// Passed to `coerce_and_validate_ivc_value_with_positive` so zero is rejected when
/// coercing nil logical values or element values constrained strictly above zero.
///
/// # Arguments
///
/// - `term`: Semantic term whose validation facets are inspected.
///
/// # Returns
///
/// `true` if `term` has validation constraints with `minExclusive == Some("0")`.
///
/// # Normative References
///
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:positiveInteger` / `minExclusive`)
#[inline]
fn is_term_positive_int(term: &crate::schema::semantic::SemanticTerm) -> bool {
    term.validation()
        .and_then(|v| v.constraints.as_deref())
        .is_some_and(|c| c.min_exclusive() == Some("0"))
}

/// Estimates the encoded value length in **bits** for `elem` under optional `schema`.
///
/// Implements the infoset-driven length calculation used by `dfdl:valueLength` and
/// unparser length estimation when direct physical stream positions are unavailable
/// (for instance on synthesized/unparsed elements or `Nil`/`Empty` representations):
/// - **`ElementState::Empty` (leaf)**: returns 0 bits unless the element has an
///   `EscapeBlock` scheme with `generateEscapeBlock="always"`, in which case it
///   returns the encoded bit length of `escapeBlockStart` + `escapeBlockEnd`.
/// - **`ElementState::Nil`**: computes the first `nilValue` candidate's bit length for
///   `LiteralValue`, the explicit `length` in `lengthUnits` for `LiteralCharacter`, or
///   recurses on a coerced synthetic value for `LogicalValue`.
/// - **`ElementState::Value(v)`**: coerces `v` to the term's simple type, then handles
///   `HexBinary` (`bytes * 8`), `String` (applying `apply_escape_scheme_for_elem` for
///   unparsed elements without `elem.location`), text representations (zoned/radix/zeroRep/
///   formatted numbers, text booleans, formatted calendar values), and binary
///   representations (explicit length, 32-bit implicit boolean, packed/BCD/IBM4690,
///   scaled two's-complement decimal, binary calendar seconds/milliseconds, and
///   unschematized byte-width defaults).
/// - **Complex / parent states (`_`)**: sums child element value lengths recursively,
///   adding prefixed length prefixes (`lengthKind="prefixed"`) and child framing
///   delimited (`initiator` / `terminator`) that belong to a parent element's value
///   region.
///
/// # Dispatch Summary
///
/// ```text
/// ElementState::Empty (leaf) ──► EscapeBlock + Always? ──► bit_len(start) + bit_len(end) : 0
/// ElementState::Nil          ──► LiteralValue            ──► bit_len(first_nil_decoded)
///                            ──► LiteralCharacter        ──► length * unit_bits
///                            ──► LogicalValue            ──► coerce(first_nil) -> recurse
/// ElementState::Value(v)     ──► coerce(v, simple_type)
///                            ──► HexBinary               ──► bytes * 8
///                            ──► String                  ──► parsed ? raw : escape_scheme -> bit_len
///                            ──► Text (Numeric/Bool/Cal) ──► format -> bit_len
///                            ──► Binary (Explicit/Bool/Packed/BCD/Decimal/Cal) -> bit width
///                            ──► Fallback                ──► default_bytes * 8
/// Complex / Container (`_`)  ──► sum(child_bits + child_prefix_bits + child_delim_bits)
/// ```
///
/// # Arguments
///
/// - `elem`: Target infoset element node whose value length is estimated.
/// - `schema`: Optional semantic schema providing types, framing, and escape schemes.
/// - `current_path`: Infoset path of `elem` (used to look up terms and evaluate dynamic properties).
/// - `ctx`: Optional evaluation context for dynamic properties (`encoding`, `length`, `nilValue`, etc.).
///
/// # Returns
///
/// Estimated value length in **bits** (0 when empty/nil without schema or unmeasurable).
///
/// # Edge Cases
///
/// - When `schema` is `None` or the element has no matching `SemanticTerm`, returns
///   `0` bits for `Empty`/`Nil`/`_`, and uses `DfdlValue` default byte widths (`* 8`)
///   for `ElementState::Value`.
/// - For `ElementState::Value` with `DfdlSimpleType::String`, parsed elements
///   (`elem.location.is_some()`) measure the stored logical text directly, while unparsed
///   synthesized elements (`elem.location.is_none()`) first apply `apply_escape_scheme_for_elem`.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:lengthKind` and framing)
/// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`escapeBlock` / `generateEscapeBlock`)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numbers)
/// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numbers)
/// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Binary booleans)
/// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable elements)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:valueLength`)
pub(crate) fn calc_elem_value_length_bits(
    elem: &InfosetElement,
    schema: Option<&crate::schema::semantic::SemanticSchema>,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> usize {
    /// Resolves the `SemanticTerm` for `elem` within `sch`.
    ///
    /// Attempts exact path lookup via `SemanticSchema::find_term_by_path(current_path)`
    /// first, then falls back to local-name lookup via `find_term_by_name` when
    /// `current_path` omits schema-level namespace prefixes or group context.
    ///
    /// # Arguments
    ///
    /// - `sch`: Compiled semantic schema to search.
    /// - `elem`: Target infoset element whose `local_name` provides the fallback key.
    /// - `current_path`: Normalized path of `elem` in the infoset.
    ///
    /// # Returns
    ///
    /// `Some(&SemanticTerm)` if found by path or local name, otherwise `None`.
    fn find_elem_term<'a>(
        sch: &'a crate::schema::semantic::SemanticSchema,
        elem: &InfosetElement,
        current_path: &InfosetPath,
    ) -> Option<&'a crate::schema::semantic::SemanticTerm> {
        // Prefer path-qualified term resolution to disambiguate same-named local elements.
        sch.find_term_by_path(current_path).or_else(|| {
            sch.find_term_by_name(&elem.name.local_name)
                .and_then(|id| sch.semantic_term(id))
        })
    }
    match &elem.state {
        // Empty leaf elements normally have zero value bits, except when an escapeBlock
        // scheme mandates emitting `escapeBlockStart` + `escapeBlockEnd` even when empty.
        // Note: empty elements that still hold child nodes fall through to the complex branch.
        ElementState::Empty if elem.children.is_empty() => {
            if let Some(sch) = schema {
                if let Some(term) = find_elem_term(sch, elem, current_path) {
                    if let Some(scheme) = sch.term_escape_scheme(term.id) {
                        // Only `escapeKind="escapeBlock"` with `generateEscapeBlock="always"`
                        // produces non-empty output bytes for an empty string value.
                        if scheme.escape_kind == crate::schema::types::EscapeKind::EscapeBlock
                            && scheme.generate_escape_block
                                == crate::schema::types::GenerateEscapeBlock::Always
                        {
                            let eff_enc = resolve_semantic_term_encoding(sch, term, ctx, current_path);
                            let bs = scheme.escape_block_start.as_deref().unwrap_or("");
                            let be = scheme.escape_block_end.as_deref().unwrap_or("");
                            return encoded_text_bit_len(bs, &eff_enc)
                                .saturating_add(encoded_text_bit_len(be, &eff_enc));
                        }
                    }
                }
            }
            0
        }
        // Nil elements derive their physical value length from `dfdl:nilKind` and `dfdl:nilValue`.
        ElementState::Nil => {
            if let Some(sch) = schema {
                if let Some(term) = find_elem_term(sch, elem, current_path) {
                    let eff_enc = resolve_semantic_term_encoding(sch, term, ctx, current_path);
                    // `nil_kind` defaults to `LiteralValue` when `term_nil_plan` is absent;
                    // unparsing always emits the first whitespace-separated token of `nilValue`.
                    let nil_kind = sch
                        .term_nil_plan(term.id)
                        .map_or_else(crate::schema::types::NilKind::default, |n| n.nil_kind);
                    let nil_value_raw = sch
                        .term_nil_plan(term.id)
                        .and_then(|n| n.nil_value.as_deref());
                    if nil_kind == crate::schema::types::NilKind::LiteralValue {
                        // LiteralValue measures the first whitespace-delimited nilValue token
                        // (the canonical unparsing choice in DFDL §13.15).
                        if let Some(nil_raw) = nil_value_raw {
                            // Evaluate dynamic `nilValue` via SIR or fallback property parser.
                            let eval_raw = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                crate::schema::semantic::ExprOrigin::DynamicProperty("nilValue"),
                                None,
                                ctx,
                                current_path,
                            )
                            .or_else(|| {
                                // Legacy raw `{ ... }` fallback when no SIR AST was lowered.
                                crate::expr::is_expression(nil_raw)
                                    .then(|| eval_prop_str_with_ctx(nil_raw, ctx, current_path))
                                    .flatten()
                            });
                            let src = eval_raw.as_deref().unwrap_or(nil_raw);
                            // Decode DFDL character entities (e.g. `%NUL;`) before measuring bits.
                            if let Some(first_nil) = src.split_whitespace().next() {
                                let decoded =
                                    crate::expr::properties::decode_dfdl_character_entities(
                                        first_nil,
                                    );
                                return encoded_text_bit_len(&decoded, &eff_enc);
                            }
                        }
                    } else if nil_kind == crate::schema::types::NilKind::LiteralCharacter {
                        // LiteralCharacter fills the element's entire explicit length in `lengthUnits`;
                        // the actual padding character does not change the occupied bit span.
                        if let Some(len) = resolve_term_length_usize(sch, term, ctx, current_path) {
                            // Convert explicit length from schema `lengthUnits` into bits.
                            return match term.framing.length_units {
                                crate::schema::types::LengthUnits::Bits => len,
                                crate::schema::types::LengthUnits::Bytes => len.saturating_mul(8),
                                crate::schema::types::LengthUnits::Characters => len.saturating_mul(
                                    crate::encoding::encoding_char_width_bits(eff_enc),
                                ),
                            };
                        }
                    } else if nil_kind == crate::schema::types::NilKind::LogicalValue {
                        // LogicalValue formats the coerced `nilValue` according to the element's
                        // type representation (e.g. binary int or formatted text number).
                        if let (Some(st), Some(nil_raw)) = (term.simple_type(), nil_value_raw) {
                            // Resolve dynamic `nilValue` expression if present before tokenizing.
                            let eval_raw = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                crate::schema::semantic::ExprOrigin::DynamicProperty("nilValue"),
                                None,
                                ctx,
                                current_path,
                            )
                            .or_else(|| {
                                crate::expr::is_expression(nil_raw)
                                    .then(|| eval_prop_str_with_ctx(nil_raw, ctx, current_path))
                                    .flatten()
                            });
                            let src = eval_raw.as_deref().unwrap_or(nil_raw);
                            if let Some(first_nil) = src.split_whitespace().next() {
                                let decoded =
                                    crate::expr::properties::decode_dfdl_character_entities(
                                        first_nil,
                                    );
                                // Coerce the decoded nil token into the element's logical simple type.
                                let coerced =
                                    crate::kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                        &DfdlValue::String(decoded),
                                        &st,
                                        is_term_positive_int(term),
                                    )
                                    .unwrap_or(DfdlValue::String(String::new()));
                                // Synthesize a simple `ElementState::Value` node and recurse once
                                // so representation-specific formatting/width logic runs uniformly.
                                let synth = InfosetElement::simple(
                                    elem.name.clone(),
                                    ElementState::Value(coerced),
                                );
                                return calc_elem_value_length_bits(
                                    &synth,
                                    schema,
                                    current_path,
                                    ctx,
                                );
                            }
                        }
                    }
                }
            }
            0
        }
        // Simple elements holding a logical value: format or measure according to schema type & rep.
        ElementState::Value(v) => {
            if let Some(sch) = schema {
                if let Some(term) = find_elem_term(sch, elem, current_path) {
                    let eff_enc = resolve_semantic_term_encoding(sch, term, ctx, current_path);
                    let elem_simple_type = term.simple_type();
                    // Coerce infoset value to the schema's declared simple type when available
                    // (e.g. a String "42" for an xs:int element must be measured as an integer,
                    // not as a 2-byte ASCII string).
                    let coerced_val;
                    let v = if let Some(ref st) = elem_simple_type {
                        coerced_val =
                            crate::kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                                v,
                                st,
                                is_term_positive_int(term),
                            )
                            .unwrap_or_else(|_| v.clone());
                        &coerced_val
                    } else {
                        v
                    };
                    if let Some(ref st) = elem_simple_type {
                        // Raw HexBinary values always occupy 8 bits per byte regardless of representation.
                        if let DfdlValue::HexBinary(b) = v {
                            return b.len().saturating_mul(8);
                        }
                        if *st == crate::infoset::DfdlSimpleType::String {
                            // Render string value; parsed nodes already contain wire-escaped text,
                            // whereas unparsed nodes require `dfdl:escapeScheme` expansion.
                            let s = alloc::format!("{}", v);
                            let text = if elem.location.is_some() {
                                // Parsed elements already store the unescaped, trimmed logical value.
                                s
                            } else {
                                // Unparsed/synthesized strings need escape-scheme expansion to match
                                // what the unparser will emit to the output bitstream.
                                apply_escape_scheme_for_elem(
                                    &s,
                                    schema,
                                    term,
                                    current_path,
                                    ctx,
                                )
                            };
                            // Convert escaped string into encoded bit count using `eff_enc`.
                            return encoded_text_bit_len(&text, &eff_enc);
                        }
                        if *st == crate::infoset::DfdlSimpleType::HexBinary {
                            // Uncoerced hex string fallback: two hex chars equal one byte.
                            let bytes = match v {
                                DfdlValue::HexBinary(b) => b.len(),
                                _ => {
                                    // Trim whitespace before dividing hex digit count by 2.
                                    let s = alloc::format!("{}", v);
                                    s.trim().len() / 2
                                }
                            };
                            return bytes.saturating_mul(8);
                        }
                    }
                    // Look up optional `TextFormat` (used by text numbers, booleans, and binary decimal fallback).
                    let tf = sch.term_text_format(term.id);
                    if term.framing.representation == crate::schema::types::Representation::Text {
                        // Text representation: format numbers, booleans, and calendars according
                        // to `TextFormat` and `CalendarPlan` properties before measuring encoding bits.
                        // Enumerating numeric variants avoids formatting strings/booleans/calendars as numbers.
                        let is_numeric = matches!(
                            v,
                            DfdlValue::Float(_)
                                | DfdlValue::Double(_)
                                | DfdlValue::Decimal(_)
                                | DfdlValue::Int(_)
                                | DfdlValue::Long(_)
                                | DfdlValue::Short(_)
                                | DfdlValue::Byte(_)
                                | DfdlValue::UnsignedInt(_)
                                | DfdlValue::UnsignedLong(_)
                                | DfdlValue::UnsignedShort(_)
                                | DfdlValue::UnsignedByte(_)
                        );
                        if is_numeric {
                            // Extract text-number formatting properties with DFDL defaults.
                            // `textNumberRep` defaults to `Standard`; `decimalSigned` defaults to `true`.
                            let text_number_rep = tf.map_or_else(
                                crate::schema::types::TextNumberRep::default,
                                |t| t.text_number_rep,
                            );
                            let decimal_signed = tf.is_none_or(|t| t.decimal_signed);
                            // Default text radix is base 10 when `textStandardBase` is omitted.
                            let text_standard_base = tf.map_or(10, |t| t.text_standard_base);
                            let compiled_num_pat =
                                tf.and_then(|t| t.compiled_number_pattern.as_deref());
                            let raw_num_pat = tf.and_then(|t| t.text_number_pattern.as_deref());
                            // Rounding mode & increment control pattern formatting precision.
                            let rounding =
                                crate::kernel::shared::rounding::NumberRounding::from_text_format(
                                    tf,
                                );
                            if text_number_rep == crate::schema::types::TextNumberRep::Zoned {
                                // Zoned decimal representation encodes sign into the trailing/leading digit.
                                let eff_st = elem_simple_type.unwrap_or_else(|| v.simple_type());
                                // Unsigned XSD types force `eff_signed = false` even if `decimalSigned="yes"`.
                                let eff_signed =
                                    crate::util::effective_binary_signed(eff_st, decimal_signed);
                                // EBCDIC vs ASCII affects which zone nibble represents positive/negative signs.
                                let is_ebcdic = eff_enc == crate::encoding::EncodingKind::Ebcdic;
                                let zoned_sign_style = tf.map_or_else(
                                    crate::schema::types::TextZonedSignStyle::default,
                                    |t| t.text_zoned_sign_style,
                                );
                                if let Ok(s) = crate::kernel::shared::numbers::encode_zoned_number_with_compiled(
                                    v,
                                    compiled_num_pat,
                                    raw_num_pat,
                                    zoned_sign_style,
                                    is_ebcdic,
                                    eff_signed,
                                    rounding,
                                ) {
                                    return encoded_text_bit_len(&s, &eff_enc);
                                }
                            } else if text_standard_base != 10 {
                                // Non-base-10 integer representations (binary/octal/hex text numbers).
                                let formatted_radix = if let Some(n) = v.as_i128().filter(|&n| n >= 0) {
                                    // Fast native formatting for non-negative values fitting in `i128`.
                                    match text_standard_base {
                                        2 => Some(alloc::format!("{:b}", n)),
                                        8 => Some(alloc::format!("{:o}", n)),
                                        16 => Some(alloc::format!("{:x}", n)),
                                        _ => None,
                                    }
                                } else if let DfdlValue::Decimal(dec_str) = v {
                                    // Arbitrary-precision non-negative `xs:integer` stored as `Decimal`
                                    // (exceeding `i128` range); strip optional `+` and fractional `.0`.
                                    let trimmed = dec_str.trim().strip_prefix('+').unwrap_or(dec_str.trim());
                                    if !trimmed.starts_with('-') {
                                        let int_part = trimmed.split('.').next().unwrap_or(trimmed);
                                        Some(crate::kernel::unparser::element::convert_big_dec_to_radix(
                                            int_part,
                                            text_standard_base,
                                        ))
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some(s) = formatted_radix {
                                    return encoded_text_bit_len(&s, &eff_enc);
                                }
                            }
                            // Standard zero representation overrides pattern formatting when value == 0.
                            // Note: Zoned representation ignores `textStandardZeroRep`.
                            let zero_rep_opt = if text_number_rep
                                != crate::schema::types::TextNumberRep::Zoned
                                && crate::kernel::shared::numbers::is_numeric_zero(v)
                            {
                                // Parse the first non-empty zero representation token and decode entities.
                                tf.and_then(|t| t.text_standard_zero_rep.as_deref()).and_then(
                                    |raw_zero| {
                                        // Use the first token in the whitespace-separated zero-rep list.
                                        raw_zero
                                            .split_whitespace()
                                            .next()
                                            .filter(|first| !first.is_empty())
                                            .map(crate::expr::properties::decode_dfdl_character_entities)
                                    },
                                )
                            } else {
                                None
                            };
                            if let Some(z) = zero_rep_opt {
                                // Zero-rep string bypasses number pattern formatting completely.
                                return encoded_text_bit_len(&z, &eff_enc);
                            }
                            // Evaluate potentially dynamic decimal, grouping, and exponent separators.
                            // Fall back to `"."` when dynamic evaluation fails or returns `None`.
                            let dec = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                crate::schema::semantic::ExprOrigin::DynamicProperty(
                                    "textStandardDecimalSeparator",
                                ),
                                Some(tf.map_or(".", |t| t.text_standard_decimal_separator.as_str())),
                                ctx,
                                current_path,
                            )
                            .unwrap_or_else(|| String::from("."));
                            // Grouping separator defaults to `","` when unspecified.
                            let grp = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                crate::schema::semantic::ExprOrigin::DynamicProperty(
                                    "textStandardGroupingSeparator",
                                ),
                                Some(tf.map_or(",", |t| t.text_standard_grouping_separator.as_str())),
                                ctx,
                                current_path,
                            )
                            .unwrap_or_else(|| String::from(","));
                            // Exponent representation is optional (defaults to `"E"` inside formatter).
                            let exp = eval_sir_dynamic_str(
                                sch,
                                term.id,
                                crate::schema::semantic::ExprOrigin::DynamicProperty(
                                    "textStandardExponentRep",
                                ),
                                tf.and_then(|t| t.text_standard_exponent_rep.as_deref()),
                                ctx,
                                current_path,
                            );
                            // DFDL allows a list of decimal separators; unparsing uses the first one.
                            let dec_first =
                                crate::kernel::shared::numbers::first_decimal_sep(&dec);
                            // Render formatted text number string and compute its encoded bit width.
                            let s = crate::kernel::shared::numbers::format_text_number_with_compiled(
                                v,
                                raw_num_pat,
                                compiled_num_pat,
                                &dec_first,
                                &grp,
                                exp.as_deref(),
                                rounding,
                            );
                            return encoded_text_bit_len(&s, &eff_enc);
                        }
                        if let DfdlValue::Boolean(b) = v {
                            // Text boolean uses the first whitespace-separated token of
                            // `textBooleanTrueRep` / `textBooleanFalseRep` with entities decoded.
                            let (origin, raw_opt) = if *b {
                                // True branch selects `textBooleanTrueRep`.
                                (
                                    crate::schema::semantic::ExprOrigin::DynamicProperty(
                                        "textBooleanTrueRep",
                                    ),
                                    tf.and_then(|t| t.text_boolean_true_rep.as_deref()),
                                )
                            } else {
                                // False branch selects `textBooleanFalseRep`.
                                (
                                    crate::schema::semantic::ExprOrigin::DynamicProperty(
                                        "textBooleanFalseRep",
                                    ),
                                    tf.and_then(|t| t.text_boolean_false_rep.as_deref()),
                                )
                            };
                            let text_rep = if let Some(eval) =
                                eval_sir_dynamic_str(sch, term.id, origin, raw_opt, ctx, current_path)
                            {
                                // Unparsing emits the first alternative from the boolean rep list.
                                let first = eval.split_whitespace().next().unwrap_or("");
                                crate::expr::properties::decode_dfdl_character_entities(first)
                            } else {
                                // Fallback to canonical XSD boolean lexical form (`"true"` / `"false"`).
                                alloc::format!("{}", v)
                            };
                            return encoded_text_bit_len(&text_rep, &eff_enc);
                        }
                        // Calendar types (Date, Time, DateTime) formatted with text representation:
                        // apply calendarPattern, calendarLanguage, and calendarTimeZone with encoding width.
                        let is_calendar = matches!(
                            v,
                            DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_)
                        );
                        if is_calendar {
                            if let Some(cal) = sch.term_calendar(term.id) {
                                if let Some(pat) = cal.pattern_raw.as_deref() {
                                    let s_val = alloc::format!("{}", v);
                                    // Evaluate optional dynamic `calendarLanguage` and `calendarTimeZone`.
                                    let eval_lang = eval_sir_dynamic_str(
                                        sch,
                                        term.id,
                                        crate::schema::semantic::ExprOrigin::DynamicProperty(
                                            "calendarLanguage",
                                        ),
                                        cal.language.as_deref(),
                                        ctx,
                                        current_path,
                                    );
                                    let eval_tz = eval_sir_dynamic_str(
                                        sch,
                                        term.id,
                                        crate::schema::semantic::ExprOrigin::DynamicProperty(
                                            "calendarTimeZone",
                                        ),
                                        cal.time_zone_raw.as_deref(),
                                        ctx,
                                        current_path,
                                    );
                                    // Format using compiled ICU/DFDL calendar pattern and week/DST rules.
                                    if let Ok(formatted) =
                                        crate::kernel::shared::calendar::format_calendar_with_compiled_opts(
                                            &s_val,
                                            pat,
                                            cal.compiled_pattern.as_ref(),
                                            eval_lang.as_deref(),
                                            eval_tz.as_deref(),
                                            cal.first_day_of_week,
                                            cal.days_in_first_week,
                                            cal.observe_dst,
                                        )
                                    {
                                        return encoded_text_bit_len(&formatted, &eff_enc);
                                    }
                                }
                            }
                        }
                        // Fallback for remaining text simple types (e.g. AnyURI or unformatted calendar).
                        let raw_str = alloc::format!("{}", v);
                        return encoded_text_bit_len(&raw_str, &eff_enc);
                    }
                    // Binary representation: check explicit length first, then implicit binary widths.
                    if term.framing.length_kind == crate::schema::types::LengthKind::Explicit {
                        if let Some(len) = resolve_term_length_usize(sch, term, ctx, current_path) {
                            // Scale explicit `dfdl:length` from `lengthUnits` into bits.
                            return match term.framing.length_units {
                                crate::schema::types::LengthUnits::Bits => len,
                                crate::schema::types::LengthUnits::Bytes => len.saturating_mul(8),
                                crate::schema::types::LengthUnits::Characters => len.saturating_mul(
                                    crate::encoding::encoding_char_width_bits(eff_enc),
                                ),
                            };
                        }
                    }
                    if matches!(v, DfdlValue::Boolean(_)) {
                        // DFDL §13.10: implicit binary xs:boolean length is 32 bits (4 bytes).
                        return 32;
                    }
                    // Inspect `BinaryFormat` to distinguish packed/BCD variants from binary two's complement.
                    let bf = sch.term_binary_format(term.id);
                    let bin_num_rep = bf.map_or_else(
                        crate::schema::types::BinaryNumberRep::default,
                        |b| b.binary_number_rep,
                    );
                    if matches!(
                        bin_num_rep,
                        crate::schema::types::BinaryNumberRep::Packed
                            | crate::schema::types::BinaryNumberRep::Bcd
                            | crate::schema::types::BinaryNumberRep::Ibm4690Packed
                    ) {
                        // Packed/BCD digit nibbles: 2 digits per byte, plus sign nibble where applicable.
                        let s = alloc::format!("{}", v);
                        let is_neg = s.trim_start().starts_with('-');
                        // At least 1 digit nibble is always present (even for `"0"`).
                        let digits = s.chars().filter(|c| c.is_ascii_digit()).count().max(1);
                        let bytes = match bin_num_rep {
                            // Standard IBM packed decimal reserves 1 trailing sign nibble.
                            crate::schema::types::BinaryNumberRep::Packed => {
                                digits.saturating_add(1).div_ceil(2)
                            }
                            // Unsigned BCD packs 2 decimal digits per byte with no sign nibble.
                            crate::schema::types::BinaryNumberRep::Bcd => digits.div_ceil(2),
                            // IBM 4690 packed adds a sign nibble only for negative values.
                            crate::schema::types::BinaryNumberRep::Ibm4690Packed => {
                                digits.saturating_add(usize::from(is_neg)).div_ceil(2)
                            }
                            // Unreachable due to outer `matches!`, kept exhaustive for `BinaryNumberRep`.
                            crate::schema::types::BinaryNumberRep::Binary => 0,
                        };
                        return bytes.saturating_mul(8);
                    }
                    if let DfdlValue::Decimal(s) = v {
                        // Implicit binary decimal: scale by virtual decimal point and find minimal
                        // two's-complement byte width.
                        let eff_st = elem_simple_type.unwrap_or(crate::infoset::DfdlSimpleType::Decimal);
                        // Effective virtual point defaults to 0 for `xs:integer` subtypes.
                        let eff_vp = crate::util::effective_virtual_point(
                            eff_st,
                            bf.map_or(0, |b| b.binary_decimal_virtual_point),
                        );
                        // Effective signedness respects unsigned XSD types over `decimalSigned`.
                        let eff_signed = crate::util::effective_binary_signed(
                            eff_st,
                            bf.map(|b| b.decimal_signed)
                                .or_else(|| tf.map(|t| t.decimal_signed))
                                .unwrap_or(true),
                        );
                        if let Ok((is_neg, scaled)) =
                            crate::util::scale_decimal_string_exact(s, eff_vp)
                        {
                            // Minimal two's-complement representation determines implicit byte width.
                            if let Ok(bytes) =
                                crate::kernel::unparser::element::decimal_digits_to_twos_complement_bytes(
                                    is_neg,
                                    &scaled,
                                    None,
                                    eff_signed,
                                    true,
                                )
                            {
                                return bytes.len().saturating_mul(8);
                            }
                        }
                    }
                    if matches!(
                        v,
                        DfdlValue::Date(_) | DfdlValue::Time(_) | DfdlValue::DateTime(_)
                    ) {
                        // Implicit binary calendar widths: 32-bit seconds vs 64-bit milliseconds.
                        let bin_cal_rep = sch.term_calendar(term.id).map_or_else(
                            crate::schema::types::BinaryCalendarRep::default,
                            |c| c.binary_rep,
                        );
                        return match bin_cal_rep {
                            crate::schema::types::BinaryCalendarRep::BinarySeconds => 32,
                            crate::schema::types::BinaryCalendarRep::BinaryMilliseconds => 64,
                            // Packed/BCD binary calendar variants fallback to 32-bit when unexplicit.
                            _ => 32,
                        };
                    }
                }
            }
            // Fallback byte sizes when no schema term is found or no explicit/packed format applies.
            // Uses ISO 8601 lexical length for unschematized calendars and native bit widths for primitives.
            let mut cal_buf = crate::infoset::IsoStackBuf::new();
            let default_bytes = match v {
                DfdlValue::String(s) | DfdlValue::Decimal(s) => s.len(),
                DfdlValue::HexBinary(b) => b.len(),
                DfdlValue::DateTime(c) => c.as_str_in(&mut cal_buf).len(),
                DfdlValue::Date(c) => c.as_str_in(&mut cal_buf).len(),
                DfdlValue::Time(c) => c.as_str_in(&mut cal_buf).len(),
                // Fixed-width binary numeric primitives (4, 8, 2, 1 bytes respectively).
                DfdlValue::Int(_) | DfdlValue::UnsignedInt(_) | DfdlValue::Float(_) => 4,
                DfdlValue::Long(_) | DfdlValue::UnsignedLong(_) | DfdlValue::Double(_) => 8,
                DfdlValue::Short(_) | DfdlValue::UnsignedShort(_) => 2,
                DfdlValue::Byte(_) | DfdlValue::UnsignedByte(_) | DfdlValue::Boolean(_) => 1,
            };
            default_bytes.saturating_mul(8)
        }
        // Complex element (or container with children): sum child value bits plus child framing
        // (prefixed length headers, initiators, and terminators) that sit inside the parent's value.
        // The parent element's own initiator/terminator are excluded because they lie outside valueLength.
        _ => {
            let mut total = 0usize;
            for child in &elem.children {
                match child {
                    InfosetNode::Element(sub) => {
                        // Extend `current_path` with each child's local name for nested term lookups.
                        let mut sub_path = current_path.clone();
                        let _ = sub_path.try_push(&sub.name.local_name);
                        let sub_bits = calc_elem_value_length_bits(sub, schema, &sub_path, ctx);
                        total = total.saturating_add(sub_bits);
                        if let Some(sch) = schema {
                            if let Some(term) = sch.find_term_by_path(&sub_path) {
                                let ext_framing = sch.term_extended_framing(term.id);
                                // Prefixed child elements contribute their prefix integer width
                                // (defaulting to 2 bytes when `prefixLengthType` is unspecified).
                                if term.framing.length_kind
                                    == crate::schema::types::LengthKind::Prefixed
                                {
                                    let prefix_bytes = ext_framing
                                        .and_then(|e| e.prefix_length_type.as_ref())
                                        .map(|d| d.prefix_bytes())
                                        .unwrap_or(2);
                                    total = total.saturating_add(prefix_bytes.saturating_mul(8));
                                }
                                // Child terminator and initiator bytes lie within the parent's content.
                                // Dynamic delimiters fall back to raw introspection string byte width
                                // when static delimiter metadata is absent.
                                if let Some(term_str) = sch.static_delim_raw(term.framing.terminator).or_else(|| {
                                    sch.term_property_introspection(term.id)
                                        .and_then(|p| p.terminator_dyn_raw.as_deref())
                                }) {
                                    total = total.saturating_add(term_str.len().saturating_mul(8));
                                }
                                if let Some(init_str) = sch.static_delim_raw(term.framing.initiator).or_else(|| {
                                    sch.term_property_introspection(term.id)
                                        .and_then(|p| p.initiator_dyn_raw.as_deref())
                                }) {
                                    total = total.saturating_add(init_str.len().saturating_mul(8));
                                }
                            }
                        }
                    }
                }
            }
            total
        }
    }
}

/// Test convenience wrapper around `calc_elem_value_length_bits` returning whole **bytes**.
///
/// Divides the estimated bit count by 8 (floor division).
///
/// # Arguments
///
/// - `elem`: Target infoset element node.
/// - `schema`: Optional semantic schema.
/// - `current_path`: Infoset path of `elem`.
/// - `ctx`: Optional evaluation context.
///
/// # Returns
///
/// Estimated value length in whole bytes (`bits / 8`).
#[cfg(test)]
pub(crate) fn calc_elem_value_length(
    elem: &InfosetElement,
    schema: Option<&crate::schema::semantic::SemanticSchema>,
    current_path: &InfosetPath,
    ctx: Option<&ExprContext>,
) -> usize {
    calc_elem_value_length_bits(elem, schema, current_path, ctx) / 8
}

/// Formats `path` into a canonical Clark-notation map key using `ctx.in_scope_namespaces`
/// and `use_default_for_unprefixed` so lookups match `UnparserEngine` OVC and start-bit keys.
///
/// Steps are rendered as `/{uri}local[idx]` (or `/local[idx]` when unprefixed and
/// `use_default_for_unprefixed` is `false` or no default namespace is bound). Prefixed
/// steps resolve against `ctx.in_scope_namespaces` (innermost binding wins), falling
/// back to the raw QName if unbound.
///
/// # Canonical Key Format
///
/// ```text
/// Clark { uri: "urn:ex", local: "a" }      ──► "/{urn:ex}a"
/// Prefixed { prefix: "p", local: "a" }     ──► "/{bound_uri}a" (or "/p:a" if unbound)
/// Unprefixed("a") + default xmlns="urn:d"  ──► "/{urn:d}a"     (when use_default_for_unprefixed)
/// Unprefixed("a") + no default / false     ──► "/a"
/// Index predicate [2]                      ──► "...[2]"
/// ```
///
/// # Arguments
/// - `path`: Normalized `InfosetPath` to serialize into a map lookup key.
/// - `ctx`: Evaluation context supplying `in_scope_namespaces`.
/// - `use_default_for_unprefixed`: Whether unprefixed steps inherit the active `xmlns` default URI.
///
/// # Returns
///
/// Canonical `/` -separated path key string (`"/"` for the empty absolute root).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path step namespace resolution)
fn format_ovc_lookup_key(
    path: &InfosetPath,
    ctx: &ExprContext,
    use_default_for_unprefixed: bool,
) -> alloc::string::String {
    use core::fmt::Write;
    let mut s = alloc::string::String::new();
    // Resolve the innermost default namespace (`prefix == ""`) if one is in scope.
    let default_ns = ctx
        .in_scope_namespaces
        .iter()
        .rev()
        .find(|(p, _)| p.is_empty())
        .map(|(_, u)| u.as_str());
    for step in path.steps() {
        s.push('/');
        // Format each step target in canonical `{uri}local` Clark notation when resolved.
        match &step.target {
            crate::types::StepTarget::Clark { uri, local, .. } => {
                let _ = write!(s, "{{{}}}{}", uri, local);
            }
            crate::types::StepTarget::QName(q) if q.namespace.is_some() => {
                s.push_str(q.clark_or_local());
            }
            crate::types::StepTarget::Prefixed { prefix, local, raw } => {
                // Reverse scan ensures shadowed prefix bindings resolve to the innermost scope.
                if let Some((_, uri)) = ctx
                    .in_scope_namespaces
                    .iter()
                    .rev()
                    .find(|(p, _)| p == prefix)
                {
                    let _ = write!(s, "{{{}}}{}", uri, local);
                } else {
                    s.push_str(raw);
                }
            }
            crate::types::StepTarget::Unprefixed(local) => {
                // Unprefixed steps either inherit the default namespace or stay unqualified
                // depending on the active `UnqualifiedPathStepPolicy`.
                if use_default_for_unprefixed {
                    if let Some(def_uri) = default_ns {
                        let _ = write!(s, "{{{}}}{}", def_uri, local);
                    } else {
                        s.push_str(local);
                    }
                } else {
                    s.push_str(local);
                }
            }
            crate::types::StepTarget::QName(q) => {
                // QName steps without an explicit namespace follow the same default-NS rule.
                if use_default_for_unprefixed {
                    if let Some(def_uri) = default_ns {
                        let _ = write!(s, "{{{}}}{}", def_uri, q.local_name);
                    } else {
                        s.push_str(&q.local_name);
                    }
                } else {
                    s.push_str(&q.local_name);
                }
            }
            _ => s.push_str(step.raw_target()),
        }
        // Preserve array index or unresolved predicate suffix for occurrence-specific keys.
        if let Some(idx) = step.index_predicate {
            let _ = write!(s, "[{}]", idx);
        } else if let Some(ref pred) = step.predicate_expr {
            let _ = write!(s, "[{}]", pred);
        }
    }
    // Root path `/` has zero steps but must still serialize as `"/"`.
    if s.is_empty() && path.is_absolute() {
        s.push('/');
    }
    s
}

/// Looks up normalized path `norm` in a canonical-path-keyed `BTreeMap`.
///
/// Shared lookup helper used for both `ovc_values` and `unparsed_start_bits`. Respects
/// `ctx.unqualified_path_step_policy`: under `PreferDefaultNamespace`, tries the
/// default-namespace Clark key first and falls back to the unqualified local key if
/// absent.
///
/// # Arguments
///
/// - `map`: Map keyed by canonical path strings (from `format_ovc_lookup_key`).
/// - `norm`: Normalized target `InfosetPath`.
/// - `ctx`: Evaluation context supplying namespace bindings and step policy.
///
/// # Returns
///
/// `Some(&V)` if a matching canonical key exists in `map`, otherwise `None`.
///
/// # Performance
///
/// Performs at most two `BTreeMap` lookups (`O(log N)` where `N` is the number of
/// recorded keys).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Unqualified path step policy)
pub(crate) fn lookup_path_map<'a, V>(
    map: &'a alloc::collections::BTreeMap<alloc::string::String, V>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> Option<&'a V> {
    // Apply default namespace to unprefixed steps unless policy is `NoNamespace`.
    let use_def = matches!(
        ctx.unqualified_path_step_policy,
        crate::types::UnqualifiedPathStepPolicy::DefaultNamespace
            | crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    );
    let primary = format_ovc_lookup_key(norm, ctx, use_def);
    if let Some(v) = map.get(&primary) {
        return Some(v);
    }
    // Under `PreferDefaultNamespace`, retry without default namespace if primary missed.
    if ctx.unqualified_path_step_policy
        == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    {
        let fallback_unqual = format_ovc_lookup_key(norm, ctx, false);
        if let Some(v) = map.get(&fallback_unqual) {
            return Some(v);
        }
    }
    None
}

/// Looks up a precomputed `dfdl:outputValueCalc` value for normalized path `norm`.
///
/// Thin typed wrapper around `lookup_path_map` for `BTreeMap<String, DfdlValue>`.
///
/// # Arguments
///
/// - `ovc_map`: Map of canonical path keys to evaluated `DfdlValue` results.
/// - `norm`: Normalized target `InfosetPath`.
/// - `ctx`: Evaluation context supplying namespace bindings and step policy.
///
/// # Returns
///
/// `Some(&DfdlValue)` if `norm` has a stored OVC entry in `ovc_map`, otherwise `None`.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
pub(crate) fn lookup_ovc_map<'a>(
    ovc_map: &'a alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> Option<&'a DfdlValue> {
    lookup_path_map(ovc_map, norm, ctx)
}

/// Resolves the namespace URI of a `PathStep` against `ns` (`(prefix, uri)` pairs).
///
/// - `StepTarget::Clark` returns its embedded URI directly.
/// - `StepTarget::Prefixed` searches `ns` from innermost to outermost for a matching prefix.
/// - `StepTarget::Unprefixed` searches `ns` from innermost to outermost for the default
///   namespace (`prefix == ""`).
/// - Axis/other targets (`SelfNode`, `ParentNode`, etc.) return `None`.
///
/// # Arguments
///
/// - `step`: Path step whose target namespace is queried.
/// - `ns`: In-scope `(prefix, uri)` bindings ordered outermost to innermost.
///
/// # Returns
///
/// `Some(&str)` namespace URI if resolved, or `None` if unbound or non-named step.
///
/// # Edge Cases
///
/// - Searches `ns` in reverse (`rev()`) so inner `xmlns` declarations shadow outer ones.
/// - Returns `None` for unbound prefixes, unprefixed steps without a default `xmlns`, and
///   axis steps (`SelfNode`, `ParentNode`).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path namespace resolution)
pub(crate) fn resolve_step_ns<'a>(
    step: &'a crate::types::PathStep,
    ns: &'a [(alloc::string::String, alloc::string::String)],
) -> Option<&'a str> {
    match &step.target {
        // Explicit Clark notation `{uri}local` carries its URI directly.
        crate::types::StepTarget::Clark { uri, .. } => Some(uri.as_str()),
        // Shared QName with namespace carries its URI; unnamespaced falls back to default `xmlns`.
        crate::types::StepTarget::QName(q) => match q.namespace.as_deref() {
            Some(uri) => Some(uri),
            None => ns.iter().rev().find(|(p, _)| p.is_empty()).map(|(_, u)| u.as_str()),
        },
        // Prefixed QName resolves against the innermost matching prefix binding.
        crate::types::StepTarget::Prefixed { prefix, .. } => {
            ns.iter().rev().find(|(p, _)| p == prefix).map(|(_, u)| u.as_str())
        }
        // Unprefixed step resolves against the innermost default `xmlns` (`prefix == ""`).
        crate::types::StepTarget::Unprefixed(_) => {
            ns.iter().rev().find(|(p, _)| p.is_empty()).map(|(_, u)| u.as_str())
        }
        // Self/parent axis tokens do not carry a QName namespace directly.
        _ => None,
    }
}

/// Compares two normalized `PathStep`s (`a` from expression path, `b` from current path)
/// to determine whether they refer to the same element step and occurrence.
///
/// Checks non-empty matching local names, compatible resolved namespace URIs (when both
/// resolve), and predicate/index compatibility:
/// - On the final normalized step (`is_last_norm == true`), unresolved predicate
///   expressions return `false`, and an explicit index `ni` must equal `b`'s explicit
///   index or `occurs_index.max(1)`.
/// - On ancestor steps (`is_last_norm == false`), omitted indices default to occurrence `1`
///   (`bi <= 1` allows `0` or `1` when `a` has no explicit index).
///
/// # Arguments
///
/// - `a`: Path step from the expression's normalized path.
/// - `b`: Corresponding path step from the current/anchor path.
/// - `ns`: Active `(prefix, uri)` namespace bindings.
/// - `is_last_norm`: Whether `a` is the terminal step of the normalized path.
/// - `occurs_index`: 1-based occurrence index of the current element in an array.
///
/// # Returns
///
/// `true` if `a` and `b` denote the same element step and occurrence.
///
/// # Edge Cases
///
/// - If either step's namespace cannot be resolved (for example an unbound prefix or
///   an unprefixed step without a default `xmlns`), namespace mismatch is not triggered
///   and comparison falls back to local-name and index matching.
/// - An ancestor step with `a.index_predicate == None` matches `b.index_predicate == Some(0)`
///   or `Some(1)` (`bi <= 1`), accommodating 0-indexed root/initial anchors alongside
///   1-based explicit predicates.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Self/ancestor path equivalence)
fn steps_match_node(
    a: &crate::types::PathStep,
    b: &crate::types::PathStep,
    ns: &[(alloc::string::String, alloc::string::String)],
    is_last_norm: bool,
    occurs_index: usize,
) -> bool {
    let a_local = a.local_name();
    let b_local = b.local_name();
    // Require matching non-empty local names first.
    if a_local.is_empty() || a_local != b_local {
        return false;
    }
    // If both steps resolve to a namespace URI, those URIs must match.
    if let (Some(ans), Some(bns)) = (resolve_step_ns(a, ns), resolve_step_ns(b, ns)) {
        if ans != bns {
            return false;
        }
    }
    if is_last_norm {
        // An unresolved predicate expression cannot statically match the current node.
        if a.predicate_expr.is_some() {
            return false;
        }
        if let Some(ni) = a.index_predicate {
            // Unindexed current step uses the 1-based `occurs_index` (clamped >= 1).
            let ci = b.index_predicate.unwrap_or_else(|| occurs_index.max(1));
            if ni != ci {
                return false;
            }
        }
        true
    } else {
        // Ancestor step index comparison: omitted index on `a` matches unindexed or `[1]`.
        match (a.index_predicate, b.index_predicate) {
            (Some(ai), Some(bi)) => ai == bi,
            (Some(ai), None) => ai == 1,
            (None, Some(bi)) => bi <= 1,
            (None, None) => true,
        }
    }
}

/// Checks whether normalized expression path `norm` refers to the exact same element
/// instance as `curr` under explicit `in_scope_namespaces` and `occurs_index`.
///
/// Used both during evaluation and pre-evaluation circularity checks where a full
/// `ExprContext` is not yet constructed.
///
/// # Arguments
///
/// - `norm`: Normalized expression path.
/// - `curr`: Current element's `InfosetPath`.
/// - `in_scope_namespaces`: Active `(prefix, uri)` bindings.
/// - `occurs_index`: 1-based current array occurrence index.
///
/// # Returns
///
/// `true` if `norm` and `curr` are non-empty, equal in length, and match at every step.
///
/// # Edge Cases
///
/// - Empty paths (e.g. document root `/`) always return `false` because the root node
///   is not an element instance.
/// - Paths of differing step lengths always return `false`; ancestor relationships are
///   tested separately by `is_ancestor_path`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Self-reference detection)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular reference rules)
pub(crate) fn paths_refer_to_same_node_with_ns(
    norm: &InfosetPath,
    curr: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    occurs_index: usize,
) -> bool {
    let n_steps = norm.steps();
    let c_steps = curr.steps();
    // Root-only or unequal-depth paths cannot refer to the same element instance.
    if n_steps.is_empty() || n_steps.len() != c_steps.len() {
        return false;
    }
    // Only the terminal step uses `is_last_norm = true` (comparing against `occurs_index`).
    let last_idx = n_steps.len().saturating_sub(1);
    n_steps
        .iter()
        .zip(c_steps.iter())
        .enumerate()
        .all(|(i, (a, b))| steps_match_node(a, b, in_scope_namespaces, i == last_idx, occurs_index))
}

/// Returns `true` when normalized expression path `norm` refers to the exact same element
/// instance as `curr` under `ctx`'s active namespace bindings and `occurs_index`.
///
/// Delegates to `paths_refer_to_same_node_with_ns`.
///
/// # Arguments
///
/// - `norm`: Normalized target `InfosetPath`.
/// - `curr`: Current element's `InfosetPath`.
/// - `ctx`: Active `ExprContext` supplying namespaces and `occurs_index`.
///
/// # Returns
///
/// `true` if `norm` addresses the same infoset node instance as `curr`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Self-reference equivalence)
pub(crate) fn paths_refer_to_same_node(
    norm: &InfosetPath,
    curr: &InfosetPath,
    ctx: &ExprContext,
) -> bool {
    paths_refer_to_same_node_with_ns(norm, curr, ctx.in_scope_namespaces, ctx.occurs_index)
}

/// Returns `true` when `norm` names a strict ancestor of `curr`.
///
/// Verifies that `norm` is non-empty, strictly shorter than `curr`, and every step of
/// `norm` matches the corresponding prefix step of `curr` under `ctx.in_scope_namespaces`
/// (treating ancestor steps with `is_last_norm = false`).
///
/// # Arguments
///
/// - `norm`: Candidate ancestor `InfosetPath`.
/// - `curr`: Descendant `InfosetPath`.
/// - `ctx`: Active `ExprContext` supplying namespace bindings and `occurs_index`.
///
/// # Returns
///
/// `true` if `norm` is a strict prefix/ancestor of `curr` (indicating a circular
/// dependency when a descendant reads an incomplete ancestor's value).
///
/// # Edge Cases
///
/// - Returns `false` when `norm` is empty or has `norm.steps().len() >= curr.steps().len()`
///   (same-depth self-references are checked via `paths_refer_to_same_node` instead).
/// - Ancestor steps are matched with `is_last_norm = false` so unindexed ancestor steps
///   match `[1]` or unindexed occurrences.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular reference detection)
pub(crate) fn is_ancestor_path(norm: &InfosetPath, curr: &InfosetPath, ctx: &ExprContext) -> bool {
    let n_steps = norm.steps();
    let c_steps = curr.steps();
    // Strict ancestor must be non-empty and strictly shallower than `curr`.
    if n_steps.is_empty() || n_steps.len() >= c_steps.len() {
        return false;
    }
    // Every step in `norm` acts as an ancestor step (`is_last_norm = false`).
    n_steps
        .iter()
        .zip(c_steps.iter())
        .all(|(a, b)| steps_match_node(a, b, ctx.in_scope_namespaces, false, ctx.occurs_index))
}

/// Serializes `path` using only step local names and predicates, stripping namespace prefixes/URIs.
///
/// Useful for namespace-insensitive diagnostics or fallback key matching. Each step
/// becomes `/{local_name}` plus any `[index]` or `[predicate]` suffix; an empty path
/// formats as `"/"`.
///
/// # Arguments
///
/// - `path`: `InfosetPath` to strip namespaces from.
///
/// # Returns
///
/// `/`-delimited path string containing only local names and optional predicates.
///
/// # Edge Cases
///
/// - Returns `"/"` when `path` has zero steps.
/// - Retains `[index]` and `[predicate_expr]` suffixes so occurrence distinctions remain
///   visible after stripping namespace prefixes and Clark `{uri}` qualifiers.
pub(crate) fn strip_path_namespaces(path: &InfosetPath) -> alloc::string::String {
    let mut s = alloc::string::String::new();
    for step in path.steps() {
        s.push('/');
        // Emit only the unqualified local name per step.
        s.push_str(step.local_name());
        // Preserve index or unresolved predicate suffix for disambiguation.
        if let Some(idx) = step.index_predicate {
            let _ = core::fmt::write(&mut s, format_args!("[{}]", idx));
        } else if let Some(ref pred) = step.predicate_expr {
            let _ = core::fmt::write(&mut s, format_args!("[{}]", pred));
        }
    }
    // Empty path corresponds to document root `"/"`.
    if s.is_empty() {
        s.push('/');
    }
    s
}

/// Evaluates the `dfdl:outputValueCalc` expression of the schema element addressed by `norm`.
///
/// Only runs during unparsing (`!ctx.is_parsing`) and within `MAX_EVAL_DEPTH`:
/// 1. Checks `ctx.ovc_values` first via `lookup_ovc_map` for a precomputed OVC result.
/// 2. Resolves the target `SemanticTerm` in `ctx.schema` (by full path or single-step
///    local name) and retrieves its compiled `ExprOrigin::OutputValueCalc` AST or
///    `ovc_fallback_raw` property expression.
/// 3. When `ctx.unparsed_start_bits.is_some()` (measurement/re-evaluation pass), skips
///    on-demand OVC evaluation if the target or any ancestor defines `newVariableInstance`
///    or if the OVC AST references variables or properties (avoiding stale variable state).
/// 4. Derives a sub-context anchored at `norm` with accurate `occurs_index`,
///    `in_array_context`, and term namespaces, evaluates the AST, and coerces the result
///    to the element's simple type.
///
/// # Arguments
///
/// - `ctx`: Active `ExprContext` (must have `is_parsing == false` and `schema.is_some()`).
/// - `norm`: Normalized `InfosetPath` of the element whose OVC value is requested.
///
/// # Returns
///
/// `Some(DfdlValue)` on success, or `None` when parsing, at max recursion depth, lacking
/// an OVC expression, blocked by variable/NVI guard, or if evaluation fails.
///
/// # Edge Cases
///
/// - `newVariableInstance` guard: when `ctx.unparsed_start_bits.is_some()`, speculative OVC
///   evaluation is suppressed if the target element or any ancestor defines
///   `newVariableInstance` or if the OVC AST reads variables or DFDL properties, preventing
///   mis-evaluation before variable scopes settle.
/// - Coercion failure falls back to returning `raw_val` rather than dropping the OVC result.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
pub(crate) fn eval_ovc_for_path(ctx: &ExprContext, norm: &InfosetPath) -> Option<DfdlValue> {
    // OVC applies solely to unparsing; guard against recursive OVC chains.
    if ctx.is_parsing || ctx.depth >= super::context::MAX_EVAL_DEPTH {
        return None;
    }
    // Prefer already-materialized OVC results recorded by the unparser.
    // Precomputed OVC values already reflect the final variable and stream state.
    if let Some(ovc_map) = ctx.ovc_values {
        if !ovc_map.is_empty() {
            if let Some(val) = lookup_ovc_map(ovc_map, norm, ctx) {
                return Some(val.clone());
            }
        }
    }
    let schema = ctx.schema?;
    // Resolve the target element term by full path, or by local name for single-step paths.
    let term = schema.find_term_by_path(norm).or_else(|| {
        if norm.steps().len() <= 1 {
            let clean_seg = norm.last_step()?.local_name();
            schema.semantic_term(schema.find_term_by_name(clean_seg)?)
        } else {
            None
        }
    })?;
    // Fetch precompiled SIR OVC AST, falling back to parsing `ovc_fallback_raw` when needed.
    let ast_cow = if let Some(sir_ast) = schema.term_expr_ast(
        term.id,
        crate::schema::semantic::ExprOrigin::OutputValueCalc,
    ) {
        Some(alloc::borrow::Cow::Borrowed(sir_ast))
    } else if let Some(raw_ovc) = schema
        .term_extended_framing(term.id)
        .and_then(|e| e.ovc_fallback_raw.as_deref())
    {
        match crate::expr::PropertySyntax::parse(raw_ovc) {
            // `{ expr }`: parse dynamic DFDL expression body into an AST.
            crate::expr::PropertySyntax::Expression(body) => {
                Some(alloc::borrow::Cow::Owned(crate::expr::parse_expr(body).ok()?))
            }
            // Unclosed `{` cannot be evaluated safely.
            crate::expr::PropertySyntax::UnterminatedExpression(_) => None,
            // Static string property: wrap as an `ExprAst::Literal` string value.
            crate::expr::PropertySyntax::Literal(_) => Some(alloc::borrow::Cow::Owned(
                crate::expr::ast::ExprAst::Literal(
                    crate::infoset::value::DfdlValue::String(String::from(raw_ovc)),
                ),
            )),
        }
    } else {
        None
    };
    let ast = ast_cow?;
    // When measuring with `unparsed_start_bits`, avoid speculative OVC evaluation if
    // `newVariableInstance` scopes or variable/property references could observe stale bindings.
    if ctx.unparsed_start_bits.is_some() {
        let mut anc_has_nvi = term.stmt_flags.has_new_variable_instances();
        if !anc_has_nvi {
            // Walk ancestor elements up to root to check for enclosing `newVariableInstance` scopes.
            let mut cur = norm.clone();
            while let Some(p) = cur.parent_path() {
                if let Some(t) = schema.find_term_by_path(&p) {
                    if t.stmt_flags.has_new_variable_instances() {
                        anc_has_nvi = true;
                        break;
                    }
                }
                cur = p;
            }
        }
        // Bail out if an NVI scope or variable/property reference is present.
        if anc_has_nvi || ast.has_variable_or_property_ref() {
            return None;
        }
    }
    // Determine array context and 1-based occurrence index for the target OVC element.
    let (sub_occurs_index, sub_in_array) =
        if let Some(idx) = norm.last_step().and_then(|s| s.index_predicate) {
            // Explicit `[idx]` predicate fixes both occurrence index and array mode.
            (idx, true)
        } else if paths_refer_to_same_node(norm, ctx.current_path, ctx) {
            // Same-node evaluation inherits the caller's active occurrence index.
            (ctx.occurs_index, ctx.in_array_context)
        } else {
            // Otherwise default to occurrence 1 and derive array status from schema `maxOccurs`.
            let max_occ = term.max_occurs();
            let is_arr = term.is_element() && (max_occ.is_none() || max_occ > Some(1));
            (1, is_arr)
        };
    // Bind target term's namespaces so relative steps inside OVC resolve in its schema scope.
    let term_ns = schema.term_namespaces(term.id);
    let namespaces = if !term_ns.is_empty() {
        term_ns
    } else {
        ctx.in_scope_namespaces
    };
    let mut sub_ctx = ctx
        .derive_for_path(norm)
        .with_occurs_index(sub_occurs_index)
        .with_in_array(sub_in_array)
        .with_namespaces(namespaces)
        .with_current_term(term.id);
    let raw_val = eval_expr(&ast, &mut sub_ctx).ok()?;
    // Coerce OVC result to the element's simple type when declared in the schema.
    if let Some(st) = term.simple_type() {
        if let Ok(coerced) =
            crate::kernel::shared::coercion::coerce_and_validate_ivc_value_with_positive(
                &raw_val,
                &st,
                is_term_positive_int(term),
            )
        {
            return Some(coerced);
        }
    }
    Some(raw_val)
}

/// Returns `true` when an explicit `self::name` or `parent::name` step's namespace
/// conflicts with the current/parent node step `curr_step`.
///
/// Compares the expected namespace from `expected_step` (Clark URI, resolved prefix, or
/// unprefixed step governed by `unqualified_path_step_policy`) against `resolve_step_ns(curr_step)`.
///
/// # Policy Matrix (`UnqualifiedPathStepPolicy`)
///
/// ```text
/// Unprefixed step vs qualified `curr_step` (`cu`):
/// - `NoNamespace`            ──► always mismatch (`true`)
/// - `DefaultNamespace`       ──► mismatch iff `def_ns != Some(cu)`
/// - `PreferDefaultNamespace` ──► mismatch iff `def_ns` is `Some(du)` with `du != cu`
/// Unprefixed step vs unqualified `curr_step` (`None`):
/// - `DefaultNamespace`       ──► mismatch iff a non-empty default `xmlns` is bound
/// - others                   ──► compatible (`false`)
/// ```
///
/// # Arguments
///
/// - `expected_step`: Axis step specifying the expected `QName` (e.g. `self::ex:foo` or `parent::bar`).
/// - `curr_step`: Normalized step of the actual current or parent element.
/// - `in_scope_namespaces`: Active `(prefix, uri)` bindings.
/// - `unqualified_path_step_policy`: Policy governing unprefixed steps vs default `xmlns`.
///
/// # Returns
///
/// `true` if there is a definite namespace mismatch; `false` if namespaces match or are
/// compatible under the active policy.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Axis steps and namespace matching)
fn axis_step_ns_mismatch_with_ns(
    expected_step: &crate::types::PathStep,
    curr_step: &crate::types::PathStep,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
) -> bool {
    match (
        &expected_step.target,
        resolve_step_ns(curr_step, in_scope_namespaces),
    ) {
        // Explicit Clark URI must match the current step's resolved URI.
        (crate::types::StepTarget::Clark { uri, .. }, Some(cu)) => uri.as_str() != cu,
        (crate::types::StepTarget::Clark { .. }, None) => true,
        (crate::types::StepTarget::QName(q), Some(cu)) if q.namespace.is_some() => {
            q.namespace.as_deref() != Some(cu)
        }
        (crate::types::StepTarget::QName(q), None) if q.namespace.is_some() => true,
        // Prefixed expected step mismatches only if the prefix is bound to a different URI.
        (crate::types::StepTarget::Prefixed { prefix, .. }, curr_ns) => {
            let exp_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.as_str());
            exp_ns.is_some() && exp_ns != curr_ns
        }
        // Unprefixed expected step vs qualified `curr_step` obeys `unqualified_path_step_policy`.
        (crate::types::StepTarget::Unprefixed(_), Some(cu))
        | (crate::types::StepTarget::QName(_), Some(cu)) => {
            let def_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p.is_empty())
                .map(|(_, u)| u.as_str());
            match unqualified_path_step_policy {
                crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace => {
                    def_ns.is_some_and(|du| du != cu)
                }
                crate::types::UnqualifiedPathStepPolicy::DefaultNamespace => def_ns != Some(cu),
                crate::types::UnqualifiedPathStepPolicy::NoNamespace => true,
            }
        }
        // Unqualified `curr_step` mismatches under `DefaultNamespace` when a non-empty default NS exists.
        (crate::types::StepTarget::Unprefixed(_), None)
        | (crate::types::StepTarget::QName(_), None) => {
            unqualified_path_step_policy
                == crate::types::UnqualifiedPathStepPolicy::DefaultNamespace
                && in_scope_namespaces
                    .iter()
                    .rev()
                    .any(|(p, u)| p.is_empty() && !u.is_empty())
        }
        _ => false,
    }
}

/// Validates and applies a `self::` (`.`) or `parent::` (`..`) axis step against `norm`.
///
/// Rejects index or predicate expressions on axis steps (`SchemaDefinition`), detects
/// `..` navigation past the document root (`DFDLErrorCode::PastRootNavigation`), pops
/// `norm` on `parent::`, and verifies that named `self::name` / `parent::name` steps
/// match the resulting node's local name and namespace.
///
/// # Arguments
///
/// - `path`: Full original `InfosetPath` (used in diagnostic messages).
/// - `step`: Axis step (`step.is_self()` or `step.is_parent()`).
/// - `norm`: Mutable normalized path accumulator updated in place.
/// - `in_scope_namespaces`: Active `(prefix, uri)` bindings.
/// - `unqualified_path_step_policy`: Policy governing unprefixed axis name matching.
///
/// # Returns
///
/// `Ok(())` when the axis step is valid and applied.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` if `step` has a predicate/index, navigates
/// past root (`PastRootNavigation`), or has a name/namespace mismatch against the
/// current or parent element.
///
/// # Edge Cases
///
/// - `self::name` at the empty document root anchor (`clean_curr_head.is_empty()`) does
///   not fail name or namespace comparison because no element step exists yet on `norm`.
/// - `parent::name` (`..`) pops the trailing step first and then validates `name` against
///   the new tail of `norm`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Supported XPath axes)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (`self` and `parent` axes)
fn normalize_axis_step(
    path: &InfosetPath,
    step: &crate::types::PathStep,
    norm: &mut InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
) -> DFDLResult<()> {
    // Predicates/indices are forbidden on `.` / `..` / `self::` / `parent::` steps.
    if step.index_predicate.is_some() || step.predicate_expr.is_some() {
        let msg = alloc::format!(
            "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}'",
            step.to_segment_string()
        );
        return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
    }
    if step.is_parent() {
        // Guard: popping when depth <= 1 would step above the root element.
        if norm.steps().len() <= 1 {
            let msg = alloc::format!(
                "Schema Definition Error: Relative path step '..' navigates past root element in path '{}'",
                path
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg)
                .with_code(crate::error::DFDLErrorCode::PastRootNavigation));
        }
        norm.pop();
    }
    // Named axis tests (`self::foo` or `parent::bar`) must match the target step's QName.
    let clean_expected = step.local_name();
    if clean_expected != "." && clean_expected != ".." && !clean_expected.is_empty() {
        let curr_step = norm.last_step();
        let clean_curr_head = curr_step.map(|s| s.local_name()).unwrap_or("");
        // For `self::` at an empty root anchor (`clean_curr_head` empty), skip namespace check.
        let ns_mismatch = curr_step.is_some_and(|cs| {
            (!step.is_self() || !clean_curr_head.is_empty())
                && axis_step_ns_mismatch_with_ns(
                    step,
                    cs,
                    in_scope_namespaces,
                    unqualified_path_step_policy,
                )
        });
        // `self::` allows empty root anchor, whereas `parent::` always has a concrete element.
        // Note: `parent::` already popped one step above, so `clean_curr_head` is the parent name.
        let name_mismatch = if step.is_self() {
            !clean_curr_head.is_empty() && clean_curr_head != clean_expected
        } else {
            clean_curr_head != clean_expected
        };
        if name_mismatch || ns_mismatch {
            let axis_kind = if step.is_self() { "self" } else { "parent" };
            let noun = if step.is_self() { "current" } else { "parent" };
            let msg = alloc::format!(
                "Schema Definition Error: {}::{} does not match {} element '{}'",
                axis_kind,
                step.raw_target(),
                noun,
                clean_curr_head
            );
            return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
        }
    }
    Ok(())
}

/// Normalizes a predicate-free `InfosetPath` against `current_path` with the same axis
/// validation and past-root checks as `normalize_infoset_path`.
///
/// Used as a lightweight path normalizer when no full `ExprContext` is needed (for
/// example when checking static or structural paths without dynamic predicates).
///
/// # Arguments
///
/// - `path`: Input relative or absolute `InfosetPath`.
/// - `current_path`: Anchor `InfosetPath` for relative navigation.
/// - `in_scope_namespaces`: Active `(prefix, uri)` bindings.
/// - `unqualified_path_step_policy`: Policy governing unprefixed axis checks.
///
/// # Returns
///
/// Normalized `InfosetPath` starting from root.
///
/// # Errors
///
/// Returns `DFDLErrorKind::SchemaDefinition` on invalid axis steps, past-root `..`, or
/// any step containing an index/expression predicate (which requires `normalize_infoset_path`).
///
/// # Edge Cases
///
/// - Rejects both static index predicates (`[1]`) and dynamic expression predicates
///   (`[i]`) with `SchemaDefinition` because plain normalization runs without an `ExprContext`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path normalization)
pub(crate) fn normalize_plain_infoset_path(
    path: &InfosetPath,
    current_path: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: crate::types::UnqualifiedPathStepPolicy,
) -> DFDLResult<InfosetPath> {
    // Absolute paths start at `/`; relative paths start from `current_path`.
    let mut norm = if path.is_absolute() {
        InfosetPath::root()
    } else {
        current_path.clone()
    };
    for step in path.steps() {
        if step.is_self() || step.is_parent() {
            normalize_axis_step(
                path,
                step,
                &mut norm,
                in_scope_namespaces,
                unqualified_path_step_policy,
            )?;
        } else {
            // Plain normalization cannot evaluate predicates; reject predicated steps early.
            if step.index_predicate.is_some() || step.predicate_expr.is_some() {
                return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Predicated path step requires full expression evaluation",
                ));
            }
            norm.try_push_step(step.clone())?;
        }
    }
    Ok(norm)
}

/// Normalizes an `InfosetPath` against `ctx.current_path`, validating axes, array
/// indexing, and dynamic index predicates.
///
/// For each `PathStep` in `path`:
/// 1. `self::` / `parent::` steps delegate to `normalize_axis_step`.
/// 2. Predicated steps reject unsupported `attribute::` (`@`) axes, reject indexing on
///    `.` / `..`, and consult `ctx.schema` to confirm the target element can be an array
///    (either `maxOccurs` unbounded / greater than 1, or a non-scalar particle with
///    `occursCountKind` in `parsed` / `expression` / `stopValue`).
/// 3. Pre-indexed steps (`index_predicate = Some(idx)`) normalize cleanly without
///    re-parsing.
/// 4. Expression predicates (`[expr]`) are evaluated under `ctx.derive_for_path(ctx.current_path)`
///    (guarded by `MAX_EVAL_DEPTH`): positive integers become 1-based `index_predicate`s,
///    zero/negative integers are preserved as normalized `predicate_expr` strings so
///    downstream lookup treats them as non-matching occurrences, and non-integral or
///    fractional/overflowing results raise `SchemaDefinition` errors.
///
/// # Pipeline Overview
///
/// ```text
/// step is self:: / parent:: ──► normalize_axis_step (validates name/NS, pops on `..`)
/// step has `[...]`          ──► check no `@`/`attribute::`, check not `.`/`..`, check schema array
///   ├── index_predicate     ──► keep 1-based `usize` index
///   └── predicate_expr      ──► eval_expr under `ctx.current_path`
///                                 ├── int > 0   ──► index_predicate = Some(idx)
///                                 ├── int <= 0  ──► predicate_expr = Some("0" | "-k")
///                                 └── non-int   ──► SchemaDefinition error
/// plain step                ──► push unchanged
/// ```
///
/// # Edge Cases
///
/// - Predicates evaluating to `0` or negative integers do not error during normalization;
///   they are stored as `predicate_expr = Some(int_norm)` so downstream infoset lookup
///   yields an out-of-bounds miss (`MissingNode` / `exists == false`) per XPath 2.0.
/// - `xs:decimal` predicate results are accepted only if every fractional digit is `'0'`
///   and the normalized integer fits in `i64` / `usize`.
///
/// # Arguments
///
/// - `path`: Raw parsed `InfosetPath` (relative or absolute).
/// - `ctx`: Active `ExprContext` supplying `current_path`, `schema`, namespaces, and `depth`.
/// - `_doc`: Unused optional `InfosetDocument` retained for call-site symmetry.
///
/// # Returns
///
/// Normalized `InfosetPath` with axis steps resolved and dynamic predicates evaluated.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: Unsupported `attribute::` axis, indexing non-array
///   elements, past-root navigation, or non-integer/out-of-range predicate results.
/// - `DFDLErrorKind::ExpressionError`: `MAX_EVAL_DEPTH` exceeded or predicate evaluation failure.
///
/// # Normative References
///
/// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCountKind` and arrays)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path steps and predicates)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Positional predicates)
pub(crate) fn normalize_infoset_path(
    path: &InfosetPath,
    ctx: &ExprContext,
    _doc: Option<&InfosetDocument>,
) -> DFDLResult<InfosetPath> {
    // Absolute paths begin from root `/`; relative paths begin from `ctx.current_path`.
    let mut norm = if path.is_absolute() {
        InfosetPath::root()
    } else {
        ctx.current_path.clone()
    };

    for step in path.steps() {
        if step.is_self() || step.is_parent() {
            // Resolve `.` / `..` / `self::` / `parent::` steps and validate names/bounds.
            normalize_axis_step(
                path,
                step,
                &mut norm,
                ctx.in_scope_namespaces,
                ctx.unqualified_path_step_policy,
            )?;
            continue;
        } else {
            let clean_head = step.local_name();
            let pred_opt = step.predicate_expr.as_deref();
            if step.index_predicate.is_some() || pred_opt.is_some() {
                // Validate predicate eligibility before evaluating: no `@`/`attribute::` axis,
                // no indexing on `.` / `..`, and target must permit array occurrences.
                let pred_display = if let Some(pred_str) = pred_opt {
                    // Prefer AST inspection when precompiled; fall back to substring scan.
                    // AST inspection avoids false positives when `@` or `attribute::` appears
                    // inside a string literal rather than as a path step axis.
                    let has_attr_axis = if let Some(pred_ast) = step.predicate_ast.as_deref() {
                        ast_has_attribute_axis(pred_ast)
                    } else {
                        pred_str.contains('@') || pred_str.contains("attribute::")
                    };
                    if has_attr_axis {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: The 'attribute' axis is an unsupported axis",
                        ));
                    }
                    alloc::string::ToString::to_string(pred_str)
                } else {
                    alloc::format!("{}", step.index_predicate.unwrap_or(0))
                };
                // Axis steps `.` and `..` can never be indexed even when schema is absent.
                if clean_head == "." || clean_head == ".." {
                    let msg = alloc::format!(
                        "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}'",
                        step.to_segment_string()
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                // Consult the schema to reject array indexing on strictly scalar (`1..1`) elements.
                if let Some(schema) = ctx.schema {
                    let mut candidate_path = norm.clone();
                    let _ = candidate_path.try_push(clean_head);
                    // Try full candidate path first, falling back to global/local element name.
                    let term_opt = schema.find_term_by_path(&candidate_path).or_else(|| {
                        schema
                            .find_term_by_name(clean_head)
                            .and_then(|id| schema.semantic_term(id))
                    });
                    if let Some(term) = term_opt {
                        if let Some(occ) = term.occurrence() {
                            let is_scalar = occ.min_occurs == 1 && occ.max_occurs == Some(1);
                            // DFDL §16.1.4: When dfdl:occursCountKind is 'parsed'/'expression'/'stopValue'
                            // on non-scalar particles (minOccurs=0 or maxOccurs>1), indexing is permitted.
                            // Strictly `1..1` elements (`is_scalar`) are never indexable as arrays.
                            let is_array = occ.max_occurs.is_none()
                                || occ.max_occurs > Some(1)
                                || (!is_scalar
                                    && matches!(
                                        occ.occurs_count_kind,
                                        crate::schema::types::OccursCountKind::Parsed
                                            | crate::schema::types::OccursCountKind::Expression
                                            | crate::schema::types::OccursCountKind::StopValue
                                    ));
                            if !is_array {
                                let msg = alloc::format!(
                                    "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}[{}]' for non-array element '{}'",
                                    step.raw_target(),
                                    pred_display,
                                    clean_head
                                );
                                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                            }
                        }
                    }
                }
            }
            if let Some(idx) = step.index_predicate {
                // Static numeric index: strip raw predicate text/AST and push normalized step.
                let mut new_step = step.clone();
                new_step.index_predicate = Some(idx);
                new_step.predicate_expr = None;
                new_step.predicate_ast = None;
                norm.try_push_step(new_step)?;
            } else if let Some(pred_str) = pred_opt {
                // Dynamic predicate expression: guard recursion depth before evaluating.
                if ctx.depth >= super::context::MAX_EVAL_DEPTH {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ExpressionError,
                        "Expression evaluation depth limit exceeded",
                    ));
                }
                // Use pre-parsed predicate AST when cached on the step; otherwise parse on demand.
                let parsed_fallback;
                let ast = if let Some(cached) = step.predicate_ast.as_deref() {
                    cached
                } else {
                    parsed_fallback = crate::expr::parse_expr(pred_str)?;
                    &parsed_fallback
                };
                // XPath predicate context stays anchored at `ctx.current_path`, not `norm`.
                let mut sub_ctx = ctx.derive_for_path(ctx.current_path);
                let val = eval_expr(ast, &mut sub_ctx)?;
                // Diagnostic builder for predicate integers that exceed `usize` bounds.
                let pred_overflow = |v_str: alloc::string::String| {
                    DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                            "Schema Definition Error: Path predicate '[{}]' index '{}' exceeds addressable usize range",
                            pred_str, v_str
                        ),
                    )
                };
                // Convert integral result to `(Some(1-based_usize), None)` or `(None, Some(non_pos_str))`.
                let evaluated_index = match val {
                            // Signed integer variants: positive values become 1-based array indices;
                            // zero and negative values are retained as stringified non-matching predicates.
                            DfdlValue::Int(i) if i > 0 => (
                                Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                                None,
                            ),
                            DfdlValue::Int(i) => (None, Some(alloc::format!("{}", i))),
                            DfdlValue::Long(i) if i > 0 => (
                                Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                                None,
                            ),
                            DfdlValue::Long(i) => (None, Some(alloc::format!("{}", i))),
                            DfdlValue::Short(i) if i > 0 => (
                                Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                                None,
                            ),
                            DfdlValue::Short(i) => (None, Some(alloc::format!("{}", i))),
                            DfdlValue::Byte(i) if i > 0 => (
                                Some(usize::try_from(i).map_err(|_| pred_overflow(alloc::format!("{}", i)))?),
                                None,
                            ),
                            DfdlValue::Byte(i) => (None, Some(alloc::format!("{}", i))),
                            // Unsigned integer variants: > 0 becomes 1-based index; 0 never matches `[1..N]`.
                            DfdlValue::UnsignedInt(u) if u > 0 => (
                                Some(usize::try_from(u).map_err(|_| pred_overflow(alloc::format!("{}", u)))?),
                                None,
                            ),
                            DfdlValue::UnsignedInt(0) => (None, Some(alloc::string::String::from("0"))),
                            DfdlValue::UnsignedLong(u) if u > 0 => (
                                Some(usize::try_from(u).map_err(|_| pred_overflow(alloc::format!("{}", u)))?),
                                None,
                            ),
                            DfdlValue::UnsignedLong(0) => (None, Some(alloc::string::String::from("0"))),
                            // 16-bit and 8-bit unsigned integers always widen losslessly to `usize`.
                            DfdlValue::UnsignedShort(u) if u > 0 => (Some(usize::from(u)), None),
                            DfdlValue::UnsignedShort(0) => (None, Some(alloc::string::String::from("0"))),
                            DfdlValue::UnsignedByte(u) if u > 0 => (Some(usize::from(u)), None),
                            DfdlValue::UnsignedByte(0) => (None, Some(alloc::string::String::from("0"))),
                            DfdlValue::Decimal(ref s) => {
                                // Accept xs:decimal only when its fractional part is all zeros.
                                // Lexical parsing preserves exact arbitrary-precision values like
                                // `"1.00"` or `"-0.0"` without IEEE-754 floating-point rounding.
                                let trimmed = s.trim();
                                if let Some((neg, int_part, frac_part)) =
                                    super::helpers::parse_decimal_lexical(trimmed)
                                {
                                    // Reject non-zero fractional digits (e.g. `1.5`) as SchemaDefinition.
                                    if !frac_part.bytes().all(|b| b == b'0') {
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!(
                                                "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to fractional decimal '{}'",
                                                pred_str, s
                                            ),
                                        ));
                                    }
                                    // Normalize leading zeros so `000` and `-0.0` become `"0"` and `-003` becomes `"-3"`.
                                    // Canonical `"0"` ensures downstream matchers never treat `-0` differently.
                                    let digits = int_part.trim_start_matches('0');
                                    let int_norm = if digits.is_empty() {
                                        alloc::string::String::from("0")
                                    } else if neg {
                                        alloc::format!("-{}", digits)
                                    } else {
                                        alloc::string::String::from(digits)
                                    };
                                    // Parse normalized integer into `i64` before converting positive indices to `usize`.
                                    if let Ok(i) = int_norm.parse::<i64>() {
                                        if i > 0 {
                                            (
                                                Some(usize::try_from(i).map_err(|_| {
                                                    DFDLError::new(
                                                        DFDLErrorKind::SchemaDefinition,
                                                        &alloc::format!(
                                                            "Schema Definition Error: Path predicate '[{}]' integer '{}' out of range",
                                                            pred_str, s
                                                        ),
                                                    )
                                                })?),
                                                None,
                                            )
                                        } else {
                                            // Zero or negative integer decimal: preserve as non-matching predicate.
                                            (None, Some(int_norm))
                                        }
                                    } else {
                                        // Integer magnitude overflows `i64` bounds.
                                        return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!(
                                                "Schema Definition Error: Path predicate '[{}]' integer '{}' out of range",
                                                pred_str, s
                                            ),
                                        ));
                                    }
                                } else {
                                    // Unparseable lexical decimal (e.g. NaN or malformed string).
                                    return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!(
                                            "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to '{}'",
                                            pred_str, s
                                        ),
                                    ));
                                }
                            }
                            // All non-integer types (String, Boolean, Float, Double, Date, etc.) are invalid.
                            other => {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &alloc::format!(
                                "Schema Definition Error: Non-integer path predicate '[{}]' evaluated to {:?}",
                                pred_str,
                                other.simple_type()
                            ),
                        ));
                    }
                };
                // Record positive indices as `index_predicate` and zero/negative as `predicate_expr`.
                let mut new_step = step.clone();
                if let Some(idx) = evaluated_index.0 {
                    new_step.index_predicate = Some(idx);
                    new_step.predicate_expr = None;
                    new_step.predicate_ast = None;
                } else if let Some(neg_pred) = evaluated_index.1 {
                    new_step.index_predicate = None;
                    new_step.predicate_expr = Some(neg_pred);
                    new_step.predicate_ast = None;
                }
                norm.try_push_step(new_step)?;
            } else {
                // Plain unpredicated element step.
                norm.try_push_step(step.clone())?;
            }
        }
    }

    Ok(norm)
}

/// Recursively checks whether compiled `ast` uses the unsupported XPath `attribute::` or `@` axis.
///
/// DFDL infoset navigation only supports elements (no XML attributes). Traverses path
/// steps, nested predicate ASTs, conditionals, unary/binary operators, and function call
/// arguments.
///
/// # Arguments
///
/// - `ast`: Compiled `ExprAst` subtree to inspect.
///
/// # Returns
///
/// `true` if any `PathStep` in `ast` starts with `@` or `attribute::`.
///
/// # Edge Cases
///
/// - Checks nested `predicate_ast` subexpressions on path steps as well as top-level
///   steps inside conditionals, operators, and function arguments.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Disallowed XPath axes)
fn ast_has_attribute_axis(ast: &ExprAst) -> bool {
    match ast {
        // Constants and variable references contain no path steps.
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        // Check each step target and any nested predicate ASTs for `@` or `attribute::`.
        ExprAst::Path(p) => p.steps().iter().any(|s| {
            let raw = s.raw_target();
            raw.starts_with('@')
                || raw.starts_with("attribute::")
                || s.predicate_ast.as_deref().is_some_and(ast_has_attribute_axis)
        }),
        // Recurse into conditional branches, unary/binary subexpressions, and call args.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ast_has_attribute_axis(cond)
                || ast_has_attribute_axis(then_expr)
                || ast_has_attribute_axis(else_expr)
        }
        ExprAst::Unary { expr, .. } => ast_has_attribute_axis(expr),
        ExprAst::Binary { left, right, .. } => {
            ast_has_attribute_axis(left) || ast_has_attribute_axis(right)
        }
        ExprAst::FnCall { args, .. } => args.iter().any(ast_has_attribute_axis),
    }
}

/// Returns `true` if compiled expression `ast` structurally references an element step
/// whose local name equals `target_local`.
///
/// Recursively inspects all path steps, nested predicate ASTs (parsing uncompiled
/// `predicate_expr` strings when `predicate_ast` is absent), conditionals, operators,
/// and function call arguments. Used by `check_truncate_length_circularity` to detect
/// mutual length/value dependencies.
///
/// # Arguments
///
/// - `ast`: Compiled `ExprAst` to search.
/// - `target_local`: Unqualified element local name to look for.
///
/// # Returns
///
/// `true` if `target_local` appears as a step name anywhere inside `ast`.
///
/// # Edge Cases
///
/// - When a `PathStep` carries an uncompiled `predicate_expr` without `predicate_ast`,
///   parses `predicate_expr` on demand via `crate::expr::parse_expr` and ignores parse
///   failures conservatively (returning `false` for that predicate).
///
/// # Normative References
///
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular reference analysis)
fn ast_references_local_name(ast: &ExprAst, target_local: &str) -> bool {
    match ast {
        // Literals and `$var` references never navigate infoset element steps.
        ExprAst::Literal(_) | ExprAst::Variable(_) => false,
        // Match step local names and recurse into compiled or raw predicate expressions.
        ExprAst::Path(p) => p.steps().iter().any(|s| {
            s.local_name() == target_local
                || if let Some(sub) = s.predicate_ast.as_deref() {
                    ast_references_local_name(sub, target_local)
                } else {
                    s.predicate_expr.as_deref().is_some_and(|pe| {
                        crate::expr::parse_expr(pe)
                            .is_ok_and(|sub| ast_references_local_name(&sub, target_local))
                    })
                }
        }),
        // Recurse across conditional, unary, binary, and function-argument subtrees.
        ExprAst::IfThenElse {
            cond,
            then_expr,
            else_expr,
        } => {
            ast_references_local_name(cond, target_local)
                || ast_references_local_name(then_expr, target_local)
                || ast_references_local_name(else_expr, target_local)
        }
        ExprAst::Unary { expr, .. } => ast_references_local_name(expr, target_local),
        ExprAst::Binary { left, right, .. } => {
            ast_references_local_name(left, target_local)
                || ast_references_local_name(right, target_local)
        }
        ExprAst::FnCall { args, .. } => {
            args.iter().any(|a| ast_references_local_name(a, target_local))
        }
    }
}

/// Checks for circular length dependencies on `dfdl:truncateSpecifiedLengthString="yes"` targets.
///
/// When element `A` reads the value of element `B` (`norm`), and `B` has
/// `truncateSpecifiedLengthString="yes"` with a `dfdl:length` expression that references
/// `A`, `B`'s value cannot be resolved until `A` is known (and vice versa). Returns a
/// retryable `CircularReference` error so the unparser/scheduler can detect or suspend
/// the cycle rather than returning an un-truncated or stale value.
///
/// # Arguments
///
/// - `ctx`: Active `ExprContext` (referencing `current_path` and `schema`).
/// - `norm`: Normalized `InfosetPath` of the target element being read.
///
/// # Returns
///
/// `Ok(())` when no circular `truncateSpecifiedLengthString` length dependency exists.
///
/// # Errors
///
/// Returns `DFDLErrorKind::ExpressionError` (`DFDLErrorCode::CircularReference`, marked
/// suspension-retryable) if `target_term` has `truncate_specified_length_string` enabled
/// and its `ExprOrigin::Length` AST references `ctx.current_path`'s leaf local name.
///
/// # Edge Cases
///
/// - Returns `Ok(())` immediately if `ctx.schema` is `None`, `clean_curr` is empty, or
///   `clean_target == clean_curr` (direct self-references are checked in `resolve_path`).
/// - Only triggers when `target_term.framing.truncate_specified_length_string` is `true`
///   and `ExprOrigin::Length` structurally references `clean_curr`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular references)
pub(crate) fn check_truncate_length_circularity(
    ctx: &ExprContext,
    norm: &InfosetPath,
) -> DFDLResult<()> {
    // Without a semantic schema, truncate-length metadata is unavailable.
    let Some(sch) = ctx.schema else {
        return Ok(());
    };
    // Build target local name and current element local name for circularity comparison.
    let clean_target = norm.last_step().map(|s| s.local_name()).unwrap_or("");
    let clean_curr = ctx
        .current_path
        .last_step()
        .map(|s| s.local_name())
        .unwrap_or("");
    // Direct self-references are handled separately by `resolve_path`.
    if clean_curr.is_empty() || clean_target == clean_curr {
        return Ok(());
    }
    // Look up the target element term by full path, or by local name if path lacks schema context.
    let Some(target_term) = sch
        .find_term_by_path(norm)
        .or_else(|| {
            sch.find_term_by_name(clean_target)
                .and_then(|id| sch.semantic_term(id))
        })
    else {
        return Ok(());
    };
    // Only elements with `truncateSpecifiedLengthString="yes"` defer truncation to length evaluation.
    if target_term.framing.truncate_specified_length_string {
        // Inspect the target's `dfdl:length` AST for a back-reference to the current element.
        if let Some(ast) = sch.term_expr_ast(target_term.id, crate::schema::semantic::ExprOrigin::Length)
        {
            if ast_references_local_name(ast, clean_curr) {
                // Report a retryable circular reference so unparser scheduling can suspend.
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference / circular dependency: element '{}' does not have a value because its length depends on '{}'",
                    clean_target, clean_curr
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::CircularReference)
                    .into_suspension_retryable());
            }
        }
    }
    Ok(())
}

/// Counts scalar (`base_key`) and indexed array (`base_key[digits]`) entries in `ovc_map`
/// using an `O(log N + K)` `BTreeMap::range` scan.
///
/// Stops scanning as soon as keys cease to start with `"{base_key}["`, and verifies
/// that the suffix inside `[` and `]` consists solely of one or more ASCII digits.
///
/// # Arguments
///
/// - `ovc_map`: Sorted map of canonical path keys to OVC values.
/// - `base_key`: Canonical unindexed path key prefix produced by `format_ovc_lookup_key`.
///
/// # Returns
///
/// Total number of matching scalar and array-occurrence keys in `ovc_map`.
/// # Performance & Edge Cases
///
/// - Runs in `O(log N + K)` where `N` is the total map size and `K` is the number of
///   keys sharing the `"{base_key}["` prefix.
/// - Child paths under an array element (e.g. `"/a/b[1]/c"`) also start with `"/a/b["`,
///   so `strip_suffix(']')` plus all-ASCII-digit validation is required to exclude them.
fn count_ovc_key_matches(
    ovc_map: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    base_key: &str,
) -> usize {
    // Count an exact scalar match first if present.
    let mut count = usize::from(ovc_map.contains_key(base_key));
    let mut bracket_prefix = alloc::string::String::with_capacity(base_key.len().saturating_add(1));
    bracket_prefix.push_str(base_key);
    bracket_prefix.push('[');
    // Range-scan sorted keys starting at `base_key[` until the prefix no longer matches.
    for (key, _) in ovc_map.range::<str, _>((
        core::ops::Bound::Included(bracket_prefix.as_str()),
        core::ops::Bound::Unbounded,
    )) {
        // Keys are lexicographically sorted; once the prefix mismatches, no further matches exist.
        let Some(rest) = key.strip_prefix(bracket_prefix.as_str()) else {
            break;
        };
        // Only accept direct array occurrences `base_key[<digits>]`, ignoring nested child paths.
        if rest
            .strip_suffix(']')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        {
            count = count.saturating_add(1);
        }
    }
    count
}

/// Counts precomputed `dfdl:outputValueCalc` entries in `ovc_map` matching `norm`.
///
/// If the terminal step carries an explicit `[index]` predicate, returns `0` or `1` via
/// `lookup_ovc_map`. Otherwise scans for both scalar and `[1..N]` indexed entries via
/// `count_ovc_key_matches`, honoring `ctx.unqualified_path_step_policy` (with fallback
/// from default namespace to unqualified under `PreferDefaultNamespace`).
///
/// # Arguments
///
/// - `ovc_map`: Map of canonical path keys to precomputed OVC `DfdlValue`s.
/// - `norm`: Normalized target `InfosetPath`.
/// - `ctx`: Evaluation context supplying namespace bindings and step policy.
///
/// # Returns
///
/// Count of matching OVC entries (`0` if `ovc_map` or `norm` is empty).
///
/// # Edge Cases
///
/// - Under `UnqualifiedPathStepPolicy::PreferDefaultNamespace`, an unindexed path whose
///   default-namespace Clark key matches `0` entries retries with `use_default_for_unprefixed = false`
///   provided the resulting fallback key differs from `primary`.
///
/// # Normative References
///
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`fn:count` / `fn:exists`)
pub(crate) fn count_ovc_matches(
    ovc_map: &alloc::collections::BTreeMap<alloc::string::String, DfdlValue>,
    norm: &InfosetPath,
    ctx: &ExprContext,
) -> usize {
    if ovc_map.is_empty() || norm.steps().is_empty() {
        return 0;
    }
    // Indexed path targets a single occurrence, so count is at most 1.
    if norm.last_step().is_some_and(|s| s.index_predicate.is_some()) {
        return usize::from(lookup_ovc_map(ovc_map, norm, ctx).is_some());
    }
    // Unindexed path aggregates scalar and `[1..N]` array keys under the active NS policy.
    let use_def = matches!(
        ctx.unqualified_path_step_policy,
        crate::types::UnqualifiedPathStepPolicy::DefaultNamespace
            | crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    );
    let primary = format_ovc_lookup_key(norm, ctx, use_def);
    let cnt = count_ovc_key_matches(ovc_map, &primary);
    if cnt > 0 {
        return cnt;
    }
    // Under `PreferDefaultNamespace`, fall back to unqualified keys if primary yielded 0.
    if ctx.unqualified_path_step_policy
        == crate::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace
    {
        let fallback_unqual = format_ovc_lookup_key(norm, ctx, false);
        if fallback_unqual != primary {
            let cnt = count_ovc_key_matches(ovc_map, &fallback_unqual);
            if cnt > 0 {
                return cnt;
            }
        }
    }
    0
}

/// Checks whether at least one non-absent infoset element or precomputed OVC entry exists at `path`.
///
/// Used to back `fn:exists(...)` and existence checks during expression evaluation.
/// Propagates `SchemaDefinition` errors and retryable suspension errors from path
/// normalization or element sequence lookup, while converting non-fatal lookup misses
/// into `Ok(false)` (unless an OVC entry exists in `ctx.ovc_values`).
///
/// # Arguments
///
/// - `path`: Target `InfosetPath` expression to probe.
/// - `ctx`: Active `ExprContext` supplying `doc`, `builder`, and `ovc_values`.
///
/// # Returns
///
/// `Ok(true)` if a non-`Absent` element or OVC entry matches `path`, `Ok(false)` otherwise.
///
/// # Errors
///
/// Propagates `DFDLErrorKind::SchemaDefinition` and retryable suspension errors raised by
/// `normalize_infoset_path` or `ExprContext::find_elements_sequence`.
///
/// # Edge Cases
///
/// - Elements in `ElementState::Absent` are excluded so optional/unmatched choice
///   branches do not cause `fn:exists` to return `true`.
/// - Even when `find_elements_sequence` returns a non-fatal error (e.g. missing path),
///   precomputed `ctx.ovc_values` is still checked before returning `Ok(false)`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`fn:exists`)
pub(crate) fn path_node_exists(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<bool> {
    // Zero-allocation fast path for simple `local` / `./local` / `../local` existence checks.
    if ctx.builder.is_none() {
        if let Some(doc) = ctx.doc {
            if let Some(n) = crate::infoset::tree::query::count_simple_relative_siblings(
                doc,
                ctx.current_path,
                path,
                ctx.unqualified_path_step_policy,
                ctx.in_scope_namespaces,
            ) {
                if n > 0 {
                    return Ok(true);
                }
                if ctx.ovc_values.is_none() {
                    return Ok(false);
                }
            }
        }
    }
    // Without any infoset or OVC backing store, no node can exist.
    if ctx.doc.is_none() && ctx.builder.is_none() && ctx.ovc_values.is_none() {
        return Ok(false);
    }
    let norm = match normalize_infoset_path(path, ctx, ctx.doc) {
        Ok(n) => n,
        // Surface schema definition errors and retryable suspensions to the caller.
        Err(e)
            if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() =>
        {
            return Err(e);
        }
        Err(_) => return Ok(false),
    };

    // Lazy closure probing precomputed OVC entries if the infoset search missed or was absent.
    let in_ovc = || {
        ctx.ovc_values
            .is_some_and(|m| count_ovc_matches(m, &norm, ctx) > 0)
    };
    match ctx.find_elements_sequence(&norm) {
        // Elements marked `ElementState::Absent` do not count as existing in the infoset.
        Ok(elems) => Ok(elems
            .iter()
            .any(|elem| !matches!(elem.state, ElementState::Absent))
            || in_ovc()),
        // Propagate fatal schema definition errors and retryable suspension signals.
        Err(e)
            if e.kind == DFDLErrorKind::SchemaDefinition || e.is_suspension_retryable() =>
        {
            Err(e)
        }
        // Non-fatal path miss still checks `ovc_values` for unparser-computed elements.
        Err(_) => Ok(in_ovc()),
    }
}

/// Resolves an `InfosetPath` expression against `ctx` to its `DfdlValue`.
///
/// Implements DFDL path evaluation across parsing and unparsing:
/// 1. Requires `ctx.doc` or `ctx.builder`, using an `O(1)` fast path for bare `.`
///    (`StepTarget::SelfNode`) when `ctx.ovc_values` is `None` and the builder's last
///    child matches `ctx.current_path`.
/// 2. Normalizes `path` via `normalize_infoset_path` and checks precomputed `ctx.ovc_values`.
/// 3. Looks up the target element via `ctx.find_element_with_policy_checked`. When absent:
///    raises retryable `NodeHasNoValue` for self-references, tries on-demand
///    `eval_ovc_for_path`, or raises retryable `MissingNode`.
/// 4. Dispatches on the element's `ElementState`:
///    - `Value(val)`: verifies `check_truncate_length_circularity`; during unparsing,
///      re-tags `DfdlValue::String` calendar values (`Date`/`Time`/`DateTime`) based on
///      their schema `DfdlSimpleType`.
///    - `Empty`: checks OVC, rejects complex elements (`NotSimpleValue`), returns empty
///      `HexBinary`/`String` for empty string/hex simple types, or raises `ExpressionError`
///      for empty non-string simple types.
///    - `NoValue` / `Absent`: detects self/ancestor `CircularReference`, checks OVC,
///      rejects complex elements (`NotSimpleValue`), or raises retryable `NodeHasNoValue`.
///    - `Nil`: detects self/ancestor `CircularReference`, checks OVC, rejects complex
///      elements (`NotSimpleValue`), or raises non-retryable `NodeHasNoValue`.
///
/// # Resolution Flow
///
/// ```text
/// path == "." & no OVC ──► builder.last_child_element() fast path (Value only)
/// normalize_infoset_path(path)
///   ├── lookup_ovc_map(ctx.ovc_values, norm) ──► return precomputed OVC DfdlValue
///   └── find_element_with_policy_checked(norm)
///         ├── None ──► self? NodeHasNoValue(retry) : eval_ovc_for_path : MissingNode(retry)
///         ├── Value(v) ──► check_truncate_length_circularity -> unparser Date/Time tag -> v
///         ├── Empty    ──► eval_ovc_for_path -> complex? NotSimpleValue : "" / [] / Err
///         ├── NoValue | Absent ──► self/anc? CircularReference : OVC : NodeHasNoValue(retry)
///         └── Nil      ──► self/anc? CircularReference : OVC : NodeHasNoValue(non-retry)
/// ```
///
/// # Arguments
///
/// - `path`: Parsed `InfosetPath` expression to evaluate.
/// - `ctx`: Active `ExprContext` containing infoset handles, schema, and namespace state.
///
/// # Returns
///
/// The resolved `DfdlValue` for the addressed simple element.
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition`: Invalid axis/predicate/indexing during path normalization.
/// - `DFDLErrorKind::ExpressionError`: Missing infoset (`No Infoset document`), `MissingNode`
///   (retryable), `NodeHasNoValue` (retryable for `NoValue`/`Absent`/missing self,
///   non-retryable for `Nil`), `NotSimpleValue` for complex elements, or `CircularReference`
///   for self/ancestor or `truncateSpecifiedLengthString` cycles.
///
/// # Edge Cases
///
/// - **Unparser calendar re-tagging**: unparsed infosets may hold `xs:date`/`xs:time`/
///   `xs:dateTime` elements as `DfdlValue::String`; when `!ctx.is_parsing`, `resolve_path`
///   inspects the schema `DfdlSimpleType` and promotes them to `DfdlValue::Date`/`Time`/
///   `DateTime` so calendar functions operate on typed values.
/// - **Empty vs Nil**: `ElementState::Empty` evaluates to `""` (`xs:string`) or empty
///   `HexBinary`, whereas `ElementState::Nil` never yields a scalar value unless OVC
///   provides one, and returns a non-retryable `NodeHasNoValue` error.
///
/// # Normative References
///
/// - [DFDL 1.0 §4.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570051) (Element information items)
/// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (Path resolution)
/// - [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228) (Circular references)
pub fn resolve_path(path: &InfosetPath, ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    // At least one infoset source (completed document or in-progress builder) is required.
    if ctx.doc.is_none() && ctx.builder.is_none() {
        let msg = format!(
            "No Infoset document provided for path resolution: '{}'",
            path
        );
        return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg));
    }

    // Fast path: direct self `.` resolution in active InfosetBuilder (never bypass for sibling names).
    // Guarded on `ctx.ovc_values.is_none()` so precomputed OVC entries always take precedence
    // over unmaterialized or placeholder nodes in the builder.
    if ctx.ovc_values.is_none() && !path.is_absolute() {
        if let [step] = path.steps() {
            if matches!(step.target, crate::types::StepTarget::SelfNode)
                && step.index_predicate.is_none()
                && step.predicate_expr.is_none()
            {
                if let Some(builder) = ctx.builder {
                    if let Some(last) = builder.last_child_element() {
                        // Strip any QName prefix before matching against `ctx.current_path`.
                        let clean_last = last
                            .name
                            .local_name
                            .split(':')
                            .next_back()
                            .unwrap_or(&last.name.local_name);
                        let curr_name = ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or("");
                        // Only return the cached `Value` when the builder's tip matches `curr_name`.
                        if curr_name.is_empty() || clean_last == curr_name {
                            if let ElementState::Value(ref val) = last.state {
                                return Ok(val.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    let norm = normalize_infoset_path(path, ctx, ctx.doc)?;

    // Consult precomputed OVC entries first so unparser-resolved OVC values override unpopulated nodes.
    if let Some(ovc_map) = ctx.ovc_values {
        if let Some(val) = lookup_ovc_map(ovc_map, &norm, ctx) {
            return Ok(val.clone());
        }
    }

    // Detect self-references via syntactic `.`, normalized path equality (e.g. `../x`),
    // or QName/occurs equivalence (e.g. `x[1]` when `current_path` is `x` at `occurs_index == 1`).
    let is_self_ref = path.is_self_only()
        || norm == *ctx.current_path
        || paths_refer_to_same_node(&norm, ctx.current_path, ctx);

    let target_elem = match ctx.find_element_with_policy_checked(
        &norm,
        ctx.occurs_index,
        is_self_ref,
    )? {
        Some(elem) => elem,
        None => {
            // Self-reference before value assignment suspends until the element receives a value.
            if is_self_ref {
                let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Self referencing element '{}' does not have a value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NodeHasNoValue)
                    .into_suspension_retryable());
            }
            // During unparsing, missing nodes may still be backed by an OVC schema expression.
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            // Format QName for diagnostic clarity and return a retryable MissingNode error.
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            // Preserve prefix/Clark URI in error message or use `{}` for unprefixed steps.
            let qname = match norm.last_step().map(|s| &s.target) {
                Some(crate::types::StepTarget::Prefixed { raw, .. }) => raw.clone(),
                Some(crate::types::StepTarget::Clark { raw, .. }) => raw.clone(),
                Some(crate::types::StepTarget::QName(q)) => {
                    if q.namespace.is_some() {
                        alloc::string::String::from(q.clark_or_local())
                    } else {
                        alloc::format!("{{}}{}", q.local_name)
                    }
                }
                Some(crate::types::StepTarget::Unprefixed(name)) => alloc::format!("{{}}{}", name),
                _ => alloc::format!("{{}}{}", elem_name),
            };
            let msg = format!(
                "Expression Evaluation Error (expression evaluation error) in '{}': Child element '{}' does not exist in Infoset document (No element corresponding to step {} found; Path not found in Infoset document: '{}')",
                ctx.current_path, qname, elem_name, path
            );
            // Retryable suspension lets forward references succeed once later elements unparse.
            return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_code(crate::error::DFDLErrorCode::MissingNode)
                .into_suspension_retryable());
        }
    };

    match &target_elem.state {
        ElementState::Value(val) => {
            // Reject cyclic `truncateSpecifiedLengthString="yes"` length dependencies.
            check_truncate_length_circularity(ctx, &norm)?;
            if !ctx.is_parsing {
                // Unparser infosets may store calendar values as strings; re-tag them by schema type.
                // During parsing, the parser already populates typed `Date`/`Time`/`DateTime` values.
                if let DfdlValue::String(s) = val {
                    if let Some(sch) = ctx.schema {
                        // Resolve element's semantic term by path first, falling back to local name.
                        let clean_target = norm.last_step().map(|st| st.local_name()).unwrap_or("");
                        let term_opt = sch.find_term_by_path(&norm).or_else(|| {
                            sch.find_term_by_name(clean_target)
                                .and_then(|id| sch.semantic_term(id))
                        });
                        if let Some(term) = term_opt {
                            if let Some(st) = term.simple_type() {
                                // Promote lexical strings to typed calendar `DfdlValue` variants
                                // so calendar expression functions observe the expected XSD type.
                                match st {
                                    crate::infoset::DfdlSimpleType::Date => {
                                        return Ok(DfdlValue::Date(
                                            crate::infoset::CalendarDate::parse_or_raw(s),
                                        ));
                                    }
                                    crate::infoset::DfdlSimpleType::Time => {
                                        return Ok(DfdlValue::Time(
                                            crate::infoset::CalendarTime::parse_or_raw(s),
                                        ));
                                    }
                                    crate::infoset::DfdlSimpleType::DateTime => {
                                        return Ok(DfdlValue::DateTime(
                                            crate::infoset::CalendarDateTime::parse_or_raw(s),
                                        ));
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
            // Return cloned logical value for all other types and during parsing.
            Ok(val.clone())
        }
        ElementState::Empty => {
            // Empty unparsed element may still compute its value via OVC before materialization;
            // check OVC before rejecting complex nodes or returning empty string/hexBinary.
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            if !target_elem.children.is_empty() {
                // Complex elements with child elements cannot be read as scalar values.
                let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NotSimpleValue));
            }
            // Empty simple elements are only valid values for xs:string and xs:hexBinary.
            match ctx.schema.and_then(|s| s.find_term_by_path(&norm)) {
                Some(t) => match t.kind {
                    // Complex schema term with 0 parsed children still cannot yield a simple value.
                    crate::schema::semantic::SemanticTermKind::ComplexElement { .. } => {
                        let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                        let msg = alloc::format!(
                            "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                            elem_name
                        );
                        Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                            .with_code(crate::error::DFDLErrorCode::NotSimpleValue))
                    }
                    crate::schema::semantic::SemanticTermKind::SimpleElement {
                        simple_type,
                        ..
                    } => match simple_type {
                        // Empty hexBinary yields 0 bytes; empty string yields `""`.
                        crate::infoset::DfdlSimpleType::HexBinary => {
                            Ok(DfdlValue::HexBinary(alloc::vec![]))
                        }
                        crate::infoset::DfdlSimpleType::String => Ok(DfdlValue::String(String::new())),
                        // Empty numeric, boolean, or calendar elements have no logical value.
                        _ => {
                            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
                            let msg = alloc::format!(
                                "Expression Evaluation Error: Empty non-string element '{}' has no value",
                                elem_name
                            );
                            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg))
                        }
                    },
                    // Non-element terms default to empty string.
                    _ => Ok(DfdlValue::String(String::new())),
                },
                // Without schema metadata, treat empty leaf element as an empty string.
                None => Ok(DfdlValue::String(String::new())),
            }
        }
        ElementState::NoValue | ElementState::Absent => {
            // Unpopulated node: self or ancestor references are non-retryable circular errors;
            // forward/sibling references try OVC and otherwise suspend for retry.
            // Checking circularity first prevents infinite unparser suspend/resume loops.
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            if is_self_ref || is_ancestor_path(&norm, ctx.current_path, ctx) {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference: element '{}' refers to itself or an enclosing ancestor '{}'",
                    ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or(""),
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::CircularReference));
            }
            // During unparsing, an unpopulated node may still resolve via `dfdl:outputValueCalc`.
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            // Complex nodes with child elements never have a simple scalar value.
            if !target_elem.children.is_empty() {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NotSimpleValue));
            }
            // Mark retryable so the unparser can suspend until the forward sibling is populated.
            let msg = alloc::format!(
                "Expression Evaluation Error: Element '{}' does not have a value",
                elem_name
            );
            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_code(crate::error::DFDLErrorCode::NodeHasNoValue)
                .into_suspension_retryable())
        }
        ElementState::Nil => {
            // Nilled element has no scalar value (unless supplied by OVC); never suspension-retryable.
            let elem_name = norm.last_step().map(|s| s.raw_target()).unwrap_or("");
            if is_self_ref || is_ancestor_path(&norm, ctx.current_path, ctx) {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Circular reference: element '{}' refers to itself or an enclosing ancestor '{}'",
                    ctx.current_path.last_step().map(|s| s.local_name()).unwrap_or(""),
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::CircularReference));
            }
            // Check OVC fallback even on nilled placeholders during unparsing.
            if let Some(val) = eval_ovc_for_path(ctx, &norm) {
                return Ok(val);
            }
            // Complex nilled element with children reports `NotSimpleValue`.
            if !target_elem.children.is_empty() {
                let msg = alloc::format!(
                    "Expression Evaluation Error: Complex element '{}' does not have a simple value",
                    elem_name
                );
                return Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                    .with_code(crate::error::DFDLErrorCode::NotSimpleValue));
            }
            // A confirmed `Nil` simple element will not later gain a value, so do not mark retryable.
            let msg = alloc::format!(
                "Expression Evaluation Error: Element '{}' does not have a value",
                elem_name
            );
            Err(DFDLError::new(DFDLErrorKind::ExpressionError, &msg)
                .with_code(crate::error::DFDLErrorCode::NodeHasNoValue))
        }
    }
}
