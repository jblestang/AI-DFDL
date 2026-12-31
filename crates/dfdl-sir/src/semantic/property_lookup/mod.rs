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

use crate::types::NodeId;
use dfdl_core::properties::keys::PropertyKey;
use dfdl_types::error::{DFDLError, DFDLResult};

use super::expr_plan::ExprOrigin;
use super::lowering::SemanticSchema;

/// SIR-native `dfdl:property()` lookup and dynamic AST resolution on `SemanticSchema`.
mod calendar_group;
mod framing;
mod text_binary;

/// Shared immutable context passed to category-specific `lookup_dfdl_property` handlers.
pub(super) struct LookupCtx<'a, 'b> {
    pub(super) schema: &'a SemanticSchema,
    pub(super) term_id: NodeId,
    pub(super) term: &'a super::lowering::SemanticTerm,
    pub(super) framing: &'a crate::semantic::framing::FramingPlan,
    pub(super) ext: Option<&'a crate::semantic::format::ExtendedFramingPlan>,
    pub(super) pi: Option<&'a crate::semantic::format::PropertyIntrospectionPlan>,
    pub(super) text_fmt: Option<&'a crate::semantic::format::TextFormatPlan>,
    pub(super) bin_fmt: Option<&'a crate::semantic::format::BinaryFormatPlan>,
    pub(super) cal: Option<&'a crate::semantic::calendar::CalendarPlan>,
    pub(super) nil_plan: Option<&'a crate::semantic::framing::NilPlan>,
    pub(super) sde: &'b dyn Fn() -> DFDLError,
    pub(super) yes_no: &'b dyn Fn(bool) -> Cow<'static, str>,
}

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
        use crate::semantic::DynamicPropertyKey;
        let key = (!prop_name.contains(':'))
            .then(|| PropertyKey::parse(prop_name))
            .flatten()?;
        // Fetch cold introspection flags to gate whether IVC/OVC strings are AST expressions.
        let pi = self.term_property_introspection(term_id);
        match key {
            // Dynamic byte order (`{ expr }` evaluating to `"bigEndian"` / `"littleEndian"`, DFDL §11).
            PropertyKey::ByteOrder => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::ByteOrder),
            ),
            // Dynamic character encoding (`{ expr }` evaluating to an encoding name, DFDL §11.1).
            PropertyKey::Encoding => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::Encoding),
            ),
            // Dynamic line-ending specification (`{ expr }` for `dfdl:outputNewLine`, DFDL §12.2).
            PropertyKey::OutputNewLine => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::OutputNewLine),
            ),
            // Dynamic explicit length expression (`{ expr }` in `lengthUnits`, DFDL §12.3.1).
            PropertyKey::Length => self.term_expr_ast(term_id, ExprOrigin::Length),
            // Dynamic array element count expression (`{ expr }` under `occursCountKind="expression"`, DFDL §16.1).
            PropertyKey::OccursCount => self.term_expr_ast(term_id, ExprOrigin::OccursCount),
            // Dynamic initiator delimiter expression (DFDL §12.2).
            PropertyKey::Initiator => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::Initiator),
            ),
            // Dynamic terminator delimiter expression (DFDL §12.2).
            PropertyKey::Terminator => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::Terminator),
            ),
            // Dynamic sequence separator delimiter expression (DFDL §14.2.1).
            PropertyKey::Separator => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::Separator),
            ),
            // Dynamic text number decimal separator character/string (DFDL §13.6).
            PropertyKey::TextStandardDecimalSeparator => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::TextStandardDecimalSeparator),
            ),
            // Dynamic text number grouping separator character/string (DFDL §13.6).
            PropertyKey::TextStandardGroupingSeparator => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::TextStandardGroupingSeparator),
            ),
            // Dynamic text number exponent marker string (DFDL §13.6).
            PropertyKey::TextStandardExponentRep => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::TextStandardExponentRep),
            ),
            // Dynamic text boolean `true` representation token (DFDL §13.10).
            PropertyKey::TextBooleanTrueRep => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::TextBooleanTrueRep),
            ),
            // Dynamic text boolean `false` representation token (DFDL §13.10).
            PropertyKey::TextBooleanFalseRep => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::TextBooleanFalseRep),
            ),
            // Dynamic BCP-47 calendar locale tag (DFDL §13.11).
            PropertyKey::CalendarLanguage => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::CalendarLanguage),
            ),
            // Dynamic binary float format (`"ieee"` vs `"ibm390Hex"`, DFDL §13.8).
            PropertyKey::BinaryFloatRep => self.term_expr_ast(
                term_id,
                ExprOrigin::DynamicProperty(DynamicPropertyKey::BinaryFloatRep),
            ),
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
            // then fall back to `ExprOrigin::DynamicProperty(EscapeCharacter)` in `TermExprPlan`.
            PropertyKey::EscapeCharacter => self
                .term_escape_scheme(term_id)
                .and_then(|s| s.escape_character_ast.as_deref())
                .or_else(|| {
                    self.term_expr_ast(
                        term_id,
                        ExprOrigin::DynamicProperty(DynamicPropertyKey::EscapeCharacter),
                    )
                }),
            // Dynamic `escapeEscapeCharacter` (DFDL §13.2.1): check `CompiledEscapeScheme` pool first,
            // then fall back to `ExprOrigin::DynamicProperty(EscapeEscapeCharacter)` in `TermExprPlan`.
            PropertyKey::EscapeEscapeCharacter => self
                .term_escape_scheme(term_id)
                .and_then(|s| s.escape_escape_character_ast.as_deref())
                .or_else(|| {
                    self.term_expr_ast(
                        term_id,
                        ExprOrigin::DynamicProperty(DynamicPropertyKey::EscapeEscapeCharacter),
                    )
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
            other => crate::semantic::DynamicPropertyKey::from_dfdl_name(other)
                .map(ExprOrigin::DynamicProperty),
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

        let ctx = LookupCtx {
            schema: self,
            term_id,
            term,
            framing,
            ext,
            pi,
            text_fmt,
            bin_fmt,
            cal,
            nil_plan,
            sde: &sde,
            yes_no: &yes_no,
        };
        if let Some(res) = framing::lookup(&ctx, key)? {
            return Ok(res);
        }
        if let Some(res) = text_binary::lookup(&ctx, key)? {
            return Ok(res);
        }
        if let Some(res) = calendar_group::lookup(&ctx, key)? {
            return Ok(res);
        }
        Err(sde())
    }
}
