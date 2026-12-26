//! Runs each fallback-conformance TDML suite against `dfdl-core` / `dfdl-schema`.
//!
//! Suites `01`, `05`, `06`, and `07` enforce DFDL 1.0 §10 strict missing-property checking via
//! `TdmlRunner::run_suite_strict`, while suites `02`, `03`, and `04` run under standard mode.

use dfdl_tests::tdml::{TdmlRunner, TdmlTestSuite};

/// Parses and runs one suite, printing every failure; returns `(total, xfailed, failed)`.
fn run(name: &str, xml: &str, strict: bool) -> (usize, usize, usize) {
    let suite = match TdmlTestSuite::parse_xml(xml) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[PARSE ERROR] {name}: {e:?}");
            return (0, 0, usize::MAX);
        }
    };
    let report = if strict {
        TdmlRunner::run_suite_strict(&suite, "")
    } else {
        TdmlRunner::run_suite(&suite, "")
    };
    eprintln!(
        "== {name} (strict={strict}): total={} passed={} xfailed={} failed={}",
        report.total, report.passed, report.xfailed, report.failed
    );
    for m in &report.failure_messages {
        eprintln!("[NON-CONFORMANT] {m}");
    }
    (report.total, report.xfailed, report.failed)
}

macro_rules! suite_test {
    ($fn_name:ident, $file:literal, strict: $strict:literal) => {
        #[test]
        fn $fn_name() {
            let (total, xfailed, failed) =
                run($file, include_str!(concat!("../tdml/", $file)), $strict);
            assert!(total > 0, "Suite {} executed 0 test cases", $file);
            assert_eq!(
                xfailed, 0,
                "{} case(s) unexpectedly xfailed in {}",
                xfailed, $file
            );
            assert_eq!(failed, 0, "{} case(s) non-conformant in {}", failed, $file);
        }
    };
}

suite_test!(no_property_defaults, "01_no_property_defaults.tdml", strict: true);
suite_test!(invalid_entities, "02_invalid_entities.tdml", strict: false);
suite_test!(length_functions, "03_length_functions.tdml", strict: false);
suite_test!(paths, "04_paths.tdml", strict: false);
suite_test!(required_properties_matrix, "05_required_properties_matrix.tdml", strict: true);
suite_test!(required_properties_to_verify, "06_required_properties_to_verify.tdml", strict: true);
suite_test!(unparser_conformance, "07_unparser_conformance.tdml", strict: true);
