//! Tests moved from `dfdl-core/src/schema/semantic/arena_eligibility.rs`.

/// Unit tests verifying `SchemaCapabilities` direct-arena bitflags and static eligibility lowering.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    extern crate alloc;
    use core::mem::size_of;

    use dfdl_core::encoding::EncodingKind;
    use dfdl_infoset::DfdlSimpleType;
    use dfdl_io::io::{BitOrder, ByteOrder};
    use dfdl_core::schema::types::DfdlProp;
    use dfdl_hir::ir::{
        CompiledElement, CompiledSequence, CompiledType, ResolvedProperties, TermKind,
    };
    use dfdl_core::schema::semantic::arena_eligibility::{
        compute_direct_arena_parse, compute_direct_arena_unparse,
    };
    use dfdl_core::schema::semantic::lowering::{SchemaCapabilities, SemanticSchema};
    use dfdl_core::schema::types::{LengthKind, OccursCountKind, Representation};
    use dfdl_hir::SchemaBuilder;
    use dfdl_types::QName;

    /// Verifies compact struct sizes and non-destructive toggling of direct-arena capability bits.
    #[test]
    fn test_direct_arena_capability_bits_layout_and_toggle() {
        // Guard against accidental size regressions on `SchemaCapabilities` (2 bytes) and `SemanticSchema`.
        assert_eq!(size_of::<SchemaCapabilities>(), 2);
        assert!(size_of::<SemanticSchema>() <= 600);

        // Arrange: start with `has_length_fn_exprs = true` and direct-arena flags unset.
        let base = SchemaCapabilities::from_flags(false, true, false);
        assert!(!base.supports_direct_arena_parse());
        assert!(!base.supports_direct_arena_unparse());
        assert!(!base.has_hidden_groups());
        assert!(base.has_length_fn_exprs());

        // Act/Assert: enable both direct-arena bits and confirm pre-existing bits remain intact.
        let both = base.with_direct_arena(true, true);
        assert!(both.supports_direct_arena_parse());
        assert!(both.supports_direct_arena_unparse());
        assert!(both.has_length_fn_exprs());
        assert!(!both.has_hidden_groups());
        assert!(!both.has_dynamic_bo_enc_or_unsignaled_utf());

        // Act/Assert: clear only unparse bit and verify parse + length-expr bits stay preserved.
        let parse_only = both.with_direct_arena(true, false);
        assert!(parse_only.supports_direct_arena_parse());
        assert!(!parse_only.supports_direct_arena_unparse());
        assert!(parse_only.has_length_fn_exprs());
    }

    /// Verifies that `SemanticSchema` lowering precomputes the exact same direct-arena flags as
    /// `compute_direct_arena_parse` / `compute_direct_arena_unparse` for eligible and ineligible schemas.
    #[test]
    fn test_direct_arena_precomputation_matches_lowering_eligible_and_ineligible() {
        // 1. Fixed binary schema -> eligible for both parse and unparse.
        // Arrange: build a 1-field (`xs:unsignedInt`, big-endian, implicit fixed length) complex root.
        let mut sb = SchemaBuilder::new();
        let bin_p = ResolvedProperties {
            representation: Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            bit_order: BitOrder::MostSignificantBitFirst,
            encoding: EncodingKind::Ascii,
            length_kind: LengthKind::Implicit,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        let f1 = sb
            .add_term_with_props(
                QName::local("id"),
                TermKind::Element(CompiledElement {
                    name: QName::local("id"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_p.clone(),
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![f1],
                }),
                bin_p.clone(),
            )
            .unwrap();
        let root = sb
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                bin_p,
            )
            .unwrap();
        sb.set_root(root);
        // Act: lower to `SemanticSchema`.
        let eligible = sb.build_semantic().unwrap();
        // Assert: cached capabilities match standalone eligibility computations and are both `true`.
        assert_eq!(
            eligible.capabilities().supports_direct_arena_parse(),
            compute_direct_arena_parse(&eligible)
        );
        assert_eq!(
            eligible.capabilities().supports_direct_arena_unparse(),
            compute_direct_arena_unparse(&eligible)
        );
        assert!(eligible.capabilities().supports_direct_arena_parse());
        assert!(eligible.capabilities().supports_direct_arena_unparse());

        // 2. Delimited text schema -> ineligible for both parse and unparse.
        // Arrange: build a UTF-8 delimited `xs:string` inside a comma-separated sequence.
        let mut sb2 = SchemaBuilder::new();
        let txt_p = ResolvedProperties {
            representation: Representation::Text,
            encoding: EncodingKind::Utf8,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };
        let t1 = sb2
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p.clone(),
            )
            .unwrap();
        let mut seq_p = txt_p.clone();
        seq_p.separator_prop = Some(DfdlProp::Constant(alloc::string::String::from(",")));
        let tseq = sb2
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: alloc::vec![t1],
                }),
                seq_p,
            )
            .unwrap();
        let troot = sb2
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(tseq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                txt_p,
            )
            .unwrap();
        sb2.set_root(troot);
        // Act: lower to `SemanticSchema`.
        let delimited = sb2.build_semantic().unwrap();
        // Assert: cached capabilities are both `false` and match standalone eligibility calls.
        assert!(!delimited.capabilities().supports_direct_arena_parse());
        assert!(!delimited.capabilities().supports_direct_arena_unparse());
        assert_eq!(
            delimited.capabilities().supports_direct_arena_parse(),
            compute_direct_arena_parse(&delimited)
        );
        assert_eq!(
            delimited.capabilities().supports_direct_arena_unparse(),
            compute_direct_arena_unparse(&delimited)
        );
    }
}
