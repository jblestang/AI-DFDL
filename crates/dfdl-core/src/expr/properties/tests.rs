//! Unit tests for DFDL Property Resolution, Scoping, and Entity Management.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

extern crate alloc;
use alloc::string::{String, ToString};

use crate::error::DFDLErrorKind;
use crate::io::traits::ByteOrder;
use crate::schema::ir::{LengthKind, ParseUnparsePolicy};

use super::entities::*;
use super::keys::*;
use super::resolution::*;
use super::scope::*;
use super::store::*;

    /// Literal and computed byteOrder values share one validator (DFDL §13.1).
    #[test]
    fn test_parse_byte_order_accepts_known_and_rejects_unknown() {
        assert_eq!(parse_byte_order("bigEndian").unwrap(), ByteOrder::BigEndian);
        assert_eq!(parse_byte_order(" littleEndian ").unwrap(), ByteOrder::LittleEndian);
        assert!(parse_byte_order(" LE ").is_err());
        let err = parse_byte_order("middleEndian").unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::SchemaDefinition);
        assert!(err.to_string().contains("Unknown value for byteOrder property: middleEndian"));
    }

    #[test]
    fn test_static_byte_order_literal_is_validated() {
        let mut store = PropertyStore::new();
        store.set_property("byteOrder", "fatEndian").unwrap();
        let err = store.to_resolved_properties(None).unwrap_err();
        assert!(err.to_string().contains("fatEndian"));
    }

    #[test]
    fn test_property_forbids_literal_whitespace() {
        let mut store = PropertyStore::new();
        // escapeCharacter with raw space must fail
        store.set_property("escapeCharacter", " ").unwrap();
        let err = store.validate_property_entities().unwrap_err();
        assert!(err.to_string().contains("must not contain any whitespace"));
        assert!(err.to_string().contains("Use DFDL Entities"));

        // escapeBlockStart with raw space must fail
        let mut store2 = PropertyStore::new();
        store2
            .set_property("escapeBlockStart", "[ start ]")
            .unwrap();
        let err2 = store2.validate_property_entities().unwrap_err();
        assert!(err2.to_string().contains("must not contain any whitespace"));

        // textStringPadCharacter with raw space must fail
        let mut store3 = PropertyStore::new();
        store3.set_property("textStringPadCharacter", " ").unwrap();
        let err3 = store3.validate_property_entities().unwrap_err();
        assert!(err3.to_string().contains("must not contain any whitespace"));

        // Entity %SP; must succeed
        let mut store4 = PropertyStore::new();
        assert!(store4.set_property("escapeCharacter", "%SP;").is_ok());
        assert!(store4.validate_property_entities().is_ok());
        let mut store5 = PropertyStore::new();
        assert!(store5
            .set_property("escapeBlockStart", "[%SP;start%SP;]")
            .is_ok());
        assert!(store5.validate_property_entities().is_ok());
    }

    #[test]
    fn test_byte_entity_prohibition_and_separator_validation() {
        let mut store = PropertyStore::new();
        // Byte entity in textStandardDecimalSeparator must fail
        store
            .set_property("textStandardDecimalSeparator", "%#r2E;")
            .unwrap();
        let err = store.validate_property_entities().unwrap_err();
        assert!(err.to_string().contains("DFDL Byte Entity"));

        // Byte entity in fillByte must succeed
        let mut store2 = PropertyStore::new();
        assert!(store2.set_property("fillByte", "%#r20;").is_ok());
        assert!(store2.validate_property_entities().is_ok());

        // More than one char in textStandardDecimalSeparator must fail in resolution
        // (TDML DFDL-13-053R: TextNumberProps.tdml::textStandardDecimalSeparatorOneOnly1/2).
        let mut store2 = PropertyStore::new();
        assert!(store2
            .set_property("textStandardDecimalSeparator", ". , *")
            .is_ok());
        let res = store2.to_resolved_properties(None);
        assert!(res.is_err());
        assert!(res
            .unwrap_err()
            .to_string()
            .contains("more than one character"));

        // Duplicate / non-distinct values must fail in resolution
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

    #[test]
    fn test_single_character_property_validation() {
        // Multi-character literal pad character
        let mut store1 = PropertyStore::new();
        store1.set_property("textStringPadCharacter", "o0").unwrap();
        let err1 = store1.validate_property_entities().unwrap_err();
        assert!(err1
            .to_string()
            .contains("Length of string must be exactly 1 character"));

        // Multi-entity pad character
        let mut store2 = PropertyStore::new();
        store2
            .set_property("textStringPadCharacter", "%HT;%CR;")
            .unwrap();
        let err2 = store2.validate_property_entities().unwrap_err();
        assert!(err2
            .to_string()
            .contains("Length of string must be exactly 1 character"));

        // Character class %NL; in single character property
        let mut store3 = PropertyStore::new();
        store3
            .set_property("textStandardGroupingSeparator", "%NL;")
            .unwrap();
        let err3 = store3.validate_property_entities().unwrap_err();
        assert!(err3.to_string().contains("disallowed character class"));

        // Empty string in textStandardGroupingSeparator
        let mut store4 = PropertyStore::new();
        store4
            .set_property("textStandardGroupingSeparator", "")
            .unwrap();
        let err4 = store4.to_resolved_properties(None).unwrap_err();
        assert!(err4
            .to_string()
            .contains("Length of string must be exactly 1 character"));

        // Valid single character entity %SP;
        let mut store5 = PropertyStore::new();
        store5
            .set_property("textStringPadCharacter", "%SP;")
            .unwrap();
        assert!(store5.validate_property_entities().is_ok());

        // P2-8: Whitespace-only nilValue with nilKind="literalValue" rejected as SDE.
        for ws in ["   ", "\t\n"] {
            let mut store_nil_ws = PropertyStore::new();
            store_nil_ws.set_property("nillable", "true").unwrap();
            store_nil_ws.set_property("nilKind", "literalValue").unwrap();
            store_nil_ws.set_property("nilValue", ws).unwrap();
            let err_ws = store_nil_ws.to_resolved_properties(None).unwrap_err();
            assert_eq!(err_ws.kind, crate::error::DFDLErrorKind::SchemaDefinition);
        }
        let mut store_nil_sp = PropertyStore::new();
        store_nil_sp.set_property("nillable", "true").unwrap();
        store_nil_sp.set_property("nilKind", "literalValue").unwrap();
        store_nil_sp.set_property("nilValue", "%SP;").unwrap();
        assert!(store_nil_sp.to_resolved_properties(None).is_ok());

        let mut store_non_nillable = PropertyStore::new();
        store_non_nillable.set_property("nillable", "false").unwrap();
        store_non_nillable.set_property("nilKind", "literalValue").unwrap();
        store_non_nillable.set_property("nilValue", "   ").unwrap();
        assert!(store_non_nillable.to_resolved_properties(None).is_ok());
    }

    #[test]
    fn test_parse_unparse_policy_validation() {
        // Valid policies
        let mut store1 = PropertyStore::new();
        store1.set_property("parseUnparsePolicy", "parseOnly").unwrap();
        let resolved = store1.to_resolved_properties(None).unwrap();
        assert_eq!(resolved.parse_unparse_policy, ParseUnparsePolicy::ParseOnly);

        let mut store2 = PropertyStore::new();
        store2.set_property("parseUnparsePolicy", "unparseOnly").unwrap();
        let resolved2 = store2.to_resolved_properties(None).unwrap();
        assert_eq!(resolved2.parse_unparse_policy, ParseUnparsePolicy::UnparseOnly);

        // Invalid policy
        let mut store3 = PropertyStore::new();
        store3.set_property("parseUnparsePolicy", "invalid").unwrap();
        let err3 = store3.to_resolved_properties(None).unwrap_err();
        assert!(err3.to_string().contains("Invalid parseUnparsePolicy"));

        // Incompatible parent parseOnly and child unparseOnly
        let mut parent_store = PropertyStore::new();
        parent_store.set_property("parseUnparsePolicy", "parseOnly").unwrap();
        let mut child_store = PropertyStore::new();
        child_store.set_property("parseUnparsePolicy", "unparseOnly").unwrap();
        let err4 = child_store.to_resolved_properties(Some(&parent_store)).unwrap_err();
        assert!(err4.to_string().contains("Incompatible parseUnparsePolicy"));
    }
    /// fillByte presence is tracked so the unparser can reject padding without it.
    #[test]
    fn test_fill_byte_defined_flag() {
        let mut store = PropertyStore::new();
        assert!(!store.to_resolved_properties(None).unwrap().fill_byte_defined);
        store.set_property("fillByte", "%NUL;").unwrap();
        assert!(store.to_resolved_properties(None).unwrap().fill_byte_defined);
    }

    /// Verifies that extend_excluding copies properties except those in the exclude store.
    #[test]
    fn test_extend_excluding() {
        let mut target = PropertyStore::new();
        target.set_property("representation", "text").unwrap();

        let mut st_props = PropertyStore::new();
        st_props.set_property("length", "10").unwrap();
        st_props.set_property("encoding", "UTF-8").unwrap();

        let mut direct_props = PropertyStore::new();
        direct_props.set_property("length", "{ 2 }").unwrap();

        target.extend_excluding(&st_props, &direct_props);

        // "length" was excluded because it exists in direct_props
        assert_eq!(target.get_property("length"), None);
        // "encoding" was inherited from st_props
        assert_eq!(target.get_property("encoding"), Some("UTF-8"));
        // "representation" was preserved
        assert_eq!(target.get_property("representation"), Some("text"));
    }

    #[test]
    fn test_dfdl_entities_encode_decode_roundtrip() {
        assert_eq!(decode_dfdl_character_entities("%NEL;"), "\u{0085}");
        assert_eq!(decode_dfdl_character_entities("%LF;"), "\n");
        assert_eq!(decode_dfdl_character_entities("%CR;"), "\r");
        assert_eq!(decode_dfdl_character_entities("%CR;%LF;"), "\r\n");
        assert_eq!(decode_dfdl_character_entities("%%"), "%");

        assert_eq!(encode_dfdl_character_entities("\u{0085}"), "%NEL;");
        assert_eq!(encode_dfdl_character_entities("\n"), "%LF;");
        assert_eq!(encode_dfdl_character_entities("\r"), "%CR;");
        assert_eq!(encode_dfdl_character_entities("\r\n"), "%CR;%LF;");
        assert_eq!(encode_dfdl_character_entities("%"), "%%");
        assert_eq!(encode_dfdl_character_entities("hello\nworld%"), "hello%LF;world%%");
    }

    #[test]
    fn test_property_store_remove_property() {
        let mut store = PropertyStore::new();
        store.set_property("ref", "myFormat").unwrap();
        store.set_property("dfdl:lengthKind", "explicit").unwrap();
        assert_eq!(store.get_property("ref"), Some("myFormat"));
        assert_eq!(store.get_property("lengthKind"), Some("explicit"));

        store.remove_property("ref");
        assert_eq!(store.get_property("ref"), None);

        store.remove_property("dfdl:lengthKind");
        assert_eq!(store.get_property("lengthKind"), None);
    }

    #[test]
    fn test_property_store_namespace_transparent_get_and_set() {
        let mut store = PropertyStore::new();
        // Setting with prefix daf: is queryable without prefix, with daf:, with dfdl:, or with daffodil:
        store
            .set_property("daf:allowExpressionResultCoercion", "false")
            .unwrap();
        assert_eq!(
            store.get_property("allowExpressionResultCoercion"),
            Some("false")
        );
        assert_eq!(
            store.get_property("daf:allowExpressionResultCoercion"),
            Some("false")
        );
        assert_eq!(
            store.get_property("dfdl:allowExpressionResultCoercion"),
            Some("false")
        );
        assert_eq!(
            store.get_property("daffodil:allowExpressionResultCoercion"),
            Some("false")
        );

        // Setting without prefix is queryable with any prefix
        store
            .set_property("unqualifiedPathStepPolicy", "preferDefaultNamespace")
            .unwrap();
        assert_eq!(
            store.get_property("unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
        assert_eq!(
            store.get_property("daf:unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
        assert_eq!(
            store.get_property("dfdl:unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
        assert_eq!(
            store.get_property("custom:unqualifiedPathStepPolicy"),
            Some("preferDefaultNamespace")
        );
    }

    #[test]
    fn test_property_store_update_namespaces_and_inheritance() {
        let mut store = PropertyStore::new();
        store.add_namespaces(&[
            (String::new(), alloc::string::String::from("urn:default")),
            (alloc::string::String::from("ex1"), alloc::string::String::from("urn:old")),
        ]);

        // Update namespaces simulates an inner element shadowing a prefix
        store.update_namespaces(&[
            (alloc::string::String::from("ex1"), alloc::string::String::from("http://example.com/new")),
            (alloc::string::String::from("ex2"), alloc::string::String::from("http://example.com/2")),
        ]);

        let ns = store.in_scope_namespaces();
        assert_eq!(
            ns.iter().find(|(p, _)| p == "ex1").map(|(_, u)| u.as_str()),
            Some("http://example.com/new")
        );
        assert_eq!(
            ns.iter().find(|(p, _)| p == "ex2").map(|(_, u)| u.as_str()),
            Some("http://example.com/2")
        );
        assert_eq!(
            ns.iter().find(|(p, _)| p.is_empty()).map(|(_, u)| u.as_str()),
            Some("urn:default")
        );

        // Test extending another store preserves target's existing prefix
        let mut child_store = PropertyStore::new();
        child_store.add_namespaces(&[
            (alloc::string::String::from("ex1"), alloc::string::String::from("http://example.com/child")),
        ]);
        child_store.extend(&store);
        let child_ns = child_store.in_scope_namespaces();
        assert_eq!(
            child_ns.iter().find(|(p, _)| p == "ex1").map(|(_, u)| u.as_str()),
            Some("http://example.com/child")
        );
        assert_eq!(
            child_ns.iter().find(|(p, _)| p == "ex2").map(|(_, u)| u.as_str()),
            Some("http://example.com/2")
        );
    }

    /// Verifies xs:dateTime validation coverage across all branches and binaryCalendarEpoch resolution.
    #[test]
    fn test_is_valid_xs_date_time_and_binary_calendar_epoch() {
        // Valid date times
        assert!(is_valid_xs_date_time("2026-10-07T23:59:59Z"));
        assert!(is_valid_xs_date_time("1970-01-01T00:00:00+02:00"));
        assert!(is_valid_xs_date_time("-0044-03-15T12:30:00-05:00"));
        assert!(is_valid_xs_date_time("2020-02-29T23:59:59.123456Z"));
        assert!(is_valid_xs_date_time("2020-01-01T24:00:00Z"));
        assert!(is_valid_xs_date_time("2020-01-01T12:00:00"));

        // Invalid date times
        assert!(!is_valid_xs_date_time("notADateTime"));
        assert!(!is_valid_xs_date_time("2020-01T12:00:00"));
        assert!(!is_valid_xs_date_time("20-01-01T12:00:00"));
        assert!(!is_valid_xs_date_time("2020-13-01T12:00:00"));
        assert!(!is_valid_xs_date_time("2020-00-01T12:00:00"));
        assert!(!is_valid_xs_date_time("2020-01-32T12:00:00"));
        assert!(!is_valid_xs_date_time("2020-01-00T12:00:00"));
        assert!(!is_valid_xs_date_time("2020-01-01T12:00:00+0200"));
        assert!(!is_valid_xs_date_time("2020-01-01T12:00:00."));
        assert!(!is_valid_xs_date_time("2020-01-01T12:00"));
        assert!(!is_valid_xs_date_time("2020-01-01T25:00:00"));
        assert!(!is_valid_xs_date_time("2020-01-01T12:60:00"));
        assert!(!is_valid_xs_date_time("2020-01-01T12:00:61"));
        assert!(!is_valid_xs_date_time("2020-01-01T24:01:00"));

        // binaryCalendarEpoch property validation
        let mut store_valid = PropertyStore::new();
        store_valid.set_property("binaryCalendarEpoch", "1970-01-01T00:00:00Z").unwrap();
        assert!(store_valid.to_resolved_properties(None).is_ok());

        let mut store_invalid = PropertyStore::new();
        store_invalid.set_property("binaryCalendarEpoch", "invalid-epoch").unwrap();
        assert!(store_invalid.to_resolved_properties(None).is_err());
    }

    #[test]
    fn test_property_store_methods_and_character_entities() {
        // 1. All character entity codes in encode and decode
        let all_ctrls = "\u{2028}\0\t\x7F\x1B\x07\x08\x0C\x0B\x18\x06\x15\x05\x04\x03\x02\x01\x0E\x0F\x16\x17\x19\x1A\x1C\x1D\x1E\x1F\x10\x11\x12\x13\x14";
        let encoded = encode_dfdl_character_entities(all_ctrls);
        assert!(encoded.contains("%LS;"));
        assert!(encoded.contains("%NUL;"));
        assert!(encoded.contains("%HT;"));
        assert!(encoded.contains("%DEL;"));
        assert!(encoded.contains("%ESC;"));
        assert!(encoded.contains("%BEL;"));
        assert!(encoded.contains("%BS;"));
        assert!(encoded.contains("%FF;"));
        assert!(encoded.contains("%VT;"));
        assert!(encoded.contains("%CAN;"));
        assert!(encoded.contains("%ACK;"));
        assert!(encoded.contains("%NAK;"));
        assert!(encoded.contains("%ENQ;"));
        assert!(encoded.contains("%EOT;"));
        assert!(encoded.contains("%ETX;"));
        assert!(encoded.contains("%STX;"));
        assert!(encoded.contains("%SOH;"));
        assert!(encoded.contains("%SO;"));
        assert!(encoded.contains("%SI;"));
        assert!(encoded.contains("%SYN;"));
        assert!(encoded.contains("%ETB;"));
        assert!(encoded.contains("%EM;"));
        assert!(encoded.contains("%SUB;"));
        assert!(encoded.contains("%FS;"));
        assert!(encoded.contains("%GS;"));
        assert!(encoded.contains("%RS;"));
        assert!(encoded.contains("%US;"));
        assert!(encoded.contains("%DLE;"));
        assert!(encoded.contains("%DC1;"));
        assert!(encoded.contains("%DC2;"));
        assert!(encoded.contains("%DC3;"));
        assert!(encoded.contains("%DC4;"));

        let decoded = decode_dfdl_character_entities(&encoded);
        assert_eq!(decoded, all_ctrls);

        // 2. is_empty, add_set_variable, add_new_variable_instance, add_deferred_schema_error
        let mut s = PropertyStore::new();
        assert!(s.is_empty());
        s.add_set_variable("tns:myVar", "10");
        assert!(!s.is_empty());
        assert_eq!(s.set_variables().len(), 1);
        assert_eq!(s.set_variables()[0].0.local_name, "myVar");

        s.add_new_variable_instance("ex:newVar", Some("42"));
        assert_eq!(s.new_variable_instances().len(), 1);

        s.add_deferred_schema_error("some error");
        assert_eq!(s.deferred_schema_errors(), &["some error"]);

        // 3. override_with
        let mut other = PropertyStore::new();
        other.set_property("byteOrder", "littleEndian").unwrap();
        other.add_set_variable("otherVar", "99");
        other.add_new_variable_instance("otherInst", None);
        other.add_deferred_schema_error("other error");
        s.override_with(&other);
        assert_eq!(s.get_property("byteOrder"), Some("littleEndian"));
        assert_eq!(s.set_variables().len(), 2);
        assert_eq!(s.new_variable_instances().len(), 2);
        assert_eq!(s.deferred_schema_errors().len(), 2);

        // 4. merge_parent non-inheritable property exclusions
        let mut parent = PropertyStore::new();
        parent.set_property("inputValueCalc", "{42}").unwrap();
        parent.set_property("outputValueCalc", "{42}").unwrap();
        parent.set_property("initiator", "%SP;").unwrap();
        parent.set_property("terminator", "%NL;").unwrap();
        parent.set_property("separator", ",").unwrap();
        parent.set_property("sequenceKind", "ordered").unwrap();
        parent.set_property("initiatedContent", "no").unwrap();
        parent.set_property("choiceDispatchKey", "{.}").unwrap();
        parent.set_property("choiceBranchKey", "1").unwrap();
        parent.set_property("hiddenGroupRef", "tns:g").unwrap();
        parent.set_property("length", "10").unwrap();
        parent.set_property("lengthKind", "explicit").unwrap();
        parent.set_property("occursCount", "5").unwrap();
        parent.set_property("occursCountKind", "fixed").unwrap();
        parent.set_property("fillByte", "0").unwrap();
        parent.set_property("prefixLengthType", "tns:len").unwrap();
        parent.set_property("representation", "binary").unwrap();
        parent.set_property("repType", "tns:rep").unwrap();
        parent.set_property("repValues", "1 2").unwrap();
        parent.set_property("encoding", "UTF-8").unwrap(); // inheritable!

        let mut child = PropertyStore::new();
        child.merge_parent(&parent);
        assert_eq!(child.get_property("encoding"), Some("UTF-8"));
        assert_eq!(child.get_property("inputValueCalc"), None);
        assert_eq!(child.get_property("outputValueCalc"), None);
        assert_eq!(child.get_property("initiator"), None);
        assert_eq!(child.get_property("terminator"), None);
        assert_eq!(child.get_property("separator"), None);
        assert_eq!(child.get_property("choiceDispatchKey"), None);
        assert_eq!(child.get_property("length"), None);

        // 5. Property syntax validation errors
        assert!(validate_dfdl_property_entities("initiator", "bad\x01val").is_err());
        assert!(validate_dfdl_property_entities("escapeCharacter", "%WSP;").is_err());
        assert!(validate_dfdl_property_entities("textStandardZeroRep", "%NL;").is_err());

        // 6. %ES; empty entity decoding and CRLF/control encoding
        assert_eq!(decode_dfdl_character_entities("a%ES;b"), "ab");
        let enc_ctrl = encode_dfdl_character_entities("a\r\nb\x01\u{0080}c");
        assert!(enc_ctrl.contains("%CR;%LF;"));
        assert!(enc_ctrl.contains("%SOH;"));
        assert!(enc_ctrl.contains("%#x80;"));

        // 7. extend_excluding with variables, repValue, and enumeration
        let mut s_src = PropertyStore::new();
        s_src.add_set_variable("var1", "{1}");
        s_src.add_new_variable_instance("var2", Some("{2}"));
        s_src.set_property("repValue:1", "one").unwrap();
        s_src.set_property("enumeration", "val").unwrap();

        let mut s_dest = PropertyStore::new();
        let s_excl = PropertyStore::new();
        s_dest.extend_excluding(&s_src, &s_excl);
        assert_eq!(s_dest.set_variables().len(), 1);
        assert_eq!(s_dest.new_variable_instances().len(), 1);
        assert_eq!(s_dest.get_property("repValue:1"), Some("one"));
        assert_eq!(s_dest.get_property("enumeration"), Some("val"));

        // 8. leadingSkip and trailingSkip invalid property validation
        let mut s_skips = PropertyStore::new();
        s_skips.set_property("leadingSkip", "-5").unwrap();
        assert!(s_skips.to_resolved_properties(None).is_err());
        s_skips.set_property("leadingSkip", "not_a_number").unwrap();
        assert!(s_skips.to_resolved_properties(None).is_err());

        let mut s_tskip = PropertyStore::new();
        s_tskip.set_property("trailingSkip", "-1").unwrap();
        assert!(s_tskip.to_resolved_properties(None).is_err());
        s_tskip.set_property("trailingSkip", "invalid").unwrap();
        assert!(s_tskip.to_resolved_properties(None).is_err());

        // 9. fillByte validation error branches
        let mut s_fb1 = PropertyStore::new();
        s_fb1.set_property("fillByte", "").unwrap();
        assert!(s_fb1.to_resolved_properties(None).is_err());

        let mut s_fb2 = PropertyStore::new();
        s_fb2.set_property("fillByte", "%#d999;").unwrap();
        assert!(s_fb2.to_resolved_properties(None).is_err());

        let mut s_fb3 = PropertyStore::new();
        s_fb3.set_property("encoding", "X-DFDL-6-BIT-DFI-264.2").unwrap();
        s_fb3.set_property("fillByte", "A").unwrap();
        assert!(s_fb3.to_resolved_properties(None).is_err());

        let mut s_fb4 = PropertyStore::new();
        s_fb4.set_property("encoding", "UTF-8").unwrap();
        s_fb4.set_property("fillByte", "\u{00E9}").unwrap();
        assert!(s_fb4.to_resolved_properties(None).is_err());

        let mut s_fb5 = PropertyStore::new();
        s_fb5.set_property("fillByte", "ABC").unwrap();
        assert!(s_fb5.to_resolved_properties(None).is_err());
    }

    /// Verifies PropertyStore namespace retention, assertion builder helpers, and enum validation error branches.
    #[test]
    fn test_property_store_additional_coverage() {
        // 1. In-scope namespaces setter and getter roundtrip
        let mut store = PropertyStore::new();
        let ns = alloc::vec![("ns1".into(), "http://example.com/1".into())];
        store.set_in_scope_namespaces(ns);
        assert_eq!(store.in_scope_namespaces().len(), 1);

        // 2. Assertion builder methods
        store.add_assert("true()", Some("Assertion message"));
        store.add_assert_with_kind(crate::schema::ir::TestKind::Pattern, "[a-z]+", None);
        assert_eq!(store.asserts.len(), 2);

        // 3. Invalid bitOrder property rejection
        let mut s_bo = PropertyStore::new();
        s_bo.set_property("bitOrder", "unknownBitOrder").unwrap();
        assert!(s_bo.to_resolved_properties(None).is_err());

        // 4. lengthKind endOfParent and invalid lengthKind
        let mut s_eop = PropertyStore::new();
        s_eop.set_property("lengthKind", "endOfParent").unwrap();
        let props_eop = s_eop.to_resolved_properties(None).unwrap();
        assert_eq!(props_eop.length_kind, LengthKind::EndOfParent);

        let mut s_lk_bad = PropertyStore::new();
        s_lk_bad.set_property("lengthKind", "badLengthKind").unwrap();
        assert!(s_lk_bad.to_resolved_properties(None).is_err());

        // 5. Invalid separatorPosition and separatorSuppressionPolicy rejection
        let mut s_sp_bad = PropertyStore::new();
        s_sp_bad.set_property("separatorPosition", "badPos").unwrap();
        assert!(s_sp_bad.to_resolved_properties(None).is_err());

        let mut s_ssp_bad = PropertyStore::new();
        s_ssp_bad.set_property("separatorSuppressionPolicy", "badSSP").unwrap();
        assert!(s_ssp_bad.to_resolved_properties(None).is_err());
    }

    /// Verifies PropertyKey parsing, Display, typed getters, and hierarchical PropertyScope delegation (RUST-SCH-02, RUST-SCH-04).
    #[test]
    fn test_property_key_and_scope() {
        // 1. PropertyKey parsing & roundtrip
        assert_eq!(PropertyKey::parse("byteOrder"), Some(PropertyKey::ByteOrder));
        assert_eq!(PropertyKey::parse("dfdl:byteOrder"), Some(PropertyKey::ByteOrder));
        assert_eq!(PropertyKey::parse("dfdlx:repType"), Some(PropertyKey::RepType));
        assert_eq!(PropertyKey::parse("daf:layerTransform"), Some(PropertyKey::LayerTransform));
        assert_eq!(PropertyKey::parse("unknownNonStandardProperty"), None);

        assert_eq!(PropertyKey::ByteOrder.as_str(), "byteOrder");
        assert!(PropertyKey::ByteOrder.is_inheritable());
        assert!(!PropertyKey::Initiator.is_inheritable());

        // 2. Unified set and get in PropertyStore via PropertyKey and strings
        let mut store = PropertyStore::new();
        store.set_property(PropertyKey::ByteOrder, "bigEndian").unwrap();
        store.set_property("dfdl:encoding", "UTF-8").unwrap();
        store.set_property("customProp", "customVal").unwrap();

        assert_eq!(store.get_property(PropertyKey::ByteOrder), Some("bigEndian"));
        assert_eq!(store.get_property("byteOrder"), Some("bigEndian"));
        assert_eq!(store.get_property(PropertyKey::Encoding), Some("UTF-8"));
        assert_eq!(store.get_property("customProp"), Some("customVal"));

        store.remove_property(PropertyKey::Encoding);
        assert_eq!(store.get_property(PropertyKey::Encoding), None);

        // 3. PropertyScope hierarchical resolution (RUST-SCH-02)
        let mut parent_store = PropertyStore::new();
        parent_store.set_property(PropertyKey::ByteOrder, "littleEndian").unwrap();
        parent_store.set_property(PropertyKey::Initiator, "[").unwrap();

        let mut child_store = PropertyStore::new();
        child_store.set_property(PropertyKey::Encoding, "ASCII").unwrap();

        let parent_scope = PropertyScope::root(&parent_store);
        let child_scope = parent_scope.child(&child_store);

        // Direct child property
        assert_eq!(child_scope.get_property(PropertyKey::Encoding), Some("ASCII"));
        // Inherited parent property (byteOrder is inheritable)
        assert_eq!(child_scope.get_property(PropertyKey::ByteOrder), Some("littleEndian"));
        // Non-inheritable property does NOT leak to child scope (§13)
        assert_eq!(child_scope.get_property(PropertyKey::Initiator), None);
        // But parent scope still has its non-inheritable property
        assert_eq!(parent_scope.get_property(PropertyKey::Initiator), Some("["));

        // Materialize child scope into a merged PropertyStore
        let materialized = child_scope.materialize();
        assert_eq!(materialized.get_property(PropertyKey::Encoding), Some("ASCII"));
        assert_eq!(materialized.get_property(PropertyKey::ByteOrder), Some("littleEndian"));
        assert_eq!(materialized.get_property(PropertyKey::Initiator), None);
    }

    #[test]
    fn test_property_store_resolves_arbitrary_namespace_prefixes_on_variables() {
        let mut store = PropertyStore::new();
        store.add_namespaces(&[
            (String::from("p1"), String::from("urn:ns1")),
            (String::from("p2"), String::from("urn:ns2")),
        ]);
        store.add_set_variable("p1:sharedName", "10");
        store.add_set_variable("p2:sharedName", "20");
        store.add_new_variable_instance("p1:instVar", Some("1"));
        store.add_new_variable_instance("p2:instVar", Some("2"));

        assert_eq!(store.set_variables().len(), 2);
        assert_eq!(store.set_variables()[0].0.namespace.as_deref(), Some("urn:ns1"));
        assert_eq!(store.set_variables()[0].0.local_name, "sharedName");
        assert_eq!(store.set_variables()[1].0.namespace.as_deref(), Some("urn:ns2"));
        assert_eq!(store.set_variables()[1].0.local_name, "sharedName");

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

    #[test]
    fn test_property_store_btree_index_consistency() {
        let mut store = PropertyStore::new();
        store.set_property("lengthKind", "explicit").unwrap();
        store.set_property(PropertyKey::Length, "8").unwrap();
        store.set_property("customKey", "v1").unwrap();
        store.add_enumeration("A").unwrap();
        store.add_enumeration("B").unwrap();
        store.add_enumeration_rep("A", "1");

        assert_eq!(store.get_property("lengthKind"), Some("explicit"));
        assert_eq!(store.get_property(PropertyKey::Length), Some("8"));
        assert_eq!(store.get_property("customKey"), Some("v1"));
        assert_eq!(store.get_property("enumeration"), Some("A"));
        assert_eq!(store.get_property("repValue:A"), Some("1"));

        // Removing earlier binding rebuilds index so subsequent keys still resolve
        store.remove_property("lengthKind");
        assert_eq!(store.get_property("lengthKind"), None);
        assert_eq!(store.get_property(PropertyKey::Length), Some("8"));
        assert_eq!(store.get_property("customKey"), Some("v1"));
        assert_eq!(store.get_property("repValue:A"), Some("1"));

        // Removing middle key by PropertyKey rebuilds index accurately
        store.remove_property(PropertyKey::Length);
        assert_eq!(store.get_property(PropertyKey::Length), None);
        assert_eq!(store.get_property("customKey"), Some("v1"));

        // extend & override_with maintain index coherence
        let mut other = PropertyStore::new();
        other.set_property("customKey", "v2").unwrap();
        other.set_property("byteOrder", "littleEndian").unwrap();
        store.extend(&other);
        assert_eq!(store.get_property("customKey"), Some("v1"));
        assert_eq!(store.get_property("byteOrder"), Some("littleEndian"));

        store.override_with(&other);
        assert_eq!(store.get_property("customKey"), Some("v2"));
    }

    #[test]
    fn test_encode_dfdl_entities_spaces() {
        assert_eq!(encode_dfdl_character_entities("  %  "), "%SP;%SP;%%%SP;%SP;");
    }

    #[test]
    fn test_property_key_is_inheritable_matches_merge_parent() {
        // Verify all 13 newly non-inheritable keys + other local/inheritable keys match merge_parent()
        let all_keys = [
            PropertyKey::ByteOrder,
            PropertyKey::BitOrder,
            PropertyKey::Encoding,
            PropertyKey::Utf16Width,
            PropertyKey::EncodingErrorPolicy,
            PropertyKey::OutputNewLine,
            PropertyKey::IgnoreCase,
            PropertyKey::Alignment,
            PropertyKey::AlignmentUnits,
            PropertyKey::LeadingSkip,
            PropertyKey::TrailingSkip,
            PropertyKey::FillByte,
            PropertyKey::Initiator,
            PropertyKey::Terminator,
            PropertyKey::LengthKind,
            PropertyKey::Length,
            PropertyKey::LengthUnits,
            PropertyKey::PrefixLengthType,
            PropertyKey::PrefixIncludesPrefixLength,
            PropertyKey::Representation,
            PropertyKey::TextPadKind,
            PropertyKey::TextTrimKind,
            PropertyKey::TextOutputMinLength,
            PropertyKey::EscapeSchemeRef,
            PropertyKey::TextNumberRep,
            PropertyKey::TextNumberPattern,
            PropertyKey::CalendarPattern,
            PropertyKey::SequenceKind,
            PropertyKey::Separator,
            PropertyKey::SeparatorPosition,
            PropertyKey::SeparatorSuppressionPolicy,
            PropertyKey::InitiatedContent,
            PropertyKey::HiddenGroupRef,
            PropertyKey::ChoiceLengthKind,
            PropertyKey::ChoiceLength,
            PropertyKey::ChoiceDispatchKey,
            PropertyKey::ChoiceBranchKey,
            PropertyKey::OccursCountKind,
            PropertyKey::OccursCount,
            PropertyKey::InputValueCalc,
            PropertyKey::OutputValueCalc,
            PropertyKey::RepType,
            PropertyKey::RepValues,
            PropertyKey::RepValueRanges,
            PropertyKey::Layer,
            PropertyKey::LayerTransform,
            PropertyKey::LayerLength,
            PropertyKey::LayerLengthUnits,
            PropertyKey::LayerBoundaryMark,
            PropertyKey::SuppressSchemaDefinitionWarnings,
        ];
        for key in all_keys {
            let mut parent = PropertyStore::new();
            parent.set_property(key, "test_val").unwrap();
            let mut child = PropertyStore::new();
            child.merge_parent(&parent);
            assert_eq!(
                child.get_property(key).is_some(),
                key.is_inheritable(),
                "is_inheritable() and merge_parent() disagreed on {:?}",
                key
            );
        }
        for local_key in [
            PropertyKey::Length,
            PropertyKey::LengthKind,
            PropertyKey::LengthUnits,
            PropertyKey::AlignmentUnits,
            PropertyKey::OccursCountKind,
            PropertyKey::FillByte,
            PropertyKey::PrefixLengthType,
            PropertyKey::PrefixIncludesPrefixLength,
            PropertyKey::Representation,
            PropertyKey::LeadingSkip,
            PropertyKey::TrailingSkip,
            PropertyKey::OccursCount,
            PropertyKey::Layer,
            PropertyKey::Alignment,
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

    #[test]
    fn test_wave_c1_keys_and_entity_validation() {
        // textStandardBase key mapping round-trips without allocating unknown names.
        assert_eq!(PropertyKey::parse("textStandardBase"), Some(PropertyKey::TextStandardBase));
        assert_eq!(PropertyKey::TextStandardBase.as_str(), "textStandardBase");

        // Non-expression string literal properties treat `{` as plain literal text.
        assert!(validate_dfdl_property_entities("nilValue", "{nil}").is_ok());
        assert!(validate_dfdl_property_entities("fillByte", "{").is_ok());

        // Reject surrogate/out-of-range #x, non-2-digit #r, %,, and non-standard %#dNNN;.
        assert!(validate_dfdl_property_entities("initiator", "%#xD800;").is_err());
        assert!(validate_dfdl_property_entities("initiator", "%#x110000;").is_err());
        assert!(validate_dfdl_property_entities("initiator", "%#rF;").is_err());
        assert!(validate_dfdl_property_entities("initiator", "%#r123;").is_err());
        assert!(validate_dfdl_property_entities("initiator", "%,").is_err());
        assert!(validate_dfdl_property_entities("initiator", "%#d65;").is_err());

        // Character class entities forbidden in escapeBlockStart, escapeBlockEnd, fillByte; only %NL; forbidden in textStandardZeroRep.
        assert!(validate_dfdl_property_entities("escapeBlockStart", "%WSP*;").is_err());
        assert!(validate_dfdl_property_entities("escapeBlockEnd", "%NL;").is_err());
        assert!(validate_dfdl_property_entities("fillByte", "%NL;").is_err());
        assert!(validate_dfdl_property_entities("textStandardZeroRep", "%NL;").is_err());
        // %CR;, %LF;, %ES;, %WSP;, and %WSP*; are legal in textStandardZeroRep.
        assert!(
            validate_dfdl_property_entities("textStandardZeroRep", "0 %CR; %LF; %ES; %WSP; %WSP*;")
                .is_ok()
        );
    }

    #[test]
    fn test_wave_c1_framing_text_and_calendar_validation() {
        // fillByte inherits from parent, supports %BEL;/%%/%#65;, encodes in EBCDIC, rejects multi-byte UTF-16.
        let mut parent = PropertyStore::new();
        assert!(parent.set_property("fillByte", "%BEL;").is_ok());
        let child = PropertyStore::new();
        let resolved_bel = child.to_resolved_properties(Some(&parent));
        assert!(resolved_bel.is_ok());
        if let Ok(r) = resolved_bel {
            assert_eq!(r.fill_byte, 0x07);
            assert!(r.fill_byte_defined);
        }

        let mut ebcdic = PropertyStore::new();
        assert!(ebcdic.set_property("encoding", "EBCDIC-CP-US").is_ok());
        assert!(ebcdic.set_property("fillByte", "%SP;").is_ok());
        if let Ok(r) = ebcdic.to_resolved_properties(None) {
            assert_eq!(r.fill_byte, 0x40);
        }

        let mut utf16 = PropertyStore::new();
        assert!(utf16.set_property("encoding", "UTF-16").is_ok());
        assert!(utf16.set_property("fillByte", "0").is_ok());
        assert!(utf16.to_resolved_properties(None).is_err());

        // Invalid outputNewLine (%NL;, bogus string), zero alignment, and unknown/empty encoding fail.
        for (k, v) in [
            ("outputNewLine", "%NL;"),
            ("outputNewLine", "invalid"),
            ("alignment", "0"),
            ("encoding", ""),
            ("encoding", "TOTALLY_BOGUS_ENCODING"),
            ("textTrimKind", "head"),
            ("textTrimKind", "tail"),
            ("textTrimKind", "both"),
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

        // escapeBlockStart without escapeKind must error.
        let mut esc = PropertyStore::new();
        assert!(esc.set_property("escapeBlockStart", "\"").is_ok());
        assert!(esc.set_property("escapeBlockEnd", "\"").is_ok());
        assert!(esc.to_resolved_properties(None).is_err());

        // Strict xs:dateTime validation for binaryCalendarEpoch.
        assert!(!is_valid_xs_date_time("2023-02-29T00:00:00"));
        assert!(is_valid_xs_date_time("2024-02-29T00:00:00"));
        assert!(!is_valid_xs_date_time("0000-01-01T00:00:00"));
        assert!(!is_valid_xs_date_time("2023-01-01T24:00:00.5"));
        assert!(!is_valid_xs_date_time("2023-01-01T00:00:60"));
        assert!(!is_valid_xs_date_time("2023-01-01T00:00:00+15:00"));

        // calendarPattern preserves `{...}` as literal characters; calendarTimeZone validates timezone names.
        let mut cal = PropertyStore::new();
        assert!(cal.set_property("calendarPatternKind", "explicit").is_ok());
        assert!(cal.set_property("calendarPattern", "{yyyy-MM-dd}").is_ok());
        assert!(cal.set_property("calendarTimeZone", "UTC").is_ok());
        assert!(cal.to_resolved_properties(None).is_ok());
        assert!(cal.set_property("calendarTimeZone", "{UTC}").is_ok());
        assert_eq!(
            cal.to_resolved_properties(None).unwrap_err().kind,
            crate::error::DFDLErrorKind::SchemaDefinition
        );
    }

    #[test]
    fn test_wave_c1_number_text_and_calc_validation() {
        // Explicit rounding without increment or with non-positive increment fails.
        let mut r1 = PropertyStore::new();
        assert!(r1.set_property("textNumberRounding", "explicit").is_ok());
        assert!(r1.to_resolved_properties(None).is_err());
        assert!(r1.set_property("textNumberRoundingIncrement", "-1").is_ok());
        assert!(r1.to_resolved_properties(None).is_err());

        // Quoted `'is negative!'` and `'text'` in textNumberPattern are literals, not pattern tokens.
        let mut p1 = PropertyStore::new();
        assert!(p1.set_property("textNumberPattern", "**######;*/$###### 'is negative!'").is_ok());
        assert!(p1.to_resolved_properties(None).is_ok());
        let mut p2 = PropertyStore::new();
        assert!(p2.set_property("textNumberPattern", "#;'text'").is_ok());
        assert!(p2.to_resolved_properties(None).is_ok());

        // Decoded/split textStandardZeroRep colliding with decimal separator '.' must fail.
        let mut z1 = PropertyStore::new();
        assert!(z1.set_property("textStandardDecimalSeparator", ".").is_ok());
        assert!(z1.set_property("textStandardZeroRep", "0 %#x2E;").is_ok());
        assert!(z1.to_resolved_properties(None).is_err());

        // Multiple discriminators (> 1) rejected.
        let mut d1 = PropertyStore::new();
        d1.discriminator_count = 2;
        assert!(d1.to_resolved_properties(None).is_err());

        // Unparseable expression in setVariable fails instead of being swallowed.
        let mut sv = PropertyStore::new();
        sv.add_set_variable("v", "{ /unterminated( }");
        assert!(sv.to_resolved_properties(None).is_err());
    }

    /// Verifies Wave C4B P2-4 & P2-5: normative `PropertyKey::TextStandardBase` + new keys,
    /// rejection of non-normative aliases (`textNumberBase`, `BE`/`LE`, `MSBF`/`LSBF`, `textPadChar`),
    /// and `binaryPackedSignCodes` validation.
    #[test]
    fn test_wave_c4b_property_keys_and_strict_resolution() {
        assert_eq!(PropertyKey::parse("textNumberBase"), None);
        assert_eq!(
            PropertyKey::parse("textStandardBase"),
            Some(PropertyKey::TextStandardBase)
        );
        for (k, exp_inh) in [
            (PropertyKey::AlignmentKind, true),
            (PropertyKey::BinaryCalendarEpoch, true),
            (PropertyKey::TextBidi, true),
            (PropertyKey::DecimalSigned, true),
            (PropertyKey::LengthPattern, false),
            (PropertyKey::Floating, false),
        ] {
            assert_eq!(PropertyKey::parse(k.as_str()), Some(k));
            assert_eq!(k.is_inheritable(), exp_inh);
        }

        // Reject BE/LE, MSBF/LSBF, textPadChar fallback, and malformed binaryPackedSignCodes.
        for (k, v) in [("byteOrder", "BE"), ("byteOrder", "LE"), ("bitOrder", "MSBF"), ("bitOrder", "LSBF")] {
            let mut st = PropertyStore::new();
            assert!(st.set_property(k, v).is_ok());
            assert!(st.to_resolved_properties(None).is_err());
        }
        let mut pad_st = PropertyStore::new();
        assert!(pad_st.set_property("textPadChar", "_").is_ok());
        assert_eq!(pad_st.to_resolved_properties(None).unwrap().text_pad_char, " ");

        let mut psc_bad = PropertyStore::new();
        assert!(psc_bad.set_property("binaryPackedSignCodes", "BAD").is_ok());
        assert!(psc_bad.to_resolved_properties(None).is_err());
    }

    #[test]
    fn test_wave_pu24_resolve_framing_bit_unit_skip_limits() {
        // Default max_skip_length_in_bytes is 1024 bytes (= 8192 bits).
        for (key, val, expect_ok) in [
            ("leadingSkip", "2048", true),
            ("trailingSkip", "8192", true),
            ("leadingSkip", "8193", false),
            ("trailingSkip", "8193", false),
        ] {
            let mut st = PropertyStore::new();
            st.set_property("alignmentUnits", "bits").unwrap();
            st.set_property(key, val).unwrap();
            let res = st.to_resolved_properties(None);
            assert_eq!(res.is_ok(), expect_ok, "mismatch for {}={}", key, val);
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn test_wave_pu28_binary_float_rep_and_calendar_validation() {
        // P1-28: binaryFloatRep accepts DFDL expressions and rejects invalid literals.
        let mut bfr_expr = PropertyStore::new();
        bfr_expr.set_property("binaryFloatRep", "{ 'ieee' }").unwrap();
        let resolved_bfr = bfr_expr.to_resolved_properties(None).unwrap();
        assert!(resolved_bfr
            .binary_float_rep_prop()
            .is_some_and(crate::schema::ir::DfdlProp::is_expression));
        assert_eq!(
            resolved_bfr.lookup_dfdl_property("binaryFloatRep").unwrap(),
            "{ 'ieee' }"
        );
        let mut bfr_bad = PropertyStore::new();
        bfr_bad.set_property("binaryFloatRep", "vaxFloat").unwrap();
        assert_eq!(
            bfr_bad.to_resolved_properties(None).unwrap_err().kind,
            crate::error::DFDLErrorKind::SchemaDefinition
        );

        // P1-29: calendarPattern rejects invalid letters, unterminated quotes, and literal-only strings.
        for bad_pat in ["yyyy-MM-ddTHH:mm:ss", "yyyy-MM-dd'abc", "'2024'", ""] {
            let mut cp = PropertyStore::new();
            cp.set_property("calendarPatternKind", "explicit").unwrap();
            cp.set_property("calendarPattern", bad_pat).unwrap();
            assert_eq!(
                cp.to_resolved_properties(None).unwrap_err().kind,
                crate::error::DFDLErrorKind::SchemaDefinition,
                "expected SDE for {}",
                bad_pat
            );
        }
        let mut cp_ok = PropertyStore::new();
        cp_ok.set_property("calendarPatternKind", "explicit").unwrap();
        cp_ok.set_property("calendarPattern", "yyyy-MM-dd'T'HH:mm:ss").unwrap();
        assert!(cp_ok.to_resolved_properties(None).is_ok());

        // P1-30: Invalid calendarTimeZone raises SDE during resolution.
        let mut tz_bad = PropertyStore::new();
        tz_bad.set_property("calendarTimeZone", "Mars/Olympus").unwrap();
        assert_eq!(
            tz_bad.to_resolved_properties(None).unwrap_err().kind,
            crate::error::DFDLErrorKind::SchemaDefinition
        );
    }

    #[test]
    fn test_define_dfdl_properties_allows_expression_and_namespaces() {
        let expected_expr_keys = [
            "byteOrder",
            "encoding",
            "outputNewLine",
            "length",
            "occursCount",
            "binaryFloatRep",
            "calendarLanguage",
            "choiceDispatchKey",
            "inputValueCalc",
            "outputValueCalc",
            "initiator",
            "terminator",
            "separator",
            "escapeCharacter",
            "escapeEscapeCharacter",
            "textStandardDecimalSeparator",
            "textStandardGroupingSeparator",
            "textStandardExponentRep",
            "textBooleanTrueRep",
            "textBooleanFalseRep",
        ];
        for key in expected_expr_keys {
            let pk = PropertyKey::parse(key).unwrap();
            assert!(pk.allows_expression(), "{} must allow expression", key);
        }
        assert_eq!(PropertyKey::parse("textNumberBase"), None);
        assert_eq!(
            PropertyKey::EscapeCharacterPolicy.namespace(),
            PropertyNamespace::Dfdl
        );
        assert_eq!(
            PropertyKey::EmptyElementParsePolicy.namespace(),
            PropertyNamespace::DfdlOrExtension
        );
        assert_eq!(
            PropertyKey::AlignmentKind.namespace(),
            PropertyNamespace::Extension
        );
        assert_eq!(
            PropertyKey::MinOccurs.namespace(),
            PropertyNamespace::XsdInternal
        );
        assert!(property_allows_expressions("delimiter"));
        assert!(property_allows_expressions("dfdl:initiator"));
        assert!(!property_allows_expressions("dfdl:encodingErrorPolicy"));
    }

    #[test]
    fn test_property_key_name_homogeneous_lookup_and_fallbacks() {
        // 1. PropertyKeyName constructors, conversions, and single-source inheritance checks
        let k_from_enum: PropertyKeyName = PropertyKey::NilValue.into();
        let k_from_ref: PropertyKeyName = (&PropertyKey::NilValue).into();
        let k_from_str: PropertyKeyName = "dfdl:nilValue".into();
        let k_from_string: PropertyKeyName = String::from("nilValue").into();
        let owned_custom = String::from("ns:xsdLength");
        let k_custom_ref: PropertyKeyName = (&owned_custom).into();
        let k_custom_owned: PropertyKeyName = owned_custom.into();

        assert_eq!(k_from_enum, PropertyKeyName::known(PropertyKey::NilValue));
        assert_eq!(k_from_enum, k_from_ref);
        assert_eq!(k_from_enum, k_from_str);
        assert_eq!(k_from_enum, k_from_string);
        assert_eq!(k_from_enum.as_known(), Some(PropertyKey::NilValue));
        assert!(!k_from_enum.is_inheritable());

        assert_eq!(k_custom_ref, k_custom_owned);
        assert_eq!(k_custom_owned.as_str(), "xsdLength");
        assert_eq!(k_custom_owned.as_known(), None);
        assert!(!k_custom_owned.is_inheritable());
        assert!(!PropertyKeyName::from("assert").is_inheritable());
        assert!(PropertyKeyName::from("customInheritableProp").is_inheritable());

        // 2. get_property_or_inherited across PropertyKey, PropertyKeyName, and &str keys
        let mut parent = PropertyStore::new();
        parent.set_property(PropertyKey::NilValue, "%ES;").unwrap();
        parent.set_property(PropertyKey::CalendarTimeZone, "UTC").unwrap();
        parent.set_property("customInheritableProp", "p_custom").unwrap();
        parent.set_property("minLength", "4").unwrap();

        let mut child = PropertyStore::new();
        child.set_property(PropertyKey::NilValue, "NIL").unwrap();

        assert_eq!(
            child.get_property_or_inherited(PropertyKey::NilValue, Some(&parent)),
            Some("NIL")
        );
        assert_eq!(
            child.get_property_or_inherited("dfdl:calendarTimeZone", Some(&parent)),
            Some("UTC")
        );
        assert_eq!(
            child.get_property_or_inherited(PropertyKeyName::known(PropertyKey::NilValue), None),
            Some("NIL")
        );
        assert_eq!(
            child.get_property_or_inherited(PropertyKey::CalendarLanguage, Some(&parent)),
            None
        );

        // 3. get_property_or_alternative primary hit + fallback hit + absent
        let mut store = PropertyStore::new();
        store.set_property(PropertyKey::LayerTransform, "base64").unwrap();
        assert_eq!(
            store.get_property_or_alternative(PropertyKey::Layer, PropertyKey::LayerTransform),
            Some("base64")
        );
        store.set_property(PropertyKey::Layer, "gzip").unwrap();
        assert_eq!(
            store.get_property_or_alternative(PropertyKey::Layer, PropertyKey::LayerTransform),
            Some("gzip")
        );
        store.set_property("facetLength", "12").unwrap();
        assert_eq!(
            store.get_property_or_alternative("xsdLength", "facetLength"),
            Some("12")
        );
        assert_eq!(
            store.get_property_or_alternative("totalDigits", "maxLength"),
            None
        );

        // 4. PropertyScope::get_property & get_property_or_alternative respect inheritance exclusions
        let parent_scope = PropertyScope::root(&parent);
        let child_scope = parent_scope.child(&child);
        assert_eq!(
            child_scope.get_property(PropertyKey::CalendarTimeZone),
            Some("UTC")
        );
        assert_eq!(child_scope.get_property("customInheritableProp"), Some("p_custom"));
        // Non-inheritable known key (nilValue) and custom facet key (minLength) do not inherit
        assert_eq!(child_scope.get_property(PropertyKey::NilValue), Some("NIL"));
        assert_eq!(child_scope.get_property("minLength"), None);
        assert_eq!(
            child_scope.get_property_or_alternative("minLength", PropertyKey::CalendarTimeZone),
            Some("UTC")
        );
    }

    #[test]
    fn test_property_meta_semantics() {
        let mut with_default_meta = PropertyStore::new();
        let _ = with_default_meta.meta_mut();
        assert_eq!(PropertyStore::new(), with_default_meta);
        assert!(with_default_meta.is_empty());

        let mut parent = PropertyStore::new();
        parent.meta_mut().doc_key = Some(alloc::string::String::from("__doc:parent.xsd"));
        parent.meta_mut().target_ns = Some(alloc::string::String::from("urn:parent"));
        parent.meta_mut().element_ref = Some(alloc::string::String::from("p:ref"));
        parent.meta_mut().form_qualified = true;
        parent.meta_mut().source_line = Some(12);
        assert!(!parent.is_empty());

        let mut child = PropertyStore::new();
        child.merge_parent(&parent);
        assert_eq!(
            child.meta().doc_key.as_deref(),
            Some("__doc:parent.xsd")
        );
        assert_eq!(child.meta().target_ns.as_deref(), Some("urn:parent"));
        assert!(child.meta().element_ref.is_none());
        assert!(!child.meta().form_qualified);
        assert!(child.meta().source_line.is_none());

        // Lockstep variable lines across extend_excluding and override_with.
        let mut exclude = PropertyStore::new();
        exclude.meta_mut().doc_key = Some(alloc::string::String::from("__doc:exclude"));
        let mut src = PropertyStore::new();
        src.meta_mut().doc_key = Some(alloc::string::String::from("__doc:src"));
        src.meta_mut().xsd_raw_type = Some(alloc::string::String::from("decimal"));
        src.add_set_variable_qname_with_line(crate::types::QName::local("v1"), "1", None);
        src.add_set_variable_qname_with_line(crate::types::QName::local("v2"), "2", Some(44));

        let mut target = PropertyStore::new();
        target.extend_excluding(&src, &exclude);
        assert!(target.meta().doc_key.is_none());
        assert_eq!(target.meta().xsd_raw_type.as_deref(), Some("decimal"));
        assert_eq!(target.meta().set_variable_lines, alloc::vec![None, Some(44)]);

        let mut over = PropertyStore::new();
        over.add_set_variable_qname_with_line(crate::types::QName::local("v1"), "9", Some(99));
        target.override_with(&over);
        assert_eq!(
            target.meta().set_variable_lines,
            alloc::vec![Some(99), Some(44)]
        );
    }

    #[test]
    fn test_literal_character_multi_token_nil_value() {
        let mut valid_multi = PropertyStore::new();
        valid_multi.set_property("nillable", "true").unwrap();
        valid_multi.set_property("nilKind", "literalCharacter").unwrap();
        valid_multi.set_property("nilValue", "- 0").unwrap();
        assert!(valid_multi.to_resolved_properties(None).is_ok());

        for bad in ["- ab", "%ES;", "   ", "nil %ES;"] {
            let mut store = PropertyStore::new();
            store.set_property("nillable", "true").unwrap();
            store.set_property("nilKind", "literalCharacter").unwrap();
            store.set_property("nilValue", bad).unwrap();
            assert!(
                store.to_resolved_properties(None).is_err(),
                "literalCharacter nilValue '{bad}' must be rejected"
            );
        }
    }

    #[test]
    fn test_runtime_properties_string_as_xml_token_exact_match() {
        let mut exact = PropertyStore::new();
        exact
            .set_property("runtimeProperties", "foo=1 stringAsXml=true bar=2")
            .unwrap();
        assert!(exact.to_resolved_properties(None).unwrap().string_as_xml);

        for non_matching in ["notstringAsXml=true", "stringAsXml=trueish", "stringAsXml=false"] {
            let mut store = PropertyStore::new();
            store
                .set_property("runtimeProperties", non_matching)
                .unwrap();
            assert!(
                !store.to_resolved_properties(None).unwrap().string_as_xml,
                "runtimeProperties '{non_matching}' must not set string_as_xml"
            );
        }
    }

    #[test]
    fn test_hir04_fallible_merges_are_atomic_under_capacity_limit() {
        let mut base = PropertyStore::new();
        base.set_property("byteOrder", "bigEndian").unwrap();
        base.add_assert("{ . gt 0 }", None);
        base.add_namespaces(&[(
            alloc::string::String::from("p"),
            alloc::string::String::from("urn:base"),
        )]);
        base.set_max_bindings_for_test(2);
        let snapshot = base.clone();

        let mut incoming = PropertyStore::new();
        incoming.set_property("encoding", "UTF-8").unwrap();
        incoming.set_property("calendarTimeZone", "UTC").unwrap();
        incoming.set_property("binaryNumberRep", "binary").unwrap();
        incoming.add_assert("{ . lt 10 }", None);
        incoming.add_namespaces(&[(
            alloc::string::String::from("q"),
            alloc::string::String::from("urn:incoming"),
        )]);

        let err = base.try_extend(&incoming).unwrap_err();
        assert_eq!(err.kind, crate::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);

        let exclude = PropertyStore::new();
        let err_ex = base.try_extend_excluding(&incoming, &exclude).unwrap_err();
        assert_eq!(err_ex.kind, crate::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);

        let err_ov = base.try_override_with(&incoming).unwrap_err();
        assert_eq!(err_ov.kind, crate::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);

        let err_mp = base.try_merge_parent(&incoming).unwrap_err();
        assert_eq!(err_mp.kind, crate::error::DFDLErrorKind::ImplementationLimit);
        assert_eq!(base, snapshot);
    }

    #[test]
    fn test_hir02_centralized_precedence_matrix_and_scope_equivalence() {
        let mut doc_default = PropertyStore::new();
        doc_default.set_property("byteOrder", "littleEndian").unwrap();
        doc_default.set_property("encoding", "ISO-8859-1").unwrap();
        doc_default.set_property("representation", "text").unwrap();
        doc_default.set_property("initiator", "[").unwrap();

        let mut parent = PropertyStore::new();
        parent.set_property("encoding", "US-ASCII").unwrap();
        parent.set_property("terminator", ";").unwrap();
        parent.set_property("separator", ",").unwrap();
        parent.set_property("length", "9").unwrap();

        let mut ref_format = PropertyStore::new();
        ref_format.set_property("representation", "binary").unwrap();
        ref_format.set_property("byteOrder", "bigEndian").unwrap();

        let mut local = PropertyStore::new();
        local.set_property("byteOrder", "littleEndian").unwrap();

        // FillMissing from dfdl:ref (local beats ref)
        local
            .try_apply_layer(&ref_format, crate::expr::PropertyMergePolicy::FillMissing)
            .unwrap();
        assert_eq!(local.get_property("byteOrder"), Some("littleEndian"));
        assert_eq!(local.get_property("representation"), Some("binary"));

        // LexicalInheritance from parent via live scope & materialized store
        let root_scope = super::super::PropertyScope::root(&parent);
        let child_scope = root_scope.child(&local);
        let materialized = child_scope.try_materialize().unwrap();

        // Every key must agree between PropertyScope lookup and materialized PropertyStore
        for k in [
            "byteOrder",
            "encoding",
            "representation",
            "terminator",
            "separator",
            "length",
            "initiator",
        ] {
            assert_eq!(
                child_scope.get_property(k),
                materialized.get_property(k),
                "Scope vs materialize diverged on key '{k}'"
            );
        }
        // Inheritable key came from parent; non-inheritable parent keys did NOT leak
        assert_eq!(materialized.get_property("encoding"), Some("US-ASCII"));
        assert_eq!(materialized.get_property("terminator"), None);
        assert_eq!(materialized.get_property("separator"), None);
        assert_eq!(materialized.get_property("length"), None);

        // Document default fills remaining gaps
        let mut final_store = materialized;
        final_store.try_extend(&doc_default).unwrap();
        assert_eq!(final_store.get_property("initiator"), Some("["));
        assert_eq!(final_store.get_property("encoding"), Some("US-ASCII"));
    }

    #[test]
    fn test_hir03_per_binding_provenance_preserved_on_prefix_collision() {
        let mut fmt = PropertyStore::new();
        fmt.set_in_scope_namespaces(alloc::vec![(
            alloc::string::String::from("p"),
            alloc::string::String::from("urn:ns1"),
        )]);
        fmt.set_property_with_provenance("length", "{ $p:len }", Some(42), None)
            .unwrap();

        let mut elem = PropertyStore::new();
        elem.set_in_scope_namespaces(alloc::vec![(
            alloc::string::String::from("p"),
            alloc::string::String::from("urn:ns2"),
        )]);
        elem.set_property_with_provenance("representation", "text", Some(10), None)
            .unwrap();
        elem.set_property_with_provenance("lengthKind", "explicit", Some(10), None)
            .unwrap();

        elem.try_extend(&fmt).unwrap();

        assert_eq!(
            elem.binding_namespaces("length"),
            &[(
                alloc::string::String::from("p"),
                alloc::string::String::from("urn:ns1")
            )]
        );
        assert_eq!(elem.binding_source_line("length"), Some(42));
        assert_eq!(
            elem.binding_namespaces("representation"),
            &[(
                alloc::string::String::from("p"),
                alloc::string::String::from("urn:ns2")
            )]
        );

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
