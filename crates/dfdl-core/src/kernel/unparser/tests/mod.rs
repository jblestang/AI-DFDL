//! Root unit-test module and shared fixture helpers for the DFDL unparser engine.
//!
//! # Architecture Role
//!
//! Resides under `crate::kernel::unparser` (`#[cfg(test)]`) so all child test
//! modules inherit access to both public `UnparserEngine` entry points and
//! `pub(super)` / `pub(crate)` internal unparser helpers (`element`, `framing`,
//! `BitWriter`, `VecByteSink`, and `SchemaBuilder`).
//!
//! # Submodules
//!
//! - `basics`: Core binary/text scalar unparsing, endianness, numeric bounds,
//!   alignment/padding, and decimal scaling tests.
//! - `framing_and_types`: Framing, delimiter entity resolution, escape schemes,
//!   layers, calendars, `xs:hexBinary`, and regression waves.
//! - `internal_framing_and_escapes`: White-box tests for prefix-length
//!   resolution, bounded nils, emptiness detection, and escape-scheme logic.
//! - `internal_scalars_and_validation`: White-box tests for scalar validation,
//!   padding/truncation, calendar rules, and suspension measurement contexts.
//! - `internal_suspensions_and_choices`: White-box tests for forward-reference
//!   suspensions, prefix expressions, and choice/sequence control flow.
//!
//! # Key Invariants
//!
//! - Helper fixtures construct single-root `SemanticSchema` instances named
//!   `"root"` with `min_occurs = 1`, `max_occurs = Some(1)`, and `is_nillable = false`.
//! - Binary test helpers initialize `BitWriter` with `BitOrder::MostSignificantBitFirst`
//!   and flush the stream before converting the underlying `VecByteSink` to bytes.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview and infoset-to-stream mechanics
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) — Framing properties (alignment, length, and delimiters)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple types and binary/text representations

// Relax strict production safety lints within unit tests where assertions
// intentionally unwrap fixtures and slice expected byte vectors directly.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

// Shared imports re-exported to child unparser test modules via `use super::*;`.
pub(super) use super::*;
pub(super) use super::element::*;
pub(super) use super::framing::*;
pub(super) use crate::infoset::DfdlValue;
pub(super) use crate::io::bitstream::BitWriter;
pub(super) use crate::io::sink::VecByteSink;
pub(super) use crate::io::traits::{BitOrder, ByteOrder};
pub(super) use crate::schema::builder::SchemaBuilder;
pub(super) use crate::schema::ir::{LengthKind, Representation, ResolvedProperties, TermKind};

    /// Unparses `val` as binary with the given byte order and returns the emitted bytes.
    ///
    /// Delegates to `unparse_binary_bytes_len` with `bits = None`, allowing the
    /// unparser to choose the natural bit width for the supplied `DfdlValue`.
    ///
    /// # Arguments
    ///
    /// - `val`: Infoset scalar value to serialize in binary representation.
    /// - `order`: Target DFDL byte order (`ByteOrder::BigEndian` or `ByteOrder::LittleEndian`).
    ///
    /// # Returns
    ///
    /// Emitted bytes flushed from the MSB-first `BitWriter`.
    ///
    /// # Panics
    ///
    /// Panics if fixture schema construction, unparsing, or stream flushing fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple types binary representation
    pub(super) fn unparse_binary_bytes(val: &DfdlValue, order: ByteOrder) -> alloc::vec::Vec<u8> {
        unparse_binary_bytes_len(val, order, None)
    }

    /// Unparses `val` as binary with the given byte order and optional explicit bit length.
    ///
    /// Builds a minimal single-element `SemanticSchema` with `Representation::Binary`,
    /// `BinaryNumberRep::Binary`, and `LengthUnits::Bits`, invokes
    /// `UnparserEngine::unparse_simple_value_for_term` (`simple_type = None`), and
    /// flushes the resulting bitstream into a byte vector.
    ///
    /// # Arguments
    ///
    /// - `val`: Infoset scalar value to serialize.
    /// - `order`: Byte order applied to multi-byte binary fields.
    /// - `bits`: Optional explicit element length in bits (`None` uses the default
    ///   representation width; `Some(n)` sets `ResolvedProperties::length = Some(n)`).
    ///
    /// # Returns
    ///
    /// `alloc::vec::Vec<u8>` containing the serialized binary bytes after flushing.
    ///
    /// # Panics
    ///
    /// Panics if term registration, semantic compilation, unparsing, or writer flush fails.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131) — Unparsing overview
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) — Explicit length and `lengthUnits="bits"`
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Binary simple-type encoding
    pub(super) fn unparse_binary_bytes_len(
        val: &DfdlValue,
        order: ByteOrder,
        bits: Option<usize>,
    ) -> alloc::vec::Vec<u8> {
        // Initialize an in-memory MSB-first writer; `props.byte_order` controls multi-byte layout.
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            crate::io::traits::BitOrder::MostSignificantBitFirst,
            crate::io::traits::ByteOrder::BigEndian,
        );
        // Construct a single-root binary element fixture (`Float` placeholder; `simple_type = None`
        // lets `unparse_simple_value_for_term` dispatch based on `val` and the resolved props).
        let mut builder = SchemaBuilder::new();
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(crate::infoset::DfdlSimpleType::Float),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Configure binary representation with bit-granular explicit length when `bits` is `Some`.
        let props = ResolvedProperties {
            representation: Representation::Binary,
            binary_number_rep: crate::schema::ir::BinaryNumberRep::Binary,
            byte_order: order,
            length: bits,
            length_units: crate::schema::ir::LengthUnits::Bits,
            ..Default::default()
        };
        // Register the root term and compile the semantic schema.
        let root_id = builder
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(elem),
                props,
            )
            .unwrap();
        builder.set_root(root_id);
        let schema = builder.build_semantic().unwrap();
        // Scope `UnparserEngine` so the mutable borrow of `writer` ends before `flush()`.
        {
            let mut unparser = UnparserEngine::new(&schema, &mut writer);
            let root_term = schema.semantic_term(root_id).unwrap();
            unparser.unparse_simple_value_for_term(root_term, val, None).unwrap();
        }
        // Flush any trailing sub-byte bits and return the accumulated bytes.
        writer.flush().unwrap();
        writer.into_sink().into_vec()
    }

    /// Builds and compiles a single-element `SemanticSchema` fixture for unparser tests.
    ///
    /// Creates a non-nillable scalar element named `"root"` (`min_occurs = 1`,
    /// `max_occurs = Some(1)`, `default_value = None`) with the given simple type,
    /// resolved DFDL properties, and 1-bit signed integer policy tunable.
    ///
    /// # Arguments
    ///
    /// - `props`: Resolved DFDL properties attached to the root element term.
    /// - `simple_type`: XSD/DFDL simple type assigned to the compiled root element.
    /// - `disallow_1bit_signed`: Passed to `SchemaBuilder::set_disallow_signed_integer_length_1bit`;
    ///   when `true`, rejects 1-bit signed binary integers during semantic lowering.
    ///
    /// # Returns
    ///
    /// A `(SemanticSchema, NodeId)` tuple pairing the compiled schema with the
    /// root element's `NodeId`.
    ///
    /// # Panics
    ///
    /// Panics if term insertion or semantic schema compilation returns an error.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056) — DFDL schema component model
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) — Simple types and representation properties
    pub(crate) fn build_test_term_schema(
        props: ResolvedProperties,
        simple_type: crate::infoset::DfdlSimpleType,
        disallow_1bit_signed: bool,
    ) -> (crate::schema::semantic::SemanticSchema, crate::schema::types::NodeId) {
        // Apply the caller's 1-bit signed integer policy before adding/lowering the root term.
        let mut b = SchemaBuilder::new();
        b.set_disallow_signed_integer_length_1bit(disallow_1bit_signed);
        // Define a fixed single-occurrence, non-nillable simple root element.
        let elem = crate::schema::ir::CompiledElement {
            name: crate::types::QName::local("root"),
            type_ir: crate::schema::ir::CompiledType::Simple(simple_type),
            min_occurs: 1,
            max_occurs: Some(1),
            is_nillable: false,
            default_value: None,
        };
        // Attach properties, mark `"root"` as the schema root, and run semantic compilation.
        let root_id = b
            .add_term_with_props(
                crate::types::QName::local("root"),
                TermKind::Element(elem),
                props,
            )
            .unwrap();
        b.set_root(root_id);
        (b.build_semantic().unwrap(), root_id)
    }


/// Core unparser unit tests for binary/text scalars, endianness, padding, and scaling.
mod basics;
/// Framing, escape-scheme, layer, calendar, and wave-level unparser regression suites.
mod framing_and_types;
/// White-box unit tests for prefix-length resolution, bounded nils, emptiness, and escaping.
mod internal_framing_and_escapes;
/// White-box unit tests for scalar validation, truncation, calendars, and layer measurement.
mod internal_scalars_and_validation;
/// White-box unit tests for forward-reference suspensions, prefix expressions, and choices.
mod internal_suspensions_and_choices;
