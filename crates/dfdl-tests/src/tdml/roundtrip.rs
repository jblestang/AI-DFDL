//! TDML multi-pass round-trip verification (1-pass, 2-pass, 3-pass) and bitstream comparison.
//!
//! Normative reference: [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108), [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::error::DFDLError;
use dfdl_core::infoset::tree::InfosetDocument;
use dfdl_core::io::bitstream::{BitReader, BitWriter};
use dfdl_core::io::sink::VecByteSink;
use dfdl_core::io::source::SliceByteSource;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::kernel::{ParserEngine, UnparserEngine};
use dfdl_core::schema::CompiledSchema;

use super::upstream_defects::{
    find_stale_expected_infoset, is_upstream_defect, matches_upstream_defect, UpstreamDefectKind,
};
use super::{TdmlRunner, TdmlTestCase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoundTripMode {
    None,
    OnePass,
    TwoPass,
    ThreePass,
}

impl RoundTripMode {
    pub(super) fn from_attr(attr: Option<&str>) -> Self {
        match attr {
            Some("true") | Some("onePass") => Self::OnePass,
            Some("twoPass") => Self::TwoPass,
            Some("threePass") => Self::ThreePass,
            _ => Self::None,
        }
    }
}

pub(super) struct RoundtripContext<'a> {
    pub(super) tc: &'a TdmlTestCase,
    pub(super) schema: &'a CompiledSchema,
    pub(super) ext_bindings: &'a [(String, String)],
    pub(super) suppressed_warnings: &'a [String],
    pub(super) escalate_warnings: bool,
    pub(super) allow_expression_result_coercion: bool,
    pub(super) is_lsbf: bool,
    pub(super) allow_byte_pad_for_doc: bool,
    pub(super) doc_bytes: &'a [u8],
    pub(super) doc_bits: usize,
}

impl TdmlRunner {
    pub(super) fn doc_is_lsbf(tc: &TdmlTestCase, schema: &CompiledSchema) -> bool {
        tc.document_bit_order
            .as_deref()
            .or_else(|| tc.document_parts.last().and_then(|p| p.bit_order.as_deref()))
            .map(|bo| bo == "LSBFirst")
            .unwrap_or_else(|| {
                schema
                    .root_term()
                    .is_some_and(|t| t.properties.bit_order == BitOrder::LeastSignificantBitFirst)
            })
    }

    /// Runs a schema-bound unparse pass during TDML round-trip verification.
    pub(super) fn run_roundtrip_unparse(
        schema: &CompiledSchema,
        doc: &InfosetDocument,
        ext_bindings: &[(String, String)],
        escalate_warnings: bool,
    ) -> Result<(Vec<u8>, usize, Vec<String>), DFDLError> {
        let mut writer = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut unparser = UnparserEngine::new(schema, &mut writer);
        for (var_name, var_val) in ext_bindings {
            unparser.set_external_variable(var_name, var_val)?;
        }
        unparser.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
        unparser.set_escalate_warnings(escalate_warnings);
        let (written_bits, _) = unparser.unparse_document_with_diagnostics(doc)?;
        let rt_warnings = unparser.warnings().to_vec();
        Ok((writer.into_sink().into_vec(), written_bits, rt_warnings))
    }

    /// Runs a bit-limited re-parse pass during TDML round-trip verification and strips hidden groups.
    pub(super) fn run_roundtrip_parse(
        schema: &CompiledSchema,
        bytes: &[u8],
        bit_limit: usize,
        ext_bindings: &[(String, String)],
        escalate_warnings: bool,
        allow_expression_result_coercion: bool,
    ) -> Result<(InfosetDocument, Vec<String>), DFDLError> {
        let rt_src = SliceByteSource::new(bytes);
        let mut rt_reader = BitReader::new(
            rt_src,
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        rt_reader.set_bit_limit(Some(bit_limit));
        let mut rt_parser = ParserEngine::new(schema, &mut rt_reader);
        for (var_name, var_val) in ext_bindings {
            rt_parser.set_external_variable(var_name, var_val)?;
        }
        rt_parser.set_validation_mode(dfdl_core::kernel::ValidationMode::Off);
        rt_parser.set_escalate_warnings(escalate_warnings);
        rt_parser.set_allow_expression_result_coercion(allow_expression_result_coercion);
        let (rt_doc, _) = rt_parser.parse_document_with_diagnostics()?;
        let rt_warnings = rt_parser.warnings().to_vec();
        Ok((rt_doc.strip_hidden(), rt_warnings))
    }

    pub(super) fn check_roundtrip_warnings(
        tc: &TdmlTestCase,
        schema_warnings: &[String],
        rt_warnings: &[String],
        suppressed_warnings: &[String],
    ) -> Option<String> {
        if !tc.ignore_unexpected_warnings
            && tc.expected_warnings.is_empty()
            && !rt_warnings.is_empty()
        {
            Self::check_test_warnings(tc, schema_warnings, rt_warnings, suppressed_warnings).0
        } else {
            None
        }
    }

    /// Checks exact bit-level equality between `actual_bytes` (with `actual_bits` significant bits)
    /// and `expected_bytes` (with `expected_bits` significant bits), masking unused padding bits
    /// in the final partial byte according to `is_lsbf`.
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
    pub(crate) fn bitstreams_equal_with_byte_pad(
        actual_bytes: &[u8],
        actual_bits: usize,
        expected_bytes: &[u8],
        expected_bits: usize,
        is_lsbf: bool,
        allow_byte_pad: bool,
    ) -> bool {
        let byte_padded_match = allow_byte_pad
            && expected_bits.is_multiple_of(8)
            && actual_bits > 0
            && actual_bits.next_multiple_of(8) == expected_bits;
        if actual_bits != expected_bits && !byte_padded_match {
            return false;
        }
        let full_bytes = expected_bits.checked_div(8).unwrap_or(0);
        let rem_bits = expected_bits.checked_rem(8).unwrap_or(0);
        let needed_len = full_bytes.saturating_add(usize::from(rem_bits > 0));
        if actual_bytes.len() < needed_len || expected_bytes.len() < needed_len {
            return false;
        }
        if actual_bytes.get(..full_bytes) != expected_bytes.get(..full_bytes) {
            return false;
        }
        if rem_bits > 0 {
            let mask = if is_lsbf {
                1u8.checked_shl(rem_bits as u32)
                    .unwrap_or(0)
                    .wrapping_sub(1)
            } else {
                !0u8 << 8usize.saturating_sub(rem_bits)
            };
            let a_tail = actual_bytes.get(full_bytes).copied().unwrap_or(0) & mask;
            let e_tail = expected_bytes.get(full_bytes).copied().unwrap_or(0) & mask;
            if a_tail != e_tail {
                return false;
            }
        }
        true
    }

    pub(super) fn verify_parser_roundtrip(
        ctx: &RoundtripContext<'_>,
        public_doc: &InfosetDocument,
        expected_xml: &str,
    ) -> (Option<String>, bool) {
        let tc = ctx.tc;
        let schema = ctx.schema;
        let rt_mode = RoundTripMode::from_attr(tc.round_trip.as_deref());
        let mut outcome_failure: Option<String> = None;
        let mut used_xfailed = false;

        if rt_mode == RoundTripMode::ThreePass {
            let mut rt_warnings = Vec::new();
            match Self::run_roundtrip_unparse(
                schema,
                public_doc,
                ctx.ext_bindings,
                ctx.escalate_warnings,
            ) {
                Ok((out1, bits1, w1)) => {
                    rt_warnings.extend(w1);
                    match Self::run_roundtrip_parse(
                        schema,
                        &out1,
                        bits1,
                        ctx.ext_bindings,
                        ctx.escalate_warnings,
                        ctx.allow_expression_result_coercion,
                    ) {
                        Ok((doc2, w2)) => {
                            rt_warnings.extend(w2);
                            if !Self::verify_infoset_with_schema(
                                &doc2,
                                expected_xml,
                                schema,
                                tc.root_ns.as_deref(),
                            ) {
                                let actual_debug = format!("{:?}", doc2.root);
                                outcome_failure = Some(format!(
                                    "Test '{}' roundTrip (threePass) Pass 2 infoset mismatch against expected XML:\nEXPECTED:\n{}\nACTUAL:\n{}",
                                    tc.name, expected_xml, actual_debug
                                ));
                            } else {
                                match Self::run_roundtrip_unparse(
                                    schema,
                                    &doc2,
                                    ctx.ext_bindings,
                                    ctx.escalate_warnings,
                                ) {
                                    Ok((out2, bits2, w3)) => {
                                        rt_warnings.extend(w3);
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
                                        outcome_failure = Some(format!(
                                            "Test '{}' roundTrip (threePass) Pass 2b unparse failed: {:?}",
                                            tc.name, e
                                        ));
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            outcome_failure = Some(format!(
                                "Test '{}' roundTrip (threePass) Pass 2 reparse failed: {:?}",
                                tc.name, e
                            ));
                        }
                    }
                }
                Err(e) => {
                    outcome_failure = Some(format!(
                        "Test '{}' roundTrip (threePass) Pass 1b unparse failed: {:?}",
                        tc.name, e
                    ));
                }
            }
            if outcome_failure.is_none() {
                outcome_failure = Self::check_roundtrip_warnings(
                    tc,
                    schema.warnings(),
                    &rt_warnings,
                    ctx.suppressed_warnings,
                );
            }
            return (outcome_failure, used_xfailed);
        }

        let mut effective_expected_xml: &str = expected_xml;
        let mut skip_roundtrip = false;
        let mut used_ns_mismatch = false;
        let mut used_unsigned_zero = false;

        if Self::verify_infoset_with_schema(
            public_doc,
            expected_xml,
            schema,
            tc.root_ns.as_deref(),
        ) {
            // Pass 1 infoset verified.
        } else if (expected_xml.trim().is_empty()
            && is_upstream_defect(&tc.name, UpstreamDefectKind::EmptyExpectedInfoset))
            || Self::parse_infoset_xml(expected_xml)
                .err()
                .filter(|e| {
                    matches_upstream_defect(
                        &tc.name,
                        UpstreamDefectKind::ExpectedInfosetXmlError,
                        e,
                    )
                })
                .is_some()
        {
            used_xfailed = true;
            skip_roundtrip = true;
        } else if let Some(ovr) = find_stale_expected_infoset(&tc.name).filter(|ovr| {
            Self::verify_infoset_with_schema(public_doc, ovr, schema, tc.root_ns.as_deref())
        }) {
            effective_expected_xml = ovr;
            used_xfailed = true;
        } else if is_upstream_defect(
            &tc.name,
            UpstreamDefectKind::UpstreamFixtureNamespaceMismatch,
        ) && Self::verify_infoset_with_schema_ignoring_root_ns(
            public_doc,
            expected_xml,
            schema,
            tc.root_ns.as_deref(),
        ) {
            used_xfailed = true;
            used_ns_mismatch = true;
        } else if is_upstream_defect(
            &tc.name,
            UpstreamDefectKind::UpstreamNegativeZeroRoundFixture,
        ) && Self::verify_infoset_with_schema_allowing_unsigned_zero(
            public_doc,
            expected_xml,
            schema,
            tc.root_ns.as_deref(),
        ) {
            used_xfailed = true;
            used_unsigned_zero = true;
        } else {
            let actual_debug = format!("{:?}", public_doc.root);
            outcome_failure = Some(format!(
                "Test '{}' infoset mismatch against expected XML:\nEXPECTED:\n{}\nACTUAL:\n{}",
                tc.name, expected_xml, actual_debug
            ));
        }

        if outcome_failure.is_none() && !skip_roundtrip {
            let rt_defect_downgraded = matches!(rt_mode, RoundTripMode::OnePass)
                && (is_upstream_defect(&tc.name, UpstreamDefectKind::RequiresTwoPassRoundTrip)
                    || is_upstream_defect(
                        &tc.name,
                        UpstreamDefectKind::NonDeterministicCodecOutput,
                    ));
            let effective_rt = if rt_defect_downgraded {
                RoundTripMode::TwoPass
            } else {
                rt_mode
            };
            let mut rt_warnings = Vec::new();
            match effective_rt {
                RoundTripMode::None | RoundTripMode::ThreePass => {}
                RoundTripMode::OnePass => {
                    match Self::run_roundtrip_unparse(
                        schema,
                        public_doc,
                        ctx.ext_bindings,
                        ctx.escalate_warnings,
                    ) {
                        Ok((out1, bits1, w1)) => {
                            rt_warnings.extend(w1);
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
                            outcome_failure = Some(format!(
                                "Test '{}' roundTrip (onePass) unparse failed: {:?}",
                                tc.name, e
                            ));
                        }
                    }
                }
                RoundTripMode::TwoPass => {
                    match Self::run_roundtrip_unparse(
                        schema,
                        public_doc,
                        ctx.ext_bindings,
                        ctx.escalate_warnings,
                    ) {
                        Ok((out1, bits1, w1)) => {
                            rt_warnings.extend(w1);
                            match Self::run_roundtrip_parse(
                                schema,
                                &out1,
                                bits1,
                                ctx.ext_bindings,
                                ctx.escalate_warnings,
                                ctx.allow_expression_result_coercion,
                            ) {
                                Ok((doc2, w2)) => {
                                    rt_warnings.extend(w2);
                                    let rt_ok = if used_ns_mismatch {
                                        Self::verify_infoset_with_schema_ignoring_root_ns(
                                            &doc2,
                                            effective_expected_xml,
                                            schema,
                                            tc.root_ns.as_deref(),
                                        )
                                    } else if used_unsigned_zero {
                                        Self::verify_infoset_with_schema_allowing_unsigned_zero(
                                            &doc2,
                                            effective_expected_xml,
                                            schema,
                                            tc.root_ns.as_deref(),
                                        )
                                    } else {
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
                                    outcome_failure = Some(format!(
                                        "Test '{}' roundTrip (twoPass) reparse failed: {:?}",
                                        tc.name, e
                                    ));
                                }
                            }
                        }
                        Err(e) => {
                            outcome_failure = Some(format!(
                                "Test '{}' roundTrip (twoPass) unparse failed: {:?}",
                                tc.name, e
                            ));
                        }
                    }
                }
            }
            if outcome_failure.is_none() {
                outcome_failure = Self::check_roundtrip_warnings(
                    tc,
                    schema.warnings(),
                    &rt_warnings,
                    ctx.suppressed_warnings,
                );
            }
            if outcome_failure.is_none() && rt_defect_downgraded {
                used_xfailed = true;
            }
        }

        (outcome_failure, used_xfailed)
    }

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
        let is_nondet_defect =
            is_upstream_defect(&tc.name, UpstreamDefectKind::NonDeterministicCodecOutput);

        let pass1_matched = Self::bitstreams_equal_with_byte_pad(
            output_bytes,
            written_bits,
            ctx.doc_bytes,
            ctx.doc_bits,
            ctx.is_lsbf,
            ctx.allow_byte_pad_for_doc,
        );

        if pass1_matched
            || (!is_nondet_defect
                && matches!(rt_mode, RoundTripMode::TwoPass | RoundTripMode::ThreePass))
        {
            let mut rt_failure: Option<String> = None;
            if !unp_xfailed
                && is_upstream_defect(&tc.name, UpstreamDefectKind::UnparsableOutOfRangeFixture)
            {
                unp_xfailed = true;
            }
            if !unp_xfailed {
                let mut rt_warnings = Vec::new();
                match rt_mode {
                    RoundTripMode::None => {}
                    RoundTripMode::OnePass => {
                        match Self::run_roundtrip_parse(
                            schema,
                            output_bytes,
                            written_bits,
                            ctx.ext_bindings,
                            ctx.escalate_warnings,
                            ctx.allow_expression_result_coercion,
                        ) {
                            Ok((doc1, w1)) => {
                                rt_warnings.extend(w1);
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
                                rt_failure = Some(format!(
                                    "Test '{}' unparser roundTrip (onePass) reparse failed: {:?}",
                                    tc.name, e
                                ));
                            }
                        }
                    }
                    RoundTripMode::TwoPass => {
                        match Self::run_roundtrip_parse(
                            schema,
                            output_bytes,
                            written_bits,
                            ctx.ext_bindings,
                            ctx.escalate_warnings,
                            ctx.allow_expression_result_coercion,
                        ) {
                            Ok((doc1, w1)) => {
                                rt_warnings.extend(w1);
                                match Self::run_roundtrip_unparse(
                                    schema,
                                    &doc1,
                                    ctx.ext_bindings,
                                    ctx.escalate_warnings,
                                ) {
                                    Ok((out2, bits2, w2)) => {
                                        rt_warnings.extend(w2);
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
                                        rt_failure = Some(format!(
                                            "Test '{}' unparser roundTrip (twoPass) unparse failed: {:?}",
                                            tc.name, e
                                        ));
                                    }
                                }
                            }
                            Err(e) => {
                                rt_failure = Some(format!(
                                    "Test '{}' unparser roundTrip (twoPass) reparse failed: {:?}",
                                    tc.name, e
                                ));
                            }
                        }
                    }
                    RoundTripMode::ThreePass => {
                        match Self::run_roundtrip_parse(
                            schema,
                            output_bytes,
                            written_bits,
                            ctx.ext_bindings,
                            ctx.escalate_warnings,
                            ctx.allow_expression_result_coercion,
                        ) {
                            Ok((doc1, w1)) => {
                                rt_warnings.extend(w1);
                                match Self::run_roundtrip_unparse(
                                    schema,
                                    &doc1,
                                    ctx.ext_bindings,
                                    ctx.escalate_warnings,
                                ) {
                                    Ok((out2, bits2, w2)) => {
                                        rt_warnings.extend(w2);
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
                                            match Self::run_roundtrip_parse(
                                                schema,
                                                &out2,
                                                bits2,
                                                ctx.ext_bindings,
                                                ctx.escalate_warnings,
                                                ctx.allow_expression_result_coercion,
                                            ) {
                                                Ok((doc3, w3)) => {
                                                    rt_warnings.extend(w3);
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
                                                    rt_failure = Some(format!(
                                                        "Test '{}' unparser roundTrip (threePass) Pass 3 reparse failed: {:?}",
                                                        tc.name, e
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        rt_failure = Some(format!(
                                            "Test '{}' unparser roundTrip (threePass) Pass 2 unparse failed: {:?}",
                                            tc.name, e
                                        ));
                                    }
                                }
                            }
                            Err(e) => {
                                rt_failure = Some(format!(
                                    "Test '{}' unparser roundTrip (threePass) Pass 1b reparse failed: {:?}",
                                    tc.name, e
                                ));
                            }
                        }
                    }
                }
                if rt_failure.is_none() {
                    rt_failure = Self::check_roundtrip_warnings(
                        tc,
                        schema.warnings(),
                        &rt_warnings,
                        ctx.suppressed_warnings,
                    );
                }
            }
            (rt_failure, unp_xfailed || delim_enc_defect)
        } else if is_nondet_defect {
            let round_trip_ok = Self::run_roundtrip_parse(
                schema,
                output_bytes,
                written_bits,
                ctx.ext_bindings,
                ctx.escalate_warnings,
                ctx.allow_expression_result_coercion,
            )
            .is_ok_and(|(public_rt_doc, rt_warnings)| {
                Self::check_roundtrip_warnings(
                    tc,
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
                (None, true)
            } else {
                (
                    Some(format!(
                        "Test '{}' unparse output bitstream mismatch (NonDeterministicCodecOutput roundTrip={:?}): got {} bits ({:?}), expected {} bits ({:?})",
                        tc.name, tc.round_trip, written_bits, output_bytes, ctx.doc_bits, ctx.doc_bytes
                    )),
                    false,
                )
            }
        } else {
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
