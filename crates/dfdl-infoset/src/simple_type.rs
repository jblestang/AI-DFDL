//! Primitive and built-in derived simple type descriptors (`DfdlSimpleType`).
//!
//! Extracted from `crate::value` so calendar parsing modules (`iso_calendar`) can reference
//! [`DfdlSimpleType`] without introducing a module dependency cycle with `DfdlValue`.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057) (Simple Types)
//! - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/) (Built-in Datatypes)

/// Primitive and built-in derived simple types supported by DFDL 1.0.
///
/// Each variant corresponds to an XML Schema built-in datatype permitted for DFDL simple
/// elements, variables, and expression intermediate values. Arbitrary-precision types
/// (`Decimal`, `Integer`, `NonNegativeInteger`) and calendar types (`DateTime`, `Date`, `Time`)
/// are validated against XSD lexical rules and carried as canonical strings in `DfdlValue`.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
/// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DfdlSimpleType {
    /// Character string scalar type (`xs:string`); preserves arbitrary Unicode text.
    String,
    /// 32-bit two's-complement signed integer (`xs:int`, range `[-2^31, 2^31 - 1]`).
    Int,
    /// 64-bit two's-complement signed integer (`xs:long`, range `[-2^63, 2^63 - 1]`).
    Long,
    /// 16-bit two's-complement signed integer (`xs:short`, range `[-32768, 32767]`).
    Short,
    /// 8-bit two's-complement signed integer (`xs:byte`, range `[-128, 127]`).
    Byte,
    /// 64-bit unsigned integer (`xs:unsignedLong`, range `[0, 2^64 - 1]`).
    UnsignedLong,
    /// 32-bit unsigned integer (`xs:unsignedInt`, range `[0, 2^32 - 1]`).
    UnsignedInt,
    /// 16-bit unsigned integer (`xs:unsignedShort`, range `[0, 65535]`).
    UnsignedShort,
    /// 8-bit unsigned integer (`xs:unsignedByte`, range `[0, 255]`).
    UnsignedByte,
    /// Logical boolean type (`xs:boolean`); lexical values `"true"`, `"false"`, `"1"`, `"0"`.
    Boolean,
    /// Single-precision 32-bit IEEE-754 binary floating-point (`xs:float`).
    Float,
    /// Double-precision 64-bit IEEE-754 binary floating-point (`xs:double`).
    Double,
    /// Raw octet sequence encoded in hexadecimal (`xs:hexBinary`).
    HexBinary,
    /// ISO-8601 / XSD calendar date and time with optional timezone (`xs:dateTime`).
    DateTime,
    /// ISO-8601 / XSD calendar date with optional timezone (`xs:date`).
    Date,
    /// ISO-8601 / XSD calendar time of day with optional timezone (`xs:time`).
    Time,
    /// Arbitrary-precision base-10 decimal (`xs:decimal`); exponent notation is disallowed.
    Decimal,
    /// Arbitrary-precision signed integer (`xs:integer`), derived from `xs:decimal`.
    Integer,
    /// Arbitrary-precision non-negative integer (`xs:nonNegativeInteger`, `>= 0`).
    NonNegativeInteger,
}

impl DfdlSimpleType {
    /// Returns the QName-prefixed XSD lexical type name (e.g. `"xs:string"`, `"xs:int"`).
    ///
    /// Used in schema diagnostics, type-mismatch error messages, and XML infoset metadata.
    ///
    /// # Returns
    ///
    /// A static string literal in the `"xs:<localName>"` form defined by XML Schema 1.0 Part 2.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[must_use]
    pub const fn xsd_name(&self) -> &'static str {
        match self {
            Self::String => "xs:string",
            Self::Int => "xs:int",
            Self::Long => "xs:long",
            Self::Short => "xs:short",
            Self::Byte => "xs:byte",
            Self::UnsignedLong => "xs:unsignedLong",
            Self::UnsignedInt => "xs:unsignedInt",
            Self::UnsignedShort => "xs:unsignedShort",
            Self::UnsignedByte => "xs:unsignedByte",
            Self::Boolean => "xs:boolean",
            Self::Float => "xs:float",
            Self::Double => "xs:double",
            Self::HexBinary => "xs:hexBinary",
            Self::DateTime => "xs:dateTime",
            Self::Date => "xs:date",
            Self::Time => "xs:time",
            Self::Decimal => "xs:decimal",
            Self::Integer => "xs:integer",
            Self::NonNegativeInteger => "xs:nonNegativeInteger",
        }
    }

    /// Returns the unprefixed XML Schema local type name (e.g. `"int"`, `"nonNegativeInteger"`).
    ///
    /// Matches XML Schema 1.0 Part 2 datatype local names without the `"xs:"` prefix for use
    /// in diagnostics and schema facet validation.
    ///
    /// # Returns
    ///
    /// A static string literal in camelCase form (e.g. `"hexBinary"`, `"dateTime"`).
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    /// - [XML Schema 1.0 Part 2](https://www.w3.org/TR/xmlschema-2/)
    #[must_use]
    pub const fn xsd_local_name(&self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Int => "int",
            Self::Long => "long",
            Self::Short => "short",
            Self::Byte => "byte",
            Self::UnsignedLong => "unsignedLong",
            Self::UnsignedInt => "unsignedInt",
            Self::UnsignedShort => "unsignedShort",
            Self::UnsignedByte => "unsignedByte",
            Self::Boolean => "boolean",
            Self::Float => "float",
            Self::Double => "double",
            Self::HexBinary => "hexBinary",
            Self::DateTime => "dateTime",
            Self::Date => "date",
            Self::Time => "time",
            Self::Decimal => "decimal",
            Self::Integer => "integer",
            Self::NonNegativeInteger => "nonNegativeInteger",
        }
    }

    /// Returns the capitalized Daffodil diagnostic type name (e.g. `"String"`, `"HexBinary"`).
    ///
    /// Matches Apache Daffodil's `NodeInfo.PrimType` naming convention for user-facing parser
    /// and unparser diagnostic messages.
    ///
    /// # Returns
    ///
    /// A static PascalCase type name corresponding to this `DfdlSimpleType` variant.
    #[must_use]
    pub const fn display_name(&self) -> &'static str {
        match self {
            Self::String => "String",
            Self::Int => "Int",
            Self::Long => "Long",
            Self::Short => "Short",
            Self::Byte => "Byte",
            Self::UnsignedLong => "UnsignedLong",
            Self::UnsignedInt => "UnsignedInt",
            Self::UnsignedShort => "UnsignedShort",
            Self::UnsignedByte => "UnsignedByte",
            Self::Boolean => "Boolean",
            Self::Float => "Float",
            Self::Double => "Double",
            Self::HexBinary => "HexBinary",
            Self::DateTime => "DateTime",
            Self::Date => "Date",
            Self::Time => "Time",
            Self::Decimal => "Decimal",
            Self::Integer => "Integer",
            Self::NonNegativeInteger => "NonNegativeInteger",
        }
    }

    /// Returns `true` if this primitive type is numeric according to DFDL 1.0 §5.1.
    ///
    /// Numeric types comprise fixed-width signed/unsigned integers (`Byte`..`Long`,
    /// `UnsignedByte`..`UnsignedLong`), IEEE floats (`Float`, `Double`), and arbitrary-precision
    /// numeric types (`Decimal`, `Integer`, `NonNegativeInteger`). Non-numeric types (`String`,
    /// `Boolean`, `HexBinary`, and calendar types) return `false`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057)
    #[must_use]
    pub const fn is_numeric(&self) -> bool {
        matches!(
            self,
            Self::Int
                | Self::Long
                | Self::Short
                | Self::Byte
                | Self::UnsignedLong
                | Self::UnsignedInt
                | Self::UnsignedShort
                | Self::UnsignedByte
                | Self::Float
                | Self::Double
                | Self::Decimal
                | Self::Integer
                | Self::NonNegativeInteger
        )
    }
}

#[cfg(test)]
mod tests {
    use super::DfdlSimpleType;

    /// Verifies lexical names, display names, and numeric classification for `DfdlSimpleType`.
    #[test]
    fn test_simple_type_metadata() {
        assert_eq!(DfdlSimpleType::Int.xsd_name(), "xs:int");
        assert_eq!(DfdlSimpleType::HexBinary.display_name(), "HexBinary");
        assert!(DfdlSimpleType::Decimal.is_numeric());
        assert!(!DfdlSimpleType::String.is_numeric());
        assert!(!DfdlSimpleType::Date.is_numeric());
        let all = [
            DfdlSimpleType::String,
            DfdlSimpleType::Int,
            DfdlSimpleType::Long,
            DfdlSimpleType::Short,
            DfdlSimpleType::Byte,
            DfdlSimpleType::UnsignedLong,
            DfdlSimpleType::UnsignedInt,
            DfdlSimpleType::UnsignedShort,
            DfdlSimpleType::UnsignedByte,
            DfdlSimpleType::Boolean,
            DfdlSimpleType::Float,
            DfdlSimpleType::Double,
            DfdlSimpleType::HexBinary,
            DfdlSimpleType::DateTime,
            DfdlSimpleType::Date,
            DfdlSimpleType::Time,
            DfdlSimpleType::Decimal,
            DfdlSimpleType::Integer,
            DfdlSimpleType::NonNegativeInteger,
        ];
        for st in all {
            assert_eq!(alloc::format!("xs:{}", st.xsd_local_name()), st.xsd_name());
        }
    }
}
