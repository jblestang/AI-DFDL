//! Root test harness, shared imports, schema fixtures, and test-only `ParserEngine` shims.
//!
//! # Purpose and Architecture Role
//!
//! This module serves as the central entry point (`crate::tests`) for all
//! unit and conformance tests exercising the DFDL 1.0 parser kernel. It performs four roles:
//!
//! 1. **Shared test prelude**: Re-exports internal parser sub-modules (`binary`, `delimiters`,
//!    `element`, `calendar`, `numbers`), infoset types, I/O traits, and schema IR types via
//!    `pub(super) use` so child test modules share a consistent vocabulary without duplicating
//!    import boilerplate.
//! 2. **Minimal schema fixtures**: Provides `dummy_schema` and `dummy_schema_with_max_hex` to
//!    construct valid single-element `SemanticSchema` instances for engine tests that operate on
//!    standalone values or bit-stream primitives.
//! 3. **Submodule registry**: Declares the seven specialized test submodules covering choices,
//!    binary codecs, occurrence/cluster regressions, end-to-end engine execution, delimiter
//!    matching, PoU/backtracking internals, and scalar/framing behavior.
//! 4. **Legacy-to-plan compatibility shims**: Extends `ParserEngine<'a>` with test-only helpers
//!    (`parse_binary_value`, `parse_text_value`, `parse_calendar_from_digits`,
//!    `parse_binary_seconds_or_millis`, `evaluate_length_property`, and
//!    `parse_simple_value_with_content_start`) that wrap ad-hoc `ResolvedProperties` into a
//!    synthetic single-term `CompiledSchema`, lower it to `SemanticSchema`, and delegate to the
//!    production `*_with_plan` / `*_plan` entry points.
//!
//! # Key Invariants
//!
//! - **Schema-swap restoration**: Every `ParserEngine<'a>` shim temporarily installs a leaked
//!   single-term `SemanticSchema` via `core::mem::replace(&mut self.schema, sch)` and restores
//!   `prev_schema` before returning, ensuring subsequent calls observe the caller's original
//!   schema even when parsing fails.
//! - **Context preservation**: Synthetic `CompiledSchema` instances inherit the caller's
//!   `variable_map` and `tunables` (`set_tunables_for_test`) so DFDL variable references and
//!   implementation limits behave identically to full XSD-compiled schemas.
//! - **Lifetime trade-off**: Single-term test schemas use `alloc::boxed::Box::leak` to satisfy
//!   the `'a` borrow on `ParserEngine<'a>` inside `no_std` + `alloc` unit tests; this intentional
//!   leak is bounded to short-lived test processes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, and Length Calculations)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple Types and Physical Representations)
//! - [DFDL 1.0 §14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187) (Unordered Sequences and Separator Disambiguation)

// Relax strict workspace lints inside test code where `.unwrap()`, `.expect()`,
// indexing, panics, and test-only arithmetic are idiomatic and intentional.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::field_reassign_with_default,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

    // Re-export parser parent items and sibling helper modules for child test suites.
    pub(super) use super::*;
    pub(super) use super::binary::*;
    pub(super) use super::delimiters::*;
    pub(super) use super::element::*;
    pub(super) use super::calendar::*;
    pub(super) use super::numbers::*;
    // Re-export infoset value/tree representations and byte-source/order I/O primitives.
    pub(super) use dfdl_core::infoset::{DfdlSimpleType, DfdlValue};
    pub(super) use dfdl_core::infoset::tree::InfosetNode;
    pub(super) use dfdl_core::io::source::SliceByteSource;
    pub(super) use dfdl_core::io::traits::{BitOrder, ByteOrder};
    // Re-export schema builder, IR descriptors, and QName identifier types.
    pub(super) use dfdl_hir::builder::SchemaBuilder;
    pub(super) use dfdl_hir::ir::{
        CalendarCheckPolicy, CalendarFirstDayOfWeek, CompiledChoice, CompiledElement,
        CompiledSchema, CompiledSequence, CompiledType, LengthKind, OccursCountKind,
        Representation, ResolvedProperties, SeparatorPosition, TermKind, TextTrimKind,
    };
    pub(super) use dfdl_core::types::QName;
    // Re-export `alloc` helpers for `no_std`-compatible test construction.
    pub(super) use alloc::string::ToString;
    pub(super) use alloc::vec;

    /// Builds a minimal valid `SemanticSchema` with default `max_hex_binary_length_in_bytes`.
    ///
    /// Convenience wrapper around `dummy_schema_with_max_hex(None)` for tests that need a
    /// `ParserEngine` instance (for example, to call low-level `parse_binary_value` or
    /// `parse_text_value` shims) without defining a custom schema graph.
    ///
    /// # Returns
    ///
    /// A compiled `SemanticSchema` containing a single required `xs:int` element named `root`.
    pub(super) fn dummy_schema() -> dfdl_core::schema::semantic::SemanticSchema {
        dummy_schema_with_max_hex(None)
    }

    /// Builds a minimal valid `SemanticSchema` with an optional `xs:hexBinary` byte-length cap.
    ///
    /// Constructs a single-element schema (`root` of type `xs:int`, `minOccurs = 1`,
    /// `maxOccurs = 1`, non-nillable) and optionally configures the builder's
    /// `max_hex_binary_length_in_bytes` tunable before lowering to `SemanticSchema`.
    ///
    /// # Arguments
    ///
    /// * `max_hex` - Optional upper bound in bytes for `xs:hexBinary` allocations; `None`
    ///   retains `SchemaBuilder`'s default limit.
    ///
    /// # Returns
    ///
    /// A lowered `SemanticSchema` rooted at `root`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) (DFDL Schema Structure and Simple Types)
    pub(super) fn dummy_schema_with_max_hex(
        max_hex: Option<usize>,
    ) -> dfdl_core::schema::semantic::SemanticSchema {
        // Initialize a fresh builder and apply the requested hex-binary tunable override.
        let mut builder = SchemaBuilder::new();
        builder.max_hex_binary_length_in_bytes = max_hex;
        // Define a single mandatory `xs:int` root element with default framing properties.
        let elem = CompiledElement {
            name: dfdl_core::types::QName::local("root"),
            type_ir: dfdl_hir::ir::CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Register the root term and compile the semantic schema (infallible for this fixture).
        let root = builder
            .add_term(dfdl_core::types::QName::local("root"), TermKind::Element(elem))
            .unwrap();
        builder.set_root(root);
        builder.build_semantic().unwrap()
    }


/// Core parser engine primitives, choice dispatch, backtracking, and expression tests.
mod basics_and_choices;
/// Comprehensive cross-cutting binary and extended text parser/unparser conformance tests.
mod binary_comprehensive;
/// Targeted DFDL conformance clusters, occurs/loop guards, and unordered-sequence regressions.
mod clusters_and_occurs;
/// End-to-end `ParserEngine` execution, layer transforms, and scalar edge-case tests.
mod engine;
/// Internal delimiter scanning, `%WSP*;`/`%NL;` classes, escape schemes, and nil handling tests.
mod internal_delimiters;
/// Internal `ParserEngine` PoU checkpoints, speculative rollback, bounded scopes, and groups.
mod internal_engine_and_pous;
/// Internal scalar decoding, framing, and wave conformance tests (`scalars`, `wave_pu*`).
mod internal_scalars_and_framing;

    /// Verifies that an unordered sequence reports the enclosing delimiter when a longer
    /// in-scope terminator matches ahead of the sequence separator.
    ///
    /// Exercises `ParserEngine::parse_single_unordered_element_occurrence` with a postfix
    /// separator `","` nested inside an element whose enclosing terminator is `",,"`. Given
    /// input `"foo,,"`, the longer in-scope terminator must take precedence over the shorter
    /// separator and surface the diagnostic containing both `"Found enclosing delimiter"` and
    /// `"in-scope terminator matches longer than separator"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) (Initiators, Terminators, and Delimiter Precedence)
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (`dfdl:separatorPosition="postfix"`)
    /// - [DFDL 1.0 §14.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570189) (Unordered Sequence Element Parsing)
    #[test]
    fn test_unordered_separator_longer_enclosing_terminator_reports_enclosing_delim() {
        // Arrange: build `root` (delimited, terminator `",,"`) -> unordered `seq` (postfix `","`) -> `a` (`1..5`).
        let mut builder = SchemaBuilder::new();
        let a_id = builder
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(5),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_id = builder
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![a_id],
                }),
                ResolvedProperties {
                    sequence_kind: dfdl_core::schema::types::SequenceKind::Unordered,
                    separator_prop: Some(",".into()),
                    separator_position: SeparatorPosition::Postfix,
                    ..Default::default()
                },
            )
            .unwrap();
        let root_id = builder
            .add_term_with_props(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_id),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    terminator_prop: Some(",,".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();
        let sem = &schema;
        let a_term = sem.semantic_term(a_id).unwrap();
        // Arrange: create a UTF-8 `BitReader` over `"foo,,"` and push the enclosing `",,"` terminator onto scope.
        let src = SliceByteSource::new(b"foo,,");
        let mut reader = dfdl_core::io::bitstream::BitReader::new(
            src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut engine = ParserEngine::new(sem, &mut reader);
        engine
            .in_scope_terminators
            .push(dfdl_core::schema::common::InScopeDelimiter::new(
                ",,".into(),
                false,
                dfdl_core::encoding::EncodingKind::Utf8,
            ));
        let mut ib = dfdl_core::infoset::InfosetBuilder::new();
        let mut treat_as_absent = false;
        // Act: parse one occurrence of `a` with postfix separator `","`; expect delimiter-precedence error.
        let err = engine
            .parse_single_unordered_element_occurrence(
                a_term,
                &mut ib,
                Some(","),
                SeparatorPosition::Postfix,
                dfdl_core::schema::types::AlignmentKind::Automatic,
                BitOrder::MostSignificantBitFirst,
                0,
                0,
                false,
                &mut treat_as_absent,
            )
            .unwrap_err();
        // Assert: verify diagnostic specifically flags the longer in-scope enclosing terminator.
        let msg = alloc::format!("{}", err);
        assert!(
            msg.contains("Found enclosing delimiter")
                && msg.contains("in-scope terminator matches longer than separator"),
            "unexpected error: {}",
            msg
        );
        // Keep `root_id` referenced to silence unused-variable warnings in test builds.
        let _ = root_id;
    }

    /// Test-only `ParserEngine<'a>` adapter methods that lower ad-hoc `ResolvedProperties`
    /// into single-term `SemanticSchema` plans on the fly.
    impl<'a> ParserEngine<'a> {
        /// Parses a single binary scalar value using ad-hoc `ResolvedProperties` in unit tests.
        ///
        /// Clones `props`, forces `representation = Representation::Binary`, constructs a
        /// synthetic single-element `CompiledSchema` rooted at `NodeId(0)`, lowers it via
        /// `SemanticLowerer::lower_for_test`, and temporarily swaps it onto `self.schema`
        /// before delegating to `parse_binary_value_with_plan`.
        ///
        /// # Arguments
        ///
        /// * `simple_type` - Logical DFDL simple type to decode from the bit stream.
        /// * `props` - Framing, byte-order, bit-order, and binary representation properties.
        /// * `dynamic_len` - Optional runtime-evaluated length in `dfdl:lengthUnits` (`None`
        ///   uses static/implicit sizing from `props`).
        ///
        /// # Returns
        ///
        /// The decoded `DfdlValue` on success.
        ///
        /// # Errors
        ///
        /// Propagates `DFDLError` from `parse_binary_value_with_plan` (including schema-definition
        /// length/representation errors and parse/EOF errors) after restoring `self.schema`.
        ///
        /// # Normative References
        ///
        /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation="binary"`)
        /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Simple Types with Binary Representation)
        pub(in crate) fn parse_binary_value(
            &mut self,
            simple_type: DfdlSimpleType,
            props: &ResolvedProperties,
            dynamic_len: Option<usize>,
        ) -> dfdl_core::error::DFDLResult<DfdlValue> {
            // Force binary representation regardless of caller defaults.
            let mut bin_props = props.clone();
            bin_props.representation = Representation::Binary;
            // Wrap properties in a synthetic single-element `root` term at `NodeId(0)`.
            let term_ir = dfdl_hir::ir::CompiledTerm {
                id: dfdl_core::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(simple_type),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(bin_props),
            };
            // Preserve caller variables and tunables across lowering, then leak the temporary schema for `'a`.
            let hir = CompiledSchema::new_for_test(
                dfdl_core::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = dfdl_hir::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            // Swap `self.schema` for the duration of the call and restore before returning.
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(dfdl_core::schema::types::NodeId(0)).unwrap();
            let plan = self.schema.codec_plan(dfdl_core::schema::types::NodeId(0)).unwrap();
            let res = self.parse_binary_value_with_plan(plan, simple_type, sterm, dynamic_len);
            self.schema = prev_schema;
            res
        }

        /// Parses a single text scalar value using ad-hoc `ResolvedProperties` in unit tests.
        ///
        /// Builds a synthetic single-term `CompiledSchema` carrying `props`, lowers it to a
        /// `SemanticSchema` (preserving `variable_map` and `tunables`), temporarily swaps it
        /// onto `self.schema`, and delegates to `parse_text_value_with_plan`.
        ///
        /// # Arguments
        ///
        /// * `simple_type` - Logical DFDL simple type to decode from the text payload.
        /// * `props` - Encoding, justification/trim/pad, pattern, and text-number/calendar properties.
        /// * `dynamic_len` - Optional pre-evaluated length in `dfdl:lengthUnits` (`None` relies
        ///   on delimiter/pattern/implicit framing in `props`).
        /// * `builder` - Read-only `InfosetBuilder` context used by expression evaluations.
        /// * `elem_name` - Optional element name included in parse diagnostics.
        ///
        /// # Returns
        ///
        /// The decoded `DfdlValue` on success.
        ///
        /// # Errors
        ///
        /// Propagates `DFDLError` from `parse_text_value_with_plan` (framing, encoding, escape,
        /// or lexical conversion errors) after restoring `self.schema`.
        ///
        /// # Normative References
        ///
        /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Simple Types with Text Representation)
        /// - [DFDL 1.0 §13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163) (Text Representation Properties)
        pub(in crate) fn parse_text_value(
            &mut self,
            simple_type: DfdlSimpleType,
            props: &ResolvedProperties,
            dynamic_len: Option<usize>,
            builder: &dfdl_core::infoset::InfosetBuilder,
            elem_name: Option<&str>,
        ) -> dfdl_core::error::DFDLResult<DfdlValue> {
            // Synthesize a single-element `CompiledTerm` at `NodeId(0)` with caller `props`.
            let term_ir = dfdl_hir::ir::CompiledTerm {
                id: dfdl_core::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(simple_type),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(props.clone()),
            };
            // Lower with inherited variables/tunables and install temporarily on `self.schema`.
            let hir = CompiledSchema::new_for_test(
                dfdl_core::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = dfdl_hir::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(dfdl_core::schema::types::NodeId(0)).unwrap();
            let plan = self.schema.codec_plan(dfdl_core::schema::types::NodeId(0)).unwrap();
            let res = self.parse_text_value_with_plan(
                plan,
                simple_type,
                sterm,
                dynamic_len,
                builder,
                elem_name,
            );
            // Restore original schema unconditionally before propagating result.
            self.schema = prev_schema;
            res
        }

        /// Parses a calendar value from an extracted digit string using ad-hoc calendar properties.
        ///
        /// Compiles a `CalendarPlan` from `(simple_type, props)` and delegates to
        /// `ParserEngine::parse_calendar_from_digits_plan`. Used to unit-test packed/BCD binary
        /// calendar digit decoding without constructing a full `SemanticSchema`.
        ///
        /// # Arguments
        ///
        /// * `digits` - Raw unpacked decimal digit string (for example `"20240115"`).
        /// * `props` - Calendar pattern, check-policy, century-start, and timezone properties.
        /// * `simple_type` - Target calendar simple type (`Date`, `Time`, or `DateTime`).
        ///
        /// # Returns
        ///
        /// Canonical ISO-8601 / XML Schema lexical calendar string.
        ///
        /// # Errors
        ///
        /// Returns `DFDLError` when `calendarPatternKind="explicit"` lacks a non-empty pattern
        /// (`SchemaDefinition`) or when `digits` fails pattern matching or calendar validation (`Parse`).
        ///
        /// # Normative References
        ///
        /// - [DFDL 1.0 §13.11](https://daffodil.apache.org/docs/dfdl/#_Toc62570173) (Calendar Properties)
        /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (Binary Calendar Representation)
        pub(in crate) fn parse_calendar_from_digits(
            &self,
            digits: &str,
            props: &ResolvedProperties,
            simple_type: DfdlSimpleType,
        ) -> dfdl_core::error::DFDLResult<alloc::string::String> {
            // Lower calendar properties into a `CalendarPlan` and delegate to the plan-based parser.
            let cal = dfdl_hir::lowering::calendar::calendar_plan_from_term_props(simple_type, props);
            self.parse_calendar_from_digits_plan(digits, cal.as_ref(), simple_type)
        }

        /// Decodes a binary `binarySeconds` or `binaryMilliseconds` byte slice into an ISO-8601
        /// calendar string using ad-hoc `ResolvedProperties`.
        ///
        /// Compiles a `CalendarPlan` from `(simple_type, props)` and delegates to
        /// `ParserEngine::parse_binary_seconds_or_millis_plan`.
        ///
        /// # Arguments
        ///
        /// * `bytes` - Raw two's-complement signed integer bytes representing seconds or
        ///   milliseconds relative to `dfdl:binaryCalendarEpoch`.
        /// * `props` - Calendar epoch (`binaryCalendarEpoch`), representation (`binaryCalendarRep`),
        ///   and timezone properties.
        /// * `simple_type` - Target calendar simple type (`Date`, `Time`, or `DateTime`).
        /// * `eff_byte_order` - Effective `ByteOrder` used to decode multi-byte integer values.
        ///
        /// # Returns
        ///
        /// Formatted XML Schema lexical calendar string on success.
        ///
        /// # Errors
        ///
        /// Propagates `SchemaDefinition` errors for malformed `binaryCalendarEpoch` values or
        /// `Parse` errors if epoch arithmetic overflows or falls outside Gregorian years `1..=9999`.
        ///
        /// # Normative References
        ///
        /// - [DFDL 1.0 §13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570177) (`binarySeconds`, `binaryMilliseconds`, `binaryCalendarEpoch`)
        /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Date and Time Datatypes)
        pub(in crate) fn parse_binary_seconds_or_millis(
            bytes: &[u8],
            props: &ResolvedProperties,
            simple_type: DfdlSimpleType,
            eff_byte_order: ByteOrder,
        ) -> dfdl_core::error::DFDLResult<alloc::string::String> {
            // Build `CalendarPlan` on demand and forward to the static epoch-offset decoder.
            let cal = dfdl_hir::lowering::calendar::calendar_plan_from_term_props(simple_type, props);
            Self::parse_binary_seconds_or_millis_plan(bytes, cal.as_ref(), simple_type, eff_byte_order)
        }

        /// Evaluates `dfdl:length` for ad-hoc `ResolvedProperties` in unit tests.
        ///
        /// Wraps `props` in a synthetic `xs:string` element term at `NodeId(0)`, lowers it to a
        /// temporary `SemanticSchema`, swaps it onto `self.schema`, and delegates to
        /// `evaluate_length_property_for_term_rep` using `props.representation`.
        ///
        /// # Arguments
        ///
        /// * `props` - Framing properties containing `length_kind`, `length_units`, and static or
        ///   expression-based `length` settings.
        /// * `elem_name` - Optional element name used to scope XPath relative paths and diagnostics.
        /// * `builder` - Read-only `InfosetBuilder` state for resolving XPath length expressions.
        ///
        /// # Returns
        ///
        /// `Ok(Some(len))` when a concrete length in `dfdl:lengthUnits` applies, or `Ok(None)` for
        /// non-explicit/implicit lengths (for example `Delimited`, `Pattern`, or binary `Implicit`).
        ///
        /// # Errors
        ///
        /// Propagates expression evaluation, negative-length, or schema-definition errors after
        /// restoring `self.schema`.
        ///
        /// # Normative References
        ///
        /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Properties for Specifying Length)
        /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (`dfdl:lengthKind`)
        pub(in crate) fn evaluate_length_property(
            &mut self,
            props: &ResolvedProperties,
            elem_name: Option<&str>,
            builder: &dfdl_core::infoset::InfosetBuilder,
        ) -> dfdl_core::error::DFDLResult<Option<usize>> {
            // Synthesize an `xs:string` element term so text/binary length rules lower cleanly.
            let term_ir = dfdl_hir::ir::CompiledTerm {
                id: dfdl_core::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(props.clone()),
            };
            // Lower with inherited variables/tunables and temporarily swap onto `self.schema`.
            let hir = CompiledSchema::new_for_test(
                dfdl_core::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = dfdl_hir::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(dfdl_core::schema::types::NodeId(0)).unwrap();
            let res = self.evaluate_length_property_for_term_rep(
                sterm,
                elem_name,
                builder,
                props.representation,
            );
            // Restore original schema before returning length result.
            self.schema = prev_schema;
            res
        }

        /// Parses a simple element's full framed value and reports its content start bit offset.
        ///
        /// Synthesizes a single-element `CompiledSchema` at `NodeId(0)` from `(simple_type, props)`,
        /// lowers it to a `SemanticSchema`, temporarily installs it on `self.schema`, and delegates
        /// to `parse_simple_value_with_resolved_plan` (handling alignment, prefix lengths, dynamic
        /// property overrides, and representation dispatch).
        ///
        /// # Arguments
        ///
        /// * `simple_type` - Logical DFDL simple type of the element.
        /// * `elem_name` - Optional element name for XPath context and error messages.
        /// * `props` - Complete resolved framing and representation properties for the element.
        /// * `builder` - Read-only `InfosetBuilder` state for dynamic property expressions.
        ///
        /// # Returns
        ///
        /// A tuple `(value, content_start_bit_offset)` where `content_start_bit_offset` is the
        /// 0-based bit position in `self.reader` immediately after alignment/prefix framing and
        /// right before the element's content region begins.
        ///
        /// # Errors
        ///
        /// Propagates alignment, length-prefix, dynamic-property, or value-decoding errors after
        /// restoring `self.schema`.
        ///
        /// # Normative References
        ///
        /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
        /// - [DFDL 1.0 §12.3.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570154) (`dfdl:lengthKind="prefixed"`)
        /// - [DFDL 1.0 §13.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570159) (`dfdl:representation`)
        pub(in crate) fn parse_simple_value_with_content_start(
            &mut self,
            simple_type: DfdlSimpleType,
            elem_name: Option<&str>,
            props: &ResolvedProperties,
            builder: &dfdl_core::infoset::InfosetBuilder,
        ) -> dfdl_core::error::DFDLResult<(DfdlValue, usize)> {
            // Synthesize a single-element `CompiledTerm` with caller `simple_type` and `props`.
            let term_ir = dfdl_hir::ir::CompiledTerm {
                id: dfdl_core::schema::types::NodeId(0),
                name: QName::local("root"),
                kind: TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Simple(simple_type),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                properties: alloc::sync::Arc::new(props.clone()),
            };
            // Lower with inherited variables/tunables and temporarily install on `self.schema`.
            let hir = CompiledSchema::new_for_test(
                dfdl_core::schema::types::NodeId(0),
                alloc::vec![term_ir],
                self.schema.variable_map().clone(),
            );
            let mut compiled = dfdl_hir::SemanticLowerer::lower_for_test(&hir);
            compiled.set_tunables_for_test(self.schema.tunables());
            let sch = alloc::boxed::Box::leak(alloc::boxed::Box::new(compiled));
            let prev_schema = core::mem::replace(&mut self.schema, sch);
            let sterm = self.schema.semantic_term(dfdl_core::schema::types::NodeId(0)).unwrap();
            let plan = self.schema.codec_plan(dfdl_core::schema::types::NodeId(0)).unwrap();
            let res = self.parse_simple_value_with_resolved_plan(
                plan,
                sterm,
                simple_type,
                elem_name,
                builder,
            );
            // Restore original schema unconditionally before returning `(value, content_start)`.
            self.schema = prev_schema;
            res
        }
    }

/// Test-only wrapper forwarding `ResolvedProperties` into `dfdl_unparser`'s core rounding validator.
pub(crate) fn validate_text_number_rounding(
    val: &dfdl_core::infoset::value::DfdlValue,
    props: &dfdl_hir::ir::ResolvedProperties,
) -> dfdl_core::error::DFDLResult<()> {
    dfdl_unparser::element::validate_text_number_rounding_core(
        val,
        props.text_number_rounding_explicit(),
        props.text_number_rounding_mode(),
        props.text_standard_base,
        props.text_number_rep,
        props.text_number_pattern(),
        props.compiled_number_pattern(),
        props.text_number_rounding_increment(),
    )
}

/// Test-only wrapper forwarding `ResolvedProperties` into `dfdl_unparser`'s core unparse validator.
pub(crate) fn validate_unparse_value(
    val: &dfdl_core::infoset::value::DfdlValue,
    st: &dfdl_core::infoset::DfdlSimpleType,
    props: &dfdl_hir::ir::ResolvedProperties,
    max_hex_binary_length_in_bytes: Option<usize>,
) -> dfdl_core::error::DFDLResult<()> {
    dfdl_unparser::element::validate_unparse_value_core(
        val,
        st,
        max_hex_binary_length_in_bytes,
        props.representation,
        props.binary_number_rep,
        props.text_number_rep,
        props.decimal_signed,
        props.binary_decimal_virtual_point,
        props.text_standard_base,
        props.length_kind,
        props.length,
        props.length_units,
        props.is_blob(),
        props.output_value_calc_prop.is_some(),
    )
}
