//! Layout computation and field extraction from DFDL schema IR.
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172).

use dfdl_core::encoding::EncodingKind;
use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::schema::ir::{
    AlignmentKind, AlignmentUnits, BinaryBooleanRep, BinaryFloatRep, BinaryNumberRep,
    CompiledElement, CompiledSchema, CompiledTerm, CompiledType, LengthKind, LengthUnits, NodeId,
    ParseUnparsePolicy, Representation, ResolvedProperties, SequenceKind, TermKind, TextPadKind,
    TextTrimKind,
};

use crate::error::{JitError, JitResult};

/// Maximum record or wire size (16 MiB) accepted by the JIT compiler.
/// Keeps all byte offsets strictly within `i32::MAX` to prevent Cranelift `Offset32` wraparound.
pub const MAX_JIT_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// Metadata for a single field in the compiled JIT layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitFieldMeta {
    /// Element local name.
    pub name: String,
    /// Simple type of the field.
    pub simple_type: DfdlSimpleType,
    /// Bit offset in the incoming wire buffer.
    pub wire_bit_offset: usize,
    /// Bit length on the wire.
    pub wire_bit_length: usize,
    /// Byte order on the wire.
    pub byte_order: ByteOrder,
    /// Offset in the destination output record buffer (in bytes).
    pub dst_offset: usize,
    /// Size in the destination output record buffer (in bytes).
    pub dst_size: usize,
    /// Whether the integer value is signed.
    pub is_signed: bool,
    /// Whether the value is floating-point.
    pub is_float: bool,
}

/// A choice branch in a JIT layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitBranchLayout {
    /// Branch identifier or discriminant value.
    pub discriminant: u32,
    /// Expected discriminator tag value on wire (e.g. byte value like b'T').
    pub tag_value: u64,
    /// Wire bit offset of the discriminator tag.
    pub tag_bit_offset: usize,
    /// Bit width of the discriminator tag.
    pub tag_bit_length: usize,
    /// Fields in this branch.
    pub fields: Vec<JitFieldMeta>,
    /// Minimum wire bytes required by this branch.
    pub min_wire_bytes: usize,
}

/// The complete layout of a binary record parsed by the JIT compiler.
#[derive(Debug, Clone)]
pub struct JitRecordLayout {
    /// Root element name.
    pub root_name: String,
    /// Sequential fields if flat sequence.
    pub fields: Vec<JitFieldMeta>,
    /// Choice branches if top-level sequence contains a choice.
    pub choice_branches: Vec<JitBranchLayout>,
    /// Total size in bytes of the destination output buffer.
    pub record_size: usize,
    /// Minimum wire bytes required to parse the record.
    pub min_wire_bytes: usize,
    /// Fill byte used to initialize gap/alignment/skip bytes during JIT encoding.
    pub fill_byte: u8,
}

impl JitRecordLayout {
    /// Maximum wire bytes across all branches.
    #[must_use]
    pub fn max_wire_bytes(&self) -> usize {
        if self.choice_branches.is_empty() {
            self.min_wire_bytes
        } else {
            self.choice_branches
                .iter()
                .map(|b| b.min_wire_bytes)
                .max()
                .unwrap_or(self.min_wire_bytes)
        }
    }

    /// Computes the JIT layout from a [`CompiledSchema`].
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if the schema contains dynamic text formatting,
    /// variable delimiters, or unsupported complex expressions.
    pub fn from_schema(schema: &CompiledSchema, root_name_opt: Option<&str>) -> JitResult<Self> {
        let root_id = if let Some(name) = root_name_opt {
            schema.find_term_by_name(name).ok_or_else(|| {
                JitError::UnsupportedSchema(format!("root element '{name}' not found in schema"))
            })?
        } else {
            schema.root_element_id
        };

        let root_term = schema.get_term(root_id).ok_or_else(|| {
            JitError::UnsupportedSchema("root term not found in schema".to_string())
        })?;

        let (root_elem, child_id) = match &root_term.kind {
            TermKind::Element(elem) => match &elem.type_ir {
                CompiledType::Complex(cid) => (elem, *cid),
                _ => {
                    return Err(JitError::UnsupportedSchema(
                        "root element must be a complex type".to_string(),
                    ));
                }
            },
            _ => {
                return Err(JitError::UnsupportedSchema(
                    "root term must be an element".to_string(),
                ));
            }
        };

        Self::check_common_unsupported_props(&root_elem.name.local_name, &root_term.properties, false)?;

        let mut fields = Vec::new();
        let mut branches = Vec::new();
        let mut wire_bit_cursor = 0usize;
        let mut dst_byte_cursor = 4usize; // Reserve 4 bytes for discriminant tag
        let mut record_fill_byte: Option<u8> = None;
        if root_term.properties.fill_byte_defined {
            Self::record_fill_byte(&mut record_fill_byte, root_term.properties.fill_byte)?;
        }

        Self::flatten_term(
            schema,
            child_id,
            &mut fields,
            &mut branches,
            &mut wire_bit_cursor,
            &mut dst_byte_cursor,
            false,
            &mut record_fill_byte,
        )?;

        let (min_wire_bytes, record_size) = if branches.is_empty() {
            (
                wire_bit_cursor.saturating_add(7) / 8,
                (dst_byte_cursor.saturating_add(7) / 8).saturating_mul(8),
            )
        } else {
            let min_b = branches.iter().map(|b| b.min_wire_bytes).min().unwrap_or(0);
            let max_dst = branches
                .iter()
                .flat_map(|b| b.fields.iter())
                .map(|f| f.dst_offset.saturating_add(f.dst_size))
                .max()
                .unwrap_or(dst_byte_cursor);
            (min_b, (max_dst.saturating_add(7) / 8).saturating_mul(8))
        };

        let layout = Self {
            root_name: root_elem.name.local_name.clone(),
            fields,
            choice_branches: branches,
            record_size,
            min_wire_bytes,
            fill_byte: record_fill_byte.unwrap_or(0),
        };
        layout.validate()?;
        Ok(layout)
    }

    /// Validates all memory-safety invariants on a [`JitRecordLayout`] before JIT codegen.
    ///
    /// Prevents untrusted or manually constructed layouts from triggering out-of-bounds
    /// Cranelift loads/stores, `Offset32` wraparound, discriminant clobbering, or invalid
    /// scalar transfer widths.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if any layout invariant is violated.
    pub fn validate(&self) -> JitResult<()> {
        if self.record_size > MAX_JIT_RECORD_BYTES || self.min_wire_bytes > MAX_JIT_RECORD_BYTES {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT layout exceeds maximum {MAX_JIT_RECORD_BYTES}-byte limit"
            )));
        }
        if !self.fields.is_empty() && !self.choice_branches.is_empty() {
            return Err(JitError::UnsupportedSchema(
                "JIT layout cannot mix top-level fields and choice branches".to_string(),
            ));
        }
        if !self.choice_branches.is_empty() {
            if self.record_size < 4 {
                return Err(JitError::UnsupportedSchema(
                    "JIT choice layout requires record_size >= 4 for discriminant".to_string(),
                ));
            }
            let mut seen_tags: Vec<u64> = Vec::new();
            let mut seen_discs: Vec<u32> = Vec::new();
            let mut expected_tag_bit_offset: Option<usize> = None;

            for branch in &self.choice_branches {
                if branch.tag_value > 255 {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT choice tag {} exceeds single-byte range",
                        branch.tag_value
                    )));
                }
                if seen_tags.contains(&branch.tag_value) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "duplicate JIT choice tag {}",
                        branch.tag_value
                    )));
                }
                seen_tags.push(branch.tag_value);

                if seen_discs.contains(&branch.discriminant) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "duplicate JIT choice discriminant {}",
                        branch.discriminant
                    )));
                }
                seen_discs.push(branch.discriminant);

                if branch.tag_bit_length != 8 || !branch.tag_bit_offset.is_multiple_of(8) {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice tag must be 8 bits and byte-aligned".to_string(),
                    ));
                }
                match expected_tag_bit_offset {
                    Some(prev) if prev != branch.tag_bit_offset => {
                        return Err(JitError::UnsupportedSchema(
                            "JIT choice branches must share the same tag_bit_offset".to_string(),
                        ));
                    }
                    None => expected_tag_bit_offset = Some(branch.tag_bit_offset),
                    Some(_) => {}
                }

                let tag_byte_offset = branch.tag_bit_offset / 8;
                if i32::try_from(tag_byte_offset).is_err() {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice tag offset overflows i32".to_string(),
                    ));
                }
                if branch.min_wire_bytes > MAX_JIT_RECORD_BYTES
                    || branch.min_wire_bytes < tag_byte_offset.saturating_add(1)
                {
                    return Err(JitError::UnsupportedSchema(
                        "JIT choice branch min_wire_bytes must cover its tag byte and stay within limits"
                            .to_string(),
                    ));
                }
                if self.min_wire_bytes > branch.min_wire_bytes {
                    return Err(JitError::UnsupportedSchema(
                        "JIT layout min_wire_bytes exceeds branch min_wire_bytes".to_string(),
                    ));
                }

                for field in &branch.fields {
                    Self::validate_field(field, branch.min_wire_bytes, self.record_size, 4)?;
                }
            }
        } else {
            for field in &self.fields {
                Self::validate_field(field, self.min_wire_bytes, self.record_size, 0)?;
            }
        }
        Ok(())
    }

    fn validate_field(
        field: &JitFieldMeta,
        wire_bytes: usize,
        record_size: usize,
        min_dst_offset: usize,
    ) -> JitResult<()> {
        if field.dst_offset < min_dst_offset {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' dst_offset {} below minimum {}",
                field.name, field.dst_offset, min_dst_offset
            )));
        }
        let Some(end_dst) = field.dst_offset.checked_add(field.dst_size) else {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' destination range overflows",
                field.name
            )));
        };
        if end_dst > record_size
            || i32::try_from(field.dst_offset).is_err()
            || i32::try_from(end_dst).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' destination range [{}..{}) out of bounds for record_size {}",
                field.name, field.dst_offset, end_dst, record_size
            )));
        }

        let Some(end_bit) = field.wire_bit_offset.checked_add(field.wire_bit_length) else {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' wire bit range overflows",
                field.name
            )));
        };
        let end_wire_byte = end_bit.div_ceil(8);
        if end_wire_byte > wire_bytes
            || i32::try_from(field.wire_bit_offset / 8).is_err()
            || i32::try_from(wire_bytes).is_err()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT field '{}' wire range [{}..{}) bits out of bounds for {} wire bytes",
                field.name, field.wire_bit_offset, end_bit, wire_bytes
            )));
        }

        let is_byte_aligned =
            field.wire_bit_offset.is_multiple_of(8) && field.wire_bit_length.is_multiple_of(8);

        match field.simple_type {
            DfdlSimpleType::Boolean => {
                if field.dst_size != 1 || field.is_float {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT boolean field '{}' invalid dst storage",
                        field.name
                    )));
                }
                if field.wire_bit_length == 0 || field.wire_bit_length > 64 {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT boolean field '{}' bit length {} out of range",
                        field.name, field.wire_bit_length
                    )));
                }
                if is_byte_aligned {
                    if !matches!(field.wire_bit_length, 8 | 16 | 32 | 64) {
                        return Err(JitError::UnsupportedSchema(format!(
                            "JIT byte-aligned boolean field '{}' invalid width {}",
                            field.name, field.wire_bit_length
                        )));
                    }
                } else if (field.wire_bit_offset % 8).saturating_add(field.wire_bit_length) > 64
                    || field.byte_order != ByteOrder::BigEndian
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT sub-byte boolean field '{}' unsupported span or byte order",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Byte
            | DfdlSimpleType::UnsignedByte
            | DfdlSimpleType::Short
            | DfdlSimpleType::UnsignedShort
            | DfdlSimpleType::Int
            | DfdlSimpleType::UnsignedInt
            | DfdlSimpleType::Long
            | DfdlSimpleType::UnsignedLong => {
                let expected_dst_size = match field.simple_type {
                    DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => 1,
                    DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => 2,
                    DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt => 4,
                    DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong => 8,
                    _ => 0,
                };
                if field.dst_size != expected_dst_size || field.is_float {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT integer field '{}' dst_size {} != expected {}",
                        field.name, field.dst_size, expected_dst_size
                    )));
                }
                let max_bits = expected_dst_size.saturating_mul(8);
                if field.wire_bit_length == 0 || field.wire_bit_length > max_bits {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT integer field '{}' wire_bit_length {} out of range 1..={}",
                        field.name, field.wire_bit_length, max_bits
                    )));
                }
                if is_byte_aligned {
                    if field.wire_bit_length != max_bits {
                        return Err(JitError::UnsupportedSchema(format!(
                            "JIT byte-aligned integer field '{}' width {} != {}",
                            field.name, field.wire_bit_length, max_bits
                        )));
                    }
                } else if (field.wire_bit_offset % 8).saturating_add(field.wire_bit_length) > 64
                    || field.byte_order != ByteOrder::BigEndian
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT sub-byte integer field '{}' unsupported span or byte order",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Float => {
                if field.dst_size != 4
                    || field.wire_bit_length != 32
                    || !field.wire_bit_offset.is_multiple_of(8)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT float field '{}' requires 32-bit byte-aligned layout",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::Double => {
                if field.dst_size != 8
                    || field.wire_bit_length != 64
                    || !field.wire_bit_offset.is_multiple_of(8)
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT double field '{}' requires 64-bit byte-aligned layout",
                        field.name
                    )));
                }
            }
            DfdlSimpleType::String | DfdlSimpleType::HexBinary => {
                if !is_byte_aligned
                    || field.dst_size != field.wire_bit_length / 8
                    || field.is_float
                    || field.is_signed
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "JIT raw/string field '{}' must be byte-aligned with dst_size == wire_bit_length / 8",
                        field.name
                    )));
                }
            }
            _ => {
                return Err(JitError::UnsupportedSchema(format!(
                    "JIT field '{}' uses unsupported simple type {:?}",
                    field.name, field.simple_type
                )));
            }
        }

        Ok(())
    }

    fn record_fill_byte(slot: &mut Option<u8>, fill_byte: u8) -> JitResult<()> {
        if let Some(prev) = *slot {
            if prev != fill_byte {
                return Err(JitError::UnsupportedSchema(
                    "mixed fillByte values require interpreter".to_string(),
                ));
            }
        } else {
            *slot = Some(fill_byte);
        }
        Ok(())
    }

    fn apply_framing_alignment(
        wire_bit_cursor: &mut usize,
        props: &ResolvedProperties,
        label: &str,
        record_fill_byte: &mut Option<u8>,
    ) -> JitResult<bool> {
        let align_bits = match props.alignment_units {
            AlignmentUnits::Bits => props.alignment,
            AlignmentUnits::Bytes => props.alignment.saturating_mul(8),
        };
        if align_bits <= 1 {
            return Ok(false);
        }
        match props.alignment_kind {
            AlignmentKind::Manual => {
                if !(*wire_bit_cursor).is_multiple_of(align_bits) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "term '{label}' uses alignmentKind='manual' with unaligned cursor (requires interpreter)"
                    )));
                }
                Ok(false)
            }
            AlignmentKind::Automatic => {
                let rem = wire_bit_cursor.checked_rem(align_bits).unwrap_or(0);
                if rem > 0 {
                    let pad = align_bits.saturating_sub(rem);
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(pad);
                    Self::record_fill_byte(record_fill_byte, props.fill_byte)?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
        }
    }

    fn check_common_unsupported_props(
        label: &str,
        props: &ResolvedProperties,
        allow_framing: bool,
    ) -> JitResult<()> {
        if !props.byte_order_prop.is_constant() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dynamic byteOrder expression (requires interpreter)"
            )));
        }
        if !props.encoding_prop.is_constant() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dynamic encoding expression (requires interpreter)"
            )));
        }
        if props.length_expr_str().is_some() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dynamic length expression (requires interpreter)"
            )));
        }
        if props.layer().is_some() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dfdlx:layer transform (requires interpreter)"
            )));
        }
        if !props.asserts.is_empty() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' defines dfdl:assert statements (requires interpreter)"
            )));
        }
        if props.discriminator.is_some() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' defines dfdl:discriminator (requires interpreter)"
            )));
        }
        if props.escape_scheme.is_some() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dfdl:escapeSchemeRef (requires interpreter)"
            )));
        }
        if !props.set_variables_compiled.is_empty()
            || !props.new_variable_instances_compiled.is_empty()
        {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' mutates DFDL variables (requires interpreter)"
            )));
        }
        if props.trailing_skip > 0 {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses trailingSkip (requires interpreter)"
            )));
        }
        if props.terminator_str().is_some_and(|t| !t.is_empty()) {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses terminator framing (requires interpreter)"
            )));
        }
        if props.is_hidden {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses hiddenGroupRef (requires interpreter)"
            )));
        }
        if props.parse_unparse_policy != ParseUnparsePolicy::Both {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses parseUnparsePolicy != both (requires interpreter)"
            )));
        }
        if props.rep_type().is_some() {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dfdlx:repType (requires interpreter)"
            )));
        }
        if !allow_framing {
            if props.separator_str().is_some_and(|s| !s.is_empty()) {
                return Err(JitError::UnsupportedSchema(format!(
                    "term '{label}' uses separator framing (requires interpreter)"
                )));
            }
            if props.initiator_str().is_some_and(|i| !i.is_empty()) {
                return Err(JitError::UnsupportedSchema(format!(
                    "term '{label}' uses initiator framing (requires interpreter)"
                )));
            }
            if props.leading_skip > 0 {
                return Err(JitError::UnsupportedSchema(format!(
                    "term '{label}' uses leadingSkip (requires interpreter)"
                )));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn flatten_term(
        schema: &CompiledSchema,
        node_id: NodeId,
        fields: &mut Vec<JitFieldMeta>,
        branches: &mut Vec<JitBranchLayout>,
        wire_bit_cursor: &mut usize,
        dst_byte_cursor: &mut usize,
        is_choice_branch_root: bool,
        record_fill_byte: &mut Option<u8>,
    ) -> JitResult<()> {
        let term = schema.get_term(node_id).ok_or_else(|| {
            JitError::UnsupportedSchema("node not found in schema graph".to_string())
        })?;
        if term.properties.fill_byte_defined {
            Self::record_fill_byte(record_fill_byte, term.properties.fill_byte)?;
        }

        match &term.kind {
            TermKind::Sequence(seq) => {
                Self::check_common_unsupported_props("sequence", &term.properties, false)?;
                if term.properties.sequence_kind != SequenceKind::Ordered {
                    return Err(JitError::UnsupportedSchema(
                        "sequenceKind='unordered' requires interpreter".to_string(),
                    ));
                }
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    &term.properties,
                    "sequence",
                    record_fill_byte,
                )?;
                for &member_id in &seq.members {
                    if !branches.is_empty() {
                        return Err(JitError::UnsupportedSchema(
                            "fields after choice require interpreter".to_string(),
                        ));
                    }
                    Self::flatten_term(
                        schema,
                        member_id,
                        fields,
                        branches,
                        wire_bit_cursor,
                        dst_byte_cursor,
                        false,
                        record_fill_byte,
                    )?;
                }
                Ok(())
            }
            TermKind::Element(elem) => {
                Self::check_common_unsupported_props(&elem.name.local_name, &term.properties, true)?;
                if elem.min_occurs != 1 || elem.max_occurs != Some(1) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses variable occurrences/arrays (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if elem.is_nillable {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' is nillable (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if term.properties.bit_order != BitOrder::MostSignificantBitFirst {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if term.properties.input_value_calc_prop.is_some()
                    || term.properties.output_value_calc_prop.is_some()
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses calculated values (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if !matches!(
                    term.properties.length_kind,
                    LengthKind::Explicit | LengthKind::Implicit
                ) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-fixed lengthKind {:?} (requires interpreter)",
                        elem.name.local_name, term.properties.length_kind
                    )));
                }
                if term
                    .properties
                    .initiator_str()
                    .is_some_and(|init| !init.is_empty() && (!is_choice_branch_root || init.len() != 1))
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses initiator framing (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if term.properties.representation != Representation::Binary
                    && !matches!(elem.type_ir, CompiledType::Simple(DfdlSimpleType::String))
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' has non-binary representation (text formats require interpreter)",
                        elem.name.local_name
                    )));
                }
                if matches!(
                    elem.type_ir,
                    CompiledType::Simple(DfdlSimpleType::Float | DfdlSimpleType::Double)
                ) && term.properties.binary_float_rep() != BinaryFloatRep::Ieee
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-IEEE binaryFloatRep (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if matches!(
                    elem.type_ir,
                    CompiledType::Simple(
                        DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime
                    )
                ) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "calendar element '{}' requires interpreter",
                        elem.name.local_name
                    )));
                }
                if matches!(elem.type_ir, CompiledType::Simple(DfdlSimpleType::String)) {
                    let enc_ok = term.properties.encoding == EncodingKind::Ascii
                        || (term.properties.encoding == EncodingKind::Utf8
                            && term.properties.length_units != LengthUnits::Characters);
                    if !enc_ok
                        || term.properties.encoding_char_bits.is_some()
                        || term.properties.encoding_error_policy_error
                        || term.properties.text_trim_kind != TextTrimKind::None
                        || term.properties.text_pad_kind != TextPadKind::None
                        || term.properties.truncate_specified_length_string
                    {
                        return Err(JitError::UnsupportedSchema(format!(
                            "string element '{}' text formatting/encoding {:?} requires interpreter",
                            elem.name.local_name, term.properties.encoding
                        )));
                    }
                }
                if matches!(elem.type_ir, CompiledType::Simple(st) if st.is_numeric())
                    && term.properties.binary_number_rep != BinaryNumberRep::Binary
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-binary numeric encoding (requires interpreter)",
                        elem.name.local_name
                    )));
                }

                // DFDL §12.1 framing order: leadingSkip -> alignment -> initiator.
                if term.properties.leading_skip > 0 {
                    let skip_bits = match term.properties.alignment_units {
                        AlignmentUnits::Bits => term.properties.leading_skip,
                        AlignmentUnits::Bytes => term.properties.leading_skip.saturating_mul(8),
                    };
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(skip_bits);
                    Self::record_fill_byte(record_fill_byte, term.properties.fill_byte)?;
                }

                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    &term.properties,
                    &elem.name.local_name,
                    record_fill_byte,
                )?;

                if let Some(init) = term.properties.initiator_str() {
                    if !init.is_empty() {
                        let init_bits = init.len().saturating_mul(8);
                        *wire_bit_cursor = wire_bit_cursor.saturating_add(init_bits);
                    }
                }

                match &elem.type_ir {
                    CompiledType::Simple(st) => {
                        let is_supported_type = matches!(
                            st,
                            DfdlSimpleType::Boolean
                                | DfdlSimpleType::Byte
                                | DfdlSimpleType::UnsignedByte
                                | DfdlSimpleType::Short
                                | DfdlSimpleType::UnsignedShort
                                | DfdlSimpleType::Int
                                | DfdlSimpleType::UnsignedInt
                                | DfdlSimpleType::Long
                                | DfdlSimpleType::UnsignedLong
                                | DfdlSimpleType::Float
                                | DfdlSimpleType::Double
                                | DfdlSimpleType::String
                                | DfdlSimpleType::HexBinary
                        );
                        if !is_supported_type {
                            return Err(JitError::UnsupportedSchema(format!(
                                "simple type '{:?}' on element '{}' requires interpreter",
                                st, elem.name.local_name
                            )));
                        }
                        let bit_len = Self::get_simple_type_bit_length(elem, term, *st)?;
                        if *st == DfdlSimpleType::Boolean {
                            let valid_true = matches!(
                                term.properties.binary_boolean_true_rep(),
                                BinaryBooleanRep::NotSpecified
                                    | BinaryBooleanRep::Empty
                                    | BinaryBooleanRep::Value(1)
                            );
                            let valid_false = matches!(
                                term.properties.binary_boolean_false_rep(),
                                BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Value(0)
                            );
                            if !valid_true || !valid_false {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "boolean element '{}' uses custom binaryBooleanTrueRep/FalseRep (requires interpreter)",
                                    elem.name.local_name
                                )));
                            }
                            if bit_len == 0 || bit_len > 64 {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "boolean element '{}' bit length {} out of range (requires interpreter)",
                                    elem.name.local_name, bit_len
                                )));
                            }
                        }
                        let (dst_size, is_signed, is_float) = Self::get_dst_storage_info(*st, bit_len);
                        let is_byte_aligned =
                            wire_bit_cursor.is_multiple_of(8) && bit_len.is_multiple_of(8);
                        if !is_byte_aligned {
                            if matches!(
                                *st,
                                DfdlSimpleType::String
                                    | DfdlSimpleType::HexBinary
                                    | DfdlSimpleType::Float
                                    | DfdlSimpleType::Double
                            ) {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "non-byte-aligned {:?} element '{}' requires interpreter",
                                    st, elem.name.local_name
                                )));
                            }
                            let bit_in_byte = *wire_bit_cursor % 8;
                            if bit_in_byte.saturating_add(bit_len) > 64 {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "sub-byte element '{}' spans {} bits (>64, requires interpreter)",
                                    elem.name.local_name,
                                    bit_in_byte.saturating_add(bit_len)
                                )));
                            }
                            if term.properties.byte_order != ByteOrder::BigEndian {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "little-endian sub-byte element '{}' requires interpreter",
                                    elem.name.local_name
                                )));
                            }
                        }
                        if *st == DfdlSimpleType::Boolean
                            && is_byte_aligned
                            && !matches!(bit_len, 8 | 16 | 32 | 64)
                        {
                            return Err(JitError::UnsupportedSchema(format!(
                                "byte-aligned boolean element '{}' bit length {} requires interpreter",
                                elem.name.local_name, bit_len
                            )));
                        }
                        if st.is_numeric() {
                            let width_ok = match st {
                                DfdlSimpleType::Float => bit_len == 32,
                                DfdlSimpleType::Double => bit_len == 64,
                                _ => {
                                    bit_len > 0
                                        && bit_len <= dst_size.saturating_mul(8)
                                        && (!is_byte_aligned
                                            || bit_len == dst_size.saturating_mul(8))
                                }
                            };
                            if !width_ok {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "numeric element '{}' width {} bits requires interpreter",
                                    elem.name.local_name, bit_len
                                )));
                            }
                        }

                        // Align destination cursor to natural scalar alignment (1, 2, 4, 8; byte arrays use 1)
                        let align = if matches!(dst_size, 1 | 2 | 4 | 8) {
                            dst_size
                        } else {
                            1
                        };
                        let align_mask = align.saturating_sub(1);
                        *dst_byte_cursor = dst_byte_cursor.saturating_add(align_mask) & !align_mask;

                        fields.push(JitFieldMeta {
                            name: elem.name.local_name.clone(),
                            simple_type: *st,
                            wire_bit_offset: *wire_bit_cursor,
                            wire_bit_length: bit_len,
                            byte_order: term.properties.byte_order,
                            dst_offset: *dst_byte_cursor,
                            dst_size,
                            is_signed,
                            is_float,
                        });

                        *wire_bit_cursor = wire_bit_cursor.saturating_add(bit_len);
                        *dst_byte_cursor = dst_byte_cursor.saturating_add(dst_size);
                        Ok(())
                    }
                    CompiledType::Complex(cid) => Self::flatten_term(
                        schema,
                        *cid,
                        fields,
                        branches,
                        wire_bit_cursor,
                        dst_byte_cursor,
                        false,
                        record_fill_byte,
                    ),
                }
            }
            TermKind::Choice(choice) => {
                Self::check_common_unsupported_props("choice", &term.properties, false)?;
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    &term.properties,
                    "choice",
                    record_fill_byte,
                )?;
                if !fields.is_empty() || !branches.is_empty() {
                    return Err(JitError::UnsupportedSchema(
                        "choice with sibling fields requires interpreter".to_string(),
                    ));
                }
                let supported_dispatch_key = match term.properties.choice_dispatch_key.as_deref() {
                    None => true,
                    Some(expr) => {
                        let compact: String =
                            expr.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                        compact == "{xs:string(dfdlx:lookAhead(0,8))}"
                    }
                };
                if !supported_dispatch_key
                    || term.properties.choice_length_kind == LengthKind::Explicit
                {
                    return Err(JitError::UnsupportedSchema(
                        "choice with choiceDispatchKey or explicit choiceLength requires interpreter"
                            .to_string(),
                    ));
                }
                let mut discriminant_counter = 0u32;
                let mut seen_tags: Vec<u64> = Vec::new();
                let mut last_err: Option<JitError> = None;
                for &branch_id in &choice.branches {
                    let b_term = schema.get_term(branch_id).ok_or_else(|| {
                        JitError::UnsupportedSchema("choice branch term missing".to_string())
                    })?;
                    if b_term.properties.choice_branch_key_ranges.is_some() {
                        return Err(JitError::UnsupportedSchema(
                            "choiceBranchKeyRanges requires interpreter".to_string(),
                        ));
                    }

                    // Extract and validate explicit single-byte tag before lowering branch fields so
                    // any un-JITtable branch skipped below still fails closed with UnknownBranch.
                    let tag_val = if let Some(ref bk) = b_term.properties.choice_branch_key {
                        let trimmed = bk.trim();
                        if let Ok(num) = trimmed.parse::<u8>() {
                            u64::from(num)
                        } else if let (true, Some(&b)) =
                            (trimmed.len() == 1 && trimmed.is_ascii(), trimmed.as_bytes().first())
                        {
                            u64::from(b)
                        } else {
                            return Err(JitError::UnsupportedSchema(format!(
                                "choiceBranchKey '{bk}' requires interpreter"
                            )));
                        }
                    } else if let Some(init) = b_term.properties.initiator_str() {
                        if let (1, Some(&b)) = (init.len(), init.as_bytes().first()) {
                            u64::from(b)
                        } else {
                            return Err(JitError::UnsupportedSchema(
                                "choice branch initiator must be 1 byte for JIT".to_string(),
                            ));
                        }
                    } else {
                        return Err(JitError::UnsupportedSchema(
                            "choice branch missing single-byte choiceBranchKey or 1-byte initiator (requires interpreter)"
                                .to_string(),
                        ));
                    };
                    if seen_tags.contains(&tag_val) {
                        return Err(JitError::UnsupportedSchema(format!(
                            "duplicate choice branch tag {tag_val} requires interpreter"
                        )));
                    }
                    seen_tags.push(tag_val);

                    let mut branch_fields = Vec::new();
                    let mut dummy_branches = Vec::new();
                    let mut branch_wire_cursor = *wire_bit_cursor;
                    let mut branch_dst_cursor = *dst_byte_cursor;

                    if let Err(err) = Self::flatten_term(
                        schema,
                        branch_id,
                        &mut branch_fields,
                        &mut dummy_branches,
                        &mut branch_wire_cursor,
                        &mut branch_dst_cursor,
                        true,
                        record_fill_byte,
                    ) {
                        last_err = Some(err);
                        discriminant_counter = discriminant_counter.saturating_add(1);
                        continue;
                    }
                    if !dummy_branches.is_empty() {
                        return Err(JitError::UnsupportedSchema(
                            "nested choice requires interpreter".to_string(),
                        ));
                    }

                    if branch_wire_cursor < (*wire_bit_cursor).saturating_add(8) {
                        return Err(JitError::UnsupportedSchema(
                            "choice branch shorter than 1-byte discriminator tag requires interpreter"
                                .to_string(),
                        ));
                    }

                    let min_bytes = branch_wire_cursor.saturating_add(7) / 8;
                    branches.push(JitBranchLayout {
                        discriminant: discriminant_counter,
                        tag_value: tag_val,
                        tag_bit_offset: *wire_bit_cursor,
                        tag_bit_length: 8,
                        fields: branch_fields,
                        min_wire_bytes: min_bytes,
                    });

                    discriminant_counter = discriminant_counter.saturating_add(1);
                }
                if branches.is_empty() {
                    return Err(last_err.unwrap_or_else(|| {
                        JitError::UnsupportedSchema(
                            "choice has no JIT-compatible branches".to_string(),
                        )
                    }));
                }
                Ok(())
            }
            TermKind::GroupRef(target_id) => {
                Self::check_common_unsupported_props("groupRef", &term.properties, false)?;
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    &term.properties,
                    "groupRef",
                    record_fill_byte,
                )?;
                Self::flatten_term(
                    schema,
                    *target_id,
                    fields,
                    branches,
                    wire_bit_cursor,
                    dst_byte_cursor,
                    is_choice_branch_root,
                    record_fill_byte,
                )
            }
        }
    }

    fn get_simple_type_bit_length(
        elem: &CompiledElement,
        term: &CompiledTerm,
        st: DfdlSimpleType,
    ) -> JitResult<usize> {
        if term.properties.length_kind == LengthKind::Explicit {
            let l = term.properties.length.ok_or_else(|| {
                JitError::UnsupportedSchema(format!(
                    "element '{}' has lengthKind='explicit' without constant length (requires interpreter)",
                    elem.name.local_name
                ))
            })?;
            return Ok(match term.properties.length_units {
                LengthUnits::Bits => l,
                LengthUnits::Bytes => l.saturating_mul(8),
                LengthUnits::Characters => l.saturating_mul(8),
            });
        }

        match st {
            DfdlSimpleType::Boolean => Ok(32),
            DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => Ok(8),
            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => Ok(16),
            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt | DfdlSimpleType::Float => Ok(32),
            DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong | DfdlSimpleType::Double => Ok(64),
            DfdlSimpleType::String => {
                if let Some(l) = term.properties.facets.length {
                    Ok(l.saturating_mul(8))
                } else if let (Some(min_l), Some(max_l)) = (
                    term.properties.facets.min_length,
                    term.properties.facets.max_length,
                ) {
                    if min_l == max_l {
                        Ok(min_l.saturating_mul(8))
                    } else {
                        Err(JitError::UnsupportedSchema(format!(
                            "string element '{}' variable-length facets require interpreter",
                            elem.name.local_name
                        )))
                    }
                } else {
                    Err(JitError::UnsupportedSchema(format!(
                        "string element '{}' missing explicit length (requires interpreter)",
                        elem.name.local_name
                    )))
                }
            }
            DfdlSimpleType::Date | DfdlSimpleType::Time | DfdlSimpleType::DateTime => {
                Err(JitError::UnsupportedSchema(format!(
                    "calendar simple type '{:?}' requires interpreter",
                    st
                )))
            }
            DfdlSimpleType::HexBinary => {
                if let Some(l) = term.properties.length {
                    Ok(l.saturating_mul(8))
                } else {
                    Err(JitError::UnsupportedSchema(format!(
                        "element '{}' of type hexBinary missing explicit length",
                        elem.name.local_name
                    )))
                }
            }
            _ => Err(JitError::UnsupportedSchema(format!(
                "simple type '{:?}' not supported for fixed binary JIT layout",
                st
            ))),
        }
    }

    fn get_dst_storage_info(st: DfdlSimpleType, bit_len: usize) -> (usize, bool, bool) {
        let byte_len = bit_len.saturating_add(7) / 8;
        match st {
            DfdlSimpleType::Boolean => (1, false, false),
            DfdlSimpleType::Byte => (1, true, false),
            DfdlSimpleType::UnsignedByte => (1, false, false),
            DfdlSimpleType::Short => (2, true, false),
            DfdlSimpleType::UnsignedShort => (2, false, false),
            DfdlSimpleType::Int => (4, true, false),
            DfdlSimpleType::UnsignedInt => (4, false, false),
            DfdlSimpleType::Float => (4, true, true),
            DfdlSimpleType::Long => (8, true, false),
            DfdlSimpleType::UnsignedLong => (8, false, false),
            DfdlSimpleType::Double => (8, true, true),
            DfdlSimpleType::String
            | DfdlSimpleType::HexBinary
            | DfdlSimpleType::Time
            | DfdlSimpleType::Date
            | DfdlSimpleType::DateTime => (byte_len, false, false),
            _ => (byte_len, false, false),
        }
    }
}
