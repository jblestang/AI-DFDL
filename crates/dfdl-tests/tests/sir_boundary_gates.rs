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
            time_zone_raw: None,
            language: None,
            pattern_raw: Some(String::from("yyyyMMdd")),
            compiled_pattern: None,
            implicit_binary_pattern: None,
            pattern_error: None,
            pattern_validated_for_type: false,
            observe_dst: true,
            text_calendar_justification: TextJustification::Left,
            text_calendar_pad_character: None,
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
