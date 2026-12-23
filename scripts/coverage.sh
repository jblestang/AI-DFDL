#!/usr/bin/env bash
# ==============================================================================
# AI-DFDL Code Coverage Script (via cargo-llvm-cov)
#
# Usage:
#   ./scripts/coverage.sh unit         # Unit tests coverage only
#   ./scripts/coverage.sh conformance  # TDML conformance suite coverage only
#   ./scripts/coverage.sh all          # Combined coverage (unit + conformance)
#
# Options:
#   --html                             # Generate an interactive HTML report
#   --lcov                             # Generate an lcov.info file for CI / Sonar
#   --json                             # Generate a JSON coverage report
#   --open                             # Automatically open the HTML report
#
# Environment:
#   AUTO_INSTALL=1                     # Opt in to installing cargo-llvm-cov if missing
# ==============================================================================

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT_DIR}"

MODE="unit"
FORMAT_FLAGS=()
OUTPUT_DIR=""
OPEN_BROWSER=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        unit|conformance|all|combined)
            MODE="$1"
            shift
            ;;
        --html)
            FORMAT_FLAGS=("--html")
            shift
            ;;
        --open)
            FORMAT_FLAGS=("--html" "--open")
            OPEN_BROWSER=1
            shift
            ;;
        --lcov)
            FORMAT_FLAGS=("--lcov")
            shift
            ;;
        --json)
            FORMAT_FLAGS=("--json")
            shift
            ;;
        -h|--help)
            echo "Usage: $0 [unit|conformance|all] [--html] [--lcov] [--json] [--open]"
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            echo "Usage: $0 [unit|conformance|all] [--html] [--lcov] [--json] [--open]" >&2
            exit 1
            ;;
    esac
done

REPORT_KIND="summary"
if [[ ${#FORMAT_FLAGS[@]} -eq 0 ]]; then
    FORMAT_FLAGS=("--summary-only")
elif [[ " ${FORMAT_FLAGS[*]} " =~ " --html " ]]; then
    REPORT_KIND="html"
elif [[ " ${FORMAT_FLAGS[*]} " =~ " --lcov " ]]; then
    REPORT_KIND="lcov"
elif [[ " ${FORMAT_FLAGS[*]} " =~ " --json " ]]; then
    REPORT_KIND="json"
fi

# Verify cargo-llvm-cov is installed without mutating the toolchain by default (`AUD-L02`).
if ! command -v cargo-llvm-cov &>/dev/null; then
    if [[ "${AUTO_INSTALL:-0}" == "1" ]]; then
        echo "cargo-llvm-cov not found. Installing because AUTO_INSTALL=1..."
        cargo install cargo-llvm-cov --locked
    else
        echo "Error: cargo-llvm-cov is not installed." >&2
        echo "Install it manually with: cargo install cargo-llvm-cov --locked" >&2
        echo "Or rerun with AUTO_INSTALL=1 to install automatically." >&2
        exit 1
    fi
fi

# Exclude test harnesses so coverage measures production engine crates only.
EXCLUDES=("--exclude-from-report" "dfdl-tests")

echo "=============================================================================="
echo "AI-DFDL — Code Coverage"
echo "Selected mode: ${MODE}"
echo "=============================================================================="

# Builds format-specific output path flags compatible with `cargo-llvm-cov` (`AUD-F19`).
build_output_flags() {
    local dir="$1"
    OUT_FLAGS=()
    case "${REPORT_KIND}" in
        html)
            OUT_FLAGS=("--output-dir" "${dir}")
            ;;
        lcov)
            OUT_FLAGS=("--output-path" "${dir}/lcov.info")
            ;;
        json)
            OUT_FLAGS=("--output-path" "${dir}/coverage.json")
            ;;
        summary)
            ;;
    esac
}

case "${MODE}" in
    unit)
        OUTPUT_DIR="target/llvm-cov/unit"
        mkdir -p "${OUTPUT_DIR}"
        build_output_flags "${OUTPUT_DIR}"
        echo "Running workspace unit tests..."
        cargo llvm-cov --workspace "${EXCLUDES[@]}" "${FORMAT_FLAGS[@]}" ${OUT_FLAGS[@]+"${OUT_FLAGS[@]}"} \
            -- --skip test_apache_daffodil_official_tdml_suite --skip test_dfdlschema_jpeg
        ;;
    conformance)
        OUTPUT_DIR="target/llvm-cov/conformance"
        mkdir -p "${OUTPUT_DIR}"
        build_output_flags "${OUTPUT_DIR}"
        echo "Running official Apache Daffodil TDML conformance suite (4,687 tests)..."
        cargo llvm-cov clean --profraw-only
        cargo llvm-cov test -p dfdl-tests --lib tests::tdml_core::test_apache_daffodil_official_tdml_suite \
            --release \
            --no-report \
            -- --exact
        cargo llvm-cov report \
            --release \
            --ignore-filename-regex 'crates/dfdl-tests/' \
            "${FORMAT_FLAGS[@]}" \
            ${OUT_FLAGS[@]+"${OUT_FLAGS[@]}"}
        ;;
    all|combined)
        OUTPUT_DIR="target/llvm-cov/combined"
        mkdir -p "${OUTPUT_DIR}"
        build_output_flags "${OUTPUT_DIR}"
        echo "Running combined unit tests and TDML conformance suite..."
        cargo llvm-cov test \
            --workspace \
            --release \
            "${EXCLUDES[@]}" \
            "${FORMAT_FLAGS[@]}" \
            ${OUT_FLAGS[@]+"${OUT_FLAGS[@]}"} \
            -- --skip test_dfdlschema_jpeg
        ;;
esac

echo "=============================================================================="
echo "Coverage completed successfully!"
if [[ " ${FORMAT_FLAGS[*]} " =~ " --html " ]]; then
    echo "HTML report available at: ${OUTPUT_DIR}/html/index.html"
fi
echo "=============================================================================="
