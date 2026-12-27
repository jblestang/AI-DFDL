//! SIR-native `dfdl:property()` lookup and pre-compiled AST resolution.
//!
//! Authoritative single-source implementation of DFDL 1.0 §18.5.3
//! `dfdl:property($propertyName)` lookup and pre-compiled AST resolution
//! purely from lowered SIR pools (`FramingPlan`, `TextFormatPlan`,
//! `BinaryFormatPlan`, `CalendarPlan`, `ExtendedFramingPlan`,
//! `PropertyIntrospectionPlan`, `NilPlan`, `CompiledEscapeScheme`, and
//! `TermExprPlan`) without consulting HIR property storage (`AUD-21`).
//!
//! # Architecture Role
//!
//! During XPath evaluation, `eval_dfdl_property` in `expr/eval/functions/dfdl.rs`
//! evaluates `dfdl:property($propertyName)` against the active `SemanticSchema`
//! term using a two-step SIR lookup:
//!
//! ```text
//! dfdl:property($propertyName)
//!   |-- 1. SemanticSchema::lookup_dfdl_property_ast(term_id, prop_name)
//!   |        `-- Some(&ExprAst)  --> evaluate dynamic `{ expr }` with cycle guard
//!   `-- 2. SemanticSchema::lookup_dfdl_property(term_id, prop_name)
//!            `-- Ok(Cow<str>)    --> static, default, or raw property string
//! ```
//!
//! # Key Invariants
//!
//! - **Unprefixed Property Keys Only**: Per DFDL 1.0 §18.5.3, property names
//!   containing `:` (namespace-prefixed QNames) are rejected before key lookup.
//! - **Default-Elision Reconstruction**: Optional SIR pool entries (`text_format`,
//!   `binary_format`, `calendar`, `nil_plan`, `property_introspection`) are
//!   omitted (`None`) during lowering when all fields equal DFDL defaults. Each
//!   lookup arm reconstructs the canonical DFDL default string when its pool
//!   entry is absent.
//! - **Canonical-Owner Delegation**: Properties owned on hot/structural SIR
//!   plans (`SequencePlan`, `ChoicePlan`, `OccurrencePlan`, `StaticDelimId`) are
//!   read from the term's `SemanticTermKind` or `StaticDelimId` first, falling
//!   back to `PropertyIntrospectionPlan` when inherited onto non-owner terms.
//! - **Zero Runtime Re-Parsing**: Dynamic `{ expr }` properties resolve directly
//!   to pre-compiled `ExprAst` handles in `TermExprPlan` or `CompiledEscapeScheme`.
//!
//! # Pool Ownership & Fallback Matrix
//!
//! - `FramingPlan`: Hot static properties (`bitOrder`, `utf16Width`, `ignoreCase`,
//!   `alignmentKind`, `lengthKind`, `lengthUnits`, `representation`, `textPadKind`,
//!   `textTrimKind`, `textOutputMinLength`, `truncateSpecifiedLengthString`,
//!   `emptyValueDelimiterPolicy`, `emptyElementParsePolicy`,
//!   `documentFinalTerminatorCanBeMissing`, `parseUnparsePolicy`), static fallback
//!   `byteOrder`/`encodingId`, constant `explicitLength`, `fillByte`, and
//!   `DelimiterKind` handles (`initiator`, `terminator`, `separator`).
//! - `PropertyIntrospectionPlan`: Cold reflection-only metadata (`alignment`,
//!   `alignmentUnits`, `alignmentIsImplicit`, `leadingSkip`, `trailingSkip`,
//!   `encodingErrorPolicyDefined`, `fillByteRaw`, `hiddenGroupRef`,
//!   `escapeSchemeRef`, `choiceDispatchKey`, `choiceBranchKey`, raw `{ expr }`
//!   strings, IVC/OVC `is_expr` gates, and inherited non-owner group/occurrence
//!   properties).
//! - `ExtendedFramingPlan`: Rare operational properties (`outputNewLine`,
//!   `lengthPattern`, `prefixLengthType`, `prefixIncludesPrefixLength`,
//!   `occursStopValue`).
//! - `TextFormatPlan`: String, text number, text boolean, and bidi formatting.
//! - `BinaryFormatPlan`: Binary/packed/BCD number, float, and binary boolean rules.
//! - `CalendarPlan`: Text and binary calendar/date/time formatting rules.
//! - `NilPlan`: `nilKind`, `nilValue`, and `nilValueDelimiterPolicy`.
//! - `CompiledEscapeScheme`: Escape scheme kind, characters, block delimiters,
//!   extra escaped characters, and retention/generation policies.
//! - `SemanticTermKind` / `OccurrencePlan`: Canonical owner storage for
//!   `sequenceKind`, `separatorPosition`, `separatorSuppressionPolicy`,
//!   `initiatedContent`, `choiceLengthKind`, `choiceLength`, `occursCountKind`,
//!   `occursCount`, and `useNilForDefault`.
//!
//! # Edge-Case Semantics
//!
//! - **Empty vs Undefined Delimiters**: `DelimiterKind::None` returns `Ok("")`
//!   when the corresponding `*_defined` flag is `true` (explicit `""` attribute),
//!   and `Err(SchemaDefinition)` when `false` (property never in scope).
//! - **`fillByte` Formatting**: Preserves raw entity/character text from
//!   `PropertyIntrospectionPlan::fill_byte_raw` when available; otherwise checks
//!   `fill_byte_defined` and formats printable ASCII bytes directly or other
//!   bytes as DFDL `%#rXX;` hex-byte entities.
//! - **Implicit Alignment Sentinel**: Returns `"implicit"` when
//!   `alignment_is_implicit` is `true` or `alignment == 0`, otherwise decimal text.
//! - **`decimalSigned` Precedence**: Reads `TextFormatPlan::decimal_signed`
//!   first, then `BinaryFormatPlan::decimal_signed`, defaulting to `"yes"`.
//! - **Binary Boolean Tri-State**: Distinguishes `BinaryBooleanRep::NotSpecified`
//!   (Schema Definition Error), `BinaryBooleanRep::Empty` (`""`), and
//!   `BinaryBooleanRep::Value(v)` (decimal integer string).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) / [DFDL 1.0 §7.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570085) (Escape schemes)
//! - [DFDL 1.0 §9.4.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570124) (`dfdl:parseUnparsePolicy`)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Common properties) and [DFDL 1.0 §11.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570134) (`dfdl:utf16Width`)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) / [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144) / [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149) / [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Framing, delimiters, and length)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type representation properties)
//! - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) / [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192) (Sequences and hidden groups)
//! - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) / [DFDL 1.0 §15.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570194) (Choices and dispatch keys)
//! - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) / [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (Arrays and occursCount)
//! - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` and `dfdl:outputValueCalc`)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` function)

extern crate alloc;
use alloc::borrow::Cow;
use alloc::string::String;

use crate::types::{
    BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep, BinaryNumberCheckPolicy, BinaryNumberRep,
    CalendarCheckPolicy, CalendarFirstDayOfWeek, LengthKind, NilKind, NilValueDelimiterPolicy,
    NodeId, OccursCountKind, SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind,
    TextJustification, TextNumberCheckPolicy, TextNumberRep, TextNumberRoundingMode,
    TextZonedSignStyle,
};
use dfdl_core::properties::keys::PropertyKey;
use dfdl_types::error::{DFDLError, DFDLResult};

use super::expr_plan::ExprOrigin;
use super::framing::DelimiterKind;
use super::lowering::{SemanticSchema, SemanticTermKind};

/// SIR-native `dfdl:property()` lookup and dynamic AST resolution on `SemanticSchema`.
impl SemanticSchema {
    /// Returns the pre-compiled `ExprAst` for `prop_name` when stored as a dynamic
    /// `{ expr }` expression on `term_id`.
    ///
    /// Authoritative SIR lookup using only lowered SIR expression and escape-scheme pools (`AUD-21`).
    /// Handles all 20 dynamic-capable DFDL
    /// properties (`13` `DynamicProperty` entries, `5` dedicated `ExprOrigin`
    /// entries, and `2` escape-scheme character expressions).
    ///
    /// Per OGF GFD.240 §13.11 and §13.15, `calendarPattern`, `calendarTimeZone`,
    /// and `nilValue` are static string literals (never DFDL expressions).
    ///
    /// # ExprOrigin Mapping
    ///
    /// - `ExprOrigin::DynamicProperty(name)`: 13 DFDL properties supporting runtime
    ///   `{ expr }` values (`byteOrder`, `encoding`, `outputNewLine`, `initiator`,
    ///   `terminator`, `separator`, `textStandardDecimalSeparator`,
    ///   `textStandardGroupingSeparator`, `textStandardExponentRep`,
    ///   `textBooleanTrueRep`, `textBooleanFalseRep`, `calendarLanguage`,
    ///   and `binaryFloatRep`).
    /// - Dedicated `ExprOrigin` variants: `Length`, `OccursCount`,
    ///   `InputValueCalc`, `OutputValueCalc`, and `ChoiceDispatchKey`.
    /// - `CompiledEscapeScheme`: `escapeCharacter` and `escapeEscapeCharacter`
    ///   check `CompiledEscapeScheme` AST fields before falling back to
    ///   `ExprOrigin::EscapeScheme(...)` in `TermExprPlan`.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target `NodeId` of the schema component in scope.
    /// - `prop_name`: Unprefixed DFDL property name (for example `"byteOrder"` or
    ///   `"escapeCharacter"`). Prefixed names containing `:` yield `None`.
    ///
    /// # Returns
    ///
    /// - `Some(&ExprAst)` when `prop_name` names a supported dynamic property whose
    ///   lowered expression AST is present on `term_id`.
    /// - `None` when `prop_name` is prefixed, unknown, statically valued, not
    ///   defined on `term_id`, or represents a static-only property.
    ///
    /// # Invariants & Cost
    ///
    /// - Performs `O(1)` pool-indexed lookups with zero heap allocation and zero
    ///   runtime expression parsing.
    /// - Static properties and raw-only uncompiled strings return `None` so callers
    ///   fall back to `SemanticSchema::lookup_dfdl_property`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (Escape scheme properties)
    /// - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (Dynamic `dfdl:length`)
    /// - [DFDL 1.0 §15.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570196) (`dfdl:choiceDispatchKey`)
    /// - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCount`)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (`dfdl:inputValueCalc` and `dfdl:outputValueCalc`)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` dynamic expression evaluation)
    #[must_use]
    pub fn lookup_dfdl_property_ast(
        &self,
        term_id: NodeId,
        prop_name: &str,
    ) -> Option<&dfdl_core::expr::ast::ExprAst> {
        // Reject QName-prefixed names early; only unprefixed DFDL property names match.
        // Parse against the canonical `PropertyKey` table; unknown keys return `None`.
        let key = (!prop_name.contains(':'))
            .then(|| PropertyKey::parse(prop_name))
            .flatten()?;
        // Fetch cold introspection flags to gate whether IVC/OVC strings are AST expressions.
        let pi = self.term_property_introspection(term_id);
        match key {
            // Dynamic byte order (`{ expr }` evaluating to `"bigEndian"` / `"littleEndian"`, DFDL §11).
            PropertyKey::ByteOrder => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("byteOrder"))
            }
            // Dynamic character encoding (`{ expr }` evaluating to an encoding name, DFDL §11.1).
            PropertyKey::Encoding => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("encoding"))
            }
            // Dynamic line-ending specification (`{ expr }` for `dfdl:outputNewLine`, DFDL §12.2).
            PropertyKey::OutputNewLine => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("outputNewLine"))
            }
            // Dynamic explicit length expression (`{ expr }` in `lengthUnits`, DFDL §12.3.1).
            PropertyKey::Length => self.term_expr_ast(term_id, ExprOrigin::Length),
            // Dynamic array element count expression (`{ expr }` under `occursCountKind="expression"`, DFDL §16.1).
            PropertyKey::OccursCount => self.term_expr_ast(term_id, ExprOrigin::OccursCount),
            // Dynamic initiator delimiter expression (DFDL §12.2).
            PropertyKey::Initiator => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("initiator"))
            }
            // Dynamic terminator delimiter expression (DFDL §12.2).
            PropertyKey::Terminator => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("terminator"))
            }
            // Dynamic sequence separator delimiter expression (DFDL §14.2.1).
            PropertyKey::Separator => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("separator"))
            }
            // Dynamic text number decimal separator character/string (DFDL §13.6).
            PropertyKey::TextStandardDecimalSeparator => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty("textStandardDecimalSeparator"),
            ),
            // Dynamic text number grouping separator character/string (DFDL §13.6).
            PropertyKey::TextStandardGroupingSeparator => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty("textStandardGroupingSeparator"),
            ),
            // Dynamic text number exponent marker string (DFDL §13.6).
            PropertyKey::TextStandardExponentRep => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty("textStandardExponentRep"),
            ),
            // Dynamic text boolean `true` representation token (DFDL §13.10).
            PropertyKey::TextBooleanTrueRep => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("textBooleanTrueRep"))
            }
            // Dynamic text boolean `false` representation token (DFDL §13.10).
            PropertyKey::TextBooleanFalseRep => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("textBooleanFalseRep"))
            }
            // Dynamic BCP-47 calendar locale tag (DFDL §13.11).
            PropertyKey::CalendarLanguage => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("calendarLanguage"))
            }
            // Dynamic binary float format (`"ieee"` vs `"ibm390Hex"`, DFDL §13.8).
            PropertyKey::BinaryFloatRep => {
                self.term_expr_ast(term_id, ExprOrigin::DynamicProperty("binaryFloatRep"))
            }
            // Gate `inputValueCalc` AST lookup on `input_value_calc_is_expr` so literal/non-AST fallbacks return `None`.
            PropertyKey::InputValueCalc => pi
                .is_some_and(|p| p.input_value_calc_is_expr)
                .then(|| self.term_expr_ast(term_id, ExprOrigin::InputValueCalc))
                .flatten(),
            // Gate `outputValueCalc` AST lookup on `output_value_calc_is_expr` so literal/non-AST fallbacks return `None`.
            PropertyKey::OutputValueCalc => pi
                .is_some_and(|p| p.output_value_calc_is_expr)
                .then(|| self.term_expr_ast(term_id, ExprOrigin::OutputValueCalc))
                .flatten(),
            // Dynamic choice branch dispatch key expression (DFDL §15.1.2).
            PropertyKey::ChoiceDispatchKey => {
                self.term_expr_ast(term_id, ExprOrigin::ChoiceDispatchKey)
            }
            // Dynamic `escapeCharacter` (DFDL §13.2.1): check `CompiledEscapeScheme` pool first,
            // then fall back to `ExprOrigin::EscapeScheme("escapeCharacter")` in `TermExprPlan`.
            PropertyKey::EscapeCharacter => self
                .term_escape_scheme(term_id)
                .and_then(|s| s.escape_character_ast.as_deref())
                .or_else(|| {
                    self.term_expr_ast(term_id, ExprOrigin::EscapeScheme("escapeCharacter"))
                }),
            // Dynamic `escapeEscapeCharacter` (DFDL §13.2.1): check `CompiledEscapeScheme` pool first,
            // then fall back to `ExprOrigin::EscapeScheme("escapeEscapeCharacter")` in `TermExprPlan`.
            PropertyKey::EscapeEscapeCharacter => self
                .term_escape_scheme(term_id)
                .and_then(|s| s.escape_escape_character_ast.as_deref())
                .or_else(|| {
                    self.term_expr_ast(term_id, ExprOrigin::EscapeScheme("escapeEscapeCharacter"))
                }),
            // All remaining properties are static-only or unsupported for AST evaluation.
            _ => None,
        }
    }

    /// Resolves a dynamic property AST for `dfdl:property()`, propagating any deferred
    /// lowering-time [`DeferredExprError`](crate::semantic::DeferredExprError) (`SIR-01`).
    pub fn lookup_dfdl_property_expr(
        &self,
        term_id: NodeId,
        prop_name: &str,
    ) -> DFDLResult<Option<&dfdl_core::expr::ast::ExprAst>> {
        if let Some(ast) = self.lookup_dfdl_property_ast(term_id, prop_name) {
            return Ok(Some(ast));
        }
        // Check whether lowering recorded a deferred syntax error for this property origin.
        let origin = match prop_name {
            "length" => Some(ExprOrigin::Length),
            "occursCount" => Some(ExprOrigin::OccursCount),
            "inputValueCalc" => Some(ExprOrigin::InputValueCalc),
            "outputValueCalc" => Some(ExprOrigin::OutputValueCalc),
            "choiceDispatchKey" => Some(ExprOrigin::ChoiceDispatchKey),
            "escapeCharacter" => Some(ExprOrigin::EscapeScheme("escapeCharacter")),
            "escapeEscapeCharacter" => Some(ExprOrigin::EscapeScheme("escapeEscapeCharacter")),
            "byteOrder" => Some(ExprOrigin::DynamicProperty("byteOrder")),
            "encoding" => Some(ExprOrigin::DynamicProperty("encoding")),
            "outputNewLine" => Some(ExprOrigin::DynamicProperty("outputNewLine")),
            "initiator" => Some(ExprOrigin::DynamicProperty("initiator")),
            "terminator" => Some(ExprOrigin::DynamicProperty("terminator")),
            "separator" => Some(ExprOrigin::DynamicProperty("separator")),
            "textStandardDecimalSeparator" => {
                Some(ExprOrigin::DynamicProperty("textStandardDecimalSeparator"))
            }
            "textStandardGroupingSeparator" => {
                Some(ExprOrigin::DynamicProperty("textStandardGroupingSeparator"))
            }
            "textStandardExponentRep" => {
                Some(ExprOrigin::DynamicProperty("textStandardExponentRep"))
            }
            "textBooleanTrueRep" => Some(ExprOrigin::DynamicProperty("textBooleanTrueRep")),
            "textBooleanFalseRep" => Some(ExprOrigin::DynamicProperty("textBooleanFalseRep")),
            "calendarLanguage" => Some(ExprOrigin::DynamicProperty("calendarLanguage")),
            "binaryFloatRep" => Some(ExprOrigin::DynamicProperty("binaryFloatRep")),
            _ => None,
        };
        if let Some(orig) = origin {
            if let Some(err) = self.term_expr_deferred_error(term_id, orig) {
                return Err(err.to_dfdl_error());
            }
        }
        Ok(None)
    }

    /// Resolves `dfdl:property($propertyName)` directly from lowered SIR metadata.
    ///
    /// Returns the static value, canonical DFDL default, or raw `{ expr }` /
    /// entity representation for `prop_name` on `term_id` without touching HIR.
    /// Callers evaluating `dfdl:property($propertyName)` should first check
    /// `SemanticSchema::lookup_dfdl_property_ast` so dynamic expressions evaluate
    /// against the runtime infoset instead of returning their unparsed `{ expr }`
    /// source text.
    ///
    /// # Pool Resolution & Default Reconstruction
    ///
    /// - **Dynamic Raw Overrides**: `PropertyIntrospectionPlan` preserves raw
    ///   `{ expr }` strings for `byteOrder`, `encoding`, `initiator`,
    ///   `terminator`, `separator`, `length`, `occursCount`, `inputValueCalc`,
    ///   and `outputValueCalc`; `BinaryFormatPlan` preserves `binaryFloatRep`;
    ///   `CalendarPlan` preserves `calendarPattern` and `calendarTimeZone`;
    ///   `ExtendedFramingPlan` preserves `outputNewLine`.
    /// - **Elided Pool Defaults**: When `text_fmt`, `bin_fmt`, `cal`, `nil_plan`,
    ///   or `pi` is `None` due to lowering default-elision, each arm supplies the
    ///   exact DFDL 1.0 default token (for example `"."` decimal separator, `","`
    ///   grouping separator, `"Right"` number justification, `"Left"` string/
    ///   boolean/calendar justification, `"10"` base, `"yes"` DST observation,
    ///   `1` days-in-first-week, `53` century-start).
    /// - **Canonical-Owner Delegation**: `sequenceKind`, `separatorPosition`,
    ///   `separatorSuppressionPolicy`, `initiatedContent`, `choiceLengthKind`,
    ///   `choiceLength`, `occursCountKind`, `occursCount`, and `useNilForDefault`
    ///   read from `SemanticTermKind` or `OccurrencePlan` on their owning term
    ///   kind and fall back to `PropertyIntrospectionPlan` when inherited onto
    ///   other terms.
    /// - **Single Source of Truth**: Authoritative `dfdl:property` implementation
    ///   backed by `O(1)` pool-indexed lookups over static, inherited, and dynamic properties.
    ///
    /// # Arguments
    ///
    /// - `term_id`: Target `NodeId` of the schema component whose resolved
    ///   properties are queried.
    /// - `prop_name`: Unprefixed DFDL property name (such as `"length"`,
    ///   `"encoding"`, or `"separator"`).
    ///
    /// # Returns
    ///
    /// A `Cow<'_, str>` borrowing static enum/pool strings whenever possible and
    /// allocating only for formatted integers (`alignment`, `leadingSkip`,
    /// `trailingSkip`, `length`, `textOutputMinLength`, `textStandardBase`,
    /// `binaryDecimalVirtualPoint`, `binaryBooleanTrueRep`, `binaryBooleanFalseRep`,
    /// `calendarDaysInFirstWeek`, `calendarCenturyStart`, `choiceLength`,
    /// `occursCount`), non-raw `fillByte` formatting, and space-joined
    /// `extraEscapedCharacters`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::SchemaDefinition` when:
    /// - `prop_name` contains a namespace prefix (`:`) or is not a recognized
    ///   `PropertyKey`.
    /// - `term_id` does not resolve to a `SemanticTerm`.
    /// - A non-defaulted optional property is absent on `term_id` (for example,
    ///   `initiator`/`terminator`/`separator` with `*_defined == false`,
    ///   `encodingErrorPolicy` with `encoding_error_policy_defined == false`,
    ///   `fillByte` with `fill_byte_defined == false`, absent escape scheme,
    ///   absent `nilValue`, or optional pattern/dispatch/calc properties).
    ///
    /// # Complexity & Parity
    ///
    /// - Performs `O(1)` pool-indexed lookups with no HIR fallback.
    /// - Verified for 1:1 parity against `ResolvedProperties::lookup_dfdl_property`
    ///   across static, inherited, and dynamic properties (`semantic/tests.rs`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Common properties)
    /// - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing and length properties)
    /// - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type properties)
    /// - [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) (Sequence properties)
    /// - [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193) (Choice properties)
    /// - [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) (Occurrence properties)
    /// - [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Calculated value properties)
    /// - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property` function)
    pub fn lookup_dfdl_property(
        &self,
        term_id: NodeId,
        prop_name: &str,
    ) -> DFDLResult<Cow<'_, str>> {
        // Construct a uniform Schema Definition Error for undefined or unresolvable properties.
        let sde = || {
            // Format diagnostic message matching `ResolvedProperties::lookup_dfdl_property`.
            let msg = alloc::format!(
                "Schema Definition Error: Property '{}' is not defined on this schema component",
                prop_name
            );
            DFDLError::sde(dfdl_types::SdeKind::General, &msg)
        };
        // Format boolean flags as DFDL's canonical `"yes"` / `"no"` string tokens.
        let yes_no = |b: bool| Cow::Borrowed(if b { "yes" } else { "no" });
        // Enforce DFDL §18.5.3 unprefixed property naming before parsing the property key.
        // Reject QName-prefixed names (`:`) and unknown property identifiers with SDE.
        let key = (!prop_name.contains(':'))
            .then(|| PropertyKey::parse(prop_name))
            .flatten()
            .ok_or_else(sde)?;
        // Resolve the target `SemanticTerm` or raise SDE for an invalid `NodeId`.
        let term = self.semantic_term(term_id).ok_or_else(sde)?;
        // Borrow hot framing metadata stored inline on every `SemanticTerm`.
        let framing = &term.framing;
        // Prefetch optional cold/deduplicated SIR plans (`None` when all fields match defaults):
        // Rare framing features (`outputNewLine`, `lengthPattern`, `prefixLengthType`, `occursStopValue`).
        let ext = self.term_extended_framing(term_id);
        // Cold reflection metadata (`alignment`, skip counts, raw `{ expr }` strings, non-owner fallbacks).
        let pi = self.term_property_introspection(term_id);
        // Reject properties that were never defined in scope rather than returning fallback defaults.
        if !pi.is_none_or(|p| p.defined_properties.contains(key)) {
            return Err(sde());
        }
        // String, text-number, text-boolean, and bidi formatting plan (`None` = defaults).
        let text_fmt = self.term_text_format(term_id);
        // Binary/packed/BCD number, float, and binary-boolean formatting plan (`None` = defaults).
        let bin_fmt = self.term_binary_format(term_id);
        // Text and binary calendar formatting plan (`None` = defaults).
        let cal = self.term_calendar(term_id);
        // Nillable matching and delimiter policy plan (`None` = defaults).
        let nil_plan = self.term_nil_plan(term_id);

        match key {
            // §11 Common
            // Prefer raw `{ expr }` expression text when `byteOrder` is dynamic; otherwise static enum.
            PropertyKey::ByteOrder => Ok(Cow::Borrowed(
                pi.and_then(|p| p.byte_order_raw.as_deref())
                    .unwrap_or_else(|| framing.byte_order.as_str()),
            )),
            // Static bit order within bytes (`mostSignificantBitFirst` or `leastSignificantBitFirst`).
            PropertyKey::BitOrder => Ok(Cow::Borrowed(framing.bit_order.as_str())),
            // Prefer raw `{ expr }` text when `encoding` is dynamic; otherwise resolve interned EncodingId.
            PropertyKey::Encoding => Ok(Cow::Borrowed(
                pi.and_then(|p| p.encoding_raw.as_deref())
                    .unwrap_or_else(|| self.encoding(framing.encoding_id).as_str()),
            )),
            // Guard `encodingErrorPolicy` with `encoding_error_policy_defined`: when `pi` is `None`,
            // default elision implies `encoding_error_policy_defined == true` per `PropertyIntrospectionPlan::default`.
            PropertyKey::EncodingErrorPolicy => {
                // Reject schema components where `encodingErrorPolicy` was never in scope.
                if !pi.is_none_or(|p| p.encoding_error_policy_defined) {
                    Err(sde())
                } else {
                    // Map boolean error flag to DFDL `"error"` / `"replace"` tokens.
                    Ok(Cow::Borrowed(if framing.encoding_error_policy_error {
                        "error"
                    } else {
                        "replace"
                    }))
                }
            }
            // UTF-16 code unit handling (`fixed` vs `variable`, DFDL §11.1).
            PropertyKey::Utf16Width => Ok(Cow::Borrowed(framing.utf16_width.as_str())),
            // Case-insensitive delimiter/literal matching flag (`"yes"` / `"no"`).
            PropertyKey::IgnoreCase => Ok(yes_no(framing.ignore_case)),

            // §12.1–§12.2 Framing & Delimiters
            // Return `"implicit"` when alignment was declared implicit (or 0 sentinel); else integer.
            PropertyKey::Alignment => {
                // Distinguish explicit `alignment="1"` from `alignment="implicit"`.
                let is_implicit = pi.is_some_and(|p| p.alignment_is_implicit);
                // Default-elided `PropertyIntrospectionPlan` implies byte alignment `1`.
                let align_raw = pi.map_or(1, |p| p.alignment);
                // Map `alignment="implicit"` or sentinel `0` to `"implicit"`; format positive integers.
                Ok(if is_implicit || align_raw == 0 {
                    Cow::Borrowed("implicit")
                } else {
                    Cow::Owned(alloc::format!("{}", align_raw))
                })
            }
            // Alignment units (`bits` or `bytes`), defaulting to `AlignmentUnits::default()` when elided.
            PropertyKey::AlignmentUnits => Ok(Cow::Borrowed(
                pi.map_or_else(Default::default, |p| p.alignment_units)
                    .as_str(),
            )),
            // Automatic padding vs manual assertion alignment mode (`dfdl:alignmentKind`).
            PropertyKey::AlignmentKind => Ok(Cow::Borrowed(framing.alignment_kind.as_str())),
            // Leading skip count before alignment fill in `alignmentUnits` (default `0`).
            PropertyKey::LeadingSkip => Ok(Cow::Owned(alloc::format!(
                "{}",
                pi.map_or(0, |p| p.leading_skip)
            ))),
            // Trailing skip count after terminator in `alignmentUnits` (default `0`).
            PropertyKey::TrailingSkip => Ok(Cow::Owned(alloc::format!(
                "{}",
                pi.map_or(0, |p| p.trailing_skip)
            ))),
            // Prefer raw entity/char text; otherwise guard with `fill_byte_defined` and format
            // printable ASCII literally or non-printable bytes as DFDL `%#rXX;` raw byte entities.
            PropertyKey::FillByte => {
                // Return preserved raw entity or character literal when captured during lowering.
                if let Some(raw) = pi.and_then(|p| p.fill_byte_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                // Raise SDE when `dfdl:fillByte` was never defined on this component.
                } else if !framing.fill_byte_defined {
                    Err(sde())
                // Format printable ASCII bytes (including space) as single-character strings.
                } else if framing.fill_byte.is_ascii_graphic() || framing.fill_byte == b' ' {
                    Ok(Cow::Owned(alloc::format!("{}", framing.fill_byte as char)))
                // Format non-printable or high bytes as uppercase DFDL raw hex entities.
                } else {
                    Ok(Cow::Owned(alloc::format!("%#r{:02X};", framing.fill_byte)))
                }
            }
            // Initiator delimiter: resolve static pool entry, dynamic raw expression, or explicit `""`
            // (distinguishing explicit empty `initiator=""` via `initiator_defined` from unset -> SDE).
            PropertyKey::Initiator => match framing.initiator {
                // Borrow raw delimiter specification from the static delimiter pool.
                DelimiterKind::Static(sd_id) => self
                    .static_delim(sd_id)
                    .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                    .ok_or_else(sde),
                // Borrow raw `{ expr }` source text from cold introspection metadata.
                DelimiterKind::Dynamic => pi
                    .and_then(|p| p.initiator_dyn_raw.as_deref())
                    .map(Cow::Borrowed)
                    .ok_or_else(sde),
                // Return `""` only if `initiator=""` was explicitly declared; otherwise SDE.
                DelimiterKind::None => {
                    if framing.initiator_defined {
                        Ok(Cow::Borrowed(""))
                    } else {
                        Err(sde())
                    }
                }
            },
            // Terminator delimiter: same static / dynamic / explicit-empty vs unset distinction.
            PropertyKey::Terminator => match framing.terminator {
                // Borrow raw delimiter specification from the static delimiter pool.
                DelimiterKind::Static(sd_id) => self
                    .static_delim(sd_id)
                    .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                    .ok_or_else(sde),
                // Borrow raw `{ expr }` source text from cold introspection metadata.
                DelimiterKind::Dynamic => pi
                    .and_then(|p| p.terminator_dyn_raw.as_deref())
                    .map(Cow::Borrowed)
                    .ok_or_else(sde),
                // Return `""` only if `terminator=""` was explicitly declared; otherwise SDE.
                DelimiterKind::None => {
                    if framing.terminator_defined {
                        Ok(Cow::Borrowed(""))
                    } else {
                        Err(sde())
                    }
                }
            },
            // Whether missing final terminator at EOF is permitted (`"yes"` / `"no"`).
            PropertyKey::DocumentFinalTerminatorCanBeMissing => {
                Ok(yes_no(framing.document_final_terminator_can_be_missing))
            }
            // Policy for emitting/parsing delimiters on empty values (`none`, `initiator`, `terminator`, `both`).
            PropertyKey::EmptyValueDelimiterPolicy => {
                Ok(Cow::Borrowed(framing.empty_value_delimiter_policy.as_str()))
            }
            // Policy for treating empty elements as absent vs present (`treatAsMissing` vs `treatAsEmpty`).
            PropertyKey::EmptyElementParsePolicy => {
                Ok(Cow::Borrowed(framing.empty_element_parse_policy.as_str()))
            }
            // Output newline entity/string specification; only present in `ExtendedFramingPlan` when set.
            PropertyKey::OutputNewLine => ext
                .and_then(|e| e.output_new_line.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §12.3 Length
            // Length determination mode (`explicit`, `delimited`, `implicit`, `prefixed`, `pattern`, `endOfParent`).
            PropertyKey::LengthKind => Ok(Cow::Borrowed(framing.length_kind.as_str())),
            // Prefer raw `{ expr }` text for dynamic length; otherwise format constant `explicit_length` or SDE.
            PropertyKey::Length => {
                // Dynamic `{ expr }` length stored in cold introspection overrides constant length.
                if let Some(raw) = pi.and_then(|p| p.length_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                } else {
                    // Format constant length in `lengthUnits`, or raise SDE when implicit/delimited.
                    framing
                        .explicit_length
                        .map(|n| Cow::Owned(alloc::format!("{}", n)))
                        .ok_or_else(sde)
                }
            }
            // Length units (`bits`, `bytes`, or `characters`, DFDL §12.3.1).
            PropertyKey::LengthUnits => Ok(Cow::Borrowed(framing.length_units.as_str())),
            // Regex pattern for `lengthKind="pattern"` (DFDL §12.3.5); SDE if absent.
            PropertyKey::LengthPattern => ext
                .and_then(|e| e.length_pattern.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Simple-type QName for `lengthKind="prefixed"` (DFDL §12.3.7); SDE if absent.
            PropertyKey::PrefixLengthType => ext
                .and_then(|e| e.prefix_length_type.as_deref())
                .map(|d| Cow::Borrowed(d.name.as_ref()))
                .ok_or_else(sde),
            // Whether the prefix length count includes the prefix header itself (`false` when `ext` is `None`).
            PropertyKey::PrefixIncludesPrefixLength => {
                Ok(yes_no(ext.is_some_and(|e| e.prefix_includes_prefix_length)))
            }
            // Target group QName for hidden sequence groups (DFDL §14.5); SDE if not a hidden group ref.
            PropertyKey::HiddenGroupRef => pi
                .and_then(|p| p.hidden_group_ref.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §13.1–§13.4 Representation, Text Common & String
            // Physical representation (`text` or `binary`, DFDL §13.1).
            PropertyKey::Representation => Ok(Cow::Borrowed(framing.representation.as_str())),
            // Bidirectional reordering is not enabled (`"no"` matches HIR `ResolvedProperties`).
            PropertyKey::TextBidi => Ok(Cow::Borrowed("no")),
            // Optional bidi sub-properties (DFDL §13.3): SDE unless explicitly populated on `text_fmt.text_bidi`.
            // Bidi text ordering (`implicit` vs `visual`).
            PropertyKey::TextBidiTextOrdering => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.text_ordering.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi base orientation (`leftToRight` vs `rightToLeft`).
            PropertyKey::TextBidiOrientation => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.orientation.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi symmetric character swapping flag (`yes` vs `no`).
            PropertyKey::TextBidiSymmetric => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.symmetric.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi Arabic/contextual text shaping flag (`shaped` vs `nominal`).
            PropertyKey::TextBidiTextShaped => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.text_shaped.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidi numeral shaping mode (`nominal`, `national`, `contextual`).
            PropertyKey::TextBidiNumeralShapes => text_fmt
                .and_then(|t| t.text_bidi.as_deref())
                .and_then(|b| b.numeral_shapes.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Text padding strategy on unparse (`none` vs `padChar`, DFDL §13.2).
            PropertyKey::TextPadKind => Ok(Cow::Borrowed(framing.text_pad_kind.as_str())),
            // Text trimming strategy on parse (`none`, `padChar`, `head`, `tail`, `both`, DFDL §13.2).
            PropertyKey::TextTrimKind => Ok(Cow::Borrowed(framing.text_trim_kind.as_str())),
            // Minimum padded output length in `lengthUnits` (`0` disables minimum padding, DFDL §13.2).
            PropertyKey::TextOutputMinLength => Ok(Cow::Owned(alloc::format!(
                "{}",
                framing.text_output_min_length
            ))),
            // String justification defaults to `Left` when `text_fmt` is default-elided (DFDL §13.4).
            PropertyKey::TextStringJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Left, |t| t.text_string_justification)
                    .as_str(),
            )),
            // String pad character defaults to ASCII space `" "` when `text_fmt` is default-elided.
            PropertyKey::TextStringPadCharacter => Ok(Cow::Borrowed(
                text_fmt.map_or(" ", |t| t.text_pad_char.as_str()),
            )),
            // Whether over-long explicit-length strings are truncated on unparse (DFDL §13.4).
            PropertyKey::TruncateSpecifiedLengthString => {
                Ok(yes_no(framing.truncate_specified_length_string))
            }

            // §13.2.1 EscapeScheme
            // Referenced `dfdl:defineEscapeScheme` QName string; SDE when no scheme reference was declared.
            PropertyKey::EscapeSchemeRef => pi
                .and_then(|p| p.escape_scheme_ref.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Escape-scheme kind (`escapeCharacter` vs `escapeBlock`), requiring an active escape scheme.
            PropertyKey::EscapeKind => Ok(Cow::Borrowed(
                self.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .escape_kind
                    .as_str(),
            )),
            // Single escape character or `{ expr }` text; SDE when absent or scheme uses `escapeBlock`.
            PropertyKey::EscapeCharacter => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_character
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Escape-the-escape character or `{ expr }` text; SDE if not declared on the scheme.
            PropertyKey::EscapeEscapeCharacter => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_escape_character
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Opening block delimiter for `escapeKind="escapeBlock"`; SDE if absent.
            PropertyKey::EscapeBlockStart => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_block_start
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Closing block delimiter for `escapeKind="escapeBlock"`; SDE if absent.
            PropertyKey::EscapeBlockEnd => self
                .term_escape_scheme(term_id)
                .ok_or_else(sde)?
                .escape_block_end
                .as_deref()
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Reconstruct space-separated DFDL list string from the lowered `Vec<char>` (empty -> `""`).
            PropertyKey::ExtraEscapedCharacters => {
                // Require an attached escape scheme; missing scheme raises SDE.
                let esc = self.term_escape_scheme(term_id).ok_or_else(sde)?;
                // Avoid heap allocation when no extra escaped characters were declared.
                if esc.extra_escaped_characters.is_empty() {
                    Ok(Cow::Borrowed(""))
                } else {
                    // Join characters with single ASCII spaces to match DFDL XML attribute syntax.
                    let mut out = String::new();
                    for (idx, ch) in esc.extra_escaped_characters.iter().enumerate() {
                        // Separate adjacent characters without introducing a trailing space.
                        if idx > 0 {
                            out.push(' ');
                        }
                        out.push(*ch);
                    }
                    Ok(Cow::Owned(out))
                }
            }
            // Policy controlling escape-character retention (`escapeNeeded` vs `always`).
            PropertyKey::EscapeCharacterPolicy => Ok(Cow::Borrowed(
                self.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .escape_character_policy
                    .as_str(),
            )),
            // Policy controlling when escape blocks are emitted on unparse (`whenNeeded` vs `always`).
            PropertyKey::GenerateEscapeBlock => Ok(Cow::Borrowed(
                self.term_escape_scheme(term_id)
                    .ok_or_else(sde)?
                    .generate_escape_block
                    .as_str(),
            )),

            // §13.5–§13.7 Text & Binary Numbers
            // `decimalSigned` spans both text and binary decimals; prefer `text_fmt`, then `bin_fmt`,
            // falling back to `true` (`"yes"`) when both plans were default-elided.
            PropertyKey::DecimalSigned => Ok(yes_no(
                text_fmt
                    .map(|t| t.decimal_signed)
                    .or_else(|| bin_fmt.map(|b| b.decimal_signed))
                    .unwrap_or(true),
            )),
            // Text number encoding (`standard` vs `zoned`), defaulting when `text_fmt` is elided.
            PropertyKey::TextNumberRep => Ok(Cow::Borrowed(
                text_fmt
                    .map_or_else(TextNumberRep::default, |t| t.text_number_rep)
                    .as_str(),
            )),
            // Strict vs lax pattern conformance policy (`lax` default).
            PropertyKey::TextNumberCheckPolicy => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextNumberCheckPolicy::Lax, |t| t.text_number_check_policy)
                    .as_str(),
            )),
            // Text number justification defaults to `Right` (unlike strings/booleans which default to `Left`).
            PropertyKey::TextNumberJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Right, |t| t.text_number_justification)
                    .as_str(),
            )),
            // Numeric radix (`2`, `8`, `10`, or `16`), defaulting to base `10`.
            PropertyKey::TextStandardBase => Ok(Cow::Owned(alloc::format!(
                "{}",
                text_fmt.map_or(10, |t| t.text_standard_base)
            ))),
            // ICU-style text number pattern (DFDL §13.6); SDE when unset.
            PropertyKey::TextNumberPattern => text_fmt
                .and_then(|t| t.text_number_pattern.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Decimal separator defaults to `"."` when `text_fmt` is default-elided (DFDL §13.6).
            PropertyKey::TextStandardDecimalSeparator => {
                Ok(Cow::Borrowed(text_fmt.map_or(".", |t| {
                    t.text_standard_decimal_separator.as_str()
                })))
            }
            // Grouping separator defaults to `","` when `text_fmt` is default-elided (DFDL §13.6).
            PropertyKey::TextStandardGroupingSeparator => {
                Ok(Cow::Borrowed(text_fmt.map_or(",", |t| {
                    t.text_standard_grouping_separator.as_str()
                })))
            }
            // Exponent indicator string or `{ expr }` (for example `"E"`, DFDL §13.6); SDE if unset.
            PropertyKey::TextStandardExponentRep => text_fmt
                .and_then(|t| t.text_standard_exponent_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Text number pad character (DFDL §13.6); SDE unless explicitly set on `text_fmt`.
            PropertyKey::TextNumberPadCharacter => text_fmt
                .and_then(|t| t.text_number_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Textual token representing IEEE NaN (DFDL §13.6); SDE if unset.
            PropertyKey::TextStandardNaNRep => text_fmt
                .and_then(|t| t.text_standard_nan_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Textual token representing IEEE +/-Infinity (DFDL §13.6); SDE if unset.
            PropertyKey::TextStandardInfinityRep => text_fmt
                .and_then(|t| t.text_standard_infinity_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Textual representation(s) for zero (DFDL §13.6); SDE if unset.
            PropertyKey::TextStandardZeroRep => text_fmt
                .and_then(|t| t.text_standard_zero_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Rounding strategy flag (`"explicit"` vs `"pattern"` default, DFDL §13.7.1).
            PropertyKey::TextNumberRounding => Ok(Cow::Borrowed(
                // `text_fmt == None` implies `"pattern"` rounding via default elision.
                if text_fmt.is_some_and(|t| t.text_number_rounding_explicit) {
                    "explicit"
                } else {
                    "pattern"
                },
            )),
            // Rounding tie-breaking mode, defaulting to `roundHalfEven`.
            PropertyKey::TextNumberRoundingMode => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextNumberRoundingMode::RoundHalfEven, |t| {
                        t.text_number_rounding_mode
                    })
                    .as_str(),
            )),
            // Explicit rounding increment string; SDE unless configured on `text_fmt`.
            PropertyKey::TextNumberRoundingIncrement => text_fmt
                .and_then(|t| t.text_number_rounding_increment.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Zoned decimal overpunch sign encoding style (`asciiStandard`, `asciiTranslatedEBCDIC`, etc.).
            PropertyKey::TextZonedSignStyle => Ok(Cow::Borrowed(
                text_fmt
                    .map_or_else(TextZonedSignStyle::default, |t| t.text_zoned_sign_style)
                    .as_str(),
            )),
            // Binary integer/decimal encoding (`binary`, `packed`, `bcd`, `ibm4690Packed`).
            PropertyKey::BinaryNumberRep => Ok(Cow::Borrowed(
                bin_fmt
                    .map_or_else(BinaryNumberRep::default, |b| b.binary_number_rep)
                    .as_str(),
            )),
            // Base-10 virtual decimal scaling exponent (positive shifts right, negative left; default `0`).
            PropertyKey::BinaryDecimalVirtualPoint => Ok(Cow::Owned(alloc::format!(
                "{}",
                bin_fmt.map_or(0, |b| b.binary_decimal_virtual_point)
            ))),
            // Prefer raw `{ expr }` text when `binaryFloatRep` is dynamic; otherwise static IEEE/IBM enum.
            PropertyKey::BinaryFloatRep => {
                match bin_fmt.and_then(|b| b.binary_float_rep_raw.as_deref()) {
                    // Dynamic expression text takes precedence over the fallback enum.
                    Some(raw) => Ok(Cow::Borrowed(raw)),
                    // Static enum (`ieee` default when `bin_fmt` is default-elided).
                    None => Ok(Cow::Borrowed(
                        bin_fmt
                            .map_or_else(BinaryFloatRep::default, |b| b.binary_float_rep)
                            .as_str(),
                    )),
                }
            }
            // Packed/BCD nibble validation policy (`lax` vs `strict`).
            PropertyKey::BinaryNumberCheckPolicy => Ok(Cow::Borrowed(
                bin_fmt
                    .map_or_else(BinaryNumberCheckPolicy::default, |b| {
                        b.binary_number_check_policy
                    })
                    .as_str(),
            )),
            // Custom 4-nibble packed sign codes string; SDE when not specified.
            PropertyKey::BinaryPackedSignCodes => bin_fmt
                .and_then(|b| b.binary_packed_sign_codes.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),

            // §13.9–§13.16 Booleans, Calendars, Nillable
            // Text boolean `true` token or `{ expr }` (DFDL §13.10); SDE if undefined.
            PropertyKey::TextBooleanTrueRep => text_fmt
                .and_then(|t| t.text_boolean_true_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Text boolean `false` token or `{ expr }` (DFDL §13.10); SDE if undefined.
            PropertyKey::TextBooleanFalseRep => text_fmt
                .and_then(|t| t.text_boolean_false_rep.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Text boolean justification defaults to `Left` when `text_fmt` is default-elided.
            PropertyKey::TextBooleanJustification => Ok(Cow::Borrowed(
                text_fmt
                    .map_or(TextJustification::Left, |t| t.text_boolean_justification)
                    .as_str(),
            )),
            // Text boolean pad character (DFDL §13.10); SDE unless explicitly set on `text_fmt`.
            PropertyKey::TextBooleanPadCharacter => text_fmt
                .and_then(|t| t.text_boolean_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Binary boolean `true` integer rep: unset (`NotSpecified` -> SDE), `Empty` (`""`), or `Value(v)`.
            PropertyKey::BinaryBooleanTrueRep => match bin_fmt
                .map_or(BinaryBooleanRep::NotSpecified, |b| {
                    b.binary_boolean_true_rep
                }) {
                // Absent on `bin_fmt` (or elided `bin_fmt`) raises SDE.
                BinaryBooleanRep::NotSpecified => Err(sde()),
                // Explicit `binaryBooleanTrueRep=""` means any non-false value is `true`.
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                // Explicit unsigned integer literal.
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            // Binary boolean `false` integer rep: same tri-state handling as `binaryBooleanTrueRep`.
            PropertyKey::BinaryBooleanFalseRep => match bin_fmt
                .map_or(BinaryBooleanRep::NotSpecified, |b| {
                    b.binary_boolean_false_rep
                }) {
                // Absent on `bin_fmt` (or elided `bin_fmt`) raises SDE.
                BinaryBooleanRep::NotSpecified => Err(sde()),
                // Explicit `binaryBooleanFalseRep=""` means any non-true value is `false`.
                BinaryBooleanRep::Empty => Ok(Cow::Borrowed("")),
                // Explicit unsigned integer literal.
                BinaryBooleanRep::Value(v) => Ok(Cow::Owned(alloc::format!("{}", v))),
            },
            // Calendar pattern (constant or `{ expr }` raw text); SDE when unset.
            PropertyKey::CalendarPattern => cal
                .and_then(|c| c.pattern_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Pattern kind flag (`"explicit"` vs `"implicit"` default, DFDL §13.11).
            PropertyKey::CalendarPatternKind => Ok(Cow::Borrowed(
                // `cal == None` implies `"implicit"` pattern kind via default elision.
                if cal.is_some_and(|c| c.pattern_kind_explicit) {
                    "explicit"
                } else {
                    "implicit"
                },
            )),
            // Calendar check policy (`lax` vs `strict`), defaulting when `cal` is elided.
            PropertyKey::CalendarCheckPolicy => Ok(Cow::Borrowed(
                cal.map_or_else(CalendarCheckPolicy::default, |c| c.check_policy)
                    .as_str(),
            )),
            // Calendar time zone string or `{ expr }`; SDE when unset.
            PropertyKey::CalendarTimeZone => cal
                .and_then(|c| c.time_zone_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Daylight Saving Time observation flag defaults to `"yes"` (`true`) when `cal` is elided.
            PropertyKey::CalendarObserveDST => Ok(yes_no(cal.is_none_or(|c| c.observe_dst))),
            // First day of week defaults to `Sunday` when `cal` is default-elided (DFDL §13.11).
            PropertyKey::CalendarFirstDayOfWeek => Ok(Cow::Borrowed(
                cal.map_or_else(CalendarFirstDayOfWeek::default, |c| c.first_day_of_week)
                    .as_str(),
            )),
            // Minimum days in the first week of the year (`1..=7`, default `1` when `cal` is elided).
            PropertyKey::CalendarDaysInFirstWeek => Ok(Cow::Owned(alloc::format!(
                "{}",
                cal.map_or(1, |c| c.days_in_first_week)
            ))),
            // Two-digit year century pivot (`0..=99`, default `53` when `cal` is elided).
            PropertyKey::CalendarCenturyStart => Ok(Cow::Owned(alloc::format!(
                "{}",
                cal.map_or(53, |c| c.century_start)
            ))),
            // BCP-47 calendar language tag or `{ expr }`; SDE when unset.
            PropertyKey::CalendarLanguage => cal
                .and_then(|c| c.language.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Binary calendar representation (`packed` vs `bcd` vs `binarySeconds` vs `binaryMilliseconds`).
            PropertyKey::BinaryCalendarRep => Ok(Cow::Borrowed(
                cal.map_or_else(BinaryCalendarRep::default, |c| c.binary_rep)
                    .as_str(),
            )),
            // Epoch timestamp for `binarySeconds` / `binaryMilliseconds`; SDE when unset.
            PropertyKey::BinaryCalendarEpoch => cal
                .and_then(|c| c.binary_epoch.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Calendar text justification defaults to `Left` when `cal` is default-elided.
            PropertyKey::TextCalendarJustification => Ok(Cow::Borrowed(
                cal.map_or(TextJustification::Left, |c| c.text_calendar_justification)
                    .as_str(),
            )),
            // Calendar text pad character (DFDL §13.11); SDE unless explicitly set on `cal`.
            PropertyKey::TextCalendarPadCharacter => cal
                .and_then(|c| c.text_calendar_pad_character.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Nil matching mode (`literalValue`, `literalCharacter`, `logicalValue`, DFDL §13.15).
            PropertyKey::NilKind => Ok(Cow::Borrowed(
                nil_plan
                    .map_or_else(NilKind::default, |n| n.nil_kind)
                    .as_str(),
            )),
            // Whitespace-separated nil tokens (DFDL §13.15); retained on introspection pool (`SIR-03`).
            PropertyKey::NilValue => pi
                .and_then(|p| p.nil_value_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Nil delimiter policy (`initiator`, `terminator`, `both`, `none`, DFDL §13.15).
            PropertyKey::NilValueDelimiterPolicy => Ok(Cow::Borrowed(
                nil_plan
                    .map_or_else(NilValueDelimiterPolicy::default, |n| {
                        n.nil_value_delimiter_policy
                    })
                    .as_str(),
            )),
            // Elements own `use_nil_for_default` on `OccurrencePlan`; non-elements read `pi`.
            PropertyKey::UseNilForDefault => Ok(yes_no(
                term.occurrence()
                    // Fall back to `pi` on model groups/non-elements where `occurrence()` is `None`.
                    .map_or_else(
                        || pi.is_some_and(|p| p.use_nil_for_default),
                        |o| o.use_nil_for_default,
                    ),
            )),

            // §14–§17 Groups, Arrays, Calculations
            // Sequence ordering (`ordered` vs `unordered`): sequences own it; other terms read `pi`.
            PropertyKey::SequenceKind => {
                // Read canonical `SequencePlan::kind` on sequence nodes; inherit from `pi` elsewhere.
                let sk = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.kind,
                    _ => pi.map_or_else(SequenceKind::default, |p| p.sequence_kind),
                };
                Ok(Cow::Borrowed(sk.as_str()))
            }
            // Sequence separator delimiter: static pool entry, dynamic raw expr, or explicit `""` vs SDE.
            PropertyKey::Separator => match framing.separator {
                // Borrow raw separator specification from the static delimiter pool.
                DelimiterKind::Static(sd_id) => self
                    .static_delim(sd_id)
                    .map(|sd| Cow::Borrowed(sd.raw.as_ref()))
                    .ok_or_else(sde),
                // Borrow raw `{ expr }` source text from cold introspection metadata.
                DelimiterKind::Dynamic => pi
                    .and_then(|p| p.separator_dyn_raw.as_deref())
                    .map(Cow::Borrowed)
                    .ok_or_else(sde),
                // Return `""` only if `separator=""` was explicitly declared; otherwise SDE.
                DelimiterKind::None => {
                    if framing.separator_defined {
                        Ok(Cow::Borrowed(""))
                    } else {
                        Err(sde())
                    }
                }
            },
            // Separator placement (`infix`, `prefix`, `postfix`, DFDL §14.2.1); sequences own it, others use `pi`.
            PropertyKey::SeparatorPosition => {
                // Read canonical `SequencePlan::separator_position` on sequences; inherit from `pi` elsewhere.
                let sp = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.separator_position,
                    _ => pi.map_or_else(SeparatorPosition::default, |p| p.separator_position),
                };
                Ok(Cow::Borrowed(sp.as_str()))
            }
            // Separator suppression policy (`anyEmpty`, `never`, `trailingEmpty`, `trailingEmptyStrict`, DFDL §14.2.2).
            PropertyKey::SeparatorSuppressionPolicy => {
                // Read canonical `SequencePlan::separator_policy` on sequences; inherit from `pi` elsewhere.
                let ssp = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.separator_policy,
                    _ => pi.map_or_else(SeparatorSuppressionPolicy::default, |p| {
                        p.separator_suppression_policy
                    }),
                };
                Ok(Cow::Borrowed(ssp.as_str()))
            }
            // Both sequences and choices own `initiatedContent`; elements fall back to `pi`.
            PropertyKey::InitiatedContent => {
                // Check owning group plan (`SequencePlan` or `ChoicePlan`) before falling back to `pi`.
                let ic = match &term.kind {
                    SemanticTermKind::Sequence(seq) => seq.initiated_content,
                    SemanticTermKind::Choice(ch) => ch.initiated_content,
                    _ => pi.is_some_and(|p| p.initiated_content),
                };
                Ok(yes_no(ic))
            }
            // DFDL §14.4 `dfdl:floating` cached in `FramingPlan` for O(1) lookup.
            PropertyKey::Floating => Ok(yes_no(term.framing.is_floating)),
            // Choice length mode (`implicit` vs `explicit`, DFDL §15.1); choices own it, others use `pi`.
            PropertyKey::ChoiceLengthKind => {
                // Read canonical `ChoicePlan::choice_length_kind` on choices; inherit from `pi` elsewhere.
                let clk = match &term.kind {
                    SemanticTermKind::Choice(ch) => ch.choice_length_kind,
                    _ => pi.map_or(LengthKind::Implicit, |p| p.choice_length_kind),
                };
                Ok(Cow::Borrowed(clk.as_str()))
            }
            // Explicit choice length in bytes (DFDL §15.1); choices own it, others use `pi`; SDE if unset.
            PropertyKey::ChoiceLength => {
                // Read canonical `ChoicePlan::choice_length` on choices; inherit from `pi` elsewhere.
                let cl = match &term.kind {
                    SemanticTermKind::Choice(ch) => ch.choice_length,
                    _ => pi.and_then(|p| p.choice_length),
                };
                // Format explicit byte count or raise SDE for `choiceLengthKind="implicit"`.
                cl.map(|n| Cow::Owned(alloc::format!("{}", n)))
                    .ok_or_else(sde)
            }
            // Choice dispatch expression string (DFDL §15.1.2); SDE when unset.
            PropertyKey::ChoiceDispatchKey => pi
                .and_then(|p| p.choice_dispatch_key.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Whitespace-separated branch key list on a choice branch (DFDL §15.1.3); SDE when unset.
            PropertyKey::ChoiceBranchKey => pi
                .and_then(|p| p.choice_branch_key.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Element array occurrence policy (DFDL §16.1); elements own it on `OccurrencePlan`.
            PropertyKey::OccursCountKind => {
                // Read canonical `OccurrencePlan::occurs_count_kind` on elements; inherit from `pi` elsewhere.
                let ock = term.occurrence().map_or_else(
                    || pi.map_or_else(OccursCountKind::default, |p| p.occurs_count_kind),
                    |o| o.occurs_count_kind,
                );
                Ok(Cow::Borrowed(ock.as_str()))
            }
            // Prefer raw `{ expr }` text for dynamic `occursCount`; else constant from `OccurrencePlan` or `pi`.
            PropertyKey::OccursCount => {
                // Dynamic `{ expr }` text takes precedence over constant counts.
                if let Some(raw) = pi.and_then(|p| p.occurs_count_raw.as_deref()) {
                    Ok(Cow::Borrowed(raw))
                } else {
                    // Check element `OccurrencePlan` first, then cold `pi` for non-element terms.
                    term.occurrence()
                        .and_then(|o| o.occurs_count_constant)
                        .or_else(|| pi.and_then(|p| p.occurs_count_constant))
                        .map(|n| Cow::Owned(alloc::format!("{}", n)))
                        .ok_or_else(sde)
                }
            }
            // Whitespace-separated stop tokens for `occursCountKind="stopValue"` (DFDL §16.1); SDE if unset.
            PropertyKey::OccursStopValue => pi
                .and_then(|p| p.occurs_stop_value_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Raw `dfdl:inputValueCalc` expression/value string (DFDL §17); SDE if unset.
            PropertyKey::InputValueCalc => pi
                .and_then(|p| p.input_value_calc_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Raw `dfdl:outputValueCalc` expression/value string (DFDL §17); SDE if unset.
            PropertyKey::OutputValueCalc => pi
                .and_then(|p| p.output_value_calc_raw.as_deref())
                .map(Cow::Borrowed)
                .ok_or_else(sde),
            // Bidirectional schema applicability (`both`, `parseOnly`, `unparseOnly`, DFDL §9.4.3).
            PropertyKey::ParseUnparsePolicy => {
                Ok(Cow::Borrowed(framing.parse_unparse_policy.as_str()))
            }

            // Unhandled or unsupported DFDL properties raise a Schema Definition Error.
            _ => Err(sde()),
        }
    }
}
