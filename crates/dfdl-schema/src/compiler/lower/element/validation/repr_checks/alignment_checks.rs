//! Post-resolution binary boolean, encoding, byte-order, virtual point, and alignment checks.
//!
//! # Architecture Role
//!
//! This module implements two post-resolution validation passes invoked by
//! `SchemaCompiler::validate_binary_and_text_resolved` during element lowering:
//!
//! 1. `validate_boolean_and_framing_resolved`: checks binary and text boolean
//!    representations, supported character encodings, `dfdl:alignment` bounds,
//!    `dfdl:byteOrder` availability, `dfdl:bitOrder` vs. encoding compatibility,
//!    and `dfdl:binaryDecimalVirtualPoint` compiler limits.
//! 2. `validate_text_alignment_and_pattern_resolved`: checks mandatory encoding-driven
//!    bit alignment for simple text elements and `dfdl:textNumberPattern` pad-specifier
//!    multiplicity on numeric text elements.
//!
//! # Key Invariants
//!
//! - **Dual-source inspection**: checks read both `elem_scope` (raw lexical strings
//!   to distinguish missing properties, runtime `{...}` expressions, and static
//!   literals) and `resolved_props` (typed IR values for units, encoding, length,
//!   bit order, and delimiters).
//! - Computed elements (`dfdl:inputValueCalc` present) have no physical wire
//!   representation and bypass boolean, encoding, `byteOrder`, `bitOrder`, and
//!   mandatory text alignment checks.
//! - Properties expressed as runtime DFDL expressions (`{...}`) pass syntactic
//!   unterminated-brace validation here while deferring value checks to runtime.
//! - Unknown static encoding names are rejected during property resolution;
//!   dynamic encoding expressions (`{...}`) bypass static checks here.
//! - All checks are read-only diagnostics on `elem_scope` and `resolved_props`;
//!   they fail fast with `DFDLErrorKind::SchemaDefinition` on the first violation.
//!
//! # Validation Coverage
//!
//! - **Boolean representations**: binary (`binaryBooleanTrueRep`/`FalseRep`
//!   non-negativity, bit-width bounds, and distinctness) and text
//!   (`textBooleanTrueRep`/`FalseRep` non-emptiness, entity decoding, case-aware
//!   token disjointness, and uniform explicit unpadded length).
//! - **Encoding & bit/byte ordering**: mandatory `byteOrder` on binary simple
//!   elements and prohibition of `bitOrder="leastSignificantBitFirst"` with
//!   UTF-16/UTF-32 fixed-endian encodings.
//! - **Alignment & numeric formatting**: literal `alignment` range (`1..=2^30`)
//!   and power-of-two constraint for byte units, mandatory encoding bit alignment
//!   for bit-aligned text elements, `binaryDecimalVirtualPoint` bounds
//!   (`[-200..=200]`), and `textNumberPattern` `*` pad-specifier multiplicity.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §8.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570100) (Schema definition errors)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Character encoding, `byteOrder`, and `bitOrder`)
//! - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (Alignment and alignment units)
//! - [DFDL 1.0 §12.3.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570157) (Boolean length and framing)
//! - [DFDL 1.0 §13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165) (Text numeric representation and `textNumberPattern`)
//! - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (Binary numeric `binaryDecimalVirtualPoint`)
//! - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (Boolean representation properties)

use alloc::vec::Vec;

use dfdl_core::error::{DFDLError, DFDLErrorKind, DFDLResult};
use dfdl_core::expr::PropertyKey;
use dfdl_hir::ir::{CompiledType, ResolvedProperties};

use crate::compiler::SchemaCompiler;
use crate::xsd_ast::XsdElement;

impl SchemaCompiler<'_> {
    /// Validates boolean representations, encoding support, alignment bounds, byte/bit order,
    /// and `dfdl:binaryDecimalVirtualPoint` limits after property resolution.
    ///
    /// Performs five independent validation groups against the resolved element context:
    /// - **Boolean representations** (physical `xs:boolean` elements only): verifies presence,
    ///   non-negativity, bit-width fit, and distinctness for binary booleans; verifies presence,
    ///   non-emptiness, token disjointness (honoring `ignoreCase`), and uniform length for
    ///   explicitly sized unpadded text booleans.
    /// - **Character encoding**: runtime `{...}` expressions are validated for
    ///   unterminated braces and defer `bitOrder` checks to runtime.
    /// - **Alignment value**: validates literal `dfdl:alignment` as `"implicit"` or a positive
    ///   integer `<= 2^30`, additionally requiring a power of two when `alignmentUnits="bytes"`.
    /// - **Byte order & bit order**: requires `dfdl:byteOrder` on physical binary simple types
    ///   and forbids `bitOrder="leastSignificantBitFirst"` with multi-byte UTF-16/UTF-32 encodings.
    /// - **Binary decimal virtual point**: enforces compiler tunable bounds `[-200..=200]` on
    ///   literal `dfdl:binaryDecimalVirtualPoint`.
    ///
    /// # Edge Cases
    ///
    /// - An empty `binaryBooleanTrueRep=""` literal is permitted by DFDL (meaning any value
    ///   other than `binaryBooleanFalseRep` parses as `true`), whereas `binaryBooleanFalseRep`
    ///   must always parse as a non-negative integer.
    /// - Bit-width overflow checks on binary boolean literals only run when `resolved_props.length`
    ///   is statically known and `bits < 127` (avoiding `u128` shift overflow).
    /// - Text boolean token comparison decodes DFDL character entities (e.g., `%SP;`) before
    ///   checking disjointness and measuring lengths in `characters` or encoded `bytes`.
    /// - Binary or complex elements with non-empty text delimiters still require a supported
    ///   encoding because delimiters are parsed/serialized as text.
    /// - Non-integer or expression values for `binaryDecimalVirtualPoint` are skipped here and
    ///   validated by expression/type lowering.
    ///
    /// # Edge Cases & Preconditions
    ///
    /// - Elements backed by `repType` or `repSimpleType` have a logical text type over a
    ///   separate physical representation, so text encoding mandatory alignment does not apply.
    /// - Elements with `alignmentKind="manual"` explicitly opt out of implicit/mandatory
    ///   encoding alignment checks.
    /// - Sub-byte encodings (`char_bits().is_some()`, such as 5/6/7-bit packed ASCII or
    ///   hex/octal/bits) have no byte-multiple alignment requirement.
    /// - Inside `dfdl:textNumberPattern`, `;` separates positive and negative subpatterns, each
    ///   independently allowed at most one `*<padChar>` specifier; quoted `'...'` literals and
    ///   escaped `''` apostrophes are ignored so literal `*` or `;` characters do not trigger
    ///   false positives.
    ///
    /// # Arguments
    ///
    /// * `elem` - AST node for the `<xs:element>` being lowered; `elem.name.local_name` is used
    ///   to contextualize diagnostic messages.
    /// * `args` - Borrowed `ResolvedValidationArgs` providing `elem_scope` (the lexical
    ///   `PropertyScope` chain) and `compiled_type`.
    /// * `resolved_props` - Fully inherited `ResolvedProperties` for this element (units,
    ///   encoding, length, delimiters, and boolean/bit-order flags).
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when all applicable boolean, encoding, alignment, ordering, and
    /// virtual-point constraints are satisfied.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` with `DFDLErrorKind::SchemaDefinition` on missing required
    /// properties, malformed expressions, out-of-range numeric literals, conflicting boolean
    /// tokens, unsupported encodings, invalid `alignment`, or forbidden `bitOrder` combinations.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`byteOrder` and `bitOrder`)
    /// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135) (`encoding` property and supported encodings)
    /// - [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) (`alignment` and `alignmentUnits`)
    /// - [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168) (`binaryDecimalVirtualPoint`)
    /// - [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172) (`binaryBooleanTrueRep`/`FalseRep`, `textBooleanTrueRep`/`FalseRep`)
    pub(super) fn validate_boolean_and_framing_resolved(
        &self,
        elem: &XsdElement,
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        // Extract the lexical property scope and lowered type; other fields are unused here.
        let crate::compiler::lower::element::ResolvedValidationArgs {
            elem_scope,
            compiled_type,
            ..
        } = *args;
        // Skip physical boolean checks for computed elements (`dfdl:inputValueCalc`), which have no wire bytes.
        if resolved_props.input_value_calc_prop.is_none() {
            // Only simple `xs:boolean` elements require `binaryBoolean*Rep` or `textBoolean*Rep`.
            if let CompiledType::Simple(st) = compiled_type {
                if matches!(st, dfdl_core::infoset::DfdlSimpleType::Boolean) {
                    // Default DFDL representation when unspecified in scope is `"text"`.
                    let rep = elem_scope
                        .get_property(PropertyKey::Representation)
                        .unwrap_or("text");
                    if rep == "binary" {
                        // Both `binaryBooleanTrueRep` and `binaryBooleanFalseRep` are mandatory for binary booleans.
                        let true_rep = elem_scope.get_property(PropertyKey::BinaryBooleanTrueRep);
                        if true_rep.is_none() {
                            // Missing `binaryBooleanTrueRep` cannot be recovered by default values in DFDL.
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property binaryBooleanTrueRep is not defined.",
                        ));
                        }
                        let false_rep = elem_scope.get_property(PropertyKey::BinaryBooleanFalseRep);
                        if false_rep.is_none() {
                            // Missing `binaryBooleanFalseRep` leaves `false` representation undefined.
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property binaryBooleanFalseRep is not defined.",
                        ));
                        }
                        // Validate `binaryBooleanTrueRep` syntax: expressions defer to runtime, empty literals
                        // represent any-non-false fallback, and numeric literals must be non-negative and fit in width.
                        if let Some(tr_raw) = true_rep {
                            match dfdl_core::expr::PropertySyntax::parse(tr_raw) {
                                // Runtime DFDL expression `{...}`: defer numeric and width checks to runtime.
                                dfdl_core::expr::PropertySyntax::Expression(_) => {}
                                // Malformed `{...` without closing brace is an immediate schema definition error.
                                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                                    return Err(
                                        dfdl_core::expr::PropertySyntax::unterminated_error(u),
                                    );
                                }
                                dfdl_core::expr::PropertySyntax::Literal(tr_lit) => {
                                    let tr_t = tr_lit.trim();
                                    // An empty `binaryBooleanTrueRep=""` is permitted in DFDL (matches any value != falseRep).
                                    if !tr_t.is_empty() {
                                        // Parse as signed `i128` first so negative literals produce a dedicated message.
                                        let Ok(val) = tr_t.parse::<i128>() else {
                                            return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!("Schema Definition Error: Invalid binaryBooleanTrueRep '{}'", tr_raw),
                                        ));
                                        };
                                        // DFDL binary boolean representations are unsigned integers (`>= 0`).
                                        if val < 0 {
                                            return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!("Schema Definition Error: binaryBooleanTrueRep ({}) must be non-negative", tr_raw),
                                        ));
                                        }
                                        // When a static length is known, ensure the literal fits in `2^bits - 1`.
                                        if let Some(len) = resolved_props.length {
                                            // Convert `length` to bits according to `lengthUnits` (bytes scale by 8).
                                            let bits = match resolved_props.length_units {
                                                dfdl_sir::types::LengthUnits::Bits => len,
                                                _ => len.saturating_mul(8),
                                            };
                                            // Guard `1u128 << bits` against shift overflow when `bits >= 127`.
                                            // Casting `val as u128` is lossless because `val >= 0` was verified above.
                                            if bits > 0
                                                && bits < 127
                                                && (val as u128) >= (1u128 << bits)
                                            {
                                                return Err(DFDLError::new(
                                                DFDLErrorKind::SchemaDefinition,
                                                &alloc::format!("Schema Definition Error: binaryBooleanTrueRep ({}) exceeds width of {} bits", tr_raw, bits),
                                            ));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Validate `binaryBooleanFalseRep`: unlike `trueRep`, `falseRep` cannot be empty (`""`)
                        // and must parse as a non-negative integer fitting inside the resolved bit width.
                        if let Some(fr_raw) = false_rep {
                            match dfdl_core::expr::PropertySyntax::parse(fr_raw) {
                                // Runtime DFDL expression `{...}`: value validation happens during evaluation.
                                dfdl_core::expr::PropertySyntax::Expression(_) => {}
                                // Report unterminated expression braces as a schema definition error.
                                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                                    return Err(
                                        dfdl_core::expr::PropertySyntax::unterminated_error(u),
                                    );
                                }
                                dfdl_core::expr::PropertySyntax::Literal(fr_lit) => {
                                    let fr_t = fr_lit.trim();
                                    // Unlike `trueRep`, an empty `falseRep` fails `parse::<i128>()` and is rejected.
                                    let Ok(val) = fr_t.parse::<i128>() else {
                                        return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!("Schema Definition Error: Invalid binaryBooleanFalseRep '{}'", fr_raw),
                                    ));
                                    };
                                    // Reject negative integer literals for `binaryBooleanFalseRep`.
                                    if val < 0 {
                                        return Err(DFDLError::new(
                                        DFDLErrorKind::SchemaDefinition,
                                        &alloc::format!("Schema Definition Error: binaryBooleanFalseRep ({}) must be non-negative", fr_raw),
                                    ));
                                    }
                                    // Check bit-width fit when static element length is present.
                                    if let Some(len) = resolved_props.length {
                                        // Normalize length to bits (`LengthUnits::Bytes` multiplies by 8).
                                        let bits = match resolved_props.length_units {
                                            dfdl_sir::types::LengthUnits::Bits => len,
                                            _ => len.saturating_mul(8),
                                        };
                                        // Avoid shifting `u128` by 127+ bits; check `val < 2^bits`.
                                        // `val >= 0` was enforced above, so `val as u128` preserves value.
                                        if bits > 0
                                            && bits < 127
                                            && (val as u128) >= (1u128 << bits)
                                        {
                                            return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!("Schema Definition Error: binaryBooleanFalseRep ({}) exceeds width of {} bits", fr_raw, bits),
                                        ));
                                        }
                                    }
                                }
                            }
                        }
                        // When both resolved reps are concrete integer values, they must be distinct so parsing is unambiguous.
                        if let (
                            dfdl_sir::types::BinaryBooleanRep::Value(t),
                            dfdl_sir::types::BinaryBooleanRep::Value(f),
                        ) = (
                            resolved_props.binary_boolean_true_rep(),
                            resolved_props.binary_boolean_false_rep(),
                        ) {
                            if t == f {
                                // Equal true and false integer codes would make binary decoding ambiguous.
                                return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: binaryBooleanTrueRep ({}) and binaryBooleanFalseRep ({}) cannot be equal",
                                    t, f
                                ),
                            ));
                            }
                        }
                    } else if rep == "text" {
                        // Both `textBooleanTrueRep` and `textBooleanFalseRep` are required for text booleans.
                        let true_rep = elem_scope.get_property(PropertyKey::TextBooleanTrueRep);
                        if true_rep.is_none() {
                            // Fail early if `textBooleanTrueRep` is absent from all enclosing scopes.
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textBooleanTrueRep is not defined.",
                        ));
                        }
                        let false_rep = elem_scope.get_property(PropertyKey::TextBooleanFalseRep);
                        if false_rep.is_none() {
                            // Fail early if `textBooleanFalseRep` is absent from all enclosing scopes.
                            return Err(DFDLError::new_static(
                            DFDLErrorKind::SchemaDefinition,
                            "Schema Definition Error: Property textBooleanFalseRep is not defined.",
                        ));
                        }
                        // Note: only unpadded `explicit`-length text booleans require identical token widths;
                        // padded or delimited booleans allow distinct lengths across `trueRep`/`falseRep` tokens.
                        if let (Some(tr), Some(fr)) = (true_rep, false_rep) {
                            // Parse both properties to catch unterminated DFDL `{...` expressions before literal checks.
                            let tr_syn = dfdl_core::expr::PropertySyntax::parse(tr);
                            let fr_syn = dfdl_core::expr::PropertySyntax::parse(fr);
                            if let dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) =
                                tr_syn
                            {
                                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                            }
                            if let dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) =
                                fr_syn
                            {
                                return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                            }
                            // Extract literal strings; `None` indicates a runtime expression, which skips static checks.
                            let tr_lit = tr_syn.as_literal();
                            let fr_lit = fr_syn.as_literal();
                            // Literal DFDL whitespace-separated token lists must contain at least one token.
                            if tr_lit.is_some_and(|s| s.split_whitespace().next().is_none()) {
                                return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:textBooleanTrueRep cannot be empty",
                            ));
                            }
                            if fr_lit.is_some_and(|s| s.split_whitespace().next().is_none()) {
                                return Err(DFDLError::new_static(
                                DFDLErrorKind::SchemaDefinition,
                                "Schema Definition Error: dfdl:textBooleanFalseRep cannot be empty",
                            ));
                            }
                            // When both reps are static literals, decode DFDL character entities and cross-check tokens.
                            if let (Some(tr_lit), Some(fr_lit)) = (tr_lit, fr_lit) {
                                // Split each property as a DFDL list of space-separated tokens and expand `%...;` entities.
                                let tr_tokens: Vec<alloc::string::String> = tr_lit
                                    .split_whitespace()
                                    .map(
                                        dfdl_core::expr::properties::decode_dfdl_character_entities,
                                    )
                                    .collect();
                                let fr_tokens: Vec<alloc::string::String> = fr_lit
                                    .split_whitespace()
                                    .map(
                                        dfdl_core::expr::properties::decode_dfdl_character_entities,
                                    )
                                    .collect();
                                // Reject any overlapping token between true and false lists (case-insensitive if `ignoreCase="yes"`).
                                for t_tok in &tr_tokens {
                                    for f_tok in &fr_tokens {
                                        let overlap = if resolved_props.ignore_case {
                                            dfdl_core::expr::properties::entities::eq_ignore_case(
                                                t_tok, f_tok,
                                            )
                                        } else {
                                            t_tok == f_tok
                                        };
                                        if overlap {
                                            // Ambiguous token appearing in both `trueRep` and `falseRep` lists.
                                            return Err(DFDLError::new(
                                            DFDLErrorKind::SchemaDefinition,
                                            &alloc::format!(
                                                "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep cannot contain identical token '{}'",
                                                t_tok
                                            ),
                                        ));
                                        }
                                    }
                                }
                                // Per DFDL 1.0 §13.10, with `lengthKind="explicit"` and `textPadKind="none"`,
                                // all true/false tokens must have identical length in the declared `lengthUnits`.
                                // Read canonical `resolved_props` so defaults match `dfdl-hir`.
                                if resolved_props.length_kind
                                    == dfdl_sir::types::LengthKind::Explicit
                                    && resolved_props.text_pad_kind
                                        == dfdl_sir::types::TextPadKind::None
                                {
                                    // Default `lengthUnits` for text elements is `"bytes"`.
                                    let len_units = elem_scope
                                        .get_property(PropertyKey::LengthUnits)
                                        .unwrap_or("bytes");
                                    // Measure token length either in Unicode scalar characters or encoded bytes.
                                    // Byte-based comparison encodes each decoded token with the resolved charset
                                    // so multi-byte UTF-8/UTF-16 characters are measured at their wire byte width.
                                    let measure = |tok: &str| {
                                        if len_units == "characters" {
                                            tok.chars().count()
                                        } else {
                                            resolved_props.encoding.encode_text_string(tok).len()
                                        }
                                    };
                                    // Collect measured lengths across both true and false token lists and verify uniformity.
                                    let mut all_lens: Vec<usize> =
                                        tr_tokens.iter().map(|s| measure(s)).collect();
                                    all_lens.extend(fr_tokens.iter().map(|s| measure(s)));
                                    // Compare every token's measured length against the first token's length.
                                    if all_lens
                                        .first()
                                        .is_some_and(|first| all_lens.iter().any(|l| l != first))
                                    {
                                        return Err(DFDLError::new_static(
                                        DFDLErrorKind::SchemaDefinition,
                                        "Schema Definition Error: dfdl:textBooleanTrueRep and dfdl:textBooleanFalseRep must have the same length",
                                    ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Check whether `dfdl:encoding` is a runtime expression; report unterminated braces immediately.
        let enc_is_expr = match elem_scope.get_property(PropertyKey::Encoding) {
            Some(e) => match dfdl_core::expr::PropertySyntax::parse(e) {
                // Dynamic encoding expression: suppress static `bitOrder` checks below.
                dfdl_core::expr::PropertySyntax::Expression(_) => true,
                // Static literal encoding name: subject to compile-time `bitOrder` checks.
                dfdl_core::expr::PropertySyntax::Literal(_) => false,
                // Unterminated `{...` in `dfdl:encoding` is always a schema definition error.
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
            },
            // Unset in scope (inherits default): treated as static.
            None => false,
        };

        // Validate `dfdl:alignment` when present: allow expressions, `"implicit"`, or integers in `[1..=2^30]`,
        // requiring a power of two when `alignmentUnits="bytes"`.
        if let Some(align_raw) = elem_scope.get_property(PropertyKey::Alignment) {
            match dfdl_core::expr::PropertySyntax::parse(align_raw) {
                // Runtime expression `{...}`: defer alignment factor validation to runtime.
                dfdl_core::expr::PropertySyntax::Expression(_) => {}
                // Reject malformed `{...` expressions in `dfdl:alignment`.
                dfdl_core::expr::PropertySyntax::UnterminatedExpression(u) => {
                    return Err(dfdl_core::expr::PropertySyntax::unterminated_error(u));
                }
                dfdl_core::expr::PropertySyntax::Literal(align_lit) => {
                    let align_t = align_lit.trim();
                    // `"implicit"` delegates alignment to the element's representation and encoding defaults.
                    if align_t != "implicit" {
                        // Byte alignments must be powers of 2; bit alignments may be any positive integer `<= 2^30`.
                        let valid_align = align_t.parse::<usize>().is_ok_and(|n| {
                            n > 0
                                && n <= (1usize << 30)
                                && (resolved_props.alignment_units
                                    != dfdl_sir::types::AlignmentUnits::Bytes
                                    || n.is_power_of_two())
                        });
                        if !valid_align {
                            // Zero, negative, non-numeric, > 2^30, or non-power-of-two byte alignment.
                            return Err(DFDLError::new(
                                DFDLErrorKind::SchemaDefinition,
                                &alloc::format!(
                                    "Schema Definition Error: dfdl:alignment '{}' must be 'implicit' or a power of 2 <= 2^30 on element '{}'",
                                    align_raw, elem.name.local_name
                                ),
                            ));
                        }
                    }
                }
            }
        }

        // Fetch `byteOrder` and `representation` directly from scope to check binary `byteOrder` presence.
        // Inspecting `elem_scope` (rather than `resolved_props.byte_order`) distinguishes an explicitly
        // configured property from a fallback default in `ResolvedProperties`.
        let byte_order = elem_scope.get_property(PropertyKey::ByteOrder);
        let rep = elem_scope
            .get_property(PropertyKey::Representation)
            .unwrap_or("text");

        // Physical binary simple elements require an explicit or inherited `dfdl:byteOrder`.
        // Complex types and `inputValueCalc` elements do not read binary scalar bytes directly.
        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.input_value_calc_prop.is_none()
            && rep == "binary"
            && byte_order.is_none()
        {
            return Err(DFDLError::new_static(
                DFDLErrorKind::SchemaDefinition,
                "Schema Definition Error: Property byteOrder is not defined",
            ));
        }
        // Multi-byte fixed-endian Unicode encodings (UTF-16BE/LE, UTF-32BE/LE) prohibit LSBF bit order
        // per DFDL 1.0 §11.1 because code units span multiple bytes with fixed byte-level endianness.
        // Generic `Utf16`/`Utf32` (whose endianness comes from `byteOrder`) and 8-bit encodings are unaffected.
        let enc_forbids_lsbf =
            resolved_props.encoding.is_utf16() || resolved_props.encoding.is_utf32();
        // Reject `bitOrder="leastSignificantBitFirst"` on physical text simple elements using UTF-16/UTF-32.
        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.input_value_calc_prop.is_none()
            && !enc_is_expr
            && resolved_props.representation == dfdl_sir::types::Representation::Text
            && enc_forbids_lsbf
            && resolved_props.bit_order == dfdl_core::io::traits::BitOrder::LeastSignificantBitFirst
        {
            return Err(DFDLError::new(
                DFDLErrorKind::SchemaDefinition,
                &alloc::format!(
                    "Schema Definition Error: dfdl:bitOrder='leastSignificantBitFirst' is not allowed with encoding '{}' on element '{}'",
                    resolved_props.encoding, elem.name.local_name
                ),
            ));
        }

        // Enforce Daffodil/compiler tunable limits `[-200..=200]` on literal `binaryDecimalVirtualPoint`.
        // Non-numeric strings or DFDL expressions fail `parse::<i32>()` and are skipped here.
        if let Some(bdvp_str) = elem_scope.get_property(PropertyKey::BinaryDecimalVirtualPoint) {
            if let Ok(bdvp) = bdvp_str.trim().parse::<i32>() {
                if bdvp > 200 {
                    // Positive virtual decimal shifts beyond +200 exceed supported precision bounds.
                    let msg = alloc::format!(
                        "Schema Definition Error: Tunable Limit Exceeded Error: Property binaryDecimalVirtualPoint {} is greater than limit 200",
                        bdvp
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                } else if bdvp < -200 {
                    // Negative virtual decimal shifts below -200 exceed supported precision bounds.
                    let msg = alloc::format!(
                        "Schema Definition Error: Tunable Limit Exceeded Error: Property binaryDecimalVirtualPoint {} is less than limit -200",
                        bdvp
                    );
                    return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
                }
            }
        }

        // All framing, boolean, alignment, and text-pattern checks passed.
        Ok(())
    }
}

impl SchemaCompiler<'_> {
    /// Validates mandatory text encoding alignment and `dfdl:textNumberPattern` pad specifiers.
    ///
    /// Performs two post-resolution checks on simple elements:
    /// 1. **Mandatory text alignment**: For physical simple text elements (not `inputValueCalc`,
    ///    not `repType`/`repSimpleType`-backed, not `alignmentKind="manual"`, and not sub-byte
    ///    encodings where `char_bits().is_some()`), when `alignmentUnits="bits"`, `alignment`
    ///    must be an exact multiple of `encoding_mandatory_alignment_bits(encoding)` (e.g., 8 bits
    ///    for UTF-8/ASCII, 16 bits for UTF-16, 32 bits for UTF-32).
    /// 2. **Text number pattern pad specifiers**: For numeric elements with `representation="text"`,
    ///    scans `dfdl:textNumberPattern` outside single-quoted literals (`'...'`, with `''` as an
    ///    escaped quote) and rejects any subpattern (delimited by `;`) containing more than one
    ///    `*<padChar>` specifier.
    ///
    /// # Edge Cases & Preconditions
    ///
    /// - Elements backed by `repType` or `repSimpleType` have a logical text type over a
    ///   separate physical representation, so text encoding mandatory alignment does not apply.
    /// - Elements with `alignmentKind="manual"` explicitly opt out of implicit/mandatory
    ///   encoding alignment checks.
    /// - Sub-byte encodings (`char_bits().is_some()`, such as 5/6/7-bit packed ASCII or
    ///   hex/octal/bits) have no byte-multiple alignment requirement.
    /// - Inside `dfdl:textNumberPattern`, `;` separates positive and negative subpatterns, each
    ///   independently allowed at most one `*<padChar>` specifier; quoted `'...'` literals and
    ///   escaped `''` apostrophes are ignored so literal `*` or `;` characters do not trigger
    ///   false positives.
    ///
    /// # Arguments
    ///
    /// * `args` - Borrowed `ResolvedValidationArgs` carrying `compiled_type`.
    /// * `resolved_props` - Resolved IR properties supplying representation, alignment, encoding,
    ///   `repType`, and `textNumberPattern`.
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` when mandatory alignment and `textNumberPattern` padding syntax are valid.
    ///
    /// # Errors
    ///
    /// Returns `DFDLError` with `DFDLErrorKind::SchemaDefinition` if bit alignment is not a multiple
    /// of the encoding's mandatory alignment or if a `textNumberPattern` subpattern has multiple `*`
    /// pad specifiers.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §12.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570146) (Mandatory alignment for text encodings)
    /// - [DFDL 1.0 §13.6.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570166) (`textNumberPattern` syntax and padding)
    pub(super) fn validate_text_alignment_and_pattern_resolved(
        args: &crate::compiler::lower::element::ResolvedValidationArgs<'_>,
        resolved_props: &ResolvedProperties,
    ) -> DFDLResult<()> {
        // Extract the lowered type to distinguish simple text elements and numeric types.
        let crate::compiler::lower::element::ResolvedValidationArgs { compiled_type, .. } = *args;
        // Enforce mandatory encoding bit alignment for physical simple text elements whose
        // alignment is specified in bits and not manually overridden or backed by `repType`.
        // Sub-byte encodings (`char_bits().is_some()`) align on arbitrary bit boundaries and skip this check.
        // Byte-unit alignments (`AlignmentUnits::Bytes`) are omitted here because byte multiples (>= 8 bits)
        // are handled separately or already exceed 8-bit encodings; UTF-16/32 byte-unit checks live elsewhere.
        if matches!(compiled_type, CompiledType::Simple(_))
            && resolved_props.representation == dfdl_sir::types::Representation::Text
            && resolved_props.input_value_calc_prop.is_none()
            && resolved_props.rep_type().is_none()
            && resolved_props.rep_simple_type().is_none()
            && resolved_props.alignment_units == dfdl_sir::types::AlignmentUnits::Bits
            && resolved_props.alignment_kind != dfdl_sir::types::AlignmentKind::Manual
            && resolved_props.encoding.char_bits().is_none()
        {
            // Query the encoding's required alignment granularity in bits (8, 16, or 32).
            let mta_bits =
                dfdl_core::encoding::encoding_mandatory_alignment_bits(resolved_props.encoding);
            // Bit alignment must evenly divide by the encoding's mandatory alignment width.
            if !resolved_props.alignment.is_multiple_of(mta_bits) {
                // Format encoding name in uppercase to match DFDL diagnostic conventions.
                let enc_upper = alloc::format!("{}", resolved_props.encoding).to_ascii_uppercase();
                let msg = alloc::format!(
                    "Schema Definition Error: The given alignment ({} bits) must be a multiple of the encoding specified alignment ({} bits) for String when representation='text' (Encoding: {})",
                    resolved_props.alignment,
                    mta_bits,
                    enc_upper
                );
                return Err(DFDLError::new(DFDLErrorKind::SchemaDefinition, &msg));
            }
        }

        // Validate `textNumberPattern` pad specifiers on text-encoded numeric simple elements.
        if resolved_props.representation == dfdl_sir::types::Representation::Text
            && matches!(compiled_type, CompiledType::Simple(ref st) if st.is_numeric())
        {
            if let Some(pat) = resolved_props.text_number_pattern() {
                // Track single-quoted literal spans and per-subpattern `*` pad-specifier counts.
                let mut in_quote = false;
                let mut pad_count = 0usize;
                let mut chars = pat.chars().peekable();
                // Scan character by character so quoted sections and `*<padChar>` pairs are parsed accurately.
                while let Some(ch) = chars.next() {
                    if ch == '\'' {
                        // Doubled `''` inside a quoted literal represents a literal apostrophe, not quote toggle.
                        if in_quote && chars.peek() == Some(&'\'') {
                            let _ = chars.next();
                        } else {
                            // Entering or leaving a quoted literal segment.
                            in_quote = !in_quote;
                        }
                    } else if !in_quote {
                        // `;` separates positive and negative subpatterns, each allowed its own single pad specifier.
                        if ch == ';' {
                            // Reset pad specifier count for the negative subpattern.
                            pad_count = 0;
                        } else if ch == '*' {
                            // `*` consumes the immediately following pad character (`*x`), so skip it before continuing
                            // (this prevents `*'` or `**` from being misinterpreted as an extra quote or pad marker).
                            pad_count = pad_count.saturating_add(1);
                            let _ = chars.next();
                            if pad_count > 1 {
                                // At most one pad specifier is legal per subpattern in DFDL 1.0 §13.6.1.
                                return Err(DFDLError::new_static(
                                    DFDLErrorKind::SchemaDefinition,
                                    "Schema Definition Error: Invalid textNumberPattern: multiple pad specifiers",
                                ));
                            }
                        }
                    }
                }
            }
        }

        // All framing, boolean, alignment, and text-pattern checks passed.
        Ok(())
    }
}
