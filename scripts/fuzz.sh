for t in fuzz_xml fuzz_schema fuzz_parser fuzz_regex fuzz_layers \
         fuzz_differential_parity fuzz_jit fuzz_expression fuzz_unparser_arbitrary; do
  echo "=== $t ==="
  CARGO_INCREMENTAL=0 cargo +nightly fuzz run "$t" -- -max_total_time=60 || break
done
