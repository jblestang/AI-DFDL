//! XPath/DFDL path types (`PathAxis`, `StepTarget`, `PathStep`, `InfosetPath`).
//!
//! Hosted inside `expr` so `expr::ast::ExprAst` and `PathStep::predicate_ast` live in the same
//! module layer, keeping `crate::types` a pure re-export facade with no `types <-> expr` cycle.

mod normalize;
mod steps;

pub use super::model::{InfosetPath, PathAxis, PathStep, StepTarget};
pub use normalize::{
    axis_step_ns_mismatch_with_ns, normalize_axis_step, normalize_plain_infoset_path,
    paths_refer_to_same_node_with_ns, resolve_step_ns, steps_match_node,
};


#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use dfdl_types::types::*;

    /// Verifies `InfosetPath::root`, `try_push`, `pop`, and slash-delimited `Display` formatting.
    #[test]
    fn test_infoset_path() {
        // Arrange: start from root path `/`.
        let mut path = InfosetPath::root();
        assert_eq!(path.to_string(), "/");

        // Act: push two child steps and verify formatted path.
        path.try_push("root").unwrap();
        path.try_push("header").unwrap();
        assert_eq!(path.to_string(), "/root/header");

        // Assert: popping returns `"header"` and leaves `"/root"`.
        assert_eq!(path.pop().as_ref().map(|s| s.raw_target()), Some("header"));
        assert_eq!(path.to_string(), "/root");
    }

    /// Verifies `Namespace`, `QName` parsing, `SourceLocation`, `InfosetPath` predicates/fallbacks, and checked offset math.
    #[test]
    fn test_types_extended_coverage() {
        // Namespace `as_str` accessor returns the original URI slice.
        let ns = Namespace::new("urn:test");
        assert_eq!(ns.as_str(), "urn:test");

        // QName `parse_element_name` splits `pfx:elem` and preserves unprefixed names.
        let qn_prefixed = QName::parse_element_name("pfx:elem");
        assert_eq!(qn_prefixed.local_name, "elem");
        assert_eq!(qn_prefixed.prefix.as_deref(), Some("pfx"));
        assert_eq!(qn_prefixed.prefixed_name(), "pfx:elem");

        let qn_noprefix = QName::parse_element_name("elemOnly");
        assert_eq!(qn_noprefix.prefix, None);
        assert_eq!(qn_noprefix.prefixed_name(), "elemOnly");

        // SourceLocation records 0-based byte offset and optional 1-based line/column.
        let loc = SourceLocation::at_offset(42).with_line_col(10, 5);
        assert_eq!(loc.byte_offset, 42);
        assert_eq!(loc.line, Some(10));
        assert_eq!(loc.column, Some(5));

        // InfosetPath root absoluteness and Display formatting.
        let root_path = InfosetPath::root();
        assert!(root_path.is_absolute());
        assert_eq!(alloc::format!("{}", root_path), "/");

        // Relative path construction and `try_push` prefix stripping vs `try_push_raw` retention.
        let mut path = InfosetPath::from_parts(alloc::vec!["root".into()], false);
        assert!(!path.is_absolute());
        assert_eq!(&path.segments()[..], &["root"]);

        // `try_push` strips `pfx:` while preserving `[1]` index predicate.
        path.try_push("pfx:item[1]").unwrap();
        assert_eq!(path.segments()[1], "item[1]");

        // Reversed brackets `]reversed[` are not treated as predicates, only prefix is stripped.
        path.try_push("pfx:item]reversed[").unwrap();
        assert_eq!(path.segments()[2], "item]reversed[");

        // `try_push_raw` retains the `raw:` prefix verbatim.
        path.try_push_raw("raw:segment").unwrap();
        assert_eq!(path.segments()[3], "raw:segment");
        assert_eq!(
            alloc::format!("{}", path),
            "root/item[1]/item]reversed[/raw:segment"
        );

        let popped = path.pop();
        assert_eq!(popped.as_ref().map(|s| s.raw_target()), Some("raw:segment"));

        // InfosetPath `parse` uses Pest grammar and preserves leading-slash absoluteness on fallback.
        #[cfg(feature = "expr-parser")]
        {
            let parsed = InfosetPath::parse("/root/header");
            assert!(parsed.is_absolute());
            let bad_parsed = InfosetPath::parse("/[invalid]]path");
            assert!(bad_parsed.is_absolute());
            let rel_bad = InfosetPath::parse("[invalid]]rel");
            assert!(!rel_bad.is_absolute());
        }

        // Policy enum variants are distinct.
        let p1 = UnqualifiedPathStepPolicy::DefaultNamespace;
        let p2 = UnqualifiedPathStepPolicy::PreferDefaultNamespace;
        assert_ne!(p1, p2);

        // BitOffset checked arithmetic including underflow and `usize::MAX` overflow.
        let bo1 = BitOffset(10);
        let bo2 = BitOffset(20);
        assert_eq!(bo1.checked_add(bo2), Some(BitOffset(30)));
        assert_eq!(bo2.checked_sub(bo1), Some(BitOffset(10)));
        assert_eq!(bo1.checked_sub(bo2), None);
        assert_eq!(BitOffset(usize::MAX).checked_add(BitOffset(1)), None);

        // ByteOffset checked arithmetic and `to_bit_offset` overflow guard at `usize::MAX`.
        let by1 = ByteOffset(5);
        let by2 = ByteOffset(15);
        assert_eq!(by1.checked_add(by2), Some(ByteOffset(20)));
        assert_eq!(by2.checked_sub(by1), Some(ByteOffset(10)));
        assert_eq!(by1.checked_sub(by2), None);
        assert_eq!(ByteOffset(usize::MAX).checked_add(ByteOffset(1)), None);
        assert_eq!(ByteOffset(usize::MAX).to_bit_offset(), None);

        // SymbolId stores its raw `u32` handle.
        let sym = SymbolId(42);
        assert_eq!(sym.0, 42);
    }

    /// Verifies structured `PathStep` construction, segment roundtripping, Clark/parent/self steps, and `InfosetPath::from_steps`.
    #[test]
    fn test_path_step_structured_and_infoset_path() {
        // Arrange: construct a prefixed child step with 1-based index `[2]`.
        let step = PathStep::new(
            PathAxis::Child,
            StepTarget::Prefixed {
                prefix: "ns".into(),
                local: "field".into(),
                raw: "ns:field".into(),
            },
            Some(2),
            None,
        );
        assert_eq!(step.axis, PathAxis::Child);
        assert_eq!(step.raw_target(), "ns:field");
        assert_eq!(step.prefix(), Some("ns"));
        assert_eq!(step.local_name(), "field");
        assert_eq!(step.index_predicate, Some(2));
        assert!(!step.is_self());
        assert!(!step.is_parent());
        assert_eq!(step.to_segment_string(), "ns:field[2]");

        // Roundtrip parsing from canonical segment string `"ns:field[2]"`.
        let from_seg = PathStep::from_segment("ns:field[2]");
        assert_eq!(from_seg.raw_target(), "ns:field");
        assert_eq!(from_seg.index_predicate, Some(2));
        assert_eq!(from_seg.to_segment_string(), "ns:field[2]");

        // Clark notation target parses URI and local name separately.
        let clark_step = PathStep::from_segment("{urn:test}elem");
        assert_eq!(clark_step.clark_uri(), Some("urn:test"));
        assert_eq!(clark_step.local_name(), "elem");
        assert_eq!(clark_step.raw_target(), "{urn:test}elem");

        // Parent `..` and Self `.` shorthand steps map to their respective axes and node targets.
        let parent_step = PathStep::from_segment("..");
        assert!(parent_step.is_parent());
        assert_eq!(parent_step.axis, PathAxis::Parent);
        assert_eq!(parent_step.target, StepTarget::ParentNode);

        let self_step = PathStep::from_segment(".");
        assert!(self_step.is_self());
        assert_eq!(self_step.axis, PathAxis::SelfAxis);
        assert_eq!(self_step.target, StepTarget::SelfNode);

        // Construct an `InfosetPath` from structured steps and verify `pop_step` / `try_push_step`.
        let mut path = InfosetPath::from_steps(alloc::vec![step, parent_step], true);
        assert!(path.is_absolute());
        assert_eq!(path.steps().len(), 2);
        assert_eq!(&path.segments()[..], &["ns:field[2]", ".."]);

        let popped_step = path.pop_step();
        assert!(popped_step.is_some());
        assert!(popped_step.unwrap().is_parent());
        assert_eq!(path.steps().len(), 1);

        path.try_push_step(self_step).unwrap();
        assert_eq!(path.steps().len(), 2);
        assert!(path.steps()[1].is_self());
    }

    /// Verifies `InfosetPath` relative vs absolute `Display` formatting,
    /// Clark URI preservation in `try_push`, and axis prefixes (`child::`/`parent::`/`self::`).
    #[test]
    fn test_wave_c4b_infoset_path_display_clark_and_axis() {
        // Relative paths render empty when empty and omit leading `/` when non-empty.
        let rel_empty = InfosetPath::from_parts(alloc::vec![], false);
        assert_eq!(alloc::format!("{}", rel_empty), "");
        let rel = InfosetPath::from_parts(alloc::vec!["a".into(), "b".into()], false);
        assert_eq!(alloc::format!("{}", rel), "a/b");

        // `try_push` preserves Clark URI even when the URI contains colons (`http://...:8080/...`).
        let mut clark_path = InfosetPath::root();
        clark_path
            .try_push("{http://example.com:8080/ns}elem[2]")
            .unwrap();
        assert_eq!(
            alloc::format!("{}", clark_path),
            "/{http://example.com:8080/ns}elem[2]"
        );

        // Explicit XPath axes (`child::`, `parent::`, `self::`) resolve to the expected `PathAxis` and `StepTarget`.
        assert_eq!(
            StepTarget::parse("child::foo"),
            StepTarget::Unprefixed("foo".into())
        );
        let p_step = PathStep::from_segment("parent::bar[1]");
        assert_eq!(p_step.axis, PathAxis::Parent);
        assert_eq!(p_step.target, StepTarget::Unprefixed("bar".into()));
        assert_eq!(p_step.index_predicate, Some(1));
        let s_step = PathStep::from_segment("self::baz");
        assert_eq!(s_step.axis, PathAxis::SelfAxis);
        assert_eq!(s_step.target, StepTarget::Unprefixed("baz".into()));
    }

    /// Verifies `StepTarget::QName` equality/accessor parity and `InfosetPath::clear_as` buffer reuse.
    #[test]
    fn test_step_target_qname_and_infoset_path_reuse() {
        // Arrange: build a namespaced `QName` step and an equivalent parsed Clark step.
        let mut qn_ns = QName::with_namespace("urn:ns", "item", Some("p"));
        assert_eq!(qn_ns.clark_or_local(), "{urn:ns}item");
        let step_qname_ns = PathStep::new(
            PathAxis::Child,
            StepTarget::QName(qn_ns.clone()),
            None,
            None,
        );
        let step_clark = PathStep::new(
            PathAxis::Child,
            StepTarget::parse("{urn:ns}item"),
            None,
            None,
        );

        // Assert: `StepTarget::QName` compares equal symmetrically against `StepTarget::Clark` and exposes identical accessors.
        assert_eq!(step_qname_ns, step_clark);
        assert_eq!(step_clark, step_qname_ns);
        assert_eq!(step_qname_ns.raw_target(), "{urn:ns}item");
        assert_eq!(step_qname_ns.local_name(), "item");
        assert_eq!(step_qname_ns.clark_uri(), Some("urn:ns"));
        assert_eq!(step_qname_ns.prefix(), None);

        // Act & Assert: `set_local_name` and `set_namespace` recompute the cached `clark_name`.
        qn_ns.set_local_name("item2");
        assert_eq!(qn_ns.clark_or_local(), "{urn:ns}item2");
        qn_ns.set_namespace(None);
        assert_eq!(qn_ns.clark_or_local(), "item2");

        // Arrange & Assert: unnamespaced `StepTarget::QName` compares equal symmetrically with `StepTarget::Unprefixed`.
        let qn_local = QName::local("plain");
        let step_qname_local =
            PathStep::new(PathAxis::Child, StepTarget::QName(qn_local), None, None);
        let step_unpref = PathStep::new(
            PathAxis::Child,
            StepTarget::Unprefixed(String::from("plain")),
            None,
            None,
        );
        assert_eq!(step_qname_local, step_unpref);
        assert_eq!(step_unpref, step_qname_local);
        assert_ne!(step_qname_ns, step_qname_local);
        assert_eq!(step_qname_local.raw_target(), "plain");
        assert_eq!(step_qname_local.clark_uri(), None);

        // Arrange, Act & Assert: `clear_as` retains the backing `Vec` allocation pointer across reuse.
        let mut path = InfosetPath::with_capacity(8, true);
        path.try_push_step(step_clark).unwrap();
        path.try_push_step(step_qname_local).unwrap();
        let cap_before = path.steps().as_ptr();
        path.clear_as(false);
        assert!(!path.is_absolute());
        assert!(path.steps().is_empty());
        path.try_reserve_steps(4).unwrap();
        path.try_push_step(step_unpref).unwrap();
        assert_eq!(path.steps().as_ptr(), cap_before);
    }
}
