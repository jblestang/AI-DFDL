//! Pre-compiled DFDL format property wrappers (`DfdlProp`) and `ResolvedProperties`.
//!
//! # Architecture Role
//!
//! During schema compilation, DFDL annotations scoped over `<xs:schema>`, `<xs:element>`,
//! `<xs:sequence>`, `<xs:choice>`, and simple/complex types are merged according to DFDL
//! scoping and short/long-form precedence rules into an immutable `ResolvedProperties` record
//! attached to each compiled IR node (`CompiledElement`, `CompiledSequence`, `CompiledChoice`).
//!
//! # Memory Layout & Hot/Cold Split
//!
//! Frequently accessed framing, encoding, length, delimiter, and common numeric/string fields
//! reside inline on `ResolvedProperties`. Infrequently populated property groups are boxed behind
//! `Option<Box<...>>` (`CalendarProperties`, `TextNumberExtras`, `BooleanProperties`,
//! `ColdExtProperties`, and `TextBidiProperties`) so schema terms that do not use those
//! features pay only a pointer overhead while preserving DFDL 1.0 defaults via accessor methods.
//!
//! # Key Invariants
//!
//! - Dynamic XPath expressions (`{ ... }`) are pre-compiled into `DfdlProp::Expression` values at
//!   schema resolution time; constant properties are stored as `DfdlProp::Constant` so hot-path
//!   parse/unparse loops avoid repeated expression parsing.
//! - Companion static fallback fields (such as `byte_order` and `encoding`) remain synchronized
//!   with constant defaults when a `*_prop` wrapper holds a runtime expression.
//! - Provenance flags `encoding_error_policy_defined` and `fill_byte_defined` default to `true`
//!   so hand-built IR instances in tests are not rejected as missing-property Schema Definition
//!   Errors (`SDE`), whereas schema compilation sets them from the resolved property chain.
//! - Runtime `dfdl:property($propertyName)` lookup lives solely in
//!   `dfdl_sir::SemanticSchema::lookup_dfdl_property` (`AUD-21`).
//!
//! # Normative References
//!
//! - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property syntax and scoping)
//! - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Property resolution rules)
//! - [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132) (Core DFDL properties)
//! - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) (Properties common to content and framing)
//! - [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) (Framing, delimiters, and length)
//! - [DFDL 1.0 §13](https://daffodil.apache.org/docs/dfdl/#_Toc62570158) (Simple type representations)
//! - [DFDL 1.0 §18.5.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570225) (`dfdl:property()` function)

mod accessors;
mod sub_structs;

pub use sub_structs::*;

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_infoset::value::{DfdlSimpleType, DfdlValue};
use dfdl_sir::common::CompiledEscapeScheme;
pub use dfdl_sir::common::SimpleTypeFacets;
use dfdl_sir::common::*;
use dfdl_types::error::DFDLError;
use dfdl_types::QName;

pub use dfdl_sir::types::{DfdlProp, DfdlPropExpr};

/// Resolved DFDL physical format properties bound to a schema term,
/// organized by OGF DFDL 1.0 Specification categories (§11–§17, with §13 Simple Types).
///
/// Each compiled term (`CompiledElement`, `CompiledSequence`, `CompiledChoice`) owns an instance
/// whose properties have already undergone DFDL scoping resolution (default format, ref chain,
/// simple-type restrictions, and local element annotations). Hot-path properties sit inline,
/// while type-specific or rarely used properties live in boxed cold structs (`text_number_extras`,
/// `boolean`, `calendar`, `ext`).
///
/// # Normative References
///
/// - [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071) (Property syntax)
/// - [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095) (Scoping and resolution)
/// - [DFDL 1.0 §11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) – [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212) (Format properties by category)
#[derive(Debug, Clone, PartialEq)]

pub struct ResolvedProperties {
    // -------------------------------------------------------------------------
    // §11 Properties Common to Both Content and Framing
    // -------------------------------------------------------------------------
    /// Static fallback byte ordering mode (`dfdl:byteOrder`, default `BigEndian`).
    pub byte_order: ByteOrder,
    /// Pre-compiled `dfdl:byteOrder` property (`DfdlProp::Constant(ByteOrder)` or `DfdlProp::Expression`).
    pub byte_order_prop: DfdlProp<ByteOrder>,
    /// Bit ordering mode (`dfdl:bitOrder`, `MostSignificantBitFirst` or `LeastSignificantBitFirst`).
    pub bit_order: BitOrder,
    /// Static fallback character encoding for textual content and delimiters (`dfdl:encoding`).
    pub encoding: dfdl_core::encoding::EncodingKind,
    /// Pre-compiled `dfdl:encoding` property (`DfdlProp::Constant(EncodingKind)` or `DfdlProp::Expression`).
    pub encoding_prop: DfdlProp<dfdl_core::encoding::EncodingKind>,
    /// Pre-computed character width in bits for sub-byte encodings (e.g. `1..=7` bits), or `None` if byte-aligned.
    pub encoding_char_bits: Option<usize>,
    /// Pre-computed mandatory character alignment in bits (e.g. `8` for UTF-8, `16` for UTF-16, `1` for sub-byte).
    pub encoding_unit_bits: usize,
    /// Whether `dfdl:encodingErrorPolicy` is `"error"` (`true`) vs. `"replace"` (`false`, default).
    pub encoding_error_policy_error: bool,
    /// Whether `dfdl:encodingErrorPolicy` is defined in the property chain (`true` by default for hand-built IR).
    pub encoding_error_policy_defined: bool,
    /// Bitset of all normative DFDL properties explicitly defined in the resolved scope
    /// (`DefinedProperties::ALL` by default for hand-built IR).
    pub defined_properties: dfdl_core::expr::DefinedProperties,
    /// DFDL `dfdl:ignoreCase` flag controlling case-insensitive delimiter and literal matching.
    pub ignore_case: bool,

    // -------------------------------------------------------------------------
    // §12.1–§12.2 Framing & Delimiter Properties
    // -------------------------------------------------------------------------
    /// Alignment boundary value in `alignment_units` required before parsing/unparsing (`dfdl:alignment`, default `1`).
    pub alignment: usize,
    /// Alignment units (`Bytes` or `Bits`) applied to `alignment`, `leading_skip`, and `trailing_skip` (`dfdl:alignmentUnits`).
    pub alignment_units: AlignmentUnits,
    /// Alignment kind (`Automatic` or `Manual`) (`dfdlx:alignmentKind`).
    pub alignment_kind: AlignmentKind,
    /// Count in `alignment_units` to skip before alignment and initiator (`dfdl:leadingSkip`, default `0`).
    pub leading_skip: usize,
    /// Count in `alignment_units` to skip after terminator (`dfdl:trailingSkip`, default `0`).
    pub trailing_skip: usize,
    /// Fill byte value written when inserting alignment or padding bytes (`dfdl:fillByte`, default `0x00`).
    pub fill_byte: u8,
    /// Whether `dfdl:fillByte` was defined in the resolved property chain (default `true` for hand-built IR);
    /// unparsing that requires fill bytes when `false` raises a Schema Definition Error (`SDE`).
    pub fill_byte_defined: bool,
    /// Pre-compiled initiator delimiter list if specified (`dfdl:initiator`).
    pub initiator_prop: Option<DfdlProp<String>>,
    /// Pre-compiled terminator delimiter list if specified (`dfdl:terminator`).
    pub terminator_prop: Option<DfdlProp<String>>,
    /// DFDL `dfdl:documentFinalTerminatorCanBeMissing` flag allowing EOF to satisfy the final terminator.
    pub document_final_terminator_can_be_missing: bool,
    /// DFDL `dfdl:emptyValueDelimiterPolicy` (`initiator`, `terminator`, `both`, or `none`, default `both` per §12.3.4).
    pub empty_value_delimiter_policy: EmptyValueDelimiterPolicy,
    /// DFDL `dfdl:emptyElementParsePolicy` (`treatAsEmpty` or `treatAsAbsent` per §9.4).
    pub empty_element_parse_policy: EmptyElementParsePolicy,

    // -------------------------------------------------------------------------
    // §12.3 Length Calculation Properties
    // -------------------------------------------------------------------------
    /// Length determination strategy (`dfdl:lengthKind`: `Explicit`, `Delimited`, `Implicit`, `Prefixed`, `Pattern`, `EndOfParent`).
    pub length_kind: LengthKind,
    /// Compile-time constant length in `length_units` when known statically (`dfdl:length`).
    pub length: Option<usize>,
    /// Pre-compiled `dfdl:length` property (`DfdlProp::Constant(usize)` or `DfdlProp::Expression`).
    pub length_prop: Option<DfdlProp<usize>>,
    /// Units (`Bytes`, `Bits`, or `Characters`) used to interpret `length` (`dfdl:lengthUnits`).
    pub length_units: LengthUnits,
    /// Optional prefix length simple-type descriptor when `lengthKind="prefixed"` (`dfdl:prefixLengthType`).
    pub prefix_length_type: Option<Box<PrefixLengthDescriptor>>,
    /// Whether the prefixed length value includes the byte/bit length of the prefix itself (`dfdl:prefixIncludesPrefixLength`).
    pub prefix_includes_prefix_length: bool,

    // -------------------------------------------------------------------------
    // §13.1 Properties Common to All Simple Types
    // -------------------------------------------------------------------------
    /// Physical representation mode (`dfdl:representation`: `Text` or `Binary`).
    pub representation: Representation,

    // -------------------------------------------------------------------------
    // §13.2 Properties Common to All Simple Types with Text Representation & §13.2.1 EscapeScheme
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:textPadKind` controlling padding insertion during unparse (`none` or `padChar`, default `none`).
    pub text_pad_kind: TextPadKind,
    /// Text trimming strategy (`None`, `PadChar`, `Head`, `Tail`, `Both`) applied during parse (`dfdl:textTrimKind`).
    pub text_trim_kind: TextTrimKind,
    /// DFDL `dfdl:textOutputMinLength` minimum character count enforced when padding on unparse (default `0`).
    pub text_output_min_length: usize,
    /// Compiled `dfdl:escapeScheme` definition if bound to this term (§13.2.1).
    pub escape_scheme: Option<Box<CompiledEscapeScheme>>,

    // -------------------------------------------------------------------------
    // §13.4 Properties Specific to String
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:textStringJustification` controlling string padding/trimming direction (default `Left`).
    pub text_string_justification: TextJustification,
    /// Single-character text padding string (`dfdl:textStringPadCharacter`, default `" "`).
    pub text_pad_char: String,
    /// DFDL `dfdl:truncateSpecifiedLengthString` flag allowing truncation when unparsing fixed-length strings (default `false`).
    pub truncate_specified_length_string: bool,

    // -------------------------------------------------------------------------
    // §13.5 Properties Specific to Number with Text or Binary Representation
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:decimalSigned` flag indicating whether packed/text decimals carry a sign (default `true`).
    pub decimal_signed: bool,

    // -------------------------------------------------------------------------
    // §13.6 Properties Specific to Number with Text Representation
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:textNumberRep` representation (`standard` or `zoned`, default `standard`).
    pub text_number_rep: TextNumberRep,
    /// Text number check policy (`Lax` or `Strict`) governing pattern conformance (`dfdl:textNumberCheckPolicy`).
    pub text_number_check_policy: TextNumberCheckPolicy,
    /// DFDL `dfdl:textNumberJustification` controlling numeric padding/trimming direction (default `Right`).
    pub text_number_justification: TextJustification,
    /// Radix for textual integer representation (`2`, `8`, `10`, or `16`; default `10`) (`dfdl:textStandardBase`).
    pub text_standard_base: u32,
    /// Boxed cold text-number pattern, separators, rounding, pad character, NaN/Inf/Zero rep, and zoned sign properties (§13.6).
    pub text_number_extras: Option<Box<TextNumberExtras>>,

    // -------------------------------------------------------------------------
    // §13.7 Properties Specific to Number with Binary Representation
    // -------------------------------------------------------------------------
    /// DFDL `dfdl:binaryNumberRep` format (`binary`, `packed`, `bcd`, or `ibm4690Packed`).
    pub binary_number_rep: BinaryNumberRep,
    /// DFDL `dfdl:binaryDecimalVirtualPoint` base-10 exponent shift applied to binary decimal integers (default `0`).
    pub binary_decimal_virtual_point: i32,

    // -------------------------------------------------------------------------
    // §13.9–§13.10 Properties Specific to Boolean Representation
    // -------------------------------------------------------------------------
    /// Boxed cold boolean text/binary representation properties (§13.9–§13.10).
    pub boolean: Option<Box<BooleanProperties>>,

    // -------------------------------------------------------------------------
    // §13.11–§13.13 Properties Specific to Calendar Representation
    // -------------------------------------------------------------------------
    /// Boxed cold calendar format properties (§13.11–§13.13).
    pub calendar: Option<Box<CalendarProperties>>,

    // -------------------------------------------------------------------------
    // §13.15–§13.16 Properties for Nillable Elements
    // -------------------------------------------------------------------------
    /// Nil value representation strategy (`LiteralValue`, `LiteralCharacter`, `LogicalValue`) (`dfdl:nilKind`).
    pub nil_kind: NilKind,
    /// Pre-compiled whitespace-separated `dfdl:nilValue` token list or dynamic expression.
    pub nil_value_prop: Option<DfdlProp<String>>,
    /// Delimiter policy (`Initiator`, `Terminator`, `Both`, `None`) for nil elements (`dfdl:nilValueDelimiterPolicy`).
    pub nil_value_delimiter_policy: NilValueDelimiterPolicy,

    // -------------------------------------------------------------------------
    // §14 Sequence Group Properties
    // -------------------------------------------------------------------------
    /// Sequence ordering strategy (`Ordered` or `Unordered`) (`dfdl:sequenceKind`, §14.3).
    pub sequence_kind: SequenceKind,
    /// Pre-compiled sequence separator delimiter list if specified (`dfdl:separator`).
    pub separator_prop: Option<DfdlProp<String>>,
    /// Separator placement relative to sequence children (`Infix`, `Prefix`, `Postfix`) (`dfdl:separatorPosition`).
    pub separator_position: SeparatorPosition,
    /// Separator suppression policy for empty or trailing elements (`dfdl:separatorSuppressionPolicy`).
    pub separator_suppression_policy: SeparatorSuppressionPolicy,
    /// Initiated content policy for sequence/choice branches (`dfdl:initiatedContent`).
    pub initiated_content: bool,
    /// Whether this term resides inside a hidden group and must be omitted from the public infoset (§14.2).
    pub is_hidden: bool,

    // -------------------------------------------------------------------------
    // §15 Choice Group Properties
    // -------------------------------------------------------------------------
    /// Choice length strategy (`Implicit` or `Explicit`) (`dfdl:choiceLengthKind`).
    pub choice_length_kind: LengthKind,
    /// Explicit choice branch container length in bytes when `choiceLengthKind="explicit"` (`dfdl:choiceLength`, §15.1.2).
    pub choice_length: Option<usize>,
    /// Optional raw `dfdl:choiceDispatchKey` expression string for direct-dispatch choices (§15).
    pub choice_dispatch_key: Option<String>,
    /// Pre-compiled `dfdl:choiceDispatchKey` expression AST evaluated against the parser/unparser context.
    pub choice_dispatch_key_ast: Option<Box<dfdl_core::expr::ast::ExprAst>>,
    /// Optional space-separated `dfdl:choiceBranchKey` match keys on a choice branch (§15).
    pub choice_branch_key: Option<String>,
    /// Optional integer range list (`dfdlx:choiceBranchKeyRanges`, e.g. `"1 10 20 25"`) on a choice branch.
    pub choice_branch_key_ranges: Option<String>,

    // -------------------------------------------------------------------------
    // §16 Arrays and Optional Elements
    // -------------------------------------------------------------------------
    /// Occurrence count strategy (`Fixed`, `Implicit`, `Parsed`, `Expression`, `StopValue`) (`dfdl:occursCountKind`).
    pub occurs_count_kind: OccursCountKind,
    /// Pre-compiled `dfdl:occursCount` property (`DfdlProp::Constant(usize)` or `DfdlProp::Expression`).
    pub occurs_count_prop: Option<DfdlProp<usize>>,

    // -------------------------------------------------------------------------
    // §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables
    // -------------------------------------------------------------------------
    /// Pre-compiled `dfdl:inputValueCalc` expression evaluated during parsing instead of reading bitstream content.
    pub input_value_calc_prop: Option<DfdlProp<String>>,
    /// Pre-compiled `dfdl:outputValueCalc` expression evaluated during unparsing to synthesize wire values.
    pub output_value_calc_prop: Option<DfdlProp<String>>,
    /// Compiled `dfdl:assert` statements evaluated at this term's point of uncertainty (§7.3).
    pub asserts: Vec<CompiledAssert>,
    /// Optional raw `dfdl:discriminator` expression or pattern string (§7.4).
    pub discriminator: Option<String>,
    /// Pre-compiled `dfdl:discriminator` expression AST when `discriminator_test_kind` is `Expression`.
    pub discriminator_ast: Option<Box<dfdl_core::expr::ast::ExprAst>>,
    /// Pre-compiled `dfdl:discriminator` regular expression when `discriminator_test_kind` is `Pattern`.
    pub discriminator_regex: Option<Box<dfdl_core::pattern::DfdlRegex>>,
    /// Discriminator evaluation kind (`Expression` or `Pattern`).
    pub discriminator_test_kind: TestKind,
    /// Optional diagnostic message emitted when the discriminator evaluates to `false`.
    pub discriminator_message: Option<String>,
    /// Pre-compiled `dfdl:setVariable` annotations stored as `(var_qname, Option<ExprAst>, raw_value_or_expr)` (§7.7).
    pub set_variables_compiled: Vec<(QName, Option<dfdl_core::expr::ExprAst>, String)>,
    /// Pre-compiled `dfdl:newVariableInstance` annotations stored as `(var_qname, Option<ExprAst>, Option<raw_default>)` (§7.7).
    pub new_variable_instances_compiled:
        Vec<(QName, Option<dfdl_core::expr::ExprAst>, Option<String>)>,

    // -------------------------------------------------------------------------
    // Extensions (`dfdlx:`, `daf:`) & XSD Facets
    // -------------------------------------------------------------------------
    /// DFDL parse/unparse capability policy (`dfdl:parseUnparsePolicy` or `dfdlx:parseUnparsePolicy`).
    pub parse_unparse_policy: ParseUnparsePolicy,
    /// XSD Simple Type Restriction Facets (`minLength`, `maxLength`, `pattern`, `enumeration`, bounds, digits).
    pub facets: SimpleTypeFacets,
    /// Boxed cold extension and rare framing properties (`dfdlx:layer`, `dfdlx:repType`, `hiddenGroupRef`, provenance).
    pub ext: Option<Box<ColdExtProperties>>,
    /// Active XML namespace `(prefix, uri)` bindings in lexical scope at this term (§6.1, §18.4).
    pub in_scope_namespaces: Vec<(String, String)>,
    /// Whether this string element carries serialized XML infoset fragments (`dfdlx:runtimeProperties="stringAsXml=true"`).
    pub string_as_xml: bool,
}

/// Initializes `ResolvedProperties` with safe baseline DFDL 1.0 defaults and empty cold boxes.
impl Default for ResolvedProperties {
    /// Returns a `ResolvedProperties` configured with UTF-8 encoding, `alignment = 1`, `fill_byte = 0`,
    /// `decimal_signed = true`, `text_standard_base = 10`, and `None` for all boxed cold structs.
    ///
    /// Note that `encoding_error_policy_defined` and `fill_byte_defined` are initialized to `true`
    /// so hand-built test IR does not trigger missing-property Schema Definition Errors.
    fn default() -> Self {
        Self {
            // §11 Content & Framing Common: UTF-8 (8-bit unit alignment), replace error policy.
            byte_order: ByteOrder::default(),
            byte_order_prop: DfdlProp::constant(ByteOrder::default()),
            bit_order: BitOrder::default(),
            encoding: dfdl_core::encoding::EncodingKind::Utf8,
            encoding_prop: DfdlProp::constant(dfdl_core::encoding::EncodingKind::Utf8),
            encoding_char_bits: None,
            encoding_unit_bits: 8,
            encoding_error_policy_error: false,
            encoding_error_policy_defined: true,
            defined_properties: dfdl_core::expr::DefinedProperties::ALL,
            ignore_case: false,
            // §12.1–§12.2 Framing & Delimiters: 1-unit alignment, zero skip, 0x00 fill byte.
            alignment: 1,
            alignment_units: AlignmentUnits::default(),
            alignment_kind: AlignmentKind::default(),
            leading_skip: 0,
            trailing_skip: 0,
            fill_byte: 0,
            fill_byte_defined: true,
            initiator_prop: None,
            terminator_prop: None,
            document_final_terminator_can_be_missing: false,
            empty_value_delimiter_policy: EmptyValueDelimiterPolicy::default(),
            empty_element_parse_policy: EmptyElementParsePolicy::default(),
            // §12.3 Length Properties
            length_kind: LengthKind::default(),
            length: None,
            length_prop: None,
            length_units: LengthUnits::default(),
            prefix_length_type: None,
            prefix_includes_prefix_length: false,
            // §13.1 Properties Common to All Simple Types
            representation: Representation::default(),
            // §13.2 Text Common & §13.2.1 EscapeScheme
            text_pad_kind: TextPadKind::default(),
            text_trim_kind: TextTrimKind::default(),
            text_output_min_length: 0,
            escape_scheme: None,
            // §13.4 Properties Specific to String: left-justified, space-padded.
            text_string_justification: TextJustification::Left,
            text_pad_char: String::from(" "),
            truncate_specified_length_string: false,
            // §13.5 Properties Specific to Number with Text or Binary Representation
            decimal_signed: true,
            // §13.6 Properties Specific to Number with Text Representation: base-10, right-justified, lax.
            text_number_rep: TextNumberRep::default(),
            text_number_check_policy: TextNumberCheckPolicy::Lax,
            text_number_justification: TextJustification::Right,
            text_standard_base: 10,
            text_number_extras: None,
            // §13.7 Properties Specific to Number with Binary Representation
            binary_number_rep: BinaryNumberRep::default(),
            binary_decimal_virtual_point: 0,
            // §13.9–§13.10 Properties Specific to Boolean Representation
            boolean: None,
            // §13.11–§13.13 Properties Specific to Calendar Representation
            calendar: None,
            // §13.15–§13.16 Properties for Nillable Elements
            nil_kind: NilKind::default(),
            nil_value_prop: None,
            nil_value_delimiter_policy: NilValueDelimiterPolicy::default(),
            // §14 Sequence Groups
            sequence_kind: SequenceKind::default(),
            separator_prop: None,
            separator_position: SeparatorPosition::default(),
            separator_suppression_policy: SeparatorSuppressionPolicy::default(),
            initiated_content: false,
            is_hidden: false,
            // §15 Choice Groups
            choice_length_kind: LengthKind::Implicit,
            choice_length: None,
            choice_dispatch_key: None,
            choice_dispatch_key_ast: None,
            choice_branch_key: None,
            choice_branch_key_ranges: None,
            // §16 Arrays and Optional Elements
            occurs_count_kind: OccursCountKind::default(),
            occurs_count_prop: None,
            // §17 Calculated Value Properties & §7 Assertions / Discriminators / Variables
            input_value_calc_prop: None,
            output_value_calc_prop: None,
            asserts: Vec::new(),
            discriminator: None,
            discriminator_ast: None,
            discriminator_regex: None,
            discriminator_test_kind: TestKind::default(),
            discriminator_message: None,
            set_variables_compiled: Vec::new(),
            new_variable_instances_compiled: Vec::new(),
            // Extensions & XSD Facets
            parse_unparse_policy: ParseUnparsePolicy::default(),
            facets: SimpleTypeFacets::default(),
            ext: None,
            in_scope_namespaces: Vec::new(),
            string_as_xml: false,
        }
    }
}
