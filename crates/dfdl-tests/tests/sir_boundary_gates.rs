//! Automated HIR/SIR separation architecture gates (`SIR-GATE-01`..`SIR-GATE-06`) and
//! behavioral regression tests for `SIR-01`..`SIR-07`.
//!
//! Enforces that runtime engines (`dfdl-parser`, `dfdl-unparser`, `dfdl-validator`,
//! `dfdl-expression`, and `dfdl-sir`) depend exclusively on compiled Semantic IR plans:
//! - No production dependency or source reference to `dfdl-hir`.
//! - No runtime `parse_expr()` calls on schema expressions inside engine production code.
//! - No static `CompiledCalendarPattern::compile()` or `parse_lenient()` recompilation in engines.
//! - No production `term_property_introspection` reads in parser/unparser engines.
//! - `SemanticSchema::verify_self_invariants()` rejects deliberately incomplete SIR mutations.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions
)]

use std::fs;
use std::path::{Path, PathBuf};

use dfdl_core::error::{DFDLErrorKind, ErrorClass, SdeKind};
use dfdl_core::infoset::value::DfdlSimpleType;
use dfdl_core::io::bitstream::BitReader;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::io::SliceByteSource;
use dfdl_core::types::QName;
use dfdl_hir::{
    CompiledChoice, CompiledElement, CompiledSequence, CompiledType, DfdlProp, ResolvedProperties,
    SchemaBuilder, TermKind,
};
use dfdl_parser::ParserEngine;
use dfdl_sir::semantic::{
    CalendarPlan, CompiledCalendarPattern, CompiledExprEntry, CompiledNilSpec,
    CompiledStaticDelimiter, DelimiterKind, ExprDependencies, ExprId, ExprOrigin, FillByteSpec,
    NilPlan, StopValueAlt, StopValuePlan,
};
use dfdl_sir::types::{
    BinaryCalendarRep, CalendarCheckPolicy, CalendarFirstDayOfWeek, LengthKind, LengthUnits,
    NilKind, NilValueDelimiterPolicy, NodeId, OccursCountKind, Representation, TextJustification,
};

/// Returns the workspace root directory (`crates/dfdl-tests/../..`).
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

/// Recursively collects all non-test `.rs` files under `dir`.
///
/// Skips files named `tests.rs` or located inside any `tests/` directory segment.
fn collect_prod_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if name_str == "tests" {
                continue;
            }
            collect_prod_rs_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") && name_str != "tests.rs"
        {
            out.push(path);
        }
    }
}

/// Extracts non-comment, non-`#[cfg(test)]` production source code lines from `src`.
///
/// Uses a lightweight brace-depth tracker to skip `#[cfg(test)]` items and modules, and
/// strips `//` line comments and `/* ... */` block comments so doc remarks citing legacy
/// API names do not trigger false positives.
fn extract_prod_code_lines(src: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut pending_cfg_test = false;
    let mut skip_depth: Option<usize> = None;
    let mut brace_depth: usize = 0;
    let mut in_block_comment = false;

    for (idx, raw_line) in src.lines().enumerate() {
        let line_no = idx + 1;
        let stripped = strip_comments(raw_line, &mut in_block_comment);
        let trimmed = stripped.trim();

        // Detect `#[cfg(test)]` attribute before an item/module/impl block.
        if skip_depth.is_none() && is_cfg_test_attr(trimmed) {
            pending_cfg_test = true;
            continue;
        }

        let (opens, closes) = count_braces_outside_strings(&stripped);

        if let Some(target_depth) = skip_depth {
            brace_depth = brace_depth.saturating_add(opens).saturating_sub(closes);
            if brace_depth <= target_depth {
                skip_depth = None;
            }
            continue;
        }

        if pending_cfg_test {
            if trimmed.is_empty() || trimmed.starts_with("#[") {
                continue;
            }
            pending_cfg_test = false;
            if opens > 0 {
                let target = brace_depth;
                brace_depth = brace_depth.saturating_add(opens).saturating_sub(closes);
                if brace_depth > target {
                    skip_depth = Some(target);
                }
                continue;
            }
            // Single-line `#[cfg(test)]` item (e.g. `mod tests;` or `use ...;`).
            if trimmed.ends_with(';') {
                continue;
            }
            // Multi-line `#[cfg(test)]` item whose opening brace follows on a later line.
            pending_cfg_test = true;
            continue;
        }

        brace_depth = brace_depth.saturating_add(opens).saturating_sub(closes);
        if !trimmed.is_empty() {
            out.push((line_no, stripped));
        }
    }

    out
}

/// Returns `true` when `trimmed` is a `#[cfg(test)]` attribute line.
fn is_cfg_test_attr(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    compact == "#[cfg(test)]"
}

/// Strips `//` and `/* ... */` comments while respecting string and char literals.
fn strip_comments(line: &str, in_block_comment: &mut bool) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        if *in_block_comment {
            if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/') {
                *in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if in_string {
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'/') {
            break;
        }
        if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
            *in_block_comment = true;
            i += 2;
            continue;
        }
        let ch = line[i..].chars().next().unwrap();
        if ch == '"' {
            in_string = true;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Counts `{` and `}` characters outside quoted string literals.
fn count_braces_outside_strings(line: &str) -> (usize, usize) {
    let mut opens = 0usize;
    let mut closes = 0usize;
    let mut in_string = false;
    let mut in_char = false;
    let mut escaped = false;

    for ch in line.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if in_char {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '\'' {
                in_char = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '\'' => in_char = true,
            '{' => opens += 1,
            '}' => closes += 1,
            _ => {}
        }
    }
    (opens, closes)
}

/// Scans all production `.rs` files under `rel_dirs` and returns `(file, line, text)` hits
/// containing any string in `needles`.
fn scan_prod_sources(rel_dirs: &[&str], needles: &[&str]) -> Vec<String> {
    let root = workspace_root();
    let mut files = Vec::new();
    for rel in rel_dirs {
        collect_prod_rs_files(&root.join(rel), &mut files);
    }
    files.sort();
    let mut hits = Vec::new();
    for path in files {
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let rel = path.strip_prefix(&root).unwrap_or(&path).display();
        for (line_no, code) in extract_prod_code_lines(&src) {
            if needles.iter().any(|n| code.contains(n)) {
                hits.push(format!("{rel}:{line_no}: {}", code.trim()));
            }
        }
    }
    hits
}

/// `SIR-GATE-01`: No runtime/SIR crate may list `dfdl-hir` under `[dependencies]`.
#[test]
fn sir_gate_01_no_hir_prod_dependency() {
    let root = workspace_root();
    let crates = [
        "crates/dfdl-sir/Cargo.toml",
        "crates/dfdl-parser/Cargo.toml",
        "crates/dfdl-unparser/Cargo.toml",
        "crates/dfdl-validator/Cargo.toml",
        "crates/dfdl-expression/Cargo.toml",
    ];
    for rel in crates {
        let path = root.join(rel);
        let content = fs::read_to_string(&path).expect("read Cargo.toml");
        let mut in_prod_deps = false;
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_prod_deps = trimmed == "[dependencies]"
                    || (trimmed.starts_with("[target.") && trimmed.ends_with(".dependencies]"));
                continue;
            }
            if in_prod_deps {
                let key = trimmed.split('=').next().unwrap_or("").trim();
                assert_ne!(
                    key,
                    "dfdl-hir",
                    "{rel}:{} must not depend on dfdl-hir in production [dependencies]",
                    idx + 1
                );
            }
        }
    }
}

/// `SIR-GATE-02`: No `dfdl_hir` reference may appear in engine/SIR production source files.
#[test]
fn sir_gate_02_no_hir_references_in_engine_prod() {
    let hits = scan_prod_sources(
        &[
            "crates/dfdl-sir/src",
            "crates/dfdl-parser/src",
            "crates/dfdl-unparser/src",
            "crates/dfdl-validator/src",
            "crates/dfdl-expression/src",
        ],
        &["dfdl_hir"],
    );
    assert!(
        hits.is_empty(),
        "Found forbidden dfdl_hir references in production code:\n{}",
        hits.join("\n")
    );
}

/// `SIR-GATE-03`: Zero runtime `parse_expr(` calls in parser, unparser, and expression
/// navigation/function production code (`SIR-01`).
#[test]
fn sir_gate_03_no_runtime_parse_expr_in_engines() {
    let hits = scan_prod_sources(
        &[
            "crates/dfdl-parser/src",
            "crates/dfdl-unparser/src",
            "crates/dfdl-expression/src/navigation",
            "crates/dfdl-expression/src/functions",
        ],
        &["parse_expr("],
    );
    assert!(
        hits.is_empty(),
        "Found forbidden runtime parse_expr() calls in engine code:\n{}",
        hits.join("\n")
    );
}

/// `SIR-GATE-04`: Zero static calendar pattern recompilation in parser/unparser production code (`SIR-06`).
#[test]
fn sir_gate_04_no_static_calendar_recompilation_in_engines() {
    let hits = scan_prod_sources(
        &["crates/dfdl-parser/src", "crates/dfdl-unparser/src"],
        &[
            "CompiledCalendarPattern::compile(",
            "CompiledCalendarPattern::parse_lenient(",
        ],
    );
    assert!(
        hits.is_empty(),
        "Found forbidden calendar pattern recompilation in engine code:\n{}",
        hits.join("\n")
    );
}

/// `SIR-GATE-05`: Zero `term_property_introspection` reads in parser/unparser production code (`SIR-04`).
#[test]
fn sir_gate_05_no_property_introspection_in_engines() {
    let hits = scan_prod_sources(
        &["crates/dfdl-parser/src", "crates/dfdl-unparser/src"],
        &["term_property_introspection"],
    );
    assert!(
        hits.is_empty(),
        "Found forbidden term_property_introspection reads in engine code:\n{}",
        hits.join("\n")
    );
}

/// Builds a minimal valid single-element string `SemanticSchema` for negative invariant tests.
fn build_minimal_semantic_schema() -> dfdl_sir::semantic::SemanticSchema {
    let mut b = SchemaBuilder::new();
    let props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        ..Default::default()
    };
    let root = b
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            props,
        )
        .unwrap();
    b.set_root(root);
    b.build_semantic().unwrap()
}

/// `SIR-GATE-06`: `SemanticSchema::verify_self_invariants()` rejects deliberately corrupted SIR.
#[test]
fn sir_gate_06_incomplete_sir_rejected_by_verify_self_invariants() {
    let base = build_minimal_semantic_schema();
    assert!(base.verify_self_invariants().is_ok());

    // 1. Unparsed `CompiledExprEntry` without `deferred_error`.
    let mut bad_expr = base.clone();
    bad_expr.mutate_expr_inventory_for_test(|inv| {
        inv.push(CompiledExprEntry {
            id: ExprId(inv.len() as u32),
            owner: NodeId(0),
            origin: ExprOrigin::OutputValueCalc,
            ast: None,
            bound_op: None,
            deps: ExprDependencies::default(),
            parsed: false,
            needs_infoset_doc: true,
            deferred_error: None,
            ns_env: None,
            source_line: None,
        });
    });
    assert_eq!(
        bad_expr.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 2. `DelimiterKind::Dynamic` without a matching `CompiledExprEntry`.
    let mut bad_dyn = base.clone();
    bad_dyn.mutate_terms_for_test(|terms| {
        terms[0].as_mut().unwrap().framing.initiator = DelimiterKind::Dynamic;
    });
    assert_eq!(
        bad_dyn.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. `NilPlan` with inconsistent `expect_initiator` flag.
    let mut bad_nil = base.clone();
    bad_nil.mutate_nil_plans_for_test(|plans| {
        plans.push(NilPlan {
            nil_kind: NilKind::LiteralValue,
            nil_value_delimiter_policy: NilValueDelimiterPolicy::Both,
            expect_initiator: false,
            expect_terminator: true,
            spec: CompiledNilSpec::Absent,
            first_nil_alt_matches_empty: true,
            implicit_binary_nil_bytes: None,
            encoded_extras: None,
        });
    });
    assert_eq!(
        bad_nil.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 4. Explicit static `CalendarPlan` missing both `compiled_pattern` and `pattern_error`.
    let mut bad_cal = base.clone();
    bad_cal.mutate_calendars_for_test(|cals| {
        cals.push(CalendarPlan {
            binary_rep: BinaryCalendarRep::Packed,
            pattern_kind_explicit: true,
            check_policy: CalendarCheckPolicy::Strict,
            century_start: 53,
            first_day_of_week: CalendarFirstDayOfWeek::Sunday,
            days_in_first_week: 1,
            time_zone: None,
            compiled_time_zone: dfdl_sir::semantic::CompiledTimeZone::None,
            time_zone_raw: None,
            language: None,
            canonical_language: None,
            pattern_raw: Some(String::from("yyyyMMdd")),
            compiled_pattern: None,
            implicit_binary_pattern: None,
            pattern_error: None,
            pattern_validated_for_type: false,
            observe_dst: true,
            text_calendar_justification: TextJustification::Left,
            text_calendar_pad_character: None,
            calendar_pad_spec: None,
            compiled_calendar_pad: None,
            binary_epoch: None,
            compiled_binary_epoch: None,
            static_locale_tz_error: None,
            static_locale_tz_validated: false,
            bcd_layout: None,
        });
    });
    assert_eq!(
        bad_cal.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 5. `CompiledStaticDelimiter::active_escape_alts` containing `%ES;`.
    let mut bad_delim = base.clone();
    bad_delim.mutate_static_delims_for_test(|delims| {
        delims.push(CompiledStaticDelimiter {
            raw: Box::from(", %ES;"),
            is_empty: false,
            is_whitespace_only: false,
            can_match_empty: true,
            is_single_ascii_literal: false,
            unparse_first_alt: Box::from(","),
            unparse_has_nl: false,
            unparse_has_raw_byte: false,
            unparse_decoded_text: Some(Box::from(",")),
            active_escape_alts: Box::from([Box::from(","), Box::from("%ES;")]),
            parsed_alts: None,
        });
    });
    assert_eq!(
        bad_delim.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 6. `StopValueAlt` with `is_es: true` and non-empty `decoded_text`.
    let mut bad_stop = base.clone();
    bad_stop.mutate_extended_framing_for_test(|ext| {
        let ef = dfdl_sir::semantic::ExtendedFramingPlan {
            occurs_stop_value_plan: Some(Box::new(StopValuePlan {
                alternatives: Box::from([StopValueAlt {
                    token: Box::from("%ES;"),
                    is_es: true,
                    has_nl: false,
                    has_raw_byte: false,
                    decoded_text: Box::from("BAD"),
                    typed_value: None,
                }]),
                allows_empty_string: true,
            })),
            ..Default::default()
        };
        ext.push(ef);
    });
    assert_eq!(
        bad_stop.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// Behavioral regressions covering `SIR-01`..`SIR-07`.
#[test]
fn sir_01_to_07_behavioral_regressions() {
    // SIR-05: Pre-split `active_escape_alts` omits empty and `%ES;` alternatives.
    let sd = CompiledStaticDelimiter::compile("%ES; , ; %SP;");
    let alts: Vec<&str> = sd.active_escape_alts.iter().map(AsRef::as_ref).collect();
    assert_eq!(alts, vec![",", ";", "%SP;"]);

    // SIR-01: Malformed `choiceDispatchKey` literal produces a deferred SDE at runtime.
    {
        let mut b = SchemaBuilder::new();
        let branch = b
            .add_term_with_props(
                QName::local("br"),
                TermKind::Element(CompiledElement {
                    name: QName::local("br"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    choice_branch_key: Some("1".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut ch_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        };
        ch_props.choice_dispatch_key = Some("not_an_expr".into());
        let err = match b.add_term_with_props(
            QName::local("c"),
            TermKind::Choice(CompiledChoice {
                branches: vec![branch],
            }),
            ch_props,
        ) {
            Err(e) => e,
            Ok(ch) => {
                let root = b
                    .add_term_with_props(
                        QName::local("root"),
                        TermKind::Element(CompiledElement {
                            name: QName::local("root"),
                            type_ir: CompiledType::Complex(ch),
                            min_occurs: 1,
                            max_occurs: Some(1),
                            is_nillable: false,
                            default_value: None,
                        }),
                        ResolvedProperties {
                            representation: Representation::Text,
                            length_kind: LengthKind::Implicit,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                b.set_root(root);
                match b.build_semantic() {
                    Err(e) => e,
                    Ok(schema) => {
                        assert!(schema.verify_self_invariants().is_ok());
                        let mut br = BitReader::new(
                            SliceByteSource::new(b"abc"),
                            BitOrder::MostSignificantBitFirst,
                            ByteOrder::BigEndian,
                        );
                        ParserEngine::new(&schema, &mut br)
                            .parse_document()
                            .unwrap_err()
                    }
                }
            }
        };
        assert_eq!(
            err.class(),
            ErrorClass::SchemaDefinition(SdeKind::ExpressionSyntax)
        );
    }

    // SIR-02 + SIR-03 + SIR-04 + SIR-06 + SIR-07: Lowered SIR plans carry precompiled representations.
    {
        let mut b = SchemaBuilder::new();
        let mut stop_props = ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Delimited,
            occurs_count_kind: OccursCountKind::StopValue,
            fill_byte: b' ',
            fill_byte_defined: true,
            ..Default::default()
        };
        stop_props.ext_mut().occurs_stop_value = Some("END %ES;".into());
        stop_props.ext_mut().fill_byte_raw = Some("%SP;".into());
        stop_props.nil_kind = NilKind::LiteralValue;
        stop_props.nil_value_prop = Some(DfdlProp::Constant("NIL %ES;".into()));
        stop_props.nil_value_delimiter_policy = NilValueDelimiterPolicy::Both;
        stop_props.facets.min_exclusive = Some("0".into());

        let item = b
            .add_term_with_props(
                QName::local("item"),
                TermKind::Element(CompiledElement {
                    name: QName::local("item"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: true,
                    default_value: None,
                }),
                stop_props,
            )
            .unwrap();
        let mut cal_props = ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length: Some(4),
            length_units: LengthUnits::Bytes,
            ..Default::default()
        };
        cal_props.calendar = Some(Box::new(dfdl_hir::ir::CalendarProperties {
            binary_calendar_rep: BinaryCalendarRep::Bcd,
            calendar_pattern_kind_explicit: false,
            ..Default::default()
        }));
        let cal_elem = b
            .add_term_with_props(
                QName::local("dt"),
                TermKind::Element(CompiledElement {
                    name: QName::local("dt"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::Date),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                cal_props,
            )
            .unwrap();
        let seq = b
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![item, cal_elem],
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = b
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
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        b.set_root(root);
        let schema = b.build_semantic().unwrap();
        assert!(schema.verify_self_invariants().is_ok());

        // SIR-02: StopValuePlan pre-split and pre-decoded.
        let item_term = schema.semantic_term(item).unwrap();
        let svp = item_term
            .extended_framing(&schema)
            .and_then(|ef| ef.occurs_stop_value_plan.as_deref())
            .expect("StopValuePlan");
        assert_eq!(svp.alternatives.len(), 2);
        assert_eq!(svp.alternatives[0].decoded_text.as_ref(), "END");
        assert!(svp.alternatives[1].is_es);
        assert!(svp.alternatives[1].decoded_text.is_empty());

        // `dfdl:property('occursStopValue')` still returns the raw string via introspection pool.
        assert_eq!(
            schema
                .lookup_dfdl_property(item, "occursStopValue")
                .unwrap()
                .as_ref(),
            "END %ES;"
        );

        // SIR-03: Typed NilPlan with precomputed flags + raw introspection preservation.
        let np = item_term.nil_plan(&schema).expect("NilPlan");
        assert!(np.expect_initiator && np.expect_terminator);
        match &np.spec {
            CompiledNilSpec::LiteralValue(alts) => {
                assert_eq!(alts.len(), 2);
                assert_eq!(alts[0].decoded_text.as_deref(), Some("NIL"));
                assert!(alts[1].is_es);
            }
            other => panic!("expected LiteralValue NilPlan, got {other:?}"),
        }
        assert_eq!(
            schema
                .lookup_dfdl_property(item, "nilValue")
                .unwrap()
                .as_ref(),
            "NIL %ES;"
        );

        // SIR-04: FillByteSpec stores decoded char `' '` directly on FramingPlan (4-byte niche).
        assert_eq!(item_term.framing.fill_byte_spec, FillByteSpec::Char(' '));
        assert_eq!(item_term.framing.fill_byte, b' ');

        // SIR-06: Implicit binary calendar pattern is precompiled on CalendarPlan.
        let cal_plan = schema.term_calendar(cal_elem).expect("CalendarPlan");
        assert_eq!(
            cal_plan
                .implicit_binary_pattern
                .as_ref()
                .map(|c| c.raw.as_str()),
            Some("yyyyMMdd")
        );
        // Sanity check CompiledCalendarPattern::compile produces identical raw pattern.
        assert_eq!(
            CompiledCalendarPattern::compile("yyyyMMdd", Some(DfdlSimpleType::Date))
                .unwrap()
                .raw,
            "yyyyMMdd"
        );

        // SIR-07: Canonical `is_positive_integer()` accessor matches facet.
        assert!(item_term.is_positive_integer());
    }
}

/// Verifies P1–P5 architectural gates: `SemanticSchema` stays `<= 600` bytes via
/// `SemanticColdTables`, and neither `dfdl-sir` nor `dfdl-hir` depends on `dfdl-kernel`,
/// `icu_*`, or `jiff`.
#[test]
fn test_p1_p5_footprint_and_dependency_boundaries() {
    assert!(
        core::mem::size_of::<dfdl_sir::semantic::SemanticSchema>() <= 600,
        "SemanticSchema grew to {} bytes",
        core::mem::size_of::<dfdl_sir::semantic::SemanticSchema>()
    );
    for manifest_rel in ["../dfdl-sir/Cargo.toml", "../dfdl-hir/Cargo.toml"] {
        let manifest = std::fs::read_to_string(manifest_rel).expect("read Cargo.toml");
        for forbidden in ["dfdl-kernel", "icu_", "jiff"] {
            assert!(
                !manifest.contains(forbidden),
                "{manifest_rel} must not depend on {forbidden}"
            );
        }
    }
}

/// `SIR-GATE-09`: Verifies positive constant-expression & immutable-variable folding/promotion
/// alongside negative non-folding invariants (external, mutated, shadowed, predefined `$dfdl:*`,
/// cross-direction, and lazy error preservation per DFDL 1.0 §2.3/§7.6/§7.7/§18.5.3).
#[test]
fn sir_gate_09_const_expr_and_static_var_folding() {
    use dfdl_core::expr::parse_expr;
    use dfdl_core::expr::variables::VariableDirection;
    use dfdl_core::infoset::DfdlValue;
    use dfdl_sir::common::CompiledAssert;
    use dfdl_sir::semantic::{BoundExprOp, ChoiceParseDispatch, DynamicPropertyKey};
    use dfdl_sir::types::{DfdlPropExpr, FailureType, TestKind};

    let ns_fn = vec![
        (
            String::from("fn"),
            String::from("http://www.w3.org/2005/xpath-functions"),
        ),
        (
            String::from("dfdl"),
            String::from("http://www.ogf.org/dfdl/dfdl-1.0/"),
        ),
    ];

    // --- Positive case: immutable variable + pure constant expressions ---
    let mut sb = SchemaBuilder::new();
    sb.define_variable_full(
        QName::local("constLen"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(2)),
        VariableDirection::Both,
        false,
    );
    sb.define_variable_full(
        QName::local("extLen"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(4)),
        VariableDirection::Both,
        true,
    );
    sb.define_variable_full(
        QName::local("mutVar"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(3)),
        VariableDirection::Both,
        false,
    );
    sb.define_variable_full(
        QName::local("shadowVar"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(5)),
        VariableDirection::Both,
        false,
    );
    sb.define_variable_full(
        QName::local("parseOnlyVar"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(7)),
        VariableDirection::ParseOnly,
        false,
    );
    sb.define_variable_full(
        QName::local("unparseOnlyVar"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(9)),
        VariableDirection::UnparseOnly,
        false,
    );

    let folded_props = ResolvedProperties {
        in_scope_namespaces: ns_fn.clone(),
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length_units: LengthUnits::Bytes,
        length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
            raw: String::from("{ $constLen + 2 }"),
            ast: parse_expr("$constLen + 2").unwrap(),
        }))),
        encoding_prop: DfdlProp::Expression(Box::new(DfdlPropExpr {
            raw: String::from("{ 'UTF-8' }"),
            ast: parse_expr("'UTF-8'").unwrap(),
        })),
        byte_order_prop: DfdlProp::Expression(Box::new(DfdlPropExpr {
            raw: String::from("{ 'bigEndian' }"),
            ast: parse_expr("'bigEndian'").unwrap(),
        })),
        initiator_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
            raw: String::from("{ 'HDR:' }"),
            ast: parse_expr("'HDR:'").unwrap(),
        }))),
        occurs_count_kind: OccursCountKind::Expression,
        occurs_count_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
            raw: String::from("{ 1 + 1 }"),
            ast: parse_expr("1 + 1").unwrap(),
        }))),
        asserts: vec![CompiledAssert {
            test_kind: TestKind::Expression,
            test_expr: String::from("{ 1 eq 1 }"),
            test_ast: Some(parse_expr("1 eq 1").unwrap()),
            compiled_regex: None,
            message: None,
            failure_type: FailureType::ProcessingError,
        }],
        discriminator_test_kind: TestKind::Expression,
        discriminator: Some(String::from("{ fn:true() }")),
        discriminator_ast: Some(Box::new(parse_expr("fn:true()").unwrap())),
        ..Default::default()
    };
    let folded_id = sb
        .add_term_with_props(
            QName::local("folded"),
            TermKind::Element(CompiledElement {
                name: QName::local("folded"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: Some(4),
                is_nillable: false,
                default_value: None,
            }),
            folded_props,
        )
        .unwrap();

    // Choice with constant dispatch key selecting branch `"A"` + invalid encoding on untaken `"B"`.
    let br_a = sb
        .add_term_with_props(
            QName::local("brA"),
            TermKind::Element(CompiledElement {
                name: QName::local("brA"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                choice_branch_key: Some(String::from("A")),
                in_scope_namespaces: ns_fn.clone(),
                input_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ if (fn:false()) then fn:error() else 1 }"),
                    ast: parse_expr("if (fn:false()) then fn:error() else 1").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let br_b = sb
        .add_term_with_props(
            QName::local("brB"),
            TermKind::Element(CompiledElement {
                name: QName::local("brB"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                choice_branch_key: Some(String::from("B")),
                encoding_prop: DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ 'INVALID-ENC' }"),
                    ast: parse_expr("'INVALID-ENC'").unwrap(),
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let ch_id = sb
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![br_a, br_b],
            }),
            ResolvedProperties {
                choice_dispatch_key: Some(String::from("{ 'A' }")),
                choice_dispatch_key_ast: Some(Box::new(parse_expr("'A'").unwrap())),
                ..Default::default()
            },
        )
        .unwrap();

    // Negative non-folding terms: external, mutated, shadowed, predefined `$dfdl:*`, cross-direction.
    let ext_id = sb
        .add_term_with_props(
            QName::local("extElem"),
            TermKind::Element(CompiledElement {
                name: QName::local("extElem"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $extLen }"),
                    ast: parse_expr("$extLen").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let mut_id = sb
        .add_term_with_props(
            QName::local("mutElem"),
            TermKind::Element(CompiledElement {
                name: QName::local("mutElem"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                set_variables_compiled: vec![(
                    QName::local("mutVar"),
                    Some(parse_expr("10").unwrap()),
                    String::from("{ 10 }"),
                )],
                new_variable_instances_compiled: vec![(
                    QName::local("shadowVar"),
                    Some(parse_expr("20").unwrap()),
                    Some(String::from("{ 20 }")),
                )],
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $mutVar }"),
                    ast: parse_expr("$mutVar").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let shadow_id = sb
        .add_term_with_props(
            QName::local("shadowElem"),
            TermKind::Element(CompiledElement {
                name: QName::local("shadowElem"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                length_kind: LengthKind::Explicit,
                length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $shadowVar }"),
                    ast: parse_expr("$shadowVar").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let predef_id = sb
        .add_term_with_props(
            QName::local("predefElem"),
            TermKind::Element(CompiledElement {
                name: QName::local("predefElem"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                in_scope_namespaces: ns_fn.clone(),
                encoding_prop: DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $dfdl:encoding }"),
                    ast: parse_expr("$dfdl:encoding").unwrap(),
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let cross_ovc_id = sb
        .add_term_with_props(
            QName::local("crossOvc"),
            TermKind::Element(CompiledElement {
                name: QName::local("crossOvc"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $parseOnlyVar }"),
                    ast: parse_expr("$parseOnlyVar").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let cross_ivc_id = sb
        .add_term_with_props(
            QName::local("crossIvc"),
            TermKind::Element(CompiledElement {
                name: QName::local("crossIvc"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                input_value_calc_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $unparseOnlyVar }"),
                    ast: parse_expr("$unparseOnlyVar").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();

    let seq_id = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![
                    folded_id,
                    ch_id,
                    ext_id,
                    mut_id,
                    shadow_id,
                    predef_id,
                    cross_ovc_id,
                    cross_ivc_id,
                ],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root_id = sb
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
            ResolvedProperties::default(),
        )
        .unwrap();
    sb.set_root(root_id);

    // Must compile cleanly despite invalid encoding on untaken branch and `fn:error()` in dead branch.
    let schema = sb.build_semantic().expect("build_semantic must succeed");
    schema
        .verify_self_invariants()
        .expect("self invariants must hold");

    // Verify positive promotions.
    let folded_term = schema.semantic_term(folded_id).unwrap();
    assert_eq!(folded_term.framing.explicit_length, Some(4));
    assert!(!folded_term.framing.has_dynamic_length);
    assert_eq!(folded_term.framing.byte_order, ByteOrder::BigEndian);
    assert!(!folded_term.framing.has_dynamic_byte_order);
    assert!(!folded_term.framing.has_dynamic_encoding);
    assert!(matches!(
        folded_term.framing.initiator,
        DelimiterKind::Static(_)
    ));
    assert!(!folded_term
        .framing
        .dynamic_props
        .contains(DynamicPropertyKey::Encoding));
    assert!(!folded_term
        .framing
        .dynamic_props
        .contains(DynamicPropertyKey::ByteOrder));
    assert!(!folded_term
        .framing
        .dynamic_props
        .contains(DynamicPropertyKey::Initiator));
    assert_eq!(
        folded_term
            .occurrence()
            .and_then(|o| o.occurs_count_constant),
        Some(2)
    );
    let len_entry = schema
        .term_expr_entry(folded_id, ExprOrigin::Length)
        .unwrap();
    assert!(matches!(len_entry.bound_op, Some(BoundExprOp::Literal(_))));

    // Static outcomes on assert/discriminator.
    let stmt_plan = schema.statement_plan(folded_id).unwrap();
    assert!(stmt_plan
        .asserts
        .as_deref()
        .is_some_and(|list| list.iter().any(|a| a.static_outcome == Some(true))));
    assert_eq!(
        stmt_plan
            .discriminator
            .as_ref()
            .and_then(|d| d.static_outcome),
        Some(true)
    );

    // DFDL §18.5.3: `dfdl:property()` still returns authored `{ ... }` expression text.
    assert_eq!(
        schema
            .lookup_dfdl_property(folded_id, "initiator")
            .unwrap()
            .as_ref(),
        "{ 'HDR:' }"
    );
    assert_eq!(
        schema
            .lookup_dfdl_property(folded_id, "encoding")
            .unwrap()
            .as_ref(),
        "{ 'UTF-8' }"
    );
    assert_eq!(
        schema
            .lookup_dfdl_property(folded_id, "byteOrder")
            .unwrap()
            .as_ref(),
        "{ 'bigEndian' }"
    );

    // Choice dispatch key folded to branch `br_a`.
    let ch_plan = schema.choice_plan(ch_id).unwrap();
    assert!(matches!(
        ch_plan.parse_dispatch,
        ChoiceParseDispatch::Direct {
            static_branch: Some(b),
            ..
        } if b == br_a
    ));

    // Lazy untaken `if (fn:false()) then fn:error() else 1` folded cleanly to `Literal(1)`.
    let br_a_ivc = schema
        .term_expr_entry(br_a, ExprOrigin::InputValueCalc)
        .unwrap();
    assert!(matches!(br_a_ivc.bound_op, Some(BoundExprOp::Literal(_))));

    // Untaken invalid encoding stays dynamic rather than failing compilation eagerly.
    let br_b_term = schema.semantic_term(br_b).unwrap();
    assert!(br_b_term.framing.has_dynamic_encoding);

    // Verify negative non-folding invariants.
    for (id, origin, label) in [
        (ext_id, ExprOrigin::Length, "external variable"),
        (mut_id, ExprOrigin::Length, "setVariable-mutated variable"),
        (
            shadow_id,
            ExprOrigin::Length,
            "newVariableInstance-shadowed variable",
        ),
        (
            predef_id,
            ExprOrigin::DynamicProperty(DynamicPropertyKey::Encoding),
            "predefined $dfdl:encoding",
        ),
        (
            cross_ovc_id,
            ExprOrigin::OutputValueCalc,
            "ParseOnly variable in OVC",
        ),
        (
            cross_ivc_id,
            ExprOrigin::InputValueCalc,
            "UnparseOnly variable in IVC",
        ),
    ] {
        let entry = schema.term_expr_entry(id, origin).unwrap();
        assert!(
            !matches!(entry.bound_op, Some(BoundExprOp::Literal(_))),
            "{label} must NOT constant-fold to BoundExprOp::Literal"
        );
    }
}

/// `SIR-GATE-10`: Ensures parser and unparser production code uses typed `DynamicPropertyKey`
/// variants rather than raw string-keyed `ExprOrigin::DynamicProperty("...")` or
/// `ExprOrigin::EscapeScheme("...")`.
#[test]
fn sir_gate_10_no_string_keyed_dynamic_property_in_engines() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_prod_rs_files(&root.join("crates/dfdl-parser/src"), &mut files);
    collect_prod_rs_files(&root.join("crates/dfdl-unparser/src"), &mut files);
    assert!(!files.is_empty());

    let mut violations = Vec::new();
    for path in files {
        let src = fs::read_to_string(&path).expect("read source");
        for (line_no, code) in extract_prod_code_lines(&src) {
            if code.contains("DynamicProperty(\"") || code.contains("EscapeScheme(\"") {
                violations.push(format!("{}:{}: {}", path.display(), line_no, code.trim()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "SIR-GATE-10: string-keyed DynamicProperty/EscapeScheme found in engines:\n{}",
        violations.join("\n")
    );
}

/// `SIR-GATE-11`: Verifies differential parity between normal folded/pre-encoded execution
/// (`force_general_exec = false`) and unfolded AST/general execution (`force_general_exec = true`)
/// across parse, unparse, consumed bit counts, and error kinds.
#[test]
fn sir_gate_11_folded_vs_unfolded_differential_parity() {
    use dfdl_core::expr::parse_expr;
    use dfdl_core::io::{BitWriter, VecByteSink};
    use dfdl_sir::common::CompiledAssert;
    use dfdl_sir::types::{DfdlPropExpr, FailureType, TestKind};

    let ns_fn = vec![(
        String::from("fn"),
        String::from("http://www.w3.org/2005/xpath-functions"),
    )];

    let mut sb = SchemaBuilder::new();
    sb.define_variable(
        QName::local("itemWidth"),
        DfdlSimpleType::Int,
        Some(dfdl_core::infoset::DfdlValue::Int(2)),
    );
    let item_id = sb
        .add_term_with_props(
            QName::local("item"),
            TermKind::Element(CompiledElement {
                name: QName::local("item"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: Some(4),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                in_scope_namespaces: ns_fn.clone(),
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $itemWidth }"),
                    ast: parse_expr("$itemWidth").unwrap(),
                }))),
                encoding_prop: DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ 'UTF-8' }"),
                    ast: parse_expr("'UTF-8'").unwrap(),
                })),
                occurs_count_kind: OccursCountKind::Expression,
                occurs_count_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ 1 + 1 }"),
                    ast: parse_expr("1 + 1").unwrap(),
                }))),
                asserts: vec![CompiledAssert {
                    test_kind: TestKind::Expression,
                    test_expr: String::from("{ 1 eq 1 }"),
                    test_ast: Some(parse_expr("1 eq 1").unwrap()),
                    compiled_regex: None,
                    message: None,
                    failure_type: FailureType::ProcessingError,
                }],
                discriminator_test_kind: TestKind::Expression,
                discriminator: Some(String::from("{ fn:true() }")),
                discriminator_ast: Some(Box::new(parse_expr("fn:true()").unwrap())),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_id = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![item_id],
            }),
            ResolvedProperties {
                initiator_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ '[' }"),
                    ast: parse_expr("'['").unwrap(),
                }))),
                terminator_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ ']' }"),
                    ast: parse_expr("']'").unwrap(),
                }))),
                separator_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ ',' }"),
                    ast: parse_expr("','").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let root_id = sb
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
            ResolvedProperties::default(),
        )
        .unwrap();
    sb.set_root(root_id);
    let hir = sb.build().expect("build hir");
    let ref_sir = dfdl_hir::SemanticLowerer::lower_ref_with_options(
        &hir,
        dfdl_hir::LoweringOptions::reference(),
    )
    .expect("lower ref_sir");
    let opt_sir = dfdl_hir::SemanticLowerer::lower_ref_with_options(
        &hir,
        dfdl_hir::LoweringOptions::default(),
    )
    .expect("lower opt_sir");

    // Verify structural difference between reference SIR and optimized SIR so parity proves
    // the compiler optimizations actually ran.
    let ref_item = ref_sir.semantic_term(item_id).expect("ref item");
    let opt_item = opt_sir.semantic_term(item_id).expect("opt item");
    let ref_seq = ref_sir.semantic_term(seq_id).expect("ref seq");
    let opt_seq = opt_sir.semantic_term(seq_id).expect("opt seq");
    assert!(
        ref_item
            .framing
            .dynamic_props
            .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding),
        "ref_sir must keep Encoding dynamic"
    );
    assert!(
        !opt_item
            .framing
            .dynamic_props
            .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding),
        "opt_sir must promote Encoding"
    );
    for dk in [
        dfdl_sir::semantic::DynamicPropertyKey::Initiator,
        dfdl_sir::semantic::DynamicPropertyKey::Terminator,
        dfdl_sir::semantic::DynamicPropertyKey::Separator,
    ] {
        assert!(ref_seq.framing.dynamic_props.contains(dk));
        assert!(!opt_seq.framing.dynamic_props.contains(dk));
    }
    assert_eq!(
        ref_sir
            .occurrence_plan(item_id)
            .and_then(|o| o.occurs_count_constant),
        None
    );
    assert_eq!(
        opt_sir
            .occurrence_plan(item_id)
            .and_then(|o| o.occurs_count_constant),
        Some(2)
    );
    assert_eq!(
        ref_sir
            .statement_plan(item_id)
            .and_then(|s| s.asserts.as_deref())
            .and_then(|a| a.first())
            .and_then(|a| a.static_outcome),
        None
    );
    assert_eq!(
        opt_sir
            .statement_plan(item_id)
            .and_then(|s| s.asserts.as_deref())
            .and_then(|a| a.first())
            .and_then(|a| a.static_outcome),
        Some(true)
    );
    // `dfdl:property()` introspection must retain schema-authored `{ ... }` text in both SIRs.
    assert_eq!(
        ref_sir
            .lookup_dfdl_property(item_id, "encoding")
            .ok()
            .as_deref(),
        Some("{ 'UTF-8' }")
    );
    assert_eq!(
        opt_sir
            .lookup_dfdl_property(item_id, "encoding")
            .ok()
            .as_deref(),
        Some("{ 'UTF-8' }")
    );

    let input = b"[aa,bb]";
    let bad_input = b"[aa,b";
    let cells = [
        ("A_ref_general", &ref_sir, true),
        ("B_ref_specialized", &ref_sir, false),
        ("C_opt_general", &opt_sir, true),
        ("D_opt_specialized", &opt_sir, false),
    ];
    let mut baseline_doc = None;
    let mut baseline_bits = None;
    let mut baseline_bytes = None;
    let mut baseline_err = None;
    for (label, sir, force_gen) in cells {
        let mut r = BitReader::new(
            SliceByteSource::new(input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(sir, &mut r)
            .with_force_general_exec(force_gen)
            .parse_document()
            .unwrap_or_else(|e| panic!("{label} parse failed: {e}"));
        let bits = r.position().0;
        assert_eq!(bits, 56, "{label} expected 56 bits consumed");

        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::UnparserEngine::new(sir, &mut w)
            .with_force_general_exec(force_gen)
            .unparse_document(&doc)
            .unwrap_or_else(|e| panic!("{label} unparse failed: {e}"));
        w.flush().expect("flush");
        let bytes = w.into_sink().into_vec();
        assert_eq!(bytes.as_slice(), input, "{label} unparse mismatch");

        let mut br = BitReader::new(
            SliceByteSource::new(bad_input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let err = ParserEngine::new(sir, &mut br)
            .with_force_general_exec(force_gen)
            .parse_document()
            .unwrap_err();
        let err_sig = (err.kind, br.position().0);

        match (
            &baseline_doc,
            &baseline_bits,
            &baseline_bytes,
            &baseline_err,
        ) {
            (Some(d), Some(b), Some(by), Some(es)) => {
                assert_eq!(&doc, d, "{label} infoset mismatch vs A");
                assert_eq!(&bits, b, "{label} consumed bits mismatch vs A");
                assert_eq!(&bytes, by, "{label} unparse bytes mismatch vs A");
                assert_eq!(&err_sig, es, "{label} (error_kind, bit_pos) mismatch vs A");
            }
            _ => {
                baseline_doc = Some(doc);
                baseline_bits = Some(bits);
                baseline_bytes = Some(bytes);
                baseline_err = Some(err_sig);
            }
        }
    }
}

/// `S8`: Extended 2×2 compiler × engine parity checks verifying non-folding of external,
/// mutated (`setVariable`), and shadowed (`newVariableInstance`) variables, lazy SDE
/// preservation on untaken choice branches, and `dfdl:property()` parity across A/B/C/D.
#[test]
fn sir_gate_11_s8_non_foldable_vars_lazy_branch_and_introspection() {
    use dfdl_core::expr::parse_expr;
    use dfdl_core::expr::variables::VariableDirection;
    use dfdl_core::infoset::DfdlValue;
    use dfdl_hir::ir::CompiledChoice;
    use dfdl_sir::semantic::BoundExprOp;
    use dfdl_sir::types::DfdlPropExpr;

    // 1. External, mutated (`setVariable`), and shadowed (`newVariableInstance`) variables must
    //    never constant-fold even in `opt_sir`.
    let mut sb = SchemaBuilder::new();
    sb.define_variable_full(
        QName::local("extLen"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(2)),
        VariableDirection::Both,
        true,
    );
    sb.define_variable(
        QName::local("mutLen"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(2)),
    );
    sb.define_variable(
        QName::local("shadLen"),
        DfdlSimpleType::Int,
        Some(DfdlValue::Int(2)),
    );
    let e_ext = sb
        .add_term_with_props(
            QName::local("eExt"),
            TermKind::Element(CompiledElement {
                name: QName::local("eExt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                set_variables_compiled: vec![(
                    QName::local("mutLen"),
                    Some(parse_expr("3").unwrap()),
                    String::from("{ 3 }"),
                )],
                length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $extLen }"),
                    ast: parse_expr("$extLen").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let e_mut = sb
        .add_term_with_props(
            QName::local("eMut"),
            TermKind::Element(CompiledElement {
                name: QName::local("eMut"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $mutLen }"),
                    ast: parse_expr("$mutLen").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let e_shad = sb
        .add_term_with_props(
            QName::local("eShad"),
            TermKind::Element(CompiledElement {
                name: QName::local("eShad"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                new_variable_instances_compiled: vec![(
                    QName::local("shadLen"),
                    Some(parse_expr("1").unwrap()),
                    Some(String::from("{ 1 }")),
                )],
                length_prop: Some(DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ $shadLen }"),
                    ast: parse_expr("$shadLen").unwrap(),
                }))),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_id = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![e_ext, e_mut, e_shad],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    // Choice where branch 1 is always taken and branch 2 carries an invalid constant encoding
    // expression (must stay lazy per DFDL §2.3 in both ref and opt SIR).
    let good_branch = sb
        .add_term_with_props(
            QName::local("good"),
            TermKind::Element(CompiledElement {
                name: QName::local("good"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                choice_branch_key: Some(String::from("ok")),
                ..Default::default()
            },
        )
        .unwrap();
    let bad_branch = sb
        .add_term_with_props(
            QName::local("bad"),
            TermKind::Element(CompiledElement {
                name: QName::local("bad"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                choice_branch_key: Some(String::from("bad")),
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Bytes,
                length: Some(1),
                encoding_prop: DfdlProp::Expression(Box::new(DfdlPropExpr {
                    raw: String::from("{ 'NO-SUCH-ENC' }"),
                    ast: parse_expr("'NO-SUCH-ENC'").unwrap(),
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let ch_id = sb
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![good_branch, bad_branch],
            }),
            ResolvedProperties {
                choice_dispatch_key: Some(String::from("{ 'ok' }")),
                choice_dispatch_key_ast: Some(Box::new(parse_expr("'ok'").unwrap())),
                ..Default::default()
            },
        )
        .unwrap();
    let root_id = sb
        .add_term_with_props(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(ch_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    sb.set_root(root_id);

    let hir = sb.build().expect("build s8 hir");
    let ref_sir = dfdl_hir::SemanticLowerer::lower_ref_with_options(
        &hir,
        dfdl_hir::LoweringOptions::reference(),
    )
    .expect("lower ref_sir");
    let opt_sir = dfdl_hir::SemanticLowerer::lower_ref_with_options(
        &hir,
        dfdl_hir::LoweringOptions::default(),
    )
    .expect("lower opt_sir");

    // External/mutated/shadowed variable length expressions must NOT fold to Literal in opt_sir.
    for (name, tid) in [("extLen", e_ext), ("mutLen", e_mut), ("shadLen", e_shad)] {
        let len_eid = opt_sir
            .expr_plan(tid)
            .and_then(|ep| ep.length_expr)
            .expect("len expr id");
        let entry = opt_sir.expr_entry(len_eid).expect("len expr entry");
        assert!(
            !matches!(entry.bound_op, Some(BoundExprOp::Literal(_))),
            "{name} length must not constant-fold"
        );
    }
    // Untaken invalid encoding branch stays dynamic in both SIRs.
    assert!(opt_sir
        .semantic_term(bad_branch)
        .expect("bad branch")
        .framing
        .dynamic_props
        .contains(dfdl_sir::semantic::DynamicPropertyKey::Encoding));
    // Choice dispatch key folded to static_branch in opt_sir only.
    assert_eq!(
        ref_sir
            .choice_plan(ch_id)
            .and_then(|c| match c.parse_dispatch {
                dfdl_sir::semantic::choice::ChoiceParseDispatch::Direct {
                    static_branch, ..
                } => {
                    static_branch
                }
                _ => None,
            }),
        None
    );
    assert_eq!(
        opt_sir
            .choice_plan(ch_id)
            .and_then(|c| match c.parse_dispatch {
                dfdl_sir::semantic::choice::ChoiceParseDispatch::Direct {
                    static_branch, ..
                } => {
                    static_branch
                }
                _ => None,
            }),
        Some(good_branch)
    );

    // Run 2×2 matrix on `aabbcc` (eExt=2, eMut=3 after setVariable, eShad=1 after NVI).
    let input = b"aabbcc";
    let mut ref_doc = None;
    for (label, sir, force_gen) in [
        ("A_ref_general", &ref_sir, true),
        ("B_ref_specialized", &ref_sir, false),
        ("C_opt_general", &opt_sir, true),
        ("D_opt_specialized", &opt_sir, false),
    ] {
        let mut r = BitReader::new(
            SliceByteSource::new(input),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc = ParserEngine::new(sir, &mut r)
            .with_force_general_exec(force_gen)
            .parse_document()
            .unwrap_or_else(|e| panic!("{label} failed: {e}"));
        assert_eq!(r.position().0, 48, "{label} bits mismatch");
        if let Some(ref prev) = ref_doc {
            assert_eq!(&doc, prev, "{label} infoset mismatch");
        } else {
            ref_doc = Some(doc);
        }
    }
}

/// `R01`: Static text `xs:boolean` skips dynamic override validation (1,000 occurrences),
/// preserves lazy pre-payload SDE on untaken choice branches, and keeps dynamic `{ ... }`
/// boolean reps evaluated at runtime.
#[test]
fn r01_static_text_boolean_1000_occurs_lazy_sde_and_dynamic() {
    use dfdl_core::expr::parse_expr;
    use dfdl_sir::types::{DfdlPropExpr, TextPadKind, TextTrimKind};

    // 1. Static text boolean array: 1,000 occurrences must agree across ref/opt × general/spec.
    let mut sb = SchemaBuilder::new();
    let b_id = sb
        .add_term_with_props(
            QName::local("flag"),
            TermKind::Element(CompiledElement {
                name: QName::local("flag"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                min_occurs: 1000,
                max_occurs: Some(1000),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(1),
                text_pad_kind: TextPadKind::None,
                text_trim_kind: TextTrimKind::None,
                boolean: Some(Box::new(dfdl_hir::ir::BooleanProperties {
                    text_boolean_true_rep_prop: Some(DfdlProp::constant(String::from("1"))),
                    text_boolean_false_rep_prop: Some(DfdlProp::constant(String::from("0"))),
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_id = sb
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![b_id],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let root_id = sb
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
            ResolvedProperties::default(),
        )
        .unwrap();
    sb.set_root(root_id);
    let hir = sb.build().expect("build bool hir");
    let ref_sir = dfdl_hir::SemanticLowerer::lower_ref_with_options(
        &hir,
        dfdl_hir::LoweringOptions::reference(),
    )
    .expect("ref bool sir");
    let opt_sir = dfdl_hir::SemanticLowerer::lower_ref_with_options(
        &hir,
        dfdl_hir::LoweringOptions::default(),
    )
    .expect("opt bool sir");
    assert!(opt_sir
        .semantic_term(b_id)
        .and_then(|t| t.text_format(&opt_sir))
        .and_then(|tf| tf.static_extras.as_deref())
        .is_some_and(|e| e.static_bool_rep_validated && e.static_bool_rep_error.is_none()));
    assert!(!ref_sir
        .semantic_term(b_id)
        .and_then(|t| t.text_format(&ref_sir))
        .and_then(|tf| tf.static_extras.as_deref())
        .is_some_and(|e| e.static_bool_rep_validated));

    let data: Vec<u8> = (0..1000)
        .map(|i| if i % 2 == 0 { b'1' } else { b'0' })
        .collect();
    let mut ref_doc = None;
    for (label, sir, force_gen, expected_revals) in [
        ("A_ref_gen", &ref_sir, true, 1000),
        ("B_ref_spec", &ref_sir, false, 1000),
        ("C_opt_gen", &opt_sir, true, 1000),
        ("D_opt_spec", &opt_sir, false, 0),
    ] {
        let mut r = BitReader::new(
            SliceByteSource::new(&data),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut parser = ParserEngine::new(sir, &mut r).with_force_general_exec(force_gen);
        let doc = parser
            .parse_document()
            .unwrap_or_else(|e| panic!("{label} failed: {e}"));
        let revals = parser.runtime_bool_revalidations();
        drop(parser);
        assert_eq!(r.position().0, 8000, "{label} bit count");
        assert_eq!(
            revals, expected_revals,
            "{label} runtime_bool_revalidations mismatch"
        );
        if let Some(ref prev) = ref_doc {
            assert_eq!(&doc, prev, "{label} infoset mismatch");
        } else {
            ref_doc = Some(doc);
        }
    }

    // 1b. Static invalid text boolean (equal-length mismatch) raises deferred SDE lazily at bit 0,
    //     and does NOT fail when placed on an untaken choice branch.
    let mut sb_bad = SchemaBuilder::new();
    let bad_bool_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length_units: LengthUnits::Characters,
        length: Some(4),
        text_pad_kind: TextPadKind::None,
        text_trim_kind: TextTrimKind::None,
        boolean: Some(Box::new(dfdl_hir::ir::BooleanProperties {
            text_boolean_true_rep_prop: Some(DfdlProp::constant(String::from("true"))),
            text_boolean_false_rep_prop: Some(DfdlProp::constant(String::from("no"))),
            ..Default::default()
        })),
        ..Default::default()
    };
    let bad_bool_root = sb_bad
        .add_term_with_props(
            QName::local("badFlag"),
            TermKind::Element(CompiledElement {
                name: QName::local("badFlag"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            bad_bool_props,
        )
        .unwrap();
    sb_bad.set_root(bad_bool_root);
    let bad_bool_sir = sb_bad.build_semantic().expect("lazy compile must succeed");
    let mut r_bad = BitReader::new(
        SliceByteSource::new(b"true"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let bad_err = ParserEngine::new(&bad_bool_sir, &mut r_bad)
        .parse_document()
        .unwrap_err();
    assert_eq!(bad_err.kind, DFDLErrorKind::SchemaDefinition);
    assert_eq!(
        r_bad.position().0,
        0,
        "error must occur before reading payload"
    );

    // 2. T1: Genuinely dynamic text boolean backed by external variables across 2 sessions
    //    on the SAME compiled SIR (`Y`/`N` then `T`/`F`).
    use dfdl_core::expr::variables::VariableDirection;
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_core::io::{BitWriter, VecByteSink};

    let mut sb_dyn = SchemaBuilder::new();
    sb_dyn.define_variable_full(
        QName::local("trueTok"),
        DfdlSimpleType::String,
        Some(DfdlValue::String(String::from("Y"))),
        VariableDirection::Both,
        true,
    );
    sb_dyn.define_variable_full(
        QName::local("falseTok"),
        DfdlSimpleType::String,
        Some(DfdlValue::String(String::from("N"))),
        VariableDirection::Both,
        true,
    );
    let dyn_b = sb_dyn
        .add_term_with_props(
            QName::local("flag"),
            TermKind::Element(CompiledElement {
                name: QName::local("flag"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Boolean),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Explicit,
                length_units: LengthUnits::Characters,
                length: Some(1),
                text_pad_kind: TextPadKind::None,
                text_trim_kind: TextTrimKind::None,
                boolean: Some(Box::new(dfdl_hir::ir::BooleanProperties {
                    text_boolean_true_rep_prop: Some(DfdlProp::Expression(Box::new(
                        DfdlPropExpr {
                            raw: String::from("{ $trueTok }"),
                            ast: parse_expr("$trueTok").unwrap(),
                        },
                    ))),
                    text_boolean_false_rep_prop: Some(DfdlProp::Expression(Box::new(
                        DfdlPropExpr {
                            raw: String::from("{ $falseTok }"),
                            ast: parse_expr("$falseTok").unwrap(),
                        },
                    ))),
                    ..Default::default()
                })),
                ..Default::default()
            },
        )
        .unwrap();
    sb_dyn.set_root(dyn_b);
    let dyn_sir = sb_dyn.build_semantic().expect("dyn bool sir");
    let dyn_mask = dyn_sir
        .semantic_term(dyn_b)
        .expect("dyn bool term")
        .framing
        .dynamic_props;
    assert!(dyn_mask.contains(dfdl_sir::semantic::DynamicPropertyKey::TextBooleanTrueRep));
    assert!(dyn_mask.contains(dfdl_sir::semantic::DynamicPropertyKey::TextBooleanFalseRep));

    // Session 1: Y/N -> b"Y" parses as true.
    let mut r_s1 = BitReader::new(
        SliceByteSource::new(b"Y"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p_s1 = ParserEngine::new(&dyn_sir, &mut r_s1);
    p_s1.set_external_variable("trueTok", "Y").unwrap();
    p_s1.set_external_variable("falseTok", "N").unwrap();
    let doc_s1 = p_s1.parse_document().expect("session 1 parse");
    assert_eq!(p_s1.runtime_bool_revalidations(), 1);
    assert_eq!(
        doc_s1.root.as_ref().and_then(|e| match &e.state {
            ElementState::Value(v) => Some(v),
            _ => None,
        }),
        Some(&DfdlValue::Boolean(true))
    );

    // Session 2 on SAME SIR: T/F -> stale b"Y" rejected, b"T" parses as true, unparse emits b"T".
    let mut r_s2_stale = BitReader::new(
        SliceByteSource::new(b"Y"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p_s2_stale = ParserEngine::new(&dyn_sir, &mut r_s2_stale);
    p_s2_stale.set_external_variable("trueTok", "T").unwrap();
    p_s2_stale.set_external_variable("falseTok", "F").unwrap();
    assert_eq!(
        p_s2_stale.parse_document().unwrap_err().kind,
        DFDLErrorKind::Parse
    );

    let mut r_s2 = BitReader::new(
        SliceByteSource::new(b"T"),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut p_s2 = ParserEngine::new(&dyn_sir, &mut r_s2);
    p_s2.set_external_variable("trueTok", "T").unwrap();
    p_s2.set_external_variable("falseTok", "F").unwrap();
    let doc_s2 = p_s2.parse_document().expect("session 2 parse");
    assert_eq!(
        doc_s2.root.as_ref().and_then(|e| match &e.state {
            ElementState::Value(v) => Some(v),
            _ => None,
        }),
        Some(&DfdlValue::Boolean(true))
    );

    let mut w_s2 = BitWriter::new(
        VecByteSink::new(),
        BitOrder::MostSignificantBitFirst,
        ByteOrder::BigEndian,
    );
    let mut u_s2 = dfdl_unparser::UnparserEngine::new(&dyn_sir, &mut w_s2);
    u_s2.set_external_variable("trueTok", "T").unwrap();
    u_s2.set_external_variable("falseTok", "F").unwrap();
    u_s2.unparse_document(&InfosetDocument::with_root(InfosetElement::simple(
        QName::local("flag"),
        ElementState::Value(DfdlValue::Boolean(true)),
    )))
    .expect("session 2 unparse");
    w_s2.flush().expect("flush");
    assert_eq!(w_s2.into_sink().into_vec().as_slice(), b"T");
}

/// `R04` + `R05`: Binary calendar `binarySeconds` unparse reuses `CompiledBinaryEpoch::tz_offset_minutes`
/// and resolves geographic `America/New_York` DST at the value's effective civil date/time.
#[test]
fn r04_r05_binary_calendar_epoch_offset_and_iana_dst() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_core::io::{BitWriter, VecByteSink};

    let build_and_unparse =
        |epoch: &str, tz: &str, observe_dst: bool, value: &str| -> (i32, Option<i32>) {
            let mut sb = SchemaBuilder::new();
            let cal_props = dfdl_hir::ir::CalendarProperties {
                binary_calendar_rep: BinaryCalendarRep::BinarySeconds,
                binary_calendar_epoch: Some(String::from(epoch)),
                calendar_time_zone_prop: (!tz.is_empty())
                    .then(|| DfdlProp::constant(String::from(tz))),
                calendar_observe_dst: observe_dst,
                ..Default::default()
            };
            let e_id = sb
                .add_term_with_props(
                    QName::local("ts"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("ts"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::DateTime),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        byte_order: ByteOrder::BigEndian,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bytes,
                        length: Some(4),
                        calendar: Some(Box::new(cal_props)),
                        ..Default::default()
                    },
                )
                .unwrap();
            sb.set_root(e_id);
            let sir = sb.build_semantic().expect("cal sir");
            let epoch_off = sir
                .term_calendar(e_id)
                .and_then(|c| c.compiled_binary_epoch.as_ref())
                .and_then(|r| r.as_ref().ok())
                .and_then(|e| e.tz_offset_minutes);

            let doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local("ts"),
                ElementState::Value(DfdlValue::DateTime(String::from(value).into())),
            ));
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            dfdl_unparser::UnparserEngine::new(&sir, &mut w)
                .unparse_document(&doc)
                .expect("binarySeconds unparse");
            w.flush().expect("flush");
            let bytes = w.into_sink().into_vec();
            let secs = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            (secs, epoch_off)
        };

    // R04: unzoned vs UTC epoch tz_offset_minutes distinction + pre-1970 negative seconds.
    let (pre_epoch, utc_off) =
        build_and_unparse("1970-01-01T00:00:00Z", "", true, "1969-12-31T23:59:50Z");
    assert_eq!(utc_off, Some(0));
    assert_eq!(pre_epoch, -10);
    let (unzoned_same, unzoned_off) =
        build_and_unparse("1970-01-01T00:00:00", "", true, "1970-01-01T00:00:42");
    assert_eq!(unzoned_off, None);
    assert_eq!(unzoned_same, 42);
    let (fixed_off_secs, fixed_epoch_off) = build_and_unparse(
        "1970-01-01T05:30:00+05:30",
        "",
        true,
        "1970-01-01T00:00:00Z",
    );
    assert_eq!(fixed_epoch_off, Some(330));
    assert_eq!(fixed_off_secs, 0);

    // R05: America/New_York DST yes (EDT -04:00 in July, EST -05:00 in Jan) vs DST no (-05:00 always).
    let summer_base =
        build_and_unparse("1970-01-01T00:00:00Z", "UTC", true, "2023-07-15T12:00:00Z").0;
    let summer_dst_yes = build_and_unparse(
        "1970-01-01T00:00:00Z",
        "America/New_York",
        true,
        "2023-07-15T12:00:00",
    )
    .0;
    let summer_dst_no = build_and_unparse(
        "1970-01-01T00:00:00Z",
        "America/New_York",
        false,
        "2023-07-15T12:00:00",
    )
    .0;
    assert_eq!(summer_dst_yes - summer_base, 4 * 3600);
    assert_eq!(summer_dst_no - summer_base, 5 * 3600);

    let winter_base =
        build_and_unparse("1970-01-01T00:00:00Z", "UTC", true, "2023-01-15T12:00:00Z").0;
    let winter_dst_yes = build_and_unparse(
        "1970-01-01T00:00:00Z",
        "America/New_York",
        true,
        "2023-01-15T12:00:00",
    )
    .0;
    assert_eq!(winter_dst_yes - winter_base, 5 * 3600);

    // Explicit value timezone overrides calendarTimeZone.
    let explicit_override = build_and_unparse(
        "1970-01-01T00:00:00Z",
        "America/New_York",
        true,
        "2023-07-15T12:00:00Z",
    )
    .0;
    assert_eq!(explicit_override, summer_base);

    // T3: parse AND unparse roundtrip with epoch `1970-01-01T05:30:00+05:30` for 0, -1, +1.
    let build_cal_sir = |epoch: &str, tz: &str, observe_dst: bool| {
        let mut sb = SchemaBuilder::new();
        let e_id = sb
            .add_term_with_props(
                QName::local("ts"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ts"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::DateTime),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    byte_order: ByteOrder::BigEndian,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(4),
                    calendar: Some(Box::new(dfdl_hir::ir::CalendarProperties {
                        binary_calendar_rep: BinaryCalendarRep::BinarySeconds,
                        binary_calendar_epoch: Some(String::from(epoch)),
                        calendar_time_zone_prop: (!tz.is_empty())
                            .then(|| DfdlProp::constant(String::from(tz))),
                        calendar_observe_dst: observe_dst,
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(e_id);
        sb.build_semantic().expect("cal sir")
    };
    let t3_sir = build_cal_sir("1970-01-01T05:30:00+05:30", "UTC", true);
    for raw_sec in [-1i32, 0i32, 1i32] {
        let bytes = raw_sec.to_be_bytes();
        let mut r = BitReader::new(
            SliceByteSource::new(&bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let parsed = ParserEngine::new(&t3_sir, &mut r)
            .parse_document()
            .expect("t3 parse");
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::UnparserEngine::new(&t3_sir, &mut w)
            .unparse_document(&parsed)
            .expect("t3 unparse");
        w.flush().expect("flush");
        assert_eq!(w.into_sink().into_vec().as_slice(), bytes.as_slice());
    }

    // R05 DST transitions: spring-forward gap and fall-back fold in America/New_York
    // must produce identical offsets under general and specialized execution.
    let ny_sir = build_cal_sir("1970-01-01T00:00:00Z", "America/New_York", true);
    let run_unparse = |sir: &dfdl_sir::semantic::SemanticSchema, val: &str, force_gen: bool| {
        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("ts"),
            ElementState::Value(DfdlValue::DateTime(String::from(val).into())),
        ));
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::UnparserEngine::new(sir, &mut w)
            .with_force_general_exec(force_gen)
            .unparse_document(&doc)
            .expect("dst unparse");
        w.flush().expect("flush");
        let b = w.into_sink().into_vec();
        i32::from_be_bytes([b[0], b[1], b[2], b[3]])
    };
    let utc_sir = build_cal_sir("1970-01-01T00:00:00Z", "UTC", true);
    // Gap `2023-03-12T02:30:00` resolves laxly to post-gap EDT (-04:00 = +4h from UTC).
    let gap_gen = run_unparse(&ny_sir, "2023-03-12T02:30:00", true);
    let gap_spec = run_unparse(&ny_sir, "2023-03-12T02:30:00", false);
    let gap_utc = run_unparse(&utc_sir, "2023-03-12T02:30:00Z", false);
    assert_eq!(gap_gen, gap_spec);
    assert_eq!(gap_spec - gap_utc, 4 * 3600);
    // Fold `2023-11-05T01:30:00` selects earlier (pre-fold) EDT (-04:00 = +4h from UTC).
    let fold_gen = run_unparse(&ny_sir, "2023-11-05T01:30:00", true);
    let fold_spec = run_unparse(&ny_sir, "2023-11-05T01:30:00", false);
    let fold_utc = run_unparse(&utc_sir, "2023-11-05T01:30:00Z", false);
    assert_eq!(fold_gen, fold_spec);
    assert_eq!(fold_spec - fold_utc, 4 * 3600);
}

/// `T2` (`R03`): Verifies actual emitted bytes for `%NL;` separators under UTF-8 LF/CRLF,
/// UTF-16BE LF/CRLF, and a dynamic external `$nlVar` switching LF/CRLF on the same SIR.
#[test]
fn r03_t2_output_new_line_bytes_utf8_utf16_and_dynamic() {
    use dfdl_core::encoding::EncodingKind;
    use dfdl_core::expr::parse_expr;
    use dfdl_core::expr::variables::VariableDirection;
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_core::io::{BitWriter, VecByteSink};
    use dfdl_sir::types::DfdlPropExpr;

    let make_doc = || {
        let mut root = InfosetElement::complex(QName::local("root"));
        root.children.push(dfdl_core::infoset::InfosetNode::Element(
            InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::String(String::from("x"))),
            ),
        ));
        root.children.push(dfdl_core::infoset::InfosetNode::Element(
            InfosetElement::simple(
                QName::local("b"),
                ElementState::Value(DfdlValue::String(String::from("y"))),
            ),
        ));
        InfosetDocument::with_root(root)
    };
    let build_nl_sir = |enc: EncodingKind, nl_prop: DfdlProp<String>, dynamic_var: bool| {
        let mut sb = SchemaBuilder::new();
        if dynamic_var {
            sb.define_variable_full(
                QName::local("nlVar"),
                DfdlSimpleType::String,
                Some(DfdlValue::String(String::from("%LF;"))),
                VariableDirection::Both,
                true,
            );
        }
        let a_id = sb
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
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: enc,
                    encoding_prop: DfdlProp::constant(enc),
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Characters,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let b_id = sb
            .add_term_with_props(
                QName::local("b"),
                TermKind::Element(CompiledElement {
                    name: QName::local("b"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    encoding: enc,
                    encoding_prop: DfdlProp::constant(enc),
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Characters,
                    length: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut seq_props = ResolvedProperties {
            representation: Representation::Text,
            encoding: enc,
            encoding_prop: DfdlProp::constant(enc),
            separator_prop: Some(DfdlProp::constant(String::from("%NL;"))),
            ..Default::default()
        };
        seq_props.ext_mut().output_new_line_prop = Some(nl_prop);
        let seq_id = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![a_id, b_id],
                }),
                seq_props,
            )
            .unwrap();
        let root_id = sb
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
                ResolvedProperties::default(),
            )
            .unwrap();
        sb.set_root(root_id);
        sb.build_semantic().expect("nl sir")
    };
    let emit = |sir: &dfdl_sir::semantic::SemanticSchema, nl_var: Option<&str>| {
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let mut u = dfdl_unparser::UnparserEngine::new(sir, &mut w);
        if let Some(v) = nl_var {
            u.set_external_variable("nlVar", v).unwrap();
        }
        u.unparse_document(&make_doc()).expect("nl unparse");
        w.flush().expect("flush");
        w.into_sink().into_vec()
    };

    assert_eq!(
        emit(
            &build_nl_sir(
                EncodingKind::Utf8,
                DfdlProp::constant(String::from("%LF;")),
                false
            ),
            None
        ),
        b"x\ny"
    );
    assert_eq!(
        emit(
            &build_nl_sir(
                EncodingKind::Utf8,
                DfdlProp::constant(String::from("%CR;%LF;")),
                false
            ),
            None
        ),
        b"x\r\ny"
    );
    assert_eq!(
        emit(
            &build_nl_sir(
                EncodingKind::Utf16Be,
                DfdlProp::constant(String::from("%LF;")),
                false
            ),
            None
        ),
        &[0x00, b'x', 0x00, 0x0A, 0x00, b'y']
    );
    assert_eq!(
        emit(
            &build_nl_sir(
                EncodingKind::Utf16Be,
                DfdlProp::constant(String::from("%CR;%LF;")),
                false
            ),
            None
        ),
        &[0x00, b'x', 0x00, 0x0D, 0x00, 0x0A, 0x00, b'y']
    );

    let dyn_sir = build_nl_sir(
        EncodingKind::Utf8,
        DfdlProp::Expression(Box::new(DfdlPropExpr {
            raw: String::from("{ $nlVar }"),
            ast: parse_expr("$nlVar").unwrap(),
        })),
        true,
    );
    assert_eq!(emit(&dyn_sir, Some("%LF;")), b"x\ny");
    assert_eq!(emit(&dyn_sir, Some("%CR;%LF;")), b"x\r\ny");
}

/// `T5` (`R10`): Verifies identical parse/unparse for `%SP;` entity vs literal `' '`
/// and verbatim preservation of raw byte pad `%#r00;`.
#[test]
fn r10_t5_pad_entity_literal_and_raw_byte_roundtrip() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_core::io::{BitWriter, VecByteSink};
    use dfdl_sir::types::{TextJustification, TextPadKind, TextTrimKind};

    let roundtrip = |pad_char: &str, expected_bytes: &[u8]| {
        let mut sb = SchemaBuilder::new();
        let e_id = sb
            .add_term_with_props(
                QName::local("s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Explicit,
                    length_units: LengthUnits::Bytes,
                    length: Some(4),
                    text_pad_kind: TextPadKind::PadChar,
                    text_trim_kind: TextTrimKind::PadChar,
                    text_string_justification: TextJustification::Left,
                    text_pad_char: String::from(pad_char),
                    ..Default::default()
                },
            )
            .unwrap();
        sb.set_root(e_id);
        let sir = sb.build_semantic().expect("pad sir");

        let doc = InfosetDocument::with_root(InfosetElement::simple(
            QName::local("s"),
            ElementState::Value(DfdlValue::String(String::from("ab"))),
        ));
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::UnparserEngine::new(&sir, &mut w)
            .unparse_document(&doc)
            .expect("pad unparse");
        w.flush().expect("flush");
        let bytes = w.into_sink().into_vec();
        assert_eq!(bytes.as_slice(), expected_bytes, "pad '{pad_char}' unparse");

        let mut r = BitReader::new(
            SliceByteSource::new(expected_bytes),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let parsed = ParserEngine::new(&sir, &mut r)
            .parse_document()
            .expect("pad parse");
        assert_eq!(
            parsed.root.as_ref().and_then(|e| match &e.state {
                ElementState::Value(v) => Some(v),
                _ => None,
            }),
            Some(&DfdlValue::String(String::from("ab"))),
            "pad '{pad_char}' parse"
        );
    };

    roundtrip(" ", b"ab  ");
    roundtrip("%SP;", b"ab  ");
    roundtrip("%#r00;", b"ab\x00\x00");
}

/// `SIR-GATE-12` (`M01`): `schema_needs_tree_builder_for_sink` reads precomputed
/// `SchemaCapabilities::NEEDS_INFOSET_TREE` in O(1) without scanning `terms_iter()`.
#[test]
fn sir_gate_12_schema_needs_tree_builder_precomputed() {
    use dfdl_parser::schema_needs_tree_builder_for_sink;
    use dfdl_sir::semantic::SchemaCapabilities;

    let parser_lib = fs::read_to_string(workspace_root().join("crates/dfdl-parser/src/lib.rs"))
        .expect("read dfdl-parser/src/lib.rs");
    let fn_start = parser_lib
        .find("pub fn schema_needs_tree_builder_for_sink")
        .expect("schema_needs_tree_builder_for_sink fn");
    let fn_body = &parser_lib[fn_start..(fn_start + 300).min(parser_lib.len())];
    assert!(
        !fn_body.contains("terms_iter"),
        "schema_needs_tree_builder_for_sink must not scan terms_iter() at runtime"
    );

    // Expression-free schema without `occursStopValue` needs no tree builder.
    let mut sb_plain = SchemaBuilder::new();
    let p_id = sb_plain
        .add_term_with_props(
            QName::local("x"),
            TermKind::Element(CompiledElement {
                name: QName::local("x"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    sb_plain.set_root(p_id);
    let plain_sir = sb_plain.build_semantic().expect("plain sir");
    assert!(!plain_sir.capabilities().needs_infoset_tree());
    assert!(!schema_needs_tree_builder_for_sink(&plain_sir));
    assert!(plain_sir.verify_self_invariants().is_ok());

    // Schema with a parse-time infoset-reading expression requires the tree builder and invariant rejects cleared bit.
    let mut sb_expr = SchemaBuilder::new();
    let e_id = sb_expr
        .add_term_with_props(
            QName::local("v"),
            TermKind::Element(CompiledElement {
                name: QName::local("v"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                input_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ ../x }"),
                        ast: dfdl_core::expr::parse_expr("../x").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    sb_expr.set_root(e_id);
    let mut expr_sir = sb_expr.build_semantic().expect("expr sir");
    assert!(expr_sir.capabilities().needs_infoset_tree());
    assert!(schema_needs_tree_builder_for_sink(&expr_sir));
    expr_sir.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        expr_sir.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // Purely unparse-time `outputValueCalc` does NOT require an infoset tree during parsing.
    let mut sb_ovc = SchemaBuilder::new();
    let o_id = sb_ovc
        .add_term_with_props(
            QName::local("cnt"),
            TermKind::Element(CompiledElement {
                name: QName::local("cnt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ fn:count(../item) }"),
                        ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    sb_ovc.set_root(o_id);
    let ovc_sir = sb_ovc.build_semantic().expect("ovc sir");
    assert!(!ovc_sir.capabilities().needs_infoset_tree());
    assert!(!schema_needs_tree_builder_for_sink(&ovc_sir));
    assert!(ovc_sir.verify_self_invariants().is_ok());

    // Purely non-infoset `dfdlx:lookAhead` choice dispatch does NOT require an infoset tree.
    let mut sb_la = SchemaBuilder::new();
    let la_br = sb_la
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                choice_branch_key: Some(String::from("1")),
                ..Default::default()
            },
        )
        .unwrap();
    let la_ch = sb_la
        .add_term_with_props(
            QName::local("ch"),
            TermKind::Choice(CompiledChoice {
                branches: vec![la_br],
            }),
            ResolvedProperties {
                in_scope_namespaces: vec![(
                    String::from("dfdlx"),
                    String::from("http://www.ogf.org/dfdl/dfdl-1.0/extensions"),
                )],
                choice_dispatch_key: Some(String::from("{ dfdlx:lookAhead(0, 8) }")),
                choice_dispatch_key_ast: dfdl_core::expr::parse_expr("dfdlx:lookAhead(0, 8)")
                    .ok()
                    .map(Box::new),
                ..Default::default()
            },
        )
        .unwrap();
    let la_root = sb_la
        .add_term_with_props(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(la_ch),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    sb_la.set_root(la_root);
    let la_sir = sb_la.build_semantic().expect("la sir");
    assert!(!la_sir.capabilities().needs_infoset_tree());
    assert!(!schema_needs_tree_builder_for_sink(&la_sir));
    assert!(la_sir.verify_self_invariants().is_ok());

    // Schema with `occursStopValue` (no expressions) requires the tree builder.
    let mut sb_stop = SchemaBuilder::new();
    let mut stop_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::StopValue,
        ..Default::default()
    };
    stop_props.ext_mut().occurs_stop_value = Some(String::from("END %ES;"));
    let s_id = sb_stop
        .add_term_with_props(
            QName::local("item"),
            TermKind::Element(CompiledElement {
                name: QName::local("item"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: None,
                is_nillable: false,
                default_value: None,
            }),
            stop_props,
        )
        .unwrap();
    sb_stop.set_root(s_id);
    let stop_sir = sb_stop.build_semantic().expect("stop sir");
    assert!(stop_sir.capabilities().needs_infoset_tree());
    assert!(schema_needs_tree_builder_for_sink(&stop_sir));
    assert!(stop_sir.verify_self_invariants().is_ok());
}

#[test]
fn sir_gate_12b_unparse_path_and_ovc_reader_capabilities() {
    use dfdl_sir::semantic::SchemaCapabilities;

    // 1. Parse-only schema (no unparse expressions/statements) -> both false.
    let mut sb_plain = SchemaBuilder::new();
    let p_id = sb_plain
        .add_term_with_props(
            QName::local("v"),
            TermKind::Element(CompiledElement {
                name: QName::local("v"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    sb_plain.set_root(p_id);
    let plain_sir = sb_plain.build_semantic().expect("plain sir");
    assert!(!plain_sir.capabilities().needs_unparse_path());
    assert!(!plain_sir.capabilities().has_ovc_readers());
    assert!(plain_sir.verify_self_invariants().is_ok());

    // 2. OVC element `cnt` with no unparse reader referencing `cnt`.
    let mut sb_ovc = SchemaBuilder::new();
    let cnt_id = sb_ovc
        .add_term_with_props(
            QName::local("cnt"),
            TermKind::Element(CompiledElement {
                name: QName::local("cnt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ fn:count(../item) }"),
                        ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    sb_ovc.set_root(cnt_id);
    let mut ovc_sir = sb_ovc.build_semantic().expect("ovc sir");
    assert!(ovc_sir.capabilities().needs_unparse_path());
    assert!(!ovc_sir.capabilities().has_ovc_readers());
    assert!(ovc_sir.verify_self_invariants().is_ok());
    ovc_sir.set_capabilities_for_test(SchemaCapabilities::from_flags(false, false, false));
    assert_eq!(
        ovc_sir.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 3. OVC element `cnt` read by another unparse expression `hdr`.
    let mut sb_read = SchemaBuilder::new();
    let c_id = sb_read
        .add_term_with_props(
            QName::local("cnt"),
            TermKind::Element(CompiledElement {
                name: QName::local("cnt"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ fn:count(../item) }"),
                        ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    let h_id = sb_read
        .add_term_with_props(
            QName::local("hdr"),
            TermKind::Element(CompiledElement {
                name: QName::local("hdr"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ ../cnt }"),
                        ast: dfdl_core::expr::parse_expr("../cnt").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_id = sb_read
        .add_term_with_props(
            QName::local("seq"),
            TermKind::Sequence(dfdl_hir::ir::CompiledSequence {
                members: vec![c_id, h_id],
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    let r_id = sb_read
        .add_term_with_props(
            QName::local("r"),
            TermKind::Element(CompiledElement {
                name: QName::local("r"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties::default(),
        )
        .unwrap();
    sb_read.set_root(r_id);
    let mut read_sir = sb_read.build_semantic().expect("read sir");
    assert!(read_sir.capabilities().needs_unparse_path());
    assert!(read_sir.capabilities().has_ovc_readers());
    assert!(read_sir.verify_self_invariants().is_ok());
    read_sir.set_capabilities_for_test(read_sir.capabilities().with_has_ovc_readers(false));
    assert_eq!(
        read_sir.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );

    // 4. OVC element with a post-OVC `setVariable` reading `{ . }` requires `HAS_OVC_READERS`.
    let mut sb_self = SchemaBuilder::new();
    sb_self.define_variable(
        QName::local("captured"),
        DfdlSimpleType::UnsignedInt,
        Some(dfdl_core::infoset::value::DfdlValue::UnsignedInt(0)),
    );
    let self_id = sb_self
        .add_term_with_props(
            QName::local("a"),
            TermKind::Element(CompiledElement {
                name: QName::local("a"),
                type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                output_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ fn:count(../item) }"),
                        ast: dfdl_core::expr::parse_expr("fn:count(../item)").unwrap(),
                    },
                ))),
                set_variables_compiled: vec![(
                    QName::local("captured"),
                    None,
                    String::from("{ . }"),
                )],
                ..Default::default()
            },
        )
        .unwrap();
    sb_self.set_root(self_id);
    let mut self_sir = sb_self.build_semantic().expect("self-reading ovc sir");
    assert!(self_sir.capabilities().needs_unparse_path());
    assert!(self_sir.capabilities().has_ovc_readers());
    assert!(self_sir.verify_self_invariants().is_ok());
    self_sir.set_capabilities_for_test(self_sir.capabilities().with_has_ovc_readers(false));
    assert_eq!(
        self_sir.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// `SIR-GATE-13` (`M02`): Zero `.needs_infoset_doc()` / `.needs_full_current_path()` calls
/// remain in parser/unparser production code, and precomputed `CompiledExprEntry::needs_infoset_doc`
/// matches AST semantics and is checked by `verify_self_invariants()`.
#[test]
fn sir_gate_13_expr_context_needs_infoset_doc_compiled() {
    let hits = scan_prod_sources(
        &["crates/dfdl-parser/src", "crates/dfdl-unparser/src"],
        &[".needs_infoset_doc()", ".needs_full_current_path()"],
    );
    assert!(
        hits.is_empty(),
        "Found forbidden runtime AST context-predicate calls in engine prod code:\n{}",
        hits.join("\n")
    );

    let mut sb = SchemaBuilder::new();
    let lit_id = sb
        .add_term_with_props(
            QName::local("lit"),
            TermKind::Element(CompiledElement {
                name: QName::local("lit"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                input_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ 7 }"),
                        ast: dfdl_core::expr::parse_expr("7").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    let rel_id = sb
        .add_term_with_props(
            QName::local("rel"),
            TermKind::Element(CompiledElement {
                name: QName::local("rel"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                input_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                    dfdl_hir::DfdlPropExpr {
                        raw: String::from("{ ../lit + 1 }"),
                        ast: dfdl_core::expr::parse_expr("../lit + 1").unwrap(),
                    },
                ))),
                ..Default::default()
            },
        )
        .unwrap();
    let seq_id = sb
        .add_term(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![lit_id, rel_id],
            }),
        )
        .unwrap();
    let root_id = sb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb.set_root(root_id);
    let mut sir = sb.build_semantic().expect("m02 sir");
    assert!(sir.verify_self_invariants().is_ok());

    let lit_entry = sir
        .term_expr_entry(lit_id, ExprOrigin::InputValueCalc)
        .expect("lit entry");
    assert!(!lit_entry.needs_infoset_doc);
    let rel_entry = sir
        .term_expr_entry(rel_id, ExprOrigin::InputValueCalc)
        .expect("rel entry");
    assert!(rel_entry.needs_infoset_doc);

    // Clearing `needs_infoset_doc` on a relative-path expression must fail `verify_self_invariants`.
    sir.mutate_expr_inventory_for_test(|inv| {
        for e in inv.iter_mut() {
            if e.owner == rel_id && e.origin == ExprOrigin::InputValueCalc {
                e.needs_infoset_doc = false;
            }
        }
    });
    assert_eq!(
        sir.verify_self_invariants().unwrap_err().kind,
        DFDLErrorKind::InternalInvariant
    );
}

/// `SIR-GATE-14` (`M03`, `M05`, `M14`): Verifies `SequenceExecutionKind`, `CardinalityKind`
/// (including `maxOccurs = 0` -> `Prohibited` / `is_array == false`), and
/// `StopValuePlan::allows_empty_string` lowering and invariant checks.
#[test]
fn sir_gate_14_sequence_execution_kind_occurrence_cardinality_and_stop_value_es() {
    use dfdl_sir::semantic::{CardinalityKind, SemanticTermKind, SequenceExecutionKind};
    use dfdl_sir::types::SequenceKind;

    // 1. All 6 CardinalityKind variants.
    assert_eq!(
        CardinalityKind::from_bounds(0, Some(0)),
        CardinalityKind::Prohibited
    );
    assert!(!CardinalityKind::Prohibited.is_array());
    assert!(!CardinalityKind::Prohibited.is_scalar());
    assert!(CardinalityKind::Prohibited.is_prohibited());
    assert_eq!(
        CardinalityKind::from_bounds(1, Some(1)),
        CardinalityKind::RequiredScalar
    );
    assert!(CardinalityKind::RequiredScalar.is_scalar());
    assert_eq!(
        CardinalityKind::from_bounds(0, Some(1)),
        CardinalityKind::OptionalScalar
    );
    assert_eq!(
        CardinalityKind::from_bounds(3, Some(3)),
        CardinalityKind::FixedArray
    );
    assert!(CardinalityKind::FixedArray.is_array());
    assert_eq!(
        CardinalityKind::from_bounds(1, Some(4)),
        CardinalityKind::BoundedArray
    );
    assert!(CardinalityKind::BoundedArray.is_array());
    assert_eq!(
        CardinalityKind::from_bounds(0, None),
        CardinalityKind::UnboundedArray
    );
    assert!(CardinalityKind::UnboundedArray.is_array());

    // 2. All 5 SequenceExecutionKind variants + maxOccurs=0 parse/unparse parity.
    let mut sb = SchemaBuilder::new();
    let empty_seq = sb
        .add_term(
            QName::local("empty_seq"),
            TermKind::Sequence(CompiledSequence { members: vec![] }),
        )
        .unwrap();
    let unord_seq = sb
        .add_term_with_props(
            QName::local("unord_seq"),
            TermKind::Sequence(CompiledSequence { members: vec![] }),
            ResolvedProperties {
                sequence_kind: SequenceKind::Unordered,
                ..Default::default()
            },
        )
        .unwrap();
    let prohibited_elem = sb
        .add_term_with_props(
            QName::local("forbid"),
            TermKind::Element(CompiledElement {
                name: QName::local("forbid"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 0,
                max_occurs: Some(0),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    let mut float_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::StopValue,
        ..Default::default()
    };
    float_props.ext_mut().is_floating = true;
    float_props.ext_mut().occurs_stop_value = Some(String::from("STOP"));
    let f1 = sb
        .add_term_with_props(
            QName::local("f1"),
            TermKind::Element(CompiledElement {
                name: QName::local("f1"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: None,
                is_nillable: false,
                default_value: None,
            }),
            float_props,
        )
        .unwrap();
    let anchor = sb
        .add_term_with_props(
            QName::local("anchor"),
            TermKind::Element(CompiledElement {
                name: QName::local("anchor"),
                type_ir: CompiledType::Simple(DfdlSimpleType::Int),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
        )
        .unwrap();
    let all_float_seq = sb
        .add_term(
            QName::local("all_float_seq"),
            TermKind::Sequence(CompiledSequence { members: vec![f1] }),
        )
        .unwrap();
    let mixed_float_seq = sb
        .add_term(
            QName::local("mixed_float_seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![f1, anchor],
            }),
        )
        .unwrap();
    let ord_seq = sb
        .add_term(
            QName::local("ord_seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![
                    prohibited_elem,
                    empty_seq,
                    unord_seq,
                    all_float_seq,
                    mixed_float_seq,
                ],
            }),
        )
        .unwrap();
    let root_id = sb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(ord_seq),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb.set_root(root_id);
    let sir = sb.build_semantic().expect("s14 sir");
    assert!(sir.verify_self_invariants().is_ok());

    let seq_kind = |id: NodeId| match &sir.semantic_term(id).unwrap().kind {
        SemanticTermKind::Sequence(s) => s.execution_kind,
        other => panic!("expected sequence, got {other:?}"),
    };
    assert_eq!(seq_kind(empty_seq), SequenceExecutionKind::EmptyStatements);
    assert_eq!(seq_kind(unord_seq), SequenceExecutionKind::Unordered);
    assert_eq!(seq_kind(all_float_seq), SequenceExecutionKind::AllFloating);
    assert_eq!(
        seq_kind(mixed_float_seq),
        SequenceExecutionKind::MixedFloating
    );
    assert_eq!(seq_kind(ord_seq), SequenceExecutionKind::Ordered);

    let occ = sir
        .semantic_term(prohibited_elem)
        .unwrap()
        .occurrence()
        .unwrap();
    assert_eq!(occ.cardinality, CardinalityKind::Prohibited);
    assert!(!occ.is_array());
    assert!(!occ.is_scalar());

    let stop_plan = sir
        .semantic_term(f1)
        .unwrap()
        .extended_framing(&sir)
        .unwrap()
        .occurs_stop_value_plan
        .as_deref()
        .unwrap();
    assert!(!stop_plan.allows_empty_string);

    // 3. `allows_empty_string == true` for `%ES;` stop value.
    let mut sb_es = SchemaBuilder::new();
    let mut es_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Delimited,
        occurs_count_kind: OccursCountKind::StopValue,
        ..Default::default()
    };
    es_props.ext_mut().occurs_stop_value = Some(String::from("%ES;"));
    let es_id = sb_es
        .add_term_with_props(
            QName::local("es"),
            TermKind::Element(CompiledElement {
                name: QName::local("es"),
                type_ir: CompiledType::Simple(DfdlSimpleType::String),
                min_occurs: 0,
                max_occurs: None,
                is_nillable: false,
                default_value: None,
            }),
            es_props,
        )
        .unwrap();
    sb_es.set_root(es_id);
    let es_sir = sb_es.build_semantic().expect("es stop sir");
    assert!(es_sir.verify_self_invariants().is_ok());
    assert!(
        es_sir
            .semantic_term(es_id)
            .unwrap()
            .extended_framing(&es_sir)
            .unwrap()
            .occurs_stop_value_plan
            .as_deref()
            .unwrap()
            .allows_empty_string
    );

    // 4. Executable parse + unparse parity for `maxOccurs = 0` (`Prohibited`) alongside a sibling
    //    in both ordered and unordered sequences, plus executable `AllFloating` vs `MixedFloating`.
    {
        use dfdl_core::infoset::state::ElementState;
        use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        use dfdl_core::infoset::DfdlValue;
        use dfdl_core::io::{BitWriter, VecByteSink};

        for seq_k in [SequenceKind::Ordered, SequenceKind::Unordered] {
            let mut sb_p = SchemaBuilder::new();
            let forbid = sb_p
                .add_term_with_props(
                    QName::local("forbid"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("forbid"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 0,
                        max_occurs: Some(0),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Implicit,
                        ..Default::default()
                    },
                )
                .unwrap();
            let val = sb_p
                .add_term_with_props(
                    QName::local("val"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("val"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Implicit,
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = sb_p
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![forbid, val],
                    }),
                    ResolvedProperties {
                        sequence_kind: seq_k,
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = sb_p
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_p.set_root(root);
            let p_sir = sb_p.build_semantic().expect("prohibited sibling sir");
            assert!(p_sir.verify_self_invariants().is_ok());

            let forbid_occ = p_sir.semantic_term(forbid).unwrap().occurrence().unwrap();
            assert_eq!(forbid_occ.cardinality, CardinalityKind::Prohibited);
            assert!(!forbid_occ.is_array());

            // Parse `[0x2A]` -> only `val = 42` emitted, 0 occurrences of `forbid`.
            let mut r = BitReader::new(
                SliceByteSource::new(&[0x2Au8]),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let parsed = ParserEngine::new(&p_sir, &mut r)
                .parse_document()
                .expect("prohibited sibling parse");
            let children = &parsed.root.as_ref().unwrap().children;
            assert_eq!(children.len(), 1, "seq_kind={seq_k:?}");
            let InfosetNode::Element(ref c0) = children[0];
            assert_eq!(c0.name.local_name, "val");
            assert!(matches!(
                c0.state,
                ElementState::Value(DfdlValue::UnsignedByte(0x2A))
            ));

            // Unparse `{ root: { val: 42 } }` -> emits `[0x2A]` (0 bytes for `forbid`).
            let mut root_el = InfosetElement::complex(QName::local("root"));
            root_el
                .children
                .push(InfosetNode::Element(InfosetElement::simple(
                    QName::local("val"),
                    ElementState::Value(DfdlValue::UnsignedByte(0x2A)),
                )));
            let doc = InfosetDocument::with_root(root_el);
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            dfdl_unparser::UnparserEngine::new(&p_sir, &mut w)
                .unparse_document(&doc)
                .expect("prohibited sibling unparse");
            w.flush().expect("flush");
            assert_eq!(w.into_sink().into_vec(), vec![0x2Au8]);
        }

        // Executable `AllFloating` vs `MixedFloating` sequence parse.
        let build_float_seq_sir = |with_anchor: bool| {
            let mut sb_f = SchemaBuilder::new();
            let mut fp = ResolvedProperties {
                representation: Representation::Text,
                length_kind: LengthKind::Delimited,
                occurs_count_kind: OccursCountKind::Parsed,
                initiator_prop: Some(DfdlProp::Constant(String::from("F:"))),
                ..Default::default()
            };
            fp.ext_mut().is_floating = true;
            let f_el = sb_f
                .add_term_with_props(
                    QName::local("f"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("f"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::String),
                        min_occurs: 0,
                        max_occurs: None,
                        is_nillable: false,
                        default_value: None,
                    }),
                    fp,
                )
                .unwrap();
            let mut members = vec![f_el];
            if with_anchor {
                let a_el = sb_f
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
                        ResolvedProperties {
                            representation: Representation::Text,
                            length_kind: LengthKind::Delimited,
                            initiator_prop: Some(DfdlProp::Constant(String::from("A:"))),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                members.push(a_el);
            }
            let seq = sb_f
                .add_term_with_props(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence { members }),
                    ResolvedProperties {
                        representation: Representation::Text,
                        separator_prop: Some(DfdlProp::Constant(String::from(","))),
                        ..Default::default()
                    },
                )
                .unwrap();
            let root = sb_f
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_f.set_root(root);
            (sb_f.build_semantic().expect("float exec sir"), seq)
        };

        let (all_f_sir, all_f_seq) = build_float_seq_sir(false);
        assert!(all_f_sir.verify_self_invariants().is_ok());
        assert_eq!(
            match &all_f_sir.semantic_term(all_f_seq).unwrap().kind {
                SemanticTermKind::Sequence(s) => s.execution_kind,
                _ => panic!("expected sequence"),
            },
            SequenceExecutionKind::AllFloating
        );
        let mut r_all = BitReader::new(
            SliceByteSource::new(b"F:x,F:y"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_all = ParserEngine::new(&all_f_sir, &mut r_all)
            .parse_document()
            .expect("all floating parse");
        assert_eq!(doc_all.root.as_ref().unwrap().children.len(), 2);

        let (mix_f_sir, mix_f_seq) = build_float_seq_sir(true);
        assert!(mix_f_sir.verify_self_invariants().is_ok());
        assert_eq!(
            match &mix_f_sir.semantic_term(mix_f_seq).unwrap().kind {
                SemanticTermKind::Sequence(s) => s.execution_kind,
                _ => panic!("expected sequence"),
            },
            SequenceExecutionKind::MixedFloating
        );
        let mut r_mix = BitReader::new(
            SliceByteSource::new(b"F:x,A:z,F:y"),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        let doc_mix = ParserEngine::new(&mix_f_sir, &mut r_mix)
            .parse_document()
            .expect("mixed floating parse");
        let names: Vec<&str> = doc_mix
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .map(|InfosetNode::Element(c)| c.name.local_name.as_str())
            .collect();
        // Canonical schema order places floating `f` occurrences before anchored `a`.
        assert_eq!(names, vec!["f", "f", "a"]);
    }
}

/// `SIR-GATE-14b` (`M05` normative matrix, OGF GFD.240 §5.3.1 & §16.1):
/// Exhaustively verifies declared `CardinalityKind` vs. `occursCountKind` acquisition and
/// validation semantics (`fixed`, `implicit`, `parsed`, `expression`), `dfdl:occursIndex()`
/// inheritance/indexing, ordered & unordered sequences, parse & unparse, and infix separator
/// behavior (`anyEmpty` & `never`).
#[test]
fn sir_gate_14_m05_cardinality_and_occurs_count_kind_normative_matrix() {
    use dfdl_core::infoset::state::ElementState;
    use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
    use dfdl_core::infoset::DfdlValue;
    use dfdl_core::io::{BitWriter, VecByteSink};
    use dfdl_core::kernel::ValidationMode;
    use dfdl_sir::semantic::CardinalityKind;
    use dfdl_sir::types::{
        FailureType, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TestKind,
    };

    let parse_with_mode =
        |sir: &dfdl_sir::semantic::SemanticSchema, bytes: &[u8], mode: ValidationMode| {
            let mut r = BitReader::new(
                SliceByteSource::new(bytes),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng = ParserEngine::new(sir, &mut r);
            eng.set_validation_mode(mode);
            eng.parse_document_with_diagnostics()
        };

    let unparse_with_mode =
        |sir: &dfdl_sir::semantic::SemanticSchema, doc: &InfosetDocument, mode: ValidationMode| {
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            let mut eng = dfdl_unparser::UnparserEngine::new(sir, &mut w);
            eng.set_validation_mode(mode);
            let res = eng.unparse_document_with_diagnostics(doc);
            let _ = w.flush();
            let bytes = w.into_sink().into_vec();
            res.map(|(_, errs)| (bytes, errs))
        };

    // 1. Verify all 5 requested declared cardinality bounds.
    assert_eq!(
        CardinalityKind::from_bounds(0, Some(0)),
        CardinalityKind::Prohibited
    );
    assert_eq!(
        CardinalityKind::from_bounds(0, Some(1)),
        CardinalityKind::OptionalScalar
    );
    assert_eq!(
        CardinalityKind::from_bounds(1, Some(1)),
        CardinalityKind::RequiredScalar
    );
    assert_eq!(
        CardinalityKind::from_bounds(2, Some(2)),
        CardinalityKind::FixedArray
    );
    assert_eq!(
        CardinalityKind::from_bounds(0, None),
        CardinalityKind::UnboundedArray
    );

    // 2. `maxOccurs = 0` under `fixed` and `implicit`: 0 occurrences parsed/written;
    //    unparsing 1 present infoset child MUST fail with `DFDLErrorKind::Unparse`.
    for ock in [OccursCountKind::Fixed, OccursCountKind::Implicit] {
        let mut sb = SchemaBuilder::new();
        let z = sb
            .add_term_with_props(
                QName::local("z"),
                TermKind::Element(CompiledElement {
                    name: QName::local("z"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: Some(0),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    occurs_count_kind: ock,
                    ..Default::default()
                },
            )
            .unwrap();
        let a = sb
            .add_term_with_props(
                QName::local("a"),
                TermKind::Element(CompiledElement {
                    name: QName::local("a"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![z, a],
                }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sir = sb.build_semantic().expect("max0 fixed/implicit sir");
        assert!(sir.verify_self_invariants().is_ok());

        let (doc, errs) = parse_with_mode(&sir, &[0x77], ValidationMode::Full).unwrap();
        assert!(errs.is_empty(), "ock={ock:?}: {errs:?}");
        assert_eq!(doc.root.as_ref().unwrap().children.len(), 1);

        let mut ok_root = InfosetElement::complex(QName::local("root"));
        ok_root
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::UnsignedByte(0x77)),
            )));
        let (bytes, u_errs) = unparse_with_mode(
            &sir,
            &InfosetDocument::with_root(ok_root),
            ValidationMode::Full,
        )
        .unwrap();
        assert_eq!(bytes, vec![0x77]);
        assert!(u_errs.is_empty());

        let mut bad_root = InfosetElement::complex(QName::local("root"));
        bad_root
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("z"),
                ElementState::Value(DfdlValue::UnsignedByte(0x01)),
            )));
        bad_root
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("a"),
                ElementState::Value(DfdlValue::UnsignedByte(0x77)),
            )));
        let err = unparse_with_mode(
            &sir,
            &InfosetDocument::with_root(bad_root),
            ValidationMode::Off,
        )
        .unwrap_err();
        assert_eq!(err.kind, DFDLErrorKind::Unparse, "ock={ock:?}");
    }

    // 3. `maxOccurs = 0` under `parsed` (ordered & unordered):
    //    speculatively parses & unparses 2 occurrences with 0 errors when `ValidationMode::Off`,
    //    and records `ValidationError` when `ValidationMode::Full`.
    for seq_k in [SequenceKind::Ordered, SequenceKind::Unordered] {
        let mut sb = SchemaBuilder::new();
        let p = sb
            .add_term_with_props(
                QName::local("p"),
                TermKind::Element(CompiledElement {
                    name: QName::local("p"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(0),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Parsed,
                    initiator_prop: Some(DfdlProp::Constant(String::from("P:"))),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: vec![p] }),
                ResolvedProperties {
                    sequence_kind: seq_k,
                    representation: Representation::Text,
                    separator_prop: Some(DfdlProp::Constant(String::from(","))),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sir = sb.build_semantic().expect("max0 parsed sir");
        assert!(sir.verify_self_invariants().is_ok());

        let p_occ = sir.semantic_term(p).unwrap().occurrence().unwrap();
        assert_eq!(p_occ.cardinality, CardinalityKind::Prohibited);
        assert!(!p_occ.is_array());

        let (doc_off, errs_off) = parse_with_mode(&sir, b"P:x,P:y", ValidationMode::Off).unwrap();
        assert!(errs_off.is_empty(), "seq={seq_k:?} off: {errs_off:?}");
        assert_eq!(doc_off.root.as_ref().unwrap().children.len(), 2);

        let (doc_full, errs_full) =
            parse_with_mode(&sir, b"P:x,P:y", ValidationMode::Full).unwrap();
        assert_eq!(doc_full.root.as_ref().unwrap().children.len(), 2);
        assert!(
            errs_full
                .iter()
                .any(|e| e.kind == DFDLErrorKind::Validation),
            "seq={seq_k:?} expected ValidationError on maxOccurs=0 parsed: {errs_full:?}"
        );

        let (u_bytes_off, u_errs_off) =
            unparse_with_mode(&sir, &doc_off, ValidationMode::Off).unwrap();
        assert_eq!(u_bytes_off, b"P:x,P:y");
        assert!(u_errs_off.is_empty());

        let (u_bytes_full, u_errs_full) =
            unparse_with_mode(&sir, &doc_off, ValidationMode::Full).unwrap();
        assert_eq!(u_bytes_full, b"P:x,P:y");
        assert!(
            u_errs_full
                .iter()
                .any(|e| e.kind == DFDLErrorKind::Validation),
            "seq={seq_k:?} expected unparse ValidationError on maxOccurs=0 parsed: {u_errs_full:?}"
        );
    }

    // 4. `maxOccurs = 0` under `expression`: acquires `occursCount` (0 or 1);
    //    `occursCount=1` succeeds with `ValidationMode::Off` and reports `ValidationError` in `Full`.
    for occ_count_expr in ["0", "1"] {
        let mut sb = SchemaBuilder::new();
        let ex = sb
            .add_term_with_props(
                QName::local("ex"),
                TermKind::Element(CompiledElement {
                    name: QName::local("ex"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: Some(0),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    occurs_count_kind: OccursCountKind::Expression,
                    occurs_count_prop: Some(DfdlProp::Expression(Box::new(
                        dfdl_hir::DfdlPropExpr {
                            raw: format!("{{ {occ_count_expr} }}"),
                            ast: dfdl_core::expr::parse_expr(occ_count_expr).unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq = sb
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence { members: vec![ex] }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sir = sb.build_semantic().expect("max0 expr sir");
        assert!(sir.verify_self_invariants().is_ok());

        let input: &[u8] = if occ_count_expr == "1" { &[0x55] } else { &[] };
        let (doc_off, errs_off) = parse_with_mode(&sir, input, ValidationMode::Off).unwrap();
        assert!(errs_off.is_empty());
        assert_eq!(
            doc_off.root.as_ref().unwrap().children.len(),
            occ_count_expr.parse::<usize>().unwrap()
        );

        let (_, errs_full) = parse_with_mode(&sir, input, ValidationMode::Full).unwrap();
        if occ_count_expr == "1" {
            assert!(
                errs_full
                    .iter()
                    .any(|e| e.kind == DFDLErrorKind::Validation),
                "expected ValidationError for maxOccurs=0 with occursCount=1: {errs_full:?}"
            );
        } else {
            assert!(errs_full.is_empty());
        }
    }

    // 5. `dfdl:occursIndex()`:
    //    - `2..2` (`FixedArray`) and `0..unbounded` (`UnboundedArray`) produce 1-based 1, 2.
    //    - Inside array occurrence #2, `1..1` (`RequiredScalar`), `0..1` (`OptionalScalar`), and
    //      `0..0` (`Prohibited` under `expression` with `occursCount="{ 1 }"`) keep `occursIndex() == 2`.
    {
        let mut sb = SchemaBuilder::new();
        let make_idx_assert = |expected: &str| -> Vec<dfdl_sir::common::CompiledAssert> {
            let expr = format!("dfdl:occursIndex() eq {expected}");
            vec![dfdl_sir::common::CompiledAssert {
                test_kind: TestKind::Expression,
                test_expr: format!("{{ {expr} }}"),
                test_ast: Some(dfdl_core::expr::parse_expr(&expr).unwrap()),
                compiled_regex: None,
                message: None,
                failure_type: FailureType::ProcessingError,
            }]
        };
        let req_s = sb
            .add_term_with_props(
                QName::local("req_s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("req_s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    asserts: make_idx_assert("xs:unsignedByte(.)"),
                    ..Default::default()
                },
            )
            .unwrap();
        let opt_s = sb
            .add_term_with_props(
                QName::local("opt_s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("opt_s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    asserts: make_idx_assert("xs:unsignedByte(.)"),
                    ..Default::default()
                },
            )
            .unwrap();
        let proh_s = sb
            .add_term_with_props(
                QName::local("proh_s"),
                TermKind::Element(CompiledElement {
                    name: QName::local("proh_s"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: Some(0),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    occurs_count_kind: OccursCountKind::Expression,
                    occurs_count_prop: Some(DfdlProp::Expression(Box::new(
                        dfdl_hir::DfdlPropExpr {
                            raw: String::from("{ 1 }"),
                            ast: dfdl_core::expr::parse_expr("1").unwrap(),
                        },
                    ))),
                    asserts: make_idx_assert("xs:unsignedByte(.)"),
                    ..Default::default()
                },
            )
            .unwrap();
        let inner_seq = sb
            .add_term(
                QName::local("inner_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![req_s, opt_s, proh_s],
                }),
            )
            .unwrap();
        let fixed_arr = sb
            .add_term_with_props(
                QName::local("fixed_arr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("fixed_arr"),
                    type_ir: CompiledType::Complex(inner_seq),
                    min_occurs: 2,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    occurs_count_kind: OccursCountKind::Fixed,
                    ..Default::default()
                },
            )
            .unwrap();
        let unb_idx = sb
            .add_term_with_props(
                QName::local("unb_idx"),
                TermKind::Element(CompiledElement {
                    name: QName::local("unb_idx"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 0,
                    max_occurs: None,
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    occurs_count_kind: OccursCountKind::Parsed,
                    asserts: make_idx_assert("xs:unsignedByte(.)"),
                    ..Default::default()
                },
            )
            .unwrap();
        let outer_seq = sb
            .add_term(
                QName::local("outer_seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![fixed_arr, unb_idx],
                }),
            )
            .unwrap();
        let root = sb
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(outer_seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb.set_root(root);
        let sir = sb.build_semantic().expect("occursIndex sir");
        assert!(sir.verify_self_invariants().is_ok());

        let (doc, errs) =
            parse_with_mode(&sir, &[1, 1, 1, 2, 2, 2, 1, 2], ValidationMode::Off).unwrap();
        assert!(errs.is_empty());
        assert_eq!(doc.root.as_ref().unwrap().children.len(), 4);

        let mut sb_u = SchemaBuilder::new();
        let oi_ovc = sb_u
            .add_term_with_props(
                QName::local("oi"),
                TermKind::Element(CompiledElement {
                    name: QName::local("oi"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedByte),
                    min_occurs: 2,
                    max_occurs: Some(2),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    occurs_count_kind: OccursCountKind::Fixed,
                    output_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                        dfdl_hir::DfdlPropExpr {
                            raw: String::from("{ dfdl:occursIndex() }"),
                            ast: dfdl_core::expr::parse_expr("dfdl:occursIndex()").unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        let seq_u = sb_u
            .add_term(
                QName::local("seq_u"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![oi_ovc],
                }),
            )
            .unwrap();
        let root_u = sb_u
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq_u),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_u.set_root(root_u);
        let sir_u = sb_u.build_semantic().expect("unparse occursIndex sir");
        assert!(sir_u.verify_self_invariants().is_ok());
        let doc_u = InfosetDocument::with_root(InfosetElement::complex(QName::local("root")));
        let (bytes_u, errs_u) = unparse_with_mode(&sir_u, &doc_u, ValidationMode::Off).unwrap();
        assert_eq!(bytes_u, vec![1, 2]);
        assert!(errs_u.is_empty());
    }

    // 6. Separators (`infix` `,` with `separatorSuppressionPolicy="never"` and `"anyEmpty"`).
    {
        // 6a: `0..0` `parsed` with `never` and input `"A"` (0 occurrences of `p`).
        let mut sb_np = SchemaBuilder::new();
        let p = sb_np
            .add_term_with_props(
                QName::local("p"),
                TermKind::Element(CompiledElement {
                    name: QName::local("p"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(0),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Parsed,
                    initiator_prop: Some(DfdlProp::Constant(String::from("P:"))),
                    ..Default::default()
                },
            )
            .unwrap();
        let tail = sb_np
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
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
        let seq = sb_np
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![p, tail],
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    separator_prop: Some(DfdlProp::Constant(String::from(","))),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                    ..Default::default()
                },
            )
            .unwrap();
        let root = sb_np
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_np.set_root(root);
        let sir_np = sb_np.build_semantic().expect("0..0 parsed never sir");
        assert!(sir_np.verify_self_invariants().is_ok());
        let (doc_np, errs_np) = parse_with_mode(&sir_np, b"A", ValidationMode::Off).unwrap();
        assert!(errs_np.is_empty());
        assert_eq!(doc_np.root.as_ref().unwrap().children.len(), 1);

        // 6b: `0..1` `implicit` with `never` MUST still reject missing separator on input `"A"`.
        let mut sb_opt = SchemaBuilder::new();
        let o = sb_opt
            .add_term_with_props(
                QName::local("o"),
                TermKind::Element(CompiledElement {
                    name: QName::local("o"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Implicit,
                    initiator_prop: Some(DfdlProp::Constant(String::from("O:"))),
                    ..Default::default()
                },
            )
            .unwrap();
        let tail2 = sb_opt
            .add_term_with_props(
                QName::local("tail"),
                TermKind::Element(CompiledElement {
                    name: QName::local("tail"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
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
        let seq2 = sb_opt
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![o, tail2],
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    separator_prop: Some(DfdlProp::Constant(String::from(","))),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::Never,
                    ..Default::default()
                },
            )
            .unwrap();
        let root2 = sb_opt
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq2),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_opt.set_root(root2);
        let sir_opt = sb_opt.build_semantic().expect("0..1 implicit never sir");
        assert!(sir_opt.verify_self_invariants().is_ok());
        assert!(parse_with_mode(&sir_opt, b"A", ValidationMode::Off).is_err());

        // 6c: `0..0` `implicit` with `anyEmpty` emits/consumes 0 separators alongside siblings.
        let mut sb_imp = SchemaBuilder::new();
        let z = sb_imp
            .add_term_with_props(
                QName::local("z"),
                TermKind::Element(CompiledElement {
                    name: QName::local("z"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 0,
                    max_occurs: Some(0),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    length_kind: LengthKind::Delimited,
                    occurs_count_kind: OccursCountKind::Implicit,
                    ..Default::default()
                },
            )
            .unwrap();
        let s1 = sb_imp
            .add_term_with_props(
                QName::local("s1"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s1"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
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
        let s2 = sb_imp
            .add_term_with_props(
                QName::local("s2"),
                TermKind::Element(CompiledElement {
                    name: QName::local("s2"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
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
        let seq3 = sb_imp
            .add_term_with_props(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![s1, z, s2],
                }),
                ResolvedProperties {
                    representation: Representation::Text,
                    separator_prop: Some(DfdlProp::Constant(String::from(","))),
                    separator_position: SeparatorPosition::Infix,
                    separator_suppression_policy: SeparatorSuppressionPolicy::AnyEmpty,
                    ..Default::default()
                },
            )
            .unwrap();
        let root3 = sb_imp
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq3),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_imp.set_root(root3);
        let sir_imp = sb_imp.build_semantic().expect("0..0 implicit sep sir");
        assert!(sir_imp.verify_self_invariants().is_ok());
        let (doc_imp, errs_imp) = parse_with_mode(&sir_imp, b"a,b", ValidationMode::Full).unwrap();
        assert!(errs_imp.is_empty());
        assert_eq!(doc_imp.root.as_ref().unwrap().children.len(), 2);
        let (u_imp, u_errs_imp) =
            unparse_with_mode(&sir_imp, &doc_imp, ValidationMode::Full).unwrap();
        assert_eq!(u_imp, b"a,b");
        assert!(u_errs_imp.is_empty());
    }
}

/// `SIR-GATE-15` (`M06`/`M07`): Verifies centralized `implicit_binary_bit_width`,
/// `SemanticTerm::fixed_binary_bit_width`, and `TermAnalysis::static_length_flags`.
#[test]
fn sir_gate_15_physical_length_flags_and_fixed_binary_bit_width() {
    use dfdl_sir::semantic::{implicit_binary_bit_width, StaticLengthFlags};

    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Byte), Some(8));
    assert_eq!(
        implicit_binary_bit_width(DfdlSimpleType::UnsignedByte),
        Some(8)
    );
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Short), Some(16));
    assert_eq!(
        implicit_binary_bit_width(DfdlSimpleType::UnsignedShort),
        Some(16)
    );
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Boolean), Some(32));
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Int), Some(32));
    assert_eq!(
        implicit_binary_bit_width(DfdlSimpleType::UnsignedInt),
        Some(32)
    );
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Float), Some(32));
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Long), Some(64));
    assert_eq!(
        implicit_binary_bit_width(DfdlSimpleType::UnsignedLong),
        Some(64)
    );
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Double), Some(64));
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::Decimal), None);
    assert_eq!(implicit_binary_bit_width(DfdlSimpleType::String), None);

    let mut sb = SchemaBuilder::new();
    let add_elem =
        |sb: &mut SchemaBuilder, name: &str, st: DfdlSimpleType, props: ResolvedProperties| {
            sb.add_term_with_props(
                QName::local(name),
                TermKind::Element(CompiledElement {
                    name: QName::local(name),
                    type_ir: CompiledType::Simple(st),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                props,
            )
            .unwrap()
        };
    let bin_imp = add_elem(
        &mut sb,
        "bin_imp",
        DfdlSimpleType::Short,
        ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            ..Default::default()
        },
    );
    let bin_exp_bits = add_elem(
        &mut sb,
        "bin_exp_bits",
        DfdlSimpleType::UnsignedInt,
        ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Bits,
            length: Some(5),
            ..Default::default()
        },
    );
    let txt_chars = add_elem(
        &mut sb,
        "txt_chars",
        DfdlSimpleType::String,
        ResolvedProperties {
            representation: Representation::Text,
            length_kind: LengthKind::Explicit,
            length_units: LengthUnits::Characters,
            length: Some(4),
            ..Default::default()
        },
    );
    let mut num_pat_props = ResolvedProperties {
        representation: Representation::Text,
        length_kind: LengthKind::Explicit,
        length_units: LengthUnits::Bytes,
        length: Some(4),
        ..Default::default()
    };
    num_pat_props.text_number_extras_mut().text_number_pattern = Some(String::from("0000"));
    let txt_num_pat = add_elem(&mut sb, "txt_num_pat", DfdlSimpleType::Int, num_pat_props);
    let bin_delim = add_elem(
        &mut sb,
        "bin_delim",
        DfdlSimpleType::Int,
        ResolvedProperties {
            representation: Representation::Binary,
            length_kind: LengthKind::Implicit,
            initiator_prop: Some(DfdlProp::Constant(String::from("X"))),
            ..Default::default()
        },
    );
    let seq_id = sb
        .add_term(
            QName::local("seq"),
            TermKind::Sequence(CompiledSequence {
                members: vec![bin_imp, bin_exp_bits, txt_chars, txt_num_pat, bin_delim],
            }),
        )
        .unwrap();
    let root_id = sb
        .add_term(
            QName::local("root"),
            TermKind::Element(CompiledElement {
                name: QName::local("root"),
                type_ir: CompiledType::Complex(seq_id),
                min_occurs: 1,
                max_occurs: Some(1),
                is_nillable: false,
                default_value: None,
            }),
        )
        .unwrap();
    sb.set_root(root_id);
    let sir = sb.build_semantic().expect("s16 sir");
    assert!(sir.verify_self_invariants().is_ok());

    let t_imp = sir.semantic_term(bin_imp).unwrap();
    assert_eq!(t_imp.fixed_binary_bit_width(), Some(16));
    assert!(t_imp
        .analysis
        .static_length_flags
        .contains(StaticLengthFlags::IMPLICIT_VALUE_INDEPENDENT));

    let t_exp = sir.semantic_term(bin_exp_bits).unwrap();
    assert_eq!(t_exp.fixed_binary_bit_width(), Some(5));
    assert!(t_exp
        .analysis
        .static_length_flags
        .contains(StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_STATIC_ENC));

    let t_txt = sir.semantic_term(txt_chars).unwrap();
    assert_eq!(t_txt.fixed_binary_bit_width(), None);
    assert!(t_txt
        .analysis
        .static_length_flags
        .contains(StaticLengthFlags::EXPLICIT_VALUE_INDEPENDENT_IF_FIXED_CHAR_ENC));

    let t_pat = sir.semantic_term(txt_num_pat).unwrap();
    assert_eq!(t_pat.analysis.static_length_flags, StaticLengthFlags::NONE);

    let t_delim = sir.semantic_term(bin_delim).unwrap();
    assert_eq!(t_delim.fixed_binary_bit_width(), None);
    assert!(!t_delim
        .analysis
        .static_length_flags
        .is_fixed_binary_reservable());

    // Executable unparse check: compare `fixed_binary_bit_width()` against actual bits written.
    {
        use dfdl_core::infoset::state::ElementState;
        use dfdl_core::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};
        use dfdl_core::infoset::DfdlValue;
        use dfdl_core::io::{BitWriter, VecByteSink};

        let check_bits = |name: &str,
                          st: DfdlSimpleType,
                          props: ResolvedProperties,
                          val: DfdlValue,
                          expected_bits: usize| {
            let mut sb_b = SchemaBuilder::new();
            let id = sb_b
                .add_term_with_props(
                    QName::local(name),
                    TermKind::Element(CompiledElement {
                        name: QName::local(name),
                        type_ir: CompiledType::Simple(st),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    props,
                )
                .unwrap();
            sb_b.set_root(id);
            let b_sir = sb_b.build_semantic().expect("bit width sir");
            assert!(b_sir.verify_self_invariants().is_ok());
            assert_eq!(
                b_sir.semantic_term(id).unwrap().fixed_binary_bit_width(),
                Some(expected_bits)
            );
            let doc = InfosetDocument::with_root(InfosetElement::simple(
                QName::local(name),
                ElementState::Value(val),
            ));
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            dfdl_unparser::UnparserEngine::new(&b_sir, &mut w)
                .unparse_document(&doc)
                .expect("unparse fixed bits");
            assert_eq!(w.position().0, expected_bits, "field '{name}' bits written");
        };

        check_bits(
            "s16",
            DfdlSimpleType::Short,
            ResolvedProperties {
                representation: Representation::Binary,
                length_kind: LengthKind::Implicit,
                ..Default::default()
            },
            DfdlValue::Short(0x1234),
            16,
        );
        // Verify non-byte-aligned `u5` (5 bits) packs directly beside `u3` (3 bits) = 8 bits total
        // (document completion pads a standalone 5-bit root to the next byte boundary).
        {
            let mut sb_pack = SchemaBuilder::new();
            let u5 = sb_pack
                .add_term_with_props(
                    QName::local("u5"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("u5"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length: Some(5),
                        alignment: 1,
                        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
                        ..Default::default()
                    },
                )
                .unwrap();
            let u3 = sb_pack
                .add_term_with_props(
                    QName::local("u3"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("u3"),
                        type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedInt),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                    ResolvedProperties {
                        representation: Representation::Binary,
                        length_kind: LengthKind::Explicit,
                        length_units: LengthUnits::Bits,
                        length: Some(3),
                        alignment: 1,
                        alignment_units: dfdl_sir::types::AlignmentUnits::Bits,
                        ..Default::default()
                    },
                )
                .unwrap();
            let seq = sb_pack
                .add_term(
                    QName::local("seq"),
                    TermKind::Sequence(CompiledSequence {
                        members: vec![u5, u3],
                    }),
                )
                .unwrap();
            let root = sb_pack
                .add_term(
                    QName::local("root"),
                    TermKind::Element(CompiledElement {
                        name: QName::local("root"),
                        type_ir: CompiledType::Complex(seq),
                        min_occurs: 1,
                        max_occurs: Some(1),
                        is_nillable: false,
                        default_value: None,
                    }),
                )
                .unwrap();
            sb_pack.set_root(root);
            let p_sir = sb_pack.build_semantic().expect("u5+u3 sir");
            assert!(p_sir.verify_self_invariants().is_ok());
            assert_eq!(
                p_sir.semantic_term(u5).unwrap().fixed_binary_bit_width(),
                Some(5)
            );
            assert_eq!(
                p_sir.semantic_term(u3).unwrap().fixed_binary_bit_width(),
                Some(3)
            );
            let mut root_el = InfosetElement::complex(QName::local("root"));
            root_el
                .children
                .push(InfosetNode::Element(InfosetElement::simple(
                    QName::local("u5"),
                    ElementState::Value(DfdlValue::UnsignedInt(0x15)),
                )));
            root_el
                .children
                .push(InfosetNode::Element(InfosetElement::simple(
                    QName::local("u3"),
                    ElementState::Value(DfdlValue::UnsignedInt(0x05)),
                )));
            let doc = InfosetDocument::with_root(root_el);
            let mut w = BitWriter::new(
                VecByteSink::new(),
                BitOrder::MostSignificantBitFirst,
                ByteOrder::BigEndian,
            );
            dfdl_unparser::UnparserEngine::new(&p_sir, &mut w)
                .unparse_document(&doc)
                .expect("unparse u5+u3");
            assert_eq!(w.position().0, 8);
            w.flush().expect("flush");
            assert_eq!(w.into_sink().into_vec(), vec![(0x15u8 << 3) | 0x05u8]);
        }

        // OVC forward-reference measurement test exercising `has_value_independent_bit_width`
        // through `StaticLengthFlags` (`hdr` = `dfdl:contentLength(../payload, 'bytes')`).
        let mut sb_ovc = SchemaBuilder::new();
        let hdr = sb_ovc
            .add_term_with_props(
                QName::local("hdr"),
                TermKind::Element(CompiledElement {
                    name: QName::local("hdr"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::UnsignedShort),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
                ResolvedProperties {
                    representation: Representation::Binary,
                    length_kind: LengthKind::Implicit,
                    output_value_calc_prop: Some(DfdlProp::Expression(Box::new(
                        dfdl_hir::DfdlPropExpr {
                            raw: String::from("{ dfdl:contentLength(../payload, 'bytes') }"),
                            ast: dfdl_core::expr::parse_expr(
                                "dfdl:contentLength(../payload, 'bytes')",
                            )
                            .unwrap(),
                        },
                    ))),
                    ..Default::default()
                },
            )
            .unwrap();
        let payload = sb_ovc
            .add_term_with_props(
                QName::local("payload"),
                TermKind::Element(CompiledElement {
                    name: QName::local("payload"),
                    type_ir: CompiledType::Simple(DfdlSimpleType::String),
                    min_occurs: 1,
                    max_occurs: Some(1),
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
        let seq = sb_ovc
            .add_term(
                QName::local("seq"),
                TermKind::Sequence(CompiledSequence {
                    members: vec![hdr, payload],
                }),
            )
            .unwrap();
        let root = sb_ovc
            .add_term(
                QName::local("root"),
                TermKind::Element(CompiledElement {
                    name: QName::local("root"),
                    type_ir: CompiledType::Complex(seq),
                    min_occurs: 1,
                    max_occurs: Some(1),
                    is_nillable: false,
                    default_value: None,
                }),
            )
            .unwrap();
        sb_ovc.set_root(root);
        let ovc_sir = sb_ovc.build_semantic().expect("ovc measure sir");
        assert!(ovc_sir.verify_self_invariants().is_ok());
        assert!(ovc_sir
            .semantic_term(hdr)
            .unwrap()
            .analysis
            .static_length_flags
            .contains(StaticLengthFlags::IMPLICIT_VALUE_INDEPENDENT));

        let mut root_el = InfosetElement::complex(QName::local("root"));
        root_el
            .children
            .push(InfosetNode::Element(InfosetElement::simple(
                QName::local("payload"),
                ElementState::Value(DfdlValue::String(String::from("hello"))),
            )));
        let doc = InfosetDocument::with_root(root_el);
        let mut w = BitWriter::new(
            VecByteSink::new(),
            BitOrder::MostSignificantBitFirst,
            ByteOrder::BigEndian,
        );
        dfdl_unparser::UnparserEngine::new(&ovc_sir, &mut w)
            .unparse_document(&doc)
            .expect("ovc forward unparse");
        w.flush().expect("flush");
        assert_eq!(w.into_sink().into_vec(), b"\x00\x05hello");
    }
}

/// `SIR-GATE-20`: Pins 64-bit struct size budgets for hot SIR metadata types so future
/// compilation migrations cannot silently bloat per-term memory on embedded targets.
#[test]
#[cfg(target_pointer_width = "64")]
fn sir_gate_20_sir_struct_size_budgets() {
    use core::mem::size_of;
    use dfdl_sir::semantic::{
        CardinalityKind, CompiledExprEntry, FramingPlan, OccurrencePlan, SchemaCapabilities,
        SemanticTerm, SequenceExecutionKind, SequenceMemberPlan, SequencePlan, StaticLengthFlags,
        StopValuePlan, TermAnalysis,
    };

    eprintln!(
        "SIR sizes (64-bit): SchemaCapabilities={} TermAnalysis={} OccurrencePlan={} SequencePlan={} SequenceMemberPlan={} FramingPlan={} StopValuePlan={} CompiledExprEntry={} SemanticTerm={}",
        size_of::<SchemaCapabilities>(),
        size_of::<TermAnalysis>(),
        size_of::<OccurrencePlan>(),
        size_of::<SequencePlan>(),
        size_of::<SequenceMemberPlan>(),
        size_of::<FramingPlan>(),
        size_of::<StopValuePlan>(),
        size_of::<CompiledExprEntry>(),
        size_of::<SemanticTerm>(),
    );
    assert_eq!(size_of::<SchemaCapabilities>(), 2);
    assert_eq!(size_of::<SequenceExecutionKind>(), 1);
    assert_eq!(size_of::<CardinalityKind>(), 1);
    assert_eq!(size_of::<StaticLengthFlags>(), 1);
    assert!(
        size_of::<TermAnalysis>() <= 56,
        "TermAnalysis grew to {} B",
        size_of::<TermAnalysis>()
    );
    assert!(
        size_of::<OccurrencePlan>() <= 56,
        "OccurrencePlan grew to {} B",
        size_of::<OccurrencePlan>()
    );
    assert!(
        size_of::<SequencePlan>() <= 112,
        "SequencePlan grew to {} B",
        size_of::<SequencePlan>()
    );
    assert!(
        size_of::<SequenceMemberPlan>() <= 32,
        "SequenceMemberPlan grew to {} B",
        size_of::<SequenceMemberPlan>()
    );
    assert!(
        size_of::<FramingPlan>() <= 144,
        "FramingPlan grew to {} B",
        size_of::<FramingPlan>()
    );
    assert!(
        size_of::<StopValuePlan>() <= 24,
        "StopValuePlan grew to {} B",
        size_of::<StopValuePlan>()
    );
    assert!(
        size_of::<CompiledExprEntry>() <= 216,
        "CompiledExprEntry grew to {} B",
        size_of::<CompiledExprEntry>()
    );
    assert!(
        size_of::<SemanticTerm>() <= 424,
        "SemanticTerm grew to {} B",
        size_of::<SemanticTerm>()
    );
}
