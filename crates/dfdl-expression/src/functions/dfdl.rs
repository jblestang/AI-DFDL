//! DFDL 1.0 built-in functions (`http://www.ogf.org/dfdl/dfdl-1.0/`).
//!
//! This module implements expression-language evaluation for the standard
//! `dfdl:` function namespace. Functions are dispatched here from
//! `eval_fn_call_with_resolved` after namespace resolution and arity checking
//! against `arity`.
//!
//! # Implemented Function Groups
//! - **Length & Representation**: `dfdl:valueLength`, `dfdl:contentLength`
//!   return `xs:long` lengths in `"bits"`, `"bytes"`, or `"characters"`, taking
//!   `dfdl:representation` (`Text` vs `Binary`) into account.
//! - **Character Entities**: `dfdl:containsDFDLEntities`,
//!   `dfdl:decodeDFDLEntities`, and `dfdl:encodeDFDLEntities` inspect, validate,
//!   decode, and encode `%...;` DFDL character entities (ignoring escaped `%%`).
//! - **Validation & Range Checks**: `dfdl:checkConstraints`,
//!   `dfdl:checkRangeInclusive`, and `dfdl:checkRangeExclusive` verify XSD
//!   facets, `fixed` attributes, primitive integer bounds, and numeric intervals.
//! - **Context & Properties**: `dfdl:occursIndex` reads the 1-based array
//!   occurrence counter; `dfdl:property` resolves static or dynamic `{ ... }`
//!   DFDL properties on the active schema component.
//! - **Calendar Timezones**: `dfdl:timeZoneFromDateTime`,
//!   `dfdl:timeZoneFromTime`, and `dfdl:timeZoneFromDate` extract the ISO-8601
//!   timezone suffix (`"+00:00"`, `"+HH:MM"`, `"-HH:MM"`, or `""`).
//! - **Constructors**: `dfdl:int`, `dfdl:long`, `dfdl:short`, `dfdl:byte`,
//!   `dfdl:unsignedLong`, `dfdl:unsignedInt`, `dfdl:unsignedShort`,
//!   `dfdl:unsignedByte`, and `dfdl:hexBinary`. Unlike `xs:` integer casts,
//!   `dfdl:` integer constructors accept `'x'`-prefixed hexadecimal string
//!   literals, and `dfdl:hexBinary` serializes integer inputs to minimal
//!   two's-complement or unsigned big-endian bytes.
//! - **Bit Manipulation**: `dfdl:testBit` and `dfdl:setBits` inspect or build a
//!   single `xs:unsignedByte` using 1-based bit positions (`1..=8`).
//!
//! # Key Invariants
//! - `dfdl:occursIndex()` uses 1-based indexing and is rejected with a Schema
//!   Definition Error when called outside an array (`!ctx.in_array_context`).
//! - `dfdl:testBit` and `dfdl:setBits` map 1-based bit positions (`1..=8`) to
//!   byte bit offsets `0..=7` (`1 << (pos - 1)`), where bit `1` is the LSB.
//! - `dfdl:property` guards against cyclic property references using a linked
//!   `PropertyEvalFrame` stack capped at `MAX_PROPERTY_EVAL_DEPTH` (16).
//! - Error classification distinguishes static `DFDLErrorKind::SchemaDefinition`
//!   (invalid arity, invalid unit literals, non-numeric range operands, invalid
//!   bit positions/values), retryable `ExpressionError` suspensions
//!   (`NodeHasNoValue` in 0-arg `checkConstraints`), and runtime `proc_kind`
//!   (`Parse` or `Unparse`) errors from `FnCallCtx`.
//! - Unknown local names return `None` from `eval` so the caller can emit a
//!   uniform unsupported-function Schema Definition Error.
//!
//! # Normative References
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
//! - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
//! - [DFDL 1.0 §18.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570222)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
//! - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
//! - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)

extern crate alloc;
use alloc::format;
use alloc::string::String;

use super::shared::{cast_to_int, eval_hex_binary_cast};
use super::FnCallCtx;
use crate::context::ExprContext;
use crate::helpers::*;
use dfdl_core::util::get_checked;
use dfdl_infoset::value::DfdlValue;
use dfdl_types::error::{DFDLError, DFDLErrorKind, DFDLResult};

/// Extracts the ISO-8601 / XML Schema timezone suffix from a lexical calendar string.
///
/// Supports `dfdl:timeZoneFromDateTime`, `dfdl:timeZoneFromTime`, and
/// `dfdl:timeZoneFromDate`. Leading and trailing whitespace is ignored before
/// inspecting the suffix.
///
/// # Edge Cases
/// - Trailing `'Z'` is normalized to `"+00:00"` per DFDL 1.0 §18.5.3.
/// - Strings shorter than 6 bytes after trimming cannot hold `±HH:MM` and yield `""`.
/// - Only the `±` sign at `len - 6` and `':'` at `len - 3` are checked; lexical
///   date/time validity is assumed to have been enforced earlier.
///
/// # Arguments
/// - `s`: Lexical representation of an `xs:dateTime`, `xs:time`, or `xs:date` value.
///
/// # Returns
/// - `"+00:00"` when `s` ends with `'Z'` (UTC shorthand normalized per DFDL).
/// - The 6-byte `"+HH:MM"` or `"-HH:MM"` slice when present at the end of `s`.
/// - `""` (empty string) when the calendar value carries no timezone indicator.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
fn extract_calendar_tz_suffix(s: &str) -> String {
    let trimmed = s.trim();
    // Normalize UTC indicators `'Z'` and `"-00:00"` to canonical `"+00:00"` (DFDL §18.5.3 Table 66).
    if trimmed.ends_with('Z') {
        return String::from("+00:00");
    }
    let bytes = trimmed.as_bytes();
    // Check for a trailing 6-byte `±HH:MM` offset (`[sign, H, H, ':', M, M]`).
    if bytes.len() >= 6 {
        let tz_start = bytes.len().saturating_sub(6);
        let sign = bytes.get(tz_start).copied();
        let colon = bytes.get(tz_start.saturating_add(3)).copied();
        // Verify `'+'` or `'-'` at `len - 6` and `':'` at `len - 3` before slicing.
        if matches!(sign, Some(b'+' | b'-')) && colon == Some(b':') {
            if let Some(sub) = trimmed.get(tz_start..) {
                if sub == "-00:00" {
                    return String::from("+00:00");
                }
                return String::from(sub);
            }
        }
    }
    // Unzoned calendar values yield the empty string in DFDL.
    String::new()
}

/// Validates and canonicalizes a DFDL `lengthUnits` string argument.
///
/// Accepts `"bits"`, `"bytes"`, or `"characters"` (ASCII case-insensitive) and
/// returns the lowercase `'static` canonical unit name. Reused by sibling
/// extension functions such as `dfdlx:` length helpers.
///
/// # Arguments
/// - `units`: Raw unit string passed as the second argument to `valueLength` or `contentLength`.
///
/// # Returns
/// Canonical `&'static str` (`"bits"`, `"bytes"`, or `"characters"`).
///
/// # Errors
/// Returns `DFDLErrorKind::SchemaDefinition` if `units` is not one of the three
/// valid DFDL length unit keywords.
///
/// # Normative References
/// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
pub(super) fn parse_length_units(units: &str) -> DFDLResult<&'static str> {
    // DFDL §18.5.3: length unit keywords are strictly lowercase.
    match units {
        "bits" => Ok("bits"),
        "bytes" => Ok("bytes"),
        "characters" => Ok("characters"),
        _ => Err(DFDLError::new(
            DFDLErrorKind::SchemaDefinition,
            &format!(
                "Schema Definition Error: Invalid units '{}'; expected 'bits', 'bytes', or 'characters'",
                units
            ),
        )),
    }
}

/// Returns whether `s` contains at least one non-escaped DFDL character entity (`%...;`).
///
/// Escaped percent sequences (`%%`) are ignored; only unescaped entity references
/// (such as `%NL;`, `%SP;`, or `%#x0A;`) cause this check to return `true`.
///
/// # Arguments
/// - `s`: String value to inspect for DFDL entity syntax.
///
/// # Returns
/// `true` if at least one unescaped DFDL character entity is present, `false` otherwise.
///
/// # Normative References
/// - [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072)
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
#[inline]
fn contains_dfdl_entities_str(s: &str) -> bool {
    dfdl_core::expr::properties::has_dfdl_entities(s)
}

/// Evaluates `dfdl:property($propertyName)` against the current schema component.
///
/// Marked `#[inline(never)]` so recursive dynamic property evaluation gets its
/// own stack frame rather than bloating `eval` / `eval_fn_call` frames in debug builds.
/// When a property holds a DFDL expression (`{ ... }`), a child `ExprContext` is
/// pushed with a `PropertyEvalFrame` to detect direct or indirect cycles.
///
/// # Arguments
/// - `args`: Single-element slice containing the `xs:string` property name.
/// - `ctx`: Active expression context providing `schema`, `current_term_id`,
///   `current_path`, `active_property`, and (under `#[cfg(test)]`) `current_props`.
///
/// # Returns
/// `DfdlValue::String` containing the resolved or evaluated property value.
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition` if `args.len() != 1`, the argument is not
///   an `xs:string`, a circular reference or depth `>= 16` is detected, an
///   expression fails to parse or lacks a closing `'}'`, or no schema properties
///   are in scope.
/// - Propagates any expression evaluation error from evaluating a dynamic property.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
#[inline(never)]
fn eval_dfdl_property(args: &[DfdlValue], ctx: &ExprContext) -> DFDLResult<DfdlValue> {
    // Hard recursion limit to prevent unbounded recursion on deep dynamic property chains.
    const MAX_PROPERTY_EVAL_DEPTH: usize = 16;
    // Reject wrong-arity direct calls even if invoked bypassing `arity()`.
    if args.len() != 1 {
        return Err(DFDLError::new_static(
            DFDLErrorKind::SchemaDefinition,
            "Schema Definition Error: dfdl:property requires 1 argument",
        ));
    }
    // DFDL requires `$propertyName` to be an `xs:string`.
    let prop_name = match get_checked(args, 0)? {
        DfdlValue::String(s) => s.as_str(),
        _ => {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: dfdl:property argument must be xs:string",
            ));
        }
    };
    // Walk the active `PropertyEvalFrame` stack to reject self-references, mutual cycles,
    // and chains reaching `MAX_PROPERTY_EVAL_DEPTH` with the circular-reference SDE.
    let mut active_depth = 0usize;
    let mut cur = ctx.active_property;
    while let Some(frame) = cur {
        active_depth = active_depth.saturating_add(1);
        if frame.name == prop_name || active_depth >= MAX_PROPERTY_EVAL_DEPTH {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Circular dfdl:property reference",
            ));
        }
        cur = frame.prev;
    }
    // Shared resolution closure over either a compiled `SemanticSchema` term or a test property map.
    let finish_lookup = |ast_opt: Option<&dfdl_core::expr::ast::ExprAst>,
                         raw_res: DFDLResult<alloc::borrow::Cow<'_, str>>|
     -> DFDLResult<DfdlValue> {
        // Evaluates a parsed property AST with `prop_name` pushed onto `active_property`.
        let eval_with_frame = |ast: &dfdl_core::expr::ast::ExprAst| -> DFDLResult<DfdlValue> {
            // Stack-allocated frame linked to the caller's active property chain, avoiding heap allocation.
            let frame = crate::context::PropertyEvalFrame {
                name: prop_name,
                prev: ctx.active_property,
            };
            // Preserve `ctx.current_path` so relative paths inside `{ ... }` resolve against the same schema term.
            let mut sub_ctx = ctx.derive_for_path(ctx.current_path);
            sub_ctx.active_property = Some(&frame);
            let val = crate::eval_expr(ast, &mut sub_ctx)?;
            // `dfdl:property` always returns `xs:string`.
            Ok(DfdlValue::String(alloc::format!("{}", val)))
        };
        // Fast path: use pre-compiled property expression AST when available.
        if let Some(ast) = ast_opt {
            return eval_with_frame(ast);
        }
        let raw_val = raw_res?;
        // `lookup_dfdl_property_ast` handles all 20 dynamic properties (including escape characters
        // and choiceDispatchKey) for compiled schemas; this fallback only covers hand-built test
        // fixtures whose `ResolvedProperties` omits pre-compiled ASTs.
        if !matches!(
            prop_name,
            "escapeCharacter" | "escapeEscapeCharacter" | "choiceDispatchKey"
        ) {
            // Static string properties are returned verbatim without expression parsing.
            return Ok(DfdlValue::String(raw_val.into_owned()));
        }
        // Parse raw `{ expr }` vs literal syntax for the fallback dynamic properties.
        match dfdl_core::expr::PropertySyntax::parse(raw_val.as_ref()) {
            dfdl_core::expr::PropertySyntax::Expression(inner) => {
                // Standalone raw strings for escapeCharacter / escapeEscapeCharacter / choiceDispatchKey lack DfdlProp ASTs.
                let ast = dfdl_core::expr::parse_expr(inner)?;
                eval_with_frame(&ast)
            }
            // Non-expression string literal (with `{{` / `}}` already unescaped by `PropertySyntax::parse`).
            dfdl_core::expr::PropertySyntax::Literal(lit) => {
                Ok(DfdlValue::String(String::from(lit)))
            }
            // Unclosed `{` in property string is a schema definition syntax error.
            dfdl_core::expr::PropertySyntax::UnterminatedExpression(raw) => {
                Err(dfdl_core::expr::PropertySyntax::unterminated_error(raw))
            }
        }
    };

    // Primary path: resolve the current term in the compiled SemanticSchema.
    // Prefer an explicit `current_term_id` (set when evaluating property expressions on a known
    // schema node) and otherwise resolve the term ID by `current_path`.
    if let Some(schema) = ctx.schema {
        if let Some(tid) = ctx
            .current_term_id
            .or_else(|| schema.find_term_by_path(ctx.current_path).map(|t| t.id))
        {
            // Look up both the pre-compiled property AST and the raw property string fallback.
            return finish_lookup(
                schema.lookup_dfdl_property_ast(tid, prop_name),
                schema.lookup_dfdl_property(tid, prop_name),
            );
        }
    }
    // Neither a compiled schema term nor test property context was available.
    Err(DFDLError::new_static(
        DFDLErrorKind::SchemaDefinition,
        "Schema Definition Error: No schema component properties in scope for dfdl:property",
    ))
}

/// Evaluates a built-in function in the DFDL 1.0 (`dfdl:`) namespace.
///
/// Dispatches on `call.name.local_name` against pre-evaluated `args` and the
/// active `ExprContext`. Unrecognized local names yield `None` so the parent
/// dispatcher in `functions/mod.rs` can report an unsupported-function Schema
/// Definition Error.
///
/// # Function Semantics Summary
/// - `valueLength($node, $lengthUnits)` and `contentLength($node, $lengthUnits)`:
///   Measure value/content size in `"bits"`, `"bytes"`, or `"characters"`, using
///   the context term's `dfdl:representation` (`Text` vs `Binary`) when sizing
///   non-string, non-hexBinary scalar values.
/// - `containsDFDLEntities($str)`, `decodeDFDLEntities($str)`,
///   `encodeDFDLEntities($str)`: Inspect, validate+decode, or encode `%...;`
///   DFDL character entities while ignoring literal `%%`.
/// - `checkConstraints([$node])`: Validate XSD facets, `fixed` value, and
///   primitive integer bounds against the active schema term.
/// - `occursIndex()`: Return the 1-based `xs:long` array occurrence index.
/// - `checkRangeInclusive($v, $lo, $hi)` / `checkRangeExclusive($v, $lo, $hi)`:
///   Check numeric membership in `[lo, hi]` or `(lo, hi)`.
/// - `property($name)`: Evaluate a static or dynamic DFDL property string.
/// - `timeZoneFromDateTime` / `timeZoneFromTime` / `timeZoneFromDate`:
///   Return `"+00:00"`, `"+HH:MM"`, `"-HH:MM"`, or `""` for unzoned values.
/// - `byte`, `short`, `int`, `long`, `unsignedByte`, `unsignedShort`,
///   `unsignedInt`, `unsignedLong`, `hexBinary`: DFDL constructor functions.
/// - `testBit($byte, $bitPos)` and `setBits($b1, ..., $b8)`: Single-byte bit
///   inspection and construction using 1-based bit positions `1..=8`.
///
/// # Arguments
/// - `call`: Resolved call metadata (`name`, `proc_kind`, and `"Parse Error"` /
///   `"Unparse Error"` prefix string `proc_pfx`).
/// - `args`: Evaluated argument slice (already arity-checked for known names
///   when called via `eval_fn_call_with_resolved`).
/// - `ctx`: Runtime expression evaluation context (infoset document, current
///   path, 1-based `occurs_index`, `in_array_context`, and compiled `schema`).
///
/// # Returns
/// - `Some(Ok(val))` when `call.name.local_name` is handled and succeeds.
/// - `Some(Err(err))` when a handled function fails validation or runtime evaluation.
/// - `None` when `call.name.local_name` is not a recognized `dfdl:` function.
///
/// # Errors
/// - `DFDLErrorKind::SchemaDefinition`: Invalid arity, invalid `lengthUnits`,
///   `occursIndex()` outside an array, non-numeric range arguments, invalid
///   `property` arguments or circular property references, or out-of-domain
///   `testBit` / `setBits` arguments.
/// - `DFDLErrorKind::ExpressionError` (`NodeHasNoValue`, retryable suspension):
///   0-argument `checkConstraints()` when the context node has no value yet.
/// - `call.proc_kind` (`Parse` or `Unparse`): Constructor overflow/conversion
///   errors, entity decode errors, or `testBit` byte-range (`0..=255`) violations.
///
/// # Normative References
/// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225)
/// - [DFDL 1.0 §18.5.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570226)
/// - [DFDL 1.0 §18.5.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570227)
pub(super) fn eval(
    call: &FnCallCtx<'_>,
    args: &[DfdlValue],
    ctx: &ExprContext<'_>,
) -> Option<DFDLResult<DfdlValue>> {
    let (name, proc_kind, proc_pfx) = (call.name, call.proc_kind, call.proc_pfx);
    // Inner closure returns `DFDLResult<Option<DfdlValue>>` so `?` short-circuits
    // errors cleanly while `_ => return Ok(None)` signals an unknown function name.
    let inner = || -> DFDLResult<Option<DfdlValue>> {
        let arm_res: DFDLResult<DfdlValue> = match name.local_name.as_str() {
            // Non-path scalar values are rejected per DFDL 1.0 §18.5.3 (and `Functions.tdml::valueLength_15`
            // / `contentLength_5`): `dfdl:valueLength` and `dfdl:contentLength` require a path expression.
            "valueLength" | "contentLength" => {
                // Defensive arity check in case `eval` is invoked directly without `arity()` gating.
                if args.len() != 2 {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &alloc::format!(
                        "Schema Definition Error: dfdl:{} requires 2 arguments (node, lengthUnits)",
                        name.local_name
                    ),
                    ));
                }
                // Validate `lengthUnits` first so invalid unit strings still report the unit SDE.
                let val = get_checked(args, 0)?;
                let units = format!("{}", get_checked(args, 1)?);
                let _unit_kind = parse_length_units(&units)?;
                return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &format!(
                        "Schema Definition Error: expected a path expression for dfdl:{}, got {}",
                        name.local_name,
                        val.simple_type().display_name()
                    ),
                ));
            }
            // Validate and decode `%...;` DFDL character entities in a string.
            // Converts non-string values via their lexical `Display` representation first.
            "decodeDFDLEntities" => {
                let arg = get_checked(args, 0)?;
                let DfdlValue::String(s) = arg else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::TypeError,
                        "Type Error: dfdl:decodeDFDLEntities argument must be xs:string",
                    ));
                };
                // Reject malformed, unknown, or raw-delimiter entity syntax before decoding.
                dfdl_core::expr::properties::validate_decode_dfdl_entities(s)?;
                // Replace valid DFDL character entities (`%NL;`, `%SP;`, `%#...;`, `%%`) with chars.
                Ok(DfdlValue::String(
                    dfdl_core::expr::properties::decode_dfdl_character_entities(s),
                ))
            }
            // Escape control/special characters in a string using DFDL `%...;` entities.
            "encodeDFDLEntities" => {
                /// Maximum encoded string output byte length (`AUD-H06`).
                const MAX_ENCODED_ENTITY_BYTES: usize = 16 * 1024 * 1024;
                let arg = get_checked(args, 0)?;
                let DfdlValue::String(s) = arg else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::TypeError,
                        "Type Error: dfdl:encodeDFDLEntities argument must be xs:string",
                    ));
                };
                if s.len() > MAX_ENCODED_ENTITY_BYTES {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::ImplementationLimit,
                        "Implementation Limit: dfdl:encodeDFDLEntities input exceeds 16 MiB",
                    ));
                }
                if s.len() >= 1024 {
                    ctx.charge_work_n(s.len() / 64)?;
                }
                Ok(DfdlValue::String(
                    dfdl_core::expr::properties::encode_dfdl_character_entities(s),
                ))
            }
            // Check XSD facets, `fixed`, and primitive numeric bounds for a node or value.
            "checkConstraints" => {
                // Match `lib.rs`: 1-arg scalar non-path calls are SDEs (`AUD-F20`).
                if !args.is_empty() {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:checkConstraints argument must be a path expression",
                    ));
                }
                crate::eval_check_constraints_0arg(ctx)
            }
            // Return the 1-based index of the current array element occurrence (`xs:long`).
            "occursIndex" => {
                // DFDL §18.5.3 forbids calling `dfdl:occursIndex()` outside an array context.
                if !ctx.in_array_context {
                    return Err(DFDLError::new_static(
                    DFDLErrorKind::SchemaDefinition,
                    "Schema Definition Error: dfdl:occursIndex() cannot be called outside an array",
                ));
                }
                // `ctx.occurs_index` is already 1-based; widen `usize` to `i64` for `xs:long`.
                Ok(DfdlValue::Long(ctx.occurs_index as i64))
            }
            // Test whether `args[0]` lies within `[args[1], args[2]]` (inclusive) or `(args[1], args[2])` (exclusive).
            "checkRangeInclusive" | "checkRangeExclusive" => {
                // Unpack value (`a0`), lower bound (`a1`), and upper bound (`a2`).
                let a0 = get_checked(args, 0)?;
                let a1 = get_checked(args, 1)?;
                let a2 = get_checked(args, 2)?;
                // All three arguments (value, lower bound, upper bound) must have numeric simple types.
                if !a0.simple_type().is_numeric()
                    || !a1.simple_type().is_numeric()
                    || !a2.simple_type().is_numeric()
                {
                    let msg = alloc::format!(
                    "Schema Definition Error: Cannot call dfdl:{} with non-numeric types: {}, {}, {}",
                    name.local_name,
                    a0.type_name(),
                    a1.type_name(),
                    a2.type_name()
                );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
                // Delegate comparisons to `operators::eval_cmp` so cross-type numeric promotion
                // (e.g., `Int` vs `Decimal` vs `Double`) matches standard DFDL comparison rules.
                if name.local_name == "checkRangeInclusive" {
                    // Inclusive lower bound: `a0 >= a1` (ordering is not `Less`).
                    let ge = crate::operators::eval_cmp(">=", a0.clone(), a1.clone(), |o| {
                        o != core::cmp::Ordering::Less
                    })?;
                    // Inclusive upper bound: `a0 <= a2` (ordering is not `Greater`).
                    let le = crate::operators::eval_cmp("<=", a0.clone(), a2.clone(), |o| {
                        o != core::cmp::Ordering::Greater
                    })?;
                    // Both bounds must evaluate to `true` (e.g. `NaN` comparisons evaluate to `false`).
                    Ok(DfdlValue::Boolean(
                        ge == DfdlValue::Boolean(true) && le == DfdlValue::Boolean(true),
                    ))
                } else {
                    // Exclusive lower bound: `a0 > a1` (ordering is strictly `Greater`).
                    let gt = crate::operators::eval_cmp(">", a0.clone(), a1.clone(), |o| {
                        o == core::cmp::Ordering::Greater
                    })?;
                    // Exclusive upper bound: `a0 < a2` (ordering is strictly `Less`).
                    let lt = crate::operators::eval_cmp("<", a0.clone(), a2.clone(), |o| {
                        o == core::cmp::Ordering::Less
                    })?;
                    // Both strict inequalities must hold simultaneously.
                    Ok(DfdlValue::Boolean(
                        gt == DfdlValue::Boolean(true) && lt == DfdlValue::Boolean(true),
                    ))
                }
            }
            // Predicate checking whether `args[0]` (`xs:string`) contains unescaped `%...;` DFDL entities.
            "containsDFDLEntities" => {
                let arg = get_checked(args, 0)?;
                let DfdlValue::String(s) = arg else {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::TypeError,
                        "Type Error: dfdl:containsDFDLEntities argument must be xs:string",
                    ));
                };
                Ok(DfdlValue::Boolean(contains_dfdl_entities_str(s)))
            }
            // Delegate dynamic property lookup to `#[inline(never)]` helper to bound stack usage.
            "property" => eval_dfdl_property(args, ctx),
            // Extract ISO-8601 timezone offset from an `xs:dateTime` value (`""` if unzoned).
            // `extract_date_str` rejects `Date` / `Time` / non-calendar arguments with SDE.
            "timeZoneFromDateTime" => {
                let mut buf = dfdl_infoset::IsoStackBuf::new();
                let s = extract_date_str_in(get_checked(args, 0)?, "DateTime", &mut buf)?;
                Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
            }
            // Extract ISO-8601 timezone offset from an `xs:time` value (`""` if unzoned).
            // `extract_date_str_in` rejects `Date` / `DateTime` / non-calendar arguments with SDE.
            "timeZoneFromTime" => {
                let mut buf = dfdl_infoset::IsoStackBuf::new();
                let s = extract_date_str_in(get_checked(args, 0)?, "Time", &mut buf)?;
                Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
            }
            // Extract ISO-8601 timezone offset from an `xs:date` value (`""` if unzoned).
            // `extract_date_str_in` rejects `Time` / `DateTime` / non-calendar arguments with SDE.
            "timeZoneFromDate" => {
                let mut buf = dfdl_infoset::IsoStackBuf::new();
                let s = extract_date_str_in(get_checked(args, 0)?, "Date", &mut buf)?;
                Ok(DfdlValue::String(extract_calendar_tz_suffix(s)))
            }
            // DFDL §18.5.4 integer constructors (`is_dfdl_ns = true` enables `'x'`-prefixed hex literals).
            // Unlike `xs:*` casts, `'x'`-prefixed hex strings are parsed as big-endian
            // unsigned/two's-complement bit patterns bounded by `size_of::<T>() * 2` hex digits
            // (`MaxHexDigitsExceeded` on overflow), and runtime range/syntax errors use `proc_kind`.
            // Cast argument to `xs:int` (32-bit signed, up to 8 hex digits).
            "int" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "int", i32, Int, proc_kind, proc_pfx, true)
            }
            // Cast argument to `xs:long` (64-bit signed, up to 16 hex digits).
            "long" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "long", i64, Long, proc_kind, proc_pfx, true)
            }
            // Cast argument to `xs:short` (16-bit signed, up to 4 hex digits).
            "short" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "short", i16, Short, proc_kind, proc_pfx, true)
            }
            // Cast argument to `xs:byte` (8-bit signed, up to 2 hex digits).
            "byte" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(arg, "byte", i8, Byte, proc_kind, proc_pfx, true)
            }
            // Cast argument to `xs:unsignedByte` (8-bit unsigned, up to 2 hex digits).
            "unsignedByte" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedByte",
                    u8,
                    UnsignedByte,
                    proc_kind,
                    proc_pfx,
                    true
                )
            }
            // Cast argument to `xs:unsignedShort` (16-bit unsigned, up to 4 hex digits).
            "unsignedShort" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedShort",
                    u16,
                    UnsignedShort,
                    proc_kind,
                    proc_pfx,
                    true
                )
            }
            // Cast argument to `xs:unsignedInt` (32-bit unsigned, up to 8 hex digits).
            "unsignedInt" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedInt",
                    u32,
                    UnsignedInt,
                    proc_kind,
                    proc_pfx,
                    true
                )
            }
            // Cast argument to `xs:unsignedLong` (64-bit unsigned, up to 16 hex digits).
            "unsignedLong" => {
                let arg = get_checked(args, 0)?;
                cast_to_int!(
                    arg,
                    "unsignedLong",
                    u64,
                    UnsignedLong,
                    proc_kind,
                    proc_pfx,
                    true
                )
            }
            // Cast argument to `xs:hexBinary` (`is_xsd = false` allows integer-to-big-endian bytes):
            // fixed unsigned types emit full width, `Int`/`Long`/`Decimal` emit minimal signed
            // two's-complement bytes, and strings require an even count of ASCII hex digits.
            "hexBinary" => {
                let arg = get_checked(args, 0)?;
                eval_hex_binary_cast(arg, false, proc_kind, proc_pfx)
            }
            // Inspect bit `$bitPos` (`1..=8`, 1-based LSB-first) of an unsigned-byte integer value.
            "testBit" => {
                // Defensive arity check when `eval` is called outside `arity()` pre-validation.
                if args.len() != 2 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:testBit requires 2 arguments",
                    ));
                }
                // `data_arg` is the byte value `[0..=255]`; `pos_arg` is the 1-based bit index `[1..=8]`.
                let data_arg = get_checked(args, 0)?;
                let pos_arg = get_checked(args, 1)?;
                // Extract integral value for `$data`; accept all signed/unsigned integer variants
                // as well as integer-valued `Decimal` strings (without `'.'`), rejecting floats and strings.
                let data_i128 = match data_arg {
                // Signed and unsigned fixed-width integers widen losslessly to `i128`.
                DfdlValue::Byte(v) => i128::from(*v),
                DfdlValue::UnsignedByte(v) => i128::from(*v),
                DfdlValue::Short(v) => i128::from(*v),
                DfdlValue::UnsignedShort(v) => i128::from(*v),
                DfdlValue::Int(v) => i128::from(*v),
                DfdlValue::UnsignedInt(v) => i128::from(*v),
                DfdlValue::Long(v) => i128::from(*v),
                DfdlValue::UnsignedLong(v) => i128::from(*v),
                // `xs:integer` / `xs:decimal` values without fractional points parse as `i128`.
                DfdlValue::Decimal(s) if !s.trim().contains('.') => {
                    s.trim().parse::<i128>().map_err(|_| {
                        DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                                "Schema Definition Error: dfdl:testBit argument 1 '{}' must be an integer",
                                s
                            ),
                        )
                    })?
                }
                // Non-integer types (`String`, `Float`, `Double`, fractional `Decimal`, etc.) are SDEs.
                other => {
                    return Err(DFDLError::new(
                        DFDLErrorKind::SchemaDefinition,
                        &format!(
                            "Schema Definition Error: dfdl:testBit argument 1 must be an integer, got {}",
                            other.simple_type().display_name()
                        ),
                    ));
                }
            };
                // `$data` must fit in `[0..=255]` (`xs:unsignedByte`); out-of-range is a runtime processing error.
                let byte_u8 = if (0..=255).contains(&data_i128) {
                    data_i128 as u8
                } else {
                    return Err(DFDLError::new(
                    proc_kind,
                    &format!(
                        "{}: dfdl:testBit argument 1 value {} is out of unsignedByte range (0..=255)",
                        proc_pfx, data_i128
                    ),
                ));
                };
                // Extract integral `$bitPos`; strings and fractional decimals are explicitly rejected
                // even though `as_i128()` could otherwise parse numeric strings.
                let pos = match pos_arg {
                    // Reject `xs:string` positions even if lexically numeric.
                    DfdlValue::String(_) => None,
                    // Accept `xs:decimal` only when it has no fractional decimal point.
                    DfdlValue::Decimal(s) => {
                        let t = s.trim();
                        if t.contains('.') {
                            None
                        } else {
                            t.parse::<i128>().ok()
                        }
                    }
                    // All integer variants (`Byte`..`UnsignedLong`) convert via `as_i128()`; floats yield `None`.
                    _ => pos_arg.as_i128(),
                }
                .ok_or_else(|| {
                    DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:testBit $bitPos must be an integer",
                    )
                })?;
                // Enforce 1-based single-byte bit position bounds `[1..=8]`.
                if !(1..=8).contains(&pos) {
                    return Err(DFDLError::new(
                    DFDLErrorKind::SchemaDefinition,
                    &format!(
                        "Schema Definition Error: dfdl:testBit $bitPos must be between 1 and 8 (inclusive). Was {}",
                        pos
                    ),
                ));
                }
                // Convert 1-based `pos` (`1..=8`) to 0-based bit shift (`0..=7`, LSB-first)
                // using `saturating_sub` to avoid underflow, then isolate bit 0.
                let shift = (pos as u32).saturating_sub(1);
                Ok(DfdlValue::Boolean(((byte_u8 >> shift) & 1) != 0))
            }
            // Pack 8 individual bit arguments (`0` or `1`) into a single `xs:unsignedByte`.
            // Argument `idx` (`0..=7`) controls bit `1u8 << idx` (`idx = 0` is LSB `0x01`, `idx = 7` is MSB `0x80`).
            "setBits" => {
                // Defensive arity check when `eval` is called outside `arity()` pre-validation.
                if args.len() != 8 {
                    return Err(DFDLError::new_static(
                        DFDLErrorKind::SchemaDefinition,
                        "Schema Definition Error: dfdl:setBits requires 8 arguments",
                    ));
                }
                // Accumulator for the resulting 8-bit unsigned byte.
                let mut acc: u8 = 0;
                for (idx, a) in args.iter().enumerate() {
                    // Parse each bit argument as `xs:boolean` (DFDL §18.5.3 Table 66) or integer `0`/`1`
                    // (Apache Daffodil TDML compatibility: `setBits_0`, `setBits_2`).
                    let b = match a {
                    DfdlValue::Boolean(flag) => i128::from(*flag),
                    // Integer variants convert losslessly to `i128`.
                    DfdlValue::Byte(v) => i128::from(*v),
                    DfdlValue::UnsignedByte(v) => i128::from(*v),
                    DfdlValue::Short(v) => i128::from(*v),
                    DfdlValue::UnsignedShort(v) => i128::from(*v),
                    DfdlValue::Int(v) => i128::from(*v),
                    DfdlValue::UnsignedInt(v) => i128::from(*v),
                    DfdlValue::Long(v) => i128::from(*v),
                    DfdlValue::UnsignedLong(v) => i128::from(*v),
                    // Integral `Decimal` strings without `'.'` are parsed as `i128`.
                    DfdlValue::Decimal(s) if !s.trim().contains('.') => {
                        s.trim().parse::<i128>().map_err(|_| {
                            DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:setBits bit argument must be an integer",
                            )
                        })?
                    }
                    // Reject non-integer arguments as a schema definition error.
                    _ => {
                        return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: dfdl:setBits bit argument must be an integer",
                        ));
                    }
                };
                    // Enforce `{0, 1}` domain per bit argument (diagnostics report 1-based bit index).
                    if b != 0 && b != 1 {
                        return Err(DFDLError::new(
                            DFDLErrorKind::SchemaDefinition,
                            &format!(
                            "Schema Definition Error: dfdl:setBits bit {} must be 0 or 1, got {}",
                            idx.saturating_add(1),
                            b
                        ),
                        ));
                    }
                    // Set bit `idx` (`0..=7`) when the bit argument equals `1`.
                    if b == 1 {
                        acc |= 1u8 << (idx as u32);
                    }
                }
                // Return the packed octet as `xs:unsignedByte`.
                Ok(DfdlValue::UnsignedByte(acc))
            }
            // Unrecognized `dfdl:` function name; let dispatcher report unsupported function.
            _ => return Ok(None),
        };
        arm_res.map(Some)
    };
    // Convert `Result<Option<DfdlValue>, E>` into `Option<Result<DfdlValue, E>>`.
    inner().transpose()
}
