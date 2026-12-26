#!/usr/bin/env bash
set -euo pipefail

# Run libFuzzer targets sequentially, propagating any non-zero exit code.
# Override duration with MAX_TOTAL_TIME=<seconds> or pass specific target names as args.
# Note: host-only fuzz_jit is intentionally excluded from the default core audit sweep.
MAX_TOTAL_TIME="${MAX_TOTAL_TIME:-60}"

if [ "$#" -gt 0 ]; then
  TARGETS=("$@")
else
  TARGETS=(
    fuzz_xml
    fuzz_schema
    fuzz_parser
    fuzz_regex
    fuzz_layers
    fuzz_differential_parity
    fuzz_expression
    fuzz_unparser_arbitrary
  )
fi

for t in "${TARGETS[@]}"; do
  echo "=== $t (max_total_time=${MAX_TOTAL_TIME}s) ==="
  CARGO_INCREMENTAL=0 cargo +nightly fuzz run "$t" -- -max_total_time="${MAX_TOTAL_TIME}"
done
