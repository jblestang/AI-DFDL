//! Pure value types and DFDL enumeration descriptors shared across HIR, SIR, and execution backends.
//!
//! Backends should import structural and property enum types from this module rather than
//! `crate::schema::ir` so no backend depends on unlowered HIR definitions (`CompiledTerm`,
//! `TermKind`, `CompiledSchema`, `ResolvedProperties`).

pub use crate::schema::ir::{
    AlignmentKind, AlignmentUnits, BinaryBooleanRep, BinaryCalendarRep, BinaryFloatRep,
    BinaryNumberCheckPolicy, BinaryNumberRep, CalendarCheckPolicy, CalendarFirstDayOfWeek,
    DfdlProp, EmptyElementParsePolicy, EmptyValueDelimiterPolicy, EscapeCharacterPolicy,
    EscapeKind, FailureType, GenerateEscapeBlock, LengthKind, LengthUnits, NilKind,
    NilValueDelimiterPolicy, NodeId, OccursCountKind, ParseUnparsePolicy, Representation,
    SeparatorPosition, SeparatorSuppressionPolicy, SequenceKind, TestKind, TextJustification,
    TextNumberCheckPolicy, TextNumberRep, TextNumberRoundingMode, TextPadKind, TextTrimKind,
    TextZonedSignStyle, Utf16Width,
};
