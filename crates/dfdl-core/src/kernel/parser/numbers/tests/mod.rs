//! Test harness and shared fixtures for DFDL numeric parsing and formatting.
//!
//! This module organizes the unit and round-trip integration tests for
//! `crate::kernel::parser::numbers` and its sibling text-number formatting
//! utilities in `crate::kernel::shared::numbers::format`.
//!
//! # Architecture
//!
//! - Submodule `core` exercises low-level numeric parsing, pattern validation,
//!   sign/affix handling, and `format_text_number` rounding primitives.
//! - Submodule `wave_text_numbers` exercises end-to-end DFDL schema parsing and
//!   unparsing across representative text-number property combinations.
//! - The `pub(super)` helpers in this file provide a minimal single-element
//!   schema harness (`"n"`) so tests can run full `ParserEngine` / `UnparserEngine`
//!   pipelines against byte slices without repeating schema boilerplate.
//!
//! # Key Invariants
//!
//! - **Fixed synthetic bitstream**: `parse_with_props` and `unparse_with_props`
//!   both configure `BitOrder::MostSignificantBitFirst` and
//!   `ByteOrder::BigEndian` over in-memory byte buffers.
//! - **Fail-fast test assertions**: helper functions unwrap schema compilation
//!   and property resolution so malformed test fixtures panic immediately at the
//!   setup boundary rather than masking parser errors.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (DFDL Infoset data model)
//! - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL property syntax and resolution)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (text number representation)
//! - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (text number patterns)
//! - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (virtual decimal point, scaling, and rounding)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (numeric lexical representations)

use super::*;

/// Core unit tests for numeric text parsing, radix conversion, and formatting.
mod core;
/// End-to-end text-number parsing, formatting, and round-trip unparsing tests.
mod wave_text_numbers;

/// Formats a decimal string using `format_text_number` with fixed ASCII separators.
///
/// Wraps `v` in `DfdlValue::Decimal` and constructs a `NumberRounding` configuration
/// where `explicit` is derived from `inc.is_some()`. Fixed separators (`"."` decimal,
/// `","` grouping, and `None` exponent representation) isolate pattern and rounding
/// behavior under test.
///
/// # Arguments
///
/// * `v` - Canonical decimal string passed to `DfdlValue::Decimal`.
/// * `pat` - ICU-style `dfdl:textNumberPattern` string.
/// * `mode` - `TextNumberRoundingMode` applied when digits are discarded.
/// * `inc` - Optional explicit rounding increment decimal string; `Some` sets
///   `NumberRounding::explicit` to `true`, while `None` uses pattern-implied rounding.
///
/// # Returns
///
/// The formatted numeric text as an owned `alloc::string::String`.
///
/// # Normative References
///
/// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`dfdl:textNumberPattern`)
/// - [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169) (rounding mode and increment)
pub(super) fn fmt(
    v: &str,
    pat: &str,
    mode: crate::schema::ir::TextNumberRoundingMode,
    inc: Option<&str>,
) -> alloc::string::String {
    // Wrap the raw decimal text without pre-parsing into binary float so exact digits are preserved.
    let val = crate::infoset::DfdlValue::Decimal(alloc::string::String::from(v));
    // Enable explicit rounding only when the caller supplies a rounding increment string.
    let r = crate::kernel::parser::rounding::NumberRounding {
        explicit: inc.is_some(),
        mode,
        increment: inc,
    };
    format_text_number(&val, Some(pat), ".", ",", None, r)
}

/// Builds a `ResolvedProperties` instance from `(name, value)` DFDL property pairs.
///
/// Populates a fresh `PropertyStore` with each entry and resolves it with no parent
/// format scope (`None`), allowing tests to construct concise local property sets.
///
/// # Arguments
///
/// * `pairs` - Slice of `(property_name, property_value)` string pairs accepted by
///   `PropertyStore::set_property`.
///
/// # Returns
///
/// Resolved DFDL format properties ready to attach to a synthetic `SchemaBuilder` term.
///
/// # Panics
///
/// Panics if any `(key, value)` pair fails `set_property` validation or if
/// `to_resolved_properties(None)` fails to resolve defaults.
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076) (DFDL property specification and scoping)
#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn props_from(pairs: &[(&str, &str)]) -> crate::schema::ir::ResolvedProperties {
    let mut s = crate::expr::properties::PropertyStore::new();
    // Apply each DFDL property override in order; invalid names/values fail test setup immediately.
    for &(k, v) in pairs {
        s.set_property(k, v).unwrap();
    }
    // Resolve standalone element properties with no enclosing parent scope.
    s.to_resolved_properties(None).unwrap()
}

/// Parses an input byte slice against a synthetic single-element DFDL schema.
///
/// Constructs a schema whose root is a mandatory (`min_occurs = 1`, `max_occurs = Some(1)`),
/// non-nillable simple element named `"n"` with simple type `st` and resolved `props`,
/// compiles its semantic IR, and runs `ParserEngine::parse_document`.
///
/// # Arguments
///
/// * `st` - Target `DfdlSimpleType` of the synthetic root element `"n"`.
/// * `props` - `ResolvedProperties` governing representation, framing, and number parsing.
/// * `input` - Raw input bytes read from byte offset 0 in MSB-first, big-endian order.
///
/// # Returns
///
/// `Ok(InfosetDocument)` on successful parse, or `Err(DFDLError)` when parsing fails.
///
/// # Panics
///
/// Panics if synthetic schema construction (`add_term_with_props`) or semantic compilation
/// (`build_semantic`) returns an error.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (framing, bit order, and byte order)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (number representation parsing)
#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn parse_with_props(
    st: crate::infoset::DfdlSimpleType,
    props: crate::schema::ir::ResolvedProperties,
    input: &[u8],
) -> crate::error::DFDLResult<crate::infoset::InfosetDocument> {
    use crate::io::bitstream::BitReader;
    use crate::io::source::SliceByteSource;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::parser::ParserEngine;
    use crate::schema::ir::{CompiledElement, CompiledType, TermKind};
    use crate::schema::SchemaBuilder;
    use crate::types::QName;

    // Build a minimal single-element schema containing only the target simple element `"n"`.
    let mut sb = SchemaBuilder::new();
    let el = sb
        .add_term_with_props(
            QName::local("n"),
            TermKind::Element(CompiledElement {
                name: QName::local("n"),
                type_ir: CompiledType::Simple(st),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    // Designate `"n"` as the document root and compile semantic plans before parsing.
    sb.set_root(el);
    let sch = sb.build_semantic().unwrap();
    // Wrap the raw slice in a big-endian, MSB-first bitstream reader starting at bit 0.
    let mut reader = BitReader::new(
        SliceByteSource::new(input),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    ParserEngine::new(&sch, &mut reader).parse_document()
}

/// Extracts the scalar `DfdlValue` from a parsed `InfosetDocument` root element.
///
/// Unwraps `doc.root` and matches `ElementState::Value(v)` for concise assertions in
/// single-element parser tests.
///
/// # Arguments
///
/// * `doc` - Parsed `InfosetDocument` produced by `parse_with_props` or `ParserEngine`.
///
/// # Returns
///
/// The inner `DfdlValue` stored on the root element.
///
/// # Panics
///
/// Panics if `doc.root` is `None` or if the root element state is anything other than
/// `ElementState::Value`.
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) (Infoset element value state)
#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn root_val(doc: crate::infoset::InfosetDocument) -> crate::infoset::DfdlValue {
    // Only a materialized scalar value is valid for these single-element number tests.
    match doc.root.unwrap().state {
        crate::infoset::ElementState::Value(v) => v,
        other => panic!("expected Value, got {:?}", other),
    }
}

/// Unparses a scalar `DfdlValue` using a synthetic single-element DFDL schema.
///
/// Mirrors `parse_with_props` by building a mandatory, non-nillable simple root element
/// named `"n"` with simple type `st` and resolved `props`, compiling its semantic IR,
/// wrapping `val` in an `InfosetDocument`, and running `UnparserEngine::unparse_document`.
///
/// # Arguments
///
/// * `st` - Declared `DfdlSimpleType` of the synthetic root element `"n"`.
/// * `props` - `ResolvedProperties` governing representation, framing, and number formatting.
/// * `val` - Scalar `DfdlValue` placed in the root element's `ElementState::Value`.
///
/// # Returns
///
/// `Ok(alloc::vec::Vec<u8>)` containing the serialized bytes in MSB-first, big-endian
/// order on success, or `Err(DFDLError)` if unparsing fails.
///
/// # Panics
///
/// Panics if synthetic schema construction (`add_term_with_props`) or semantic compilation
/// (`build_semantic`) returns an error.
///
/// # Normative References
///
/// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (framing, bit order, and byte order)
/// - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (number representation unparsing)
#[allow(clippy::unwrap_used, clippy::panic)]
pub(super) fn unparse_with_props(
    st: crate::infoset::DfdlSimpleType,
    props: crate::schema::ir::ResolvedProperties,
    val: crate::infoset::DfdlValue,
) -> crate::error::DFDLResult<alloc::vec::Vec<u8>> {
    use crate::infoset::{ElementState, InfosetDocument, InfosetElement};
    use crate::io::bitstream::BitWriter;
    use crate::io::sink::VecByteSink;
    use crate::io::traits::{BitOrder, ByteOrder};
    use crate::kernel::unparser::UnparserEngine;
    use crate::schema::ir::{CompiledElement, CompiledType, TermKind};
    use crate::schema::SchemaBuilder;
    use crate::types::QName;

    // Build a minimal single-element schema matching `parse_with_props` for round-trip symmetry.
    let mut sb = SchemaBuilder::new();
    let el = sb
        .add_term_with_props(
            QName::local("n"),
            TermKind::Element(CompiledElement {
                name: QName::local("n"),
                type_ir: CompiledType::Simple(st),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    // Designate `"n"` as the document root and compile semantic plans before unparsing.
    sb.set_root(el);
    let sch = sb.build_semantic().unwrap();
    // Write into an in-memory sink with big-endian, MSB-first bit ordering.
    let mut writer = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    // Construct a single-node Infoset document and extract the emitted byte buffer on success.
    UnparserEngine::new(&sch, &mut writer)
        .unparse_document(&InfosetDocument::with_root(InfosetElement::simple(
            QName::local("n"),
            ElementState::Value(val),
        )))
        .map(|()| writer.into_sink().into_vec())
}
