#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use crate::io::bitstream::BitReader;
use crate::io::source::SliceByteSource;
use crate::io::traits::{BitOrder, ByteOrder};
use crate::schema::builder::SchemaBuilder;
use crate::schema::ir::{ResolvedProperties, TermKind};

/// Only the first `{{` is an escape, so `{{ {{ [` keeps the second `{{` as a two-char delimiter.
#[test]
fn test_unescape_leading_brace_only() {
    assert_eq!(crate::expr::PropertySyntax::parse("{{ {{ ["), crate::expr::PropertySyntax::Literal("{ {{ ["));
    assert_eq!(crate::expr::PropertySyntax::parse("a{{b"), crate::expr::PropertySyntax::Literal("a{{b"));
    assert_eq!(crate::expr::PropertySyntax::parse("{{"), crate::expr::PropertySyntax::Literal("{"));
    assert_eq!(crate::expr::PropertySyntax::parse("plain"), crate::expr::PropertySyntax::Literal("plain"));
}

#[test]
fn test_match_dfdl_string_literal_wsp_star() {
    assert!(match_dfdl_string_literal("Z%WSP*;Z%WSP*;Z", "Z Z Z", false));
    assert!(match_dfdl_string_literal("Z%WSP*;Z%WSP*;Z", "ZZZ", false));
    assert!(match_dfdl_string_literal("Z%WSP*;Z%WSP*;Z", "Z   Z\tZ", false));
    assert!(!match_dfdl_string_literal("Z%WSP*;Z%WSP*;Z", "Z 0 Z", false));
}

#[test]
fn test_match_dfdl_string_literal_list() {
    let pattern = "zero Z%WSP*;Z%WSP*;Z";
    assert!(match_dfdl_string_literal_list(pattern, "zero", false));
    assert!(match_dfdl_string_literal_list(pattern, "Z Z Z", false));
    assert!(match_dfdl_string_literal_list(pattern, "ZZZ", false));
    assert!(!match_dfdl_string_literal_list(pattern, "one", false));
}

/// Verifies that delimiter alternative splitting correctly separates tokens on whitespace,
/// preserves DFDL entities, respects escaped spaces and backslashes, and ignores empty entries.
#[test]
fn test_split_delimiter_alternatives_comprehensive() {
    // Standard multi-character delimiter alternatives separated by spaces
    let alts1 = split_delimiter_alternatives(":: || : $");
    assert_eq!(alts1, alloc::vec!["--::", "--||", "--:", "--$"]
        .iter().map(|s| &s[2..]).collect::<alloc::vec::Vec<&str>>());

    // Multi-whitespace padding between tokens and leading/trailing whitespace
    let alts2 = split_delimiter_alternatives("   first    second   third   ");
    assert_eq!(alts2, alloc::vec!["first", "second", "third"]);

    // Preserves DFDL character entities with internal semicolons
    let alts3 = split_delimiter_alternatives("foo %SP; bar %#x2C; baz");
    assert_eq!(alts3, alloc::vec!["foo", "%SP;", "bar", "%#x2C;", "baz"]);

    // Whitespace delimiters split alternatives while preserving literal backslashes and %%
    let alts4 = split_delimiter_alternatives("a%%b\tnormal\\\\item\n%SP;");
    assert_eq!(alts4, alloc::vec!["a%%b", r"normal\\item", "%SP;"]);

    // Empty input returns an empty alternatives vector
    let alts5 = split_delimiter_alternatives("");
    assert!(alts5.is_empty());
}

/// Verifies tokenization of all standard DFDL delimiter entities, escaped percent/comma,
/// character references (hex/decimal), and surrounding literal character spans.
#[test]
fn test_parse_single_delim_tokens_all_entities() {
    // All primary character class entities and controls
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

    // Escaped percent and escaped comma
    let esc_tokens = parse_single_delim_tokens("%%%,text").unwrap();
    assert_eq!(
        esc_tokens,
        alloc::vec![DelimToken::Literal(b"%,text".to_vec())]
    );

    // Character references: hex (%#x...), raw hex (%#r...), decimal (%#d...), pure digits (%#...)
    let cr_tokens = parse_single_delim_tokens("%#x20;%#r0D;%#d65;%#66;").unwrap();
    assert_eq!(
        cr_tokens,
        alloc::vec![
            DelimToken::CharRef(0x20),
            DelimToken::RawByte(0x0D),
            DelimToken::CharRef(65),
            DelimToken::CharRef(66),
        ]
    );

    // Mixed literals and entities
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

/// Verifies that invalid DFDL entities or malformed character references produce SchemaDefinition errors.
#[test]
fn test_parse_single_delim_tokens_error_paths() {
    // Unterminated entity (no semicolon)
    assert!(parse_single_delim_tokens("%NL").is_err());

    // Unknown entity name
    assert!(parse_single_delim_tokens("%UNKNOWN_ENTITY;").is_err());

    // Malformed hex in character reference
    assert!(parse_single_delim_tokens("%#xZZ;").is_err());

    // Malformed decimal in character reference
    assert!(parse_single_delim_tokens("%#d-1;").is_err());

    // Naked unescaped percent sign
    assert!(parse_single_delim_tokens("abc%def").is_err());
}

/// Verifies string matching across all DelimToken variants, case sensitivity, and multi-char sequences.
#[test]
fn test_match_delim_tokens_against_str_variants() {
    // Literal token matching with and without case sensitivity
    let lit_token = [DelimToken::Literal(b"Hello".to_vec())];
    assert!(match_delim_tokens_against_str(&lit_token, "Hello", false));
    assert!(!match_delim_tokens_against_str(&lit_token, "hello", false));
    assert!(match_delim_tokens_against_str(&lit_token, "hello", true));
    assert!(!match_delim_tokens_against_str(&lit_token, "Hell", false));

    // NL matches \r\n, \n, \r, and Unicode NEL \u{0085}
    let nl_token = [DelimToken::NL];
    assert!(match_delim_tokens_against_str(&nl_token, "\r\n", false));
    assert!(match_delim_tokens_against_str(&nl_token, "\n", false));
    assert!(match_delim_tokens_against_str(&nl_token, "\r", false));
    assert!(match_delim_tokens_against_str(&nl_token, "\u{0085}", false));
    assert!(!match_delim_tokens_against_str(&nl_token, "x", false));

    // Individual control entities
    assert!(match_delim_tokens_against_str(&[DelimToken::CR], "\r", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::CR], "\n", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::LF], "\n", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::LF], "\r", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::NEL], "\u{0085}", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::LS], "\u{2028}", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::FF], "\u{000C}", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::VT], "\u{000B}", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::SP], " ", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::HT], "\t", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::NUL], "\0", false));

    // Empty String entity (%ES;) followed by a literal
    let es_tokens = [DelimToken::ES, DelimToken::Literal(b"abc".to_vec())];
    assert!(match_delim_tokens_against_str(&es_tokens, "abc", false));

    // Character reference matching
    let cr_tok = [DelimToken::CharRef(0x41)]; // 'A'
    assert!(match_delim_tokens_against_str(&cr_tok, "A", false));
    assert!(match_delim_tokens_against_str(&cr_tok, "a", true));
    assert!(!match_delim_tokens_against_str(&cr_tok, "B", false));

    // WSP matches a single DFDL whitespace character
    let wsp_tok = [DelimToken::WSP];
    assert!(match_delim_tokens_against_str(&wsp_tok, " ", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\t", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\n", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\r", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\u{0085}", false));
    assert!(match_delim_tokens_against_str(&wsp_tok, "\u{00A0}", false));
    assert!(!match_delim_tokens_against_str(&wsp_tok, "abc", false));

    // WSPPlus matches 1 or more whitespace characters
    let wsp_plus_tok = [DelimToken::WSPPlus, DelimToken::Literal(b"end".to_vec())];
    assert!(match_delim_tokens_against_str(&wsp_plus_tok, "   end", false));
    assert!(match_delim_tokens_against_str(&wsp_plus_tok, " \t\n end", false));
    assert!(!match_delim_tokens_against_str(&wsp_plus_tok, "end", false));

    // WSPStar matches 0 or more whitespace characters
    let wsp_star_tok = [DelimToken::WSPStar, DelimToken::Literal(b"end".to_vec())];
    assert!(match_delim_tokens_against_str(&wsp_star_tok, "end", false));
    assert!(match_delim_tokens_against_str(&wsp_star_tok, "   end", false));
}

/// Verifies character classification according to DFDL §6.3.1.2 whitespace rules.
#[test]
fn test_is_dfdl_whitespace_all() {
    // Valid whitespace per DFDL §6.3.1.2
    assert!(is_dfdl_whitespace(' '));
    assert!(is_dfdl_whitespace('\t'));
    assert!(is_dfdl_whitespace('\n'));
    assert!(is_dfdl_whitespace('\r'));
    assert!(is_dfdl_whitespace('\u{0085}')); // NEL
    assert!(is_dfdl_whitespace('\u{00A0}')); // Non-breaking space
    assert!(is_dfdl_whitespace('\u{180E}')); // Mongolian vowel separator (Table 2)
    assert!(is_dfdl_whitespace('\u{2000}')); // En quad (Table 2)

    // Non-whitespace characters must return false
    assert!(!is_dfdl_whitespace('a'));
    assert!(!is_dfdl_whitespace('0'));
    assert!(!is_dfdl_whitespace('\0'));
    assert!(!is_dfdl_whitespace('\u{FEFF}'));
}

/// Verifies property evaluation logic for literal strings, escaped braces, and dynamic XPath expressions.
#[test]
fn test_evaluate_property_str_at_expressions_and_literals() {
    let mut builder = SchemaBuilder::new();
    let root_elem = crate::schema::ir::CompiledElement {
        name: crate::types::QName::local("root"),
        type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::String),
        min_occurs: 1,
        max_occurs: Some(1),
        is_nillable: false,
        default_value: None,
    };
    let root_id = builder
        .add_term_with_props(
            crate::types::QName::local("root"),
            TermKind::Element(root_elem),
            ResolvedProperties::default(),
        )
        .unwrap();
    builder.set_root(root_id);
    let schema = builder.build_semantic().unwrap();

    let source = SliceByteSource::new(b"test");
    let mut reader = BitReader::new(source, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut engine = ParserEngine::new(&schema, &mut reader);

    let info_builder = InfosetBuilder::new();

    // Plain string literal
    let res1 = engine.evaluate_delimiter_str(";", &info_builder).unwrap();
    assert_eq!(res1, ";");

    // Escaped leading double brace
    let res2 = engine.evaluate_delimiter_str("{{bracket", &info_builder).unwrap();
    assert_eq!(res2, "{bracket");

    // Dynamic expression returning string
    let res3 = engine.evaluate_delimiter_str("{ 'delim_val' }", &info_builder).unwrap();
    assert_eq!(res3, "delim_val");

    // Dynamic expression returning integer
    let res4 = engine.evaluate_delimiter_str("{ 40 + 2 }", &info_builder).unwrap();
    assert_eq!(res4, "42");

    // Helper to test delimiter matching on parser engine
    let test_delim = |bytes: &[u8], tokens: &[DelimToken]| -> DFDLResult<()> {
        let src = SliceByteSource::new(bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng = ParserEngine::new(&schema, &mut r);
        eng.match_single_delim_tokens_with_case(tokens, false)
    };

    // UTF-8 NEL (0xC2 0x85) valid and error branches
    assert!(test_delim(b"\xC2\x85", &[DelimToken::NL]).is_ok());
    assert!(test_delim(b"\xC2\x00", &[DelimToken::NL]).is_err());
    assert!(test_delim(b"\xC2", &[DelimToken::NL]).is_err());

    // UTF-8 LS (0xE2 0x80 0xA8) valid and error branches
    assert!(test_delim(b"\xE2\x80\xA8", &[DelimToken::NL]).is_ok());
    assert!(test_delim(b"\xE2\x80\x00", &[DelimToken::NL]).is_err());
    assert!(test_delim(b"\xE2\x80", &[DelimToken::NL]).is_err());

    // WSPPlus on bare CR followed by non-LF (e.g. \rX)
    assert!(test_delim(b"\rX", &[DelimToken::WSPPlus]).is_ok());

    // WSPStar on bare CR followed by non-LF (e.g. \rX)
    assert!(test_delim(b"\rX", &[DelimToken::WSPStar]).is_ok());

    // Parse delimiter expression with literals before special entities (lines 95, 101, 107, 113, 119, 131, 137, 143, 155, 161)
    let complex_delims = parse_single_delim_tokens(
        "X%LF;X%NEL;X%LS;X%FF;X%VT;X%SP;X%HT;X%NUL;X%ES;X%WSP*;X%WSP+;X%WSP;"
    ).unwrap();
    assert!(complex_delims.len() >= 12);

    // DelimToken CR, LF, NEL mismatch and EOF branches (lines 504-550)
    assert!(test_delim(b"X", &[DelimToken::CR]).is_err());
    assert!(test_delim(b"", &[DelimToken::CR]).is_err());
    assert!(test_delim(b"X", &[DelimToken::LF]).is_err());
    assert!(test_delim(b"", &[DelimToken::LF]).is_err());
    assert!(test_delim(b"X", &[DelimToken::NEL]).is_err());
    assert!(test_delim(b"", &[DelimToken::NEL]).is_err());

    // Sub-byte delimiter matching (lines 318-337)
    let test_sub_delim = |bytes: &[u8], tokens: &[DelimToken], ignore_case: bool| -> DFDLResult<()> {
        let src = SliceByteSource::new(bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng = ParserEngine::new(&schema, &mut r);
        eng.delim_encoding = "X-DFDL-BITS".into();
        eng.match_single_delim_tokens_with_case(tokens, ignore_case)
    };
    assert!(test_sub_delim(&[0b00000000], &[DelimToken::Literal(alloc::vec![b'0'])], true).is_ok());
    assert!(test_sub_delim(&[0b10000000], &[DelimToken::Literal(alloc::vec![b'0'])], false).is_err());
    assert!(test_sub_delim(&[], &[DelimToken::Literal(alloc::vec![b'0'])], false).is_err());

    // CharRef with preceding literal and invalid numeric entity (lines 184, 188)
    let parsed_char_ref = parse_single_delim_tokens("prefix%#65;").unwrap();
    assert_eq!(parsed_char_ref.len(), 2);
    assert!(matches!(parsed_char_ref[0], DelimToken::Literal(_)));
    assert!(matches!(parsed_char_ref[1], DelimToken::CharRef(65)));

    assert!(parse_single_delim_tokens("%#notnum;").is_err());

    // DelimToken::NL on CR followed by non-LF (e.g. \rX) rolling back X (lines 401-409)
    assert!(test_delim(b"\rX", &[DelimToken::NL]).is_ok());

    // DelimToken::NEL on UTF-8 0xC2 followed by non-0x85 or EOF (lines 563-578)
    assert!(test_delim(b"\xC2X", &[DelimToken::NEL]).is_err());
    assert!(test_delim(b"\xC2", &[DelimToken::NEL]).is_err());

    // DelimToken::FF, VT, SP, HT matches and mismatches
    assert!(test_delim(&[0x0C], &[DelimToken::FF]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::FF]).is_err());
    assert!(test_delim(&[0x0B], &[DelimToken::VT]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::VT]).is_err());
    assert!(test_delim(b" ", &[DelimToken::SP]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::SP]).is_err());
    assert!(test_delim(b"\t", &[DelimToken::HT]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::HT]).is_err());

    // Literal delimiter with ISO-8859-1 encoding (lines 346-350)
    let test_iso_delim = |bytes: &[u8], tokens: &[DelimToken]| -> DFDLResult<()> {
        let src = SliceByteSource::new(bytes);
        let mut r = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        let mut eng = ParserEngine::new(&schema, &mut r);
        eng.delim_encoding = "ISO-8859-1".into();
        eng.match_single_delim_tokens_with_case(tokens, false)
    };
    assert!(test_iso_delim(&[0xE9], &[DelimToken::Literal(alloc::vec![0xC3, 0xA9])]).is_ok());

    // DelimToken::NUL matches 0x00 and rejects non-zero (lines 648-659)
    assert!(test_delim(&[0x00], &[DelimToken::NUL]).is_ok());
    assert!(test_delim(&[0x01], &[DelimToken::NUL]).is_err());
    assert!(test_delim(&[], &[DelimToken::NUL]).is_err());

    // DelimToken::WSP matches space, tab, LF, single-byte NEL, and CRLF (lines 662-687)
    assert!(test_delim(b" ", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\t", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\n", &[DelimToken::WSP]).is_ok());
    assert!(test_iso_delim(&[0x85], &[DelimToken::WSP]).is_ok());
    assert!(test_delim(&[0xC2, 0x85], &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\r\n", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\rX", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::WSP]).is_err());

    // DelimToken::WSPStar and WSPPlus (lines 689-760)
    assert!(test_delim(b" \t\n\r\nX", &[DelimToken::WSPStar]).is_ok());
    assert!(test_delim(b"\rX", &[DelimToken::WSPStar]).is_ok());
    assert!(test_delim(b" \rX", &[DelimToken::WSPPlus]).is_ok());
    assert!(test_delim(b"\r\nX", &[DelimToken::WSPPlus]).is_ok());
    assert!(test_delim(b"X", &[DelimToken::WSPPlus]).is_err());

    // DelimToken::CharRef multi-byte UTF-8 character (e.g. Euro sign 0x20AC) (lines 780-796)
    assert!(test_delim(&[0xE2, 0x82, 0xAC], &[DelimToken::CharRef(0x20AC)]).is_ok());
    assert!(test_delim(&[0xE2, 0x82], &[DelimToken::CharRef(0x20AC)]).is_err());
    assert!(test_delim(&[0xE2, 0x82, 0x00], &[DelimToken::CharRef(0x20AC)]).is_err());

    // NL with UTF-8 LS (0xE2 0x80 0xA8) and NEL (0xC2 0x85) (lines 400-444)
    assert!(test_delim(&[0xE2, 0x80, 0xA8], &[DelimToken::NL]).is_ok());
    assert!(test_delim(&[0xE2, 0x80, 0x00], &[DelimToken::NL]).is_err());
    assert!(test_delim(&[0xE2, 0x80], &[DelimToken::NL]).is_err());
    assert!(test_delim(&[0xC2, 0x85], &[DelimToken::NL]).is_ok());
    assert!(test_delim(&[0xC2, 0x00], &[DelimToken::NL]).is_err());
    assert!(test_delim(&[0xC2], &[DelimToken::NL]).is_err());

    // match_literal_delimiter empty and whitespace (lines 807-813)
    let src_empty = SliceByteSource::new(b"");
    let mut r_empty = BitReader::new(src_empty, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_empty = ParserEngine::new(&schema, &mut r_empty);
    assert!(eng_empty.match_literal_delimiter("").is_ok());
    assert!(eng_empty.match_literal_delimiter("   ").is_ok());

    // NEL with 0xC2 and invalid byte / end of data (lines 529-552)
    assert!(test_delim(&[0xC2, 0x85], &[DelimToken::NEL]).is_ok());
    assert!(test_delim(&[0xC2, 0x00], &[DelimToken::NEL]).is_err());
    assert!(test_delim(&[0xC2], &[DelimToken::NEL]).is_err());
    assert!(test_iso_delim(&[0x85], &[DelimToken::NEL]).is_ok());
    assert!(test_delim(&[0x85], &[DelimToken::NEL]).is_err());

    // HT with end of data (lines 634-639)
    assert!(test_delim(&[], &[DelimToken::HT]).is_err());

    // peek_literal_delimiter and peek_delimiter_match_length with empty (lines 843-858)
    assert!(!eng_empty.peek_literal_delimiter(""));
    assert_eq!(eng_empty.peek_delimiter_match_length(""), None);

    // is_in_scope_terminator_longer (lines 882-915)
    let src_long = SliceByteSource::new(b"LONGTERMINATOR");
    let mut r_long = BitReader::new(src_long, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_long = ParserEngine::new(&schema, &mut r_long);
    eng_long.in_scope_delimiters.push(crate::schema::ir::InScopeDelimiter::new(
        "LONG".into(),
        false,
        "UTF-8".into(),
    ));
    eng_long.in_scope_terminators.push(crate::schema::ir::InScopeDelimiter::new(
        "LONGTERMINATOR".into(),
        false,
        "UTF-8".into(),
    ));
    assert!(eng_long.is_in_scope_terminator_longer(16));

    // peek_one_or_more_separators_to_group_end
    let src_seps = SliceByteSource::new(b",,,");
    let mut r_seps = BitReader::new(src_seps, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_seps = ParserEngine::new(&schema, &mut r_seps);
    assert!(!eng_seps.peek_one_or_more_separators_to_group_end(""));
    assert!(eng_seps.peek_one_or_more_separators_to_group_end(","));
    let src_bad = SliceByteSource::new(b",,X");
    let mut r_bad = BitReader::new(src_bad, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_bad = ParserEngine::new(&schema, &mut r_bad);
    assert!(!eng_bad.peek_one_or_more_separators_to_group_end(","));

    // peek_any_in_scope_delimiter (lines 887-905)
    assert!(eng_long.peek_any_in_scope_delimiter());

    // CharRef with unicode value > 0xFF (lines 750-768)
    assert!(test_delim(&[0xE1, 0x88, 0xB4], &[DelimToken::CharRef(0x1234)]).is_ok());
    assert!(test_delim(&[0xE1, 0x00], &[DelimToken::CharRef(0x1234)]).is_err());
    assert!(test_delim(&[], &[DelimToken::CharRef(0x1234)]).is_err());

    // CR followed by non-LF in WSP and WSPStar (lines 672-704)
    assert!(test_delim(b"\rX", &[DelimToken::WSP]).is_ok());
    assert!(test_delim(b"\rX", &[DelimToken::WSPStar]).is_ok());
    assert!(test_delim(b"\rX", &[DelimToken::WSPPlus]).is_ok());

    // Additional tests for match_dfdl_string_literal and tokens (lines 927-1052)
    assert!(match_dfdl_string_literal("%INVALID_ENTITY;", "%INVALID_ENTITY;", false));
    assert!(match_dfdl_string_literal("%INVALID_ENTITY;", "%invalid_entity;", true));
    assert!(!match_dfdl_string_literal("%INVALID_ENTITY;", "other", false));
    assert!(!match_dfdl_string_literal("literal", "lit", false));

    // DelimToken variants against str
    assert!(!match_delim_tokens_against_str(&[DelimToken::Literal(alloc::vec![0xFF, 0xFF])], "test", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::Literal(alloc::vec![]), DelimToken::SP], " ", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::CharRef(0xD800)], "a", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::CharRef(0x61)], "", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::NEL], "a", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::LS], "a", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::FF], "a", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::VT], "a", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::CR], "a", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::HT], "a", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::NUL], "a", false));

    // In-scope terminator not longer test (line 882)
    assert!(!eng_long.is_in_scope_terminator_longer(200));

    // Additional edge case coverage for delimiters
    // 1. Invalid entity reference (line 194)
    assert!(parse_single_delim_tokens("%unknown_entity;").is_err());
    assert!(parse_single_delim_tokens("%").is_err());

    // 2. evaluate_property_str_at_with_namespaces (line 259)
    let builder = InfosetBuilder::new();
    assert_eq!(
        eng_long.evaluate_property_str_at_with_namespaces("literal", &builder, None, None).unwrap(),
        "literal"
    );
    assert_eq!(
        eng_long.evaluate_property_str_at_with_namespaces("{ 'dynamic_delim' }", &builder, None, None).unwrap(),
        "dynamic_delim"
    );

    // 3. String matching with NL, WSP, WSPStar, WSPPlus against str (lines 1062-1100)
    assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::SP], "\r\n ", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::SP], "\n ", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::WSP, DelimToken::SP], "  ", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::WSP], "", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::WSPStar, DelimToken::SP], " ", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::WSPStar, DelimToken::SP], "   ", false));
    assert!(match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::SP], "\t ", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::WSPPlus], "", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::WSPPlus, DelimToken::SP], "  X", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::WSPStar, DelimToken::SP], "  X", false));
    assert!(!match_delim_tokens_against_str(&[DelimToken::NL, DelimToken::SP], "\r\nX", false));

    // 4. peek_delimiter_match_length and match_literal_delimiter with whitespace-only or invalid
    assert_eq!(eng_long.peek_delimiter_match_length("   "), None);
    assert!(eng_long.match_literal_delimiter("   ").is_ok());
    assert_eq!(eng_long.peek_delimiter_match_length("%invalid_alt;"), None);

    // 5. WSP, WSPStar, and WSPPlus matching CRLF and CR with rollback
    let crlf_bytes = b"\r\nREST";
    let src_crlf = SliceByteSource::new(crlf_bytes);
    let mut r_crlf = BitReader::new(src_crlf, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_crlf = ParserEngine::new(&schema, &mut r_crlf);
    assert!(eng_crlf.match_single_delim_tokens_with_case(&[DelimToken::WSP], false).is_ok());

    let cr_only_bytes = b"\rX";
    let src_cr = SliceByteSource::new(cr_only_bytes);
    let mut r_cr = BitReader::new(src_cr, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_cr = ParserEngine::new(&schema, &mut r_cr);
    assert!(eng_cr.match_single_delim_tokens_with_case(&[DelimToken::WSPStar], false).is_ok());
    assert_eq!(eng_cr.reader.read_bits(8).unwrap() as u8, b'X');

    let cr_plus_bytes = b"\rX";
    let src_cr_plus = SliceByteSource::new(cr_plus_bytes);
    let mut r_cr_plus = BitReader::new(src_cr_plus, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_cr_plus = ParserEngine::new(&schema, &mut r_cr_plus);
    assert!(eng_cr_plus.match_single_delim_tokens_with_case(&[DelimToken::WSPPlus], false).is_ok());
    assert_eq!(eng_cr_plus.reader.read_bits(8).unwrap() as u8, b'X');

    // Test NL matching isolated CR when followed by non-LF character
    let cr_nl_bytes = b"\rX";
    let src_cr_nl = SliceByteSource::new(cr_nl_bytes);
    let mut r_cr_nl = BitReader::new(src_cr_nl, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_cr_nl = ParserEngine::new(&schema, &mut r_cr_nl);
    assert!(eng_cr_nl.match_single_delim_tokens_with_case(&[DelimToken::NL], false).is_ok());
    assert_eq!(eng_cr_nl.reader.read_bits(8).unwrap() as u8, b'X');

    // Test WSP matching isolated CR when followed by non-LF character
    let cr_wsp_bytes = b"\rX";
    let src_cr_wsp = SliceByteSource::new(cr_wsp_bytes);
    let mut r_cr_wsp = BitReader::new(src_cr_wsp, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_cr_wsp = ParserEngine::new(&schema, &mut r_cr_wsp);
    assert!(eng_cr_wsp.match_single_delim_tokens_with_case(&[DelimToken::WSP], false).is_ok());
    assert_eq!(eng_cr_wsp.reader.read_bits(8).unwrap() as u8, b'X');

    // Test CharRef with multibyte UTF-8 codepoints (> 0xFF, e.g., Euro sign U+20AC)
    let euro_bytes = "\u{20AC}".as_bytes(); // 0xE2, 0x82, 0xAC
    let src_euro = SliceByteSource::new(euro_bytes);
    let mut r_euro = BitReader::new(src_euro, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_euro = ParserEngine::new(&schema, &mut r_euro);
    assert!(eng_euro.match_single_delim_tokens_with_case(&[DelimToken::CharRef(0x20AC)], false).is_ok());

    // Test CharRef mismatch and EOF branches for multibyte UTF-8 codepoint
    let euro_bad_bytes = b"\xE2\x82\x00";
    let src_euro_bad = SliceByteSource::new(euro_bad_bytes);
    let mut r_euro_bad = BitReader::new(src_euro_bad, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_euro_bad = ParserEngine::new(&schema, &mut r_euro_bad);
    assert!(eng_euro_bad.match_single_delim_tokens_with_case(&[DelimToken::CharRef(0x20AC)], false).is_err());

    // Test CharRef with surrogate scalar value (char::from_u32 is None)
    let empty_bytes = b"";
    let src_empty = SliceByteSource::new(empty_bytes);
    let mut r_empty = BitReader::new(src_empty, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
    let mut eng_empty = ParserEngine::new(&schema, &mut r_empty);
    assert!(eng_empty.match_single_delim_tokens_with_case(&[DelimToken::CharRef(0xD800)], false).is_err());

    // Test delimiter expression parser error branches for invalid entities and formatting
    assert!(parse_single_delim_tokens("%#invalid;").is_err());
    assert!(parse_single_delim_tokens("%#99999999999999999999999999999999999999999999;").is_err());
    assert!(parse_single_delim_tokens("%#xZZ;").is_err());
    assert!(parse_single_delim_tokens("%not_a_dfdl_entity;").is_err());
    assert!(parse_single_delim_tokens("%#").is_err());
    assert!(parse_single_delim_tokens("%").is_err());

    // Test PropertySyntax classification with double braces, single brace, and plain literal
    assert_eq!(crate::expr::PropertySyntax::parse("{{escaped"), crate::expr::PropertySyntax::Literal("{escaped"));
    assert_eq!(crate::expr::PropertySyntax::parse("{unescaped"), crate::expr::PropertySyntax::UnterminatedExpression("{unescaped"));
    assert_eq!(crate::expr::PropertySyntax::parse("literal"), crate::expr::PropertySyntax::Literal("literal"));
}
