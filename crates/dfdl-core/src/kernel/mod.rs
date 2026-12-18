//! Bidirectional DFDL execution kernel (parser, unparser, layer, state, and validator engines).
//!
//! Coordinates schema-driven, single-pass streaming parsing, infoset-driven unparsing,
//! pluggable DFDL layer extensions, runtime semantic state tracking, and portable fixed-binary
//! validation under strict `#![no_std]` + `alloc` constraints.
//!
//! # Architecture Role
//!
//! The `kernel` module is the runtime execution layer of `dfdl-core`. It consumes compiled
//! `SemanticSchema` plans produced by `schema::builder` and drives bitwise I/O over
//! `BitReader` / `BitWriter`:
//!
//! ```text
//!                    +------------------+
//!                    |  SemanticSchema  |
//!                    +--------+---------+
//!                             |
//!         +-------------------+-------------------+
//!         |                   |                   |
//!         v                   v                   v
//! +---------------+   +---------------+   +-------------------+
//! | ParserEngine  |   |UnparserEngine |   | PortableValidator |
//! +-------+-------+   +-------+-------+   +---------+---------+
//!         |                   |                     |
//!         +---------+---------+                     |
//!                   |                               |
//!                   v                               v
//!        +--------------------+          +--------------------+
//!        | kernel::shared     |          | kernel::state      |
//!        | kernel::layer      |          | (IndexedValueStore)|
//!        +--------------------+          +--------------------+
//!                   |
//!                   v
//!       BitReader / BitWriter <-> InfosetDocument
//! ```
//!
//! - `parser`: Executes single-pass streaming parsing with Point-of-Uncertainty (`PoU`)
//!   backtracking, framing/alignment, delimiter scanning, assertions/discriminators,
//!   and `inputValueCalc` evaluation, emitting an `InfosetDocument`.
//! - `unparser`: Serializes an `InfosetDocument` back to a bitstream, evaluating
//!   `outputValueCalc`, padding/truncation, nillable representations, hidden-group
//!   reconstruction, and deferred suspension resolution.
//! - `layer`: Defines the `dfdlx:layer` extension trait and registry for stream transforms
//!   (such as checksums, framing, or encoding layers) during parse and unparse.
//! - `state`: Provides `SemanticValueView`, `IndexedValueStore`, and `InfosetBuilderView`
//!   so expression evaluation and dispatch keys share identical semantics across full
//!   infoset parsing and lightweight streaming validation.
//! - `shared`: Houses direction-agnostic primitives (numbers, calendars, delimiters,
//!   framing, rounding, coercion) below both `parser` and `unparser` to avoid cyclic
//!   dependencies.
//! - `validator`: Implements `PortableValidator` for allocation-free-on-healthy-path
//!   fixed-binary structural and XSD validation over `&[u8]`.
//!
//! # Key Invariants
//!
//! - **Panic-free `#![no_std]` + `alloc`**: All production kernel paths avoid panics and
//!   propagate structured `DFDLError` values with explicit `DFDLErrorKind` classifications.
//! - **Fail-fast Semantic IR invariants**: Missing or corrupt compiled plans in
//!   `SemanticSchema` surface immediately as `DFDLErrorKind::InternalInvariant`.
//! - **Byte-aligned charset and bit-order boundaries**: Text charset decoding/encoding and
//!   `dfdl:bitOrder` transitions enforce byte alignment unless bit-level alignment applies.
//! - **Round-trip symmetry and hidden-group isolation**: Hidden elements are stripped from
//!   the public infoset per DFDL 1.0 §14.5 on parse and synthesized via
//!   `dfdl:outputValueCalc` on unparse.
//! - **Bounded speculative backtracking**: Choice branches and optional occurrences bracket
//!   mutations with PoU checkpoints so failed branches leave neither residual infoset nodes
//!   nor stale bitstream offsets.
//!
//! # Execution Flow
//!
//! 1. **Compile**: `SchemaBuilder` lowers schema definitions into a `SemanticSchema` with
//!    precomputed framing, occurrence, validation, statement, and choice-dispatch plans.
//! 2. **Bind**: Callers instantiate `ParserEngine::new(&schema, &mut reader)`,
//!    `UnparserEngine::new(&schema, &mut writer)`, or `PortableValidator::new(&plan, config)`.
//! 3. **Execute**:
//!    - Parsing reads bitwise/text data, resolves PoUs and `inputValueCalc`, runs assertions,
//!      and strips hidden elements before returning `InfosetDocument`.
//!    - Unparsing traverses `InfosetDocument`, reconstructs hidden elements via
//!      `outputValueCalc`, applies padding/nil rules, and drains deferred suspensions.
//!    - Validation checks fixed-binary wires directly against `ValidatorPlan` ops.
//!
//! # Error Classification
//!
//! - `DFDLErrorKind::Parse`: Syntax mismatches, EOF/leftover-data errors, failed assertions,
//!   alignment violations, and exhausted choice PoUs during parsing.
//! - `DFDLErrorKind::Unparse`: Missing `nilValue`, unrepresentable values (such as negative
//!   integers in non-base-10 text), and unsupported dynamic encodings during unparsing.
//! - `DFDLErrorKind::InternalInvariant`: Missing or corrupt compiled Semantic IR plans,
//!   failing fast rather than silently falling back to uncompiled defaults.
//!
//! # Target Environment
//!
//! All modules under `kernel` compile cleanly under `#![no_std]` with `alloc`, avoiding
//! `std`-only synchronization, I/O, or formatting dependencies.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Overview of Parsing and Unparsing)
//! - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (Parsing Overview)
//! - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors)
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (Unparsing Overview)
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) (Unparser Suspensions)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Syntax and Representation Basics)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Encoding, Byte Order, and Bit Order)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, Alignment, Delimiters, and Length)
//! - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values)

/// DFDL `dfdlx:layer` extension trait, context types, and runtime layer registry.
///
/// Supports pluggable pre-parse and post-unparse byte-stream transformations
/// without hardcoding format-specific transforms inside `ParserEngine` or `UnparserEngine`.
pub mod layer;
/// Single-pass streaming DFDL parser engine and speculative backtracking (`PoU`) runtime.
///
/// Implements term dispatch, framing/alignment, delimiter scanning, expression evaluation,
/// assertion/discriminator checks, and infoset construction.
pub mod parser;
/// Direction-agnostic helpers shared by parsing, unparsing, expressions, and validation.
///
/// Kept `pub(crate)` strictly below `parser` and `unparser` so upper layers never form cycles.
pub(crate) mod shared;
/// Runtime semantic value-state abstractions (`SemanticValueView` and slot storage).
///
/// Decouples expression lookup and choice-dispatch key resolution from concrete
/// infoset tree storage, enabling both full parsing and zero-allocation validation.
pub mod state;
/// Streaming infoset-to-bitstream DFDL unparser engine and suspension scheduler.
///
/// Handles simple/complex serialization, `outputValueCalc`, padding/truncation,
/// nillable emission, and deferred forward-reference suspensions.
pub mod unparser;
/// Portable fixed-binary streaming validator (`ValidatorPlan` and `PortableValidator`).
///
/// Compiles capability-checked validation plans and validates `&[u8]` inputs
/// directly against structural and XSD constraints without building an infoset tree.
pub mod validator;

/// Re-export the primary streaming parser entry point (`ParserEngine`), stateless direct
/// arena parser (`parse_into_arena`), and schema-validation strictness selector (`ValidationMode`).
pub use parser::{parse_into_arena, ParserEngine, ValidationMode};
/// Re-export runtime value-state traits, slot identifiers, scope tokens, and error types:
/// - `SemanticValueView` and `InfosetBuilderView` / `IndexedValueStore` implementations;
/// - `ValueSlotId`, `ScopeId`, `ScopeToken`, `SlotBinding`, and `SlotScopeFilter` for scoped lookup;
/// - `CompactScalar`, `SlotValue`, `BoundSlotReading`, `SemanticCheckpoint`, `StoreLimits`, and `SlotError`;
/// - `read_dispatch_int_key` and `read_non_negative_usize` for expression-driven dispatch/lengths.
pub use state::{
    read_dispatch_int_key, read_non_negative_usize, BoundSlotReading, CompactScalar,
    IndexedValueStore, InfosetBuilderView, ScopeId, ScopeToken, SemanticCheckpoint,
    SemanticValueView, SlotBinding, SlotError, SlotScopeFilter, SlotValue, StoreLimits,
    ValueSlotId,
};
/// Re-export the primary streaming unparser entry point (`UnparserEngine`) and stateless direct
/// arena unparser (`unparse_arena`).
pub use unparser::{unparse_arena, UnparserEngine};
/// Re-export portable validator types, compiled plan structures, and outcome/failure diagnostics:
/// - `PortableValidator` and `ValidatorPlan` for execution and compiled checks;
/// - `ValidatorConfig`, `ValidationOutcome`, `ProcessingFailure`, and `ProcessingFailureKind`.
pub use validator::{
    PortableValidator, ProcessingFailure, ProcessingFailureKind, ValidationOutcome, ValidatorConfig,
    ValidatorPlan,
};

/// End-to-end kernel integration tests covering round-trip parsing/unparsing, PoU choice
/// backtracking, assertions/discriminators, nillable handling, text trimming/padding,
/// calculated values, hidden groups, framing/alignment guards, and Semantic IR invariants.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    // Kernel public API under test (`ParserEngine`, `UnparserEngine`, `ValidationMode`, etc.).
    use super::*;
    // Infoset simple-type descriptors and typed runtime values (`DfdlValue`).
    use crate::infoset::{DfdlSimpleType, DfdlValue};
    // Bitwise streaming reader and writer adapters.
    use crate::io::bitstream::{BitReader, BitWriter};
    // In-memory byte sink for unparser verification.
    use crate::io::sink::VecByteSink;
    // In-memory slice byte source for parser verification.
    use crate::io::source::SliceByteSource;
    // Endianness/bit-order enums and incremental semantic schema builder.
    use crate::io::traits::{BitOrder, ByteOrder};    use crate::schema::builder::SchemaBuilder;
    // Compiled element/type/term IR nodes used to assemble test schemas directly.
    use crate::schema::ir::{CompiledElement, CompiledType, TermKind};
    // Qualified XML element/type names.
    use crate::types::QName;

    /// Verifies bidirectional round-trip execution of a 4-byte big-endian binary `xs:int`.
    ///
    /// # Preconditions
    ///
    /// - Root element `HeaderVal` has `representation="binary"`, `byteOrder="bigEndian"`,
    ///   `lengthKind="explicit"`, `length=4` bytes, and `alignment=1`.
    ///
    /// # Expected Outcome
    ///
    /// - `UnparserEngine` serializes `DfdlValue::Int(0x1234_5678)` into `[0x12, 0x34, 0x56, 0x78]`.
    /// - `ParserEngine` parses those 4 bytes back into an infoset root named `HeaderVal` with
    ///   `ElementState::Value(DfdlValue::Int(0x1234_5678))`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) (Parsing and Unparsing Overview)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    #[test]
    fn test_kernel_parser_and_unparser_binary_scalar() {
        // Arrange: build a single-element binary schema for a 32-bit big-endian integer.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            // Local QName identifying the root element in the compiled schema and infoset.
            name: QName::local("HeaderVal"),
            // Signed 32-bit binary integer simple type (`xs:int`).
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            // Required scalar occurrence (`1..1`).
            min_occurs: 1,
            max_occurs: Some(1),
            // Non-nillable with no schema default value.
            is_nillable: false,
            default_value: None,
        };

        // Explicit 4-byte big-endian binary framing with byte alignment.
        let props = crate::schema::ir::ResolvedProperties {
            // Binary wire encoding rather than text digits.
            representation: crate::schema::ir::Representation::Binary,
            // Most-significant byte first (`0x12` precedes `0x78`).
            byte_order: ByteOrder::BigEndian,
            // Fixed width taken directly from `length` (4 bytes by default).
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(4),
            // 1-byte alignment boundary.
            alignment: 1,
            ..Default::default()
        };

        // Register the root element and compile its Semantic IR plans.
        let root_id = builder
            .add_term_with_props(QName::local("HeaderVal"), TermKind::Element(elem), props)
            .unwrap();
        // Designate `HeaderVal` as the document entry point before building Semantic IR.
        builder.set_root(root_id);
        // Freeze compiled framing, validation, and representation plans.
        let schema = builder.build_semantic().unwrap();

        // Act (Unparse): wrap `DfdlValue::Int(0x1234_5678)` in a root-only infoset document.
        let doc = crate::infoset::tree::InfosetDocument::with_root(
            crate::infoset::tree::InfosetElement::simple(
                QName::local("HeaderVal"),
                crate::infoset::state::ElementState::Value(DfdlValue::Int(0x1234_5678)),
            ),
        );

        // Allocate an in-memory byte sink and MSB-first big-endian `BitWriter`.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Drive `UnparserEngine` to emit the 4-byte binary integer.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (Unparse): verify exact big-endian 4-byte wire representation (`0x12 0x34 0x56 0x78`).
        let bytes = writer.sink().as_slice();
        assert_eq!(bytes, &[0x12, 0x34, 0x56, 0x78]);

        // Act (Parse): wrap the unparsed byte slice in an MSB-first big-endian `BitReader`.
        let src = SliceByteSource::new(bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parse the 4 bytes back into a fresh `InfosetDocument`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let parsed_doc = parser.parse_document().unwrap();

        // Assert (Parse): verify root element QName and round-tripped `Int` payload.
        let root = parsed_doc.root.unwrap();
        assert_eq!(root.name.local_name, "HeaderVal");
        assert_eq!(
            root.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(0x1234_5678))
        );
    }

    /// Verifies round-trip parsing and unparsing of a fixed-occurrence array with infix separators.
    ///
    /// # Preconditions
    ///
    /// - `Item` has `occursCountKind="fixed"`, `minOccurs=3`, `maxOccurs=3`, text representation,
    ///   and explicit 2-character length.
    /// - Enclosing sequence specifies `separator=","` with `separatorPosition="infix"`.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"10,20,30"` yields 3 `Item` children under `ArrayRecord`.
    /// - Unparsing that infoset reproduces `b"10,20,30"` with exactly two infix commas.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570184) (Separators and Separator Position)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Arrays and `occursCountKind`)
    #[test]
    fn test_kernel_occurs_count_fixed_array() {
        use crate::schema::ir::{CompiledSequence, OccursCountKind};

        // Arrange: build a 3-element fixed text integer array inside an infix-comma sequence.
        let mut builder = SchemaBuilder::new();
        let item_elem = CompiledElement {
            name: QName::local("Item"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            // Fixed 3-element array bounds (`minOccurs == maxOccurs == 3`).
            min_occurs: 3,
            max_occurs: Some(3),
            is_nillable: false,
            default_value: None,
        };

        // Each `Item` reads/writes 2 text characters (`OccursCountKind::Fixed` fixes count at 3).
        let item_props = crate::schema::ir::ResolvedProperties {
            // Text digits (`"10"`, `"20"`, `"30"`).
            representation: crate::schema::ir::Representation::Text,
            // Each element occupies exactly 2 characters.
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            // Array length is statically determined by `minOccurs`/`maxOccurs`.
            occurs_count_kind: OccursCountKind::Fixed,
            ..Default::default()
        };

        // Register `Item` term so the parent sequence can reference its `TermId`.
        let item_id = builder
            .add_term_with_props(
                QName::local("Item"),
                TermKind::Element(item_elem),
                item_props,
            )
            .unwrap();

        // Sequence emits/expects `,` between occurrences (`Infix`: 2 separators for 3 items).
        let seq_term = TermKind::Sequence(CompiledSequence {
            members: alloc::vec![item_id],
        });
        // Configure comma separator with `SeparatorPosition::Infix`.
        let seq_props = crate::schema::ir::ResolvedProperties {
            // Literal ASCII comma separates adjacent `Item` instances.
            separator_prop: Some(",".into()),
            // Infix places separators strictly between items (never leading or trailing).
            separator_position: crate::schema::ir::SeparatorPosition::Infix,
            ..Default::default()
        };
        // Register the sequence container term with its separator properties.
        let seq_id = builder
            .add_term_with_props(QName::local("sequence"), seq_term, seq_props)
            .unwrap();

        // Complex root element wrapping the array sequence.
        let root_elem = CompiledElement {
            name: QName::local("ArrayRecord"),
            // Complex type delegates content parsing/unparsing to `seq_id`.
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Register `ArrayRecord`, mark root, and compile Semantic IR.
        let root_id = builder
            .add_term_with_props(
                QName::local("ArrayRecord"),
                TermKind::Element(root_elem),
                Default::default(),
            )
            .unwrap();

        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act (Parse): feed `"10,20,30"` into `ParserEngine`.
        let data = b"10,20,30";
        let src = SliceByteSource::new(data);
        // Default MSB-first / big-endian reader (text encoding defaults to UTF-8/ASCII).
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Instantiate streaming parser over the 3-element fixed text array.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): confirm all 3 fixed occurrences materialized as children.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.children.len(), 3);

        // Act (Unparse): serialize the parsed document back into an empty byte sink.
        let sink = VecByteSink::new();
        // Big-endian MSB-first writer matches the parser's bit/byte framing.
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Run unparser to emit all 3 elements interleaved with 2 infix commas.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (Unparse): verify byte-for-byte round-trip equality with `"10,20,30"`.
        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Verifies speculative Point-of-Uncertainty (`PoU`) choice branch resolution and round-trip unparsing.
    ///
    /// # Preconditions
    ///
    /// - `<xs:choice>` has two text `xs:int` branches: `BranchA` (initiator `"A:"`) and `BranchB`
    ///   (initiator `"B:"`), each with explicit length 2.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"B:42"` attempts `BranchA`, fails on initiator `"A:"`, rolls back the reader
    ///   and infoset state, then matches `BranchB` with value `42`.
    /// - Unparsing reproduces `b"B:42"` including `BranchB`'s initiator.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) (Points of Uncertainty)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choices)
    #[test]
    fn test_kernel_choice_branch_resolution() {
        use crate::schema::ir::CompiledChoice;

        // Arrange: construct a two-branch choice distinguished by `"A:"` vs `"B:"` initiators.
        let mut builder = SchemaBuilder::new();
        // Define first choice branch (`BranchA`) guarded by initiator `"A:"`.
        let branch_a = CompiledElement {
            name: QName::local("BranchA"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Explicit 2-char integer body preceded by literal initiator `"A:"`.
        let props_a = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            // Initiator mismatch on `"B:42"` fails `BranchA` immediately before parsing digits.
            initiator_prop: Some("A:".into()),
            ..Default::default()
        };
        // Register `BranchA` in the builder.
        let id_a = builder
            .add_term_with_props(
                QName::local("BranchA"),
                TermKind::Element(branch_a),
                props_a,
            )
            .unwrap();

        // Define second choice branch (`BranchB`) guarded by initiator `"B:"`.
        let branch_b = CompiledElement {
            name: QName::local("BranchB"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Explicit 2-char integer body preceded by literal initiator `"B:"`.
        let props_b = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            // Initiator `"B:"` matches `"B:42"` after `BranchA` rolls back.
            initiator_prop: Some("B:".into()),
            ..Default::default()
        };
        // Register `BranchB` in the builder.
        let id_b = builder
            .add_term_with_props(
                QName::local("BranchB"),
                TermKind::Element(branch_b),
                props_b,
            )
            .unwrap();

        // Assemble `<xs:choice>` containing `[BranchA, BranchB]` under `ChoiceRecord`.
        let choice_term = TermKind::Choice(CompiledChoice {
            branches: alloc::vec![id_a, id_b],
        });
        let choice_id = builder
            .add_term_with_props(QName::local("choice"), choice_term, Default::default())
            .unwrap();

        // Wrap the choice model group in complex root element `ChoiceRecord`.
        let root_elem = CompiledElement {
            name: QName::local("ChoiceRecord"),
            type_ir: CompiledType::Complex(choice_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("ChoiceRecord"),
                TermKind::Element(root_elem),
                Default::default(),
            )
            .unwrap();

        // Set root and build Semantic IR (including choice PoU metadata).
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act (Parse): stream starts with `"B:42"`, forcing `BranchA` failure, PoU rollback, and `BranchB` match.
        let data = b"B:42";
        let src = SliceByteSource::new(data);
        // Configure MSB-first big-endian reader for ASCII choice stream.
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parse choice; PoU stack reverts failed `BranchA` state before trying `BranchB`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): confirm only `BranchB` survived backtracking, carrying `Int(42)`.
        let root = doc.root.as_ref().unwrap();
        // Extract the single materialized choice child from `ChoiceRecord`.
        let crate::infoset::tree::InfosetNode::Element(ref child) = root.children.first().unwrap();
        assert_eq!(child.name.local_name, "BranchB");
        assert_eq!(
            child.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // Act (Unparse): re-emit the chosen branch back to `"B:42"`.
        let sink = VecByteSink::new();
        // Configure MSB-first big-endian writer for unparse round-trip.
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Unparser resolves the active branch by matching child QName `BranchB`.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (Unparse): verify exact output round-trip including `"B:"` initiator.
        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Verifies that a failing `<dfdl:discriminator>` triggers PoU rollback even after valid syntax parsing.
    ///
    /// # Preconditions
    ///
    /// - Choice branch `OptA` parses 2-digit text `xs:int` and attaches discriminator `{ fn:false() }`.
    /// - Choice branch `OptB` parses 2-digit text `xs:int` and attaches discriminator `{ fn:true() }`.
    ///
    /// # Expected Outcome
    ///
    /// - On input `b"99"`, `OptA` succeeds syntactically, fails its discriminator, rolls back the
    ///   input position and infoset child, and `OptB` is selected.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Assertions and Discriminators)
    /// - [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125) (Discriminator Evaluation)
    #[test]
    fn test_kernel_choice_discriminator_evaluation() {
        use crate::schema::ir::CompiledChoice;

        // Arrange: two structurally identical branches differentiated solely by discriminator expressions.
        let mut builder = SchemaBuilder::new();
        // First branch: `OptA` (`xs:int`, length 2) with always-false discriminator.
        let branch_a = CompiledElement {
            name: QName::local("OptA"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Branch A parses `"99"` validly, then evaluates `{ fn:false() }` to reject the branch.
        let props_a = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            // Discriminator failure forces PoU rollback even though `"99"` is a valid `xs:int`.
            discriminator: Some(alloc::string::String::from("{ fn:false() }")),
            ..Default::default()
        };
        let id_a = builder
            .add_term_with_props(QName::local("OptA"), TermKind::Element(branch_a), props_a)
            .unwrap();

        // Second branch: `OptB` (`xs:int`, length 2) with always-true discriminator.
        let branch_b = CompiledElement {
            name: QName::local("OptB"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Branch B evaluates `{ fn:true() }` and commits the enclosing PoU.
        let props_b = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            // True discriminator resolves the choice Point of Uncertainty on `OptB`.
            discriminator: Some(alloc::string::String::from("{ fn:true() }")),
            ..Default::default()
        };
        let id_b = builder
            .add_term_with_props(QName::local("OptB"), TermKind::Element(branch_b), props_b)
            .unwrap();

        // Assemble `<xs:choice>` with `[OptA, OptB]` so `OptA` is evaluated speculatively first.
        let choice_term = TermKind::Choice(CompiledChoice {
            branches: alloc::vec![id_a, id_b],
        });
        let choice_id = builder
            .add_term_with_props(QName::local("choice"), choice_term, Default::default())
            .unwrap();

        // Wrap the choice inside complex root element `DiscRecord`.
        let root_elem = CompiledElement {
            name: QName::local("DiscRecord"),
            type_ir: CompiledType::Complex(choice_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(
                QName::local("DiscRecord"),
                TermKind::Element(root_elem),
                Default::default(),
            )
            .unwrap();

        // Finalize Semantic IR with compiled discriminator statement plans.
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse `"99"`; `OptA` rolls back on `{ fn:false() }` and `OptB` commits on `{ fn:true() }`.
        let data = b"99";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Execute parser against the 2-byte numeric stream.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert: only `OptB` survives in `DiscRecord`'s children after `OptA` PoU rollback.
        let root = doc.root.as_ref().unwrap();
        let crate::infoset::tree::InfosetNode::Element(ref child) = root.children.first().unwrap();
        assert_eq!(child.name.local_name, "OptB");
    }

    /// Verifies round-trip parsing and unparsing of a nillable element when the stream holds its literal nil token.
    ///
    /// # Preconditions
    ///
    /// - Element `NullableVal` (`xs:int`) sets `is_nillable = true`, `nilKind="literalValue"`,
    ///   `nilValue="NIL"`, `representation="text"`, `lengthKind="explicit"`, and `length=3`.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"NIL"` produces `ElementState::Nil` instead of attempting integer conversion.
    /// - Unparsing `ElementState::Nil` emits `b"NIL"` verbatim.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements, `nilKind`, and `nilValue`)
    #[test]
    fn test_kernel_nillable_element_literal_nil() {
        // Arrange: configure a nillable 3-character text integer whose nil marker is `"NIL"`.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("NullableVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: true,
            default_value: None,
        };

        // Configure literal nil detection for `"NIL"` over a 3-character explicit text field.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // 3 characters accommodates both `"NIL"` and 3-digit integers.
            length: Some(3),
            // Match exact string `"NIL"` rather than logical/character nil indicators.
            nil_kind: crate::schema::ir::NilKind::LiteralValue,
            nil_value_prop: Some("NIL".into()),
            ..Default::default()
        };

        // Register root term and compile Semantic IR.
        let root_id = builder
            .add_term_with_props(QName::local("NullableVal"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act (Parse): feed literal nil representation `"NIL"` into `BitReader`.
        let data = b"NIL";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Execute parser; nil matching must precede `xs:int` text parsing.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): infoset node is marked nil (`ElementState::Nil`).
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "NullableVal");
        assert_eq!(root.state, crate::infoset::state::ElementState::Nil);

        // Act (Unparse): serialize `ElementState::Nil` back to wire bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Unparser must emit the first configured `nilValue` (`"NIL"`).
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (Unparse): emitted bytes match `"NIL"` exactly.
        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Verifies that a nillable element parses and unparses normally when the input does not match `nilValue`.
    ///
    /// # Preconditions
    ///
    /// - Same nillable `NullableVal` (`xs:int`) schema as `test_kernel_nillable_element_literal_nil`
    ///   with `nilValue="NIL"` and explicit 3-character text length.
    ///
    /// # Expected Outcome
    ///
    /// - Input `b"123"` does not match `"NIL"`, so the parser decodes `ElementState::Value(DfdlValue::Int(123))`.
    /// - Unparsing reproduces `b"123"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
    #[test]
    fn test_kernel_nillable_element_non_nil_value() {
        // Arrange: nillable `xs:int` schema expecting `"NIL"` for nil or 3-digit integer otherwise.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("NullableVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: true,
            default_value: None,
        };

        // Nillable 3-character text integer; non-`"NIL"` content falls through to numeric parsing.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // Explicit 3-character slice `"123"`.
            length: Some(3),
            // Parser checks `"123"` against `"NIL"` first, then falls back to `xs:int`.
            nil_kind: crate::schema::ir::NilKind::LiteralValue,
            nil_value_prop: Some("NIL".into()),
            ..Default::default()
        };

        // Compile schema with `NullableVal` as root.
        let root_id = builder
            .add_term_with_props(QName::local("NullableVal"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act (Parse): feed non-nil payload `"123"` into `ParserEngine`.
        let data = b"123";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Run parser; `"123" != "NIL"`, so numeric `xs:int` conversion executes.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): typed integer value `123` is materialized rather than `Nil`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "NullableVal");
        assert_eq!(
            root.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(123))
        );

        // Act (Unparse): serialize the concrete `Int(123)` value back to text bytes.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Emit numeric value instead of nil literal because element state is `Value`.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (Unparse): output matches original `"123"` without nil substitution.
        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Verifies that unparsing `ElementState::Nil` without a configured `dfdl:nilValue` returns an unparse error.
    ///
    /// # Preconditions
    ///
    /// - Element `NullableVal` has `is_nillable = true` and `nilKind="literalValue"`,
    ///   but `nil_value_prop` is `None`.
    /// - Input `InfosetDocument` has `ElementState::Nil`.
    ///
    /// # Expected Outcome
    ///
    /// - `UnparserEngine::unparse_document` rejects the document with `DFDLErrorKind::Unparse`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors)
    /// - [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179) (Nillable Elements)
    #[test]
    fn test_kernel_nillable_unparse_missing_nil_value_error() {
        // Arrange: nillable element missing `nil_value_prop` paired with an `ElementState::Nil` infoset.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("NullableVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: true,
            default_value: None,
        };

        // Configure `LiteralValue` nil kind without supplying `nil_value_prop`.
        let props = crate::schema::ir::ResolvedProperties {
            // `LiteralValue` requires a non-empty `nil_value_prop` when unparsing `ElementState::Nil`.
            nil_kind: crate::schema::ir::NilKind::LiteralValue,
            nil_value_prop: None, // Omitted `dfdl:nilValue` triggers an unparse error on `ElementState::Nil`.
            ..Default::default()
        };

        // Register root element and build Semantic IR.
        let root_id = builder
            .add_term_with_props(QName::local("NullableVal"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Construct an infoset document whose root is explicitly nil (`ElementState::Nil`).
        let doc = crate::infoset::tree::InfosetDocument::with_root(
            crate::infoset::tree::InfosetElement::simple(
                QName::local("NullableVal"),
                crate::infoset::state::ElementState::Nil,
            ),
        );

        // Prepare output writer for unparsing attempt.
        let sink = VecByteSink::new();
        // MSB-first big-endian writer matches standard default framing.
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Act: attempt to unparse nil without a defined literal nil representation.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        // `unparse_document` must reject `ElementState::Nil` when `nilValue` is absent.
        let res = unparser.unparse_document(&doc);

        // Assert: unparser fails cleanly with `DFDLErrorKind::Unparse` rather than emitting invalid data.
        assert!(res.is_err());
        // Verify error kind indicates an unparse failure rather than schema or internal error.
        assert_eq!(res.unwrap_err().kind, crate::error::DFDLErrorKind::Unparse);
    }

    /// Verifies bidirectional text trimming (`both`) on parse and left-justified padding on unparse.
    ///
    /// # Preconditions
    ///
    /// - Element `PaddedVal` (`xs:int`) specifies `representation="text"`, `length=6`,
    ///   `textTrimKind="both"`, `textPadKind="padChar"`, `textPadChar=" "`, and
    ///   `textNumberJustification="left"`.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"  42  "` trims leading and trailing spaces to `"42"` and yields `Int(42)`.
    /// - Unparsing `Int(42)` left-justifies `"42"` and pads trailing spaces to length 6 (`b"42    "`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Trimming and Padding)
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Number Representation)
    #[test]
    fn test_kernel_text_trimming_both_pad_char() {
        // Arrange: 6-char text integer with symmetric space trimming and left-justified unparse padding.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("PaddedVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Configure symmetric space trimming (`Both`), pad char `' '`, and `Left` justification on unparse.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // Fixed 6-character field width for both parse and unparse.
            length: Some(6),
            // Strip leading and trailing pad characters before numeric parsing.
            text_trim_kind: crate::schema::ir::TextTrimKind::Both,
            // Enable character padding during unparse to reach `length`.
            text_pad_kind: crate::schema::ir::TextPadKind::PadChar,
            text_pad_char: alloc::string::String::from(" "),
            // Left justification places pad spaces after `"42"` (`"42    "`).
            text_number_justification: crate::schema::ir::TextJustification::Left,
            ..Default::default()
        };

        // Compile schema for `PaddedVal`.
        let root_id = builder
            .add_term_with_props(QName::local("PaddedVal"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act (Parse): trim spaces on both ends of `"  42  "` and parse integer `42`.
        let data = b"  42  ";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parser reads 6 chars, trims `' '` from head and tail, and parses `"42"`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): confirm trimmed value equals `Int(42)`.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "PaddedVal");
        assert_eq!(
            root.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // Act (Unparse): re-serialize `Int(42)` under `TextJustification::Left` with space pad char.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Left-justified unparsing pads on the right to satisfy explicit length 6.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (Unparse): verify trailing spaces pad to exact 6-byte length (`b"42    "`).
        assert_eq!(writer.sink().as_slice(), b"42    ");
    }

    /// Verifies head-only pad-character trimming on parse and corresponding head padding on unparse for `xs:string`.
    ///
    /// # Preconditions
    ///
    /// - Element `HeadTailVal` (`xs:string`) uses `length=5`, `textTrimKind="head"`,
    ///   `textPadKind="padChar"`, and `textPadChar="0"`.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"00123"` strips leading `'0'` pad characters to yield `DfdlValue::String("123")`.
    /// - Unparsing `DfdlValue::String("123")` right-justifies (default string justification) and
    ///   prepends `'0'` pad characters back to `b"00123"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160) (Text Trimming and Padding)
    #[test]
    fn test_kernel_text_trimming_head_and_tail() {
        // Arrange: 5-char text string configured with head `'0'` trimming and padding.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("HeadTailVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Explicit 5-char string trimming leading `'0'` pad characters on parse.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // Fixed 5-character width (`"00123"` -> `"123"`).
            length: Some(5),
            // Only leading `'0'` characters are trimmed; trailing `'0'`s (if any) stay intact.
            text_trim_kind: crate::schema::ir::TextTrimKind::Head,
            // Pad back with `'0'` on unparse to restore 5-character field width.
            text_pad_kind: crate::schema::ir::TextPadKind::PadChar,
            text_pad_char: alloc::string::String::from("0"),
            ..Default::default()
        };

        // Compile schema for `HeadTailVal`.
        let root_id = builder
            .add_term_with_props(QName::local("HeadTailVal"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act (Parse): strip leading `'0'` characters from `"00123"`.
        let data = b"00123";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Execute parser over the 5-byte ASCII string.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert (Parse): resulting infoset string is `"123"` with leading `'0'`s removed.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(
            root.state,
            crate::infoset::state::ElementState::Value(DfdlValue::String(
                alloc::string::String::from("123")
            ))
        );

        // Act (Unparse): restore leading `'0'` padding to fixed 5-character width.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Unparser pads head with `'0'` because `Head` trimming pairs with right justification.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&doc).unwrap();

        // Assert (Unparse): output matches original `b"00123"`.
        assert_eq!(writer.sink().as_slice(), data);
    }

    /// Verifies `dfdl:inputValueCalc` computes an infoset value without consuming input bitstream bytes.
    ///
    /// # Preconditions
    ///
    /// - Element `CalculatedVal` (`xs:int`) defines `input_value_calc_prop = "{ 10 + 32 }"`.
    /// - Input byte stream is completely empty (`b""`).
    ///
    /// # Expected Outcome
    ///
    /// - `ParserEngine` evaluates `{ 10 + 32 }` directly and sets `CalculatedVal` to `Int(42)`
    ///   while reading 0 bits from the empty stream.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values: `dfdl:inputValueCalc`)
    #[test]
    fn test_kernel_input_value_calc() {
        // Arrange: schema with `dfdl:inputValueCalc="{ 10 + 32 }"` on root `CalculatedVal`.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("CalculatedVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Parse DFDL expression `{ 10 + 32 }` into `input_value_calc_prop`.
        let props = crate::schema::ir::ResolvedProperties {
            // `inputValueCalc` synthesizes the element value purely from expression evaluation.
            input_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ 10 + 32 }").unwrap()),
            ..Default::default()
        };

        // Register calculated root element and compile Semantic IR.
        let root_id = builder
            .add_term_with_props(
                QName::local("CalculatedVal"),
                TermKind::Element(elem),
                props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse against a 0-byte input stream (no physical wire bytes consumed).
        let data = b"";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // `ParserEngine` evaluates `inputValueCalc` without advancing `BitReader`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        // Parse succeeds despite empty input slice because no physical bytes are read.
        let doc = parser.parse_document().unwrap();

        // Assert: calculated value `42` is stored in the infoset root.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(root.name.local_name, "CalculatedVal");
        // Verify expression `{ 10 + 32 }` evaluated to signed 32-bit `Int(42)`.
        assert_eq!(
            root.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );
    }

    /// Verifies `dfdl:outputValueCalc` overrides the infoset element value during unparsing.
    ///
    /// # Preconditions
    ///
    /// - Element `CalculatedVal` (`xs:int`, text) defines `output_value_calc_prop = "{ 50 + 50 }"`.
    /// - Input `InfosetDocument` supplies placeholder value `DfdlValue::Int(0)`.
    ///
    /// # Expected Outcome
    ///
    /// - `UnparserEngine` evaluates `{ 50 + 50 }` to `100` and writes `b"100"` instead of `"0"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated Values: `dfdl:outputValueCalc`)
    #[test]
    fn test_kernel_output_value_calc() {
        // Arrange: text `xs:int` element driven by `dfdl:outputValueCalc="{ 50 + 50 }"`.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("CalculatedVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Configure text representation with `dfdl:outputValueCalc="{ 50 + 50 }"`.
        let props = crate::schema::ir::ResolvedProperties {
            // Text representation formats the evaluated `100` as ASCII `"100"`.
            representation: crate::schema::ir::Representation::Text,
            // `outputValueCalc` computes the outgoing wire value independently of infoset state.
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ 50 + 50 }").unwrap()),
            ..Default::default()
        };

        // Compile schema for `CalculatedVal`.
        let root_id = builder
            .add_term_with_props(
                QName::local("CalculatedVal"),
                TermKind::Element(elem),
                props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Supply dummy `0` in the infoset; `outputValueCalc` must supersede it on unparse.
        let doc = crate::infoset::tree::InfosetDocument::with_root(
            crate::infoset::tree::InfosetElement::simple(
                QName::local("CalculatedVal"),
                crate::infoset::state::ElementState::Value(DfdlValue::Int(0)),
            ),
        );

        // Allocate an in-memory sink and MSB-first big-endian `BitWriter`.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Act: unparse document; `UnparserEngine` evaluates `{ 50 + 50 }` to `100`.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        // Expression result `100` replaces infoset placeholder `0` before text formatting.
        unparser.unparse_document(&doc).unwrap();

        // Assert: wire output equals `"100"`, confirming `0` was overridden.
        assert_eq!(writer.sink().as_slice(), b"100");
    }

    /// Verifies that a passing `<dfdl:assert>` expression allows parsing to complete normally.
    ///
    /// # Preconditions
    ///
    /// - Element `AssertVal` (`xs:int`, text length 2) attaches an expression assertion
    ///   `{ 10 gt 5 }` with `FailureType::ProcessingError`.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"42"` evaluates the assertion to `true` and returns `Int(42)`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Assertions and Discriminators)
    #[test]
    fn test_kernel_assert_success() {
        // Arrange: element with a satisfied expression assertion `{ 10 gt 5 }`.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("AssertVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Explicit 2-character text `xs:int` with expression assertion `{ 10 gt 5 }`.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            // Compiled expression assertion evaluated after parsing the element value.
            asserts: alloc::vec![crate::schema::ir::CompiledAssert {
                // XPath/DFDL expression predicate (rather than regex pattern).
                test_kind: crate::schema::ir::TestKind::Expression,
                test_expr: alloc::string::String::from("{ 10 gt 5 }"),
                // AST is compiled lazily or resolved via `test_expr` at runtime.
                test_ast: None,
                compiled_regex: None,
                message: Some(alloc::string::String::from("Value must be > 5")),
                // Treat assertion failure as a DFDL processing error.
                failure_type: crate::schema::ir::FailureType::ProcessingError,
            }],
            ..Default::default()
        };

        // Compile schema for `AssertVal`.
        let root_id = builder
            .add_term_with_props(QName::local("AssertVal"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse `"42"` and evaluate the passing assert.
        let data = b"42";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Assertion `{ 10 gt 5 }` evaluates to `true`, so parsing succeeds.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let doc = parser.parse_document().unwrap();

        // Assert: element value `42` is committed to the infoset without error.
        let root = doc.root.as_ref().unwrap();
        assert_eq!(
            root.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );
    }

    /// Verifies that a failing `<dfdl:assert>` expression aborts parsing and surfaces its custom message.
    ///
    /// # Preconditions
    ///
    /// - Element `AssertVal` (`xs:int`, text length 2) attaches expression assertion
    ///   `{ 10 lt 5 }` with custom message `"Value must be > 5"` and
    ///   `FailureType::ProcessingError`.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"42"` fails with `DFDLErrorKind::Parse` whose message includes `"Value must be > 5"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Assertions and Failure Types)
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors)
    #[test]
    fn test_kernel_assert_failure_validation_error() {
        // Arrange: element with an expression assertion `{ 10 lt 5 }` guaranteed to evaluate false.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("AssertVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Explicit 2-character text `xs:int` with failing expression assertion `{ 10 lt 5 }`.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            // `FailureType::ProcessingError` aborts parsing and propagates `message`.
            asserts: alloc::vec![crate::schema::ir::CompiledAssert {
                test_kind: crate::schema::ir::TestKind::Expression,
                test_expr: alloc::string::String::from("{ 10 lt 5 }"), // Evaluates to false after parsing `"42"`.
                test_ast: None,
                compiled_regex: None,
                // Diagnostic string asserted on the returned `DFDLError`.
                message: Some(alloc::string::String::from("Value must be > 5")),
                failure_type: crate::schema::ir::FailureType::ProcessingError,
            }],
            ..Default::default()
        };

        // Compile schema for `AssertVal`.
        let root_id = builder
            .add_term_with_props(QName::local("AssertVal"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse `"42"` and trigger the failing assertion.
        let data = b"42";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Execute parser; element parses `"42"` before assertion check fails.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();

        // Assert: parse fails with `DFDLErrorKind::Parse` and retains the diagnostic message.
        assert!(res.is_err());
        let err = res.unwrap_err();
        // Verify processing error classification and custom assertion message propagation.
        assert_eq!(err.kind, crate::error::DFDLErrorKind::Parse);
        assert!(err.message.as_str().contains("Value must be > 5"));
    }

    /// Verifies ordered evaluation of multiple `<dfdl:assert>` rules where an earlier rule passes and a later rule fails.
    ///
    /// # Preconditions
    ///
    /// - Element `MultiAssertVal` declares two assertions:
    ///   1. `{ 10 gt 5 }` (`"Rule 1 ok"`, passes)
    ///   2. `{ 5 gt 10 }` (`"Rule 2 failed"`, fails)
    ///
    /// # Expected Outcome
    ///
    /// - `ParserEngine` passes Rule 1, fails on Rule 2, and reports `DFDLErrorKind::Parse`
    ///   containing `"Rule 2 failed"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Multiple Assertions on a Schema Component)
    #[test]
    fn test_kernel_assert_multiple_rules_evaluation() {
        // Arrange: attach two assertions in sequence so only the second triggers a failure.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("MultiAssertVal"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };

        // Configure two assertions evaluated sequentially after parsing `MultiAssertVal`.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(2),
            asserts: alloc::vec![
                // Rule 1 succeeds (`10 > 5`); execution must continue to Rule 2.
                crate::schema::ir::CompiledAssert {
                    test_kind: crate::schema::ir::TestKind::Expression,
                    test_expr: alloc::string::String::from("{ 10 gt 5 }"),
                    test_ast: None,
                    compiled_regex: None,
                    message: Some(alloc::string::String::from("Rule 1 ok")),
                    failure_type: crate::schema::ir::FailureType::ProcessingError,
                },
                // Rule 2 fails (`5 > 10` is false) and must supply the surfaced diagnostic message.
                crate::schema::ir::CompiledAssert {
                    test_kind: crate::schema::ir::TestKind::Expression,
                    test_expr: alloc::string::String::from("{ 5 gt 10 }"),
                    test_ast: None,
                    compiled_regex: None,
                    message: Some(alloc::string::String::from("Rule 2 failed")),
                    failure_type: crate::schema::ir::FailureType::ProcessingError,
                },
            ],
            ..Default::default()
        };

        // Compile schema for `MultiAssertVal` with ordered assertion statements.
        let root_id = builder
            .add_term_with_props(
                QName::local("MultiAssertVal"),
                TermKind::Element(elem),
                props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse `"42"` against both assertions in declaration order.
        let data = b"42";
        let src = SliceByteSource::new(data);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Execute parser; Rule 1 passes and Rule 2 aborts with `Parse` error.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();

        // Assert: parse fails specifically on Rule 2 (`"Rule 2 failed"`), confirming Rule 1 passed.
        assert!(res.is_err());
        let err = res.unwrap_err();
        // Verify error classification and Rule 2 message.
        assert_eq!(err.kind, crate::error::DFDLErrorKind::Parse);
        assert!(err.message.as_str().contains("Rule 2 failed"));
    }

    /// Verifies hidden element suppression during parsing and `dfdl:outputValueCalc` reconstruction on unparse.
    ///
    /// # Preconditions
    ///
    /// - Sequence `Seq` contains hidden element `HeaderSecret` (`is_hidden = true`,
    ///   `output_value_calc_prop = "{ 99 }"`, length 2) followed by visible `BodyPayload` (length 2).
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"9942"` suppresses `HeaderSecret` from the public infoset per DFDL 1.0 §14.5,
    ///   leaving only `BodyPayload = Int(42)`.
    /// - Calling `InfosetDocument::strip_hidden()` on the already-stripped document is idempotent.
    /// - Unparsing `public_doc` (which omits `HeaderSecret`) synthesizes `"99"` via
    ///   `outputValueCalc` before emitting `"42"`, reproducing `b"9942"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Hidden Groups)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:outputValueCalc`)
    #[test]
    fn test_kernel_hidden_group_element_suppression_and_unparsing() {
        // Explicit imports for unparser sink and compiled sequence IR helpers.
        use crate::io::sink::VecByteSink;
        use crate::kernel::UnparserEngine;
        use crate::schema::ir::{
            CompiledElement, CompiledSequence, CompiledType, LengthKind, Representation,
            ResolvedProperties, TermKind,
        };

        // Arrange: build a sequence pairing a hidden calculated header with a visible payload element.
        let mut builder = SchemaBuilder::new();

        // Hidden element carries `is_hidden = true` and `outputValueCalc="{ 99 }"`.
        let header_elem = CompiledElement {
            name: QName::local("HeaderSecret"),
            // Signed integer value (`99` in `"9942"`).
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let header_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            // 2-character wire slot (`"99"`).
            length: Some(2),
            // Marks element hidden so `ParserEngine` omits it from the returned public infoset.
            is_hidden: true,
            // Provides value `"99"` when unparsing a public infoset lacking `HeaderSecret`.
            output_value_calc_prop: Some(crate::schema::ir::DfdlProp::parse_str("{ 99 }").unwrap()),
            ..Default::default()
        };
        // Register hidden header term before adding it to `CompiledSequence`.
        let header_id = builder
            .add_term_with_props(
                QName::local("HeaderSecret"),
                TermKind::Element(header_elem),
                header_props,
            )
            .unwrap();

        // Visible payload element retained in the public infoset.
        let body_elem = CompiledElement {
            name: QName::local("BodyPayload"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let body_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            // 2-character wire slot (`"42"`).
            length: Some(2),
            // Explicitly visible in the public infoset.
            is_hidden: false,
            ..Default::default()
        };
        // Register visible payload term.
        let body_id = builder
            .add_term_with_props(
                QName::local("BodyPayload"),
                TermKind::Element(body_elem),
                body_props,
            )
            .unwrap();

        // Verify `HeaderSecret` (`99`) precedes `BodyPayload` (`42`) in sequence order.
        let seq = CompiledSequence {
            members: alloc::vec![header_id, body_id],
        };
        // Register the sequence term so `Record` can reference it as its complex type.
        let seq_id = builder
            .add_term(QName::local("Seq"), TermKind::Sequence(seq))
            .unwrap();

        // Wrap sequence in complex root element `Record` and compile Semantic IR.
        let root_elem = CompiledElement {
            name: QName::local("Record"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term(QName::local("Record"), TermKind::Element(root_elem))
            .unwrap();
        // Set `Record` as root and compile Semantic IR.
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act (Parse): parse `"9942"`, consuming both hidden header (`99`) and visible body (`42`).
        let data = b"9942";
        let src = SliceByteSource::new(data);
        // Configure MSB-first big-endian reader over the 4-byte ASCII sequence.
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // `parse_document()` parses `HeaderSecret` internally, then strips hidden nodes before returning.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let full_doc = parser.parse_document().unwrap();

        // Assert (Parse): `ParserEngine::parse_document` strips hidden elements per DFDL §14.5.
        let pub_root = full_doc.root.as_ref().unwrap();
        // Only `BodyPayload` should appear as a child of `Record`.
        assert_eq!(pub_root.children.len(), 1);
        // Verify the sole remaining child is `BodyPayload = Int(42)`.
        let crate::infoset::tree::InfosetNode::Element(ref body_node) =
            pub_root.children.first().unwrap();
        assert_eq!(body_node.name.local_name, "BodyPayload");
        assert_eq!(
            body_node.state,
            crate::infoset::state::ElementState::Value(DfdlValue::Int(42))
        );

        // Assert (Idempotence): `strip_hidden()` leaves an already-stripped public document unchanged.
        let public_doc = full_doc.strip_hidden();
        assert_eq!(public_doc.root.as_ref().unwrap().children.len(), 1);

        // Act (Unparse): unparse `public_doc` (missing `HeaderSecret`); `outputValueCalc` emits `"99"` before `"42"`.
        let sink = VecByteSink::new();
        // Configure MSB-first big-endian writer for unparsing `public_doc`.
        let mut writer = BitWriter::new(
            sink,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );

        // Unparser synthesizes `HeaderSecret` via `outputValueCalc` despite its absence from `public_doc`.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        unparser.unparse_document(&public_doc).unwrap();

        // Assert (Unparse): reconstructed bitstream matches original `b"9942"`.
        let output_bytes = writer.into_sink().into_vec();
        assert_eq!(&output_bytes, b"9942");
    }

    /// Verifies that truncated binary input (soft EOF) fails gracefully with a parse error rather than panicking.
    ///
    /// # Preconditions
    ///
    /// - Element `BinaryInt` (`xs:int`) requires 4 bytes (`lengthKind="explicit"`, `length=4`).
    /// - Input slice `b"\x01"` provides only 1 byte.
    ///
    /// # Expected Outcome
    ///
    /// - `ParserEngine::parse_document` returns `Err` with `DFDLErrorKind::Parse` and a message
    ///   containing `"Insufficient binary data"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Numbers)
    #[test]
    fn test_kernel_soft_eof_binary_read_fails_gracefully() {
        // Arrange: 4-byte binary integer schema paired with a 1-byte truncated input stream.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("BinaryInt"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Require 4 big-endian binary bytes for `xs:int`.
        let props = crate::schema::ir::ResolvedProperties {
            // Binary representation reads raw bytes from `BitReader`.
            representation: crate::schema::ir::Representation::Binary,
            byte_order: ByteOrder::BigEndian,
            // Explicit 4-byte requirement exceeds the 1-byte test buffer.
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(4),
            ..Default::default()
        };
        // Compile schema for `BinaryInt`.
        let root_id = builder
            .add_term_with_props(QName::local("BinaryInt"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: attempt to read 4 binary bytes from a 1-byte source (`b"\x01"`).
        let short_bytes = b"\x01";
        let src = SliceByteSource::new(short_bytes);
        let mut reader =
            BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);

        // Parser must detect insufficient remaining bits before decoding `xs:int`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();

        // Assert: structured `DFDLErrorKind::Parse` error is returned without panic or OOB read.
        assert!(res.is_err());
        let err = res.err().unwrap();
        // Check error kind and descriptive EOF message.
        assert_eq!(err.kind, crate::error::DFDLErrorKind::Parse);
        assert!(alloc::format!("{:?}", err.message).contains("Insufficient binary data"));
    }

    /// Verifies that dynamic `dfdl:encoding` expressions resolving to non-byte-sized encodings are rejected during unparsing.
    ///
    /// # Preconditions
    ///
    /// - Element `Field` (`xs:string`) sets `encoding_prop` to `{ 'X-DFDL-US-ASCII-6-BIT-PACKED' }`,
    ///   which has 6-bit (non-byte-sized) code units.
    ///
    /// # Expected Outcome
    ///
    /// - `UnparserEngine::unparse_document` returns an error containing
    ///   `"Only encodings with byte-sized code units can be computed via expressions"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (Property `dfdl:encoding`)
    #[test]
    fn test_dynamic_non_byte_sized_encoding_rejected_in_unparser() {
        // Arrange: text string with a dynamic expression returning a 6-bit packed encoding.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("Field"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // `encoding_prop` uses a dynamic expression returning a 6-bit packed encoding.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            // Dynamic expression yields a sub-byte (6-bit) encoding, which is disallowed dynamically.
            encoding_prop: crate::schema::ir::DfdlProp::parse_with("{ 'X-DFDL-US-ASCII-6-BIT-PACKED' }", |s| crate::encoding::EncodingKind::parse_name(s).map_err(Into::into)).unwrap(),
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // 2-character explicit length matching `"AB"`.
            length: Some(2),
            ..Default::default()
        };
        // Compile schema for `Field`.
        let root_id = builder
            .add_term_with_props(QName::local("Field"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Build a simple infoset document holding `"AB"`.
        let doc = crate::infoset::tree::InfosetDocument::with_root(
            crate::infoset::tree::InfosetElement::simple(
                QName::local("Field"),
                crate::infoset::state::ElementState::Value(DfdlValue::String(alloc::string::ToString::to_string("AB"))),
            ),
        );

        // Act: unparse document with dynamically evaluated 6-bit encoding.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Unparser evaluates `encoding_prop` before writing `"AB"` and must reject 6-bit units.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        let res = unparser.unparse_document(&doc);

        // Assert: unparser rejects non-byte-sized dynamic encoding expressions with clear diagnostic.
        assert!(res.is_err());
        let err_msg = alloc::format!("{}", res.unwrap_err());
        // Verify exact dynamic-encoding constraint wording.
        assert!(
            err_msg.contains("Only encodings with byte-sized code units can be computed via expressions"),
            "Expected dynamic encoding error, got: {}",
            err_msg
        );
    }

    /// Verifies runtime bit-length bounds checking for binary `xs:int` elements.
    ///
    /// # Preconditions
    ///
    /// - Element `Num` (`xs:int`) sets `representation="binary"`, `binaryNumberRep="binary"`,
    ///   `lengthKind="explicit"`, `lengthUnits="bits"`, and `length_prop = Constant(64)`.
    ///
    /// # Expected Outcome
    ///
    /// - `ParserEngine::parse_document` rejects the 64-bit length for `xs:int` (valid range
    ///   `[1..32]` bits) with an error citing `"Length in bits 64 out of range"`,
    ///   `"between 1 and 32"`, and `"on element 'Num'"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Explicit Length and Bit Units)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary Integers)
    #[test]
    fn test_runtime_binary_integer_bit_length_bounds_rejected() {
        // Arrange: binary `xs:int` element configured with out-of-range 64-bit length.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("Num"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Use `length_prop` (`Constant(64)`) in `Bits` to trigger runtime bit-width bounds check for 32-bit `xs:int`.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Binary,
            // Standard two's-complement binary integer encoding.
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // Interpret `length_prop` in bits rather than bytes.
            length_units: crate::schema::ir::LengthUnits::Bits,
            // 64 bits exceeds `xs:int`'s 32-bit maximum width.
            length_prop: Some(crate::schema::ir::DfdlProp::Constant(64)),
            ..Default::default()
        };
        // Register root term and compile Semantic IR.
        let root_id = builder
            .add_term_with_props(QName::local("Num"), TermKind::Element(elem), props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse 8-byte buffer; bit-length guard must reject 64 bits for 32-bit `xs:int`.
        let src = SliceByteSource::new(&[0xFF; 8]);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Execute parser; enough bytes exist (64 bits), isolating the type bit-width check.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res_parse = parser.parse_document();

        // Assert: diagnostic names the invalid bit count (`64`), valid `[1..32]` range, and element `'Num'`.
        assert!(res_parse.is_err());
        let err_msg = alloc::format!("{}", res_parse.unwrap_err());
        // Ensure all three diagnostic tokens appear for clear schema-author feedback.
        assert!(
            err_msg.contains("Length in bits 64 out of range")
                && err_msg.contains("between 1 and 32")
                && err_msg.contains("on element 'Num'"),
            "Expected runtime bit length bounds error with element name, got: {}",
            err_msg
        );
    }

    /// Verifies that non-base-10 text numbers reject leading signs on parse and negative values on unparse.
    ///
    /// # Preconditions
    ///
    /// - Element `Base16Num` (`xs:int`) configures `representation="text"`,
    ///   `textStandardBase=16`, `lengthKind="explicit"`, and `length=2`.
    ///
    /// # Expected Outcome
    ///
    /// - Parsing `b"-0"` fails with `"Non-base 10 representation cannot contain leading sign"`.
    /// - Unparsing `DfdlValue::Int(-1)` fails with `"Unable to unparse negative value"`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text Standard Base and Signed Numbers)
    #[test]
    fn test_non_base_10_leading_sign_and_unparse() {
        // Arrange: base-16 text integer element (`length=2`).
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("Base16Num"),
            type_ir: CompiledType::Simple(DfdlSimpleType::Int),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Set `text_standard_base: 16` with 2-character explicit text length.
        let props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            // Hexadecimal text number representation forbids signs in DFDL 1.0.
            text_standard_base: 16,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // Width 2 accommodates `"-0"` in the parse failure check.
            length: Some(2),
            ..Default::default()
        };
        // Compile schema for `Base16Num`.
        let root_id = builder
            .add_term_with_props(QName::local("Base16Num"), TermKind::Element(elem), props.clone())
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act & Assert (Parse): leading `'-'` in base-16 text is prohibited by DFDL §13.6.
        let src = SliceByteSource::new(b"-0");
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Execute parser against signed hexadecimal text input `"-0"`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();
        // Verify parse fails with the non-base-10 leading-sign diagnostic.
        assert!(res.is_err());
        assert!(alloc::format!("{}", res.unwrap_err()).contains("Non-base 10 representation cannot contain leading sign"));

        // Act & Assert (Unparse): negative integer `-1` cannot be formatted in base 16.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Bind unparser to `writer` and invoke text serialization directly with `-1`.
        let mut unparser = UnparserEngine::new(&schema, &mut writer);
        let val = DfdlValue::Int(-1);
        // Fetch compiled `SemanticTerm` directly to invoke text-value serialization helper.
        let root_term = schema.semantic_term(root_id).unwrap();
        let res_unparse = unparser.unparse_text_value_for_type_with_trunc(&val, root_term, None, true);
        // Verify unparse fails with the negative-value diagnostic.
        assert!(res_unparse.is_err());
        assert!(alloc::format!("{}", res_unparse.unwrap_err()).contains("Unable to unparse negative value"));
    }

    /// Verifies that mandatory byte-alignment enforcement rejects byte-sized charsets starting on an unaligned bit offset.
    ///
    /// # Preconditions
    ///
    /// - Sequence contains 4-bit binary `fourBits` followed by ASCII `str` (`length=3` bytes)
    ///   with `alignmentKind="manual"`, leaving the reader at bit offset 4 (1-based bit 5).
    ///
    /// # Expected Outcome
    ///
    /// - `ParserEngine::parse_document` fails with an error containing `"charset not byte aligned"`
    ///   and reporting the unaligned bit position (`"5"`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment)
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory Text Alignment)
    #[test]
    fn test_unaligned_charset_mandatory_alignment() {
        // Arrange: 4-bit binary field followed by a manually aligned ASCII text string.
        let mut builder = SchemaBuilder::new();
        // First element consumes exactly 4 bits, leaving the bitstream unaligned (`bit_pos = 4`).
        let elem1 = CompiledElement {
            name: QName::local("fourBits"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let elem1_props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // Consume exactly 4 bits so the following element begins mid-byte.
            length: Some(4),
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        // Register `fourBits` so sequence `seq` can reference it first.
        let elem1_id = builder
            .add_term_with_props(QName::local("fourBits"), TermKind::Element(elem1), elem1_props)
            .unwrap();

        // Second element is a 3-byte ASCII string whose byte-sized charset requires byte alignment.
        let elem2 = CompiledElement {
            name: QName::local("str"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // `AlignmentKind::Manual` suppresses automatic alignment fill, exposing bit offset 4 to ASCII charset checks.
        let elem2_props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            // ASCII requires 8-bit byte alignment before reading characters.
            encoding: crate::encoding::EncodingKind::Ascii,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            length: Some(3),
            length_units: crate::schema::ir::LengthUnits::Bytes,
            // Specify 8-bit alignment, but disable automatic insertion of alignment fill bits.
            alignment: 8,
            alignment_units: crate::schema::ir::AlignmentUnits::Bits,
            alignment_kind: crate::schema::ir::AlignmentKind::Manual,
            ..Default::default()
        };
        // Register `str` as the second sequence member.
        let elem2_id = builder
            .add_term_with_props(QName::local("str"), TermKind::Element(elem2), elem2_props)
            .unwrap();

        // Assemble sequence `[fourBits, str]` and wrap in complex `root`.
        let seq_term = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![elem1_id, elem2_id],
        });
        let seq_id = builder
            .add_term_with_props(QName::local("seq"), seq_term, Default::default())
            .unwrap();

        // Complex root element hosting the `[fourBits, str]` sequence.
        let root_elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(QName::local("root"), TermKind::Element(root_elem), Default::default())
            .unwrap();

        // Compile Semantic IR with manual alignment preserved on `str`.
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act: parse 4 bytes; after `fourBits`, `str` starts at bit 5 (1-based), violating byte alignment.
        let src = SliceByteSource::new(&[0xF3, 0x34, 0x35, 0x36]);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // `fourBits` consumes `0xF`, leaving reader at 0-based bit offset 4 before `str`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();

        // Assert: parser rejects unaligned byte-charset text with 1-based bit position `"5"`.
        assert!(res.is_err());
        let err_msg = alloc::format!("{}", res.unwrap_err());
        // Verify both alignment failure reason and 1-based bit index (`5`) are reported.
        assert!(err_msg.contains("charset not byte aligned"), "got: {}", err_msg);
        assert!(err_msg.contains("5"), "got: {}", err_msg);
    }

    /// Verifies that `separatorSuppressionPolicy="never"` requires all `maxOccurs` elements even when `minOccurs=0`.
    ///
    /// # Preconditions
    ///
    /// - Delimited `Item` (`xs:string`, `minOccurs=0`, `maxOccurs=3`, `occursCountKind="implicit"`)
    ///   lives in an infix-comma sequence with `separatorSuppressionPolicy="never"`.
    ///
    /// # Expected Outcome
    ///
    /// - Input `b"a,b"` (2 occurrences) fails with an error citing
    ///   `"separatorSuppressionPolicy is 'never'"` and `"maxOccurs (3)"`.
    /// - Input `b"a,b,c"` (3 occurrences) succeeds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570152) (Delimited Length)
    /// - [DFDL 1.0 §14.2.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570185) (`separatorSuppressionPolicy`)
    #[test]
    fn test_separator_suppression_never_requires_all_max_occurs() {
        // Arrange: optional-to-3 delimited string array under `SeparatorSuppressionPolicy::Never`.
        let mut builder = SchemaBuilder::new();
        let item_elem = CompiledElement {
            name: QName::local("Item"),
            type_ir: CompiledType::Simple(DfdlSimpleType::String),
            // Optional lower bound (`0`) paired with bounded `maxOccurs = 3`.
            min_occurs: 0,
            max_occurs: Some(3),
            is_nillable: false,
            default_value: None,
        };
        let item_props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Text,
            // Items are delimited by the enclosing sequence's `,` separator.
            length_kind: crate::schema::ir::LengthKind::Delimited,
            // Occurrence count inferred from stream separators up to `maxOccurs`.
            occurs_count_kind: crate::schema::ir::OccursCountKind::Implicit,
            ..Default::default()
        };
        // Register `Item` element and sequence container, then compile Semantic IR.
        let item_id = builder
            .add_term_with_props(QName::local("Item"), TermKind::Element(item_elem), item_props)
            .unwrap();

        // Sequence enforces infix `,` with `SeparatorSuppressionPolicy::Never`.
        let seq_term = TermKind::Sequence(crate::schema::ir::CompiledSequence {
            members: alloc::vec![item_id],
        });
        let seq_props = crate::schema::ir::ResolvedProperties {
            separator_prop: Some(",".into()),
            separator_position: crate::schema::ir::SeparatorPosition::Infix,
            // `Never` forbids omitting separators even for optional trailing occurrences.
            separator_suppression_policy: crate::schema::ir::SeparatorSuppressionPolicy::Never,
            ..Default::default()
        };
        let seq_id = builder
            .add_term_with_props(QName::local("seq"), seq_term, seq_props)
            .unwrap();

        // Wrap array sequence in `root` and compile Semantic IR.
        let root_elem = CompiledElement {
            name: QName::local("root"),
            type_ir: CompiledType::Complex(seq_id),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        let root_id = builder
            .add_term_with_props(QName::local("root"), TermKind::Element(root_elem), Default::default())
            .unwrap();

        // Mark `root` as entry point and build Semantic IR.
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act & Assert (Case 1): only 2 occurrences `"a,b"` fails because `'never'` forbids suppressing trailing slots up to `maxOccurs (3)`.
        let src1 = SliceByteSource::new(b"a,b");
        let mut reader1 = BitReader::new(src1, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Execute parser on under-populated delimited sequence.
        let mut parser1 = ParserEngine::new(&schema, &mut reader1);
        let res1 = parser1.parse_document();
        // Verify parse fails with explicit policy + `maxOccurs (3)` message.
        assert!(res1.is_err());
        let err1 = alloc::format!("{}", res1.unwrap_err());
        assert!(err1.contains("separatorSuppressionPolicy is 'never'"));
        assert!(err1.contains("maxOccurs (3)"));

        // Act & Assert (Case 2): all 3 occurrences `"a,b,c"` satisfies `maxOccurs` and succeeds.
        let src2 = SliceByteSource::new(b"a,b,c");
        let mut reader2 = BitReader::new(src2, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Execute parser on fully populated 3-element delimited sequence.
        let mut parser2 = ParserEngine::new(&schema, &mut reader2);
        let res2 = parser2.parse_document();
        // Confirm full `maxOccurs` count parses cleanly.
        assert!(res2.is_ok());
    }

    /// Verifies `BitReader::set_bit_limit` boundary enforcement and leftover-data diagnostics.
    ///
    /// # Preconditions
    ///
    /// - Element `e1` (`xs:unsignedInt`) consumes exactly 1 bit (`lengthKind="explicit"`, `length=1`,
    ///   `lengthUnits="bits"`).
    ///
    /// # Expected Outcome
    ///
    /// - With `bit_limit = Some(2)` over `[0xC0]`, consuming 1 bit leaves 1 trailing bit and fails
    ///   with `"Left over data. Consumed 1 bit(s) with 1 bit(s) remaining."`.
    /// - With `bit_limit = Some(1)` over `[0x80]`, consuming 1 bit exhausts the limit cleanly and succeeds.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104) (End-of-Data and Leftover Data Checks)
    /// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151) (Bit-Unit Explicit Length)
    #[test]
    fn test_bit_reader_limit_and_leftover_bits() {
        // Arrange: single 1-bit unsigned integer schema.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("e1"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Configure `e1` to read exactly 1 bit in binary representation.
        let elem_props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // Single-bit payload tests sub-byte bit-limit accounting.
            length: Some(1),
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        // Compile single-bit `e1` schema.
        let root_id = builder
            .add_term_with_props(QName::local("e1"), TermKind::Element(elem), elem_props)
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();

        // Act & Assert (Case 1): `bit_limit = Some(2)` leaves 1 unconsumed bit, triggering leftover-data error.
        let src = SliceByteSource::new(&[0xC0]);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Restrict reader to 2 significant bits inside the 1-byte backing slice.
        reader.set_bit_limit(Some(2));
        // Execute parser; consuming 1 bit leaves 1 bit unconsumed before the 2-bit limit.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        let res = parser.parse_document();
        // Verify EOF leftover-data guard reports 1 consumed bit and 1 remaining bit.
        assert!(res.is_err());
        let err = alloc::format!("{}", res.unwrap_err());
        // Exact leftover-bit counts ensure bit-granularity diagnostics stay accurate.
        assert!(
            err.contains("Left over data. Consumed 1 bit(s) with 1 bit(s) remaining."),
            "got: {}",
            err
        );

        // Act & Assert (Case 2): `bit_limit = Some(1)` matches the 1-bit element exactly and succeeds.
        let src2 = SliceByteSource::new(&[0x80]);
        let mut reader2 = BitReader::new(src2, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Cap stream at exactly 1 bit so `e1` consumes the entire logical input.
        reader2.set_bit_limit(Some(1));
        let mut parser2 = ParserEngine::new(&schema, &mut reader2);
        // Zero leftover bits -> document parse completes cleanly.
        assert!(parser2.parse_document().is_ok());
    }

    /// Verifies that both `ParserEngine` and `UnparserEngine` fail fast with `InternalInvariant` when Semantic IR entries are missing.
    ///
    /// # Preconditions
    ///
    /// - A valid 8-bit `UnsignedInt` semantic schema has its root term cleared via
    ///   `schema.clear_term_for_test(root_id)` to simulate a broken compiler invariant.
    ///
    /// # Expected Outcome
    ///
    /// - `ParserEngine` plan accessors (`require_framing_plan`, `require_occurrence_plan`,
    ///   `require_validation_plan`, `require_statement_plan`) and `parse_document()` all return
    ///   `DFDLErrorKind::InternalInvariant`.
    /// - `UnparserEngine::require_validation_plan` likewise returns `DFDLErrorKind::InternalInvariant`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117) (Processing Errors vs. Unrecoverable Invariants)
    #[test]
    fn test_engines_fail_fast_with_internal_invariant_on_missing_sir() {
        // Arrange: compile a minimal 8-bit schema and deliberately remove `root_id`'s Semantic IR entry.
        let mut builder = SchemaBuilder::new();
        let elem = CompiledElement {
            name: QName::local("e1"),
            type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Minimal 8-bit binary `UnsignedInt` used solely to populate a valid term ID before clearing it.
        let elem_props = crate::schema::ir::ResolvedProperties {
            representation: crate::schema::ir::Representation::Binary,
            length_kind: crate::schema::ir::LengthKind::Explicit,
            // 1 byte (8 bits) satisfies standard `UnsignedInt` framing.
            length: Some(8),
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        // Register root element `e1` and retrieve its `TermId`.
        let root_id = builder
            .add_term_with_props(QName::local("e1"), TermKind::Element(elem), elem_props)
            .unwrap();
        // Compile valid Semantic IR, then clear `root_id`'s entry to inject a missing-SIR fault.
        builder.set_root(root_id);
        let mut schema = builder.build_semantic().unwrap();
        // Evict `root_id`'s compiled plans to verify engines fail fast without panicking.
        schema.clear_term_for_test(root_id);

        // Verify `ParserEngine` fails fast on missing SIR for framing, occurrence, validation, and statements.
        let src = SliceByteSource::new(&[0x42]);
        let mut reader = BitReader::new(src, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Bind parser to the fault-injected `SemanticSchema`.
        let mut parser = ParserEngine::new(&schema, &mut reader);
        // Verify framing plan lookup fails fast instead of falling back to defaults.
        assert_eq!(
            parser.require_framing_plan(root_id).unwrap_err().kind,
            crate::error::DFDLErrorKind::InternalInvariant
        );
        // Verify occurrence plan lookup fails fast.
        assert_eq!(
            parser.require_occurrence_plan(root_id).unwrap_err().kind,
            crate::error::DFDLErrorKind::InternalInvariant
        );
        // Verify validation plan lookup fails fast.
        assert_eq!(
            parser.require_validation_plan(root_id).unwrap_err().kind,
            crate::error::DFDLErrorKind::InternalInvariant
        );
        // Verify statement plan lookup fails fast.
        assert_eq!(
            parser.require_statement_plan(root_id).unwrap_err().kind,
            crate::error::DFDLErrorKind::InternalInvariant
        );
        // Verify top-level `parse_document` propagates `InternalInvariant`.
        assert_eq!(
            parser.parse_document().unwrap_err().kind,
            crate::error::DFDLErrorKind::InternalInvariant
        );

        // Act & Assert (Unparser): missing Semantic IR validation plan fails with `InternalInvariant`.
        let sink = VecByteSink::new();
        let mut writer = BitWriter::new(sink, BitOrder::MostSignificantBitFirst, ByteOrder::BigEndian);
        // Bind unparser to the fault-injected `SemanticSchema`.
        let unparser = UnparserEngine::new(&schema, &mut writer);
        // Confirm symmetry between parser and unparser missing-SIR guards.
        assert_eq!(
            unparser.require_validation_plan(root_id).unwrap_err().kind,
            crate::error::DFDLErrorKind::InternalInvariant
        );
    }
}