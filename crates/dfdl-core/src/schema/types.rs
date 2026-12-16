//! Pure value types and DFDL enumeration descriptors shared across HIR, SIR, and execution backends.
//!
//! Backends should import structural and property enum types from this module rather than
//! `crate::schema::ir` so no backend depends on unlowered HIR definitions (`CompiledTerm`,
//! `TermKind`, `CompiledSchema`, `ResolvedProperties`).

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;

use crate::error::DFDLResult;

/// Stable internal identifier for executable schema graph nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct NodeId(pub u32);

/// Boxed expression payload for dynamic [`DfdlProp::Expression`] variants.
#[derive(Debug, Clone, PartialEq)]
pub struct DfdlPropExpr {
    /// Original raw expression string (including curly braces).
    pub raw: String,
    /// Pre-compiled Abstract Syntax Tree.
    pub ast: crate::expr::ast::ExprAst,
}

/// DFDL property value that is either a static constant known at schema compile time,
/// or a pre-compiled dynamic XPath expression (`{ expr }`) evaluated against the infoset at runtime.
///
/// Pre-parsing expressions into [`crate::expr::ast::ExprAst`] at schema compilation time eliminates
/// runtime string scanning, `starts_with('{')` pattern matching, and runtime Pest parsing in hot paths.
#[derive(Debug, Clone, PartialEq)]
pub enum DfdlProp<T> {
    /// Static constant property value.
    Constant(T),
    /// Pre-compiled dynamic expression evaluated with runtime infoset context.
    Expression(Box<DfdlPropExpr>),
}

impl<T> DfdlProp<T> {
    /// Creates a static constant property.
    #[inline]
    pub const fn constant(val: T) -> Self {
        Self::Constant(val)
    }

    /// Creates a pre-compiled dynamic expression property.
    #[inline]
    pub fn expression(raw: impl Into<String>, ast: crate::expr::ast::ExprAst) -> Self {
        Self::Expression(Box::new(DfdlPropExpr {
            raw: raw.into(),
            ast,
        }))
    }

    /// Returns `true` if the property is a static constant.
    #[inline]
    pub const fn is_constant(&self) -> bool {
        matches!(self, Self::Constant(_))
    }

    /// Returns `true` if the property is a dynamic expression.
    #[inline]
    pub const fn is_expression(&self) -> bool {
        matches!(self, Self::Expression(_))
    }

    /// Returns a reference to the constant value, or `None` if dynamic.
    #[inline]
    pub const fn as_constant(&self) -> Option<&T> {
        match self {
            Self::Constant(ref val) => Some(val),
            Self::Expression(_) => None,
        }
    }

    /// Returns a mutable reference to the constant value, or `None` if dynamic.
    #[inline]
    pub fn as_constant_mut(&mut self) -> Option<&mut T> {
        match self {
            Self::Constant(ref mut val) => Some(val),
            Self::Expression(_) => None,
        }
    }

    /// Returns the pre-compiled AST if this property is dynamic.
    #[inline]
    pub fn expr_ast(&self) -> Option<&crate::expr::ast::ExprAst> {
        match self {
            Self::Constant(_) => None,
            Self::Expression(expr) => Some(&expr.ast),
        }
    }

    /// Returns the raw expression string if this property is dynamic.
    #[inline]
    pub fn raw_expr(&self) -> Option<&str> {
        match self {
            Self::Constant(_) => None,
            Self::Expression(expr) => Some(expr.raw.as_str()),
        }
    }

    /// Parses a raw property string at schema compile time into either a constant or a pre-compiled expression.
    ///
    /// - If `raw` matches `{ expr }` (and is not an escaped `{{`), the expression body is parsed
    ///   into an [`crate::expr::ast::ExprAst`] immediately using [`crate::expr::parse_expr`].
    /// - If `raw` starts with `{{`, the leading escape is collapsed to `{` without allocating and
    ///   passed to `convert_const`.
    /// - If `raw` starts with an unescaped `{` without a closing `}`, a Schema Definition Error is returned.
    /// - Otherwise, `convert_const` converts the static string into `T`.
    pub fn parse_with<F>(raw: &str, convert_const: F) -> DFDLResult<Self>
    where
        F: FnOnce(&str) -> DFDLResult<T>,
    {
        match crate::expr::PropertySyntax::parse(raw) {
            crate::expr::PropertySyntax::Expression(expr_body) => {
                let ast = crate::expr::parse_expr(expr_body)?;
                Ok(Self::Expression(Box::new(DfdlPropExpr {
                    raw: String::from(raw),
                    ast,
                })))
            }
            crate::expr::PropertySyntax::Literal(lit) => {
                let val = convert_const(lit)?;
                Ok(Self::Constant(val))
            }
            crate::expr::PropertySyntax::UnterminatedExpression(unterminated) => {
                Err(crate::expr::PropertySyntax::unterminated_error(unterminated))
            }
        }
    }

    /// Maps the constant value using function `f`, preserving expressions unchanged.
    pub fn map_constant<U, F>(self, f: F) -> DfdlProp<U>
    where
        F: FnOnce(T) -> U,
    {
        match self {
            Self::Constant(val) => DfdlProp::Constant(f(val)),
            Self::Expression(expr) => DfdlProp::Expression(expr),
        }
    }
}

impl<T: Default> Default for DfdlProp<T> {
    #[inline]
    fn default() -> Self {
        Self::Constant(T::default())
    }
}

impl<T> From<T> for DfdlProp<T> {
    #[inline]
    fn from(val: T) -> Self {
        Self::Constant(val)
    }
}

impl From<&str> for DfdlProp<String> {
    #[inline]
    fn from(val: &str) -> Self {
        Self::Constant(String::from(val))
    }
}

impl DfdlProp<String> {
    /// Parses a string property into either a constant string or a pre-compiled expression.
    pub fn parse_str(raw: &str) -> DFDLResult<Self> {
        Self::parse_with(raw, |s| Ok(String::from(s)))
    }

    /// Returns the constant string or raw expression representation.
    #[inline]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Constant(s) => s.as_str(),
            Self::Expression(expr) => expr.raw.as_str(),
        }
    }
}

// =============================================================================
// §12.1–§12.2 Framing, Alignment & Delimiter Enumerations
// =============================================================================

macro_rules! define_dfdl_enum {
    (
        $(#[$enum_meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$var_meta:meta])*
                $variant:ident => $str:literal,
            )*
        }
    ) => {
        $(#[$enum_meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub enum $name {
            $(
                $(#[$var_meta])*
                $variant,
            )*
        }

        impl $name {
            /// Returns the canonical normative DFDL string value for this variant.
            #[inline]
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $str,)*
                }
            }
        }
    };
}

define_dfdl_enum! {
    /// DFDL AlignmentUnits property (§12.1).
    pub enum AlignmentUnits {
        /// Alignment boundary specified in bytes (8 bits per unit).
        #[default]
        Bytes => "bytes",
        /// Alignment boundary specified in bits.
        Bits => "bits",
    }
}

define_dfdl_enum! {
    /// DFDL AlignmentKind property (`dfdlx:alignmentKind` extension).
    pub enum AlignmentKind {
        /// Automatic alignment as defined by the DFDL specification.
        #[default]
        Automatic => "automatic",
        /// Manual alignment disabling automatic alignment skipping.
        Manual => "manual",
    }
}

define_dfdl_enum! {
    /// DFDL emptyValueDelimiterPolicy property (§12.3.4).
    pub enum EmptyValueDelimiterPolicy {
        /// Neither initiator nor terminator is present when empty.
        None => "none",
        /// Initiator is present; terminator is not present when empty.
        Initiator => "initiator",
        /// Terminator is present; initiator is not present when empty.
        Terminator => "terminator",
        /// Both initiator and terminator are present when empty.
        #[default]
        Both => "both",
    }
}

define_dfdl_enum! {
    /// DFDL utf16Width property controlling UTF-16 character length counting (§11.1).
    pub enum Utf16Width {
        /// Fixed 16-bit code-unit counting.
        #[default]
        Fixed => "fixed",
        /// Variable-width UTF-16 surrogate pair character counting.
        Variable => "variable",
    }
}

define_dfdl_enum! {
    /// DFDL binaryFloatRep property defining binary floating-point wire format (§13.8).
    pub enum BinaryFloatRep {
        /// IEEE 754 binary32 / binary64 representation.
        #[default]
        Ieee => "ieee",
        /// IBM System/390 hexadecimal floating-point representation.
        Ibm390Hex => "ibm390Hex",
    }
}

define_dfdl_enum! {
    /// DFDL binaryNumberCheckPolicy property controlling packed/BCD sign validation (§13.7).
    pub enum BinaryNumberCheckPolicy {
        /// Lax sign nibble acceptance.
        #[default]
        Lax => "lax",
        /// Strict enforcement of configured packed sign codes and unsigned/zero rules.
        Strict => "strict",
    }
}

define_dfdl_enum! {
    /// DFDL emptyElementParsePolicy property (§9.4, §13.2.1).
    pub enum EmptyElementParsePolicy {
        /// When empty representation is parsed, element is created with empty value.
        #[default]
        TreatAsEmpty => "treatAsEmpty",
        /// When empty representation is parsed, optional element is absent; required element without default is an error.
        TreatAsAbsent => "treatAsAbsent",
    }
}

// =============================================================================
// §12.3 Length Calculation Properties
// =============================================================================

define_dfdl_enum! {
    /// DFDL LengthKind property defining length calculation strategy.
    pub enum LengthKind {
        /// Explicit length specified by `dfdl:length` property or constant.
        #[default]
        Explicit => "explicit",
        /// Implicit length derived from primitive type or element structure.
        Implicit => "implicit",
        /// Prefixed length read from a preceding prefix element.
        Prefixed => "prefixed",
        /// Expression length evaluated dynamically at runtime.
        Expression => "expression",
        /// Delimited length scanned up to initiator/terminator/separator.
        Delimited => "delimited",
        /// Pattern length specified by matching `dfdl:lengthPattern` regex.
        Pattern => "pattern",
        /// EndOfParent length scanned up to parent element boundary.
        EndOfParent => "endOfParent",
    }
}

define_dfdl_enum! {
    /// DFDL LengthUnits property (§12.3).
    pub enum LengthUnits {
        /// Length specified in bytes.
        #[default]
        Bytes => "bytes",
        /// Length specified in bits.
        Bits => "bits",
        /// Length specified in characters.
        Characters => "characters",
    }
}

// =============================================================================
// §13.1 Properties Common to All Simple Types
// =============================================================================

define_dfdl_enum! {
    /// DFDL Representation property (textual vs binary physical representation).
    pub enum Representation {
        /// Text physical representation (ASCII, UTF-8, etc.).
        #[default]
        Text => "text",
        /// Binary physical representation (IEEE float, binary int, BCD).
        Binary => "binary",
    }
}

// =============================================================================
// §13.2 Properties Common to All Simple Types with Text Representation & §13.2.1 EscapeScheme
// =============================================================================

define_dfdl_enum! {
    /// DFDL TextTrimKind property (§13.2).
    pub enum TextTrimKind {
        /// No text trimming performed.
        #[default]
        None => "none",
        /// Trim leading pad characters.
        Head => "head",
        /// Trim trailing pad characters.
        Tail => "tail",
        /// Trim both leading and trailing pad characters.
        Both => "both",
        /// Trim pad characters according to the type's text justification property.
        PadChar => "padChar",
    }
}

define_dfdl_enum! {
    /// DFDL textPadKind property (§13.2).
    pub enum TextPadKind {
        /// No padding is performed.
        #[default]
        None => "none",
        /// Pad character is used to pad the representation.
        PadChar => "padChar",
    }
}

define_dfdl_enum! {
    /// DFDL text justification property (§13.2).
    pub enum TextJustification {
        /// Default or no justification specified.
        #[default]
        None => "none",
        /// Left justified (pad on right, truncate from right).
        Left => "left",
        /// Right justified (pad on left, truncate from left).
        Right => "right",
        /// Center justified (pad evenly, truncate evenly).
        Center => "center",
    }
}

define_dfdl_enum! {
    /// DFDL escapeKind property (§13.2.1).
    pub enum EscapeKind {
        /// Single escape character escaping.
        #[default]
        EscapeCharacter => "escapeCharacter",
        /// Block delimiters escaping.
        EscapeBlock => "escapeBlock",
    }
}

define_dfdl_enum! {
    /// DFDL generateEscapeBlock property (§13.2.1).
    pub enum GenerateEscapeBlock {
        /// Escape block generated only when needed.
        #[default]
        WhenNeeded => "whenNeeded",
        /// Escape block generated always.
        Always => "always",
    }
}

define_dfdl_enum! {
    /// Policy controlling which characters are escaped by `escapeCharacter` during unparsing (§13.2.1).
    pub enum EscapeCharacterPolicy {
        /// Escape delimiters, `extraEscapedCharacters`, `escapeCharacter`, and `escapeEscapeCharacter`.
        #[default]
        All => "all",
        /// Escape only active in-scope delimiters and `extraEscapedCharacters`.
        Delimiters => "delimiters",
    }
}

define_dfdl_enum! {
    /// DFDL textNumberCheckPolicy property (§13.7).
    pub enum TextNumberCheckPolicy {
        /// Lax number parsing tolerates loose formatting, hex prefixes, loose commas.
        #[default]
        Lax => "lax",
        /// Strict number parsing requires exact ICU DecimalFormat pattern matching.
        Strict => "strict",
    }
}

define_dfdl_enum! {
    /// DFDL textNumberRep property defining text representation kind (§13.6).
    pub enum TextNumberRep {
        /// Standard numbers formatted with textNumberPattern (§13.6.1).
        #[default]
        Standard => "standard",
        /// Zoned decimal numbers with overpunched signs (§13.6.2).
        Zoned => "zoned",
    }
}

define_dfdl_enum! {
    /// DFDL textNumberRoundingMode property (§13.7.1.4).
    pub enum TextNumberRoundingMode {
        /// Round towards positive infinity.
        RoundCeiling => "roundCeiling",
        /// Round towards negative infinity.
        RoundFloor => "roundFloor",
        /// Round towards zero (truncation).
        RoundDown => "roundDown",
        /// Round away from zero.
        RoundUp => "roundUp",
        /// Round to nearest neighbour, or even if equidistant (default).
        #[default]
        RoundHalfEven => "roundHalfEven",
        /// Round to nearest neighbour, or down if equidistant.
        RoundHalfDown => "roundHalfDown",
        /// Round to nearest neighbour, or up if equidistant.
        RoundHalfUp => "roundHalfUp",
        /// Error if rounding is required.
        RoundUnnecessary => "roundUnnecessary",
    }
}

define_dfdl_enum! {
    /// DFDL textZonedSignStyle property defining overpunch code style (§13.6.2).
    pub enum TextZonedSignStyle {
        /// Standard ASCII overpunch characters ('p'..='y').
        #[default]
        AsciiStandard => "asciiStandard",
        /// Translated EBCDIC overpunch characters ('}'/'{' and 'J'..'R'/'A'..'I').
        AsciiTranslatedEbcdic => "asciiTranslatedEBCDIC",
        /// CA Realia modified overpunch characters (' ', '!'..=')').
        AsciiCaRealiaModified => "asciiCARealiaModified",
        /// Tandem modified overpunch characters (0x80..=0x89).
        AsciiTandemModified => "asciiTandemModified",
    }
}

// =============================================================================
// §13.7 Properties Specific to Number with Binary Representation
// =============================================================================

define_dfdl_enum! {
    /// DFDL binaryNumberRep property (binary, packed, bcd, ibm4690Packed).
    pub enum BinaryNumberRep {
        /// Standard binary integer/float.
        #[default]
        Binary => "binary",
        /// IBM Comp-3 Packed decimal.
        Packed => "packed",
        /// Binary Coded Decimal.
        Bcd => "bcd",
        /// IBM 4690 Packed decimal.
        Ibm4690Packed => "ibm4690Packed",
    }
}

// =============================================================================
// §13.10 Properties Specific to Boolean with Binary Representation
// =============================================================================

/// DFDL binaryBooleanTrueRep and binaryBooleanFalseRep representations (§13.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BinaryBooleanRep {
    /// Property is not specified.
    #[default]
    NotSpecified,
    /// Property is specified as empty string `""` (meaning any other value).
    Empty,
    /// Property is specified with an explicit integer value.
    Value(i64),
}

// =============================================================================
// §13.11–§13.13 Properties Specific to Calendar (Common, Text & Binary Representation)
// =============================================================================

define_dfdl_enum! {
    /// DFDL calendarCheckPolicy property controlling calendar date/time rollover (§13.11).
    pub enum CalendarCheckPolicy {
        /// Strict verification of days, months, and hours.
        Strict => "strict",
        /// Lax calendar parsing with date/time rollover normalization.
        #[default]
        Lax => "lax",
    }
}

define_dfdl_enum! {
    /// DFDL calendarFirstDayOfWeek property defining the first day of the week (§13.14.2).
    pub enum CalendarFirstDayOfWeek {
        /// Sunday is the first day of the week (default in DFDL).
        #[default]
        Sunday => "Sunday",
        /// Monday is the first day of the week.
        Monday => "Monday",
        /// Tuesday is the first day of the week.
        Tuesday => "Tuesday",
        /// Wednesday is the first day of the week.
        Wednesday => "Wednesday",
        /// Thursday is the first day of the week.
        Thursday => "Thursday",
        /// Friday is the first day of the week.
        Friday => "Friday",
        /// Saturday is the first day of the week.
        Saturday => "Saturday",
    }
}

define_dfdl_enum! {
    /// DFDL binaryCalendarRep property defining binary date/time serialization (§13.11).
    pub enum BinaryCalendarRep {
        /// 32-bit signed integer count of seconds since binaryCalendarEpoch (§13.11).
        #[default]
        BinarySeconds => "binarySeconds",
        /// 64-bit signed integer count of milliseconds since binaryCalendarEpoch (§13.11).
        BinaryMilliseconds => "binaryMilliseconds",
        /// Binary Coded Decimal format.
        Bcd => "bcd",
        /// Packed decimal format.
        Packed => "packed",
        /// IBM 4690 packed decimal format.
        Ibm4690Packed => "ibm4690Packed",
    }
}

// =============================================================================
// §13.15–§13.16 Properties for Nillable Elements
// =============================================================================

define_dfdl_enum! {
    /// DFDL NilKind property defining nil representation strategy (§13.1).
    pub enum NilKind {
        /// Nil value represented by literal value or character.
        #[default]
        LiteralValue => "literalValue",
        /// Nil value represented by literal character.
        LiteralCharacter => "literalCharacter",
        /// Nil value represented by logical scalar value.
        LogicalValue => "logicalValue",
    }
}

define_dfdl_enum! {
    /// DFDL NilValueDelimiterPolicy property defining delimiters for nil values (§13.15).
    pub enum NilValueDelimiterPolicy {
        /// Both initiator and terminator must be present for nil representation.
        #[default]
        Both => "both",
        /// Initiator must be present; terminator is omitted for nil representation.
        Initiator => "initiator",
        /// Terminator must be present; initiator is omitted for nil representation.
        Terminator => "terminator",
        /// Neither initiator nor terminator is present for nil representation.
        None => "none",
    }
}

// =============================================================================
// §14 Sequence Group & §16 Array Occurrence Properties
// =============================================================================

define_dfdl_enum! {
    /// Position of sequence member separator (§14.2).
    pub enum SeparatorPosition {
        /// Infix separator between elements.
        #[default]
        Infix => "infix",
        /// Prefix separator before each element.
        Prefix => "prefix",
        /// Postfix separator after each element.
        Postfix => "postfix",
    }
}

define_dfdl_enum! {
    /// Separator suppression policy for empty elements (§14.3).
    pub enum SeparatorSuppressionPolicy {
        /// Never suppress separators.
        #[default]
        Never => "never",
        /// Suppress trailing empty element separators.
        TrailingEmpty => "trailingEmpty",
        /// Suppress trailing empty element separators strictly.
        TrailingEmptyStrict => "trailingEmptyStrict",
        /// Suppress any empty element separators.
        AnyEmpty => "anyEmpty",
    }
}

define_dfdl_enum! {
    /// DFDL SequenceKind property defining member ordering strategy (§14.3).
    pub enum SequenceKind {
        /// Ordered sequence where members must appear in schema definition order.
        #[default]
        Ordered => "ordered",
        /// Unordered sequence where members may appear in data in arbitrary order.
        Unordered => "unordered",
    }
}

define_dfdl_enum! {
    /// DFDL OccursCountKind property defining array repetition strategy (§16).
    pub enum OccursCountKind {
        /// Fixed occurrences given by `maxOccurs` / `minOccurs`.
        Fixed => "fixed",
        /// Implicit occurrences up to maxOccurs or unbounded (§16.1).
        #[default]
        Implicit => "implicit",
        /// Parsed occurrences up to stream failure, EOF, or delimiter.
        Parsed => "parsed",
        /// Expression-driven occurrences evaluated dynamically via `dfdl:occursCount`.
        Expression => "expression",
        /// Occurrences parse until a stop value is encountered.
        StopValue => "stopValue",
    }
}

// =============================================================================
// §7 Statements, Assertions & Extensions
// =============================================================================

define_dfdl_enum! {
    /// Kind of DFDL assertion or discriminator test (§15).
    pub enum TestKind {
        /// Test expression in DFDL XPath syntax `{ ... }` (default).
        #[default]
        Expression => "expression",
        /// Test pattern in regular expression syntax.
        Pattern => "pattern",
    }
}

define_dfdl_enum! {
    /// DFDL failureType property for assertions (§7.4.1).
    pub enum FailureType {
        /// Assertion failure is a fatal processing error.
        #[default]
        ProcessingError => "processingError",
        /// Assertion failure is a recoverable error (diagnostic/validation).
        RecoverableError => "recoverableError",
    }
}

define_dfdl_enum! {
    /// DFDL parse/unparse policy (`dfdl:parseUnparsePolicy` or `dfdlx:parseUnparsePolicy`).
    pub enum ParseUnparsePolicy {
        /// Element supports both parsing and unparsing.
        #[default]
        Both => "both",
        /// Element supports parsing only.
        ParseOnly => "parseOnly",
        /// Element supports unparsing only.
        UnparseOnly => "unparseOnly",
    }
}
