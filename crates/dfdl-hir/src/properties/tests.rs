//! Unit tests for DFDL Property Resolution, Scoping, and Entity Management.
//!
//! # Architecture Role
//!
//! This test suite exercises the core property subsystem of `dfdl-core` across
//! five collaborating modules under `expr::properties`:
//!
//! - `keys`: canonical `PropertyKey` parsing, `PropertyKeyName` normalization,
//!   namespace classification (`PropertyNamespace`), expression allowance flags,
//!   and single-source inheritance predicates (`is_inheritable`).
//! - `entities`: DFDL string literal entity encoding, decoding, and syntax
//!   validation (character entities, byte entities `%#rNN;`, character class
//!   entities such as `%NL;` / `%WSP;`, and raw whitespace prohibition).
//! - `store`: `PropertyStore` binding storage, B-tree index maintenance,
//!   namespace prefix stripping/resolution, `PropertyMeta` tracking, variable
//!   bindings, per-binding provenance, and atomic capacity-limited merges.
//! - `scope`: `PropertyScope` parent-child lexical inheritance chains and
//!   equivalence between live lookup and materialized `PropertyStore` views.
//! - `resolution`: lowering raw bindings into validated `ResolvedProperties`,
//!   enforcing Schema Definition Errors (SDE) for invalid literals, skip
//!   limits, calendar patterns/epochs, numeric separators, and nil values.
//!
//! # Key Invariants Verified
//!
//! - `PropertyKey::is_inheritable()` and `PropertyStore::merge_parent()` agree
//!   across all DFDL, extension, and XSD internal keys.
//! - `PropertyScope::get_property()` and `PropertyScope::try_materialize()`
//!   produce identical results under `PropertyMergePolicy` precedence rules.
//! - Fallible merge operations (`try_extend`, `try_extend_excluding`,
//!   `try_override_with`, `try_merge_parent`) remain atomic on limit errors.
//! - Per-binding namespace mappings and source line provenance survive merges
//!   even when identical prefixes bind different URIs across schemas.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL String Literals and Entities)
//! - [DFDL 1.0 §7.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570080) (DFDL Scoping Rules)
//! - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property Precedence and Inheritance)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing Properties)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Representation Properties)

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

extern crate alloc;
use alloc::string::{String, ToString};

use dfdl_types::error::DFDLErrorKind;
use dfdl_io::io::traits::ByteOrder;
use crate::ir::{LengthKind, ParseUnparsePolicy};

use super::entities::*;
use super::keys::*;
use super::resolution::*;
use super::scope::*;
use super::store::*;

    /// Verifies `parse_byte_order` accepts canonical DFDL `byteOrder` values
    /// (with surrounding whitespace trimmed) and rejects non-normative aliases.
    ///
    /// Literal and computed `byteOrder` values share this single validator so
    /// static schema attributes and dynamic expression results obey identical
    /// rules. Rejections must surface as `DFDLErrorKind::SchemaDefinition`.
    ///
    /// # Edge Cases Covered
    ///
    /// - Canonical `"bigEndian"` and `" littleEndian "` (whitespace trimmed).
    /// - Shorthand `" LE "` rejected as non-normative.
    /// - Unknown `"middleEndian"` produces `DFDLErrorKind::SchemaDefinition` with message.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`byteOrder` enumeration: `bigEndian`, `littleEndian`)
    #[test]
    fn test_parse_byte_order_accepts_known_and_rejects_unknown() {
        // Canonical values succeed, including trimmed surrounding whitespace.
        assert_eq!(parse_byte_order("bigEndian").unwrap(), ByteOrder::BigEndian);
        assert_eq!(parse_byte_order(" littleEndian ").unwrap(), ByteOrder::LittleEndian);
        // Common shorthand aliases like "LE" are non-normative and rejected.
        assert!(parse_byte_order(" LE ").is_err());
        // Unknown values produce a SchemaDefinition error naming the bad token.
        let err = parse_byte_order("middleEndian").unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(err.to_string().contains("Unknown value for byteOrder property: middleEndian"));
    }

    /// Verifies that static literal `byteOrder` values stored in `PropertyStore`
    /// are validated eagerly during `to_resolved_properties` resolution.
    ///
    /// Ensures invalid static enumerations fail at schema compilation/resolution
    /// time rather than silently falling back to a default byte order.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`byteOrder` validation)
    #[test]
    fn test_static_byte_order_literal_is_validated() {
        // Arrange: construct a store with an invalid static byteOrder literal.
        let mut store = PropertyStore::new();
        store.set_property("byteOrder", "fatEndian").unwrap();
        // Act: attempt static property resolution with no parent scope.
        let err = store.to_resolved_properties(None).unwrap_err();
        // Assert: resolution fails with a diagnostic naming the rejected literal.
        assert!(err.to_string().contains("fatEndian"));
    }

    /// Verifies that DFDL string literal properties prohibit raw XML whitespace
    /// and require explicit DFDL character entities such as `%SP;` instead.
    ///
    /// Covers `escapeCharacter`, `escapeBlockStart`, and `textStringPadCharacter`
    /// under `validate_property_entities()`, contrasting rejected raw spaces
    /// against accepted `%SP;` entity forms.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Whitespace forbidden in DFDL string literals)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Escape scheme properties)
    #[test]
    fn test_property_forbids_literal_whitespace() {
        // Arrange & Act: escapeCharacter with raw space must fail entity validation.
        let mut store = PropertyStore::new();
        store.set_property("escapeCharacter", " ").unwrap();
        let err = store.validate_property_entities().unwrap_err();
        // Assert diagnostic instructs schema authors to use DFDL entities instead of whitespace.
        assert!(err.to_string().contains("must not contain any whitespace"));
        assert!(err.to_string().contains("Use DFDL Entities"));

        // Arrange & Act: escapeBlockStart containing embedded raw spaces must fail.
        let mut store2 = PropertyStore::new();
        store2
            .set_property("escapeBlockStart", "[ start ]")
            .unwrap();
        let err2 = store2.validate_property_entities().unwrap_err();
        assert!(err2.to_string().contains("must not contain any whitespace"));

        // Arrange & Act: textStringPadCharacter with raw space must fail.
        let mut store3 = PropertyStore::new();
        store3.set_property("textStringPadCharacter", " ").unwrap();
        let err3 = store3.validate_property_entities().unwrap_err();
        assert!(err3.to_string().contains("must not contain any whitespace"));

        // Explicit entity %SP; satisfies single-char escapeCharacter property.
        let mut store4 = PropertyStore::new();
        assert!(store4.set_property("escapeCharacter", "%SP;").is_ok());
        assert!(store4.validate_property_entities().is_ok());
        // Embedded %SP; entities inside multi-char escapeBlockStart are permitted.
        let mut store5 = PropertyStore::new();
        assert!(store5
            .set_property("escapeBlockStart", "[%SP;start%SP;]")
            .is_ok());
        assert!(store5.validate_property_entities().is_ok());
    }

    /// Verifies DFDL byte entity (`%#rNN;`) restrictions, single-character
    /// decimal separator constraints, and distinctness between decimal and
    /// grouping separators.
    ///
    /// Byte entities are valid only in `fillByte` (and select raw byte
    /// properties) and must be rejected in character-oriented properties such as
    /// `textStandardDecimalSeparator`. Also checks TDML `DFDL-13-053R` that
    /// `textStandardDecimalSeparator` cannot contain multiple characters or match
    /// `textStandardGroupingSeparator`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570073) (DFDL Byte Entities `%#rNN;`)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardDecimalSeparator` and `textStandardGroupingSeparator`)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) (`TextNumberProps.tdml`)
    #[test]
    fn test_byte_entity_prohibition_and_separator_validation() {
        // Arrange & Act: byte entity %#r2E; in character property textStandardDecimalSeparator must fail.
        let mut store = PropertyStore::new();
        store
            .set_property("textStandardDecimalSeparator", "%#r2E;")
            .unwrap();
        let err = store.validate_property_entities().unwrap_err();
        // Assert error explicitly identifies prohibited DFDL Byte Entity usage.
        assert!(err.to_string().contains("DFDL Byte Entity"));

        // Byte entity %#r20; in fillByte is normative (raw byte property) and must succeed.
        let mut store2 = PropertyStore::new();
        assert!(store2.set_property("fillByte", "%#r20;").is_ok());
        assert!(store2.validate_property_entities().is_ok());

        // More than one char in textStandardDecimalSeparator must fail in resolution
        // (TDML DFDL-13-053R: TextNumberProps.tdml::textStandardDecimalSeparatorOneOnly1/2).
        let mut store2 = PropertyStore::new();
        assert!(store2
            .set_property("textStandardDecimalSeparator", ". , *")
            .is_ok());
        // Assert resolution fails because space-separated list contains >1 separator char.
        let res = store2.to_resolved_properties(None);
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("more than one character"));

        // Duplicate / non-distinct decimal and grouping separators (both '.') are ambiguous
        // when parsing/unparsing numbers and must fail in resolution.
        let mut store3 = PropertyStore::new();
        assert!(store3
            .set_property("textStandardDecimalSeparator", ".")
            .is_ok());
        assert!(store3
            .set_property("textStandardGroupingSeparator", ".")
            .is_ok());
        let res3 = store3.to_resolved_properties(None);
        assert!(res3.is_err());
        assert!(res3
            .unwrap_err()
            .to_string()
            .contains("Non-distinct property"));
    }

    /// Verifies validation of single-character DFDL properties and `nilValue`
    /// whitespace constraints when `nillable="true"` and `nilKind="literalValue"`.
    ///
    /// Tests multi-character literals, multi-entity strings, disallowed character
    /// class entities (`%NL;`), empty strings, valid single-character `%SP;`,
    /// and the rule that whitespace-only literal `nilValue` on a nillable element
    /// triggers a Schema Definition Error unless expressed via entities or when
    /// `nillable="false"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Single-character entity constraints)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`nillable`, `nilKind`, and `nilValue`)
    #[test]
    fn test_single_character_property_validation() {
        // Multi-character literal pad character ("o0", length 2) must fail exact length check.
        let mut store1 = PropertyStore::new();
        store1.set_property("textStringPadCharacter", "o0").unwrap();
        let err1 = store1.validate_property_entities().unwrap_err();
        assert!(err1
            .to_string()
            .contains("Length of string must be exactly 1 character"));

        // Multi-entity pad character ("%HT;%CR;") resolves to 2 characters and must fail.
        let mut store2 = PropertyStore::new();
        store2
            .set_property("textStringPadCharacter", "%HT;%CR;")
            .unwrap();
        let err2 = store2.validate_property_entities().unwrap_err();
        assert!(err2
            .to_string()
            .contains("Length of string must be exactly 1 character"));

        // Character class %NL; expands to multiple newline alternatives and is disallowed.
        let mut store3 = PropertyStore::new();
        store3
            .set_property("textStandardGroupingSeparator", "%NL;")
            .unwrap();
        let err3 = store3.validate_property_entities().unwrap_err();
        assert!(err3.to_string().contains("disallowed character class"));

        // Empty string in textStandardGroupingSeparator fails exact length check at resolution.
        let mut store4 = PropertyStore::new();
        store4
            .set_property("textStandardGroupingSeparator", "")
            .unwrap();
        let err4 = store4.to_resolved_properties(None).unwrap_err();
        assert!(err4
            .to_string()
            .contains("Length of string must be exactly 1 character"));

        // Valid single character entity %SP; represents one space character and passes.
        let mut store5 = PropertyStore::new();
        store5
            .set_property("textStringPadCharacter", "%SP;")
            .unwrap();
        assert!(store5.validate_property_entities().is_ok());

        // P2-8: Whitespace-only nilValue with nilKind="literalValue" rejected as SDE
        // because raw XML whitespace in DFDL string literals is prohibited.
        for ws in ["   ", "\t\n"] {
            let mut store_nil_ws = PropertyStore::new();
            store_nil_ws.set_property("nillable", "true").unwrap();
            store_nil_ws.set_property("nilKind", "literalValue").unwrap();
            store_nil_ws.set_property("nilValue", ws).unwrap();
            // Resolution must raise SchemaDefinition error for each raw whitespace sample.
            let err_ws = store_nil_ws.to_resolved_properties(None).unwrap_err();
            assert_eq!(err_ws.kind, dfdl_types::error::DFDLErrorKind::SchemaDefinition);
        }
        // Using explicit DFDL entity %SP; for nilValue on a nillable element is valid.
        let mut store_nil_sp = PropertyStore::new();
        store_nil_sp.set_property("nillable", "true").unwrap();
        store_nil_sp.set_property("nilKind", "literalValue").unwrap();
        store_nil_sp.set_property("nilValue", "%SP;").unwrap();
        assert!(store_nil_sp.to_resolved_properties(None).is_ok());

        // Non-nillable elements do not enforce nillable nilValue SDE validation.
        let mut store_non_nillable = PropertyStore::new();
        store_non_nillable.set_property("nillable", "false").unwrap();
        store_non_nillable.set_property("nilKind", "literalValue").unwrap();
        store_non_nillable.set_property("nilValue", "   ").unwrap();
        assert!(store_non_nillable.to_resolved_properties(None).is_ok());
    }

    /// Verifies `parseUnparsePolicy` parsing and parent-child compatibility checks.
    ///
    /// Confirms that `parseOnly` and `unparseOnly` map to their corresponding
    /// `ParseUnparsePolicy` variants, unknown values fail, and a child scope
    /// with `unparseOnly` under a `parseOnly` parent is rejected as incompatible.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (Common schema properties)
    #[test]
    fn test_parse_unparse_policy_validation() {
        // Valid policy: parseOnly resolves to ParseUnparsePolicy::ParseOnly.
        let mut store1 = PropertyStore::new();
        store1.set_property("parseUnparsePolicy", "parseOnly").unwrap();
        let resolved = store1.to_resolved_properties(None).unwrap();
        assert_eq!(resolved.parse_unparse_policy, ParseUnparsePolicy::ParseOnly);

        // Valid policy: unparseOnly resolves to ParseUnparsePolicy::UnparseOnly.
        let mut store2 = PropertyStore::new();
        store2.set_property("parseUnparsePolicy", "unparseOnly").unwrap();
        let resolved2 = store2.to_resolved_properties(None).unwrap();
        assert_eq!(resolved2.parse_unparse_policy, ParseUnparsePolicy::UnparseOnly);

        // Invalid policy string must produce an error naming Invalid parseUnparsePolicy.
        let mut store3 = PropertyStore::new();
        store3.set_property("parseUnparsePolicy", "invalid").unwrap();
        let err3 = store3.to_resolved_properties(None).unwrap_err();
        assert!(err3.to_string().contains("Invalid parseUnparsePolicy"));

        // Incompatible parent parseOnly and child unparseOnly policies are rejected
        // because a child cannot be unparseOnly under a parseOnly enclosing component.
        let mut parent_store = PropertyStore::new();
        parent_store.set_property("parseUnparsePolicy", "parseOnly").unwrap();
        let mut child_store = PropertyStore::new();
        child_store.set_property("parseUnparsePolicy", "unparseOnly").unwrap();
        // Resolution with Some(&parent_store) catches the cross-scope conflict.
        let err4 = child_store.to_resolved_properties(Some(&parent_store)).unwrap_err();
        assert!(err4.to_string().contains("Incompatible parseUnparsePolicy"));
    }
    /// Verifies that `fill_byte_defined` tracks explicit `fillByte` presence.
    ///
    /// Unparsing uses `fill_byte_defined` to distinguish an explicitly declared
    /// `fillByte` from the default fallback byte and reject padding when `fillByte`
    /// is undefined in scope.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`fillByte` requirement for alignment/skip padding)
    #[test]
    fn test_fill_byte_defined_flag() {
        // Arrange: fresh store without an explicit fillByte binding.
        let mut store = PropertyStore::new();
        // Assert: fill_byte_defined defaults to false before fillByte is specified.
        assert!(!store.to_resolved_properties(None).unwrap().fill_byte_defined);
        // Act: explicitly bind fillByte to %NUL; and re-resolve.
        store.set_property("fillByte", "%NUL;").unwrap();
        // Assert: fill_byte_defined flips to true so unparsing knows fillByte is in scope.
        assert!(store.to_resolved_properties(None).unwrap().fill_byte_defined);
    }

    /// Verifies that `extend_excluding` copies non-excluded bindings from `st_props`
    /// while omitting keys already defined in `direct_props`.
    ///
    /// Used when merging simpleType-derived format properties into an element
    /// store while skipping properties already defined directly on the element
    /// (represented by the exclusion store).
    ///
    /// # Edge Cases Covered
    ///
    /// - Key present in `direct_props` (`length`) is skipped even if present in `st_props`.
    /// - Key absent from `direct_props` and `target` (`encoding`) is copied.
    /// - Pre-existing key on `target` (`representation`) remains unchanged.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Simple type vs element property precedence)
    #[test]
    fn test_extend_excluding() {
        // Arrange target with an existing property, source simpleType props, and direct element exclusions.
        let mut target = PropertyStore::new();
        target.set_property("representation", "text").unwrap();

        let mut st_props = PropertyStore::new();
        st_props.set_property("length", "10").unwrap();
        st_props.set_property("encoding", "UTF-8").unwrap();

        let mut direct_props = PropertyStore::new();
        direct_props.set_property("length", "{ 2 }").unwrap();

        // Act: copy st_props into target while excluding keys present in direct_props.
        target.extend_excluding(&st_props, &direct_props);

        // Assert:
        // - "length" was excluded because it exists in direct_props
        assert_eq!(target.get_property("length"), None);
        // - "encoding" was inherited from st_props
        assert_eq!(target.get_property("encoding"), Some("UTF-8"));
        // - "representation" already on target was preserved
        assert_eq!(target.get_property("representation"), Some("text"));
    }

    /// Verifies bidirectional round-trip consistency of `decode_dfdl_character_entities`
    /// and `encode_dfdl_character_entities` for newline, NEL, and percent escapes.
    ///
    /// Ensures `%NEL;`, `%LF;`, `%CR;`, `%CR;%LF;`, and `%%` decode to their exact
    /// Unicode code points and re-encode losslessly, including mixed text strings.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (DFDL Character Entities table)
    #[test]
    fn test_dfdl_entities_encode_decode_roundtrip() {
        // Decoding: DFDL mnemonic entities to their exact Unicode scalar equivalents:
        // - %NEL; maps to Unicode Next Line (U+0085)
        assert_eq!(decode_dfdl_character_entities("%NEL;"), "\u{0085}");
        // - %LF; maps to Line Feed (U+000A)
        assert_eq!(decode_dfdl_character_entities("%LF;"), "\n");
        // - %CR; maps to Carriage Return (U+000D)
        assert_eq!(decode_dfdl_character_entities("%CR;"), "\r");
        // - consecutive %CR;%LF; maps to two-character CRLF sequence
        assert_eq!(decode_dfdl_character_entities("%CR;%LF;"), "\r\n");
        // - escaped %% collapses to literal '%'
        assert_eq!(decode_dfdl_character_entities("%%"), "%");

        // Encoding: raw control characters and '%' back into canonical DFDL entities:
        // - U+0085 encodes as %NEL;
        assert_eq!(encode_dfdl_character_entities("\u{0085}"), "%NEL;");
        // - standalone LF and CR encode individually
        assert_eq!(encode_dfdl_character_entities("\n"), "%LF;");
        assert_eq!(encode_dfdl_character_entities("\r"), "%CR;");
        // - CRLF preserves order as %CR;%LF;
        assert_eq!(encode_dfdl_character_entities("\r\n"), "%CR;%LF;");
        // - literal '%' doubles to %%
        assert_eq!(encode_dfdl_character_entities("%"), "%%");
        // - printable ASCII characters remain untouched around encoded entities
        assert_eq!(encode_dfdl_character_entities("hello\nworld%"), "hello%LF;world%%");
    }

    /// Verifies that `PropertyStore::remove_property` deletes both custom keys
    /// and namespace-prefixed DFDL keys.
    ///
    /// Confirms that setting with `dfdl:lengthKind` and querying/removing via
    /// either the prefixed or local name consistently clears the binding.
    #[test]
    fn test_property_store_remove_property() {
        // Arrange: populate one unprefixed custom/ref key and one prefixed DFDL key.
        let mut store = PropertyStore::new();
        store.set_property("ref", "myFormat").unwrap();
        store.set_property("dfdl:lengthKind", "explicit").unwrap();
        // Verify both bindings are readable via unprefixed names before removal.
        assert_eq!(store.get_property("ref"), Some("myFormat"));
        assert_eq!(store.get_property("lengthKind"), Some("explicit"));

        // Act & Assert: remove "ref" and verify absence.
        store.remove_property("ref");
        assert_eq!(store.get_property("ref"), None);

        // Remove using the prefixed form and confirm unprefixed lookup returns None.
        store.remove_property("dfdl:lengthKind");
        assert_eq!(store.get_property("lengthKind"), None);
    }

    /// Verifies namespace-transparent lookup and insertion in `PropertyStore`.
    ///
    /// Regardless of whether a property is stored with `daf:`, `dfdl:`,
    /// `daffodil:`, a custom prefix, or no prefix, `PropertyStore` normalizes
    /// the key to its local name so queries with any prefix find the same value.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (Short-form vs long-form DFDL property attributes)
    #[test]
    fn test_property_store_namespace_transparent_get_and_set() {
        let mut store = PropertyStore::new();
        // Setting with prefix daf: is queryable without prefix, with daf:, with dfdl:, or with daffodil:.
        store
            .set_property("daf:allowExpressionResultCoercion", "false")
            .unwrap();
        // Unprefixed lookup hits the normalized local property name.
        assert_eq!(
            store.get_property("allowExpressionResultCoercion"),
            Some("false")
        );
        // Same-prefix lookup with daf: succeeds.
        assert_eq!(
            store.get_property("daf:allowExpressionResultCoercion"),
            Some("false")
        );
        // Cross-prefix lookups with dfdl: and daffodil: also resolve to the same entry.
        assert_eq!(
            store.get_property("dfdl:allowExpressionResultCoercion"),
            Some("false")
        );
        assert_eq!(
            store.get_property("daffodil:allowExpressionResultCoercion"),
            Some("false")
        );

        // Setting without prefix is queryable with any prefix.
        store
            .set_property("unqualifiedPathStepPolicy", "preferDefaultNamespace")
            .unwrap();
        // Direct unprefixed lookup returns the stored value.
        assert_eq!(
            store.get_property("unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
        // Known extension/standard prefixes strip down to the same local key.
        assert_eq!(
            store.get_property("daf:unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
        assert_eq!(
            store.get_property("dfdl:unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
        // Even an arbitrary custom XML prefix strips to the local key.
        assert_eq!(
            store.get_property("custom:unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
    }

    /// Verifies XML in-scope namespace shadowing via `update_namespaces` and
    /// non-overwriting parent fallback via `extend`.
    ///
    /// Inner XML elements can rebind an existing prefix (`ex1`) via
    /// `update_namespaces`, while `extend` preserves the child's own prefix
    /// declarations and only imports previously unbound prefixes (`ex2`).
    ///
    /// # Normative References
    ///
    /// - [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/) (Namespace prefix scoping)
    #[test]
    fn test_property_store_update_namespaces_and_inheritance() {
        let mut store = PropertyStore::new();
        // Seed default namespace and initial ex1 binding.
        store.add_namespaces(&[
            (String::new(), alloc::string::String::from("urn:default")),
            (alloc::string::String::from("ex1"), alloc::string::String::from("urn:old")),
        ]);

        // Update namespaces simulates an inner element shadowing a prefix and adding ex2.
        store.update_namespaces(&[
            (alloc::string::String::from("ex1"), alloc::string::String::from("http://example.com/new")),
            (alloc::string::String::from("ex2"), alloc::string::String::from("http://example.com/2")),
        ]);

        // Verify ex1 was shadowed while default namespace remained intact:
        let ns = store.in_scope_namespaces();
        // - ex1 now points to the inner element's new URI
        assert_eq!(
            ns.iter().find(|(p, _)| p == "ex1").map(|(_, u)| u.as_str()),
            Some("http://example.com/new")
        );
        // - ex2 was added alongside ex1
        assert_eq!(
            ns.iter().find(|(p, _)| p == "ex2").map(|(_, u)| u.as_str()),
            Some("http://example.com/2")
        );
        // - empty prefix (default XML namespace) was untouched
        assert_eq!(
            ns.iter().find(|(p, _)| p.is_empty()).map(|(_, u)| u.as_str()),
            Some("urn:default")
        );

        // Test extending another store preserves target's existing prefix binding.
        let mut child_store = PropertyStore::new();
        child_store.add_namespaces(&[
            (alloc::string::String::from("ex1"), alloc::string::String::from("http://example.com/child")),
        ]);
        child_store.extend(&store);
        let child_ns = child_store.in_scope_namespaces();
        // Child's own ex1 must NOT be overwritten by parent's ex1.
        assert_eq!(
            child_ns.iter().find(|(p, _)| p == "ex1").map(|(_, u)| u.as_str()),
            Some("http://example.com/child")
        );
        // Unbound ex2 is inherited from parent store.
        assert_eq!(
            child_ns.iter().find(|(p, _)| p == "ex2").map(|(_, u)| u.as_str()),
            Some("http://example.com/2")
        );
    }

    /// Verifies `xs:dateTime` lexical validation across valid/invalid edge cases
    /// and its integration into `binaryCalendarEpoch` property resolution.
    ///
    /// Covers UTC (`Z`), signed offsets (`+02:00`, `-05:00`), negative years,
    /// leap-day `2020-02-29`, midnight `24:00:00`, fractional seconds, and
    /// rejection of malformed dates, out-of-range fields, and missing colons.
    ///
    /// # Normative References
    ///
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (`xs:dateTime` lexical space)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`binaryCalendarEpoch`)
    #[test]
    fn test_is_valid_xs_date_time_and_binary_calendar_epoch() {
        // Valid date times covering UTC, offsets, negative year, leap day, 24:00:00, and naive:
        // - standard UTC timestamp with 'Z'
        assert!(is_valid_xs_date_time("2026-10-07T23:59:59Z"));
        // - positive UTC offset (+02:00)
        assert!(is_valid_xs_date_time("1970-01-01T00:00:00+02:00"));
        // - BCE negative year (-0044) with negative UTC offset (-05:00)
        assert!(is_valid_xs_date_time("-0044-03-15T12:30:00-05:00"));
        // - leap day (Feb 29, 2020) with microsecond fractional seconds
        assert!(is_valid_xs_date_time("2020-02-29T23:59:59.123456Z"));
        // - end-of-day 24:00:00Z representation
        assert!(is_valid_xs_date_time("2020-01-01T24:00:00Z"));
        // - local/naive timestamp without explicit timezone suffix
        assert!(is_valid_xs_date_time("2020-01-01T12:00:00"));

        // Invalid date times:
        // - completely non-date lexical string
        assert!(!is_valid_xs_date_time("notADateTime"));
        // - missing day component (YYYY-MM)
        assert!(!is_valid_xs_date_time("2020-01T12:00:00"));
        // - 2-digit year instead of 4-digit CCYY
        assert!(!is_valid_xs_date_time("20-01-01T12:00:00"));
        // - month out of range (13 and 00)
        assert!(!is_valid_xs_date_time("2020-13-01T12:00:00"));
        assert!(!is_valid_xs_date_time("2020-00-01T12:00:00"));
        // - day out of range (32 and 00)
        assert!(!is_valid_xs_date_time("2020-01-32T12:00:00"));
        assert!(!is_valid_xs_date_time("2020-01-00T12:00:00"));
        // - timezone offset missing mandatory colon (+hh:mm)
        assert!(!is_valid_xs_date_time("2020-01-01T12:00:00+0200"));
        // - trailing decimal point with no fractional digits
        assert!(!is_valid_xs_date_time("2020-01-01T12:00:00."));
        // - missing seconds component
        assert!(!is_valid_xs_date_time("2020-01-01T12:00"));
        // - hour, minute, and second bounds exceeded (25, 60, 61)
        assert!(!is_valid_xs_date_time("2020-01-01T25:00:00"));
        assert!(!is_valid_xs_date_time("2020-01-01T12:60:00"));
        assert!(!is_valid_xs_date_time("2020-01-01T12:00:61"));
        // - hour 24 is only valid with 00:00 minutes/seconds
        assert!(!is_valid_xs_date_time("2020-01-01T24:01:00"));

        // binaryCalendarEpoch property validation accepts standard Unix epoch and rejects invalid strings.
        let mut store_valid = PropertyStore::new();
        store_valid.set_property("binaryCalendarEpoch", "1970-01-01T00:00:00Z").unwrap();
        assert!(store_valid.to_resolved_properties(None).is_ok());

        // Malformed epoch literal must fail during resolution.
        let mut store_invalid = PropertyStore::new();
        store_invalid.set_property("binaryCalendarEpoch", "invalid-epoch").unwrap();
        assert!(store_invalid.to_resolved_properties(None).is_err());
    }

    /// Comprehensive unit test exercising ASCII/Unicode control entity coding,
    /// `PropertyStore` mutation helpers, non-inheritable exclusions, syntax errors,
    /// skip count validation, and `fillByte` encoding constraints.
    ///
    /// Covers nine focused sub-cases:
    /// 1. Full ASCII C0/DEL/`U+2028` entity encoding and round-trip decoding.
    /// 2. `is_empty`, `add_set_variable`, `add_new_variable_instance`, and deferred errors.
    /// 3. `override_with` merging properties, variables, and diagnostics.
    /// 4. `merge_parent` filtering out non-inheritable local properties.
    /// 5. Invalid control chars and disallowed character class entities.
    /// 6. `%ES;` empty entity decoding and hex `%#xNN;` fallback encoding.
    /// 7. `extend_excluding` copying variables, `repValue:*`, and enumerations.
    /// 8. Negative and non-numeric `leadingSkip` / `trailingSkip` rejection.
    /// 9. `fillByte` empty, out-of-range decimal, 6-bit, non-ASCII UTF-8, and multi-char errors.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Control character entities and `%ES;`)
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`setVariable` / `newVariableInstance`)
    /// - [DFDL 1.0 §8](https://daffodil.apache.org/docs/dfdl/#_Toc62570094) (Property inheritance rules)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`leadingSkip`, `trailingSkip`, `fillByte`)
    #[test]
    fn test_property_store_methods_and_character_entities() {
        // 1. All ASCII C0 control characters, DEL, and U+2028 (%LS;) encode and decode round-trip.
        let all_ctrls = "\u{2028}\0\t\x7F\x1B\x07\x08\x0C\x0B\x18\x06\x15\x05\x04\x03\x02\x01\x0E\x0F\x16\x17\x19\x1A\x1C\x1D\x1E\x1F\x10\x11\x12\x13\x14";
        let encoded = encode_dfdl_character_entities(all_ctrls);
        // Unicode Line Separator (U+2028) -> %LS;
        assert!(encoded.contains("%LS;"));
        // Null byte (0x00) -> %NUL;
        assert!(encoded.contains("%NUL;"));
        // Horizontal Tab (0x09) -> %HT;
        assert!(encoded.contains("%HT;"));
        // Delete (0x7F) -> %DEL;
        assert!(encoded.contains("%DEL;"));
        // Escape (0x1B) -> %ESC;
        assert!(encoded.contains("%ESC;"));
        // Bell (0x07) -> %BEL;
        assert!(encoded.contains("%BEL;"));
        // Backspace (0x08) -> %BS;
        assert!(encoded.contains("%BS;"));
        // Form Feed (0x0C) -> %FF;
        assert!(encoded.contains("%FF;"));
        // Vertical Tab (0x0B) -> %VT;
        assert!(encoded.contains("%VT;"));
        // Cancel (0x18) -> %CAN;
        assert!(encoded.contains("%CAN;"));
        // Acknowledge (0x06) -> %ACK;
        assert!(encoded.contains("%ACK;"));
        // Negative Acknowledge (0x15) -> %NAK;
        assert!(encoded.contains("%NAK;"));
        // Enquiry (0x05) -> %ENQ;
        assert!(encoded.contains("%ENQ;"));
        // End of Transmission (0x04) -> %EOT;
        assert!(encoded.contains("%EOT;"));
        // End of Text (0x03) -> %ETX;
        assert!(encoded.contains("%ETX;"));
        // Start of Text (0x02) -> %STX;
        assert!(encoded.contains("%STX;"));
        // Start of Heading (0x01) -> %SOH;
        assert!(encoded.contains("%SOH;"));
        // Shift Out (0x0E) -> %SO;
        assert!(encoded.contains("%SO;"));
        // Shift In (0x0F) -> %SI;
        assert!(encoded.contains("%SI;"));
        // Synchronous Idle (0x16) -> %SYN;
        assert!(encoded.contains("%SYN;"));
        // End of Transmission Block (0x17) -> %ETB;
        assert!(encoded.contains("%ETB;"));
        // End of Medium (0x19) -> %EM;
        assert!(encoded.contains("%EM;"));
        // Substitute (0x1A) -> %SUB;
        assert!(encoded.contains("%SUB;"));
        // File, Group, Record, and Unit Separators (0x1C..0x1F)
        assert!(encoded.contains("%FS;"));
        assert!(encoded.contains("%GS;"));
        assert!(encoded.contains("%RS;"));
        assert!(encoded.contains("%US;"));
        // Data Link Escape (0x10) and Device Controls 1..4 (0x11..0x14)
        assert!(encoded.contains("%DLE;"));
        assert!(encoded.contains("%DC1;"));
        assert!(encoded.contains("%DC2;"));
        assert!(encoded.contains("%DC3;"));
        assert!(encoded.contains("%DC4;"));

        // Round-trip decoding must reconstruct the exact control string.
        let decoded = decode_dfdl_character_entities(&encoded);
        assert_eq!(decoded, all_ctrls);

        // 2. is_empty, add_set_variable, add_new_variable_instance, add_deferred_schema_error
        let mut s = PropertyStore::new();
        assert!(s.is_empty());
        // Adding a setVariable marks the store non-empty and parses QName local_name.
        s.add_set_variable("tns:myVar", "10");
        assert!(!s.is_empty());
        assert_eq!(s.set_variables().len(), 1);
        assert_eq!(s.set_variables()[0].0.local_name, "myVar");

        // Adding newVariableInstance with default expression and deferred schema errors stores them in order.
        s.add_new_variable_instance("ex:newVar", Some("42"));
        assert_eq!(s.new_variable_instances().len(), 1);

        s.add_deferred_schema_error("some error");
        assert_eq!(s.deferred_schema_errors(), &["some error"]);

        // 3. override_with overwrites matching properties and appends distinct variable/error entries.
        let mut other = PropertyStore::new();
        other.set_property("byteOrder", "littleEndian").unwrap();
        other.add_set_variable("otherVar", "99");
        other.add_new_variable_instance("otherInst", None);
        other.add_deferred_schema_error("other error");
        // Apply override_with from other onto s.
        s.override_with(&other);
        // Scalar property from other takes precedence; variable/error lists accumulate.
        assert_eq!(s.get_property("byteOrder"), Some("littleEndian"));
        assert_eq!(s.set_variables().len(), 2);
        assert_eq!(s.new_variable_instances().len(), 2);
        assert_eq!(s.deferred_schema_errors().len(), 2);

        // 4. merge_parent non-inheritable property exclusions (§8.1 / §13)
        let mut parent = PropertyStore::new();
        // Calculated value properties (§17) are element-local.
        parent.set_property("inputValueCalc", "{42}").unwrap();
        parent.set_property("outputValueCalc", "{42}").unwrap();
        // Delimiter properties (§12.2) apply only to the component declaring them.
        parent.set_property("initiator", "%SP;").unwrap();
        parent.set_property("terminator", "%NL;").unwrap();
        // Sequence properties (§14) are group-local.
        parent.set_property("separator", ",").unwrap();
        parent.set_property("sequenceKind", "ordered").unwrap();
        parent.set_property("initiatedContent", "no").unwrap();
        // Choice properties (§15) and hidden group references are local.
        parent.set_property("choiceDispatchKey", "{.}").unwrap();
        parent.set_property("choiceBranchKey", "1").unwrap();
        parent.set_property("hiddenGroupRef", "tns:g").unwrap();
        // Length, array occurrence, fill byte, and prefix properties (§12, §16) do not inherit.
        parent.set_property("length", "10").unwrap();
        parent.set_property("lengthKind", "explicit").unwrap();
        parent.set_property("occursCount", "5").unwrap();
        parent.set_property("occursCountKind", "fixed").unwrap();
        parent.set_property("fillByte", "0").unwrap();
        parent.set_property("prefixLengthType", "tns:len").unwrap();
        // Representation and dfdlx type-value mapping properties are component-local.
        parent.set_property("representation", "binary").unwrap();
        parent.set_property("repType", "tns:rep").unwrap();
        parent.set_property("repValues", "1 2").unwrap();
        // Encoding is inheritable across enclosing schema components.
        parent.set_property("encoding", "UTF-8").unwrap(); // inheritable!

        // Merging parent into child inherits encoding but drops non-inheritable framing/calc keys.
        let mut child = PropertyStore::new();
        child.merge_parent(&parent);
        // Inheritable encoding is preserved on the child.
        assert_eq!(child.get_property("encoding"), Some("UTF-8"));
        // Calculated values do not inherit.
        assert_eq!(child.get_property("inputValueCalc"), None);
        assert_eq!(child.get_property("outputValueCalc"), None);
        // Component-local delimiters and group separators do not inherit.
        assert_eq!(child.get_property("initiator"), None);
        assert_eq!(child.get_property("terminator"), None);
        assert_eq!(child.get_property("separator"), None);
        // Choice dispatch and explicit length do not inherit.
        assert_eq!(child.get_property("choiceDispatchKey"), None);
        assert_eq!(child.get_property("length"), None);

        // 5. Property syntax validation errors: raw control char, %WSP; in escapeCharacter, %NL; in zero rep.
        assert!(validate_dfdl_property_entities("initiator", "bad\x01val").is_err());
        assert!(validate_dfdl_property_entities("escapeCharacter", "%WSP;").is_err());
        assert!(validate_dfdl_property_entities("textStandardZeroRep", "%NL;").is_err());

        // 6. %ES; empty entity decoding and CRLF/control/non-ASCII hex encoding.
        // %ES; decodes to an empty string so "a%ES;b" collapses to "ab".
        assert_eq!(decode_dfdl_character_entities("a%ES;b"), "ab");
        // CRLF, SOH (0x01), and Latin-1/non-ASCII U+0080 encode to their canonical DFDL forms.
        let enc_ctrl = encode_dfdl_character_entities("a\r\nb\x01\u{0080}c");
        assert!(enc_ctrl.contains("%CR;%LF;"));
        assert!(enc_ctrl.contains("%SOH;"));
        assert!(enc_ctrl.contains("%#x80;"));

        // 7. extend_excluding copies variables, repValue:N bindings, and enumerations when unexcluded.
        let mut s_src = PropertyStore::new();
        s_src.add_set_variable("var1", "{1}");
        s_src.add_new_variable_instance("var2", Some("{2}"));
        s_src.set_property("repValue:1", "one").unwrap();
        s_src.set_property("enumeration", "val").unwrap();

        // Empty exclusion store allows every variable, repValue, and enumeration entry to copy over.
        let mut s_dest = PropertyStore::new();
        let s_excl = PropertyStore::new();
        s_dest.extend_excluding(&s_src, &s_excl);
        // Variable bindings copy alongside repValue:1 and enumeration facets.
        assert_eq!(s_dest.set_variables().len(), 1);
        assert_eq!(s_dest.new_variable_instances().len(), 1);
        assert_eq!(s_dest.get_property("repValue:1"), Some("one"));
        assert_eq!(s_dest.get_property("enumeration"), Some("val"));

        // 8. leadingSkip and trailingSkip reject negative numbers and non-integers.
        // leadingSkip must be a non-negative integer.
        let mut s_skips = PropertyStore::new();
        s_skips.set_property("leadingSkip", "-5").unwrap();
        assert!(s_skips.to_resolved_properties(None).is_err());
        s_skips.set_property("leadingSkip", "not_a_number").unwrap();
        assert!(s_skips.to_resolved_properties(None).is_err());

        // trailingSkip enforces the same non-negative integer requirement.
        let mut s_tskip = PropertyStore::new();
        s_tskip.set_property("trailingSkip", "-1").unwrap();
        assert!(s_tskip.to_resolved_properties(None).is_err());
        s_tskip.set_property("trailingSkip", "invalid").unwrap();
        assert!(s_tskip.to_resolved_properties(None).is_err());

        // 9. fillByte validation error branches:
        // - empty string is invalid
        let mut s_fb1 = PropertyStore::new();
        s_fb1.set_property("fillByte", "").unwrap();
        assert!(s_fb1.to_resolved_properties(None).is_err());

        // - non-standard decimal entity %#d999; is invalid
        let mut s_fb2 = PropertyStore::new();
        s_fb2.set_property("fillByte", "%#d999;").unwrap();
        assert!(s_fb2.to_resolved_properties(None).is_err());

        // - 6-bit fixed-width encoding cannot supply a byte-oriented fillByte character
        let mut s_fb3 = PropertyStore::new();
        s_fb3.set_property("encoding", "X-DFDL-6-BIT-DFI-264.2").unwrap();
        s_fb3.set_property("fillByte", "A").unwrap();
        assert!(s_fb3.to_resolved_properties(None).is_err());

        // - U+00E9 encodes to 2 bytes in UTF-8, exceeding single-byte fillByte limit
        let mut s_fb4 = PropertyStore::new();
        s_fb4.set_property("encoding", "UTF-8").unwrap();
        s_fb4.set_property("fillByte", "\u{00E9}").unwrap();
        assert!(s_fb4.to_resolved_properties(None).is_err());

        // - multi-character literal fillByte is rejected
        let mut s_fb5 = PropertyStore::new();
        s_fb5.set_property("fillByte", "ABC").unwrap();
        assert!(s_fb5.to_resolved_properties(None).is_err());
    }

    /// Verifies `PropertyStore` in-scope namespace retention, assertion builder
    /// helpers, and resolution errors for invalid enum property literals.
    ///
    /// Exercises `set_in_scope_namespaces`, `add_assert`, `add_assert_with_kind`,
    /// `bitOrder`, `lengthKind="endOfParent"`, `separatorPosition`, and
    /// `separatorSuppressionPolicy`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert` and `testKind`)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`lengthKind="endOfParent"`)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (`separatorPosition` and `separatorSuppressionPolicy`)
    #[test]
    fn test_property_store_additional_coverage() {
        // 1. In-scope namespaces setter and getter roundtrip preserves supplied pairs.
        let mut store = PropertyStore::new();
        let ns = alloc::vec![("ns1".into(), "http://example.com/1".into())];
        store.set_in_scope_namespaces(ns);
        assert_eq!(store.in_scope_namespaces().len(), 1);

        // 2. Assertion builder methods record both expression and pattern assertions.
        store.add_assert("true()", Some("Assertion message"));
        store.add_assert_with_kind(crate::ir::TestKind::Pattern, "[a-z]+", None);
        // Both assertions are appended to store.asserts.
        assert_eq!(store.asserts.len(), 2);

        // 3. Invalid bitOrder property rejection (only mostSignificantBitFirst / leastSignificantBitFirst are valid).
        let mut s_bo = PropertyStore::new();
        s_bo.set_property("bitOrder", "unknownBitOrder").unwrap();
        assert!(s_bo.to_resolved_properties(None).is_err());

        // 4. lengthKind endOfParent resolves to LengthKind::EndOfParent; unknown values fail.
        let mut s_eop = PropertyStore::new();
        s_eop.set_property("lengthKind", "endOfParent").unwrap();
        let props_eop = s_eop.to_resolved_properties(None).unwrap();
        assert_eq!(props_eop.length_kind, LengthKind::EndOfParent);

        // Unrecognized lengthKind literal triggers an error.
        let mut s_lk_bad = PropertyStore::new();
        s_lk_bad.set_property("lengthKind", "badLengthKind").unwrap();
        assert!(s_lk_bad.to_resolved_properties(None).is_err());

        // 5. Invalid separatorPosition and separatorSuppressionPolicy values are rejected.
        // separatorPosition must be infix, prefix, or postfix.
        let mut s_sp_bad = PropertyStore::new();
        s_sp_bad.set_property("separatorPosition", "badPos").unwrap();
        assert!(s_sp_bad.to_resolved_properties(None).is_err());

        // separatorSuppressionPolicy must be never, trailingEmpty, trailingEmptyStrict, or anyEmpty.
        let mut s_ssp_bad = PropertyStore::new();
        s_ssp_bad.set_property("separatorSuppressionPolicy", "badSSP").unwrap();
        assert!(s_ssp_bad.to_resolved_properties(None).is_err());
    }

    /// Verifies `PropertyKey` parsing, canonical string conversion, unified
    /// typed/string `PropertyStore` access, and hierarchical `PropertyScope`
    /// delegation (`RUST-SCH-02`, `RUST-SCH-04`).
    ///
    /// Confirms that `PropertyScope::get_property` inherits inheritable keys
    /// from parent scopes while blocking non-inheritable local framing keys
    /// such as `initiator`, and that `PropertyScope::materialize` produces an
    /// equivalent flat `PropertyStore`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Hierarchical property scoping)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Inheritable vs local properties)
    #[test]
    fn test_property_key_and_scope() {
        // 1. PropertyKey parsing across unprefixed, dfdl:, dfdlx:, daf:, and unknown keys.
        assert_eq!(PropertyKey::parse("byteOrder"), Some(PropertyKey::ByteOrder));
        assert_eq!(PropertyKey::parse("dfdl:byteOrder"), Some(PropertyKey::ByteOrder));
        assert_eq!(PropertyKey::parse("dfdlx:repType"), Some(PropertyKey::RepType));
        assert_eq!(PropertyKey::parse("daf:layerTransform"), Some(PropertyKey::LayerTransform));
        assert_eq!(PropertyKey::parse("unknownNonStandardProperty"), None);

        // Verify canonical name and inheritable classification.
        assert_eq!(PropertyKey::ByteOrder.as_str(), "byteOrder");
        assert!(PropertyKey::ByteOrder.is_inheritable());
        assert!(!PropertyKey::Initiator.is_inheritable());

        // 2. Unified set, get, and remove in PropertyStore via both PropertyKey and string keys.
        let mut store = PropertyStore::new();
        store.set_property(PropertyKey::ByteOrder, "bigEndian").unwrap();
        store.set_property("dfdl:encoding", "UTF-8").unwrap();
        store.set_property("customProp", "customVal").unwrap();

        // Lookup by PropertyKey and &str return identical values.
        assert_eq!(store.get_property(PropertyKey::ByteOrder), Some("bigEndian"));
        assert_eq!(store.get_property("byteOrder"), Some("bigEndian"));
        assert_eq!(store.get_property(PropertyKey::Encoding), Some("UTF-8"));
        assert_eq!(store.get_property("customProp"), Some("customVal"));

        // Removing via PropertyKey clears the binding.
        store.remove_property(PropertyKey::Encoding);
        assert_eq!(store.get_property(PropertyKey::Encoding), None);

        // 3. PropertyScope hierarchical resolution (RUST-SCH-02)
        let mut parent_store = PropertyStore::new();
        parent_store.set_property(PropertyKey::ByteOrder, "littleEndian").unwrap();
        parent_store.set_property(PropertyKey::Initiator, "[").unwrap();

        let mut child_store = PropertyStore::new();
        child_store.set_property(PropertyKey::Encoding, "ASCII").unwrap();

        // Build two-level parent -> child scope chain.
        let parent_scope = PropertyScope::root(&parent_store);
        let child_scope = parent_scope.child(&child_store);

        // Direct child property resolves locally.
        assert_eq!(child_scope.get_property(PropertyKey::Encoding), Some("ASCII"));
        // Inherited parent property (byteOrder is inheritable) resolves from parent.
        assert_eq!(child_scope.get_property(PropertyKey::ByteOrder), Some("littleEndian"));
        // Non-inheritable property does NOT leak to child scope (§13).
        assert_eq!(child_scope.get_property(PropertyKey::Initiator), None);
        // But parent scope still retains its own non-inheritable property.
        assert_eq!(parent_scope.get_property(PropertyKey::Initiator), Some("["));

        // Materialize child scope into a merged PropertyStore and verify parity.
        let materialized = child_scope.materialize();
        assert_eq!(materialized.get_property(PropertyKey::Encoding), Some("ASCII"));
        assert_eq!(materialized.get_property(PropertyKey::ByteOrder), Some("littleEndian"));
        assert_eq!(materialized.get_property(PropertyKey::Initiator), None);
    }

    /// Verifies that `add_set_variable` and `add_new_variable_instance` resolve
    /// arbitrary XML namespace prefixes against the store's in-scope namespace map.
    ///
    /// Two variables sharing the same local name (`sharedName` or `instVar`)
    /// under different prefixes (`p1` -> `urn:ns1`, `p2` -> `urn:ns2`) must remain
    /// distinct `QName` entries with their resolved namespace URIs preserved.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (Variable `QName` resolution)
    #[test]
    fn test_property_store_resolves_arbitrary_namespace_prefixes_on_variables() {
        // Arrange: register two prefixes bound to distinct namespace URIs.
        let mut store = PropertyStore::new();
        store.add_namespaces(&[
            (String::from("p1"), String::from("urn:ns1")),
            (String::from("p2"), String::from("urn:ns2")),
        ]);
        // Add setVariable and newVariableInstance entries using both prefixes.
        store.add_set_variable("p1:sharedName", "10");
        store.add_set_variable("p2:sharedName", "20");
        store.add_new_variable_instance("p1:instVar", Some("1"));
        store.add_new_variable_instance("p2:instVar", Some("2"));

        // Assert setVariable QNames keep both distinct namespaces:
        // - p1:sharedName resolves to urn:ns1
        assert_eq!(store.set_variables().len(), 2);
        assert_eq!(store.set_variables()[0].0.namespace.as_deref(), Some("urn:ns1"));
        assert_eq!(store.set_variables()[0].0.local_name, "sharedName");
        // - p2:sharedName resolves to urn:ns2
        assert_eq!(store.set_variables()[1].0.namespace.as_deref(), Some("urn:ns2"));
        assert_eq!(store.set_variables()[1].0.local_name, "sharedName");

        // Assert newVariableInstance QNames keep both distinct namespaces:
        // - p1:instVar resolves to urn:ns1 and p2:instVar resolves to urn:ns2
        assert_eq!(store.new_variable_instances().len(), 2);
        assert_eq!(
            store.new_variable_instances()[0].0.namespace.as_deref(),
            Some("urn:ns1")
        );
        assert_eq!(
            store.new_variable_instances()[1].0.namespace.as_deref(),
            Some("urn:ns2")
        );
    }

    /// Verifies internal B-tree lookup index consistency in `PropertyStore`
    /// across insertions, removals, enumerations, `extend`, and `override_with`.
    ///
    /// Because `PropertyStore` maintains positional indices into its binding
    /// vector, removing earlier or middle bindings must rebuild or adjust indices
    /// so all remaining known, custom, and `repValue:*` keys continue to resolve.
    #[test]
    fn test_property_store_btree_index_consistency() {
        // Arrange: populate known, custom, enumeration, and repValue bindings.
        let mut store = PropertyStore::new();
        store.set_property("lengthKind", "explicit").unwrap();
        store.set_property(PropertyKey::Length, "8").unwrap();
        store.set_property("customKey", "v1").unwrap();
        store.add_enumeration("A").unwrap();
        store.add_enumeration("B").unwrap();
        store.add_enumeration_rep("A", "1");

        // Initial lookups must resolve every binding accurately:
        // - standard DFDL known keys
        assert_eq!(store.get_property("lengthKind"), Some("explicit"));
        assert_eq!(store.get_property(PropertyKey::Length), Some("8"));
        // - custom unmapped key
        assert_eq!(store.get_property("customKey"), Some("v1"));
        // - enumeration and representation value mapping
        assert_eq!(store.get_property("enumeration"), Some("A"));
        assert_eq!(store.get_property("repValue:A"), Some("1"));

        // Removing earlier binding rebuilds index so subsequent keys still resolve without index skew.
        store.remove_property("lengthKind");
        assert_eq!(store.get_property("lengthKind"), None);
        assert_eq!(store.get_property(PropertyKey::Length), Some("8"));
        assert_eq!(store.get_property("customKey"), Some("v1"));
        assert_eq!(store.get_property("repValue:A"), Some("1"));

        // Removing middle key by PropertyKey rebuilds index accurately for trailing custom keys.
        store.remove_property(PropertyKey::Length);
        assert_eq!(store.get_property(PropertyKey::Length), None);
        assert_eq!(store.get_property("customKey"), Some("v1"));

        // extend preserves existing "customKey" ("v1") and fills missing "byteOrder",
        // whereas override_with overwrites "customKey" with "v2".
        let mut other = PropertyStore::new();
        other.set_property("customKey", "v2").unwrap();
        other.set_property("byteOrder", "littleEndian").unwrap();
        // Non-overwriting extend keeps v1 and adds byteOrder.
        store.extend(&other);
        assert_eq!(store.get_property("customKey"), Some("v1"));
        assert_eq!(store.get_property("byteOrder"), Some("littleEndian"));

        // Overwriting merge replaces v1 with v2.
        store.override_with(&other);
        assert_eq!(store.get_property("customKey"), Some("v2"));
    }

    /// Verifies that `encode_dfdl_character_entities` encodes ASCII space (`' '`)
    /// as `%SP;` and literal `'%'` as `%%` when adjacent.
    ///
    /// Ensures leading, trailing, and interior spaces around a percent sign do
    /// not merge or lose delimiters during round-trip DFDL literal encoding.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (`%SP;` and `%%` entities)
    #[test]
    fn test_encode_dfdl_entities_spaces() {
        // Every space becomes %SP; and '%' becomes %%, yielding "%SP;%SP;%%%SP;%SP;".
        assert_eq!(encode_dfdl_character_entities("  %  "), "%SP;%SP;%%%SP;%SP;");
    }

    /// Verifies single-source inheritance parity between
    /// `PropertyKey::is_inheritable()` and `PropertyStore::merge_parent()`.
    ///
    /// Tests 50 representative `PropertyKey` variants covering framing, encoding,
    /// delimiters, escape schemes, text numbers, calendars, sequences, choices,
    /// arrays, calculated values, representations, and layers, plus an explicit
    /// check of 20 strictly local (non-inheritable) keys.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property inheritance across schema components)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Per-property scoping rules)
    #[test]
    fn test_property_key_is_inheritable_matches_merge_parent() {
        // Verify all 13 newly non-inheritable keys + other local/inheritable keys match merge_parent().
        let all_keys = [
            // Common representation & encoding (§13.1): all inheritable
            PropertyKey::ByteOrder,
            PropertyKey::BitOrder,
            PropertyKey::Encoding,
            PropertyKey::Utf16Width,
            PropertyKey::EncodingErrorPolicy,
            PropertyKey::OutputNewLine,
            PropertyKey::IgnoreCase,
            // Alignment, skip, and padding (§12.1): alignment/skip/fillByte are local
            PropertyKey::Alignment,
            PropertyKey::AlignmentUnits,
            PropertyKey::LeadingSkip,
            PropertyKey::TrailingSkip,
            PropertyKey::FillByte,
            // Delimiters (§12.2): element/group-local
            PropertyKey::Initiator,
            PropertyKey::Terminator,
            // Length & prefix (§12.3): element-local
            PropertyKey::LengthKind,
            PropertyKey::Length,
            PropertyKey::LengthUnits,
            PropertyKey::PrefixLengthType,
            PropertyKey::PrefixIncludesPrefixLength,
            // Text & escape formatting (§13.2, §13.6): mix of local and inheritable
            // - local representation & text padding/trimming
            PropertyKey::Representation,
            PropertyKey::TextPadKind,
            PropertyKey::TextTrimKind,
            PropertyKey::TextOutputMinLength,
            // - inheritable escapeSchemeRef and textNumberRep vs local textNumberPattern
            PropertyKey::EscapeSchemeRef,
            PropertyKey::TextNumberRep,
            PropertyKey::TextNumberPattern,
            // Calendar pattern (§13.11): local to calendar element
            PropertyKey::CalendarPattern,
            // Sequence group properties (§14): group-local
            PropertyKey::SequenceKind,
            PropertyKey::Separator,
            PropertyKey::SeparatorPosition,
            PropertyKey::SeparatorSuppressionPolicy,
            PropertyKey::InitiatedContent,
            PropertyKey::HiddenGroupRef,
            // Choice group properties (§15): choice/branch-local
            PropertyKey::ChoiceLengthKind,
            PropertyKey::ChoiceLength,
            PropertyKey::ChoiceDispatchKey,
            PropertyKey::ChoiceBranchKey,
            // Array occurs properties (§16): element-local
            PropertyKey::OccursCountKind,
            PropertyKey::OccursCount,
            // Calculated value properties (§17): element-local
            PropertyKey::InputValueCalc,
            PropertyKey::OutputValueCalc,
            // DFDL extension value-mapping properties (dfdlx:): local
            PropertyKey::RepType,
            PropertyKey::RepValues,
            PropertyKey::RepValueRanges,
            // Daffodil layer extension properties (dfdlx: / daf:)
            PropertyKey::Layer,
            PropertyKey::LayerTransform,
            PropertyKey::LayerLength,
            PropertyKey::LayerLengthUnits,
            PropertyKey::LayerBoundaryMark,
            // Diagnostic suppression extension: inheritable across scope
            PropertyKey::SuppressSchemaDefinitionWarnings,
        ];
        // For every key, merge_parent() copies the binding if and only if is_inheritable() is true.
        for key in all_keys {
            // Arrange a parent store with only `key` set.
            let mut parent = PropertyStore::new();
            parent.set_property(key, "test_val").unwrap();
            // Act: merge parent into an empty child store.
            let mut child = PropertyStore::new();
            child.merge_parent(&parent);
            // Assert merge_parent agrees with PropertyKey::is_inheritable().
            assert_eq!(
                child.get_property(key).is_some(),
                key.is_inheritable(),
                "is_inheritable() and merge_parent() disagreed on {:?}",
                key
            );
        }
        // Double-check local-only keys that must never inherit from enclosing components:
        for local_key in [
            // Length & alignment unit keys (§12.1, §12.3)
            PropertyKey::Length,
            PropertyKey::LengthKind,
            PropertyKey::LengthUnits,
            PropertyKey::AlignmentUnits,
            // Occurrence & fill/prefix keys (§12.1, §12.3, §16)
            PropertyKey::OccursCountKind,
            PropertyKey::FillByte,
            PropertyKey::PrefixLengthType,
            PropertyKey::PrefixIncludesPrefixLength,
            // Physical representation & skip/layer/alignment (§12, §13)
            PropertyKey::Representation,
            PropertyKey::LeadingSkip,
            PropertyKey::TrailingSkip,
            PropertyKey::OccursCount,
            PropertyKey::Layer,
            PropertyKey::Alignment,
            // XSD occurrence bounds & nil/pattern local keys (§13.6, §13.11, §13.15)
            PropertyKey::MinOccurs,
            PropertyKey::MaxOccurs,
            PropertyKey::NilValue,
            PropertyKey::NilKind,
            PropertyKey::TextNumberPattern,
            PropertyKey::CalendarPattern,
        ] {
            assert!(!local_key.is_inheritable(), "{:?} must not be inheritable", local_key);
        }
    }

    /// Verifies Wave C1 `PropertyKey::TextStandardBase` round-trip and entity
    /// syntax rules for non-expression braces, numeric entities, and character classes.
    ///
    /// Confirms that:
    /// - `textStandardBase` parses to `PropertyKey::TextStandardBase`.
    /// - Non-expression literal properties (`nilValue`, `fillByte`) accept `'{'`.
    /// - Surrogate/out-of-range `%#x...;`, malformed `%#r...;`, bare `%,`, and
    ///   non-standard `%#dNNN;` entities are rejected.
    /// - Character class entities are blocked in `escapeBlockStart`/`escapeBlockEnd`/`fillByte`,
    ///   while `textStandardZeroRep` forbids `%NL;` but allows `%CR;`, `%LF;`, `%ES;`, `%WSP;`, and `%WSP*;`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072) (Entity syntax and character class restrictions)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`, `textStandardZeroRep`)
    #[test]
    fn test_wave_c1_keys_and_entity_validation() {
        // textStandardBase key mapping round-trips without allocating unknown names.
        assert_eq!(PropertyKey::parse("textStandardBase"), Some(PropertyKey::TextStandardBase));
        assert_eq!(PropertyKey::TextStandardBase.as_str(), "textStandardBase");

        // Non-expression string literal properties treat `{` as plain literal text
        // (only expression-capable properties parse leading `{` as DFDL XPath delimiters).
        assert!(validate_dfdl_property_entities("nilValue", "{nil}").is_ok());
        assert!(validate_dfdl_property_entities("fillByte", "{").is_ok());

        // Reject surrogate/out-of-range #x, non-2-digit #r, %,, and non-standard %#dNNN;:
        // - UTF-16 surrogate code point U+D800 is not a valid XML/Unicode scalar
        assert!(validate_dfdl_property_entities("initiator", "%#xD800;").is_err());
        // - code point above U+10FFFF is out of Unicode range
        assert!(validate_dfdl_property_entities("initiator", "%#x110000;").is_err());
        // - raw byte entity %#rNN; requires exactly two hex digits (1-digit and 3-digit rejected)
        assert!(validate_dfdl_property_entities("initiator", "%#rF;").is_err());
        assert!(validate_dfdl_property_entities("initiator", "%#r123;").is_err());
        // - unescaped '%' followed by non-entity character ',' is malformed
        assert!(validate_dfdl_property_entities("initiator", "%,").is_err());
        // - decimal entity %#d...; is invalid (DFDL uses %#NNN; without 'd')
        assert!(validate_dfdl_property_entities("initiator", "%#d65;").is_err());

        // Character class entities forbidden in escapeBlockStart, escapeBlockEnd, fillByte; only %NL; forbidden in textStandardZeroRep.
        // - %WSP*; represents 0+ whitespace chars, invalid for a fixed block start delimiter
        assert!(validate_dfdl_property_entities("escapeBlockStart", "%WSP*;").is_err());
        // - %NL; is a character class and invalid for escapeBlockEnd and single-byte fillByte
        assert!(validate_dfdl_property_entities("escapeBlockEnd", "%NL;").is_err());
        assert!(validate_dfdl_property_entities("fillByte", "%NL;").is_err());
        // - %NL; is specifically disallowed in textStandardZeroRep
        assert!(validate_dfdl_property_entities("textStandardZeroRep", "%NL;").is_err());
        // %CR;, %LF;, %ES;, %WSP;, and %WSP*; are legal in textStandardZeroRep.
        assert!(
            validate_dfdl_property_entities("textStandardZeroRep", "0 %CR; %LF; %ES; %WSP; %WSP*;")
                .is_ok()
        );
    }

    /// Verifies Wave C1 framing, text, encoding, escape scheme, and calendar
    /// validation during `to_resolved_properties`.
    ///
    /// Covers `fillByte` inheritance and EBCDIC/UTF-16 byte-width rules, bad enum
    /// literals across framing/text/boolean/discriminator properties, missing
    /// `escapeKind` when block escape delimiters are set, leap-year and range
    /// checks in `is_valid_xs_date_time`, literal `{...}` preservation in
    /// `calendarPattern`, and SDE rejection of expressions in `calendarTimeZone`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`fillByte` and `alignment`)
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`encoding` and `outputNewLine`)
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (`escapeKind`, `escapeBlockStart`, `escapeBlockEnd`)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`calendarPattern`, `calendarTimeZone`, `binaryCalendarEpoch`)
    #[test]
    fn test_wave_c1_framing_text_and_calendar_validation() {
        // fillByte inherits from parent when resolving with parent context, decoding %BEL; to 0x07.
        let mut parent = PropertyStore::new();
        assert!(parent.set_property("fillByte", "%BEL;").is_ok());
        let child = PropertyStore::new();
        let resolved_bel = child.to_resolved_properties(Some(&parent));
        assert!(resolved_bel.is_ok());
        if let Ok(r) = resolved_bel {
            // ASCII BEL is byte 0x07 and fill_byte_defined is flagged true.
            assert_eq!(r.fill_byte, 0x07);
            assert!(r.fill_byte_defined);
        }

        // %SP; in EBCDIC-CP-US resolves to EBCDIC space byte 0x40 (not ASCII 0x20).
        let mut ebcdic = PropertyStore::new();
        assert!(ebcdic.set_property("encoding", "EBCDIC-CP-US").is_ok());
        assert!(ebcdic.set_property("fillByte", "%SP;").is_ok());
        if let Ok(r) = ebcdic.to_resolved_properties(None) {
            assert_eq!(r.fill_byte, 0x40);
        }

        // Multi-byte UTF-16 encoding cannot map character fillByte "0" to a single byte.
        let mut utf16 = PropertyStore::new();
        assert!(utf16.set_property("encoding", "UTF-16").is_ok());
        assert!(utf16.set_property("fillByte", "0").is_ok());
        assert!(utf16.to_resolved_properties(None).is_err());

        // Invalid outputNewLine (%NL;, bogus string), zero alignment, unknown/empty encoding,
        // non-standard textTrimKind values, invalid booleans/integers, and bogus testKind fail.
        for (k, v) in [
            // %NL; is ambiguous for outputNewLine (must be %CR;, %LF;, %CR;%LF;, %NEL;, or %LS;)
            ("outputNewLine", "%NL;"),
            ("outputNewLine", "invalid"),
            // Alignment must be a positive integer power of 2 (or 1)
            ("alignment", "0"),
            // Encoding must be a non-empty recognized charset name
            ("encoding", ""),
            ("encoding", "TOTALLY_BOGUS_ENCODING"),
            // textTrimKind only permits "none" and "padChar"
            ("textTrimKind", "head"),
            ("textTrimKind", "tail"),
            ("textTrimKind", "both"),
            // Boolean / integer / testKind enumerations reject malformed values
            ("calendarObserveDST", "maybe"),
            ("binaryBooleanTrueRep", "-1"),
            ("prefixIncludesPrefixLength", "maybe"),
            ("occursCount", "notanint"),
            ("discriminatorTestKind", "bogus"),
        ] {
            let mut s = PropertyStore::new();
            assert!(s.set_property(k, v).is_ok());
            assert!(s.to_resolved_properties(None).is_err(), "expected error for {}={}", k, v);
        }

        // escapeBlockStart/escapeBlockEnd without escapeKind="escapeBlock" must error.
        let mut esc = PropertyStore::new();
        assert!(esc.set_property("escapeBlockStart", "\"").is_ok());
        assert!(esc.set_property("escapeBlockEnd", "\"").is_ok());
        assert!(esc.to_resolved_properties(None).is_err());

        // Strict xs:dateTime validation:
        // - 2023 is not a leap year so Feb 29 fails; 2024 is a leap year so Feb 29 succeeds
        assert!(!is_valid_xs_date_time("2023-02-29T00:00:00"));
        assert!(is_valid_xs_date_time("2024-02-29T00:00:00"));
        // - year 0000 is prohibited in XML Schema 1.0 xs:dateTime
        assert!(!is_valid_xs_date_time("0000-01-01T00:00:00"));
        // - 24:00:00 cannot have non-zero fractional seconds
        assert!(!is_valid_xs_date_time("2023-01-01T24:00:00.5"));
        // - second 60 and timezone offset +15:00 exceed xs:dateTime bounds
        assert!(!is_valid_xs_date_time("2023-01-01T00:00:60"));
        assert!(!is_valid_xs_date_time("2023-01-01T00:00:00+15:00"));

        // calendarPattern preserves `{...}` as literal characters; calendarTimeZone rejects expressions with SDE.
        let mut cal = PropertyStore::new();
        // Set explicit calendarPatternKind so calendarPattern is actively parsed and validated.
        assert!(cal.set_property("calendarPatternKind", "explicit").is_ok());
        assert!(cal.set_property("calendarPattern", "{yyyy-MM-dd}").is_ok());
        // Static IANA/UTC timezone succeeds.
        assert!(cal.set_property("calendarTimeZone", "UTC").is_ok());
        assert!(cal.to_resolved_properties(None).is_ok());
        // Expression syntax `{UTC}` in non-expression calendarTimeZone raises SchemaDefinition error.
        assert!(cal.set_property("calendarTimeZone", "{UTC}").is_ok());
        assert_eq!(
            cal.to_resolved_properties(None).unwrap_err().kind,
            dfdl_types::error::DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies Wave C1 text number rounding, quoted pattern literals, zero-rep
    /// separator collisions, discriminator cardinality, and `setVariable` syntax checks.
    ///
    /// Confirms that:
    /// - `textNumberRounding="explicit"` requires a positive `textNumberRoundingIncrement`.
    /// - Single-quoted substrings in `textNumberPattern` are treated as literals.
    /// - Decoded entities inside `textStandardZeroRep` colliding with `textStandardDecimalSeparator` fail.
    /// - Multiple discriminators (`discriminator_count > 1`) on one component fail.
    /// - Malformed expressions in `dfdl:setVariable` are reported instead of ignored.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Single discriminator per annotation point)
    /// - [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090) (`dfdl:setVariable` expression validation)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text number rounding, pattern quoting, and zero rep)
    #[test]
    fn test_wave_c1_number_text_and_calc_validation() {
        // Explicit rounding without increment or with non-positive increment (-1) fails.
        let mut r1 = PropertyStore::new();
        assert!(r1.set_property("textNumberRounding", "explicit").is_ok());
        // Missing textNumberRoundingIncrement while rounding is explicit -> error.
        assert!(r1.to_resolved_properties(None).is_err());
        // Negative increment is invalid even when explicitly specified -> error.
        assert!(r1.set_property("textNumberRoundingIncrement", "-1").is_ok());
        assert!(r1.to_resolved_properties(None).is_err());

        // Quoted `'is negative!'` and `'text'` in textNumberPattern are literals, not pattern tokens:
        // - subpattern with quoted negative suffix
        let mut p1 = PropertyStore::new();
        assert!(p1.set_property("textNumberPattern", "**######;*/$###### 'is negative!'").is_ok());
        assert!(p1.to_resolved_properties(None).is_ok());
        // - negative subpattern containing only quoted literal text
        let mut p2 = PropertyStore::new();
        assert!(p2.set_property("textNumberPattern", "#;'text'").is_ok());
        assert!(p2.to_resolved_properties(None).is_ok());

        // Decoded/split textStandardZeroRep (%#x2E; == '.') colliding with decimal separator '.' must fail.
        let mut z1 = PropertyStore::new();
        assert!(z1.set_property("textStandardDecimalSeparator", ".").is_ok());
        assert!(z1.set_property("textStandardZeroRep", "0 %#x2E;").is_ok());
        assert!(z1.to_resolved_properties(None).is_err());

        // Multiple discriminators (> 1) on a single schema component are rejected per DFDL §7.3.
        let mut d1 = PropertyStore::new();
        d1.discriminator_count = 2;
        assert!(d1.to_resolved_properties(None).is_err());

        // Unparseable expression in setVariable fails instead of being silently swallowed.
        let mut sv = PropertyStore::new();
        sv.add_set_variable("v", "{ /unterminated( }");
        assert!(sv.to_resolved_properties(None).is_err());
    }

    /// Verifies Wave C4B P2-4 and P2-5: normative `PropertyKey::TextStandardBase`
    /// plus newly added keys, rejection of non-normative aliases (`textNumberBase`,
    /// `BE`/`LE`, `MSBF`/`LSBF`, `textPadChar`), and `binaryPackedSignCodes` validation.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`byteOrder` and `bitOrder`)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (`textStandardBase`)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryPackedSignCodes`)
    #[test]
    fn test_wave_c4b_property_keys_and_strict_resolution() {
        // Non-normative "textNumberBase" is not recognized; normative "textStandardBase" is.
        assert_eq!(PropertyKey::parse("textNumberBase"), None);
        assert_eq!(
            PropertyKey::parse("textStandardBase"),
            Some(PropertyKey::TextStandardBase)
        );
        // Verify round-trip parsing and inheritable flags for extension and local keys.
        for (k, exp_inh) in [
            // Inheritable extension and DFDL keys:
            (PropertyKey::AlignmentKind, true),
            (PropertyKey::BinaryCalendarEpoch, true),
            (PropertyKey::TextBidi, true),
            (PropertyKey::DecimalSigned, true),
            // Non-inheritable element-local keys:
            (PropertyKey::LengthPattern, false),
            (PropertyKey::Floating, false),
        ] {
            assert_eq!(PropertyKey::parse(k.as_str()), Some(k));
            assert_eq!(k.is_inheritable(), exp_inh);
        }

        // Reject shorthand aliases BE/LE, MSBF/LSBF, textPadChar fallback, and malformed binaryPackedSignCodes.
        for (k, v) in [("byteOrder", "BE"), ("byteOrder", "LE"), ("bitOrder", "MSBF"), ("bitOrder", "LSBF")] {
            let mut st = PropertyStore::new();
            assert!(st.set_property(k, v).is_ok());
            // Shorthand alias must fail resolution with a SchemaDefinition error.
            assert!(st.to_resolved_properties(None).is_err());
        }
        // Non-normative textPadChar does not override normative textStringPadCharacter default (" ").
        let mut pad_st = PropertyStore::new();
        assert!(pad_st.set_property("textPadChar", "_").is_ok());
        assert_eq!(pad_st.to_resolved_properties(None).unwrap().text_pad_char, " ");

        // Malformed binaryPackedSignCodes (must be 4 valid hex nibble sign codes) fails.
        let mut psc_bad = PropertyStore::new();
        assert!(psc_bad.set_property("binaryPackedSignCodes", "BAD").is_ok());
        assert!(psc_bad.to_resolved_properties(None).is_err());
    }

    /// Verifies `leadingSkip` and `trailingSkip` implementation-limit enforcement
    /// when `alignmentUnits="bits"`.
    ///
    /// With default `max_skip_length_in_bytes` equal to 1024 bytes (8192 bits),
    /// bit skip counts up to `8192` must succeed while `8193` bits must fail.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`alignmentUnits`, `leadingSkip`, `trailingSkip`)
    #[test]
    fn test_wave_pu24_resolve_framing_bit_unit_skip_limits() {
        // Default max_skip_length_in_bytes is 1024 bytes (= 8192 bits).
        for (key, val, expect_ok) in [
            // 2048 bits (256 bytes) is well within the 8192-bit cap
            ("leadingSkip", "2048", true),
            // 8192 bits (1024 bytes) sits on the exact inclusive boundary
            ("trailingSkip", "8192", true),
            // 8193 bits exceeds 1024 bytes by 1 bit and must be rejected
            ("leadingSkip", "8193", false),
            ("trailingSkip", "8193", false),
        ] {
            // Arrange store with bit-unit alignment and boundary skip value.
            let mut st = PropertyStore::new();
            st.set_property("alignmentUnits", "bits").unwrap();
            st.set_property(key, val).unwrap();
            // Act & Assert: 8192 bits passes, 8193 bits exceeds 1024-byte limit.
            let res = st.to_resolved_properties(None);
            assert_eq!(res.is_ok(), expect_ok, "mismatch for {}={}", key, val);
        }
    }

    /// Verifies Wave PU28 `binaryFloatRep` expression handling, `calendarPattern`
    /// syntax validation, and `calendarTimeZone` validity checks (`P1-28`, `P1-29`, `P1-30`).
    ///
    /// Confirms that:
    /// - `binaryFloatRep` accepts dynamic DFDL expressions (`{ 'ieee' }`) and
    ///   rejects unknown literals (`vaxFloat`) with a `SchemaDefinition` error.
    /// - `calendarPattern` rejects invalid pattern letters (`T` unquoted),
    ///   unterminated quotes, literal-only strings, and empty patterns.
    /// - Invalid IANA/offset `calendarTimeZone` names (`Mars/Olympus`) raise SDE.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryFloatRep`)
    /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (`calendarPattern` and `calendarTimeZone`)
    #[test]
    #[allow(clippy::unwrap_used)]
    fn test_wave_pu28_binary_float_rep_and_calendar_validation() {
        // P1-28: binaryFloatRep accepts DFDL expressions and rejects invalid literals.
        let mut bfr_expr = PropertyStore::new();
        bfr_expr.set_property("binaryFloatRep", "{ 'ieee' }").unwrap();
        let resolved_bfr = bfr_expr.to_resolved_properties(None).unwrap();
        // Resolved property retains expression status and raw text for runtime evaluation.
        assert!(resolved_bfr
            .binary_float_rep_prop()
            .is_some_and(dfdl_core::schema::types::DfdlProp::is_expression));
        assert_eq!(
            resolved_bfr.lookup_dfdl_property("binaryFloatRep").unwrap(),
            "{ 'ieee' }"
        );
        // Invalid static literal triggers SchemaDefinition error.
        let mut bfr_bad = PropertyStore::new();
        bfr_bad.set_property("binaryFloatRep", "vaxFloat").unwrap();
        assert_eq!(
            bfr_bad.to_resolved_properties(None).unwrap_err().kind,
            dfdl_types::error::DFDLErrorKind::SchemaDefinition
        );

        // P1-29: calendarPattern rejects:
        // - unquoted 'T' (not an ICU calendar pattern letter)
        // - unterminated single-quote literal "'abc"
        // - literal-only pattern "'2024'" with no date/time fields
        // - empty pattern ""
        for bad_pat in ["yyyy-MM-ddTHH:mm:ss", "yyyy-MM-dd'abc", "'2024'", ""] {
            let mut cp = PropertyStore::new();
            cp.set_property("calendarPatternKind", "explicit").unwrap();
            cp.set_property("calendarPattern", bad_pat).unwrap();
            assert_eq!(
                cp.to_resolved_properties(None).unwrap_err().kind,
                dfdl_types::error::DFDLErrorKind::SchemaDefinition,
                "expected SDE for {}",
                bad_pat
            );
        }
        // Quoted `'T'` ISO separator pattern is valid because 'T' is escaped inside single quotes
        // and the pattern contains real calendar field letters (yyyy, MM, dd, HH, mm, ss).
        let mut cp_ok = PropertyStore::new();
        cp_ok.set_property("calendarPatternKind", "explicit").unwrap();
        cp_ok.set_property("calendarPattern", "yyyy-MM-dd'T'HH:mm:ss").unwrap();
        assert!(cp_ok.to_resolved_properties(None).is_ok());

        // P1-30: Invalid calendarTimeZone raises SDE during resolution
        // because "Mars/Olympus" is neither a valid IANA zone nor a numeric GMT offset.
        let mut tz_bad = PropertyStore::new();
        tz_bad.set_property("calendarTimeZone", "Mars/Olympus").unwrap();
        assert_eq!(
            tz_bad.to_resolved_properties(None).unwrap_err().kind,
            dfdl_types::error::DFDLErrorKind::SchemaDefinition
        );
    }

    /// Verifies `PropertyKey::allows_expression()`, `PropertyKey::namespace()`,
    /// and `dfdl_core::expr::properties::entities::property_allows_expressions()` metadata generated by the property table.
    ///
    /// Confirms all 20 expression-capable DFDL properties report `allows_expression() == true`,
    /// checks the four `PropertyNamespace` buckets (`Dfdl`, `DfdlOrExtension`,
    /// `Extension`, `XsdInternal`), and validates `property_allows_expressions`
    /// with and without `dfdl:` prefixes.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (Properties that accept DFDL expressions)
    #[test]
    fn test_define_dfdl_properties_allows_expression_and_namespaces() {
        // Representative list of DFDL properties supporting runtime/compile-time `{ ... }` expressions.
        let expected_expr_keys = [
            // Common representation & encoding properties
            "byteOrder",
            "encoding",
            "outputNewLine",
            // Length & array occurrence count properties
            "length",
            "occursCount",
            // Binary float & calendar language properties
            "binaryFloatRep",
            "calendarLanguage",
            // Choice dispatch & calculated value expressions
            "choiceDispatchKey",
            "inputValueCalc",
            "outputValueCalc",
            // Delimiters & escape characters
            "initiator",
            "terminator",
            "separator",
            "escapeCharacter",
            "escapeEscapeCharacter",
            // Text number & boolean representations
            "textStandardDecimalSeparator",
            "textStandardGroupingSeparator",
            "textStandardExponentRep",
            "textBooleanTrueRep",
            "textBooleanFalseRep",
        ];
        // Each key must parse cleanly and permit DFDL expressions.
        for key in expected_expr_keys {
            let pk = PropertyKey::parse(key).unwrap();
            assert!(pk.allows_expression(), "{} must allow expression", key);
        }
        // Non-normative alias must not parse.
        assert_eq!(PropertyKey::parse("textNumberBase"), None);
        // Standard DFDL property namespace tier
        assert_eq!(
            PropertyKey::EscapeCharacterPolicy.namespace(),
            PropertyNamespace::Dfdl
        );
        // Properties accepted in either dfdl: or extension namespace
        assert_eq!(
            PropertyKey::EmptyElementParsePolicy.namespace(),
            PropertyNamespace::DfdlOrExtension
        );
        // Daffodil-specific extension property tier
        assert_eq!(
            PropertyKey::AlignmentKind.namespace(),
            PropertyNamespace::Extension
        );
        // XSD structural/facet attribute tier
        assert_eq!(
            PropertyKey::MinOccurs.namespace(),
            PropertyNamespace::XsdInternal
        );
        // Helper property_allows_expressions strips prefixes and checks static vs dynamic properties.
        assert!(dfdl_core::expr::properties::entities::property_allows_expressions("delimiter"));
        assert!(dfdl_core::expr::properties::entities::property_allows_expressions("dfdl:initiator"));
        assert!(!dfdl_core::expr::properties::entities::property_allows_expressions("dfdl:encodingErrorPolicy"));
    }

    /// Verifies `PropertyKeyName` conversions, `get_property_or_inherited`,
    /// `get_property_or_alternative`, and `PropertyScope` inheritance exclusions.
    ///
    /// Covers four aspects:
    /// 1. `From` conversions (`PropertyKey`, `&PropertyKey`, `&str`, `String`, `&String`)
    ///    and custom vs XSD facet inheritance classification.
    /// 2. `PropertyStore::get_property_or_inherited` local hit vs parent fallback vs missing.
    /// 3. `PropertyStore::get_property_or_alternative` primary-before-fallback priority.
    /// 4. `PropertyScope::get_property` and `get_property_or_alternative` blocking
    ///    non-inheritable known keys (`nilValue`) and custom facet keys (`minLength`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property inheritance and lookup order)
    #[test]
    fn test_property_key_name_homogeneous_lookup_and_fallbacks() {
        // 1. PropertyKeyName constructors, conversions, and single-source inheritance checks.
        // Convert from owned PropertyKey, borrowed &PropertyKey, prefixed &str, and owned String.
        let k_from_enum: PropertyKeyName = PropertyKey::NilValue.into();
        let k_from_ref: PropertyKeyName = (&PropertyKey::NilValue).into();
        let k_from_str: PropertyKeyName = "dfdl:nilValue".into();
        let k_from_string: PropertyKeyName = String::from("nilValue").into();
        // Custom/XSD facet names not in PropertyKey fall back to the Custom variant.
        let owned_custom = String::from("ns:xsdLength");
        let k_custom_ref: PropertyKeyName = (&owned_custom).into();
        let k_custom_owned: PropertyKeyName = owned_custom.into();

        // All known forms normalize to PropertyKeyName::known(PropertyKey::NilValue).
        assert_eq!(k_from_enum, PropertyKeyName::known(PropertyKey::NilValue));
        assert_eq!(k_from_enum, k_from_ref);
        assert_eq!(k_from_enum, k_from_str);
        assert_eq!(k_from_enum, k_from_string);
        assert_eq!(k_from_enum.as_known(), Some(PropertyKey::NilValue));
        // nilValue is element-local and must not inherit.
        assert!(!k_from_enum.is_inheritable());

        // Custom XSD facet keys strip prefix and remain non-inheritable, while arbitrary custom keys inherit.
        assert_eq!(k_custom_ref, k_custom_owned);
        assert_eq!(k_custom_owned.as_str(), "xsdLength");
        assert_eq!(k_custom_owned.as_known(), None);
        // XSD facet key and "assert" are explicitly excluded from inheritance.
        assert!(!k_custom_owned.is_inheritable());
        assert!(!PropertyKeyName::from("assert").is_inheritable());
        // Unknown user-defined custom property names default to inheritable.
        assert!(PropertyKeyName::from("customInheritableProp").is_inheritable());

        // 2. get_property_or_inherited across PropertyKey, PropertyKeyName, and &str keys.
        let mut parent = PropertyStore::new();
        parent.set_property(PropertyKey::NilValue, "%ES;").unwrap();
        parent.set_property(PropertyKey::CalendarTimeZone, "UTC").unwrap();
        parent.set_property("customInheritableProp", "p_custom").unwrap();
        parent.set_property("minLength", "4").unwrap();

        let mut child = PropertyStore::new();
        child.set_property(PropertyKey::NilValue, "NIL").unwrap();

        // Child overrides nilValue ("NIL" shadows parent "%ES;").
        assert_eq!(
            child.get_property_or_inherited(PropertyKey::NilValue, Some(&parent)),
            Some("NIL")
        );
        // Prefixed key resolves inheritable calendarTimeZone from parent.
        assert_eq!(
            child.get_property_or_inherited("dfdl:calendarTimeZone", Some(&parent)),
            Some("UTC")
        );
        // Lookup with no parent store (None) returns local value only.
        assert_eq!(
            child.get_property_or_inherited(PropertyKeyName::known(PropertyKey::NilValue), None),
            Some("NIL")
        );
        // Unset key in both child and parent returns None.
        assert_eq!(
            child.get_property_or_inherited(PropertyKey::CalendarLanguage, Some(&parent)),
            None
        );

        // 3. get_property_or_alternative primary hit + fallback hit + absent.
        let mut store = PropertyStore::new();
        store.set_property(PropertyKey::LayerTransform, "base64").unwrap();
        // When primary Layer is absent, fallback LayerTransform is returned.
        assert_eq!(
            store.get_property_or_alternative(PropertyKey::Layer, PropertyKey::LayerTransform),
            Some("base64")
        );
        // Once primary PropertyKey::Layer is set, it takes precedence over LayerTransform.
        store.set_property(PropertyKey::Layer, "gzip").unwrap();
        assert_eq!(
            store.get_property_or_alternative(PropertyKey::Layer, PropertyKey::LayerTransform),
            Some("gzip")
        );
        // Custom string fallback works identically when primary key is unset.
        store.set_property("facetLength", "12").unwrap();
        assert_eq!(
            store.get_property_or_alternative("xsdLength", "facetLength"),
            Some("12")
        );
        // Returns None when neither primary nor alternative key exists.
        assert_eq!(
            store.get_property_or_alternative("totalDigits", "maxLength"),
            None
        );

        // 4. PropertyScope::get_property & get_property_or_alternative respect inheritance exclusions.
        let parent_scope = PropertyScope::root(&parent);
        let child_scope = parent_scope.child(&child);
        // Inheritable known and custom properties propagate through PropertyScope.
        assert_eq!(
            child_scope.get_property(PropertyKey::CalendarTimeZone),
            Some("UTC")
        );
        assert_eq!(child_scope.get_property("customInheritableProp"), Some("p_custom"));
        // Non-inheritable known key (nilValue) uses child's own value, and facet key (minLength) does not inherit.
        assert_eq!(child_scope.get_property(PropertyKey::NilValue), Some("NIL"));
        assert_eq!(child_scope.get_property("minLength"), None);
        // Fallback through PropertyScope skips non-inheritable primary "minLength" and finds inherited "calendarTimeZone".
        assert_eq!(
            child_scope.get_property_or_alternative("minLength", PropertyKey::CalendarTimeZone),
            Some("UTC")
        );
    }

    /// Verifies `PropertyMeta` allocation-on-demand, inheritance during `merge_parent`,
    /// and lockstep `set_variable_lines` tracking across `extend_excluding` and `override_with`.
    ///
    /// Ensures that:
    /// - Accessing `meta_mut()` without setting fields keeps `PropertyStore::is_empty()`
    ///   true and equal to `PropertyStore::new()`.
    /// - `merge_parent` inherits document-level metadata (`doc_key`, `target_ns`) while
    ///   dropping element-local metadata (`element_ref`, `form_qualified`, `source_line`).
    /// - `extend_excluding` copies `xsd_raw_type` and `set_variable_lines` in lockstep,
    ///   and `override_with` updates overridden variable source line numbers in place.
    #[test]
    fn test_property_meta_semantics() {
        // Default-initialized meta_mut() leaves store logically empty and equal to new().
        let mut with_default_meta = PropertyStore::new();
        let _ = with_default_meta.meta_mut();
        assert_eq!(PropertyStore::new(), with_default_meta);
        assert!(with_default_meta.is_empty());

        // Populate both document-scoped and element-local metadata on parent.
        let mut parent = PropertyStore::new();
        parent.meta_mut().doc_key = Some(alloc::string::String::from("__doc:parent.xsd"));
        parent.meta_mut().target_ns = Some(alloc::string::String::from("urn:parent"));
        parent.meta_mut().element_ref = Some(alloc::string::String::from("p:ref"));
        parent.meta_mut().form_qualified = true;
        parent.meta_mut().source_line = Some(12);
        // Any populated metadata marks the store as non-empty.
        assert!(!parent.is_empty());

        // merge_parent copies doc_key and target_ns, but leaves element-local metadata unset.
        let mut child = PropertyStore::new();
        child.merge_parent(&parent);
        // Document-scoped identity fields inherit from parent.
        assert_eq!(
            child.meta().doc_key.as_deref(),
            Some("__doc:parent.xsd")
        );
        assert_eq!(child.meta().target_ns.as_deref(), Some("urn:parent"));
        // Element-local reference, qualification, and source line must not inherit.
        assert!(child.meta().element_ref.is_none());
        assert!(!child.meta().form_qualified);
        assert!(child.meta().source_line.is_none());

        // Lockstep variable lines across extend_excluding and override_with:
        // prepare an exclude store and a source store with two setVariables.
        let mut exclude = PropertyStore::new();
        exclude.meta_mut().doc_key = Some(alloc::string::String::from("__doc:exclude"));
        let mut src = PropertyStore::new();
        src.meta_mut().doc_key = Some(alloc::string::String::from("__doc:src"));
        src.meta_mut().xsd_raw_type = Some(alloc::string::String::from("decimal"));
        src.add_set_variable_qname_with_line(dfdl_types::QName::local("v1"), "1", None);
        src.add_set_variable_qname_with_line(dfdl_types::QName::local("v2"), "2", Some(44));

        // extend_excluding carries xsd_raw_type and variable lines without inheriting src doc_key.
        let mut target = PropertyStore::new();
        target.extend_excluding(&src, &exclude);
        // Target's own doc_key remains unset; xsd_raw_type and variable lines are transferred.
        assert!(target.meta().doc_key.is_none());
        assert_eq!(target.meta().xsd_raw_type.as_deref(), Some("decimal"));
        assert_eq!(target.meta().set_variable_lines, alloc::vec![None, Some(44)]);

        // override_with updates v1's source line to Some(99) while preserving v2's Some(44).
        let mut over = PropertyStore::new();
        over.add_set_variable_qname_with_line(dfdl_types::QName::local("v1"), "9", Some(99));
        target.override_with(&over);
        assert_eq!(
            target.meta().set_variable_lines,
            alloc::vec![Some(99), Some(44)]
        );
    }

    /// Verifies whitespace-delimited multi-token validation for `nilValue` when
    /// `nilKind="literalCharacter"`.
    ///
    /// In `literalCharacter` mode, every whitespace-separated token in `nilValue`
    /// must resolve to exactly one character (not `%ES;`, not multi-char `"ab"`,
    /// and not whitespace-only).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (`nilKind="literalCharacter"` single-character token list)
    #[test]
    fn test_literal_character_multi_token_nil_value() {
        // Two single-character tokens '-' and '0' are valid for literalCharacter.
        let mut valid_multi = PropertyStore::new();
        valid_multi.set_property("nillable", "true").unwrap();
        valid_multi.set_property("nilKind", "literalCharacter").unwrap();
        valid_multi.set_property("nilValue", "- 0").unwrap();
        assert!(valid_multi.to_resolved_properties(None).is_ok());

        // Reject multi-character tokens, empty entity %ES;, and whitespace-only nilValue:
        for bad in ["- ab", "%ES;", "   ", "nil %ES;"] {
            let mut store = PropertyStore::new();
            store.set_property("nillable", "true").unwrap();
            store.set_property("nilKind", "literalCharacter").unwrap();
            store.set_property("nilValue", bad).unwrap();
            // Each malformed literalCharacter nilValue must produce a resolution error.
            assert!(
                store.to_resolved_properties(None).is_err(),
                "literalCharacter nilValue '{bad}' must be rejected"
            );
        }
    }

    /// Verifies exact whitespace-delimited token matching for `stringAsXml=true`
    /// inside the `runtimeProperties` extension property.
    ///
    /// Substring lookalikes such as `notstringAsXml=true` or `stringAsXml=trueish`
    /// and `stringAsXml=false` must not enable `ResolvedProperties::string_as_xml`.
    #[test]
    fn test_runtime_properties_string_as_xml_token_exact_match() {
        // Exact token "stringAsXml=true" among other key=value pairs enables string_as_xml.
        let mut exact = PropertyStore::new();
        exact
            .set_property("runtimeProperties", "foo=1 stringAsXml=true bar=2")
            .unwrap();
        assert!(exact.to_resolved_properties(None).unwrap().string_as_xml);

        // Prefix/suffix lookalikes and explicit false must leave string_as_xml false:
        for non_matching in ["notstringAsXml=true", "stringAsXml=trueish", "stringAsXml=false"] {
            let mut store = PropertyStore::new();
            store
                .set_property("runtimeProperties", non_matching)
                .unwrap();
            // Only an exact whitespace-delimited "stringAsXml=true" token enables the flag.
            assert!(
                !store.to_resolved_properties(None).unwrap().string_as_xml,
                "runtimeProperties '{non_matching}' must not set string_as_xml"
            );
        }
    }

    /// Verifies `HIR-04`: fallible `PropertyStore` merge operations remain atomic
    /// when hitting `ImplementationLimit` on maximum binding capacity.
    ///
    /// Sets a test capacity limit of 2 bindings on `base`, snapshots `base`, and
    /// verifies that failing calls to `try_extend`, `try_extend_excluding`,
    /// `try_override_with`, and `try_merge_parent` all return `ImplementationLimit`
    /// without mutating bindings, assertions, or namespaces in `base`.
    #[test]
    fn test_hir04_fallible_merges_are_atomic_under_capacity_limit() {
        // Arrange base with 1 binding, 1 assert, 1 namespace, and cap = 2 bindings.
        let mut base = PropertyStore::new();
        base.set_property("byteOrder", "bigEndian").unwrap();
        base.add_assert("{ . gt 0 }", None);
        base.add_namespaces(&[(
            alloc::string::String::from("p"),
            alloc::string::String::from("urn:base"),
        )]);
        // Restrict total bindings to 2 so merging 3 incoming properties overflows capacity.
        base.set_max_bindings_for_test(2);
        // Snapshot the exact pre-failure state for equality assertions below.
        let snapshot = base.clone();

        // Incoming store carries 3 new bindings (exceeding cap = 2) plus assert & namespace.
        let mut incoming = PropertyStore::new();
        incoming.set_property("encoding", "UTF-8").unwrap();
        incoming.set_property("calendarTimeZone", "UTC").unwrap();
        incoming.set_property("binaryNumberRep", "binary").unwrap();
        incoming.add_assert("{ . lt 10 }", None);
        incoming.add_namespaces(&[(
            alloc::string::String::from("q"),
            alloc::string::String::from("urn:incoming"),
        )]);

        // try_extend must fail with ImplementationLimit and leave base bit-for-bit identical.
        let err = base.try_extend(&incoming).unwrap_err();
        assert_eq!(err.kind, dfdl_types::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);

        // try_extend_excluding must fail atomically with no partial binding/assert/namespace mutation.
        let exclude = PropertyStore::new();
        let err_ex = base.try_extend_excluding(&incoming, &exclude).unwrap_err();
        assert_eq!(err_ex.kind, dfdl_types::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);

        // try_override_with must fail atomically with no partial binding/assert/namespace mutation.
        let err_ov = base.try_override_with(&incoming).unwrap_err();
        assert_eq!(err_ov.kind, dfdl_types::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);

        // try_merge_parent must fail atomically with no partial binding/assert/namespace mutation.
        let err_mp = base.try_merge_parent(&incoming).unwrap_err();
        assert_eq!(err_mp.kind, dfdl_types::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);
    }

    /// Verifies `HIR-02`: centralized precedence matrix (`local > dfdl:ref > parent > doc_default`)
    /// and strict equivalence between live `PropertyScope` lookup and `try_materialize()`.
    ///
    /// Exercises `try_apply_layer(..., PropertyMergePolicy::FillMissing)` for `dfdl:ref`,
    /// builds a `PropertyScope` over `parent` and `local`, checks every key for
    /// exact agreement between `child_scope.get_property` and `materialized.get_property`,
    /// confirms non-inheritable parent keys (`terminator`, `separator`, `length`) do not
    /// leak, and verifies document defaults fill remaining gaps.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (DFDL property precedence matrix)
    #[test]
    fn test_hir02_centralized_precedence_matrix_and_scope_equivalence() {
        // Arrange four precedence tiers: document default, lexical parent, dfdl:ref, and local element.
        // 1) Document default (lowest precedence)
        let mut doc_default = PropertyStore::new();
        doc_default.set_property("byteOrder", "littleEndian").unwrap();
        doc_default.set_property("encoding", "ISO-8859-1").unwrap();
        doc_default.set_property("representation", "text").unwrap();
        doc_default.set_property("initiator", "[").unwrap();

        // 2) Enclosing lexical parent (inheritable keys pass to child; framing keys do not)
        let mut parent = PropertyStore::new();
        parent.set_property("encoding", "US-ASCII").unwrap();
        parent.set_property("terminator", ";").unwrap();
        parent.set_property("separator", ",").unwrap();
        parent.set_property("length", "9").unwrap();

        // 3) Referenced dfdl:defineFormat via dfdl:ref (fills gaps in local without overriding local)
        let mut ref_format = PropertyStore::new();
        ref_format.set_property("representation", "binary").unwrap();
        ref_format.set_property("byteOrder", "bigEndian").unwrap();

        // 4) Local component properties (highest precedence)
        let mut local = PropertyStore::new();
        local.set_property("byteOrder", "littleEndian").unwrap();

        // FillMissing from dfdl:ref: local byteOrder wins, missing representation comes from ref_format.
        local
            .try_apply_layer(&ref_format, crate::properties::PropertyMergePolicy::FillMissing)
            .unwrap();
        // Local byteOrder ("littleEndian") overrides ref_format ("bigEndian").
        assert_eq!(local.get_property("byteOrder"), Some("littleEndian"));
        // Missing local representation is filled from ref_format ("binary").
        assert_eq!(local.get_property("representation"), Some("binary"));

        // LexicalInheritance from parent via live scope & materialized store.
        let root_scope = super::super::PropertyScope::root(&parent);
        let child_scope = root_scope.child(&local);
        let materialized = child_scope.try_materialize().unwrap();

        // Every key must agree between PropertyScope lookup and materialized PropertyStore.
        for k in [
            // Inheritable keys
            "byteOrder",
            "encoding",
            "representation",
            // Non-inheritable parent keys (must return None on child)
            "terminator",
            "separator",
            "length",
            // Document default key (not yet merged into child_scope/materialized)
            "initiator",
        ] {
            assert_eq!(
                child_scope.get_property(k),
                materialized.get_property(k),
                "Scope vs materialize diverged on key '{k}'"
            );
        }
        // Inheritable key came from parent; non-inheritable parent keys did NOT leak:
        // - encoding inherits from parent ("US-ASCII")
        assert_eq!(materialized.get_property("encoding"), Some("US-ASCII"));
        // - terminator, separator, and length stay local to parent
        assert_eq!(materialized.get_property("terminator"), None);
        assert_eq!(materialized.get_property("separator"), None);
        assert_eq!(materialized.get_property("length"), None);

        // Document default fills remaining gaps such as initiator while preserving inherited encoding:
        let mut final_store = materialized;
        final_store.try_extend(&doc_default).unwrap();
        // - initiator comes from doc_default
        assert_eq!(final_store.get_property("initiator"), Some("["));
        // - parent-inherited encoding ("US-ASCII") wins over doc_default ("ISO-8859-1")
        assert_eq!(final_store.get_property("encoding"), Some("US-ASCII"));
    }

    /// Verifies `HIR-03`: per-binding namespace and source-line provenance survives
    /// merges and resolution even when two schemas bind the same prefix to different URIs.
    ///
    /// Here `fmt` defines `length="{ $p:len }"` (line 42) with `p -> urn:ns1`, while
    /// `elem` defines `representation` and `lengthKind` (line 10) with `p -> urn:ns2`.
    /// After `elem.try_extend(&fmt)` and `to_resolved_properties(None)`, `length` must
    /// retain `urn:ns1` and line 42 while `representation` retains `urn:ns2`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570077) (`dfdl:defineFormat` / `dfdl:ref` lexical scope)
    /// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (XPath variable namespace binding in expressions)
    #[test]
    fn test_hir03_per_binding_provenance_preserved_on_prefix_collision() {
        // Arrange format store with prefix "p" -> "urn:ns1" and length expression at line 42.
        let mut fmt = PropertyStore::new();
        fmt.set_in_scope_namespaces(alloc::vec![(
            alloc::string::String::from("p"),
            alloc::string::String::from("urn:ns1"),
        )]);
        // Attach provenance (line 42, fmt's namespace map) directly to the "length" binding.
        fmt.set_property_with_provenance("length", "{ $p:len }", Some(42), None)
            .unwrap();

        // Arrange element store with colliding prefix "p" -> "urn:ns2" at line 10.
        let mut elem = PropertyStore::new();
        elem.set_in_scope_namespaces(alloc::vec![(
            alloc::string::String::from("p"),
            alloc::string::String::from("urn:ns2"),
        )]);
        // Attach elem's own provenance (line 10, urn:ns2) to representation and lengthKind.
        elem.set_property_with_provenance("representation", "text", Some(10), None)
            .unwrap();
        elem.set_property_with_provenance("lengthKind", "explicit", Some(10), None)
            .unwrap();

        // Act: extend element store from format store (inherits "length" without overwriting local keys).
        elem.try_extend(&fmt).unwrap();

        // Assert pre-resolution per-binding provenance keeps both namespaces and line 42 separate:
        // - "length" inherited from fmt retains p -> urn:ns1 and line 42
        assert_eq!(
            elem.binding_namespaces("length"),
            &[(
                alloc::string::String::from("p"),
                alloc::string::String::from("urn:ns1")
            )]
        );
        assert_eq!(elem.binding_source_line("length"), Some(42));
        // - "representation" defined locally on elem retains p -> urn:ns2
        assert_eq!(
            elem.binding_namespaces("representation"),
            &[(
                alloc::string::String::from("p"),
                alloc::string::String::from("urn:ns2")
            )]
        );

        // Assert resolved properties preserve length's original namespace and source line
        // even after lowering into ResolvedProperties.
        let resolved = elem.to_resolved_properties(None).unwrap();
        assert_eq!(
            resolved.binding_namespaces("length"),
            &[(
                alloc::string::String::from("p"),
                alloc::string::String::from("urn:ns1")
            )]
        );
        assert_eq!(resolved.binding_source_line("length"), Some(42));
    }

    /// Verifies `DefinedProperties` bitset bounds, word boundaries, `from_stores` local-only
    /// filtering, and `ResolvedProperties::lookup_dfdl_property` rejecting defaulted properties.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn test_defined_properties_bitset_and_lookup_sde() {
        use super::keys::DefinedProperties;

        // EMPTY has no keys set; ALL has every declared key set.
        assert!(!DefinedProperties::EMPTY.is_all());
        assert!(DefinedProperties::ALL.is_all());
        for &key in PropertyKey::ALL {
            assert!(!DefinedProperties::EMPTY.contains(key));
            assert!(DefinedProperties::ALL.contains(key));
        }

        // Insert and query across all three 64-bit words (first, boundary, last variants).
        let mut set = DefinedProperties::EMPTY;
        let samples = [
            PropertyKey::ALL[0],
            PropertyKey::ALL[63],
            PropertyKey::ALL[64],
            PropertyKey::ALL[127],
            PropertyKey::ALL[128],
            PropertyKey::ALL[PropertyKey::COUNT - 1],
        ];
        for key in samples {
            assert!(!set.contains(key));
            set.insert(key);
            assert!(set.contains(key));
        }

        // `from_stores` copies inheritable parent keys but excludes local-only parent keys.
        let mut parent = PropertyStore::new();
        parent.set_property("encoding", "US-ASCII").unwrap();
        parent.set_property("leadingSkip", "4").unwrap();
        parent.set_property("initiator", "[").unwrap();
        let mut child = PropertyStore::new();
        child.set_property("lengthKind", "explicit").unwrap();
        child.set_property("length", "2").unwrap();
        let from = crate::properties::defined_properties_from_stores(&child, Some(&parent));
        assert!(from.contains(PropertyKey::LengthKind));
        assert!(from.contains(PropertyKey::Length));
        assert!(from.contains(PropertyKey::Encoding));
        assert!(!from.contains(PropertyKey::LeadingSkip));
        assert!(!from.contains(PropertyKey::Initiator));

        // `lookup_dfdl_property` must raise SDE for defaulted properties not defined in scope.
        let resolved = child.to_resolved_properties(Some(&parent)).unwrap();
        assert_eq!(resolved.lookup_dfdl_property("encoding").unwrap(), "US-ASCII");
        assert_eq!(
            resolved.lookup_dfdl_property("bitOrder").unwrap_err().kind,
            dfdl_types::error::DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            resolved.lookup_dfdl_property("alignment").unwrap_err().kind,
            dfdl_types::error::DFDLErrorKind::SchemaDefinition
        );
        assert_eq!(
            resolved.lookup_dfdl_property("leadingSkip").unwrap_err().kind,
            dfdl_types::error::DFDLErrorKind::SchemaDefinition
        );
    }
