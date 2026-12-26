//! TDML multi-pass round-trip verification (`none`, `onePass`, `twoPass`, `threePass`) and bitstream comparison.
//!
//! # Architecture Role
//!
//! Invoked by `TdmlRunner::run_parser_case` and `TdmlRunner::run_unparser_case` after Pass 1
//! execution and initial validation/warning checks succeed. Orchestrates subsequent unparse and
//! re-parse passes via `UnparserEngine` and `ParserEngine`, strips hidden groups from re-parsed
//! infosets, checks round-trip warnings, and reconciles expected-failure (`xfail`) overrides
//! recorded in `upstream_defects`.
//!
//! # Key Invariants
//!
//! - **Validation scope:** All secondary round-trip passes run with `ValidationMode::Off` because
//!   TDML specifies that schema/facet validation applies only to the initial Pass 1 execution.
//! - **Bit-limit isolation:** Re-parse passes clamp `BitReader::set_bit_limit` to the exact bit
//!   count produced by the preceding unparse pass so trailing byte-padding bits are never
//!   interpreted as additional data elements.
//! - **Hidden-group stripping:** Every re-parsed `InfosetDocument` calls `strip_hidden()` before
//!   XML comparison so `dfdl:hiddenGroupRef` elements remain absent from the public infoset.
//! - **Bit-order tail masking:** Sub-byte bitstream comparisons mask unused padding bits in the
//!   final byte according to `MSBF` (`MostSignificantBitFirst`) or `LSBF` (`LeastSignificantBitFirst`).
//! - **Upstream defect isolation:** Curated TDML suite quirks (stale expected XML, root namespace
//!   mismatches, `-0.0` rounding differences, non-deterministic DEFLATE output, and two-pass
//!   downgrades) are gated by `upstream_defects` lookups and recorded via `used_xfailed`.
//!
//! # Pass Pipeline Overview
//!
//! - `RoundTripMode::from_attr` normalizes the TDML `roundTrip` attribute (`"true"` / `"onePass"`,
//!   `"twoPass"`, `"threePass"`, or `"none"` / `"false"`).
//! - `TdmlRunner::verify_parser_roundtrip` checks Pass 1 infoset equivalence and runs parser
//!   unparse/re-parse/stabilization passes.
//! - `TdmlRunner::verify_unparser_roundtrip` checks Pass 1 bitstream equivalence and runs unparser
//!   re-parse/unparse/re-parse passes.
//! - `TdmlRunner::bitstreams_equal` and `TdmlRunner::bitstreams_equal_with_byte_pad` perform
//!   bit-exact and optional byte-padded bitstream comparisons.
//!
//! # Upstream Defect Handling
//!
//! Certain Apache Daffodil TDML tests carry known upstream fixture defects cataloged in
//! `upstream_defects.rs`. Rather than hardcoding test names in this module, `roundtrip.rs`
//! queries `is_upstream_defect`, `matches_upstream_defect`, and `find_stale_expected_infoset`:
//! - `EmptyExpectedInfoset` / `ExpectedInfosetXmlError`: marks `used_xfailed = true` and skips
//!   round-trip passes when Pass 1 has no valid expected XML.
//! - `StaleExpectedInfoset` / `UpstreamFixtureNamespaceMismatch` / `UpstreamNegativeZeroRoundFixture`:
//!   propagates the relaxed comparator or override XML from Pass 1 into `TwoPass` Pass 2.
//! - `RequiresTwoPassRoundTrip` / `NonDeterministicCodecOutput`: downgrades `OnePass` parser
//!   round-trip to `TwoPass`, or routes unparser mismatches to semantic re-parse verification.
//! - `UnparsableOutOfRangeFixture`: marks unparser `unp_xfailed = true` and skips re-parse.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Infoset structure and hidden groups.
//! - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — `dfdl:bitOrder` (`mostSignificantBitFirst` vs `leastSignificantBitFirst`).
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232) — Validation and processor diagnostics.
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — TDML `roundTrip` attributes (`none`, `onePass`, `twoPass`, `threePass`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::DFDLError;
use dfdl_core::infoset::tree::InfosetDocument;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_parser::ParserEngine;
use dfdl_sir::SemanticSchema;
use dfdl_unparser::UnparserEngine;

use super::upstream_defects::{
    find_stale_expected_infoset, is_upstream_defect, matches_upstream_defect, UpstreamDefectKind,
};
use super::{TdmlRunner, TdmlTestCase};

/// TDML `roundTrip` verification mode parsed from a test case's `roundTrip` attribute.
///
/// The same mode defines distinct pass sequences for parser vs. unparser test cases:
///
/// ```text
/// Parser test:
///   None      : parse(doc) -> check infoset
///   OnePass   : parse(doc) -> check infoset -> unparse -> check bits == doc
///   TwoPass   : parse(doc) -> check infoset -> unparse -> parse -> check infoset
///   ThreePass : parse(doc) -> unparse(out1) -> parse(doc2) -> check infoset -> unparse(out2) -> check out2 == out1
///
/// Unparser test:
///   None      : unparse(infoset) -> check bits == doc
///   OnePass   : unparse(infoset) -> check bits == doc -> parse -> check infoset
///   TwoPass   : unparse(infoset) -> parse(doc1) -> unparse(out2) -> check out2 == doc
///   ThreePass : unparse(infoset) -> parse(doc1) -> unparse(out2) -> check out2 == doc -> parse(doc3) -> check infoset
/// ```
///
/// # Normative References
///
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — `roundTrip` attribute values and pass semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoundTripMode {
    /// No round-trip verification beyond Pass 1 (corresponds to `"none"` or `"false"`).
    None,
    /// Single round-trip inverse pass (corresponds to `"true"` or `"onePass"`).
    OnePass,
    /// Two-pass round-trip through an intermediate unparse/re-parse pair (`"twoPass"`).
    TwoPass,
    /// Three-pass canonical-output stabilization check (`"threePass"`).
    ThreePass,
}

impl RoundTripMode {
    /// Parses the optional TDML `roundTrip` XML attribute into a `RoundTripMode`.
    ///
    /// Unknown or omitted values default to `RoundTripMode::None` to match Daffodil's lenient
    /// default when `roundTrip` is absent or explicitly set to `"false"` / `"none"`.
    ///
    /// # Arguments
    ///
    /// * `attr` — Optional value of the `roundTrip` attribute on `<tdml:parserTestCase>` or
    ///   `<tdml:unparserTestCase>`.
    ///
    /// # Returns
    ///
    /// Maps `"true"` / `"onePass"` to `RoundTripMode::OnePass`, `"twoPass"` to
    /// `RoundTripMode::TwoPass`, `"threePass"` to `RoundTripMode::ThreePass`, and any other
    /// value (including `None`, `"false"`, or `"none"`) to `RoundTripMode::None`.
    pub(super) fn from_attr(attr: Option<&str>) -> Self {
        match attr {
            // TDML treats boolean `true` as an alias for `onePass`.
            Some("true") | Some("onePass") => Self::OnePass,
            Some("twoPass") => Self::TwoPass,
            Some("threePass") => Self::ThreePass,
            _ => Self::None,
        }
    }
}

/// Shared immutable inputs bundled for parser and unparser round-trip verification passes.
///
/// Avoids threading ~10 individual parameters across `verify_parser_roundtrip` and
/// `verify_unparser_roundtrip` while keeping fixture bitstream and warning settings consistent
/// across every pass.
pub(super) struct RoundtripContext<'a> {
    /// Parsed TDML test case metadata (name, `roundTrip`, `rootNS`, warning/error expectations).
    pub(super) tc: &'a TdmlTestCase,
    /// Relative suite path used to scope upstream defect overrides (`AUD-H09`).
    pub(super) suite_path: Option<&'a str>,
    /// Compiled DFDL schema used to instantiate round-trip engines and schema-aware XML checks.
    pub(super) schema: &'a SemanticSchema,
    /// External DFDL variable `(name, value)` bindings applied to every round-trip pass.
    ///
    /// Corresponds to `<tdml:defineConfig>` / test-level `<dfdl:defineVariable>` bindings.
    pub(super) ext_bindings: &'a [(String, String)],
    /// Case-insensitive warning filter tokens (or `"all"`) configured for this test run.
    pub(super) suppressed_warnings: &'a [String],
    /// Whether runtime/schema warnings should be escalated to errors on round-trip engines.
    pub(super) escalate_warnings: bool,
    /// Whether DFDL expression result coercion is enabled on re-parse `ParserEngine` instances.
    ///
    /// Must mirror the Pass 1 parser setting so XPath expressions behave identically on re-parse.
    pub(super) allow_expression_result_coercion: bool,
    /// Whether `xs:dateTime` millisecond truncation is enabled on re-parse engines and verification.
    pub(super) truncate_datetime_to_millis: bool,
    /// `true` when `truncate_datetime_to_millis` was auto-enabled for a cataloged upstream
    /// Daffodil ICU4J millisecond-truncation fixture (reported under `report.xfailed`).
    pub(super) auto_millis_defect: bool,
    /// `true` when the expected document uses `LeastSignificantBitFirst` tail-bit ordering.
    pub(super) is_lsbf: bool,
    /// `true` when unparsed sub-byte output may match an 8-bit-padded TDML `<document>` fixture.
    /// Set by `runner.rs` when no non-zero sub-byte `<documentPart>` prohibits byte-padding.
    pub(super) allow_byte_pad_for_doc: bool,
    /// Raw bytes of the assembled TDML `<document>` fixture.
    /// May include trailing zero-fill bits in the final byte when `doc_bits` is not a multiple of 8.
    pub(super) doc_bytes: &'a [u8],
    /// Exact significant bit length of `doc_bytes` (may be non-byte-aligned).
    pub(super) doc_bits: usize,
}

impl TdmlRunner {
    /// Determines whether the test case's input/expected `<document>` uses LSB-first bit order.
    ///
    /// Precedence follows TDML document framing rules:
    /// 1. Explicit `bitOrder` on `<tdml:document>`.
    /// 2. Explicit `bitOrder` on the final `<tdml:documentPart>` (governing the trailing partial byte).
    /// 3. Fallback to the schema root term's `framing.bit_order`.
    ///
    /// # Arguments
    ///
    /// * `tc` — TDML test case whose document and part `bitOrder` attributes are inspected.
    /// * `schema` — Compiled schema providing the root term fallback bit order.
    ///
    /// # Returns
    ///
    /// `true` if the resolved bit order is `LSBFirst` (`LeastSignificantBitFirst`), `false` for `MSBFirst`.
    ///
    /// # Edge Cases
    ///
    /// Mixed-bitOrder multi-part documents without an explicit `<tdml:document bitOrder>` are
    /// rejected earlier by `runner.rs`; here, checking `.last()` handles single-part or
    /// trailing-part overrides consistently.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — `dfdl:bitOrder` values and semantics.
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — `<tdml:document>` and `<tdml:documentPart>` `bitOrder` attributes.
    pub(super) fn doc_is_lsbf(tc: &TdmlTestCase, schema: &SemanticSchema) -> bool {
        // Check document-level attribute first, then the trailing part's bitOrder (which governs
        // partial-byte masking at the end of the bitstream), and finally the schema root framing.
        tc.document_bit_order
            .as_deref()
            // Inspect the final part because trailing partial-byte padding sits at the end.
            .or_else(|| {
                tc.document_parts
                    .last()
                    .and_then(|p| p.bit_order.as_deref())
            })
            .map(|bo| bo == "LSBFirst")
            .unwrap_or_else(|| {
                // Fall back to the compiled root element's framing when TDML omits bitOrder.
                schema
                    .root_term()
                    .is_some_and(|t| t.framing.bit_order == BitOrder::LeastSignificantBitFirst)
            })
    }

    /// Runs a schema-bound unparse pass during TDML round-trip verification.
    ///
    /// Instantiates a fresh `BitWriter` over an in-memory `VecByteSink`, binds external variables,
    /// disables validation (`ValidationMode::Off`), and returns the produced bytes together with
    /// the exact bit count written (which may be non-byte-aligned).
    ///
    /// # Arguments
    ///
    /// * `schema` — Compiled DFDL schema driving unparsing.
    /// * `doc` — Public `InfosetDocument` to serialize.
    /// * `ext_bindings` — External variable `(name, value)` pairs applied before unparsing.
    /// * `escalate_warnings` — Whether warnings on the unparser engine escalate to errors.
    ///
    /// # Returns
    ///
    /// `Ok((bytes, written_bits, warnings))` containing the output buffer, exact unparsed bit
    /// count, and any runtime warnings collected during unparsing.
    ///
    /// # Invariants
    ///
    /// `BitWriter` always starts in `MostSignificantBitFirst` / `BigEndian` mode because
    /// `UnparserEngine` configures per-element framing on entry to each schema component.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if an external variable binding fails or unparsing aborts.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Infoset-to-data serialization model.
    pub(super) fn run_roundtrip_unparse(
        schema: &SemanticSchema,
        doc: &InfosetDocument,
        ext_bindings: &[(String, String)],
        escalate_warnings: bool,
    ) -> Result<(Vec<u8>, usize, Vec<String>), DFDLError> {
        // Initialize BitWriter with DFDL defaults; UnparserEngine updates bit/byte order per term.
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(schema, &mut writer);
        // Propagate any TDML-defined external variables identically to Pass 1.
        for (var_name, var_val) in ext_bindings {
            unparser.set_external_variable(var_name, var_val)?;
        }
        // Round-trip passes verify codec fidelity only; TDML validates only Pass 1.
        unparser.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
        unparser.set_escalate_warnings(escalate_warnings);
        // Validation is disabled above, so the secondary validation-error list is empty and ignored.
        let (written_bits, _) = unparser.unparse_document_with_diagnostics(doc)?;
        // Snapshot warnings before moving `writer` out of the unparser borrow scope.
        let rt_warnings = unparser.warnings().to_vec();
        Ok((writer.into_sink().into_vec(), written_bits, rt_warnings))
    }

    /// Runs a bit-limited re-parse pass during TDML round-trip verification and strips hidden groups.
    ///
    /// Clamps the underlying `BitReader` to `bit_limit` bits so byte-aligned padding in `bytes`
    /// cannot be consumed as spurious trailing elements or delimiters, then removes hidden groups
    /// via `strip_hidden()` so the returned infoset matches public TDML expectations.
    ///
    /// # Arguments
    ///
    /// * `schema` — Compiled DFDL schema driving parsing.
    /// * `bytes` — Byte slice produced by a preceding unparse pass.
    /// * `bit_limit` — Exact number of valid bits in `bytes` to expose to `BitReader`.
    /// * `ext_bindings` — External variable `(name, value)` pairs applied before parsing.
    /// * `escalate_warnings` — Whether warnings on the parser engine escalate to errors.
    /// * `allow_expression_result_coercion` — Whether DFDL expression result coercion is enabled.
    ///
    /// # Returns
    ///
    /// `Ok((public_doc, warnings))` containing the stripped `InfosetDocument` and collected runtime
    /// warnings.
    ///
    /// # Invariants
    ///
    /// Calling `set_bit_limit(Some(bit_limit))` is mandatory when `bit_limit` is not a multiple of 8
    /// because `VecByteSink` flushes partial bytes by zero-padding to the next whole octet boundary.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` if an external variable binding fails or re-parsing aborts.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Public infoset visibility and hidden group stripping.
    pub(super) fn run_roundtrip_parse(
        schema: &SemanticSchema,
        bytes: &[u8],
        bit_limit: usize,
        ext_bindings: &[(String, String)],
        escalate_warnings: bool,
        allow_expression_result_coercion: bool,
        truncate_datetime_to_millis: bool,
    ) -> Result<(InfosetDocument, Vec<String>), DFDLError> {
        // Wrap the unparsed byte buffer in an in-memory byte source for BitReader.
        let rt_src = SliceByteSource::new(bytes);
        // Start reader with DFDL defaults; ParserEngine applies per-term framing dynamically.
        let mut rt_reader = BitReader::new(
            rt_src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        // Restrict reader to exact unparsed bit count so byte-rounding tail bits look like EOF.
        rt_reader.set_bit_limit(Some(bit_limit));
        let mut rt_parser = ParserEngine::new(schema, &mut rt_reader);
        // Re-apply external variables so path/value expressions match Pass 1 evaluation.
        for (var_name, var_val) in ext_bindings {
            rt_parser.set_external_variable(var_name, var_val)?;
        }
        // Secondary round-trip passes run unvalidated; Pass 1 already verified validation errors.
        rt_parser.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
        rt_parser.set_escalate_warnings(escalate_warnings);
        // Preserve expression result coercion and millisecond-truncation tunables on re-parse.
        rt_parser.set_allow_expression_result_coercion(allow_expression_result_coercion);
        rt_parser.set_truncate_datetime_to_millis(truncate_datetime_to_millis);
        // Validation is disabled above, so discard the empty validation diagnostic vector.
        let (rt_doc, _) = rt_parser.parse_document_with_diagnostics()?;
        let rt_warnings = rt_parser.warnings().to_vec();
        // Strip hidden groups so the public infoset matches expected TDML XML.
        Ok((rt_doc.strip_hidden(), rt_warnings))
    }

    /// Evaluates whether warnings emitted during round-trip passes constitute a test failure.
    ///
    /// Unexpected warnings are only enforced when `ignore_unexpected_warnings` is `false` and
    /// `expected_warnings` is empty (when `expected_warnings` is non-empty, Pass 1 already checked
    /// that the expected warnings fired, and subsequent passes are not required to re-emit them).
    ///
    /// # Arguments
    ///
    /// * `tc` — TDML test case configuration (`ignore_unexpected_warnings`, `expected_warnings`).
    /// * `schema_warnings` — Warnings collected during schema compilation.
    /// * `rt_warnings` — Aggregated runtime warnings from all executed round-trip passes.
    /// * `suppressed_warnings` — Substring/keyword suppression filters.
    ///
    /// # Returns
    ///
    /// `Some(message)` if an unsuppressed unexpected warning occurred during round-trip passes;
    /// otherwise `None`.
    ///
    /// # Rationale
    ///
    /// Skipping `check_test_warnings` when `rt_warnings` is empty prevents `schema_warnings` from
    /// being flagged a second time after Pass 1 already verified them.
    pub(super) fn check_roundtrip_warnings(
        tc: &TdmlTestCase,
        suite_path: Option<&str>,
        schema_warnings: &[String],
        rt_warnings: &[String],
        suppressed_warnings: &[String],
    ) -> Option<String> {
        // Only flag round-trip runtime warnings when the test expects no warnings at all.
        // Note: if `rt_warnings` is empty, skip `check_test_warnings` to avoid re-flagging
        // `schema_warnings` that Pass 1 already validated.
        if !tc.ignore_unexpected_warnings
            && tc.expected_warnings.is_empty()
            && !rt_warnings.is_empty()
        {
            // Discard the `used_xfailed` tuple element (.1), keeping only any failure message.
            Self::check_test_warnings(
                tc,
                suite_path,
                schema_warnings,
                rt_warnings,
                suppressed_warnings,
            )
            .0
        } else {
            None
        }
    }

    /// Checks exact bit-level equality between `actual_bytes` (with `actual_bits` significant bits)
    /// and `expected_bytes` (with `expected_bits` significant bits), masking unused padding bits
    /// in the final partial byte according to `is_lsbf`.
    ///
    /// Unlike `bitstreams_equal_with_byte_pad`, this strictly requires `actual_bits == expected_bits`
    /// and is used when comparing two unparsed outputs directly (e.g., `threePass` Pass 2b vs Pass 1b).
    ///
    /// # Arguments
    ///
    /// * `actual_bytes` — Byte buffer holding the actual bitstream.
    /// * `actual_bits` — Exact number of significant bits in `actual_bytes`.
    /// * `expected_bytes` — Byte buffer holding the expected bitstream.
    /// * `expected_bits` — Exact number of significant bits in `expected_bytes`.
    /// * `is_lsbf` — `true` for `LeastSignificantBitFirst` tail masking, `false` for `MostSignificantBitFirst`.
    ///
    /// # Returns
    ///
    /// `true` if bit lengths match and all significant bits are identical.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — Bit order and bit-position numbering within a byte.
    pub(crate) fn bitstreams_equal(
        actual_bytes: &[u8],
        actual_bits: usize,
        expected_bytes: &[u8],
        expected_bits: usize,
        is_lsbf: bool,
    ) -> bool {
        Self::bitstreams_equal_with_byte_pad(
            actual_bytes,
            actual_bits,
            expected_bytes,
            expected_bits,
            is_lsbf,
            false,
        )
    }

    /// Checks bitstream equality, optionally permitting sub-byte unparsed output to match an
    /// 8-bit-aligned TDML `<document>` when all padding bits in the final full byte match verbatim.
    ///
    /// # Arguments
    ///
    /// * `actual_bytes` — Byte buffer holding the actual bitstream.
    /// * `actual_bits` — Exact number of significant bits in `actual_bytes`.
    /// * `expected_bytes` — Byte buffer holding the expected bitstream.
    /// * `expected_bits` — Exact number of significant bits in `expected_bytes`.
    /// * `is_lsbf` — `true` if partial-byte trailing bits live in the low `rem_bits` (`LSBF`),
    ///   `false` if they live in the high `rem_bits` (`MSBF`).
    /// * `allow_byte_pad` — When `true`, allows a non-empty sub-byte `actual_bits` whose
    ///   byte-rounded length (`next_multiple_of(8)`) equals a byte-aligned `expected_bits`
    ///   so all bits in the final padded byte (including zero/fill padding) are compared.
    ///
    /// # Returns
    ///
    /// `true` if bit lengths are compatible and all compared bits match.
    ///
    /// # Edge Cases
    ///
    /// - Empty bitstreams (`actual_bits == 0 && expected_bits == 0`) return `true` immediately
    ///   without reading `actual_bytes` or `expected_bytes`.
    /// - `byte_padded_match` requires `actual_bits > 0` so a 0-bit unparsed output never matches
    ///   an 8-bit zero-byte document fixture.
    /// - All arithmetic uses `checked_*` / `saturating_*` and slice `.get(..)` bounds checks so
    ///   arbitrary bit counts cannot overflow or panic.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) — `dfdl:bitOrder` byte-packing rules.
    pub(crate) fn bitstreams_equal_with_byte_pad(
        actual_bytes: &[u8],
        actual_bits: usize,
        expected_bytes: &[u8],
        expected_bits: usize,
        is_lsbf: bool,
        allow_byte_pad: bool,
    ) -> bool {
        // When the TDML fixture is byte-aligned (e.g., hex/text bytes) and byte-padding is
        // allowed, unparsed sub-byte output rounded up to `expected_bits` compares all full bytes.
        // Require `actual_bits > 0` because `0usize.next_multiple_of(8)` is 0, not 8.
        let byte_padded_match = allow_byte_pad
            && expected_bits.is_multiple_of(8)
            && actual_bits > 0
            && actual_bits.next_multiple_of(8) == expected_bits;
        // Reject mismatched bit lengths unless byte-padded sub-byte alignment applies.
        if actual_bits != expected_bits && !byte_padded_match {
            return false;
        }
        // Decompose expected_bits into whole octets (`full_bytes`) plus 0..7 trailing bits (`rem_bits`).
        // Using `expected_bits` also covers `byte_padded_match` since `expected_bits` is byte-aligned.
        let full_bytes = expected_bits.checked_div(8).unwrap_or(0);
        let rem_bits = expected_bits.checked_rem(8).unwrap_or(0);
        // Compute minimum byte slice length needed to cover all full bytes and any partial byte.
        let needed_len = full_bytes.saturating_add(usize::from(rem_bits > 0));
        // Ensure both backing buffers actually contain all full bytes plus any trailing partial byte.
        if actual_bytes.len() < needed_len || expected_bytes.len() < needed_len {
            return false;
        }
        // Compare all complete 8-bit octets directly; slice indexing is safe after `needed_len` check.
        if actual_bytes.get(..full_bytes) != expected_bytes.get(..full_bytes) {
            return false;
        }
        // Mask out unused padding bits in the final partial byte according to bitOrder.
        if rem_bits > 0 {
            let mask = if is_lsbf {
                // LSBF populates bits from bit 0 upward, so significant bits occupy the low bits
                // (`(1 << rem_bits) - 1` for `rem_bits` in 1..=7).
                1u8.checked_shl(rem_bits as u32)
                    .unwrap_or(0)
                    .wrapping_sub(1)
            } else {
                // MSBF populates bits from bit 7 downward, so significant bits occupy the high bits
                // (`0xFF << (8 - rem_bits)` for `rem_bits` in 1..=7).
                !0u8 << 8usize.saturating_sub(rem_bits)
            };
            // Mask both final bytes before comparison so uninitialized/zero tail bits are ignored.
            let a_tail = actual_bytes.get(full_bytes).copied().unwrap_or(0) & mask;
            let e_tail = expected_bytes.get(full_bytes).copied().unwrap_or(0) & mask;
            if a_tail != e_tail {
                return false;
            }
        }
        true
    }

    /// Verifies Pass 1 infoset correctness and runs any configured parser `roundTrip` passes.
    ///
    /// Handles `ThreePass` separately (where TDML skips comparing Pass 1 against the expected
    /// infoset directly and instead verifies Pass 2 infoset and Pass 2b bitstream stabilization
    /// against Pass 1b), and for `None`/`OnePass`/`TwoPass` verifies Pass 1 (including curated
    /// upstream fixture defect fallbacks) before executing `OnePass` or `TwoPass` verification.
    ///
    /// # Arguments
    ///
    /// * `ctx` — Shared round-trip context (test case, schema, bindings, warning/bitstream config).
    /// * `public_doc` — Pass 1 parsed `InfosetDocument` with hidden groups already stripped.
    /// * `expected_xml` — Expected `<tdml:infoset>` XML text from the test case.
    ///
    /// # Returns
    ///
    /// `(outcome_failure, used_xfailed)` where `outcome_failure` is `Some(err)` on mismatch/error
    /// and `used_xfailed` is `true` if any curated upstream TDML defect fallback was exercised.
    ///
    /// # Pass Semantics & Fallbacks
    ///
    /// - **Pass 1 fallbacks:** If strict `verify_infoset_with_schema` fails, checks curated
    ///   upstream defects (`EmptyExpectedInfoset`, `ExpectedInfosetXmlError`, `StaleExpectedInfoset`,
    ///   `UpstreamFixtureNamespaceMismatch`, `UpstreamNegativeZeroRoundFixture`) and records the
    ///   matching comparator for `TwoPass` Pass 2.
    /// - **OnePass downgrade:** Tests tagged `RequiresTwoPassRoundTrip` or
    ///   `NonDeterministicCodecOutput` are downgraded from `OnePass` to `TwoPass` and marked
    ///   `used_xfailed = true` if Pass 2 succeeds.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — Parser test `roundTrip` pass rules.
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Infoset equivalence.
    pub(super) fn verify_parser_roundtrip(
        ctx: &RoundtripContext<'_>,
        public_doc: &InfosetDocument,
        expected_xml: &str,
    ) -> (Option<String>, bool) {
        let tc = ctx.tc;
        let schema = ctx.schema;
        let rt_mode = RoundTripMode::from_attr(tc.round_trip.as_deref());
        let mut outcome_failure: Option<String> = None;
        let mut used_xfailed = ctx.auto_millis_defect;

        // Three-pass parser verification: Pass 1b unparse(out1) -> Pass 2 reparse(doc2) ->
        // verify doc2 == expected_xml -> Pass 2b unparse(out2) -> verify out2 == out1.
        // Pass 1 infoset is intentionally NOT compared against expected_xml here because threePass
        // tests allow Pass 1 -> Pass 1b -> Pass 2 to normalize non-canonical input features.
        if rt_mode == RoundTripMode::ThreePass {
            // Collect warnings across Pass 1b, Pass 2, and Pass 2b for a unified check at the end.
            let mut rt_warnings = Vec::new();
            // Pass 1b: unparse Pass 1's `public_doc` to obtain the first canonical bitstream `out1`.
            match Self::run_roundtrip_unparse(
                schema,
                public_doc,
                ctx.ext_bindings,
                ctx.escalate_warnings,
            ) {
                Ok((out1, bits1, w1)) => {
                    rt_warnings.extend(w1);
                    // Pass 2: re-parse `out1` (bit-limited to `bits1`) into `doc2`.
                    // Clamping to `bits1` prevents trailing byte padding from corrupting Pass 2.
                    match Self::run_roundtrip_parse(
                        schema,
                        &out1,
                        bits1,
                        ctx.ext_bindings,
                        ctx.escalate_warnings,
                        ctx.allow_expression_result_coercion,
                        ctx.truncate_datetime_to_millis,
                    ) {
                        Ok((doc2, w2)) => {
                            rt_warnings.extend(w2);
                            // Pass 2 infoset must match the test's expected XML directly
                            // (no upstream-defect overrides apply to threePass parser tests).
                            if !Self::verify_infoset_with_schema(
                                &doc2,
                                expected_xml,
                                schema,
                                tc.root_ns.as_deref(),
                            ) {
                                // Format debug representation of root infoset node on mismatch.
                                let actual_debug = format!("{:?}", doc2.root);
                                outcome_failure = Some(format!(
                                    "Test '{}' roundTrip (threePass) Pass 2 infoset mismatch against expected XML:\nEXPECTED:\n{}\nACTUAL:\n{}",
                                    tc.name, expected_xml, actual_debug
                                ));
                            } else {
                                // Pass 2b: unparse `doc2` to verify bitstream convergence (`out2 == out1`).
                                match Self::run_roundtrip_unparse(
                                    schema,
                                    &doc2,
                                    ctx.ext_bindings,
                                    ctx.escalate_warnings,
                                ) {
                                    Ok((out2, bits2, w3)) => {
                                        rt_warnings.extend(w3);
                                        // Canonicalization check: Pass 2b must reproduce Pass 1b's
                                        // exact bit length and bits without byte-pad leniency.
                                        if !Self::bitstreams_equal(
                                            &out2,
                                            bits2,
                                            &out1,
                                            bits1,
                                            ctx.is_lsbf,
                                        ) {
                                            outcome_failure = Some(format!(
                                                "Test '{}' roundTrip (threePass) Pass 2b bitstream mismatch: unparsed {} bits ({:?}), expected {} bits ({:?})",
                                                tc.name, bits2, out2, bits1, out1
                                            ));
                                        }
                                    }
                                    Err(e) => {
                                        // Pass 2b unparse error aborts threePass verification.
                                        outcome_failure = Some(format!(
                                            "Test '{}' roundTrip (threePass) Pass 2b unparse failed: {:?}",
                                            tc.name, e
                                        ));
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            // Pass 2 re-parse error aborts before Pass 2b.
                            outcome_failure = Some(format!(
                                "Test '{}' roundTrip (threePass) Pass 2 reparse failed: {:?}",
                                tc.name, e
                            ));
                        }
                    }
                }
                Err(e) => {
                    // Pass 1b unparse error aborts threePass before Pass 2.
                    outcome_failure = Some(format!(
                        "Test '{}' roundTrip (threePass) Pass 1b unparse failed: {:?}",
                        tc.name, e
                    ));
                }
            }
            // Enforce warning expectations across all threePass sub-passes if no failure occurred.
            if outcome_failure.is_none() {
                outcome_failure = Self::check_roundtrip_warnings(
                    tc,
                    ctx.suite_path,
                    schema.warnings(),
                    &rt_warnings,
                    ctx.suppressed_warnings,
                );
            }
            // Return early since ThreePass bypasses the Pass 1 expected-XML check below.
            return (outcome_failure, used_xfailed);
        }

        // Track which infoset comparator succeeded in Pass 1 so TwoPass re-uses the same rule.
        let mut effective_expected_xml: &str = expected_xml;
        let mut skip_roundtrip = false;
        let mut used_ns_mismatch = false;
        let mut used_unsigned_zero = false;
        let mut used_datetime_millis = ctx.truncate_datetime_to_millis;

        // First try strict schema-aware infoset comparison (or millis-truncated when the
        // `truncate_datetime_to_millis` engine tunable is explicitly enabled).
        let pass1_ok = if ctx.truncate_datetime_to_millis {
            Self::verify_infoset_with_schema_truncating_datetime_millis(
                public_doc,
                expected_xml,
                schema,
                tc.root_ns.as_deref(),
            )
        } else {
            Self::verify_infoset_with_schema(
                public_doc,
                expected_xml,
                schema,
                tc.root_ns.as_deref(),
            )
        };
        if pass1_ok {
            // Pass 1 infoset verified.
        } else if is_upstream_defect(
            &tc.name,
            ctx.suite_path,
            UpstreamDefectKind::DaffodilMillisDateTimeFixture,
        ) && Self::verify_infoset_with_schema_truncating_datetime_millis(
            public_doc,
            expected_xml,
            schema,
            tc.root_ns.as_deref(),
        ) {
            // Cataloged upstream DAFFODIL-3086 fixture expecting JVM millisecond truncation.
            used_xfailed = true;
            used_datetime_millis = true;
        } else if (expected_xml.trim().is_empty()
            && is_upstream_defect(
                &tc.name,
                ctx.suite_path,
                UpstreamDefectKind::EmptyExpectedInfoset,
            ))
            || Self::parse_infoset_xml(expected_xml)
                .err()
                .filter(|e| {
                    matches_upstream_defect(
                        &tc.name,
                        ctx.suite_path,
                        UpstreamDefectKind::ExpectedInfosetXmlError,
                        e,
                    )
                })
                .is_some()
        {
            // Upstream suite has an intentionally empty or malformed expected XML (e.g., anti-XXE
            // DOCTYPE rejection test); mark xfailed and skip subsequent round-trip passes.
            used_xfailed = true;
            skip_roundtrip = true;
        } else if let Some(ovr) =
            find_stale_expected_infoset(&tc.name, ctx.suite_path).filter(|ovr| {
                // Ensure the parsed infoset actually matches the cataloged replacement XML.
                Self::verify_infoset_with_schema(public_doc, ovr, schema, tc.root_ns.as_deref())
            })
        {
            // Upstream fixture carries an outdated expected XML; substitute the cataloged override
            // so TwoPass validates Pass 2 against the corrected expectation.
            effective_expected_xml = ovr;
            used_xfailed = true;
        } else if is_upstream_defect(
            &tc.name,
            ctx.suite_path,
            UpstreamDefectKind::UpstreamFixtureNamespaceMismatch,
        ) && Self::verify_infoset_with_schema_ignoring_root_ns(
            public_doc,
            expected_xml,
            schema,
            tc.root_ns.as_deref(),
        ) {
            // Upstream fixture omits or mismatches the root namespace; record flag for TwoPass.
            used_xfailed = true;
            used_ns_mismatch = true;
        } else if is_upstream_defect(
            &tc.name,
            ctx.suite_path,
            UpstreamDefectKind::UpstreamNegativeZeroRoundFixture,
        ) && Self::verify_infoset_with_schema_allowing_unsigned_zero(
            public_doc,
            expected_xml,
            schema,
            tc.root_ns.as_deref(),
        ) {
            // Upstream fixture expects `-0.0` vs `0.0` difference after rounding; record for TwoPass.
            used_xfailed = true;
            used_unsigned_zero = true;
        } else {
            // Pass 1 infoset did not match expected XML or any cataloged upstream defect fallback.
            let actual_debug = format!("{:?}", public_doc.root);
            outcome_failure = Some(format!(
                "Test '{}' infoset mismatch against expected XML:\nEXPECTED:\n{}\nACTUAL:\n{}",
                tc.name, expected_xml, actual_debug
            ));
        }

        // Run OnePass or TwoPass verification only if Pass 1 succeeded and was not skipped.
        if outcome_failure.is_none() && !skip_roundtrip {
            // Tests whose upstream fixtures use non-canonical encoding or non-deterministic codecs
            // (e.g., DEFLATE/gzip) cannot match input bytes verbatim on OnePass; downgrade to TwoPass.
            let rt_defect_downgraded = matches!(rt_mode, RoundTripMode::OnePass)
                && (is_upstream_defect(
                    &tc.name,
                    ctx.suite_path,
                    UpstreamDefectKind::RequiresTwoPassRoundTrip,
                ) || is_upstream_defect(
                    &tc.name,
                    ctx.suite_path,
                    UpstreamDefectKind::NonDeterministicCodecOutput,
                ));
            // Apply downgraded mode only for this verification; `rt_defect_downgraded` tracks xfail.
            let effective_rt = if rt_defect_downgraded {
                RoundTripMode::TwoPass
            } else {
                rt_mode
            };
            let mut rt_warnings = Vec::new();
            match effective_rt {
                // `None` finishes after Pass 1; `ThreePass` already returned above.
                RoundTripMode::None | RoundTripMode::ThreePass => {}
                RoundTripMode::OnePass => {
                    // OnePass: unparse Pass 1 infoset and verify bitstream equals original document.
                    match Self::run_roundtrip_unparse(
                        schema,
                        public_doc,
                        ctx.ext_bindings,
                        ctx.escalate_warnings,
                    ) {
                        Ok((out1, bits1, w1)) => {
                            rt_warnings.extend(w1);
                            // Permit sub-byte output to match byte-padded fixtures when enabled.
                            if !Self::bitstreams_equal_with_byte_pad(
                                &out1,
                                bits1,
                                ctx.doc_bytes,
                                ctx.doc_bits,
                                ctx.is_lsbf,
                                ctx.allow_byte_pad_for_doc,
                            ) {
                                outcome_failure = Some(format!(
                                    "Test '{}' roundTrip (onePass) bitstream mismatch: unparsed {} bits ({:?}), expected {} bits ({:?})",
                                    tc.name, bits1, out1, ctx.doc_bits, ctx.doc_bytes
                                ));
                            }
                        }
                        Err(e) => {
                            // Unparse failure during OnePass invalidates the round-trip check.
                            outcome_failure = Some(format!(
                                "Test '{}' roundTrip (onePass) unparse failed: {:?}",
                                tc.name, e
                            ));
                        }
                    }
                }
                RoundTripMode::TwoPass => {
                    // TwoPass: unparse Pass 1 infoset, re-parse with exact bit limit, and verify
                    // the resulting infoset matches Pass 1's effective expected XML.
                    match Self::run_roundtrip_unparse(
                        schema,
                        public_doc,
                        ctx.ext_bindings,
                        ctx.escalate_warnings,
                    ) {
                        Ok((out1, bits1, w1)) => {
                            rt_warnings.extend(w1);
                            // Re-parse `out1` clamped to `bits1` so trailing byte padding is ignored.
                            match Self::run_roundtrip_parse(
                                schema,
                                &out1,
                                bits1,
                                ctx.ext_bindings,
                                ctx.escalate_warnings,
                                ctx.allow_expression_result_coercion,
                                ctx.truncate_datetime_to_millis,
                            ) {
                                Ok((doc2, w2)) => {
                                    rt_warnings.extend(w2);
                                    // Preserve whichever upstream-defect infoset comparator
                                    // succeeded during Pass 1 verification.
                                    let rt_ok = if used_ns_mismatch {
                                        // Re-apply root-namespace-ignoring comparator on Pass 2.
                                        Self::verify_infoset_with_schema_ignoring_root_ns(
                                            &doc2,
                                            effective_expected_xml,
                                            schema,
                                            tc.root_ns.as_deref(),
                                        )
                                    } else if used_unsigned_zero {
                                        // Re-apply `-0.0` / `0.0` equivalence comparator on Pass 2.
                                        Self::verify_infoset_with_schema_allowing_unsigned_zero(
                                            &doc2,
                                            effective_expected_xml,
                                            schema,
                                            tc.root_ns.as_deref(),
                                        )
                                    } else if used_datetime_millis {
                                        // Re-apply scoped `DAFFODIL-3086` millisecond truncation on Pass 2.
                                        Self::verify_infoset_with_schema_truncating_datetime_millis(
                                            &doc2,
                                            effective_expected_xml,
                                            schema,
                                            tc.root_ns.as_deref(),
                                        )
                                    } else {
                                        // Standard strict schema-aware infoset check on Pass 2.
                                        Self::verify_infoset_with_schema(
                                            &doc2,
                                            effective_expected_xml,
                                            schema,
                                            tc.root_ns.as_deref(),
                                        )
                                    };
                                    if !rt_ok {
                                        let actual_debug = format!("{:?}", doc2.root);
                                        outcome_failure = Some(format!(
                                            "Test '{}' roundTrip (twoPass) reparse infoset mismatch against expected XML:\nEXPECTED:\n{}\nACTUAL:\n{}",
                                            tc.name, effective_expected_xml, actual_debug
                                        ));
                                    }
                                }
                                Err(e) => {
                                    // Re-parse error in Pass 2 invalidates the TwoPass round-trip.
                                    outcome_failure = Some(format!(
                                        "Test '{}' roundTrip (twoPass) reparse failed: {:?}",
                                        tc.name, e
                                    ));
                                }
                            }
                        }
                        Err(e) => {
                            // Unparse error in Pass 1b aborts TwoPass before re-parsing.
                            outcome_failure = Some(format!(
                                "Test '{}' roundTrip (twoPass) unparse failed: {:?}",
                                tc.name, e
                            ));
                        }
                    }
                }
            }
            // Verify no unexpected warnings were emitted across OnePass/TwoPass sub-passes.
            if outcome_failure.is_none() {
                outcome_failure = Self::check_roundtrip_warnings(
                    tc,
                    ctx.suite_path,
                    schema.warnings(),
                    &rt_warnings,
                    ctx.suppressed_warnings,
                );
            }
            // Only record xfailed when the downgraded TwoPass round-trip actually succeeded.
            if outcome_failure.is_none() && rt_defect_downgraded {
                used_xfailed = true;
            }
        }

        (outcome_failure, used_xfailed)
    }

    /// Verifies Pass 1 unparsed bitstream output and runs any configured unparser `roundTrip` passes.
    ///
    /// Evaluates Pass 1 bitstream equality against `ctx.doc_bytes` / `ctx.doc_bits` and branches on
    /// `RoundTripMode`:
    /// - `None` / `OnePass`: requires Pass 1 bitstream equality; `OnePass` then re-parses the
    ///   unparsed output and checks equivalence against `infoset_xml`.
    /// - `TwoPass` / `ThreePass`: proceeds even if Pass 1 bitstream differs from the TDML fixture
    ///   (except when `NonDeterministicCodecOutput` triggers the dedicated re-parse fallback),
    ///   requiring the Pass 2 unparse output to match `ctx.doc_bytes` / `ctx.doc_bits`, and for
    ///   `ThreePass` additionally requiring Pass 3 re-parse to match `infoset_xml`.
    /// - `NonDeterministicCodecOutput` fallback: when Pass 1 bytes differ due to non-unique codec
    ///   output (e.g., DEFLATE), verifies that re-parsing `output_bytes` reproduces `infoset_xml`
    ///   without unexpected warnings and marks the case as `xfailed`.
    ///
    /// # Arguments
    ///
    /// * `ctx` — Shared round-trip context (test case, schema, bindings, warning/bitstream config).
    /// * `output_bytes` — Bytes produced by the Pass 1 unparser run.
    /// * `written_bits` — Exact bit length written by the Pass 1 unparser run.
    /// * `infoset_xml` — Input `<tdml:infoset>` XML text used for Pass 1 unparsing and re-parse checks.
    /// * `unp_xfailed` — Whether Pass 1 already exercised a curated `xfail` (e.g., warning typo).
    /// * `delim_enc_defect` — Whether `UpstreamDelimiterEncodingMismatch` applied to Pass 1 setup.
    ///
    /// # Returns
    ///
    /// `(outcome_failure, used_xfailed)` where `outcome_failure` is `Some(err)` on failure and
    /// `used_xfailed` indicates whether any curated upstream defect fallback was used.
    ///
    /// # Edge Cases
    ///
    /// - `UnparsableOutOfRangeFixture`: Pass 1 unparse succeeds to valid bytes, but re-parsing
    ///   would reject an out-of-range fixture value; sets `unp_xfailed = true` and skips
    ///   secondary passes.
    /// - `delim_enc_defect`: Propagated into the returned `used_xfailed` flag (`unp_xfailed ||
    ///   delim_enc_defect`) so Pass 1 encoding workarounds are never silently counted as strict passes.
    ///
    /// # Normative References
    ///
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/) — Unparser test `roundTrip` pass rules.
    /// - [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108) — Infoset round-trip semantics.
    pub(super) fn verify_unparser_roundtrip(
        ctx: &RoundtripContext<'_>,
        output_bytes: &[u8],
        written_bits: usize,
        infoset_xml: &str,
        mut unp_xfailed: bool,
        delim_enc_defect: bool,
    ) -> (Option<String>, bool) {
        let tc = ctx.tc;
        let schema = ctx.schema;
        let rt_mode = RoundTripMode::from_attr(tc.round_trip.as_deref());
        let is_nondet_defect = is_upstream_defect(
            &tc.name,
            ctx.suite_path,
            UpstreamDefectKind::NonDeterministicCodecOutput,
        );

        // Compare Pass 1 unparse output against the expected TDML <document> bitstream.
        let pass1_matched = Self::bitstreams_equal_with_byte_pad(
            output_bytes,
            written_bits,
            ctx.doc_bytes,
            ctx.doc_bits,
            ctx.is_lsbf,
            ctx.allow_byte_pad_for_doc,
        );

        // Enter the standard round-trip pipeline if Pass 1 matched, or if TwoPass/ThreePass
        // allows canonicalization on Pass 2 (unless this is a non-deterministic codec defect,
        // which must go through the dedicated `else if is_nondet_defect` re-parse branch below
        // because Pass 2 unparse would also differ from the fixed fixture bytes).
        if pass1_matched
            || (!is_nondet_defect
                && matches!(rt_mode, RoundTripMode::TwoPass | RoundTripMode::ThreePass))
        {
            let mut rt_failure: Option<String> = None;
            // Some upstream fixtures have out-of-range values that unparse to valid Pass 1 bytes
            // but cannot be re-parsed cleanly; mark xfailed and skip re-parsing.
            if !unp_xfailed
                && is_upstream_defect(
                    &tc.name,
                    ctx.suite_path,
                    UpstreamDefectKind::UnparsableOutOfRangeFixture,
                )
            {
                unp_xfailed = true;
            }
            // Only execute round-trip passes when Pass 1 did not already exercise an xfail override.
            if !unp_xfailed {
                // Accumulate warnings from all secondary re-parse / unparse passes.
                let mut rt_warnings = Vec::new();
                match rt_mode {
                    // `None`: Pass 1 bitstream equality alone completes verification.
                    RoundTripMode::None => {}
                    RoundTripMode::OnePass => {
                        // OnePass: re-parse Pass 1 unparsed bytes and verify infoset matches input.
                        match Self::run_roundtrip_parse(
                            schema,
                            output_bytes,
                            written_bits,
                            ctx.ext_bindings,
                            ctx.escalate_warnings,
                            ctx.allow_expression_result_coercion,
                            ctx.truncate_datetime_to_millis,
                        ) {
                            Ok((doc1, w1)) => {
                                rt_warnings.extend(w1);
                                // Re-parsed public infoset must equal the original input infoset.
                                if !Self::verify_infoset_with_schema(
                                    &doc1,
                                    infoset_xml,
                                    schema,
                                    tc.root_ns.as_deref(),
                                ) {
                                    rt_failure = Some(format!(
                                        "Test '{}' unparser roundTrip (onePass) infoset mismatch: got {:?}",
                                        tc.name, doc1.root
                                    ));
                                }
                            }
                            Err(e) => {
                                // Re-parse error fails OnePass unparser round-trip verification.
                                rt_failure = Some(format!(
                                    "Test '{}' unparser roundTrip (onePass) reparse failed: {:?}",
                                    tc.name, e
                                ));
                            }
                        }
                    }
                    RoundTripMode::TwoPass => {
                        // TwoPass: re-parse Pass 1 output -> unparse Pass 2 -> verify Pass 2
                        // bitstream matches the expected TDML <document>.
                        match Self::run_roundtrip_parse(
                            schema,
                            output_bytes,
                            written_bits,
                            ctx.ext_bindings,
                            ctx.escalate_warnings,
                            ctx.allow_expression_result_coercion,
                            ctx.truncate_datetime_to_millis,
                        ) {
                            Ok((doc1, w1)) => {
                                rt_warnings.extend(w1);
                                // Pass 2: unparse the re-parsed infoset to canonicalize encoding/framing.
                                match Self::run_roundtrip_unparse(
                                    schema,
                                    &doc1,
                                    ctx.ext_bindings,
                                    ctx.escalate_warnings,
                                ) {
                                    Ok((out2, bits2, w2)) => {
                                        rt_warnings.extend(w2);
                                        // Pass 2 bitstream must match the TDML fixture document.
                                        if !Self::bitstreams_equal_with_byte_pad(
                                            &out2,
                                            bits2,
                                            ctx.doc_bytes,
                                            ctx.doc_bits,
                                            ctx.is_lsbf,
                                            ctx.allow_byte_pad_for_doc,
                                        ) {
                                            rt_failure = Some(format!(
                                                "Test '{}' unparser roundTrip (twoPass) bitstream mismatch: got {} bits ({:?}), expected {} bits ({:?})",
                                                tc.name, bits2, out2, ctx.doc_bits, ctx.doc_bytes
                                            ));
                                        }
                                    }
                                    Err(e) => {
                                        // Pass 2 unparse error aborts TwoPass verification.
                                        rt_failure = Some(format!(
                                            "Test '{}' unparser roundTrip (twoPass) unparse failed: {:?}",
                                            tc.name, e
                                        ));
                                    }
                                }
                            }
                            Err(e) => {
                                // Pass 1b re-parse error aborts TwoPass before Pass 2 unparse.
                                rt_failure = Some(format!(
                                    "Test '{}' unparser roundTrip (twoPass) reparse failed: {:?}",
                                    tc.name, e
                                ));
                            }
                        }
                    }
                    RoundTripMode::ThreePass => {
                        // ThreePass: Pass 1b re-parse -> Pass 2 unparse (must match fixture
                        // document) -> Pass 3 re-parse (must match input infoset).
                        match Self::run_roundtrip_parse(
                            schema,
                            output_bytes,
                            written_bits,
                            ctx.ext_bindings,
                            ctx.escalate_warnings,
                            ctx.allow_expression_result_coercion,
                            ctx.truncate_datetime_to_millis,
                        ) {
                            Ok((doc1, w1)) => {
                                rt_warnings.extend(w1);
                                // Pass 2: unparse Pass 1b's infoset and compare against fixture document.
                                match Self::run_roundtrip_unparse(
                                    schema,
                                    &doc1,
                                    ctx.ext_bindings,
                                    ctx.escalate_warnings,
                                ) {
                                    Ok((out2, bits2, w2)) => {
                                        rt_warnings.extend(w2);
                                        // Verify Pass 2 output matches the TDML <document> fixture.
                                        if !Self::bitstreams_equal_with_byte_pad(
                                            &out2,
                                            bits2,
                                            ctx.doc_bytes,
                                            ctx.doc_bits,
                                            ctx.is_lsbf,
                                            ctx.allow_byte_pad_for_doc,
                                        ) {
                                            rt_failure = Some(format!(
                                                "Test '{}' unparser roundTrip (threePass) Pass 2 bitstream mismatch: got {} bits ({:?}), expected {} bits ({:?})",
                                                tc.name, bits2, out2, ctx.doc_bits, ctx.doc_bytes
                                            ));
                                        } else {
                                            // Pass 2 bitstream matched; complete Pass 3 re-parse
                                            // clamped to `bits2` to verify final infoset fidelity.
                                            match Self::run_roundtrip_parse(
                                                schema,
                                                &out2,
                                                bits2,
                                                ctx.ext_bindings,
                                                ctx.escalate_warnings,
                                                ctx.allow_expression_result_coercion,
                                                ctx.truncate_datetime_to_millis,
                                            ) {
                                                Ok((doc3, w3)) => {
                                                    rt_warnings.extend(w3);
                                                    // Pass 3 infoset must match the original input XML.
                                                    if !Self::verify_infoset_with_schema(
                                                        &doc3,
                                                        infoset_xml,
                                                        schema,
                                                        tc.root_ns.as_deref(),
                                                    ) {
                                                        rt_failure = Some(format!(
                                                            "Test '{}' unparser roundTrip (threePass) Pass 3 infoset mismatch: got {:?}",
                                                            tc.name, doc3.root
                                                        ));
                                                    }
                                                }
                                                Err(e) => {
                                                    // Pass 3 re-parse failure aborts ThreePass.
                                                    rt_failure = Some(format!(
                                                        "Test '{}' unparser roundTrip (threePass) Pass 3 reparse failed: {:?}",
                                                        tc.name, e
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        // Pass 2 unparse failure aborts ThreePass before Pass 3.
                                        rt_failure = Some(format!(
                                            "Test '{}' unparser roundTrip (threePass) Pass 2 unparse failed: {:?}",
                                            tc.name, e
                                        ));
                                    }
                                }
                            }
                            Err(e) => {
                                // Pass 1b re-parse failure aborts ThreePass before Pass 2.
                                rt_failure = Some(format!(
                                    "Test '{}' unparser roundTrip (threePass) Pass 1b reparse failed: {:?}",
                                    tc.name, e
                                ));
                            }
                        }
                    }
                }
                // Check accumulated warnings across all round-trip passes if no failure occurred.
                if rt_failure.is_none() {
                    rt_failure = Self::check_roundtrip_warnings(
                        tc,
                        ctx.suite_path,
                        schema.warnings(),
                        &rt_warnings,
                        ctx.suppressed_warnings,
                    );
                }
            }
            // Propagate xfail status if either Pass 1/out-of-range or delimiter-encoding applied.
            (rt_failure, unp_xfailed || delim_enc_defect)
        } else if is_nondet_defect {
            // Pass 1 bytes differed from fixture due to non-deterministic compression/encoding;
            // verify semantic fidelity by re-parsing the unparsed output back to `infoset_xml`.
            let round_trip_ok = Self::run_roundtrip_parse(
                schema,
                output_bytes,
                written_bits,
                ctx.ext_bindings,
                ctx.escalate_warnings,
                ctx.allow_expression_result_coercion,
                ctx.truncate_datetime_to_millis,
            )
            // Require both zero unexpected round-trip warnings and an equivalent public infoset.
            .is_ok_and(|(public_rt_doc, rt_warnings)| {
                Self::check_roundtrip_warnings(
                    tc,
                    ctx.suite_path,
                    schema.warnings(),
                    &rt_warnings,
                    ctx.suppressed_warnings,
                )
                .is_none()
                    && Self::verify_infoset_with_schema(
                        &public_rt_doc,
                        infoset_xml,
                        schema,
                        tc.root_ns.as_deref(),
                    )
            });
            if round_trip_ok {
                // Non-deterministic bitstream still round-tripped cleanly; report as xfailed.
                (None, true)
            } else {
                // Re-parse failed or produced a mismatched infoset/unexpected warning.
                (
                    Some(format!(
                        "Test '{}' unparse output bitstream mismatch (NonDeterministicCodecOutput roundTrip={:?}): got {} bits ({:?}), expected {} bits ({:?})",
                        tc.name, tc.round_trip, written_bits, output_bytes, ctx.doc_bits, ctx.doc_bytes
                    )),
                    false,
                )
            }
        } else {
            // Pass 1 bitstream mismatch without TwoPass/ThreePass or non-deterministic fallback;
            // report exact bit counts and byte buffers for diagnostics.
            (
                Some(format!(
                    "Test '{}' unparse output bitstream mismatch: got {} bits ({:?}), expected {} bits ({:?})",
                    tc.name, written_bits, output_bytes, ctx.doc_bits, ctx.doc_bytes
                )),
                false,
            )
        }
    }
}
