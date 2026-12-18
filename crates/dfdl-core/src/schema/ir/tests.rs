//! Unit tests for the High-Level Schema Intermediate Representation (`schema::ir`).
//!
//! # Architecture Role
//!
//! Exercises the core schema IR layer (`CompiledSchema`, `CompiledTerm`, `ResolvedProperties`,
//! `DfdlProp`, `CompiledEscapeScheme`, `SimpleTypeFacets`, and static XPath path validation)
//! that bridges schema compilation (`SchemaBuilder`) and Semantic IR lowering (`SemanticLowerer`).
//!
//! # Key Invariants Tested
//!
//! - **Graph & Path Lookup**: `CompiledSchema::root_term`, `find_term_by_name`, and
//!   `find_term_by_path` resolve flat roots, nested complex elements, `.` / `..` steps, and
//!   model-group wrappers (`GroupRef` into `CompiledChoice`).
//! - **Query-Style Path Validation**: `validate_query_style_paths` and
//!   `check_path_for_query_style` enforce DFDL query-style path rules, array predicate
//!   requirements, scalar indexing errors, axis restrictions, expression arity/namespace checks,
//!   and sibling context isolation, while preserving accumulated warnings on errors.
//! - **Escape Schemes & Delimiters**: `CompiledEscapeScheme::escape_text` honors `EscapeKind`,
//!   `EscapeCharacterPolicy` (`All` vs `Delimiters`), `GenerateEscapeBlock` (`Always` vs
//!   `WhenNeeded`), overlapping delimiters, and standalone `escapeEscapeCharacter` rules.
//! - **Facet Validation**: `SimpleTypeFacets` enforces numeric inclusive/exclusive bounds,
//!   decimal `totalDigits`/`fractionDigits`, string lengths, chained XSD regex `pattern`s,
//!   value-space numeric `enumeration`s, timezone-aware `Date` ordering, and `HexBinary` length.
//! - **Property Storage & Precompilation**: `ResolvedProperties` stays within its 1 KiB size
//!   budget, falls back cleanly when cold extension storage (`ext`) is absent or empty, and
//!   retains pre-compiled property ASTs for text escape schemes and `choiceDispatchKey`.
//!
//! # Test Matrix
//!
//! ```text
//! Test Function                                                   Target Subsystem
//! --------------------------------------------------------------- ------------------------------------------
//! test_compiled_schema_term_lookup                                schema.rs (root, name, SIR, path lookup)
//! test_escape_scheme_unparsing_details                            common/escape.rs (char & block unparsing)
//! test_facet_validations_across_types                             common/facets.rs, escape.rs, properties.rs
//! test_compiled_schema_paths_and_validation                       path_match.rs, path_validation.rs
//! test_resolved_properties_size_bounded                           properties.rs (sizeof <= 1 KiB guard)
//! test_validate_query_style_paths_emits_upstep_and_ambiguity_...  path_validation.rs (up-step & dup warnings)
//! test_dfdl_prop_parse_with_escaped_and_unterminated              properties.rs (DfdlProp brace escaping)
//! test_wave_c2_delimiters_escape_paths_and_facets                 delimiter.rs, escape.rs, path_val, facets
//! test_wave_pu26_escape_scheme                                    common/escape.rs (All vs Delimiters policy)
//! test_wave_pu29_lookup_floating_and_compile_arity                properties.rs & path_validation.rs (arity)
//! test_binding_namespaces_and_source_line_fast_return             properties.rs (ext fast-return branches)
//! test_aud01_build_with_path_validation_preserves_warnings_...    builder.rs (pre-build warning retention)
//! test_aud02_validate_query_style_paths_preserves_warnings_...    builder.rs & path_validation.rs (warnings)
//! test_dc03_escape_scheme_and_dispatch_key_precompiled_asts       properties.rs (escape & dispatch key ASTs)
//! ```
//!
//! # Test Construction Patterns
//!
//! Two graph-assembly patterns appear across this test suite:
//! - **Direct IR Assembly (`CompiledSchema::new_for_test`)**: constructs `CompiledTerm`s with
//!   explicit `NodeId`s when testing low-level graph lookups, `GroupRef` transparency, or
//!   `check_path_for_query_style` edge cases without running full builder passes.
//! - **Builder Compilation (`SchemaBuilder`)**: registers terms via `add_term` /
//!   `add_term_with_props`, sets the root term, and compiles via `build()` or
//!   `build_with_path_validation()` when testing end-to-end lowering and warning propagation.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Structure)
//! - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Type Facets)
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Syntax & Scoping)
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Escape Schemes)
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Validation)
//! - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
//! - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Character & Block Unparsing)
//! - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (DFDL Expression Language)
//! - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Path Steps & Node Tests)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Datatypes & Constraining Facets)
//! - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Axes, Predicates, and Path Steps)

use alloc::{string::ToString, sync::Arc, vec::Vec};
use super::*;
use crate::infoset::value::{DfdlSimpleType, DfdlValue};
use crate::io::traits::ByteOrder;
use crate::types::QName;

    /// Verifies basic `CompiledSchema` root access, name lookup, SIR lowering, and path lookup.
    ///
    /// Constructs a minimal single-element schema containing a required scalar `xs:int` element
    /// named `root` at `NodeId(0)` and validates:
    /// - `root_term()` returns the root `CompiledTerm` with expected `NodeId` and local name.
    /// - `find_term_by_name("root")` resolves to `Some(NodeId(0))`.
    /// - `SemanticLowerer::lower_for_test` lowers the term with `has_representation == true`.
    /// - `find_term_by_path` resolves the absolute `InfosetPath` `"/root"` to `NodeId(0)`.
    ///
    /// # Preconditions & Assertions
    ///
    /// - Element `root` has `min_occurs = 1`, `max_occurs = Some(1)`, `is_nillable = false`.
    /// - `CompiledSchema::new_for_test` registers `NodeId(0)` as the root with empty globals.
    /// - `SemanticLowerer::lower_for_test` confirms physical bitstream representation exists.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Structure)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Path Steps & Node Tests)
    #[test]
    fn test_compiled_schema_term_lookup() {
        // Arrange: build a single required `xs:int` element term at NodeId(0).
        // Cardinality `1..=1` makes it a scalar (non-array, non-optional) element, with
        // nillability and default value disabled.
        let qn = QName::local("root");
        let elem = CompiledElement {
            name: qn.clone(),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Wrap the element inside a `CompiledTerm` with default resolved properties
        // (text/implicit representation defaults from `ResolvedProperties::default`).
        let term = CompiledTerm {
            id: NodeId(0),
            name: qn,
            kind: TermKind::Element(elem),
            properties: Arc::new(ResolvedProperties::default()),
        };

        // Assemble a single-node `CompiledSchema` rooted at `NodeId(0)` with empty
        // global variable map (`Default::default()`).
        let schema = CompiledSchema::new_for_test(
            NodeId(0),
            Vec::from([term]),
            Default::default(),
        );

        // Assert: root accessor returns `NodeId(0)` with QName local name `"root"`,
        // and name-based lookup matches the same node id.
        let root = schema.root_term().unwrap();
        assert_eq!(root.id, NodeId(0));
        assert_eq!(root.name.local_name, "root");
        assert_eq!(schema.find_term_by_name("root"), Some(NodeId(0)));
        // Lower to SIR via test helper and confirm a concrete simple element (without
        // `dfdl:inputValueCalc`) retains physical bitstream representation.
        let sem = crate::schema::semantic::SemanticLowerer::lower_for_test(&schema);
        assert!(sem.term_analysis(NodeId(0)).is_some_and(|a| a.has_representation));

        // Assert: absolute infoset path `/root` resolves back to the root term (`NodeId(0)`).
        let path = crate::types::InfosetPath::parse("/root");
        assert_eq!(schema.find_term_by_path(&path).map(|t| t.id), Some(NodeId(0)));
    }

    /// Verifies escape scheme unparsing for both `EscapeCharacter` and `EscapeBlock` modes.
    ///
    /// Exercises `CompiledEscapeScheme::escape_text` across two distinct escape configurations:
    /// - `EscapeKind::EscapeCharacter` with `escape_character = "/"`,
    ///   `escape_escape_character = "\\"`, and `extra_escaped_characters = [',', ';']`, checking
    ///   that both the extra escaped delimiter `,` and the active escape character `/` are
    ///   prefixed appropriately during unparsing.
    /// - `EscapeKind::EscapeBlock` with `generate_escape_block = GenerateEscapeBlock::Always`,
    ///   checking that the value is wrapped in `[`...`]` delimiters and that an embedded
    ///   `escapeBlockEnd` (`]`) is escaped by `escape_escape_character` (`"`).
    ///
    /// # Expected Escaping Rules
    ///
    /// - In `EscapeCharacter` mode, both active delimiters (`,`) and `extraEscapedCharacters` are
    ///   prefixed by `escapeCharacter`, while `escapeCharacter` itself is prefixed by
    ///   `escapeEscapeCharacter`.
    /// - In `EscapeBlock` mode with `GenerateEscapeBlock::Always`, the content is always wrapped
    ///   by `escapeBlockStart` and `escapeBlockEnd`, and internal `escapeBlockEnd` occurrences are
    ///   escaped with `escapeEscapeCharacter`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Define Escape Scheme)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Character & Escape Block Unparsing)
    #[test]
    fn test_escape_scheme_unparsing_details() {
        // Arrange: character-based escape scheme with `/` as `escapeCharacter`, `\` as
        // `escapeEscapeCharacter`, and `,` / `;` as `extraEscapedCharacters`.
        // Note: `generate_escape_block` is ignored for `EscapeKind::EscapeCharacter`.
        let char_scheme = CompiledEscapeScheme {
            // Single-character escape mode.
            escape_kind: EscapeKind::EscapeCharacter,
            // Prefix `,` and `;` with `/`.
            escape_character: Some("/".into()),
            // Escape literal `/` in data with `\`.
            escape_escape_character: Some("\\".into()),
            // Block start/end delimiters are unused in `EscapeCharacter` mode.
            escape_block_start: None,
            escape_block_end: None,
            // Always escape `,` and `;` even when not currently active delimiters.
            extra_escaped_characters: alloc::vec![',', ';'],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };

        // Act & Assert: delimiter/extra char `,` is escaped by `/` (`/,`), and literal
        // `escapeCharacter` `/` is escaped by `escapeEscapeCharacter` `\` (`\/`).
        // The delimiter tuple `( ",", false )` passes active delimiter `,` (non-blocking).
        let unp = char_scheme.escape_text("a,b/c", None, None, None, None, &[(",", false)]).unwrap();
        assert_eq!(unp, "a/,b\\/c");

        // Arrange: block-based escape scheme with `[` start, `]` end, `"` escape-escape,
        // and `GenerateEscapeBlock::Always` (always emits enclosing block delimiters).
        let block_scheme = CompiledEscapeScheme {
            // Block-framing escape mode.
            escape_kind: EscapeKind::EscapeBlock,
            // No character-mode `escapeCharacter` is active.
            escape_character: None,
            // Escape embedded `]` using `"` (`"` + `]`).
            escape_escape_character: Some("\"".into()),
            // Opening and closing block delimiters `[` and `]`.
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            // Force block framing around every unparsed value regardless of content.
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        // Act & Assert: embedded `escapeBlockEnd` `]` is prefixed with `"` while outer `[`...`]` wraps data.
        let unp_block = block_scheme.escape_text("data]end", None, None, None, None, &[(",", false)]).unwrap();
        assert_eq!(unp_block, "[data\"]end]");
    }

    /// Verifies `SimpleTypeFacets` validation, escape-scheme edge cases, and justification defaults.
    ///
    /// Covers four related IR verification areas:
    /// - **Numeric & Length Facets**: `minInclusive`, `maxInclusive`, `minExclusive`, and
    ///   `maxExclusive` across signed (`Byte`, `Long`) and unsigned (`UnsignedLong`,
    ///   `UnsignedShort`, `UnsignedByte`) `DfdlValue` variants; `minLength`/`maxLength` on
    ///   `String`; `totalDigits`/`fractionDigits` on decimal strings and `Int`; and exact `length`
    ///   in bytes on `HexBinary`.
    /// - **Pattern & Enumeration Facets**: valid and failing regex matches, malformed regex
    ///   pattern syntax reporting an `Err`, and `enumeration` membership checks.
    /// - **Escape Scheme Degenerate & Block Edge Cases**: unconfigured `EscapeCharacter` and
    ///   `EscapeBlock` pass-through, standalone `escapeEscapeCharacter` non-doubling in
    ///   `EscapeBlock` except before `escapeBlockEnd` or another `escapeEscapeCharacter` preceding
    ///   `escapeBlockEnd`, and runs of `escapeEscapeCharacter` before `escapeCharacter`.
    /// - **Text Justification Defaults**: `Boolean` defaults to `Left`, whereas numeric `Long`
    ///   defaults to `Right`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Type Restrictions & Facets)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Scheme Unparsing Rules)
    /// - [DFDL 1.0 §13.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570162) (Text Justification Defaults)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Constraining Facets)
    #[test]
    fn test_facet_validations_across_types() {
        // Arrange: numeric bounds spanning `[10, 100]` inclusive and `(5, 150)` exclusive;
        // effective intersection is `[10, 100]`.
        let facets = SimpleTypeFacets {
            min_inclusive: Some("10".into()),
            max_inclusive: Some("100".into()),
            min_exclusive: Some("5".into()),
            max_exclusive: Some("150".into()),
            ..Default::default()
        };
        // `has_facets()` must report true when any bound facet is populated.
        assert!(facets.has_facets());

        // Assert: signed (`Byte`, `Long`) and unsigned (`UnsignedLong`, `UnsignedShort`,
        // `UnsignedByte`) integer variants are checked against `[10, 100]`:
        // - `Byte(20)` satisfies `10 <= 20 <= 100` and `5 < 20 < 150`.
        assert!(facets.validate_value(&DfdlValue::Byte(20)));
        // - `Byte(5)` violates both `minInclusive("10")` and `minExclusive("5")`.
        assert!(!facets.validate_value(&DfdlValue::Byte(5)));
        // - `Long(50)` and all unsigned integer widths (`UnsignedLong`, `UnsignedShort`,
        //   `UnsignedByte`) parse cleanly and pass `[10, 100]`.
        // - `Long(50)` passes `[10, 100]` via signed integer comparison.
        assert!(facets.validate_value_detailed(&DfdlValue::Long(50)).is_ok());
        // - `UnsignedLong(50)` passes `[10, 100]` via unsigned 64-bit comparison.
        assert!(facets.validate_value_detailed(&DfdlValue::UnsignedLong(50)).is_ok());
        // - `UnsignedShort(50)` passes `[10, 100]` via unsigned 16-bit comparison.
        assert!(facets.validate_value_detailed(&DfdlValue::UnsignedShort(50)).is_ok());
        // - `UnsignedByte(50)` passes `[10, 100]` via unsigned 8-bit comparison.
        assert!(facets.validate_value_detailed(&DfdlValue::UnsignedByte(50)).is_ok());

        // Assert: valid XSD regex pattern `[a-z]+` matches `"abc"` across full string and rejects `"123"`.
        let pat_facets = SimpleTypeFacets {
            pattern: Some("[a-z]+".into()),
            ..Default::default()
        };
        // Full-string match succeeds for `"abc"`.
        assert!(pat_facets.validate_value_detailed(&DfdlValue::String("abc".into())).is_ok());
        // Digits `"123"` fail `[a-z]+` and produce a detailed facet error.
        assert!(pat_facets.validate_value_detailed(&DfdlValue::String("123".into())).is_err());

        // Assert: unclosed regex group/class `"[("` fails with an error rather than silently passing.
        let bad_pat = SimpleTypeFacets {
            pattern: Some("[(".into()),
            ..Default::default()
        };
        // Invalid regex compilation surfaces as `Err` during validation.
        assert!(bad_pat.validate_value_detailed(&DfdlValue::String("abc".into())).is_err());

        // Assert: string enumeration accepts exact member `"RED"` and rejects `"BLUE"`.
        let enum_facets = SimpleTypeFacets {
            enumeration: alloc::vec!["RED".into(), "GREEN".into()],
            ..Default::default()
        };
        // `"RED"` is present in `enumeration`.
        assert!(enum_facets.validate_value_detailed(&DfdlValue::String("RED".into())).is_ok());
        // `"BLUE"` is absent from `enumeration`.
        assert!(enum_facets.validate_value_detailed(&DfdlValue::String("BLUE".into())).is_err());

        // Assert: `minLength=2` and `maxLength=4` reject length 1 (`"a"`) and 5 (`"abcde"`),
        // while accepting length 3 (`"abc"`).
        let len_facets = SimpleTypeFacets {
            min_length: Some(2),
            max_length: Some(4),
            ..Default::default()
        };
        // 1 char < `min_length(2)`.
        assert!(len_facets.validate_value_detailed(&DfdlValue::String("a".into())).is_err());
        // 3 chars within `[2, 4]`.
        assert!(len_facets.validate_value_detailed(&DfdlValue::String("abc".into())).is_ok());
        // 5 chars > `max_length(4)`.
        assert!(len_facets.validate_value_detailed(&DfdlValue::String("abcde".into())).is_err());

        // Assert: `totalDigits=4` and `fractionDigits=2` accept `"12.34"` (4 total, 2 frac),
        // reject `"123.45"` (5 total > 4), reject `"1.234"` (3 frac > 2), and reject `12345` (5 total > 4).
        let digit_facets = SimpleTypeFacets {
            total_digits: Some(4),
            fraction_digits: Some(2),
            ..Default::default()
        };
        // 4 significant digits, 2 fractional digits -> valid.
        assert!(digit_facets.validate_value_detailed(&DfdlValue::String("12.34".into())).is_ok());
        // 5 total digits exceeds `totalDigits=4`.
        assert!(digit_facets.validate_value_detailed(&DfdlValue::String("123.45".into())).is_err());
        // 3 fractional digits exceeds `fractionDigits=2`.
        assert!(digit_facets.validate_value_detailed(&DfdlValue::String("1.234".into())).is_err());
        // Integer `12345` has 5 total digits, exceeding `totalDigits=4`.
        assert!(digit_facets.validate_value_detailed(&DfdlValue::Int(12345)).is_err());

        // Assert: `length=2` on `xs:hexBinary` checks exact octet count (`[0xAA, 0xBB]` passes, `[0xAA]` fails).
        let hex_facets = SimpleTypeFacets {
            length: Some(2),
            ..Default::default()
        };
        // Construct 2-byte valid and 1-byte invalid `HexBinary` payloads.
        let hex_ok = DfdlValue::HexBinary(alloc::vec![0xAA, 0xBB]);
        let hex_bad = DfdlValue::HexBinary(alloc::vec![0xAA]);
        // Exact 2-byte length passes; 1-byte length fails.
        assert!(hex_facets.validate_value_detailed(&hex_ok).is_ok());
        assert!(hex_facets.validate_value_detailed(&hex_bad).is_err());

        // Assert: `EscapeCharacter` with `None` for all escape fields acts as a no-op pass-through.
        // Neither `escape_character` nor `extra_escaped_characters` is active, so `"raw"` is unchanged.
        let empty_scheme = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: None,
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        // With no active delimiters (`&[]`), `"raw"` passes through verbatim.
        assert_eq!(empty_scheme.escape_text("raw", None, None, None, None, &[]).unwrap(), "raw");

        // Assert: `EscapeBlock` with `None` for block delimiters also acts as a no-op pass-through.
        let empty_block = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: None,
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        // Even with `EscapeKind::EscapeBlock`, missing start/end delimiters emit `"raw"` verbatim.
        assert_eq!(empty_block.escape_text("raw", None, None, None, None, &[]).unwrap(), "raw");

        // Arrange: `EscapeBlock` with `#` as `escapeEscapeCharacter` and `[` / `]` block delimiters.
        // `generate_escape_block = Always` forces `[`...`]` wrapping on every unparsed value.
        let block_esc_esc = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            escape_escape_character: Some("#".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::Always,
            ..Default::default()
        };
        // Standalone `escapeEscapeCharacter` (`#`) is preserved unless preceding `escapeBlockEnd`
        // (`]`), in which case the run is escaped so unparsing/reparsing round-trips unambiguously:
        // - `"a#b]c"` -> `"[a#b#]c]"` (isolated `#` untouched, `]` escaped as `#]`).
        assert_eq!(block_esc_esc.escape_text("a#b]c", None, None, None, None, &[]).unwrap(), "[a#b#]c]");
        // - `"a#]b"`  -> `"[a###]b]"` (`#` before `]` doubled to `##`, then `#]` escapes `]`).
        assert_eq!(block_esc_esc.escape_text("a#]b", None, None, None, None, &[]).unwrap(), "[a###]b]");
        // - `"a#],b"` -> `"[a###],b]"` (delimiter `,` inside block is ignored because block framing protects it).
        assert_eq!(block_esc_esc.escape_text("a#],b", None, None, None, None, &[(",", false)]).unwrap(), "[a###],b]");
        // - `"a##"`   -> `"[a####]"` (trailing `##` immediately before closing `]` doubles to `####`).
        assert_eq!(block_esc_esc.escape_text("a##", None, None, None, None, &[]).unwrap(), "[a####]");

        // Arrange: character-based escape scheme with `/` escape and `\` escape-escape,
        // leaving block delimiters `None` and `extra_escaped_characters` empty.
        let char_esc_esc = CompiledEscapeScheme {
            escape_kind: EscapeKind::EscapeCharacter,
            escape_character: Some("/".into()),
            escape_escape_character: Some("$".into()),
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: alloc::vec![],
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        // In `EscapeCharacter` mode, `$$$` before `/` only needs one additional `$` to escape `/`
        // because the parser treats `$` as active only right before `/` or `$` before `/`, yielding `foo$$$$/a`.
        assert_eq!(char_esc_esc.escape_text("foo$$$/a", None, None, None, None, &[(";", false)]).unwrap(), "foo$$$$/a");

        // Assert: default text justification is `Left` for `xs:boolean` and `Right` for numeric `xs:long`.
        // Note: `ResolvedProperties::default()` uses implicit schema-type justification rules.
        let props = ResolvedProperties::default();
        assert_eq!(props.text_justification_for_value(&DfdlValue::Boolean(true)), TextJustification::Left);
        assert_eq!(props.text_justification_for_value(&DfdlValue::Long(42)), TextJustification::Right);
    }

    /// Verifies `CompiledSchema` nested path lookup, `GroupRef` traversal, and query-style validation.
    ///
    /// # Test Topologies
    ///
    /// First schema hierarchy (extended incrementally with `arr` and `opt`):
    ///
    /// ```text
    /// root [NodeId(0)] -> rootSeq [NodeId(10)]
    ///   ├── child [NodeId(1)] -> seqChild [NodeId(2)] -> grand [NodeId(3)] (xs:string)
    ///   ├── grpRef [NodeId(7)] -> choiceBlock [NodeId(5)] -> branchElem [NodeId(6)] (xs:int)
    ///   ├── arr [NodeId(4)] (xs:int, 0..unbounded)
    ///   └── opt [NodeId(8)] (xs:int, 0..1)
    /// ```
    ///
    /// Second schema hierarchy verifying sibling scope isolation:
    ///
    /// ```text
    /// Top -> top_seq
    ///   ├── SegA -> seg_a_seq -> [Length (1..1), Payload (length="{ ../Length }")]
    ///   └── SegB -> seg_b_seq -> [Length (1..4), Value   (length="{ ../Length[1] }")]
    /// ```
    ///
    /// # Coverage Matrix
    ///
    /// - Multi-level complex element path lookup (`/root/child/grand`) and `.` normalization.
    /// - Transparent traversal through `TermKind::GroupRef` into `TermKind::Choice` (`branchElem`).
    /// - `validate_query_style_paths` across `inputValueCalc`, `outputValueCalc`, `length`,
    ///   `occursCount`, `discriminator`, `byteOrder`, `choiceDispatchKey`, and `assert` properties
    ///   with bound `ex`/`xs`/`fn` namespaces.
    /// - Rejection of unindexed array paths (`/root/arr`) vs acceptance of indexed array paths
    ///   (`/root/arr[1]`), rejection of indexing on required scalars (`/root/child[1]`) with exact
    ///   diagnostic wording, rejection of unsupported attribute axes (`@*`) and descendant axes
    ///   (`//`), and acceptance of `[1]` on optional scalars (`minOccurs=0, maxOccurs=1`).
    /// - Relative `.` and `..` step normalization inside `check_path_for_query_style`.
    /// - Context isolation between distinct sibling complex elements (`SegA` vs `SegB`) that each
    ///   define a child named `Length` with different multiplicities (scalar vs bounded array).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Validation)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence Groups)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice Groups)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (DFDL Expression Language)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Path Steps, Predicates, and Axes)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
    #[test]
    fn test_compiled_schema_paths_and_validation() {
        use crate::types::InfosetPath;

        // Arrange: build `/root/child/grand` nested complex-element hierarchy.
        // Intern QNames for the three nested element levels.
        let root_qn = QName::local("root");
        let child_qn = QName::local("child");
        let grand_qn = QName::local("grand");

        // Leaf simple element `grand` (`NodeId(3)`, required scalar `xs:string`).
        let grand_elem = CompiledElement {
            // Unqualified local QName `"grand"`.
            name: grand_qn.clone(),
            // Leaf simple type `xs:string`.
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            // Required scalar (`minOccurs=1, maxOccurs=1`), non-nillable, no default.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Wrap `grand` in `CompiledTerm` at `NodeId(3)`.
        let grand_term = CompiledTerm {
            // Leaf node ID `3`.
            id: NodeId(3),
            name: grand_qn,
            kind: TermKind::Element(grand_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };

        // Inner sequence (`NodeId(2)`) holding `grand` (`NodeId(3)`).
        let seq_child = CompiledSequence {
            members: alloc::vec![NodeId(3)],
        };
        // Wrap `seqChild` sequence in `CompiledTerm` at `NodeId(2)`.
        let seq_child_term = CompiledTerm {
            // Sequence node ID `2` referenced by `child`'s `CompiledType::Complex`.
            id: NodeId(2),
            name: QName::local("seqChild"),
            kind: TermKind::Sequence(seq_child),
            properties: Arc::new(ResolvedProperties::default()),
        };

        // Complex element `child` (`NodeId(1)`, required scalar `1..=1`) wrapping `seqChild`.
        let child_elem = CompiledElement {
            // Unqualified local QName `"child"`.
            name: child_qn.clone(),
            // Complex type points to sequence `NodeId(2)` (`seqChild`).
            type_ir: CompiledType::Complex(NodeId(2)),
            // Required scalar (`minOccurs=1, maxOccurs=1`), non-nillable, no default.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Wrap `child` in `CompiledTerm` at `NodeId(1)`.
        let child_term = CompiledTerm {
            // Child element node ID `1`.
            id: NodeId(1),
            name: child_qn,
            kind: TermKind::Element(child_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };

        // Top-level sequence (`NodeId(10)`) starting with `child` (`NodeId(1)`).
        let root_seq = CompiledSequence {
            members: alloc::vec![NodeId(1)],
        };
        // Wrap `rootSeq` sequence in `CompiledTerm` at `NodeId(10)`.
        let root_seq_term = CompiledTerm {
            // Non-contiguous ID `10` tests `CompiledSchema`'s ID map lookup rather than positional indexing.
            id: NodeId(10),
            name: QName::local("rootSeq"),
            kind: TermKind::Sequence(root_seq),
            properties: Arc::new(ResolvedProperties::default()),
        };

        // Populate `root` with expression-valued properties and namespaces to exercise full
        // Stage-2 namespace and expression checks in `validate_query_style_paths`:
        // - Bind `ex`, `xs`, and `fn` namespace prefixes.
        // - Attach `inputValueCalc`, `outputValueCalc`, `length`, `occursCount`, `discriminator`,
        //   `byteOrder`, `choiceDispatchKey`, and an `Expression`-kind `assert`.
        let mut root_props = ResolvedProperties::default();
        // Bind `ex:`, `xs:`, and `fn:` prefixes so expression namespace validation passes.
        root_props.in_scope_namespaces.push(("ex".into(), "http://example.com".into()));
        root_props.in_scope_namespaces.push(("xs".into(), "http://www.w3.org/2001/XMLSchema".into()));
        root_props.in_scope_namespaces.push(("fn".into(), "http://www.w3.org/2005/xpath-functions".into()));
        // Exercise `inputValueCalc` and `outputValueCalc` using `xs:string(42)`.
        // `inputValueCalc` computes infoset values on parse; `outputValueCalc` on unparse.
        root_props.input_value_calc_prop = Some(DfdlProp::constant("{ xs:string(42) }".into()));
        root_props.output_value_calc_prop = Some(DfdlProp::constant("{ xs:string(42) }".into()));
        // Parse `{ 10 }` as an expression-backed length property (closure converts constant branch).
        root_props.length_prop = Some(DfdlProp::parse_with("{ 10 }", |s| s.parse().map_err(|_| crate::error::DFDLError::new_static(crate::error::DFDLErrorKind::SchemaDefinition, ""))).unwrap());
        // Parse `{ 1 }` as an expression-backed occursCount property.
        root_props.occurs_count_prop = Some(DfdlProp::parse_with("{ 1 }", |s| s.parse().map_err(|_| crate::error::DFDLError::new_static(crate::error::DFDLErrorKind::SchemaDefinition, ""))).unwrap());
        // Exercise `discriminator`, `byteOrder`, and `choiceDispatchKey` expression properties.
        root_props.discriminator = Some("{ fn:true() }".into());
        // Parse `{ 'bigEndian' }` dynamic byteOrder expression.
        root_props.byte_order_prop = DfdlProp::parse_with("{ 'bigEndian' }", |_| Ok(ByteOrder::BigEndian)).unwrap();
        // `choiceDispatchKey` selects choice branch by key expression at runtime.
        root_props.choice_dispatch_key = Some("{ 'key1' }".into());
        // Attach a `TestKind::Expression` assert using `fn:true()`.
        root_props.asserts.push(CompiledAssert {
            // Expression assert (distinct from `TestKind::Pattern` regex asserts).
            test_kind: TestKind::Expression,
            // Trivial boolean expression verified against `fn:` namespace binding.
            test_expr: "{ fn:true() }".into(),
            // No pre-parsed AST or regex needed; `validate_query_style_paths` parses `test_expr`.
            test_ast: None,
            compiled_regex: None,
            // Default diagnostic message omitted (`None`) and fatal `ProcessingError` failure mode.
            message: None,
            failure_type: FailureType::ProcessingError,
        });

        // Root complex element (`NodeId(0)`) backed by `rootSeq` (`NodeId(10)`).
        let root_elem = CompiledElement {
            // Root element QName `"root"`.
            name: root_qn.clone(),
            // Complex type points to top-level sequence `NodeId(10)` (`rootSeq`).
            type_ir: CompiledType::Complex(NodeId(10)),
            // Required scalar root (`1..=1`), non-nillable, no default.
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Wrap `root` in `CompiledTerm` at `NodeId(0)` with the populated `root_props`.
        let root_term = CompiledTerm {
            id: NodeId(0),
            name: root_qn,
            kind: TermKind::Element(root_elem),
            properties: Arc::new(root_props),
        };

        // Add a `GroupRef` (`NodeId(7)`) -> `Choice` (`NodeId(5)`) -> `branchElem` (`NodeId(6)`)
        // to verify path traversal steps transparently through model-group indirections.
        // Scalar leaf element inside the choice branch (`xs:int`, `1..1`).
        let branch_elem = CompiledElement {
            // Local name `"branchElem"`.
            name: QName::local("branchElem"),
            // Simple `xs:int` type, required scalar `1..=1`.
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Wrap `branchElem` at `NodeId(6)`.
        let branch_term = CompiledTerm {
            id: NodeId(6),
            name: QName::local("branchElem"),
            kind: TermKind::Element(branch_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };
        // Choice model group (`NodeId(5)`) containing `branchElem` (`NodeId(6)`).
        let choice_term = CompiledTerm {
            // Model-group `Choice` node ID `5` with single branch `NodeId(6)`.
            id: NodeId(5),
            name: QName::local("choiceBlock"),
            kind: TermKind::Choice(CompiledChoice { branches: alloc::vec![NodeId(6)] }),
            properties: Arc::new(ResolvedProperties::default()),
        };
        // Group reference (`NodeId(7)`) pointing to `choiceBlock` (`NodeId(5)`).
        let grp_term = CompiledTerm {
            // `GroupRef` node ID `7` referencing global/local group `NodeId(5)`.
            id: NodeId(7),
            name: QName::local("grpRef"),
            kind: TermKind::GroupRef(NodeId(5)),
            properties: Arc::new(ResolvedProperties::default()),
        };

        // Attach the `GroupRef` (`NodeId(7)`) to `rootSeq` (`NodeId(10)`).
        let mut root_seq_term = root_seq_term;
        if let TermKind::Sequence(ref mut s) = root_seq_term.kind {
            s.members.push(NodeId(7));
        }

        // Assemble the test `CompiledSchema` containing all 8 terms.
        // Order in the slice does not dictate `NodeId`; `new_for_test` indexes by `term.id`.
        let schema = CompiledSchema::new_for_test(
            NodeId(0),
            alloc::vec![
                root_term.clone(),
                root_seq_term.clone(),
                child_term.clone(),
                seq_child_term.clone(),
                grand_term.clone(),
                choice_term.clone(),
                branch_term.clone(),
                grp_term.clone(),
            ],
            Default::default(),
        );

        // Assert: nested complex path `/root/child/grand` resolves to `NodeId(3)`.
        let p1 = InfosetPath::parse("/root/child/grand");
        assert_eq!(schema.find_term_by_path(&p1).map(|t| t.id), Some(NodeId(3)));

        // Assert: self-step `.` inside `/root/child/./grand` resolves identically to `NodeId(3)`.
        let p2 = InfosetPath::parse("/root/child/./grand");
        assert_eq!(schema.find_term_by_path(&p2).map(|t| t.id), Some(NodeId(3)));

        // Assert: model-group `GroupRef` and `Choice` are transparent in infoset paths.
        let p_choice = InfosetPath::parse("/root/branchElem");
        assert_eq!(schema.find_term_by_path(&p_choice).map(|t| t.id), Some(NodeId(6)));

        // Assert: full static path/expression validation succeeds on the well-formed schema.
        let mut sem = crate::schema::semantic::SemanticLowerer::lower_ref(&schema).unwrap();
        assert!(schema.validate_query_style_paths(&mut sem).is_ok());

        // Extend the schema with an unbounded array element `arr` (`minOccurs=0, maxOccurs=None`)
        // to test query-style predicate enforcement.
        let array_elem = CompiledElement {
            // Array element local QName `"arr"`.
            name: QName::local("arr"),
            // Simple `xs:int` item type.
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            // `max_occurs = None` represents `maxOccurs="unbounded"` in XML Schema / DFDL.
            min_occurs: 0,
            max_occurs: None, // unbounded array
            is_nillable: false,
            default_value: None,
        };
        // Wrap `arr` in `CompiledTerm` at `NodeId(4)`.
        let array_term = CompiledTerm {
            id: NodeId(4),
            name: QName::local("arr"),
            kind: TermKind::Element(array_elem),
            properties: Arc::new(ResolvedProperties::default()),
        };
        // Clone `rootSeq` and append `arr` (`NodeId(4)`) as an additional member.
        let mut root_seq_with_arr = root_seq_term.clone();
        if let TermKind::Sequence(ref mut s) = root_seq_with_arr.kind {
            s.members.push(NodeId(4));
        }
        // Build `schema_with_arr` containing both scalar and unbounded array terms.
        let schema_with_arr = CompiledSchema::new_for_test(
            NodeId(0),
            alloc::vec![
                root_term.clone(),
                root_seq_with_arr,
                child_term.clone(),
                seq_child_term.clone(),
                grand_term.clone(),
                choice_term.clone(),
                branch_term.clone(),
                grp_term.clone(),
                array_term.clone(),
            ],
            Default::default(),
        );
        // Bare reference `/root/arr` lacks an index predicate and is rejected as query-style.
        let bad_path = InfosetPath::parse("/root/arr");
        assert!(schema_with_arr.check_path_for_query_style(&bad_path).is_err());
        // Indexed reference `/root/arr[1]` selects a single occurrence and passes.
        let good_path = InfosetPath::parse("/root/arr[1]");
        assert!(schema_with_arr.check_path_for_query_style(&good_path).is_ok());
        // Required scalar indexing (`/root/child[1]`) is rejected with a clear diagnostic, whereas
        // optional scalar (`minOccurs=0, maxOccurs=1`) indexing is permitted below.
        let scalar_idx_path = InfosetPath::parse("/root/child[1]");
        // Capture formatted SDE message to verify exact diagnostic guidance.
        let scalar_err = schema_with_arr
            .check_path_for_query_style(&scalar_idx_path)
            .unwrap_err()
            .to_string();
        // Verify both the normative diagnostic phrase and offending step `child[1]` appear.
        assert!(scalar_err.contains("Indexing is only allowed on arrays."));
        assert!(scalar_err.contains("child[1]"));
        // Attribute axis (`@*`) is rejected both at expression parsing and query-style checking.
        assert!(crate::expr::parse_expr("/root/child[@*]").is_err());
        // Construct an `InfosetPath` bypassing `parse_expr` to exercise `check_path_for_query_style` directly.
        let attr_axis_path = InfosetPath::from_parts(
            alloc::vec![
                alloc::string::String::from("root"),
                alloc::string::String::from("child[@*]")
            ],
            true,
        );
        // Assert: query-style path checker reports `"unsupported axis"` for `@*`.
        let attr_err = schema_with_arr
            .check_path_for_query_style(&attr_axis_path)
            .unwrap_err()
            .to_string();
        assert!(attr_err.contains("unsupported axis"));
        // Descendant-or-self abbreviated axis `//` is disallowed by the DFDL XPath subset parser.
        assert!(crate::expr::parse_expr("//child").is_err());
        // Add an optional scalar element `opt` (`minOccurs=0, maxOccurs=1`) to verify `[1]` passes.
        let opt_term = CompiledTerm {
            // Optional scalar node ID `8`.
            id: NodeId(8),
            name: QName::local("opt"),
            kind: TermKind::Element(CompiledElement {
                // Local name `"opt"` (`xs:int`).
                name: QName::local("opt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                // `0..=1` is an optional scalar (not an array, yet `[1]` is allowed in DFDL).
                min_occurs: 0,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            properties: Arc::new(ResolvedProperties::default()),
        };
        // Append both `arr` (`NodeId(4)`) and `opt` (`NodeId(8)`) to `rootSeq`.
        let mut root_seq_with_opt = root_seq_term;
        if let TermKind::Sequence(ref mut s) = root_seq_with_opt.kind {
            s.members.push(NodeId(4));
            s.members.push(NodeId(8));
        }
        // Rebuild schema with `opt` included for optional-scalar and dot-step validation.
        let schema_with_arr = CompiledSchema::new_for_test(
            NodeId(0),
            alloc::vec![
                root_term,
                root_seq_with_opt,
                child_term,
                seq_child_term,
                grand_term,
                choice_term,
                branch_term,
                grp_term,
                array_term,
                opt_term,
            ],
            Default::default(),
        );
        // Optional scalar (`minOccurs=0, maxOccurs=1`) indexed with `[1]` is valid in DFDL.
        // Unlike required scalars (`1..=1`), optional scalars may be accessed as 0-or-1 sequences.
        let opt_idx_path = InfosetPath::parse("/root/opt[1]");
        assert!(schema_with_arr.check_path_for_query_style(&opt_idx_path).is_ok());

        // Relative `..` and `.` steps in `/root/child/../child/./arr[1]` normalize to `/root/arr[1]`.
        // Confirms step normalization handles parent backtrack (`..`) followed by self (`.`) and predicate.
        let dot_path = InfosetPath::parse("/root/child/../child/./arr[1]");
        assert!(schema_with_arr.check_path_for_query_style(&dot_path).is_ok());

        // Build a second schema with two sibling complex elements (`SegA` and `SegB`) that both
        // declare a child named `Length`: scalar in `SegA` (`../Length`) vs array in `SegB`
        // (`../Length[1]`). Path validation must isolate sibling scopes without cross-contamination.
        let mut b2 = crate::schema::SchemaBuilder::new();
        // `SegA/Length`: required scalar (`1..1`) integer length prefix for `Payload`.
        // Declared non-nillable with no default value.
        let scalar_len_id = b2
            .add_term_with_props(
                QName::local("Length"),
                TermKind::Element(CompiledElement {
                    // Local name `"Length"` inside `SegA`.
                    name: QName::local("Length"),
                    // Simple integer length prefix.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Cardinality `1..=1` makes it a required scalar.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `SegA/Payload`: string element referencing scalar `../Length` without an index predicate.
        // Because `Length` in `SegA` has `maxOccurs=1`, bare `../Length` is valid non-query-style.
        // The `|_| Ok(0)` converter is a placeholder because path validation inspects the AST only.
        let scalar_user_props = ResolvedProperties {
            length_prop: DfdlProp::parse_with("{ ../Length }", |_| Ok(0)).ok(),
            ..ResolvedProperties::default()
        };
        // Register `Payload` (`1..1`, `xs:string`) under `SegA`'s sequence.
        let scalar_user_id = b2
            .add_term_with_props(
                QName::local("Payload"),
                TermKind::Element(CompiledElement {
                    // Unqualified local name `"Payload"`.
                    name: QName::local("Payload"),
                    // Simple string payload whose length comes from `../Length`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                scalar_user_props,
            )
            .unwrap();
        // Wrap `SegA`'s sequence `[Length, Payload]` and complex element `SegA`.
        // `seg_a_seq` orders `Length` before `Payload` inside `SegA`.
        let seg_a_seq_id = b2
            .add_term_with_props(
                QName::local("seg_a_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![scalar_len_id, scalar_user_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex scalar `SegA` (`1..1`) backed by `seg_a_seq`.
        let seg_a_id = b2
            .add_term_with_props(
                QName::local("SegA"),
                TermKind::Element(CompiledElement {
                    // Local name `"SegA"` for first sibling segment.
                    name: QName::local("SegA"),
                    type_ir: CompiledType::Complex(seg_a_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();

        // `SegB/Length`: bounded array (`1..4`) with same local name `"Length"` as `SegA/Length`.
        // `maxOccurs=Some(4)` (> 1) classifies this `Length` as an array requiring `[idx]`.
        let arr_len_id = b2
            .add_term_with_props(
                QName::local("Length"),
                TermKind::Element(CompiledElement {
                    // Local name `"Length"` inside `SegB` (intentionally collides with `SegA/Length`).
                    name: QName::local("Length"),
                    // Simple integer array element.
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    // Bounded array cardinality `1..=4`.
                    min_occurs: 1,
                    max_occurs: Some(4),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // `SegB/Value`: references array `../Length[1]` with `[1]` predicate so it is non-query-style.
        // If `SegA/Length` leaked into `SegB`'s scope, `[1]` would wrongly fail as scalar indexing.
        let arr_user_props = ResolvedProperties {
            length_prop: DfdlProp::parse_with("{ ../Length[1] }", |_| Ok(0)).ok(),
            ..ResolvedProperties::default()
        };
        // Register `Value` (`1..1`, `xs:string`) under `SegB`'s sequence.
        let arr_user_id = b2
            .add_term_with_props(
                QName::local("Value"),
                TermKind::Element(CompiledElement {
                    // Unqualified local name `"Value"`.
                    name: QName::local("Value"),
                    // Simple string payload whose length comes from `../Length[1]`.
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                arr_user_props,
            )
            .unwrap();
        // Wrap `SegB`'s sequence `[Length, Value]` and complex element `SegB`.
        // `seg_b_seq` orders array `Length` before `Value` inside `SegB`.
        let seg_b_seq_id = b2
            .add_term_with_props(
                QName::local("seg_b_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![arr_len_id, arr_user_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex scalar `SegB` (`1..1`) backed by `seg_b_seq`.
        let seg_b_id = b2
            .add_term_with_props(
                QName::local("SegB"),
                TermKind::Element(CompiledElement {
                    // Local name `"SegB"` for second sibling segment.
                    name: QName::local("SegB"),
                    type_ir: CompiledType::Complex(seg_b_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Assemble top-level sequence `[SegA, SegB]` under complex root element `Top`.
        // Both siblings share parent `Top`, testing that `validate_query_style_paths` tracks
        // enclosing complex element identity rather than flattening `Length` globally.
        let top_seq_id = b2
            .add_term_with_props(
                QName::local("top_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![seg_a_id, seg_b_id],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Root element `Top` (`1..1`) wrapping `top_seq`.
        let top_id = b2
            .add_term_with_props(
                QName::local("Top"),
                TermKind::Element(CompiledElement {
                    // Root element name `"Top"`.
                    name: QName::local("Top"),
                    type_ir: CompiledType::Complex(top_seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Finalize `Top` as root and verify path validation succeeds for both sibling scopes.
        // Register `Top` (`NodeId(0)`) as the schema root and compile into `CompiledSchema`.
        b2.set_root(top_id);
        // Act & Assert: `validate_query_style_paths` succeeds for both sibling scopes simultaneously.
        let seg_schema = b2.build().unwrap();
        // Lower `seg_schema` to SIR to obtain mutable `SemanticSchema` for warning/error recording.
        let mut seg_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&seg_schema).unwrap();
        assert!(seg_schema.validate_query_style_paths(&mut seg_sem).is_ok());
    }

    /// Regression guard ensuring `ResolvedProperties` stays compact (`<= 1024` bytes).
    ///
    /// Every `CompiledTerm` stores an `Arc<ResolvedProperties>`, and schemas with thousands of
    /// elements rely on cold/infrequently used fields remaining boxed inside `ext` (`Option<Box<...>>`)
    /// so inline size stays under 1 KiB.
    ///
    /// # Size Invariant
    ///
    /// - Upper bound: `core::mem::size_of::<ResolvedProperties>() <= 1024` bytes.
    #[test]
    fn test_resolved_properties_size_bounded() {
        // Measure inline stack size of `ResolvedProperties` at compile/test time.
        let sz = core::mem::size_of::<ResolvedProperties>();
        // P2-4 reduced ResolvedProperties from >1560 B to 968 B (< 1 KiB).
        assert!(
            sz <= 1024,
            "ResolvedProperties grew unexpectedly large: {} bytes",
            sz
        );
    }

    /// Verifies non-fatal warnings emitted during `validate_query_style_paths`.
    ///
    /// # Setup Topology
    ///
    /// ```text
    /// top (1..1) -> top_seq
    ///   └── arr (0..unbounded) -> arr_seq [discriminator="{ ./dup eq 1 }"]
    ///         ├── dup (leaf_a, 1..1, inputValueCalc="{ fn:count(..) }")
    ///         └── dup (leaf_b, 1..1)
    /// ```
    ///
    /// # Checks Performed
    ///
    /// - Navigating `..` from inside `arr_seq` reaches the enclosing array `arr`, triggering the
    ///   `deprecatedLastUpStepToResolveToArray` warning.
    /// - Evaluating `./dup` against two same-named sibling elements in `arr_seq` triggers a
    ///   query-style ambiguity warning naming `"dup"`.
    /// - Both diagnostics are non-fatal warnings, so `validate_query_style_paths` returns `Ok(())`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Validation)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Up-Step & Query-Style Path Warnings)
    #[test]
    fn test_validate_query_style_paths_emits_upstep_and_ambiguity_warnings() {
        // Arrange: build `top -> arr (0..unbounded) -> arr_seq -> [dup (leaf_a), dup (leaf_b)]`.
        let mut b = crate::schema::builder::SchemaBuilder::new();
        // `leaf_a` uses `fn:count(..)` whose final up-step resolves to enclosing array `arr`.
        // Note: DFDL deprecates `..` as the final step when it resolves to an array element,
        // emitting `deprecatedLastUpStepToResolveToArray` instead of failing compilation.
        let arr_props = ResolvedProperties {
            input_value_calc_prop: DfdlProp::parse_str("{ fn:count(..) }").ok(),
            ..Default::default()
        };
        // `leaf_a`: first `dup` element (`xs:int`, `1..1`) evaluating `{ fn:count(..) }`.
        let leaf_a = b
            .add_term_with_props(
                QName::local("dup"),
                TermKind::Element(CompiledElement {
                    name: QName::local("dup"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                arr_props,
            )
            .unwrap();
        // Second sibling sharing local name `dup` creates an ambiguous multi-match target
        // whenever an unindexed path (`./dup`) resolves inside `arr_seq`.
        let leaf_b = b
            .add_term_with_props(
                QName::local("dup"),
                TermKind::Element(CompiledElement {
                    name: QName::local("dup"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Discriminator on `arr_seq` references `./dup` across both same-named siblings.
        let check_props = ResolvedProperties {
            discriminator: Some("{ ./dup eq 1 }".into()),
            ..Default::default()
        };
        // Sequence `arr_seq` groups `[leaf_a, leaf_b]` and owns the ambiguous discriminator.
        let arr_seq = b
            .add_term_with_props(
                QName::local("arr_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![leaf_a, leaf_b],
                }),
                check_props,
            )
            .unwrap();
        // Unbounded array parent (`0..unbounded`) targeted by `..` inside `leaf_a`.
        let arr_el = b
            .add_term_with_props(
                QName::local("arr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("arr"),
                    type_ir: CompiledType::Complex(arr_seq),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Wrap `arr` in `top_seq` and scalar `top` root element (`1..1`).
        let top_seq = b
            .add_term_with_props(
                QName::local("top_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![arr_el],
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Complex root element `top` (`1..1`) backing `top_seq`.
        let top_el = b
            .add_term_with_props(
                QName::local("top"),
                TermKind::Element(CompiledElement {
                    name: QName::local("top"),
                    type_ir: CompiledType::Complex(top_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties::default(),
            )
            .unwrap();
        // Register root and compile HIR.
        b.set_root(top_el);
        let schema = b.build().unwrap();
        // Act: lower to SIR and run query-style path validation (warnings accumulate on `sem`).
        let mut sem = crate::schema::semantic::SemanticLowerer::lower_ref(&schema).unwrap();
        assert!(schema.validate_query_style_paths(&mut sem).is_ok());
        // Assert: both expected non-fatal warnings were recorded on `SemanticSchema`.
        // 1. Up-step warning from `fn:count(..)` resolving to array `arr`.
        assert!(sem
            .warnings()
            .iter()
            .any(|w| w.contains("deprecatedLastUpStepToResolveToArray")));
        // 2. Query-style ambiguity warning from `./dup` matching two sibling `dup` elements.
        assert!(sem
            .warnings()
            .iter()
            .any(|w| w.contains("query-style") && w.contains("dup")));
    }

    /// Verifies `DfdlProp::parse_str` handling of escaped `{{` braces and unterminated `{` expressions.
    ///
    /// Per DFDL expression syntax rules, a leading `{{` escapes a literal `{` (making the value a
    /// constant string rather than an XPath expression), whereas a single `{` without a matching
    /// closing `}` must fail with `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Cases Covered
    ///
    /// - `"{{hello}"` -> `Constant("{hello}")` (escaped opening brace followed by literal text).
    /// - `"{{"` -> `Constant("{")` (lone escaped opening brace).
    /// - `"{ $x + 1"` -> `Err(DFDLErrorKind::SchemaDefinition)` (unclosed expression delimiter).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Expression Delimiters & Escaped Braces)
    /// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221) (DFDL Expression Syntax)
    #[test]
    fn test_dfdl_prop_parse_with_escaped_and_unterminated() {
        // Escaped `{{` followed by text unescapes to literal `{hello}` constant (`as_constant()` is `Some`).
        let escaped = DfdlProp::parse_str("{{hello}").unwrap();
        assert_eq!(escaped.as_constant().map(|s| s.as_str()), Some("{hello}"));

        // Standalone `{{` unescapes to a single literal `{` constant.
        let just_brace = DfdlProp::parse_str("{{").unwrap();
        assert_eq!(just_brace.as_constant().map(|s| s.as_str()), Some("{"));

        // Unterminated `{ $x + 1` expression has no closing `}` and must surface an SDE.
        let err = DfdlProp::parse_str("{ $x + 1").unwrap_err();
        assert_eq!(err.kind, crate::error::DFDLErrorKind::SchemaDefinition);
    }

    /// Consolidated regression suite for delimiters, escape schemes, query paths, and XSD facets.
    ///
    /// Covers four Wave C2 verification areas:
    /// 1. **Delimiters**: non-ASCII guard in `is_simple_ascii_delimiter`, whitespace-separated
    ///    `%%` literal-percent splitting, `%#rFF;` raw-byte token parsing, surrogate codepoint
    ///    rejection (`%#xD800;`), and EBCDIC `%NL;` candidate filtering (excluding `0x6F` NEL/LF
    ///    ambiguities).
    /// 2. **Escape Schemes**: missing `escapeEscapeCharacter` SDE when input contains the escape
    ///    character, overlapping delimiter prefixes (`:::` against `::`), `GenerateEscapeBlock::WhenNeeded`
    ///    omitting framing when unrequired while adding `[`...`]` and escaping `]`/`\` when needed.
    /// 3. **Path & Expression Typing**: `validate_query_style_paths` skipping `TestKind::Pattern`
    ///    asserts, inferring `xs:decimal` for `div`, and permitting bare array paths directly
    ///    inside `fn:not(/doc/arr)` (effective boolean value) while rejecting nested comparisons
    ///    like `fn:not(/doc/arr eq 1)`.
    /// 4. **Facets**: chained `extra_patterns` conjunction (both regexes must match), numeric
    ///    value-space `enumeration` normalization (`1` == `01`, `2.50` == `2.5`), string vs
    ///    timezone-aware `Date` bounds, decimal precision bounds, and `Double` `totalDigits` /
    ///    `fractionDigits` enforcement.
    ///
    /// # Test Schemas (Section 3)
    ///
    /// ```text
    /// doc (1..1) -> s  -> [a (xs:decimal, ivc="{ xs:int(6) div xs:int(3) }"), b (pattern assert)]
    /// doc (1..1) -> ns -> [arr (0..5, xs:int), flag (xs:boolean, ivc="{ fn:not(...) }")]
    /// ```
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570059) (Simple Type Facets)
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Character Entities)
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Delimiters)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (Escape Schemes)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Path & Expression Validation)
    /// - [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248) (Character Entities & `%NL;`)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Facets & Value-Space Equality)
    #[test]
    fn test_wave_c2_delimiters_escape_paths_and_facets() {
        use crate::encoding::EncodingKind;
        use crate::schema::common::{
            is_simple_ascii_delimiter, parse_single_delim_tokens, split_delimiter_alternatives,
            CompiledDelimiter, CompiledEscapeScheme, DelimToken, EscapeKind, GenerateEscapeBlock,
        };

        // 1. Delimiters: ASCII guard, %% split, %#rXX; raw byte, and EBCDIC %NL; candidate filtering.
        // Non-ASCII `§` cannot use the single-byte ASCII fast path; `"::"` is pure ASCII and can.
        assert!(!is_simple_ascii_delimiter("§"));
        // Two-character ASCII delimiter `"::"` qualifies for the fast ASCII byte-match path.
        assert!(is_simple_ascii_delimiter("::"));
        // Alternative splitter preserves `%%` literal percent and `%SP;` entity tokens across spaces.
        assert_eq!(
            split_delimiter_alternatives("%% %SP; %%"),
            alloc::vec!["%%", "%SP;", "%%"]
        );
        // Raw byte entity `%#rFF;` decodes directly to `DelimToken::RawByte(0xFF)` (not UTF-8).
        assert_eq!(
            parse_single_delim_tokens("%#rFF;").unwrap(),
            alloc::vec![DelimToken::RawByte(0xFF)]
        );
        // UTF-16 surrogate codepoint `%#xD800;` is invalid Unicode scalar value and must error.
        assert!(parse_single_delim_tokens("%#xD800;").is_err());
        // EBCDIC `%NL;` expansion must exclude `0x6F` (invalid/ambiguous NEL/LF byte) from candidates.
        let ebcdic_nl = CompiledDelimiter::compile("%NL;", &EncodingKind::Ebcdic).unwrap();
        // Inspect compiled newline candidates and confirm `0x6F` is never emitted.
        let cands = ebcdic_nl.nl_candidates.unwrap();
        assert!(cands.iter().all(|c| c.as_slice() != b"\x6F"));

        // 2. EscapeScheme: missing escapeEscapeCharacter errors, overlapping delims, WhenNeeded, trailing escape.
        // Configure an `EscapeCharacter` scheme with `/` escape and `escapeEscapeCharacter == None`.
        let no_eec = CompiledEscapeScheme {
            // Character escape mode (no block delimiters).
            escape_kind: EscapeKind::EscapeCharacter,
            // Active escape character is `/`.
            escape_character: Some("/".into()),
            // No escape-escape character configured, so literal `/` in input cannot be escaped.
            escape_escape_character: None,
            // No extra escaped characters beyond active delimiters.
            extra_escaped_characters: alloc::vec![],
            ..Default::default()
        };
        // Escaping literal `/` without `escapeEscapeCharacter` cannot represent `/` and errors.
        assert!(no_eec.escape_text("a/b", None, None, None, None, &[("::", false)]).is_err());
        // Three colons `:::` with delimiter `::` escapes overlapping occurrences greedily as `/:/::x`.
        assert_eq!(
            no_eec.escape_text(":::x", None, None, None, None, &[("::", false)]).unwrap(),
            "/:/::x"
        );
        // Block scheme with `WhenNeeded`:
        // - `"plain"` contains neither delimiter `,` nor block delimiter `[`/`]`/`\`, so no block is emitted.
        // - `"a]b"` contains `escapeBlockEnd` `]`, triggering `[`...`]` wrapping and `\]` escaping.
        // - `"[a]b\\"` contains `[` (triggers wrapping because start delimiter appears), `]`, and trailing `\`.
        let blk = CompiledEscapeScheme {
            // Block escape mode using `[` and `]` framing.
            escape_kind: EscapeKind::EscapeBlock,
            escape_character: None,
            // Backslash `\` escapes embedded `]` and `\` before `]` inside the block.
            escape_escape_character: Some("\\".into()),
            escape_block_start: Some("[".into()),
            escape_block_end: Some("]".into()),
            extra_escaped_characters: alloc::vec![],
            // Emit `[`...`]` only when content triggers escaping rules.
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        // Plain text needs no enclosing `[`...`]` block under `WhenNeeded`.
        assert_eq!(blk.escape_text("plain", None, None, None, None, &[(",", false)]).unwrap(), "plain");
        // Embedded `]` forces block generation and escapes `]` as `\]`.
        assert_eq!(blk.escape_text("a]b", None, None, None, None, &[(",", false)]).unwrap(), "[a\\]b]");
        // Leading `[`, embedded `]`, and trailing `\` are all escaped inside the generated `[`...`]` block.
        assert_eq!(blk.escape_text("[a]b\\", None, None, None, None, &[(",", false)]).unwrap(), "[[a\\]b\\\\]");

        // 3. Query-style validation skips pattern asserts, infers Decimal for `div`, and checks `fn:not`.
        let mut b = crate::schema::builder::SchemaBuilder::new();
        // `xs:int(6) div xs:int(3)` produces `xs:decimal` (per XPath 2.0 numeric `div` rules),
        // matching element `a`'s declared `DfdlSimpleType::Decimal` type.
        let a_props = ResolvedProperties {
            input_value_calc_prop: DfdlProp::parse_str("{ xs:int(6) div xs:int(3) }").ok(),
            ..Default::default()
        };
        // Pattern assert `[0-9]+` is a regex, not an XPath expression, so path validator skips it
        // rather than mis-parsing `[0-9]+` as an XPath predicate.
        let mut pat_props = ResolvedProperties::default();
        pat_props.asserts.push(crate::schema::ir::CompiledAssert {
            // `TestKind::Pattern` evaluates a regex against the lexical representation.
            test_kind: crate::schema::ir::TestKind::Pattern,
            // `[0-9]+` would be invalid XPath if not skipped by `TestKind::Pattern` guard.
            test_expr: "[0-9]+".into(),
            test_ast: None,
            compiled_regex: None,
            failure_type: crate::schema::ir::FailureType::ProcessingError,
            message: None,
        });
        // Add `a` (`xs:decimal`, required scalar) whose `inputValueCalc` performs `div` division.
        let a_id = b
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    // Local name `"a"`, typed `Decimal` (`1..=1`).
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Decimal),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                a_props,
            )
            .unwrap();
        // Add `b` (`xs:string`, required scalar) carrying the `TestKind::Pattern` assert.
        let b_id = b
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    // Local name `"b"`, typed `String` (`1..=1`).
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                pat_props,
            )
            .unwrap();
        // Group `[a, b]` inside sequence `s` and wrap inside complex root `doc`.
        let seq = b
            .add_term(QName::local("s"), TermKind::Sequence(CompiledSequence { members: alloc::vec![a_id, b_id] }))
            .unwrap();
        // Complex root `doc` (`1..=1`) referencing sequence `s`.
        let doc = b
            .add_term(
                QName::local("doc"),
                TermKind::Element(CompiledElement {
                    name: QName::local("doc"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Set `doc` as root, build HIR, lower to SIR, and verify path validation passes.
        b.set_root(doc);
        let sch = b.build().unwrap();
        let mut sch_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&sch).unwrap();
        assert!(sch.validate_query_style_paths(&mut sch_sem).is_ok());

        // Helper closure constructing `/doc/{arr (0..5), flag}` with `flag`'s `inputValueCalc`.
        let build_not_schema = |expr: &str| {
            let mut nb = crate::schema::builder::SchemaBuilder::new();
            // Bounded array `arr` (`0..5`) targeted by `/doc/arr` inside `flag`'s expression.
            let arr_id = nb
                .add_term(
                    QName::local("arr"),
                    TermKind::Element(CompiledElement {
                        // Array element `"arr"` (`xs:int`, `0..=5`).
                        name: QName::local("arr"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                        min_occurs: 0,
                        max_occurs: Some(5),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Boolean element `flag` carrying the `fn:not(...)` expression under test.
            let flag_props = ResolvedProperties {
                input_value_calc_prop: DfdlProp::parse_str(expr).ok(),
                ..Default::default()
            };
            // Scalar boolean `"flag"` (`1..=1`) holding `flag_props`.
            let flag_id = nb
                .add_term_with_props(
                    QName::local("flag"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("flag"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    flag_props,
                )
                .unwrap();
            // Assemble sequence `ns` containing `[arr, flag]` and complex root `doc`.
            let nseq = nb
                .add_term(
                    QName::local("ns"),
                    TermKind::Sequence(CompiledSequence {
                        members: alloc::vec![arr_id, flag_id],
                    }),
                )
                .unwrap();
            // Root element `doc` (`1..=1`) wrapping `ns`.
            let ndoc = nb
                .add_term(
                    QName::local("doc"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("doc"),
                        type_ir: CompiledType::Complex(nseq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            // Finalize root and return built `CompiledSchema`.
            nb.set_root(ndoc);
            nb.build().unwrap()
        };
        // Assert: `fn:not` accepts bare array path sequences (`/doc/arr`) because `fn:not` tests
        // sequence emptiness (effective boolean value), whereas nested comparison `eq`
        // inside `fn:not(/doc/arr eq 1)` requires scalar indexing and fails validation.
        let not_ok = build_not_schema("{ fn:not(/doc/arr) }");
        // Lower and validate `{ fn:not(/doc/arr) }` -> allowed.
        let mut not_ok_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&not_ok).unwrap();
        assert!(not_ok.validate_query_style_paths(&mut not_ok_sem).is_ok());
        // Nested `eq` inside `fn:not` must reject unindexed `/doc/arr`.
        let not_bad = build_not_schema("{ fn:not(/doc/arr eq 1) }");
        // Lower and validate `{ fn:not(/doc/arr eq 1) }` -> rejected as query-style path.
        let mut not_bad_sem = crate::schema::semantic::SemanticLowerer::lower_ref(&not_bad).unwrap();
        assert!(not_bad.validate_query_style_paths(&mut not_bad_sem).is_err());

        // 4. Facets: chained `extra_patterns` ANDed, numeric enum value-space, zoned date, and digits.
        // Pre-compile both `[a-z0-9]+` (`compiled_pattern`) and `[a-z]+[0-9]+` (`extra_patterns`).
        let facets = SimpleTypeFacets {
            // Primary XSD pattern requires alphanumeric characters only.
            pattern: Some("[a-z0-9]+".into()),
            compiled_pattern: crate::pattern::DfdlRegex::new_xsd_pattern("[a-z0-9]+")
                .ok()
                .map(Arc::new),
            // Secondary pattern from base/derived type restriction requires letters then digits.
            extra_patterns: alloc::vec![(
                "[a-z]+[0-9]+".into(),
                crate::pattern::DfdlRegex::new_xsd_pattern("[a-z]+[0-9]+")
                    .ok()
                    .map(Arc::new)
            )]
            .into_boxed_slice(),
            ..Default::default()
        };
        // Both primary pattern `[a-z0-9]+` and extra pattern `[a-z]+[0-9]+` must match:
        // - `"ab12"` satisfies both regexes -> passes.
        assert!(facets.validate_value(&DfdlValue::String("ab12".into())));
        // - `"123"` matches `[a-z0-9]+` but fails `[a-z]+[0-9]+` -> fails.
        assert!(!facets.validate_value(&DfdlValue::String("123".into())));

        // Numeric `enumeration` compares in value space (`"1"` matches `01`, `"2.50"` matches `2.5`).
        let num_enum = SimpleTypeFacets {
            enumeration: alloc::vec!["1".into(), "2.50".into()],
            ..Default::default()
        };
        // Integer `1` matches `"1"`.
        assert!(num_enum.validate_value(&DfdlValue::Int(1)));
        // Zero-padded decimal `"01"` equals `"1"` in numeric value space.
        assert!(num_enum.validate_value(&DfdlValue::Decimal("01".into())));
        // Unpadded decimal `"2.5"` equals `"2.50"` in numeric value space.
        assert!(num_enum.validate_value(&DfdlValue::Decimal("2.5".into())));

        // `minInclusive` applies only to ordered value spaces; non-numeric `String` ignores order bounds.
        let str_ord = SimpleTypeFacets {
            min_inclusive: Some("z".into()),
            ..Default::default()
        };
        // `"a"` < `"z"` lexicographically, yet XSD `xs:string` has no numeric/date order facet check here.
        assert!(str_ord.validate_value(&DfdlValue::String("a".into())));

        // Timezone-aware `xs:date` comparison: `2020-01-01Z` lies within `[+02:00, -02:00]`
        // (since `+02:00` starts at 2019-12-31T22:00Z and `-02:00` at 2020-01-01T02:00Z),
        // whereas `+05:00` (2019-12-31T19:00Z) precedes the `minInclusive` instant.
        let date_ord = SimpleTypeFacets {
            min_inclusive: Some("2020-01-01+02:00".into()),
            max_inclusive: Some("2020-01-01-02:00".into()),
            ..Default::default()
        };
        // `2020-01-01Z` falls inside `[2019-12-31T22:00Z, 2020-01-01T02:00Z]`.
        assert!(date_ord.validate_value(&DfdlValue::Date("2020-01-01Z".into())));
        // `2020-01-01+05:00` falls at 2019-12-31T19:00Z, before `minInclusive`.
        assert!(!date_ord.validate_value(&DfdlValue::Date("2020-01-01+05:00".into())));

        // Decimal bounds check exact scaled precision (`10.000` in `[10.00, 10.01)`, `10.010` excluded).
        let big_bounds = SimpleTypeFacets {
            min_inclusive: Some("10.00".into()),
            max_exclusive: Some("10.01".into()),
            ..Default::default()
        };
        // `10.000 == 10.00` passes `minInclusive`.
        assert!(big_bounds.validate_value(&DfdlValue::Decimal("10.000".into())));
        // `10.010 == 10.01` fails `maxExclusive`.
        assert!(!big_bounds.validate_value(&DfdlValue::Decimal("10.010".into())));

        // `totalDigits=4` and `fractionDigits=2` also enforce precision on IEEE `Double` values
        // (`12.34` has 4 total / 2 fractional digits; `1.2345` has 5 total / 4 fractional digits).
        let digit_facets = SimpleTypeFacets {
            total_digits: Some(4),
            fraction_digits: Some(2),
            ..Default::default()
        };
        // `12.34` passes both constraints.
        assert!(digit_facets.validate_value(&DfdlValue::Double(12.34)));
        // `1.2345` violates both `totalDigits` and `fractionDigits`.
        assert!(!digit_facets.validate_value(&DfdlValue::Double(1.2345)));
    }

    /// Verifies `EscapeCharacterPolicy::All` vs `Delimiters` with distinct `escapeEscapeCharacter`.
    ///
    /// Tests two subtleties of DFDL character escaping when `escapeEscapeCharacter` (`%`) differs
    /// from `escapeCharacter` (`/`):
    /// - Under `EscapeCharacterPolicy::All`, every `escapeEscapeCharacter` preceding a delimiter
    ///   (or run of `escapeEscapeCharacter`s preceding a delimiter) is escaped with `escapeCharacter`
    ///   (`a%,` -> `a/%/,`), while `escapeEscapeCharacter` preceding `escapeCharacter` is doubled
    ///   (`a%/b` -> `a%%/b`).
    /// - Under `EscapeCharacterPolicy::Delimiters`, a standalone `escapeCharacter` not preceding a
    ///   delimiter is left unescaped even when `escapeEscapeCharacter` is `None`, whereas an
    ///   `escapeCharacter` immediately before a delimiter (`a/,c`) requires `escapeEscapeCharacter`
    ///   and errors when it is absent.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Escape Scheme Properties)
    /// - [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161) (`escapeCharacterPolicy` & `escapeEscapeCharacter`)
    #[test]
    fn test_wave_pu26_escape_scheme() {
        use crate::schema::common::{
            CompiledEscapeScheme, EscapeCharacterPolicy, EscapeKind, GenerateEscapeBlock,
        };

        // Arrange: `EscapeCharacterPolicy::All` with `escapeCharacter = '/'` and `escapeEscapeCharacter = '%'`.
        // Note: `All` escapes `escapeEscapeCharacter` whenever it precedes a delimiter, extra
        // escaped char, or `escapeCharacter` itself.
        let mut scheme_all = CompiledEscapeScheme {
            // Character escape mode (`EscapeCharacter`).
            escape_kind: EscapeKind::EscapeCharacter,
            // `All` policy escapes `escapeEscapeCharacter` before `escapeCharacter` as well as delimiters.
            escape_character_policy: EscapeCharacterPolicy::All,
            // Escape character `/` and distinct escape-escape character `%`.
            escape_character: Some("/".into()),
            escape_escape_character: Some("%".into()),
            // No block delimiters or extra escaped characters.
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: Vec::new(),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        // Assert: under `EscapeCharacterPolicy::All`:
        // - `"a%,`": `%` before delimiter `,` is escaped by `/` (`/%`) and `,` is escaped (`/,`) -> `"a/%/,"`.
        // - `"a%%,"`: each `%` in the run before `,` is escaped by `/` -> `"a/%/%/,"`.
        // - `"a%/b"`: `%` right before `escapeCharacter` `/` doubles to `%%` -> `"a%%/b"`.
        // Verify single escapeEscapeCharacter before delimiter `,`.
        assert_eq!(
            scheme_all.escape_text("a%,", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/,"
        );
        // Verify repeated escapeEscapeCharacter run `%%` before delimiter `,`.
        assert_eq!(
            scheme_all.escape_text("a%%,", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/%/,"
        );
        // Verify `%` directly before `escapeCharacter` `/` is doubled under `All`.
        assert_eq!(
            scheme_all.escape_text("a%/b", None, None, None, None, &[(",", false)]).unwrap(),
            "a%%/b"
        );

        // Switch policy to `Delimiters`:
        // - `"a%,`": `,` is a delimiter so `%` is still escaped (`/%`) and `,` is escaped (`/,`).
        // - `"a%/b"`: `/` is NOT followed by a delimiter, so `%` is escaped with `/` (`/%`) and `/` stays literal.
        scheme_all.escape_character_policy = EscapeCharacterPolicy::Delimiters;
        // Delimiter-preceding `%` still gets escaped as `/%` under `Delimiters`.
        assert_eq!(
            scheme_all.escape_text("a%,", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/,"
        );
        // Non-delimiter `/` does not treat `%` as escaping `/`; instead `%` is escaped with `/`.
        assert_eq!(
            scheme_all.escape_text("a%/b", None, None, None, None, &[(",", false)]).unwrap(),
            "a/%/b"
        );
        // Under `Delimiters` with `escapeEscapeCharacter == None`:
        // - `"a/b,c"`: non-delimiter `/` before `b` passes through unescaped; `,` is escaped (`/,`).
        // - `"a/,c"`: `/` directly precedes delimiter `,`, requiring `escapeEscapeCharacter` -> errors.
        let scheme_delim_no_eec = CompiledEscapeScheme {
            // Character escape scheme with `Delimiters` policy and no escape-escape char.
            escape_kind: EscapeKind::EscapeCharacter,
            // Only delimiters (not isolated `/` characters) trigger escaping requirements.
            escape_character_policy: EscapeCharacterPolicy::Delimiters,
            // Escape character `/` without an `escapeEscapeCharacter` (`None`).
            escape_character: Some("/".into()),
            escape_escape_character: None,
            // Block delimiters and extra escaped characters unused.
            escape_block_start: None,
            escape_block_end: None,
            extra_escaped_characters: Vec::new(),
            generate_escape_block: GenerateEscapeBlock::WhenNeeded,
            ..Default::default()
        };
        // Non-delimiter `/` is left unescaped while `,` is escaped as `/,`.
        assert_eq!(
            scheme_delim_no_eec
                .escape_text("a/b,c", None, None, None, None, &[(",", false)])
                .unwrap(),
            "a/b/,c"
        );
        // `/` immediately before delimiter `,` cannot be escaped without `escapeEscapeCharacter`.
        assert!(scheme_delim_no_eec
            .escape_text("a/,c", None, None, None, None, &[(",", false)])
            .is_err());
    }

    /// Verifies `lookup_dfdl_property("floating")` and compile-time XPath function arity checks.
    ///
    /// Checks two schema IR contracts:
    /// - `ResolvedProperties::lookup_dfdl_property("floating")` returns `"no"` by default.
    /// - `validate_query_style_paths` rejects excess compile-time arguments for `fn:true(1)`,
    ///   `fn:abs(-5, 9)`, and `fn:substring('abc', 1, 2, 3)` with `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Validation)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:floating` Property)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property()` Lookup)
    /// - [XPath 2.0](https://www.w3.org/TR/xpath20/) (Standard Function Signatures)
    #[test]
    fn test_wave_pu29_lookup_floating_and_compile_arity() {
        // Assert: default `floating` property value resolves to `"no"` per DFDL §14.2.1.
        // Used by `dfdl:property("floating")` at runtime and schema validation.
        let p = ResolvedProperties::default();
        assert_eq!(p.lookup_dfdl_property("floating").unwrap().as_ref(), "no");

        // Assert: each over-arity function call inside `inputValueCalc` triggers an SDE during validation:
        // - `fn:true(1)` (expected 0 args)
        // - `fn:abs(-5, 9)` (expected 1 arg)
        // - `fn:substring('abc', 1, 2, 3)` (expected 2 or 3 args)
        for bad_expr in ["{ fn:true(1) }", "{ fn:abs(-5, 9) }", "{ fn:substring('abc', 1, 2, 3) }"] {
            // Construct a single-element schema attaching `bad_expr` to `inputValueCalc`.
            let mut b = crate::schema::SchemaBuilder::new();
            // Add scalar `xs:string` element `e` (`1..1`) carrying the invalid arity call.
            let el = b
                .add_term_with_props(
                    QName::local("e"),
                    TermKind::Element(CompiledElement {
                        // Local element name `"e"`.
                        name: QName::local("e"),
                        // Simple `xs:string` type, required scalar `1..=1`.
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        // Parse the DFDL expression string into `DfdlProp` before HIR build.
                        input_value_calc_prop: Some(DfdlProp::parse_str(bad_expr).unwrap()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Build HIR, lower to SIR, and assert `validate_query_style_paths` returns `SchemaDefinition`.
            b.set_root(el);
            let hir = b.build().unwrap();
            let mut sem = crate::schema::semantic::SemanticLowerer::lower_ref(&hir).unwrap();
            // Verify the exact error kind is `DFDLErrorKind::SchemaDefinition`.
            assert_eq!(
                hir.validate_query_style_paths(&mut sem).unwrap_err().kind,
                crate::error::DFDLErrorKind::SchemaDefinition,
                "expected SDE for {}",
                bad_expr
            );
        }
    }

    /// Verifies `ResolvedProperties::binding_namespaces` and `binding_source_line` lookup paths.
    ///
    /// Exercises all three internal states of `ResolvedProperties::ext`:
    /// 1. `ext == None`: fast fallback to `in_scope_namespaces` and `None` source line.
    /// 2. `ext == Some(...)` with empty `binding_ns_envs` / `binding_source_lines`: fast empty-vec
    ///    fallback still returns `in_scope_namespaces` and `None`.
    /// 3. Populated override entries for `PropertyKey::Initiator`: returns the override namespace
    ///    slice and line `Some(77)` for `"initiator"`, while unrelated `"terminator"` still falls
    ///    back to `in_scope_namespaces` and `None`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property Scoping & Defining Format Namespace Context)
    #[test]
    fn test_binding_namespaces_and_source_line_fast_return() {
        // State 1: `ext` is `None`; queries fall back to element `in_scope_namespaces` and `None`.
        // Default `ResolvedProperties` keeps `ext: None` to save heap allocations on common terms.
        let mut p = ResolvedProperties {
            in_scope_namespaces: alloc::vec![(
                alloc::string::String::from("tns"),
                alloc::string::String::from("urn:test:ns"),
            )],
            ..Default::default()
        };
        // Lookup for `"initiator"` sees element-level `in_scope_namespaces` (`tns`) and no source line.
        assert_eq!(
            p.binding_namespaces("initiator"),
            p.in_scope_namespaces.as_slice()
        );
        assert_eq!(p.binding_source_line("initiator"), None);

        // State 2: allocate `ext` with empty binding vectors -> fast empty-vec branch still hits fallback.
        // Calling `ext_mut()` initializes `Box<ResolvedPropertiesExt>` with empty vectors.
        let _ = p.ext_mut();
        // Lookup for `"separator"` takes the fast empty-vec short-circuit without linear scan.
        assert_eq!(
            p.binding_namespaces("separator"),
            p.in_scope_namespaces.as_slice()
        );
        assert_eq!(p.binding_source_line("separator"), None);

        // State 3: attach per-property namespace env and source line overrides for `initiator`.
        // Simulates `initiator` inherited from a `dfdl:defineFormat` with its own `alt:` prefix.
        let override_ns = alloc::vec![(
            alloc::string::String::from("alt"),
            alloc::string::String::from("urn:override"),
        )];
        // Push per-property namespace override and 1-based XML line number `77` for `Initiator`.
        p.ext_mut().binding_ns_envs.push((
            crate::expr::PropertyKey::Initiator.into(),
            override_ns.clone(),
        ));
        // Record 1-based XML line number `77` for the `Initiator` binding.
        p.ext_mut()
            .binding_source_lines
            .push((crate::expr::PropertyKey::Initiator.into(), 77));
        // Assert: `initiator` observes overrides while `terminator` retains base fallback.
        assert_eq!(p.binding_namespaces("initiator"), override_ns.as_slice());
        assert_eq!(p.binding_source_line("initiator"), Some(77));
        // Non-overridden `"terminator"` still falls back to `in_scope_namespaces` and `None`.
        assert_eq!(
            p.binding_namespaces("terminator"),
            p.in_scope_namespaces.as_slice()
        );
        assert_eq!(p.binding_source_line("terminator"), None);
    }

    /// Verifies `SchemaBuilder::build_with_path_validation` preserves pre-build warnings on failure.
    ///
    /// Adds a warning to `SchemaBuilder` before calling `build_with_path_validation()` without
    /// setting a root element, confirming that the returned `Err((_, warns))` retains the
    /// accumulated `"pre-build warning"`.
    ///
    /// # Error Contract
    ///
    /// `build_with_path_validation` returns `Result<SemanticSchema, (DFDLError, Vec<String>)>` so
    /// callers can report accumulated schema warnings even when compilation aborts early.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Compilation Diagnostics)
    #[test]
    fn test_aud01_build_with_path_validation_preserves_warnings_on_build_error() {
        // Arrange: record a pre-build warning on an empty builder (missing root element).
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        builder.add_warning(alloc::string::String::from("pre-build warning"));
        // Act: `build()` fails before lowering because `set_root` was never called.
        let err_res = builder.build_with_path_validation();
        // Extract `(DFDLError, Vec<String>)` from the failure tuple.
        let Err((_, warns)) = err_res else {
            panic!("expected build() failure when no root element is set");
        };
        // Assert: pre-build warning is preserved verbatim in the returned `warns` vector.
        assert_eq!(
            warns,
            alloc::vec![alloc::string::String::from("pre-build warning")]
        );
    }

    /// Verifies `validate_query_style_paths` preserves prior warnings when a later term errors.
    ///
    /// # Setup Topology
    ///
    /// ```text
    /// root (1..1) -> root_seq
    ///   └── arr (0..unbounded) -> inner_seq
    ///         ├── child1 (xs:int, ivc="{ fn:count(..) }" -> emits up-step warning)
    ///         └── child2 (xs:int, ivc="{ bogus:x }"     -> fails unbound prefix)
    /// ```
    ///
    /// # Expected Behavior
    ///
    /// During `build_with_path_validation()`:
    /// - `child1` evaluates `{ fn:count(..) }` (emitting `deprecatedLastUpStepToResolveToArray`).
    /// - `child2` evaluates `{ bogus:x }` with only `xs` bound (triggering a fatal namespace error).
    /// - The returned `Err((_, warns))` must contain both `"pre-build warning"` and the
    ///   `deprecatedLastUpStepToResolveToArray` warning collected before `child2` failed.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema Validation & Diagnostics)
    /// - [DFDL 1.0 §18.5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570224) (Up-Step Path Warnings)
    #[test]
    fn test_aud02_validate_query_style_paths_preserves_warnings_on_error() {
        // Arrange: create builder with an initial pre-build warning.
        let mut builder = crate::schema::builder::SchemaBuilder::new();
        builder.add_warning(alloc::string::String::from("pre-build warning"));

        // Array parent `arr` contains a sequence with `child1` (emits deprecated `..` array
        // warning) followed by `child2` (unbound prefix triggers namespace validation error).
        // `child1`: required scalar `xs:int` whose `fn:count(..)` triggers the up-step warning
        // before `child2` is visited.
        // Pre-parse the AST explicitly via `DfdlProp::expression` so Stage-1/Stage-2 paths inspect it.
        let ivc_expr = crate::expr::parse_expr("fn:count(..)").unwrap();
        let p1 = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::expression("{ fn:count(..) }", ivc_expr)),
            ..Default::default()
        };
        // Register `child1` (`1..1`, `xs:int`) with `p1`.
        let child1 = builder
            .add_term_with_props(
                crate::types::QName::local("child1"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    // Local element QName `"child1"`.
                    name: crate::types::QName::local("child1"),
                    // Simple `xs:int` type.
                    type_ir: crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::Int,
                    ),
                    // Scalar cardinality `1..=1`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p1,
            )
            .unwrap();

        // `child2` uses unbound prefix `bogus:` while `in_scope_namespaces` only binds `xs:`,
        // causing `validate_expression_namespaces` to fail in Stage 2.
        let bad_ivc = crate::expr::parse_expr("bogus:x").unwrap();
        let mut p2 = ResolvedProperties {
            input_value_calc_prop: Some(DfdlProp::expression("{ bogus:x }", bad_ivc)),
            ..Default::default()
        };
        // Bind only `xs` so `in_scope_namespaces` is non-empty (activating Stage-2 QName check)
        // while leaving `bogus` unbound.
        p2.in_scope_namespaces = alloc::vec![(
            alloc::string::String::from("xs"),
            alloc::string::String::from("http://www.w3.org/2001/XMLSchema"),
        )];
        // Register `child2` (`1..1`, `xs:int`) with `p2`.
        let child2 = builder
            .add_term_with_props(
                crate::types::QName::local("child2"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    // Local element QName `"child2"`.
                    name: crate::types::QName::local("child2"),
                    // Simple `xs:int` type.
                    type_ir: crate::schema::ir::CompiledType::Simple(
                        crate::infoset::DfdlSimpleType::Int,
                    ),
                    // Scalar cardinality `1..=1`.
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                p2,
            )
            .unwrap();

        // Group `[child1, child2]` inside `arr` (unbounded array `0..None`).
        let inner_seq = builder
            .add_term(
                crate::types::QName::local("inner_seq"),
                crate::schema::ir::TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![child1, child2],
                }),
            )
            .unwrap();

        // Complex array element `arr` (`0..unbounded`) wrapping `inner_seq`.
        let arr = builder
            .add_term(
                crate::types::QName::local("arr"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    // Local element QName `"arr"`.
                    name: crate::types::QName::local("arr"),
                    // Complex type backing `inner_seq`.
                    type_ir: crate::schema::ir::CompiledType::Complex(inner_seq),
                    // Unbounded array (`minOccurs=0, maxOccurs=unbounded`).
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();

        // Wrap `arr` in `root_seq` and complex scalar `root` element (`1..1`).
        let root_seq = builder
            .add_term(
                crate::types::QName::local("root_seq"),
                crate::schema::ir::TermKind::Sequence(crate::schema::ir::CompiledSequence {
                    members: alloc::vec![arr],
                }),
            )
            .unwrap();

        // Register `root` as the schema root node.
        let root = builder
            .add_term(
                crate::types::QName::local("root"),
                crate::schema::ir::TermKind::Element(crate::schema::ir::CompiledElement {
                    // Root element QName `"root"`.
                    name: crate::types::QName::local("root"),
                    // Complex type backing `root_seq`.
                    type_ir: crate::schema::ir::CompiledType::Complex(root_seq),
                    // Required scalar root (`1..=1`).
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        // Set `root` as the compilation entry point before running build + validation.
        builder.set_root(root);

        // Act: `build_with_path_validation` fails on `child2`'s unbound `bogus` prefix.
        let err_res = builder.build_with_path_validation();
        let Err((_, warns)) = err_res else {
            panic!("expected namespace validation error on child2");
        };
        // Assert: both pre-build warnings and validation warnings flushed prior to failure exist:
        // 1. Pre-build warning recorded on `SchemaBuilder` before `build()`.
        assert!(
            warns.iter().any(|w| w == "pre-build warning"),
            "missing pre-build warning in {:?}",
            warns
        );
        // 2. Path validation warning emitted on `child1` before `child2` aborted validation.
        assert!(
            warns
                .iter()
                .any(|w| w.contains("deprecatedLastUpStepToResolveToArray")),
            "missing path validation warning emitted before error in {:?}",
            warns
        );
    }

    /// Verifies pre-compiled AST retention for escape-scheme expressions and `choiceDispatchKey`.
    ///
    /// Configures a `PropertyStore` with text representation, `escapeKind="escapeCharacter"`,
    /// expression-valued `escapeCharacter`, `escapeEscapeCharacter`, and `choiceDispatchKey`, then
    /// verifies:
    /// - `CompiledEscapeScheme` holds pre-compiled `escape_character_ast` and
    ///   `escape_escape_character_ast`.
    /// - `ResolvedProperties::lookup_dfdl_property_ast` returns `Some(...)` for all three text-mode
    ///   properties, whereas binary representation returns `None` for `escapeCharacter`.
    /// - `SchemaBuilder::build` preserves `escape_scheme` on the built root term.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Escape Scheme Properties)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property()` AST Lookup)
    #[test]
    fn test_dc03_escape_scheme_and_dispatch_key_precompiled_asts() {
        use crate::expr::properties::PropertyStore;
        use crate::schema::ir::{BinaryNumberRep, CompiledElement, CompiledType, TermKind};
        use crate::types::QName;

        // Arrange: build `ResolvedProperties` from `PropertyStore` with dynamic escape & choice keys.
        // Note: `PropertyStore::to_resolved_properties(None)` compiles expression properties using
        // default namespace bindings and attaches pre-parsed ASTs on the escape scheme and props.
        let mut store = PropertyStore::new();
        // Configure text representation and US-ASCII encoding required for escape schemes.
        store.set_property("representation", "text").unwrap();
        store.set_property("encoding", "US-ASCII").unwrap();
        // Enable character escape scheme whose characters are computed dynamically via XPath.
        store.set_property("escapeKind", "escapeCharacter").unwrap();
        // Dynamic `escapeCharacter` expression referencing sibling `../esc`.
        store.set_property("escapeCharacter", "{ ../esc }").unwrap();
        // Dynamic `escapeEscapeCharacter` expression referencing sibling `../eesc`.
        store
            .set_property("escapeEscapeCharacter", "{ ../eesc }")
            .unwrap();
        // Configure dynamic `choiceDispatchKey` expression property referencing `../tag`.
        store.set_property("choiceDispatchKey", "{ ../tag }").unwrap();
        // Compile raw property strings into `ResolvedProperties` without external schema context.
        let props = store.to_resolved_properties(None).unwrap();

        // Assert: escape scheme and property AST lookups expose pre-compiled expression ASTs
        // for `escapeCharacter`, `escapeEscapeCharacter`, and `choiceDispatchKey`.
        let scheme = props.escape_scheme.as_ref().unwrap();
        // Pre-compiled ASTs must be populated directly on `CompiledEscapeScheme`.
        assert!(scheme.escape_character_ast.is_some());
        assert!(scheme.escape_escape_character_ast.is_some());
        // `lookup_dfdl_property_ast` must also surface those pre-compiled ASTs by property name:
        // - `escapeCharacter` returns `Some(...)`.
        assert!(props.lookup_dfdl_property_ast("escapeCharacter").is_some());
        // - `escapeEscapeCharacter` returns `Some(...)`.
        assert!(props
            .lookup_dfdl_property_ast("escapeEscapeCharacter")
            .is_some());
        // - `choiceDispatchKey` returns `Some(...)`.
        assert!(props.lookup_dfdl_property_ast("choiceDispatchKey").is_some());

        // Assert: binary representation has no text escape scheme AST (`lookup_dfdl_property_ast` -> `None`).
        // Even if default/unused escape fields exist, `Representation::Binary` suppresses text escape ASTs.
        let bin_props = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: BinaryNumberRep::Binary,
            ..Default::default()
        };
        assert!(bin_props.lookup_dfdl_property_ast("escapeCharacter").is_none());
        // Assert: `SchemaBuilder::build` retains `escape_scheme` on the compiled root element `r`.
        let mut b = crate::schema::builder::SchemaBuilder::new();
        // Attach the resolved text properties to scalar root element `r` (`xs:int`, `1..1`).
        let root = b
            .add_term_with_props(
                QName::local("r"),
                TermKind::Element(CompiledElement {
                    // Local element QName `"r"`.
                    name: QName::local("r"),
                    // Simple integer type `xs:int` (`1..=1`, non-nillable, no default).
                    type_ir: CompiledType::Simple(crate::infoset::DfdlSimpleType::Int),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap();
        // Build the schema and verify `escape_scheme` survives builder interning/assembly.
        b.set_root(root);
        let built = b.build().unwrap();
        // Root term in compiled `CompiledSchema` must still hold `Some(escape_scheme)`.
        assert!(built.root_term().unwrap().properties.escape_scheme.is_some());
    }
