# dfdl-core: fallbacks that should be SDE / Runtime SDE / Processing Error

Scope: manual grep-driven audit of `crates/dfdl-core/src` (non-test). The parallel subagent audit could not run (model quota exhausted), so coverage is partial and the findings below are candidates, not proven bugs. No code was changed.

Counts of generic patterns (non-test): `unwrap_or(` 912, `.ok()` 227, `let _ =` 323, `Err(_) =>` 19, `fallback` 603.
Most `checked_div/rem(cb).unwrap_or(0)` hits are benign: `cb` is a non-zero char width.

## Candidates

| # | Location | Fallback | Expected | Sev | Conf |
|---|----------|----------|----------|-----|------|
| 1 | `types.rs:1260-1263` `InfosetPath::parse` | A path that fails to parse becomes an empty path, keeping only leading-slash absoluteness. | SDE at compile time. Callers on user strings must use `parse_path` and propagate the error. Only `.` and test strings use it now, so the risk is future misuse. | Med | High |
| 2 | `expr/eval/value_length.rs:1078-1082`, `1166-1169` | During parse, a failed `valueLength`/`contentLength` measurement is swallowed (`Err(_) => {}`) and the code falls through to raw-value bits. | Propagate the Processing Error, or an SDE if the cause is a schema problem. Only suspension/unparse errors are propagated today. | High | Med |
| 3 | `expr/eval/navigation.rs:3002` | `Err(_) => return Ok(false)` in `dfdl:exists`-style path evaluation. | Only a missing node should give `false`. Other errors (type error, multiple nodes, bad path) should surface as an SDE. | Med | Med |
| 4 | `expr/eval/navigation.rs:3023` | `Err(_) => Ok(in_ovc())` after `find_elements_sequence`. | Same as #3. | Med | Med |
| 5 | `schema/semantic/expr_plan.rs:3463,3466` | An unparseable or unterminated `{ expr }` becomes `(None, false)`. | SDE. Verify that every consumer of the `ok == false` flag raises an SDE (callers at 3600-3690, 4147). | High | Low (unverified downstream) |
| 6 | `kernel/shared/delimiters.rs:177-185` | A malformed delimiter pattern is compared as literal text, or as its entity-decoded form, instead of raising an error. | SDE for an invalid delimiter. A runtime-evaluated delimiter should give a Runtime SDE. | Med | Med |
| 7 | `schema/semantic/lowering.rs:3908-3912` `encoding(id)` | An out-of-range `EncodingId` silently becomes UTF-8. | Unreachable by construction. It should be a debug assert or an internal error, because it would silently mis-decode data. | Low | High |
| 8 | `schema/common/calendar_pattern.rs:235-241` `parse_lenient` | If the pattern fails to parse, an empty-token pattern is returned. | Documented as internal-only. Verify that no user `calendarPattern` reaches it (it should go through strict `compile`). | Low | Med |
| 9 | `schema/ir/path_validation.rs:2816` | With `context_stack == None`, a `..` at the root clamps silently instead of raising `PastRootNavigation`. | SDE (DFDL §23.5.1). | Low | Med |
| 10 | `schema/ir/path_validation.rs` (`matches.is_empty()`) | Traversal stops with no error on a step that resolves to zero children. | SDE if no later pass catches it. | Med | Low (said to be handled elsewhere) |
| 11 | `expr/variables.rs:1170`, `61` | `pop_variable_instance` on an unknown variable is a no-op. Setting a variable in a disallowed direction is silently ignored. | The no-op is an internal error. For direction, DFDL 1.0 §7.6 arguably allows the ignore. | Low | Med |
| 12 | `expr/variables.rs:139,536,1275` | A read falls back from current value to default value to a primitive default (`0` or `""`). | DFDL §7.7 says reading a variable with no value is a (runtime) SDE. The doc says this chain is only for "unvalidated lookups". Confirm the evaluator uses the validated path. | High | Low |
| 13 | `expr/properties/resolution/length.rs:14` | A bad `lengthPattern` is ignored when `lengthKind != pattern` ("best-effort" compile). | Probably acceptable, since the property is unused. Low priority. | Low | Med |
| 14 | `expr/properties/resolution/*` (`resolve_property(parent, name, "<default>")`, e.g. `lengthUnits` defaults to "bytes", `lengthKind` to "implicit") | Hard-coded property defaults. | The DFDL spec defines no default format values; a missing required property is an SDE (§8.3). The project may deliberately follow Daffodil's defaults. This needs a policy decision. | Med | Med |

## Follow-up: checked against code and spec (2026-12-19 17:58)

- #5 is **not a bug**. A probe compile gave an SDE for `{ 1 + }`, for an unterminated `{ 1 + 2`, and for `{ ../nosuch }` (navigates past root).
- #12 is **not a bug**. The unvalidated `get_variable` is only used by `kernel/layer_test_mocks.rs`. The evaluator uses `get_variable_validated*`, which gives an SDE.
- #3 and #4 are **spec-conformant**. `fn:exists` of a non-existent node is `false` (§18.5.3). Schema and suspension errors are already propagated.
- #1, #7 and #8 are only reachable with internal or test inputs. No behavioural fix is warranted.
- #2, #6, #10 and #14 are still open and need a decision (see the final reply).

## Suggested next steps
1. Confirm #2, #3/#4, #5 and #12 with failing tests (an invalid expression or measurement should give an SDE or Processing Error). These are the likeliest to accept wrong data silently.
2. Decide the policy for #14 (strict "no defaults" versus Daffodil-compatible defaults).
3. Re-run the full per-module subagent audit (parser, unparser, expr, schema) once quota resets. The `[parser/element, text, unparser/element]` slices were not examined.
