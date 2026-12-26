//! Semantic term encoding resolution, encoded length, and escape-scheme helpers.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::path::InfosetPath;
use dfdl_infoset::DfdlValue;

use crate::context::ExprContext;
use crate::eval_expr;
use crate::eval_prop_str_with_ctx;

/// Resolves the effective character encoding for `term` under `ctx` and `current_path`.
///
/// Static encodings are returned directly from `SemanticSchema::term_encoding`. When the
/// schema marks `term` with a dynamic `dfdl:encoding` expression, this helper evaluates the
/// SIR property AST against a derived `ExprContext` anchored at `current_path`.
///
/// Per GFD-R-P.240 §11 (pp. 79–80), `dfdl:byteOrder` never establishes byte order for text
/// encodings, so dynamic `byteOrder` expressions are never consulted here.
///
/// # Arguments
///
/// - `sch`: Compiled semantic schema holding framing metadata and dynamic property ASTs.
/// - `term`: Semantic term whose encoding is being resolved.
/// - `ctx`: Optional evaluation context for resolving dynamic `encoding`.
/// - `current_path`: Infoset path of the element instance used to anchor relative lookups.
///
/// # Returns
///
/// The resolved `EncodingKind`. Falls back to `sch.term_encoding(term.id)` whenever `ctx`
/// is absent, recursion depth reaches `MAX_EVAL_DEPTH`, or expression evaluation fails.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:encoding`, `dfdl:byteOrder`)
pub(crate) fn resolve_semantic_term_encoding(
    sch: &dfdl_sir::semantic::SemanticSchema,
    term: &dfdl_sir::semantic::SemanticTerm,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> dfdl_core::encoding::EncodingKind {
    // Only evaluate dynamic expressions when framing specifies a runtime `encoding` expression.
    if term.framing.has_dynamic_encoding {
        if let Some(c) = ctx {
            // Guard against cyclic dynamic property expressions (e.g. encoding referencing `.`).
            if c.depth < crate::context::MAX_EVAL_DEPTH {
                if let Some(ast) = sch.term_expr_ast(
                    term.id,
                    dfdl_sir::semantic::ExprOrigin::DynamicProperty("encoding"),
                ) {
                    // Evaluate dynamic `dfdl:encoding`; per GFD-R-P.240 §11 (pp. 79–80),
                    // `dfdl:byteOrder` never changes text encoding endianness.
                    // Unrecognized encoding names fall through to the static schema encoding below.
                    let mut sub_ctx = c.derive_for_path(current_path);
                    if let Ok(v) = eval_expr(ast, &mut sub_ctx) {
                        let s = alloc::format!("{}", v);
                        if let Ok(enc) = dfdl_core::encoding::EncodingKind::parse_name(&s) {
                            return enc;
                        }
                    }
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
pub(crate) fn encoded_text_byte_len(text: &str, enc: &dfdl_core::encoding::EncodingKind) -> usize {
    // UTF-8 and ASCII wire bytes match `str::len()` directly without allocating an encoded buffer.
    if matches!(
        enc,
        dfdl_core::encoding::EncodingKind::Utf8 | dfdl_core::encoding::EncodingKind::Ascii
    ) {
        return text.len();
    }
    // Transcode non-ASCII-superset or multi-byte UTF-8 payloads using the typed encoding.
    dfdl_core::encoding::encode_text_string(text, enc).len()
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
pub(crate) fn encoded_text_bit_len(text: &str, enc: &dfdl_core::encoding::EncodingKind) -> usize {
    // Sub-byte encodings measure by Unicode scalar count * fixed bits per character.
    if let Some(cb) = enc.char_bits() {
        text.chars().count().saturating_mul(cb)
    } else {
        // Byte-oriented encodings scale byte length by 8 bits/byte.
        encoded_text_byte_len(text, enc).saturating_mul(8)
    }
}

/// Evaluates, entity-validates, decodes, and checks character cardinality for a
/// `dfdl:escapeCharacter` or `dfdl:escapeEscapeCharacter` property.
///
/// Shared between `dfdl-expression` and `dfdl-unparser` so AST lookup,
/// `ExprOrigin::EscapeScheme` namespace scoping, DFDL character-entity decoding,
/// and 1-char cardinality enforcement have a single source of truth.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161)
pub fn eval_escape_char_property<'a>(
    raw: &str,
    precompiled_ast: Option<&ExprAst>,
    sch: Option<&'a dfdl_sir::semantic::SemanticSchema>,
    term_id: Option<dfdl_sir::types::NodeId>,
    key: &'static str,
    allow_empty: bool,
    ctx: &mut ExprContext<'a>,
) -> dfdl_types::error::DFDLResult<String> {
    // Static literals were already validated and entity-decoded during escape-scheme compilation.
    if !dfdl_core::expr::is_expression(raw) {
        let lit = match dfdl_core::expr::PropertySyntax::parse(raw) {
            dfdl_core::expr::PropertySyntax::Literal(l) => l,
            _ => raw,
        };
        return Ok(String::from(lit));
    }
    // Look up precompiled AST first on the scheme, then on the referencing term's `ExprPlan`.
    let esc_origin = dfdl_sir::semantic::ExprOrigin::EscapeScheme(key);
    let ast_opt = precompiled_ast.or_else(|| {
        sch.zip(term_id)
            .and_then(|(s, t)| s.term_expr_ast(t, esc_origin))
    });
    let evaluated: String = if let Some(ast) = ast_opt {
        let prev_ns = ctx.in_scope_namespaces;
        if let Some((s, t)) = sch.zip(term_id) {
            let ns = s.term_origin_namespaces(t, esc_origin);
            if !ns.is_empty() {
                ctx.in_scope_namespaces = ns;
            }
        }
        let res = eval_expr(ast, ctx);
        ctx.in_scope_namespaces = prev_ns;
        let val = res?;
        alloc::format!("{}", val)
    } else {
        let Some(inner) = dfdl_core::expr::PropertySyntax::parse_expression_body(raw)? else {
            return Ok(String::from(raw));
        };
        let ast = dfdl_core::expr::parser::parse_expr(inner).map_err(|e| {
            if e.kind == dfdl_types::error::DFDLErrorKind::SchemaDefinition
                || e.is_suspension_retryable()
            {
                e
            } else {
                dfdl_types::error::DFDLError::sde(
                    dfdl_types::SdeKind::ExpressionSyntax,
                    &alloc::format!(
                        "Schema Definition Error: Invalid expression in property '{}': {}",
                        raw,
                        e
                    ),
                )
            }
        })?;
        let val = eval_expr(&ast, ctx)?;
        alloc::format!("{}", val)
    };
    // Validate and decode any DFDL character entities produced by the evaluated expression.
    dfdl_core::expr::properties::entities::validate_dfdl_property_entities_evaluated(
        key, &evaluated,
    )?;
    let decoded = dfdl_core::expr::properties::decode_dfdl_character_entities(&evaluated);
    // DFDL §13.2.1 requires `escapeCharacter` to be exactly 1 char and `escapeEscapeCharacter` <= 1 char.
    let char_len = decoded.chars().count();
    if (!allow_empty && char_len != 1) || (allow_empty && char_len > 1) {
        return Err(dfdl_types::error::DFDLError::sde(
            dfdl_types::SdeKind::InvalidEscapeScheme,
            &alloc::format!(
                "Schema Definition Error: Property '{}' must evaluate to a single character, got '{}'",
                key, decoded
            ),
        ));
    }
    Ok(decoded)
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
#[doc(hidden)]
pub fn apply_escape_scheme_for_elem(
    s: &str,
    sch: Option<&dfdl_sir::semantic::SemanticSchema>,
    term: &dfdl_sir::semantic::SemanticTerm,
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
    // Delegate escape-character evaluation to the shared `eval_escape_char_property` helper,
    // falling back to entity-decoded raw text only when evaluation context is unavailable or
    // depth-limited inside this non-fallible estimator.
    let eval_escape_char = |raw_opt: Option<&str>,
                            ast_opt: Option<&ExprAst>,
                            esc_key: &'static str,
                            allow_empty: bool|
     -> Option<String> {
        let raw = raw_opt?;
        if let Some(c) = ctx.filter(|c| c.depth < crate::context::MAX_EVAL_DEPTH) {
            let mut sub_ctx = c.derive_for_path(current_path).with_current_term(term.id);
            if let Ok(decoded) = eval_escape_char_property(
                raw,
                ast_opt,
                Some(sch),
                Some(term.id),
                esc_key,
                allow_empty,
                &mut sub_ctx,
            ) {
                return Some(decoded);
            }
        }
        if dfdl_core::expr::is_expression(raw) {
            let v =
                eval_prop_str_with_ctx(raw, ctx, current_path).unwrap_or_else(|| raw.to_string());
            Some(dfdl_core::expr::properties::decode_dfdl_character_entities(
                &v,
            ))
        } else {
            Some(raw.to_string())
        }
    };
    // Resolve escape character, escape-escape character, and static block delimiters.
    // Note: `escapeBlockStart` and `escapeBlockEnd` are static strings in `EscapeScheme`.
    let eval_ec = eval_escape_char(
        scheme.escape_character.as_deref(),
        scheme.escape_character_ast.as_deref(),
        "escapeCharacter",
        false,
    );
    let eval_eec = eval_escape_char(
        scheme.escape_escape_character.as_deref(),
        scheme.escape_escape_character_ast.as_deref(),
        "escapeEscapeCharacter",
        true,
    );
    let eval_bs = scheme.escape_block_start.as_deref();
    let eval_be = scheme.escape_block_end.as_deref();
    // Collect `(delimiter_pattern, ignore_case)` pairs active for escape-character scanning.
    // Initiators are omitted because they precede the value rather than terminating it.
    let mut delims: Vec<(String, bool)> = Vec::new();
    // Evaluates static or dynamic terminator/separator on `t`, splits whitespace-separated
    // alternatives, and appends non-empty alternatives with `t.framing.ignore_case` to `out`.
    let push_delim_alts_for_term =
        |t: &dfdl_sir::semantic::SemanticTerm,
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
                dfdl_sir::semantic::DelimiterKind::None => return,
                dfdl_sir::semantic::DelimiterKind::Static(sd_id) => {
                    // Empty static delimiters do not trigger escaping and are skipped.
                    let lit = sch.static_delim(sd_id).map(|sd| sd.raw.as_ref());
                    match lit {
                        Some(v) if !v.is_empty() => v.to_string(),
                        _ => return,
                    }
                }
                dfdl_sir::semantic::DelimiterKind::Dynamic => {
                    // Map boolean flag to the SIR `ExprOrigin::DynamicProperty` key.
                    let prop_name = if is_terminator {
                        "terminator"
                    } else {
                        "separator"
                    };
                    let Some(ast) = sch.term_expr_ast(
                        t.id,
                        dfdl_sir::semantic::ExprOrigin::DynamicProperty(prop_name),
                    ) else {
                        return;
                    };
                    // Enforce evaluation depth limit before evaluating dynamic delimiter expressions.
                    let Some(c) = ctx.filter(|c| c.depth < crate::context::MAX_EVAL_DEPTH) else {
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
            for alt in dfdl_kernel::shared::delimiters::split_delimiter_alternatives(&evaluated) {
                if !alt.is_empty() {
                    // Pair each concrete alternative with `t`'s case-sensitivity flag.
                    out.push((alt, t.framing.ignore_case));
                }
            }
        };
    // Only delimited elements need enclosing delimiter awareness for escapeCharacter/escapeBlock.
    if term.framing.length_kind == dfdl_sir::types::LengthKind::Delimited {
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
                if dfdl_sir::semantic::collect_enclosing_group_chain(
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
                                dfdl_sir::semantic::SemanticTermKind::Choice(_)
                            ) && !matches!(
                                g_term.framing.content_boundary,
                                dfdl_sir::semantic::ContentBoundary::Implicit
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
                dfdl_sir::types::LengthKind::Delimited
                    | dfdl_sir::types::LengthKind::Implicit
                    | dfdl_sir::types::LengthKind::EndOfParent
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
            &dfdl_sir::common::EscapeTextOverrides {
                eval_ec: eval_ec.as_deref(),
                eval_eec: eval_eec.as_deref(),
                eval_bs,
                eval_be,
            },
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
pub(super) fn resolve_term_length_usize(
    sch: &dfdl_sir::semantic::SemanticSchema,
    term: &dfdl_sir::semantic::SemanticTerm,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<usize> {
    // Dynamic `{ ... }` length expressions must be evaluated at runtime via SIR.
    if term.framing.has_dynamic_length {
        let ast = sch.term_expr_ast(term.id, dfdl_sir::semantic::ExprOrigin::Length)?;
        let c = ctx?;
        // Guard against cyclic length expressions exhausting the stack.
        if c.depth >= crate::context::MAX_EVAL_DEPTH {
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
            DfdlValue::Decimal(ref s) => dfdl_core::util::parse_non_neg_integral_decimal(s),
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
pub(super) fn eval_sir_dynamic_str(
    sch: &dfdl_sir::semantic::SemanticSchema,
    term_id: dfdl_sir::types::NodeId,
    origin: dfdl_sir::semantic::ExprOrigin,
    fallback: Option<&str>,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> Option<String> {
    // Prefer the precompiled SIR expression AST for this property origin when available.
    if let Some(ast) = sch.term_expr_ast(term_id, origin) {
        if let Some(c) = ctx.filter(|c| c.depth < crate::context::MAX_EVAL_DEPTH) {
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
pub(super) fn is_term_positive_int(term: &dfdl_sir::semantic::SemanticTerm) -> bool {
    term.validation()
        .and_then(|v| v.constraints.as_deref())
        .is_some_and(|c| c.min_exclusive() == Some("0"))
}
