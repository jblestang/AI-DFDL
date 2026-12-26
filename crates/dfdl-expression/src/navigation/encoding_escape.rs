//! Semantic term encoding resolution, encoded length, and escape-scheme helpers.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dfdl_core::expr::ast::ExprAst;
use dfdl_core::expr::path::InfosetPath;
use dfdl_infoset::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLResult};

use crate::context::ExprContext;
use crate::eval_expr;
use dfdl_kernel::shared::CompiledEscapeSchemeExt;

/// Shared fallible evaluator for SIR dynamic property expressions (`ExprOrigin`).
///
/// Looks up the precompiled AST for `(term_id, origin)` in `sch`, enforces `MAX_EVAL_DEPTH`,
/// binds `sch.term_origin_namespaces(term_id, origin)` (falling back to `sch.term_namespaces`
/// when origin-specific namespaces are empty), and evaluates the expression anchored at
/// `current_path`.
///
/// # Returns
/// - `Ok(Some(DfdlValue))` when a precompiled AST exists and `ctx` is `Some`.
/// - `Ok(None)` when no precompiled AST exists for `origin` or `ctx` is `None`.
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` when `ctx.depth >= MAX_EVAL_DEPTH` and
/// propagates any error or suspension raised by `eval_expr`.
///
/// # Normative References
/// - [DFDL 1.0 §18.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570220) (DFDL Expressions in Properties)
pub(super) fn eval_sir_dynamic_prop(
    sch: &dfdl_sir::semantic::SemanticSchema,
    term_id: dfdl_sir::types::NodeId,
    origin: dfdl_sir::semantic::ExprOrigin,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> DFDLResult<Option<DfdlValue>> {
    let Some(ast) = sch.term_expr_ast(term_id, origin) else {
        return Ok(None);
    };
    let Some(c) = ctx else {
        return Ok(None);
    };
    // Guard against cyclic dynamic property expressions (e.g., encoding referencing `.`).
    if c.depth >= crate::context::MAX_EVAL_DEPTH {
        return Err(DFDLError::sde_static(
            dfdl_types::SdeKind::ExpressionSyntax,
            "Schema Definition Error: Maximum expression evaluation depth exceeded",
        ));
    }
    let mut sub_ctx = c.derive_for_path(current_path).with_current_term(term_id);
    // Prefer lexical namespaces captured at the property declaration site (`defineFormat`, etc.).
    let origin_ns = sch.term_origin_namespaces(term_id, origin);
    if !origin_ns.is_empty() {
        sub_ctx = sub_ctx.with_namespaces(origin_ns);
    } else {
        let term_ns = sch.term_namespaces(term_id);
        if !term_ns.is_empty() {
            sub_ctx = sub_ctx.with_namespaces(term_ns);
        }
    }
    eval_expr(ast, &mut sub_ctx).map(Some)
}

/// Resolves the effective character encoding for `term` under `ctx` and `current_path`.
///
/// Static encodings are returned directly from `SemanticSchema::term_encoding`. When the
/// schema marks `term` with a dynamic `dfdl:encoding` expression, this helper evaluates the
/// SIR property AST via [`eval_sir_dynamic_prop`] and validates the resulting encoding name
/// strictly via `EncodingKind::parse_name`.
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
/// The resolved `EncodingKind`.
///
/// # Errors
///
/// Propagates expression evaluation/depth errors and returns `DFDLErrorKind::SchemaDefinition`
/// when a dynamic `dfdl:encoding` expression evaluates to an unrecognized encoding name.
///
/// # Normative References
///
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (`dfdl:encoding`, `dfdl:byteOrder`)
pub(crate) fn resolve_semantic_term_encoding(
    sch: &dfdl_sir::semantic::SemanticSchema,
    term: &dfdl_sir::semantic::SemanticTerm,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> DFDLResult<dfdl_core::encoding::EncodingKind> {
    // Only evaluate dynamic expressions when framing specifies a runtime `encoding` expression.
    if term.framing.has_dynamic_encoding {
        if let Some(v) = eval_sir_dynamic_prop(
            sch,
            term.id,
            dfdl_sir::semantic::ExprOrigin::DynamicProperty("encoding"),
            ctx,
            current_path,
        )? {
            let s = alloc::format!("{}", v);
            // Reject unrecognized dynamic encoding names with an SDE instead of silently falling back.
            return dfdl_core::encoding::EncodingKind::parse_name(&s).map_err(|_| {
                DFDLError::sde(
                    dfdl_types::SdeKind::InvalidPropertyValue,
                    &alloc::format!(
                        "Schema Definition Error: Unsupported dynamic encoding '{}' on element '{}'",
                        s, term.name.local_name
                    ),
                )
            });
        }
    }
    // Default path for static encodings (or schema-less/ctx-less estimation).
    Ok(*sch.term_encoding(term.id))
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
pub(crate) fn encoded_text_byte_len(
    text: &str,
    enc: &dfdl_core::encoding::EncodingKind,
) -> DFDLResult<usize> {
    // UTF-8 and ASCII wire bytes match `str::len()` directly without allocating an encoded buffer.
    if matches!(
        enc,
        dfdl_core::encoding::EncodingKind::Utf8 | dfdl_core::encoding::EncodingKind::Ascii
    ) {
        return Ok(text.len());
    }
    // Transcode non-ASCII-superset or multi-byte UTF-8 payloads using the typed encoding.
    Ok(dfdl_core::encoding::try_encode_text_string(text, enc)?.len())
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
pub(crate) fn encoded_text_bit_len(
    text: &str,
    enc: &dfdl_core::encoding::EncodingKind,
) -> DFDLResult<usize> {
    // Sub-byte encodings measure by Unicode scalar count * fixed bits per character.
    if let Some(cb) = enc.char_bits() {
        Ok(text.chars().count().saturating_mul(cb))
    } else {
        // Byte-oriented encodings scale byte length by 8 bits/byte.
        Ok(encoded_text_byte_len(text, enc)?.saturating_mul(8))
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
    dfdl_core::properties::entities::validate_dfdl_property_entities_evaluated(
        key, &evaluated,
    )?;
    let decoded = dfdl_core::properties::decode_dfdl_character_entities(&evaluated);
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
/// The escaped representation of `s`, or `s` unchanged when `sch` or an escape scheme is absent.
///
/// # Errors
///
/// Propagates dynamic `escapeCharacter`, `escapeEscapeCharacter`, `encoding`, `terminator`,
/// and `separator` expression errors as well as `escape_text_with_encoding` failures.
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
) -> DFDLResult<String> {
    // Without a semantic schema or an attached escape scheme, no escaping applies.
    let Some(sch) = sch else {
        return Ok(s.to_string());
    };
    let Some(scheme) = sch.term_escape_scheme(term.id) else {
        return Ok(s.to_string());
    };
    // Delegate escape-character evaluation to the shared `eval_escape_char_property` helper,
    // propagating SDEs, depth overflows, and runtime evaluation errors strictly.
    let eval_escape_char = |raw_opt: Option<&str>,
                            ast_opt: Option<&ExprAst>,
                            esc_key: &'static str,
                            allow_empty: bool|
     -> DFDLResult<Option<String>> {
        let Some(raw) = raw_opt else {
            return Ok(None);
        };
        if !dfdl_core::expr::is_expression(raw) {
            let lit = match dfdl_core::expr::PropertySyntax::parse(raw) {
                dfdl_core::expr::PropertySyntax::Literal(l) => l,
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Expression(_) => raw,
            };
            return Ok(Some(String::from(lit)));
        }
        let Some(c) = ctx else {
            return Ok(None);
        };
        if c.depth >= crate::context::MAX_EVAL_DEPTH {
            return Err(DFDLError::sde_static(
                dfdl_types::SdeKind::ExpressionSyntax,
                "Schema Definition Error: Maximum expression evaluation depth exceeded",
            ));
        }
        let mut sub_ctx = c.derive_for_path(current_path).with_current_term(term.id);
        let decoded = eval_escape_char_property(
            raw,
            ast_opt,
            Some(sch),
            Some(term.id),
            esc_key,
            allow_empty,
            &mut sub_ctx,
        )?;
        Ok(Some(decoded))
    };
    // Resolve escape character, escape-escape character, and static block delimiters.
    // Note: `escapeBlockStart` and `escapeBlockEnd` are static strings in `EscapeScheme`.
    let eval_ec = eval_escape_char(
        scheme.escape_character.as_deref(),
        scheme.escape_character_ast.as_deref(),
        "escapeCharacter",
        false,
    )?;
    let eval_eec = eval_escape_char(
        scheme.escape_escape_character.as_deref(),
        scheme.escape_escape_character_ast.as_deref(),
        "escapeEscapeCharacter",
        true,
    )?;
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
         out: &mut Vec<(String, bool)>|
         -> DFDLResult<()> {
            // Select either terminator or separator descriptor depending on caller flag.
            let kind = if is_terminator {
                t.framing.terminator
            } else {
                t.framing.separator
            };
            // Resolve the delimiter string from static table or runtime SIR expression.
            let evaluated = match kind {
                dfdl_sir::semantic::DelimiterKind::None => return Ok(()),
                dfdl_sir::semantic::DelimiterKind::Static(sd_id) => {
                    // Empty static delimiters do not trigger escaping and are skipped.
                    let lit = sch.static_delim(sd_id).map(|sd| sd.raw.as_ref());
                    match lit {
                        Some(v) if !v.is_empty() => v.to_string(),
                        _ => return Ok(()),
                    }
                }
                dfdl_sir::semantic::DelimiterKind::Dynamic => {
                    // Map boolean flag to the SIR `ExprOrigin::DynamicProperty` key.
                    let prop_name = if is_terminator {
                        "terminator"
                    } else {
                        "separator"
                    };
                    let Some(v) = eval_sir_dynamic_prop(
                        sch,
                        t.id,
                        dfdl_sir::semantic::ExprOrigin::DynamicProperty(prop_name),
                        ctx,
                        target_path,
                    )?
                    else {
                        return Ok(());
                    };
                    let s_val = alloc::format!("{}", v);
                    // An empty evaluated delimiter means no delimiter is active.
                    if s_val.is_empty() {
                        return Ok(());
                    }
                    s_val
                }
            };
            // DFDL allows whitespace-separated delimiter alternatives in a single property value.
            for alt in dfdl_kernel::shared::delimiters::split_delimiter_alternatives(&evaluated) {
                if !alt.is_empty() {
                    // Pair each concrete alternative with `t`'s case-sensitivity flag.
                    out.push((alt, t.framing.ignore_case));
                }
            }
            Ok(())
        };
    // Only delimited elements need enclosing delimiter awareness for escapeCharacter/escapeBlock.
    if term.framing.length_kind == dfdl_sir::types::LengthKind::Delimited {
        // Include the element's own terminator and separator alternatives first.
        push_delim_alts_for_term(term, true, current_path, &mut delims)?;
        push_delim_alts_for_term(term, false, current_path, &mut delims)?;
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
                            // Collect both separator and terminator from each enclosing group.
                            push_delim_alts_for_term(g_term, false, &anc_path, &mut delims)?;
                            push_delim_alts_for_term(g_term, true, &anc_path, &mut delims)?;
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
                push_delim_alts_for_term(anc_term, true, &anc_path, &mut delims)?;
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
    let eff_enc = resolve_semantic_term_encoding(sch, term, ctx, current_path)?;
    // Apply escaping under `eff_enc`, propagating any scheme error strictly.
    scheme.escape_text_with_encoding(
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
}

/// Resolves `dfdl:length` in `term.framing.length_units` via SIR under `ctx`.
///
/// When `term.framing.has_dynamic_length` is `true`, evaluates the compiled
/// `ExprOrigin::Length` AST via [`eval_sir_dynamic_prop`] and validates that the result is
/// a non-negative integer fitting in `usize`. When `has_dynamic_length` is `false`, returns
/// `Ok(term.framing.explicit_length)`.
///
/// # Errors
///
/// Propagates expression evaluation/depth errors and returns an expression error if a dynamic
/// length expression evaluates to a negative, fractional, overflowing, or non-numeric value.
///
/// # Normative References
///
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:length` and `dfdl:lengthUnits`)
pub(super) fn resolve_term_length_usize(
    sch: &dfdl_sir::semantic::SemanticSchema,
    term: &dfdl_sir::semantic::SemanticTerm,
    ctx: Option<&ExprContext>,
    current_path: &InfosetPath,
) -> DFDLResult<Option<usize>> {
    // Dynamic `{ ... }` length expressions must be evaluated at runtime via SIR.
    if term.framing.has_dynamic_length {
        let Some(val) = eval_sir_dynamic_prop(
            sch,
            term.id,
            dfdl_sir::semantic::ExprOrigin::Length,
            ctx,
            current_path,
        )?
        else {
            return Ok(None);
        };
        // Accept non-negative integral DfdlValue variants and integral decimal/string forms.
        let parsed = match val {
            DfdlValue::Int(v) if v >= 0 => usize::try_from(v).ok(),
            DfdlValue::Long(v) if v >= 0 => usize::try_from(v).ok(),
            DfdlValue::UnsignedInt(v) => usize::try_from(v).ok(),
            DfdlValue::UnsignedLong(v) => usize::try_from(v).ok(),
            DfdlValue::UnsignedShort(v) => Some(usize::from(v)),
            DfdlValue::UnsignedByte(v) => Some(usize::from(v)),
            DfdlValue::Short(v) if v >= 0 => usize::try_from(v).ok(),
            DfdlValue::Byte(v) if v >= 0 => usize::try_from(v).ok(),
            DfdlValue::Decimal(ref s) => dfdl_core::util::parse_non_neg_integral_decimal(s),
            DfdlValue::String(ref s) => s.trim().parse::<usize>().ok(),
            _ => None,
        };
        match parsed {
            Some(len) => Ok(Some(len)),
            None => Err(DFDLError::expr(
                dfdl_types::ExprKind::ValueOutOfRange,
                &alloc::format!(
                    "Expression Evaluation Error: Dynamic dfdl:length evaluated to invalid length '{}' on element '{}'",
                    val, term.name.local_name
                ),
            )),
        }
    } else {
        // Static `dfdl:length` was pre-parsed onto the term framing record.
        Ok(term.framing.explicit_length)
    }
}

/// Evaluates a dynamic string property AST via SIR when present, otherwise returning `fallback`.
///
/// Propagates depth overflows, expression errors, and unparse suspensions via
/// [`eval_sir_dynamic_prop`] instead of silently falling back to `fallback`.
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
) -> DFDLResult<Option<String>> {
    // Prefer the precompiled SIR expression AST for this property origin when available.
    if let Some(v) = eval_sir_dynamic_prop(sch, term_id, origin, ctx, current_path)? {
        return Ok(Some(alloc::format!("{}", v)));
    }
    // Fall back to the static property string only when no dynamic AST / ctx exists.
    Ok(fallback.map(String::from))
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
