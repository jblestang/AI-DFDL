//! Unit tests for parser-side DFDL delimiter tokenization, property evaluation, and bitstream scanning.
//!
//! # Module Purpose
//!
//! Verifies the full parser delimiter pipeline in `crate::delimiters` and the
//! shared helpers re-exported from `dfdl_kernel::shared::delimiters`:
//! - Leading-brace unescaping and expression classification via `dfdl_core::expr::PropertySyntax`.
//! - Whitespace-separated delimiter alternative splitting (`split_delimiter_alternatives`).
//! - Entity and character-reference tokenization into `DelimToken` values (`parse_single_delim_tokens`).
//! - In-memory string matching (`match_dfdl_string_literal`, `match_dfdl_string_literal_list`,
//!   `match_delim_tokens_against_str`) and DFDL whitespace classification (`is_dfdl_whitespace`).
//! - Bitstream-level delimiter evaluation, matching, longest-match preemption, and cursor rollback
//!   on `ParserEngine` across UTF-8, ISO-8859-1 (`EncodingKind::Iso8859_1`), and sub-byte
//!   (`EncodingKind::Bits`) encodings.
//!
//! # Key Invariants Tested
//!
//! - Only a leading `{{` in a DFDL property value acts as an escape for literal `{`; subsequent
//!   `{{` sequences in the string remain literal characters.
//! - Standalone `%NL;` and `%WSP;` / `%WSP*;` / `%WSP+;` matching an isolated `\r` followed by a
//!   non-`\n` byte must roll back the lookahead byte so subsequent parsing observes the byte intact.
//! - Strict enclosing terminator preemption (`is_in_scope_terminator_longer`) triggers only when
//!   an in-scope delimiter or terminator matches strictly more bits than the local separator.
//! - Trailing-separator probes (`peek_one_or_more_separators_to_group_end`) reject empty delimiters
//!   and mixed non-separator tails.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Expressions in Properties)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Properties for Delimiters)
//! - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimiter Scanning Semantics)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (Nil Value Literal Lists)
//! - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Separated Sequence Properties)
//! - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (Empty Sequences and Trailing Separators)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Expression Language)
//! - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) (DFDL Character Entities)

// Relax strict lints inside unit test harnesses that construct minimal schemas and unwrap fixtures.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use dfdl_core::encoding::EncodingKind;
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_hir::builder::SchemaBuilder;
use dfdl_hir::ir::{ResolvedProperties, TermKind};

/// Verifies DFDL leading-brace escaping rules in `dfdl_core::expr::PropertySyntax::parse`.
///
/// Per DFDL expression syntax, a leading `{{` escapes a literal `{` so the property is not
/// treated as an XPath expression, whereas `{{` appearing anywhere after the start of the
/// property value is preserved verbatim without unescaping.
///
/// # Assertions
///
/// - `"{{ {{ ["` unescapes only the leading `{{` to `"{ {{ ["`.
/// - `"a{{b"` preserves the internal `{{` verbatim as `"a{{b"`.
/// - `"{{"` unescapes to `"{"`, and `"plain"` stays `"plain"`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
#[test]
fn test_unescape_leading_brace_only() {
    // Leading `{{` unescapes to `{`; the second `{{` stays a two-character literal.
    assert_eq!(
        dfdl_core::expr::PropertySyntax::parse("{{ {{ ["),
        dfdl_core::expr::PropertySyntax::Literal("{ {{ [")
    );
    // Embedded `{{` with no leading brace is not unescaped.
    assert_eq!(
        dfdl_core::expr::PropertySyntax::parse("a{{b"),
        dfdl_core::expr::PropertySyntax::Literal("a{{b")
    );
    // Bare `{{` unescapes to a single `{` literal.
    assert_eq!(
        dfdl_core::expr::PropertySyntax::parse("{{"),
        dfdl_core::expr::PropertySyntax::Literal("{")
    );
    // Plain text without braces classifies directly as a borrowed `Literal`.
    assert_eq!(
        dfdl_core::expr::PropertySyntax::parse("plain"),
        dfdl_core::expr::PropertySyntax::Literal("plain")
    );
}

/// Verifies `match_dfdl_string_literal` with repeated `%WSP*;` character-class entities.
///
/// Confirms greedy and zero-length matching of `%WSP*;` (zero or more DFDL whitespace
/// characters) interleaved with literal `'Z'` characters, and ensures non-whitespace
/// characters such as `'0'` cause a full-string mismatch.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
#[test]
fn test_match_dfdl_string_literal_wsp_star() {
    // Single-space matches for both `%WSP*;` slots.
    assert!(match_dfdl_string_literal("Z%WSP*;Z%WSP*;Z", "Z Z Z", false));
    // Zero-character matches for both `%WSP*;` slots.
    assert!(match_dfdl_string_literal("Z%WSP*;Z%WSP*;Z", "ZZZ", false));
    // Multi-character mixed space and horizontal-tab runs match `%WSP*;`.
    assert!(match_dfdl_string_literal(
        "Z%WSP*;Z%WSP*;Z",
        "Z   Z\tZ",
        false
    ));
    // Non-whitespace `'0'` cannot be consumed by `%WSP*;`.
    assert!(!match_dfdl_string_literal(
        "Z%WSP*;Z%WSP*;Z",
        "Z 0 Z",
        false
    ));
}

/// Verifies `match_dfdl_string_literal_list` across whitespace-separated literal alternatives.
///
/// Exercises list-valued DFDL string-literal properties (such as `dfdl:textStandardZeroRep`
/// and `dfdl:nilValue`) where any alternative may contain `%WSP*;` or other DFDL entities.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169)
/// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184)
#[test]
fn test_match_dfdl_string_literal_list() {
    // Two-alternative list combining a plain token and an entity-bearing literal.
    let pattern = "zero Z%WSP*;Z%WSP*;Z";
    // First alternative matches verbatim.
    assert!(match_dfdl_string_literal_list(pattern, "zero", false));
    // Second alternative matches with single spaces in `%WSP*;`.
    assert!(match_dfdl_string_literal_list(pattern, "Z Z Z", false));
    // Second alternative matches with empty `%WSP*;` expansions.
    assert!(match_dfdl_string_literal_list(pattern, "ZZZ", false));
    // Unlisted string is rejected across all alternatives.
    assert!(!match_dfdl_string_literal_list(pattern, "one", false));
}

/// Verifies `split_delimiter_alternatives` on space-, tab-, and newline-separated lists.
///
/// Ensures delimiter lists preserve DFDL `%...;` entities, hex character references, `%%`
/// escapes, and backslashes while omitting empty entries produced by leading, trailing, or
/// repeated whitespace separators.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
#[test]
fn test_split_delimiter_alternatives_comprehensive() {
    // Standard multi-character delimiter alternatives separated by single ASCII spaces.
    let alts1 = split_delimiter_alternatives(":: || : $");
    // Strip the dummy "--" prefix from test fixtures to compare against owned `String` elements.
    assert_eq!(
        alts1,
        alloc::vec!["--::", "--||", "--:", "--$"]
            .iter()
            .map(|s| &s[2..])
            .collect::<alloc::vec::Vec<&str>>()
    );

    // Multi-whitespace padding between tokens plus leading and trailing spaces must yield no empty items.
    let alts2 = split_delimiter_alternatives("   first    second   third   ");
    assert_eq!(alts2, alloc::vec!["first", "second", "third"]);

    // Preserves DFDL character entities and hex character references with internal semicolons.
    let alts3 = split_delimiter_alternatives("foo %SP; bar %#x2C; baz");
    assert_eq!(alts3, alloc::vec!["foo", "%SP;", "bar", "%#x2C;", "baz"]);

    // Tab and LF whitespace separate alternatives while literal backslashes and `%%` stay intact.
    let alts4 = split_delimiter_alternatives("a%%b\tnormal\\\\item\n%SP;");
    assert_eq!(alts4, alloc::vec!["a%%b", r"normal\\item", "%SP;"]);

    // Empty input returns an empty alternatives vector rather than a single empty string.
    let alts5 = split_delimiter_alternatives("");
    assert!(alts5.is_empty());
}

/// Verifies `parse_single_delim_tokens` across all structural entities, escapes, and character references.
///
/// Confirms that structural/whitespace entities map to their dedicated `DelimToken` variants,
/// `%%` and `%,` coalesce with adjacent plain text into `DelimToken::Literal` UTF-8 byte runs,
/// and numeric/raw-byte character references map to `DelimToken::CharRef` and `DelimToken::RawByte`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
#[test]
fn test_parse_single_delim_tokens_all_entities() {
    // All primary DFDL structural, control, empty-string, and whitespace-class entities.
    let line = "%NL;%CR;%LF;%NEL;%LS;%FF;%VT;%SP;%HT;%NUL;%ES;%WSP;%WSP+;%WSP*;";
    let tokens = parse_single_delim_tokens(line).unwrap();
    assert_eq!(
        tokens,
        alloc::vec![
            DelimToken::NL,
            DelimToken::CR,
            DelimToken::LF,
            DelimToken::NEL,
            DelimToken::LS,
            DelimToken::FF,
            DelimToken::VT,
            DelimToken::SP,
            DelimToken::HT,
            DelimToken::NUL,
            DelimToken::ES,
            DelimToken::WSP,
            DelimToken::WSPPlus,
            DelimToken::WSPStar,
        ]
    );

    // Escaped percent (`%%`) coalesces with literal `",text"` into one `Literal`;
    // invalid `%,` and `%#d...;` entities are rejected per DFDL 1.0 §6.3.1.
    let esc_tokens = parse_single_delim_tokens("%%,text").unwrap();
    assert_eq!(
        esc_tokens,
        alloc::vec![DelimToken::Literal(b"%,text".to_vec())]
    );
    assert!(parse_single_delim_tokens("%%%,text").is_err());

    // Character references: hex (`%#x20;`), raw byte (`%#r0D;`), decimal (`%#65;`, `%#66;`).
    let cr_tokens = parse_single_delim_tokens("%#x20;%#r0D;%#65;%#66;").unwrap();
    assert_eq!(
        cr_tokens,
        alloc::vec![
            DelimToken::CharRef(0x20),
            DelimToken::RawByte(0x0D),
            DelimToken::CharRef(65),
            DelimToken::CharRef(66),
        ]
    );
    assert!(parse_single_delim_tokens("%#d65;").is_err());

    // Surrounding literal spans flush cleanly before and after an embedded `%SP;` token.
    let mixed = parse_single_delim_tokens("PREFIX_%SP;_SUFFIX").unwrap();
    assert_eq!(
        mixed,
        alloc::vec![
            DelimToken::Literal(b"PREFIX_".to_vec()),
            DelimToken::SP,
            DelimToken::Literal(b"_SUFFIX".to_vec()),
        ]
    );
}

/// Verifies that `parse_single_delim_tokens` rejects malformed DFDL entities and dangling `%`.
///
/// Ensures invalid syntax fails with `DFDLErrorKind::SchemaDefinition` rather than silently
/// treating malformed entity references as literal text.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
#[test]
fn test_parse_single_delim_tokens_error_paths() {
    // Unterminated entity lacking a closing semicolon.
    assert!(parse_single_delim_tokens("%NL").is_err());

    // Unrecognized named DFDL entity.
    assert!(parse_single_delim_tokens("%UNKNOWN_ENTITY;").is_err());

    // Non-hexadecimal digits in `%#x...;` character reference.
    assert!(parse_single_delim_tokens("%#xZZ;").is_err());

    // Negative sign inside decimal `%#d...;` character reference.
    assert!(parse_single_delim_tokens("%#d-1;").is_err());

    // Bare unescaped `%` embedded between plain text segments.
    assert!(parse_single_delim_tokens("abc%def").is_err());
}

/// Verifies `match_delim_tokens_against_str` across all `DelimToken` variants and case modes.
///
/// Covers exact and case-insensitive `Literal` and `CharRef` matching, all four `%NL;` newline
/// forms (`\r\n`, `\n`, `\r`, `\u{0085}`), single-character control entities, zero-width `%ES;`,
/// single `%WSP;`, and greedy/backtracking `%WSP+;` and `%WSP*;` whitespace spans.
///
/// # Edge Cases
///
/// - Prefix-only input (`"Hell"` against `"Hello"`) must fail because `match_delim_tokens_against_str`
///   requires full consumption of `s` (`require_full = true`).
/// - `%CR;` and `%LF;` must remain strictly distinct (`"\r"` vs `"\n"`).
/// - `%WSP+;` must reject zero whitespace characters while `%WSP*;` accepts zero or more.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
#[test]
fn test_match_delim_tokens_against_str_variants() {
    // Literal token matching: exact match, case-sensitive mismatch, case-folded match, and prefix truncation rejection.
    let lit_token = [DelimToken::Literal(b"Hello".to_vec())];
    assert!(match_delim_tokens_against_str(&lit_token, "Hello", false));
    assert!(!match_delim_tokens_against_str(&lit_token, "hello", false));
    assert!(match_delim_tokens_against_str(&lit_token, "hello", true));
    assert!(!match_delim_tokens_against_str(&lit_token, "Hell", false));

    // `%NL;` matches CRLF (`\r\n`), LF (`\n`), CR (`\r`), and Unicode NEL (`\u{0085}`).
    let nl_token = [DelimToken::NL];
    assert!(match_delim_tokens_against_str(&nl_token, "\r\n", false));
    assert!(match_delim_tokens_against_str(&nl_token, "\n", false));
    assert!(match_delim_tokens_against_str(&nl_token, "\r", false));
    assert!(match_delim_tokens_against_str(&nl_token, "\u{0085}", false));
    assert!(!match_delim_tokens_against_str(&nl_token, "x", false));

    // Individual control and separator character entities must match only their exact codepoints.
    assert!(match_delim_tokens_against_str(
        &[DelimToken::CR],
        "\r",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::CR],
        "\n",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::LF],
        "\n",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::LF],
        "\r",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::NEL],
        "\u{0085}",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::LS],
        "\u{2028}",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::FF],
        "\u{000C}",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::VT],
        "\u{000B}",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::SP],
        " ",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::HT],
        "\t",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::NUL],
        "\0",
        false
    ));

    // Empty-string entity (`%ES;`) consumes zero characters before matching the trailing literal.
    let es_tokens = [DelimToken::ES, DelimToken::Literal(b"abc".to_vec())];
    assert!(match_delim_tokens_against_str(&es_tokens, "abc", false));

    // Numeric character reference (`U+0041` `'A'`) respects `ignore_case`.
    let cr_tok = [DelimToken::CharRef(0x41)]; // 'A'
    assert!(match_delim_tokens_against_str(&cr_tok, "A", false));
    assert!(match_delim_tokens_against_str(&cr_tok, "a", true));
    assert!(!match_delim_tokens_against_str(&cr_tok, "B", false));

    // `%WSP;` matches exactly one DFDL whitespace character and rejects multi-character non-whitespace.
    let wsp_tok = [DelimToken::WSP];
    assert!(match_delim_tokens_against_str(&wsp_tok, " ", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\t", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\n", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\r", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\u{0085}", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\u{00A0}", false));
    assert!(!match_delim_tokens_against_str(&wsp_tok, "abc", false));

    // `%WSP+;` requires at least one DFDL whitespace character before `"end"`.
    let wsp_plus_tok = [DelimToken::WSPPlus, DelimToken::Literal(b"end".to_vec())];
    assert!(match_delim_tokens_against_str(
        &wsp_plus_tok,
        "   end",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &wsp_plus_tok,
        " \t\n end",
        false
    ));
    assert!(!match_delim_tokens_against_str(&wsp_plus_tok, "end", false));

    // `%WSP*;` permits zero or more DFDL whitespace characters before `"end"`.
    let wsp_star_tok = [DelimToken::WSPStar, DelimToken::Literal(b"end".to_vec())];
    assert!(match_delim_tokens_against_str(&wsp_star_tok, "end", false));
    assert!(match_delim_tokens_against_str(
        &wsp_star_tok,
        "   end",
        false
    ));
}

/// Verifies `is_dfdl_whitespace` against the DFDL §6.3.1.2 Table 2 whitespace character set.
///
/// Tests ASCII control/space whitespace, Unicode NEL (`U+0085`), NBSP (`U+00A0`), Mongolian
/// vowel separator (`U+180E`), and En quad (`U+2000`), while rejecting letters, digits, NUL,
/// and the UTF-8 BOM (`U+FEFF`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
#[test]
fn test_is_dfdl_whitespace_all() {
    // Valid whitespace per DFDL §6.3.1.2 Table 2.
    assert!(is_dfdl_whitespace(' '));
    assert!(is_dfdl_whitespace('\t'));
    assert!(is_dfdl_whitespace('\n'));
    assert!(is_dfdl_whitespace('\r'));
    assert!(is_dfdl_whitespace('\u{0085}')); // NEL
    assert!(is_dfdl_whitespace('\u{00A0}')); // Non-breaking space
    assert!(is_dfdl_whitespace('\u{180E}')); // Mongolian vowel separator (Table 2)
    assert!(is_dfdl_whitespace('\u{2000}')); // En quad (Table 2)

    // Non-whitespace characters including NUL and BOM (`U+FEFF`) must return `false`.
    assert!(!is_dfdl_whitespace('a'));
    assert!(!is_dfdl_whitespace('0'));
    assert!(!is_dfdl_whitespace('\0'));
    assert!(!is_dfdl_whitespace('\u{FEFF}'));
}

/// Exercises `ParserEngine` delimiter property evaluation, bitstream token scanning,
/// encoding-specific matching, cursor rollback, and in-scope delimiter probing.
///
/// Covers:
/// - `evaluate_delimiter_str` and `evaluate_property_str_at_with_namespaces` for literals,
///   `{{`-escaped braces, and `{ expr }` XPath expressions returning strings or integers.
/// - `match_single_delim_tokens_with_case` across UTF-8, `EncodingKind::Iso8859_1`, and
///   sub-byte `EncodingKind::Bits` streams.
/// - Multi-byte UTF-8 `%NL;`, `%NEL;`, and `CharRef` match/mismatch/EOF branches.
/// - Isolated `\r` rollback when `%NL;`, `%WSP;`, `%WSP*;`, or `%WSP+;` precedes a non-`\n` byte.
/// - `match_literal_delimiter`, `peek_literal_delimiter`, `peek_delimiter_match_length`,
///   `is_in_scope_terminator_longer`, `peek_any_in_scope_delimiter`, and
///   `peek_one_or_more_separators_to_group_end`.
/// - Edge cases for `match_dfdl_string_literal`, `match_delim_tokens_against_str`,
///   `parse_single_delim_tokens`, and `PropertySyntax::parse`.
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073)
/// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149)
/// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152)
/// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
#[test]
fn test_evaluate_property_str_at_expressions_and_literals() {
    // Build a minimal single-element `xs:string` semantic schema to host `ParserEngine`.
    // Required fields: `min_occurs = 1`, `max_occurs = Some(1)`, non-nillable, no default value.
    let mut builder = SchemaBuilder::new();
    let root_elem = dfdl_hir::ir::CompiledElement {
        name: dfdl_core::types::QName::local("root"),
        type_ir: dfdl_hir::ir::CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    // Register the root element term with default DFDL properties and finalize semantic IR.
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(root_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    // Construct a parser engine backed by a small MSB-first, big-endian byte source (`"test"`).
    let source = SliceByteSource::new(b"test");
    let mut reader = BitReader::new(
        source,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut engine = ParserEngine::new(&schema, &mut reader);

    // Empty `InfosetBuilder` suffices for literal properties and constant XPath expressions.
    let info_builder = InfosetBuilder::new();

    // Plain literal property returns unchanged.
    let res1 = engine.evaluate_delimiter_str(";", &info_builder).unwrap();
    assert_eq!(res1, ";");

    // Leading `{{` escapes a literal `{` without triggering expression evaluation.
    let res2 = engine
        .evaluate_delimiter_str("{{bracket", &info_builder)
        .unwrap();
    assert_eq!(res2, "{bracket");

    // Dynamic XPath string expression evaluates to its inner string value.
    let res3 = engine
        .evaluate_delimiter_str("{ 'delim_val' }", &info_builder)
        .unwrap();
    assert_eq!(res3, "delim_val");

    // Dynamic XPath numeric expression is coerced via `Display` to its decimal string form.
    let res4 = engine
        .evaluate_delimiter_str("{ 40 + 2 }", &info_builder)
        .unwrap();
    assert_eq!(res4, "42");

    // Local helper: construct a fresh UTF-8 `ParserEngine` over `bytes` and match `tokens` case-sensitively.
    // `ParserEngine::new` defaults `delim_encoding` to UTF-8 and `delim_ignore_case` to `false`.
    let test_delim = |bytes: &[u8], tokens: &[DelimToken]| -> DFDLResult<()> {
        let src = SliceByteSource::new(bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng = ParserEngine::new(&schema, &mut r);
        eng.match_single_delim_tokens_with_case(tokens, false)
    };

    // UTF-8 NEL (`U+0085` -> `0xC2 0x85`): valid two-byte sequence, invalid trail byte, and truncated EOF.
    assert!(test_delim(b"\xC2\x85", &[DelimToken::NL]).is_ok());
    assert!(test_delim(b"\xC2\x00", &[DelimToken::NL]).is_err());
    assert!(test_delim(b"\xC2", &[DelimToken::NL]).is_err());

    // UTF-8 LS (`U+2028` -> `0xE2 0x80 0xA8`): valid three-byte sequence, invalid trail byte, and truncated EOF.
    assert!(test_delim(b"\xE2\x80\xA8", &[DelimToken::NL]).is_ok());
    assert!(test_delim(b"\xE2\x80\x00", &[DelimToken::NL]).is_err());
    assert!(test_delim(b"\xE2\x80", &[DelimToken::NL]).is_err());

    // `%WSP+;` matches isolated `\r` when followed by non-LF `'X'`.
    assert!(test_delim(b"\rX", &[DelimToken::WSPPlus]).is_ok());

    // `%WSP*;` matches isolated `\r` when followed by non-LF `'X'`.
    assert!(test_delim(b"\rX", &[DelimToken::WSPStar]).is_ok());

    // Verify interleaved literal `'X'` bytes flush around every DFDL control/whitespace entity.
    let complex_delims = parse_single_delim_tokens(
        "X%LF;X%NEL;X%LS;X%FF;X%VT;X%SP;X%HT;X%NUL;X%ES;X%WSP*;X%WSP+;X%WSP;",
    )
    .unwrap();
    assert!(complex_delims.len() >= 12);

    // Control tokens (`CR`, `LF`, `NEL`) must reject both non-matching bytes and empty input at EOF.
    assert!(test_delim(b"X", &[DelimToken::CR]).is_err());
    assert!(test_delim(b"", &[DelimToken::CR]).is_err());
    assert!(test_delim(b"X", &[DelimToken::LF]).is_err());
    assert!(test_delim(b"", &[DelimToken::LF]).is_err());
    assert!(test_delim(b"X", &[DelimToken::NEL]).is_err());
    assert!(test_delim(b"", &[DelimToken::NEL]).is_err());

    // Sub-byte delimiter matching with `EncodingKind::Bits`: `'0'`/`'1'` bits map to 1-bit patterns.
    let test_sub_delim =
        |bytes: &[u8], tokens: &[DelimToken], ignore_case: bool| -> DFDLResult<()> {
            let src = SliceByteSource::new(bytes);
            let mut r =
                BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
            let mut eng = ParserEngine::new(&schema, &mut r);
            eng.delim_scope.encoding = EncodingKind::Bits;
            eng.match_single_delim_tokens_with_case(tokens, ignore_case)
        };
    // MSB `0` matches literal `'0'` even with `ignore_case = true`; MSB `1` and empty slice fail.
    assert!(test_sub_delim(
        &[0b00000000],
        &[DelimToken::Literal(alloc::vec![b'0'])],
        true
    )
    .is_ok());
    assert!(test_sub_delim(
        &[0b10000000],
        &[DelimToken::Literal(alloc::vec![b'0'])],
        false
    )
    .is_err());
    assert!(test_sub_delim(&[], &[DelimToken::Literal(alloc::vec![b'0'])], false).is_err());

    // Preceding literal text flushes into `DelimToken::Literal` before `CharRef(65)`; invalid `%#notnum;` errors.
    let parsed_char_ref = parse_single_delim_tokens("prefix%#65;").unwrap();
    assert_eq!(parsed_char_ref.len(), 2);
    assert!(matches!(parsed_char_ref[0], DelimToken::Literal(_)));
    assert!(matches!(parsed_char_ref[1], DelimToken::CharRef(65)));

    assert!(parse_single_delim_tokens("%#notnum;").is_err());

    // `%NL;` consumes bare `\r` and rolls back the peeked `'X'` byte.
    assert!(test_delim(b"\rX", &[DelimToken::NL]).is_ok());

    // `%NEL;` rejects a `0xC2` lead byte followed by `'X'` or immediate EOF under UTF-8.
    assert!(test_delim(b"\xC2X", &[DelimToken::NEL]).is_err());
    assert!(test_delim(b"\xC2", &[DelimToken::NEL]).is_err());

    // Single-byte control and whitespace entities (`FF`, `VT`, `SP`, `HT`) match exact ASCII bytes only.
    // Form feed (`%FF;` = `0x0C`).
    assert!(test_delim(&[0x0C], &[DelimToken::FF]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::FF]).is_err());
    // Vertical tab (`%VT;` = `0x0B`).
    assert!(test_delim(&[0x0B], &[DelimToken::VT]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::VT]).is_err());
    // ASCII space (`%SP;` = `0x20`).
    assert!(test_delim(b" ", &[DelimToken::SP]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::SP]).is_err());
    // Horizontal tab (`%HT;` = `0x09`).
    assert!(test_delim(b"\t", &[DelimToken::HT]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::HT]).is_err());

    // Local helper configured with `EncodingKind::Iso8859_1` for single-byte Latin-1 matching.
    let test_iso_delim = |bytes: &[u8], tokens: &[DelimToken]| -> DFDLResult<()> {
        let src = SliceByteSource::new(bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng = ParserEngine::new(&schema, &mut r);
        eng.delim_scope.encoding = EncodingKind::Iso8859_1;
        eng.match_single_delim_tokens_with_case(tokens, false)
    };
    // UTF-8 literal `0xC3 0xA9` (`'é'`) transcodes to single ISO-8859-1 byte `0xE9` when matching.
    assert!(test_iso_delim(&[0xE9], &[DelimToken::Literal(alloc::vec![0xC3, 0xA9])]).is_ok());

    // `%NUL;` matches `0x00` and rejects non-zero bytes or EOF.
    assert!(test_delim(&[0x00], &[DelimToken::NUL]).is_ok());
    assert!(test_delim(&[0x01], &[DelimToken::NUL]).is_err());
    assert!(test_delim(&[], &[DelimToken::NUL]).is_err());

    // `%WSP;` accepts single ASCII whitespace, Latin-1/UTF-8 NEL, CRLF as one newline unit, or isolated CR.
    assert!(test_delim(b" ", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\t", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\n", &[DelimToken::WSP]).is_ok());
    // Under ISO-8859-1, NEL (`U+0085`) is encoded as the single C1 control byte `0x85`.
    assert!(test_iso_delim(&[0x85], &[DelimToken::WSP]).is_ok());
    // Under UTF-8, NEL (`U+0085`) requires the two-byte sequence `0xC2 0x85`.
    assert!(test_delim(&[0xC2, 0x85], &[DelimToken::WSP]).is_ok());
    // CRLF is treated as a single newline whitespace unit by `%WSP;`.
    assert!(test_delim(b"\r\n", &[DelimToken::WSP]).is_ok());
    // Isolated CR followed by non-LF `'X'` matches `%WSP;` without consuming `'X'`.
    assert!(test_delim(b"\rX", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::WSP]).is_err());

    // `%WSP*;` and `%WSP+;` consume mixed whitespace runs and stop cleanly before `'X'`.
    assert!(test_delim(b" \t\n\r\nX", &[DelimToken::WSPStar]).is_ok());
    assert!(test_delim(b"\rX", &[DelimToken::WSPStar]).is_ok());
    assert!(test_delim(b" \rX", &[DelimToken::WSPPlus]).is_ok());
    assert!(test_delim(b"\r\nX", &[DelimToken::WSPPlus]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::WSPPlus]).is_err());

    // Multi-byte UTF-8 `CharRef(0x20AC)` (`'€'`) matches `0xE2 0x82 0xAC` and rejects truncated or altered bytes.
    assert!(test_delim(&[0xE2, 0x82, 0xAC], &[DelimToken::CharRef(0x20AC)]).is_ok());
    assert!(test_delim(&[0xE2, 0x82], &[DelimToken::CharRef(0x20AC)]).is_err());
    assert!(test_delim(&[0xE2, 0x82, 0x00], &[DelimToken::CharRef(0x20AC)]).is_err());

    // Re-verify UTF-8 LS and NEL error handling in `%NL;` dispatch.
    assert!(test_delim(&[0xE2, 0x80, 0xA8], &[DelimToken::NL]).is_ok());
    assert!(test_delim(&[0xE2, 0x80, 0x00], &[DelimToken::NL]).is_err());
    assert!(test_delim(&[0xE2, 0x80], &[DelimToken::NL]).is_err());
    assert!(test_delim(&[0xC2, 0x85], &[DelimToken::NL]).is_ok());
    assert!(test_delim(&[0xC2, 0x00], &[DelimToken::NL]).is_err());
    assert!(test_delim(&[0xC2], &[DelimToken::NL]).is_err());

    // `match_literal_delimiter` treats empty or whitespace-only delimiter specs as no-op (`Ok(())`).
    let src_empty = SliceByteSource::new(b"");
    let mut r_empty = BitReader::new(
        src_empty,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_empty = ParserEngine::new(&schema, &mut r_empty);
    assert!(eng_empty.match_literal_delimiter("").is_ok());
    assert!(eng_empty.match_literal_delimiter("   ").is_ok());

    // `%NEL;` accepts `0xC2 0x85` in UTF-8 and single-byte `0x85` in ISO-8859-1, rejecting bare `0x85` in UTF-8.
    assert!(test_delim(&[0xC2, 0x85], &[DelimToken::NEL]).is_ok());
    // Invalid UTF-8 continuation byte `0x00` after `0xC2` fails `%NEL;`.
    assert!(test_delim(&[0xC2, 0x00], &[DelimToken::NEL]).is_err());
    // Truncated UTF-8 lead byte `0xC2` at EOF fails `%NEL;`.
    assert!(test_delim(&[0xC2], &[DelimToken::NEL]).is_err());
    // Single-byte `0x85` is valid NEL under ISO-8859-1, but invalid as a standalone byte in UTF-8.
    assert!(test_iso_delim(&[0x85], &[DelimToken::NEL]).is_ok());
    assert!(test_delim(&[0x85], &[DelimToken::NEL]).is_err());

    // `%HT;` fails cleanly on an empty bitstream.
    assert!(test_delim(&[], &[DelimToken::HT]).is_err());

    // Empty delimiter specifications must never report a peek match or bit length.
    assert!(!eng_empty.peek_literal_delimiter(""));
    assert_eq!(eng_empty.peek_delimiter_match_length(""), None);

    // Populate `in_scope_delimiters` ("LONG", 32 bits) and `in_scope_terminators` ("LONGTERMINATOR", 112 bits)
    // to test longest-match preemption against a 16-bit local separator.
    let src_long = SliceByteSource::new(b"LONGTERMINATOR");
    let mut r_long = BitReader::new(
        src_long,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_long = ParserEngine::new(&schema, &mut r_long);
    eng_long
        .delim_scope
        .in_scope_delimiters
        .push(dfdl_sir::common::InScopeDelimiter::new(
            "LONG".into(),
            false,
            EncodingKind::Utf8,
        ));
    eng_long
        .delim_scope
        .in_scope_terminators
        .push(dfdl_sir::common::InScopeDelimiter::new(
            "LONGTERMINATOR".into(),
            false,
            EncodingKind::Utf8,
        ));
    // 32 bits > 16 bits, so an in-scope delimiter/terminator is strictly longer.
    assert!(eng_long.is_in_scope_terminator_longer(16));

    // Probe `peek_one_or_more_separators_to_group_end` for empty delimiter, pure separator tail, and non-separator tail.
    let src_seps = SliceByteSource::new(b",,,");
    let mut r_seps = BitReader::new(
        src_seps,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_seps = ParserEngine::new(&schema, &mut r_seps);
    // Empty separator string always returns `false`; `",,,"` to EOF with `","` returns `true`.
    assert_eq!(
        eng_seps.peek_one_or_more_separators_to_group_end(""),
        Ok(false)
    );
    assert_eq!(
        eng_seps.peek_one_or_more_separators_to_group_end(","),
        Ok(true)
    );
    // Trailing non-separator `'X'` after `",,"` causes the probe to roll back and return `false`.
    let src_bad = SliceByteSource::new(b",,X");
    let mut r_bad = BitReader::new(
        src_bad,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_bad = ParserEngine::new(&schema, &mut r_bad);
    assert_eq!(
        eng_bad.peek_one_or_more_separators_to_group_end(","),
        Ok(false)
    );

    // Confirm `peek_any_in_scope_delimiter` detects `"LONG"` at the start of `"LONGTERMINATOR"`.
    assert!(eng_long.peek_any_in_scope_delimiter());

    // Ethiopic `U+1234` (`0xE1 0x88 0xB4`) exercises general non-ASCII `CharRef` UTF-8 matching and failures.
    assert!(test_delim(&[0xE1, 0x88, 0xB4], &[DelimToken::CharRef(0x1234)]).is_ok());
    assert!(test_delim(&[0xE1, 0x00], &[DelimToken::CharRef(0x1234)]).is_err());
    assert!(test_delim(&[], &[DelimToken::CharRef(0x1234)]).is_err());

    // Isolated `\r` followed by `'X'` succeeds across `WSP`, `WSPStar`, and `WSPPlus`.
    assert!(test_delim(b"\rX", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\rX", &[DelimToken::WSPStar]).is_ok());
    assert!(test_delim(b"\rX", &[DelimToken::WSPPlus]).is_ok());

    // Fallback path in `match_dfdl_string_literal`: unrecognized `%INVALID_ENTITY;` fails token
    // parsing and falls back to `decode_dfdl_character_entities` + literal string equality.
    assert!(match_dfdl_string_literal(
        "%INVALID_ENTITY;",
        "%INVALID_ENTITY;",
        false
    ));
    // Case-insensitive fallback compares folded forms via `eq_unicode_ignore_case`.
    assert!(match_dfdl_string_literal(
        "%INVALID_ENTITY;",
        "%invalid_entity;",
        true
    ));
    assert!(!match_dfdl_string_literal(
        "%INVALID_ENTITY;",
        "other",
        false
    ));
    // Exact length mismatch (`"literal"` vs `"lit"`) must return `false`.
    assert!(!match_dfdl_string_literal("literal", "lit", false));

    // Edge cases for `match_delim_tokens_against_str`:
    // - Non-UTF-8 `Literal` bytes (`0xFF, 0xFF`) fail UTF-8 conversion and return `false`.
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::Literal(alloc::vec![0xFF, 0xFF])],
        "test",
        false
    ));
    // - Empty `Literal` vector consumes zero bytes and allows subsequent `SP` to match `" "`.
    assert!(match_delim_tokens_against_str(
        &[DelimToken::Literal(alloc::vec![]), DelimToken::SP],
        " ",
        false
    ));
    // - Surrogate `CharRef(0xD800)` fails `char::from_u32` and returns `false`.
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::CharRef(0xD800)],
        "a",
        false
    ));
    // - Empty input string cannot satisfy a `CharRef` token (`'a'`).
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::CharRef(0x61)],
        "",
        false
    ));
    // - Control/separator tokens (`NEL`, `LS`, `FF`, `VT`, `CR`, `HT`, `NUL`) reject plain ASCII `'a'`.
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::NEL],
        "a",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::LS],
        "a",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::FF],
        "a",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::VT],
        "a",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::CR],
        "a",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::HT],
        "a",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::NUL],
        "a",
        false
    ));

    // When `sep_match_len` (200 bits) exceeds all in-scope matches (max 112 bits), preemption is `false`.
    assert!(!eng_long.is_in_scope_terminator_longer(200));

    // Additional malformed entity checks: unknown named entity and lone trailing `%`.
    assert!(parse_single_delim_tokens("%unknown_entity;").is_err());
    assert!(parse_single_delim_tokens("%").is_err());

    // Direct `evaluate_property_str_at_with_namespaces` check with `elem_name = None` and `namespaces = None`.
    let builder = InfosetBuilder::new();
    assert_eq!(
        eng_long
            .evaluate_property_str_at_with_namespaces("literal", &builder, None, None)
            .unwrap(),
        "literal"
    );
    assert_eq!(
        eng_long
            .evaluate_property_str_at_with_namespaces("{ 'dynamic_delim' }", &builder, None, None)
            .unwrap(),
        "dynamic_delim"
    );

    // Multi-token string matching (`NL`/`WSP`/`WSPStar`/`WSPPlus` followed by `SP`) and mismatch backtracking.
    // `%NL;%SP;` consumes both CRLF (`"\r\n"`) and bare LF (`"\n"`) followed by space.
    assert!(match_delim_tokens_against_str(
        &[DelimToken::NL, DelimToken::SP],
        "\r\n ",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::NL, DelimToken::SP],
        "\n ",
        false
    ));
    // `%WSP;%SP;` matches two spaces: the first consumed by `WSP`, the second by `SP`.
    assert!(match_delim_tokens_against_str(
        &[DelimToken::WSP, DelimToken::SP],
        "  ",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::WSP],
        "",
        false
    ));
    // `%WSP*;%SP;` backtracks `WSPStar` from greedy 1/3 spaces to 0/2 spaces so trailing `SP` succeeds.
    assert!(match_delim_tokens_against_str(
        &[DelimToken::WSPStar, DelimToken::SP],
        " ",
        false
    ));
    assert!(match_delim_tokens_against_str(
        &[DelimToken::WSPStar, DelimToken::SP],
        "   ",
        false
    ));
    // `%WSP+;%SP;` consumes `'\t'` with `WSPPlus` and `' '` with `SP`; empty input fails `WSPPlus`.
    assert!(match_delim_tokens_against_str(
        &[DelimToken::WSPPlus, DelimToken::SP],
        "\t ",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::WSPPlus],
        "",
        false
    ));
    // Trailing `'X'` prevents full-string match even after `WSPPlus`, `WSPStar`, or `NL` consumes its prefix.
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::WSPPlus, DelimToken::SP],
        "  X",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::WSPStar, DelimToken::SP],
        "  X",
        false
    ));
    assert!(!match_delim_tokens_against_str(
        &[DelimToken::NL, DelimToken::SP],
        "\r\nX",
        false
    ));

    // Whitespace-only delimiters produce `None` on peek and no-op `Ok(())` on match; invalid entities yield `None`.
    assert_eq!(eng_long.peek_delimiter_match_length("   "), None);
    assert!(eng_long.match_literal_delimiter("   ").is_ok());
    assert_eq!(eng_long.peek_delimiter_match_length("%invalid_alt;"), None);

    // Verify CRLF consumption in `%WSP;` and exact bit-position rollback of `'X'` after `\r` in `%WSP*;` / `%WSP+;`.
    let crlf_bytes = b"\r\nREST";
    let src_crlf = SliceByteSource::new(crlf_bytes);
    let mut r_crlf = BitReader::new(
        src_crlf,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_crlf = ParserEngine::new(&schema, &mut r_crlf);
    assert!(eng_crlf
        .match_single_delim_tokens_with_case(&[DelimToken::WSP], false)
        .is_ok());

    let cr_only_bytes = b"\rX";
    let src_cr = SliceByteSource::new(cr_only_bytes);
    let mut r_cr = BitReader::new(
        src_cr,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
    assert!(eng_cr
        .match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false)
        .is_ok());
    // Reader must sit directly on `'X'` after rolling back the non-LF lookahead from `\r`.
    assert_eq!(eng_cr.reader.read_bits(8).unwrap() as u8, b'X');

    let cr_plus_bytes = b"\rX";
    let src_cr_plus = SliceByteSource::new(cr_plus_bytes);
    let mut r_cr_plus = BitReader::new(
        src_cr_plus,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_cr_plus = ParserEngine::new(&schema, &mut r_cr_plus);
    assert!(eng_cr_plus
        .match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false)
        .is_ok());
    // Same cursor invariant: `'X'` remains unread after `%WSP+;` matches isolated `\r`.
    assert_eq!(eng_cr_plus.reader.read_bits(8).unwrap() as u8, b'X');

    // Verify `%NL;` consumes only `\r` and leaves `'X'` unread on the bitstream.
    let cr_nl_bytes = b"\rX";
    let src_cr_nl = SliceByteSource::new(cr_nl_bytes);
    let mut r_cr_nl = BitReader::new(
        src_cr_nl,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_cr_nl = ParserEngine::new(&schema, &mut r_cr_nl);
    assert!(eng_cr_nl
        .match_single_delim_tokens_with_case(&[DelimToken::NL], false)
        .is_ok());
    // Next 8 bits on the cursor must equal `b'X'`.
    assert_eq!(eng_cr_nl.reader.read_bits(8).unwrap() as u8, b'X');

    // Verify `%WSP;` consumes only `\r` and leaves `'X'` unread on the bitstream.
    let cr_wsp_bytes = b"\rX";
    let src_cr_wsp = SliceByteSource::new(cr_wsp_bytes);
    let mut r_cr_wsp = BitReader::new(
        src_cr_wsp,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_cr_wsp = ParserEngine::new(&schema, &mut r_cr_wsp);
    assert!(eng_cr_wsp
        .match_single_delim_tokens_with_case(&[DelimToken::WSP], false)
        .is_ok());
    // Next 8 bits on the cursor must equal `b'X'`.
    assert_eq!(eng_cr_wsp.reader.read_bits(8).unwrap() as u8, b'X');

    // Multi-byte UTF-8 `CharRef(0x20AC)` (`'€'`) constructed from `&str::as_bytes()` succeeds.
    let euro_bytes = "\u{20AC}".as_bytes(); // 0xE2, 0x82, 0xAC
    let src_euro = SliceByteSource::new(euro_bytes);
    let mut r_euro = BitReader::new(
        src_euro,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_euro = ParserEngine::new(&schema, &mut r_euro);
    assert!(eng_euro
        .match_single_delim_tokens_with_case(&[DelimToken::CharRef(0x20AC)], false)
        .is_ok());

    // Corrupted third UTF-8 byte (`0x00` instead of `0xAC`) fails `CharRef(0x20AC)`.
    let euro_bad_bytes = b"\xE2\x82\x00";
    let src_euro_bad = SliceByteSource::new(euro_bad_bytes);
    let mut r_euro_bad = BitReader::new(
        src_euro_bad,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_euro_bad = ParserEngine::new(&schema, &mut r_euro_bad);
    assert!(eng_euro_bad
        .match_single_delim_tokens_with_case(&[DelimToken::CharRef(0x20AC)], false)
        .is_err());

    // Surrogate code point `0xD800` fails immediately because `char::from_u32(0xD800)` is `None`.
    let empty_bytes = b"";
    let src_empty = SliceByteSource::new(empty_bytes);
    let mut r_empty = BitReader::new(
        src_empty,
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut eng_empty = ParserEngine::new(&schema, &mut r_empty);
    assert!(eng_empty
        .match_single_delim_tokens_with_case(&[DelimToken::CharRef(0xD800)], false)
        .is_err());

    // Exhaustive malformed entity syntax checks in `parse_single_delim_tokens`:
    // non-numeric `%#...;`, `u32` overflow, invalid hex digits, unknown entity name, and truncated `%#`/`%`.
    assert!(parse_single_delim_tokens("%#invalid;").is_err());
    assert!(parse_single_delim_tokens("%#99999999999999999999999999999999999999999999;").is_err());
    assert!(parse_single_delim_tokens("%#xZZ;").is_err());
    assert!(parse_single_delim_tokens("%not_a_dfdl_entity;").is_err());
    assert!(parse_single_delim_tokens("%#").is_err());
    assert!(parse_single_delim_tokens("%").is_err());

    // `PropertySyntax::parse` distinguishes escaped `{{`, unterminated `{...`, and plain literals.
    // Escaped `{{` yields `Literal("{escaped")`.
    assert_eq!(
        dfdl_core::expr::PropertySyntax::parse("{{escaped"),
        dfdl_core::expr::PropertySyntax::Literal("{escaped")
    );
    // Unclosed `{` classifies as `UnterminatedExpression` preserving raw text for error reporting.
    assert_eq!(
        dfdl_core::expr::PropertySyntax::parse("{unescaped"),
        dfdl_core::expr::PropertySyntax::UnterminatedExpression("{unescaped")
    );
    // Plain text yields `Literal("literal")`.
    assert_eq!(
        dfdl_core::expr::PropertySyntax::parse("literal"),
        dfdl_core::expr::PropertySyntax::Literal("literal")
    );
}

/// Verifies Wave 8 parser conformance fixes:
/// - `peek_only_separators_to_group_end` stops at unmirrored `in_scope_terminators`.
/// - `EncodingKind::Ucs2Be` / `Ucs2Le` resolve to 16-bit BMP code units without surrogate folding.
#[test]
fn test_wave8_unmirrored_terminator_and_ucs2() {
    use dfdl_hir::builder::SchemaBuilder;
    use dfdl_hir::ir::{CompiledElement, CompiledType, ResolvedProperties, TermKind};
    use dfdl_sir::semantic::InScopeDelimiter;
    let mut builder = SchemaBuilder::new();
    let root_id = builder
        .add_term_with_props(
            dfdl_core::types::QName::local("root"),
            TermKind::Element(CompiledElement {
                name: dfdl_core::types::QName::local("root"),
                type_ir: CompiledType::Simple(dfdl_core::infoset::DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();
    let data = b",,;rest";
    let src = SliceByteSource::new(data);
    let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng = ParserEngine::new(&schema, &mut reader);
    eng.delim_scope.in_scope_terminators.push(InScopeDelimiter {
        text: String::from(";"),
        ignore_case: false,
        encoding: dfdl_core::encoding::EncodingKind::Utf8,
        compiled: None,
        mirrored_in_delimiters: false,
    });
    assert_eq!(eng.peek_only_separators_to_group_end(","), Ok(true));
    // Pure lookahead: reader cursor must stay at bit 0.
    assert_eq!(eng.reader.position().0, 0);

    // UCS-2BE / UCS-2LE char width is fixed 16-bit BMP.
    assert_eq!(
        dfdl_core::encoding::encoding_char_width_bits(dfdl_core::encoding::EncodingKind::Ucs2Be),
        16
    );
    assert_eq!(
        dfdl_core::encoding::encoding_char_width_bits(dfdl_core::encoding::EncodingKind::Ucs2Le),
        16
    );
}
