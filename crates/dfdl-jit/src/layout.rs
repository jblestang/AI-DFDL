//! Layout computation and field extraction from DFDL schema IR.
//!
//! Normative reference: [DFDL 1.0 §5](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144), [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172).

use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::{BitOrder, ByteOrder};
use dfdl_core::schema::ir::{
    AlignmentKind, BinaryBooleanRep, BinaryFloatRep, CompiledSchema, CompiledType, DfdlProp,
    NodeId, OccursCountKind, ParseUnparsePolicy, ResolvedProperties, SequenceKind, TermKind,
};
use dfdl_core::schema::semantic::{
    ContentBoundary, DelimiterKind, EffectFlags, FramingPlan, PhysicalCodecPlan, Presence,
    TermAnalysis,
};

use crate::error::{JitError, JitResult};

/// Maximum record or wire size (16 MiB) accepted by the JIT compiler.
/// Keeps all byte offsets strictly within `i32::MAX` to prevent Cranelift `Offset32` wraparound.
pub const MAX_JIT_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// Maximum fixed array occurrence count accepted by the JIT compiler.
pub const MAX_JIT_ARRAY_ELEMENTS: usize = 65_536;
/// Maximum fixed complex array occurrence count unrolled in a JIT layout.
pub const MAX_JIT_COMPLEX_ARRAY_ELEMENTS: usize = 64;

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

/// Metadata for a fixed-count scalar array in a compiled JIT layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitArrayMeta {
    /// Element local (or dot-prefixed) name.
    pub name: String,
    /// Simple type of each array element.
    pub simple_type: DfdlSimpleType,
    /// Fixed occurrence count (`> 1`).
    pub count: usize,
    /// Bit offset of element `0` in the wire buffer.
    pub wire_bit_offset: usize,
    /// Bit stride between consecutive elements on the wire.
    pub wire_bit_stride: usize,
    /// Byte order on the wire.
    pub byte_order: ByteOrder,
    /// Base byte offset of element `0` in the destination record buffer.
    pub dst_base_offset: usize,
    /// Byte stride between consecutive elements in the destination record buffer.
    pub dst_elem_stride: usize,
    /// Whether elements are signed.
    pub is_signed: bool,
    /// Whether elements are floating-point.
    pub is_float: bool,
}

impl JitArrayMeta {
    /// Returns `true` when the array qualifies for a compact Cranelift counted loop instead of unrolling.
    #[inline]
    #[must_use]
    pub const fn is_loop_eligible(&self) -> bool {
        self.count >= 4
            && self.wire_bit_offset.is_multiple_of(8)
            && self.wire_bit_stride == self.dst_elem_stride.saturating_mul(8)
            && matches!(self.dst_elem_stride, 1 | 2 | 4 | 8)
            && !matches!(self.simple_type, DfdlSimpleType::String | DfdlSimpleType::HexBinary)
    }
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
    /// Fixed-count scalar arrays in this branch.
    pub arrays: Vec<JitArrayMeta>,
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
    /// Fixed-count scalar arrays in flat sequence.
    pub arrays: Vec<JitArrayMeta>,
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
            schema.root_element_id()
        };
        Self::from_subtree(schema, root_id)
    }

    /// Computes a standalone JIT layout rooted at complex element subtree `root_id`.
    ///
    /// # Errors
    /// Returns [`JitError::UnsupportedSchema`] if `root_id` or its descendants are not JIT-eligible.
    pub fn from_subtree(schema: &CompiledSchema, root_id: NodeId) -> JitResult<Self> {
        let cap_report = schema.check_subtree_capability(
            root_id,
            dfdl_core::schema::semantic::BackendProfile::NativeJitDecoder,
        );
        if !cap_report.is_supported() {
            let reason = cap_report.first_reason().map_or_else(
                || "subtree is not JIT-eligible".to_string(),
                |d| format!("{d}"),
            );
            return Err(JitError::UnsupportedSchema(reason));
        }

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

        let root_analysis = schema.term_analysis(root_id).ok_or_else(|| {
            JitError::UnsupportedSchema("root element missing semantic analysis".to_string())
        })?;
        let root_framing = schema.framing_plan(root_id).ok_or_else(|| {
            JitError::UnsupportedSchema("root element missing framing plan".to_string())
        })?;
        Self::check_common_unsupported_props(
            &root_elem.name.local_name,
            &root_term.properties,
            root_analysis,
            root_framing,
            false,
        )?;

        let mut fields = Vec::new();
        let mut arrays = Vec::new();
        let mut branches = Vec::new();
        let mut wire_bit_cursor = 0usize;
        let mut dst_byte_cursor = 4usize; // Reserve 4 bytes for discriminant tag
        let mut record_fill_byte: Option<u8> = None;
        if root_framing.fill_byte_defined {
            Self::record_fill_byte(&mut record_fill_byte, root_framing.fill_byte)?;
        }

        Self::flatten_term(
            schema,
            child_id,
            &mut fields,
            &mut arrays,
            &mut branches,
            &mut wire_bit_cursor,
            &mut dst_byte_cursor,
            false,
            &mut record_fill_byte,
            "",
        )?;

        let (min_wire_bytes, record_size) = if branches.is_empty() {
            (
                wire_bit_cursor.saturating_add(7) / 8,
                (dst_byte_cursor.saturating_add(7) / 8).saturating_mul(8),
            )
        } else {
            let min_b = branches.iter().map(|b| b.min_wire_bytes).min().unwrap_or(0);
            let max_field_dst = branches
                .iter()
                .flat_map(|b| b.fields.iter())
                .map(|f| f.dst_offset.saturating_add(f.dst_size));
            let max_arr_dst = branches.iter().flat_map(|b| b.arrays.iter()).map(|a| {
                a.dst_base_offset
                    .saturating_add(a.count.saturating_mul(a.dst_elem_stride))
            });
            let max_dst = max_field_dst
                .chain(max_arr_dst)
                .max()
                .unwrap_or(dst_byte_cursor);
            (min_b, (max_dst.saturating_add(7) / 8).saturating_mul(8))
        };

        let layout = Self {
            root_name: root_elem.name.local_name.clone(),
            fields,
            arrays,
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
        if (!self.fields.is_empty() || !self.arrays.is_empty()) && !self.choice_branches.is_empty() {
            return Err(JitError::UnsupportedSchema(
                "JIT layout cannot mix top-level fields/arrays and choice branches".to_string(),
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
                for arr in &branch.arrays {
                    Self::validate_array(arr, branch.min_wire_bytes, self.record_size, 4)?;
                }
            }
        } else {
            for field in &self.fields {
                Self::validate_field(field, self.min_wire_bytes, self.record_size, 0)?;
            }
            for arr in &self.arrays {
                Self::validate_array(arr, self.min_wire_bytes, self.record_size, 0)?;
            }
        }
        Ok(())
    }

    fn validate_array(
        arr: &JitArrayMeta,
        min_wire_bytes: usize,
        record_size: usize,
        min_dst_offset: usize,
    ) -> JitResult<()> {
        if arr.count == 0 || arr.count > MAX_JIT_ARRAY_ELEMENTS {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' invalid element count {}",
                arr.name, arr.count
            )));
        }
        if arr.dst_elem_stride == 0 || arr.wire_bit_stride == 0 {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' must have non-zero wire/dst strides",
                arr.name
            )));
        }
        if arr.dst_base_offset < min_dst_offset {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst_base_offset {} overlaps reserved header",
                arr.name, arr.dst_base_offset
            )));
        }
        let total_dst = arr
            .count
            .checked_mul(arr.dst_elem_stride)
            .ok_or_else(|| JitError::UnsupportedSchema("JIT array dst size overflow".to_string()))?;
        let dst_end = arr
            .dst_base_offset
            .checked_add(total_dst)
            .ok_or_else(|| JitError::UnsupportedSchema("JIT array dst end overflow".to_string()))?;
        if dst_end > record_size || i32::try_from(arr.dst_base_offset).is_err() || i32::try_from(total_dst).is_err() {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' dst range [{}..{}) exceeds record_size {}",
                arr.name, arr.dst_base_offset, dst_end, record_size
            )));
        }
        let total_bits = arr
            .count
            .checked_mul(arr.wire_bit_stride)
            .ok_or_else(|| JitError::UnsupportedSchema("JIT array bit length overflow".to_string()))?;
        let bit_end = arr
            .wire_bit_offset
            .checked_add(total_bits)
            .ok_or_else(|| JitError::UnsupportedSchema("JIT array wire bit end overflow".to_string()))?;
        let wire_bits_limit = min_wire_bytes
            .checked_mul(8)
            .ok_or_else(|| JitError::UnsupportedSchema("wire bit limit overflow".to_string()))?;
        let start_byte = arr.wire_bit_offset / 8;
        if bit_end > wire_bits_limit || i32::try_from(start_byte).is_err() {
            return Err(JitError::UnsupportedSchema(format!(
                "JIT array '{}' wire bit range [{}..{}) exceeds min_wire_bytes {} ({} bits)",
                arr.name, arr.wire_bit_offset, bit_end, min_wire_bytes, wire_bits_limit
            )));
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
        framing: &FramingPlan,
        label: &str,
        record_fill_byte: &mut Option<u8>,
    ) -> JitResult<bool> {
        if framing.alignment_bits <= 1 {
            return Ok(false);
        }
        match framing.alignment_kind {
            AlignmentKind::Manual => {
                if !framing.is_aligned(*wire_bit_cursor) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "term '{label}' uses alignmentKind='manual' with unaligned cursor (requires interpreter)"
                    )));
                }
                Ok(false)
            }
            AlignmentKind::Automatic => {
                let pad = framing.alignment_pad_bits(*wire_bit_cursor);
                if pad > 0 {
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(pad);
                    Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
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
        analysis: &TermAnalysis,
        framing: &FramingPlan,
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
        if analysis.local_effects.contains(EffectFlags::HAS_LAYER) {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dfdlx:layer transform (requires interpreter)"
            )));
        }
        if analysis
            .local_effects
            .contains(EffectFlags::HAS_ASSERTS_OR_DISCRIMINATORS)
        {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' defines dfdl:assert or dfdl:discriminator statements (requires interpreter)"
            )));
        }
        if framing.has_escape_scheme {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dfdl:escapeSchemeRef (requires interpreter)"
            )));
        }
        if analysis.local_effects.intersects(
            EffectFlags::NONE
                .union(EffectFlags::HAS_SET_VARIABLE)
                .union(EffectFlags::HAS_NEW_VARIABLE_INSTANCE),
        ) {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' mutates DFDL variables (requires interpreter)"
            )));
        }
        if framing.trailing_skip_bits > 0 {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses trailingSkip (requires interpreter)"
            )));
        }
        if !framing.terminator.is_none() {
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
        if analysis.local_effects.contains(EffectFlags::HAS_REP_TYPE) {
            return Err(JitError::UnsupportedSchema(format!(
                "term '{label}' uses dfdlx:repType (requires interpreter)"
            )));
        }
        if !allow_framing {
            if !framing.separator.is_none() {
                return Err(JitError::UnsupportedSchema(format!(
                    "term '{label}' uses separator framing (requires interpreter)"
                )));
            }
            if !framing.initiator.is_none() {
                return Err(JitError::UnsupportedSchema(format!(
                    "term '{label}' uses initiator framing (requires interpreter)"
                )));
            }
            if framing.leading_skip_bits > 0 {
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
        arrays: &mut Vec<JitArrayMeta>,
        branches: &mut Vec<JitBranchLayout>,
        wire_bit_cursor: &mut usize,
        dst_byte_cursor: &mut usize,
        is_choice_branch_root: bool,
        record_fill_byte: &mut Option<u8>,
        name_prefix: &str,
    ) -> JitResult<()> {
        let term = schema.get_term(node_id).ok_or_else(|| {
            JitError::UnsupportedSchema("node not found in schema graph".to_string())
        })?;
        let analysis = schema.term_analysis(node_id).ok_or_else(|| {
            JitError::UnsupportedSchema("term missing semantic analysis".to_string())
        })?;
        let framing = schema.framing_plan(node_id).ok_or_else(|| {
            JitError::UnsupportedSchema("term missing framing plan".to_string())
        })?;

        if framing.fill_byte_defined {
            Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
        }

        match &term.kind {
            TermKind::Sequence(seq) => {
                Self::check_common_unsupported_props("sequence", &term.properties, analysis, framing, false)?;
                if term.properties.sequence_kind != SequenceKind::Ordered {
                    return Err(JitError::UnsupportedSchema(
                        "sequenceKind='unordered' requires interpreter".to_string(),
                    ));
                }
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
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
                        arrays,
                        branches,
                        wire_bit_cursor,
                        dst_byte_cursor,
                        false,
                        record_fill_byte,
                        name_prefix,
                    )?;
                }
                Ok(())
            }
            TermKind::Element(elem) => {
                Self::check_common_unsupported_props(&elem.name.local_name, &term.properties, analysis, framing, true)?;
                let occ = schema.occurrence_plan(node_id);
                let fixed_array_count: Option<usize> = if let Some(occ_plan) = occ {
                    if elem.is_nillable {
                        None
                    } else if occ_plan.min_occurs == 1 && occ_plan.max_occurs == Some(1) {
                        Some(1)
                    } else if occ_plan.min_occurs > 1
                        && occ_plan.max_occurs == Some(occ_plan.min_occurs)
                        && matches!(
                            occ_plan.occurs_count_kind,
                            OccursCountKind::Fixed | OccursCountKind::Implicit
                        )
                        && occ_plan.min_occurs <= MAX_JIT_ARRAY_ELEMENTS
                    {
                        Some(occ_plan.min_occurs)
                    } else {
                        None
                    }
                } else if analysis.presence == Presence::RequiredSingle {
                    Some(1)
                } else {
                    None
                };
                let count: usize = fixed_array_count.ok_or_else(|| {
                    JitError::UnsupportedSchema(format!(
                        "element '{}' requires single or fixed-count non-nillable occurrence (requires interpreter)",
                        elem.name.local_name
                    ))
                })?;
                if analysis.local_effects.contains(EffectFlags::HAS_OUTPUT_VALUE_CALC) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses calculated values (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if framing.bit_order != BitOrder::MostSignificantBitFirst {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                        elem.name.local_name
                    )));
                }
                if !matches!(
                    framing.content_boundary,
                    ContentBoundary::FixedBits(_)
                        | ContentBoundary::FixedChars(_)
                        | ContentBoundary::ExplicitUnspecified
                        | ContentBoundary::Implicit
                ) {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses non-fixed lengthKind {:?} (requires interpreter)",
                        elem.name.local_name, term.properties.length_kind
                    )));
                }
                let init_ok = match framing.initiator {
                    DelimiterKind::None => true,
                    DelimiterKind::Static { byte_len } => {
                        count == 1 && is_choice_branch_root && byte_len == 1
                    }
                    DelimiterKind::Dynamic => false,
                };
                if !init_ok {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' uses initiator framing (requires interpreter)",
                        elem.name.local_name
                    )));
                }

                let full_name = if name_prefix.is_empty() {
                    elem.name.local_name.clone()
                } else {
                    format!("{name_prefix}{}", elem.name.local_name)
                };

                if count > 1 {
                    if is_choice_branch_root {
                        return Err(JitError::UnsupportedSchema(format!(
                            "fixed array '{}' directly as choice branch root requires interpreter",
                            elem.name.local_name
                        )));
                    }
                    if let CompiledType::Complex(cid) = elem.type_ir {
                        if count > MAX_JIT_COMPLEX_ARRAY_ELEMENTS {
                            return Err(JitError::UnsupportedSchema(format!(
                                "complex array '{}' count {} exceeds {} limit (requires interpreter)",
                                elem.name.local_name, count, MAX_JIT_COMPLEX_ARRAY_ELEMENTS
                            )));
                        }
                        for i in 0..count {
                            if framing.leading_skip_bits > 0 {
                                *wire_bit_cursor =
                                    wire_bit_cursor.saturating_add(framing.leading_skip_bits);
                                Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
                            }
                            Self::apply_framing_alignment(
                                wire_bit_cursor,
                                framing,
                                &elem.name.local_name,
                                record_fill_byte,
                            )?;
                            let child_prefix = format!("{full_name}[{i}].");
                            Self::flatten_term(
                                schema,
                                cid,
                                fields,
                                arrays,
                                branches,
                                wire_bit_cursor,
                                dst_byte_cursor,
                                false,
                                record_fill_byte,
                                &child_prefix,
                            )?;
                        }
                        return Ok(());
                    }
                    if framing.leading_skip_bits > 0 {
                        return Err(JitError::UnsupportedSchema(format!(
                            "array '{}' with leadingSkip requires interpreter",
                            elem.name.local_name
                        )));
                    }
                }

                // DFDL §12.1 framing order for scalar / single occurrence: leadingSkip -> alignment -> initiator.
                if framing.leading_skip_bits > 0 {
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(framing.leading_skip_bits);
                    Self::record_fill_byte(record_fill_byte, framing.fill_byte)?;
                }

                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
                    &elem.name.local_name,
                    record_fill_byte,
                )?;

                if let DelimiterKind::Static { byte_len } = framing.initiator {
                    *wire_bit_cursor =
                        wire_bit_cursor.saturating_add(byte_len.saturating_mul(8));
                }

                match &elem.type_ir {
                    CompiledType::Simple(st) => {
                        let codec = schema.codec_plan(node_id).ok_or_else(|| {
                            JitError::UnsupportedSchema(format!(
                                "element '{}' missing codec plan (requires interpreter)",
                                elem.name.local_name
                            ))
                        })?;
                        let (bit_len, wire_byte_order) = match codec {
                            PhysicalCodecPlan::BinaryStandardInt {
                                implicit_bits,
                                explicit_bits,
                                dynamic_length,
                                byte_order,
                                bit_order,
                                ..
                            } => {
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-fixed binary integer length (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                if *bit_order != BitOrder::MostSignificantBitFirst {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                let DfdlProp::Constant(bo) = *byte_order else {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                };
                                (explicit_bits.unwrap_or(*implicit_bits as usize), bo)
                            }
                            PhysicalCodecPlan::BinaryFloat {
                                is_double,
                                float_rep,
                                explicit_bits,
                                dynamic_length,
                                byte_order,
                                bit_order,
                            } => {
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-fixed float length (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                if !matches!(float_rep, DfdlProp::Constant(BinaryFloatRep::Ieee)) {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-IEEE binaryFloatRep (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                if *bit_order != BitOrder::MostSignificantBitFirst {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                let DfdlProp::Constant(bo) = *byte_order else {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                };
                                (explicit_bits.unwrap_or(if *is_double { 64 } else { 32 }), bo)
                            }
                            PhysicalCodecPlan::BinaryBoolean {
                                true_rep,
                                false_rep,
                                explicit_bits,
                                dynamic_length,
                                byte_order,
                                bit_order,
                            } => {
                                let valid_true = matches!(
                                    true_rep,
                                    BinaryBooleanRep::NotSpecified
                                        | BinaryBooleanRep::Empty
                                        | BinaryBooleanRep::Value(1)
                                );
                                let valid_false = matches!(
                                    false_rep,
                                    BinaryBooleanRep::NotSpecified | BinaryBooleanRep::Value(0)
                                );
                                if !valid_true || !valid_false {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "boolean element '{}' uses custom binaryBooleanTrueRep/FalseRep (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "boolean element '{}' uses non-fixed length (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                if *bit_order != BitOrder::MostSignificantBitFirst {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses non-MSBF bitOrder (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                }
                                let DfdlProp::Constant(bo) = *byte_order else {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' uses dynamic byteOrder expression (requires interpreter)",
                                        elem.name.local_name
                                    )));
                                };
                                let b_len = explicit_bits.unwrap_or(32);
                                if b_len == 0 || b_len > 64 {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "boolean element '{}' bit length {} out of range (requires interpreter)",
                                        elem.name.local_name, b_len
                                    )));
                                }
                                (b_len, bo)
                            }
                            PhysicalCodecPlan::BinaryHex {
                                explicit_bits,
                                dynamic_length,
                            } => {
                                if *dynamic_length {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "element '{}' of type hexBinary missing fixed explicit length",
                                        elem.name.local_name
                                    )));
                                }
                                let b_len = explicit_bits.ok_or_else(|| {
                                    JitError::UnsupportedSchema(format!(
                                        "element '{}' of type hexBinary missing explicit length",
                                        elem.name.local_name
                                    ))
                                })?;
                                (b_len, term.properties.byte_order)
                            }
                            PhysicalCodecPlan::TextString {
                                encoding,
                                fixed_bit_length,
                                is_plain_raw_text,
                                ..
                            } => {
                                if !*is_plain_raw_text || !encoding.is_constant() {
                                    return Err(JitError::UnsupportedSchema(format!(
                                        "string element '{}' text formatting/encoding requires interpreter",
                                        elem.name.local_name
                                    )));
                                }
                                let b_len = fixed_bit_length.ok_or_else(|| {
                                    JitError::UnsupportedSchema(format!(
                                        "string element '{}' missing explicit length (requires interpreter)",
                                        elem.name.local_name
                                    ))
                                })?;
                                (b_len, term.properties.byte_order)
                            }
                            PhysicalCodecPlan::BinaryDecimalOrBigInt { .. }
                            | PhysicalCodecPlan::BinaryPacked { .. }
                            | PhysicalCodecPlan::BinaryBcd { .. }
                            | PhysicalCodecPlan::BinaryCalendar { .. }
                            | PhysicalCodecPlan::BinaryString { .. }
                            | PhysicalCodecPlan::TextNumber { .. }
                            | PhysicalCodecPlan::TextBoolean { .. }
                            | PhysicalCodecPlan::TextCalendar { .. }
                            | PhysicalCodecPlan::TextHexBinary { .. }
                            | PhysicalCodecPlan::RepType { .. } => {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "simple type '{:?}' on element '{}' not supported for fixed binary JIT layout",
                                    st, elem.name.local_name
                                )));
                            }
                        };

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
                            if wire_byte_order != ByteOrder::BigEndian {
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

                        if count == 1 {
                            fields.push(JitFieldMeta {
                                name: full_name,
                                simple_type: *st,
                                wire_bit_offset: *wire_bit_cursor,
                                wire_bit_length: bit_len,
                                byte_order: wire_byte_order,
                                dst_offset: *dst_byte_cursor,
                                dst_size,
                                is_signed,
                                is_float,
                            });

                            *wire_bit_cursor = wire_bit_cursor.saturating_add(bit_len);
                            *dst_byte_cursor = dst_byte_cursor.saturating_add(dst_size);
                        } else {
                            if framing.alignment_bits > 1
                                && framing.alignment_kind == AlignmentKind::Automatic
                                && !bit_len.is_multiple_of(framing.alignment_bits)
                            {
                                return Err(JitError::UnsupportedSchema(format!(
                                    "array '{}' alignment {} incompatible with element bit width {} (requires interpreter)",
                                    elem.name.local_name, framing.alignment_bits, bit_len
                                )));
                            }
                            let elem0_bit = *wire_bit_cursor;
                            let dst_base = *dst_byte_cursor;
                            let arr_meta = JitArrayMeta {
                                name: full_name.clone(),
                                simple_type: *st,
                                count,
                                wire_bit_offset: elem0_bit,
                                wire_bit_stride: bit_len,
                                byte_order: wire_byte_order,
                                dst_base_offset: dst_base,
                                dst_elem_stride: dst_size,
                                is_signed,
                                is_float,
                            };
                            if !arr_meta.is_loop_eligible() {
                                for i in 0..count {
                                    fields.push(JitFieldMeta {
                                        name: format!("{full_name}[{i}]"),
                                        simple_type: *st,
                                        wire_bit_offset: elem0_bit.saturating_add(i.saturating_mul(bit_len)),
                                        wire_bit_length: bit_len,
                                        byte_order: wire_byte_order,
                                        dst_offset: dst_base.saturating_add(i.saturating_mul(dst_size)),
                                        dst_size,
                                        is_signed,
                                        is_float,
                                    });
                                }
                            }
                            arrays.push(arr_meta);
                            *wire_bit_cursor =
                                elem0_bit.saturating_add(bit_len.saturating_mul(count));
                            *dst_byte_cursor =
                                dst_base.saturating_add(dst_size.saturating_mul(count));
                        }
                        Ok(())
                    }
                    CompiledType::Complex(cid) => Self::flatten_term(
                        schema,
                        *cid,
                        fields,
                        arrays,
                        branches,
                        wire_bit_cursor,
                        dst_byte_cursor,
                        false,
                        record_fill_byte,
                        name_prefix,
                    ),
                }
            }
            TermKind::Choice(_) => {
                Self::check_common_unsupported_props("choice", &term.properties, analysis, framing, false)?;
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
                    "choice",
                    record_fill_byte,
                )?;
                if !fields.is_empty() || !branches.is_empty() {
                    return Err(JitError::UnsupportedSchema(
                        "choice with sibling fields requires interpreter".to_string(),
                    ));
                }
                let choice_plan = schema.choice_plan(node_id).ok_or_else(|| {
                    JitError::UnsupportedSchema("choice missing semantic plan".to_string())
                })?;
                if !choice_plan.is_jit_dispatch_compatible()
                    || framing.explicit_bits().is_some()
                {
                    return Err(JitError::UnsupportedSchema(
                        "choice with choiceDispatchKey or explicit choiceLength requires interpreter"
                            .to_string(),
                    ));
                }
                let mut discriminant_counter = 0u32;
                let mut seen_tags: Vec<u64> = Vec::new();
                let mut last_err: Option<JitError> = None;
                for branch_plan in &choice_plan.branches {
                    if branch_plan.has_key_ranges {
                        return Err(JitError::UnsupportedSchema(
                            "choiceBranchKeyRanges requires interpreter".to_string(),
                        ));
                    }
                    let tag_val = u64::from(branch_plan.single_byte_tag.ok_or_else(|| {
                        JitError::UnsupportedSchema(
                            "choice branch missing single-byte choiceBranchKey or 1-byte initiator (requires interpreter)"
                                .to_string(),
                        )
                    })?);
                    if seen_tags.contains(&tag_val) {
                        return Err(JitError::UnsupportedSchema(format!(
                            "duplicate choice branch tag {tag_val} requires interpreter"
                        )));
                    }
                    seen_tags.push(tag_val);

                    let mut branch_fields = Vec::new();
                    let mut branch_arrays = Vec::new();
                    let mut dummy_branches = Vec::new();
                    let mut branch_wire_cursor = *wire_bit_cursor;
                    let mut branch_dst_cursor = *dst_byte_cursor;

                    if let Err(err) = Self::flatten_term(
                        schema,
                        branch_plan.branch_id,
                        &mut branch_fields,
                        &mut branch_arrays,
                        &mut dummy_branches,
                        &mut branch_wire_cursor,
                        &mut branch_dst_cursor,
                        true,
                        record_fill_byte,
                        "",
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
                        arrays: branch_arrays,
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
                if let Some(gref) = schema.group_ref_plan(node_id) {
                    if gref.is_transparent {
                        return Self::flatten_term(
                            schema,
                            gref.ultimate_target,
                            fields,
                            arrays,
                            branches,
                            wire_bit_cursor,
                            dst_byte_cursor,
                            is_choice_branch_root,
                            record_fill_byte,
                            name_prefix,
                        );
                    }
                }
                Self::check_common_unsupported_props("groupRef", &term.properties, analysis, framing, false)?;
                Self::apply_framing_alignment(
                    wire_bit_cursor,
                    framing,
                    "groupRef",
                    record_fill_byte,
                )?;
                Self::flatten_term(
                    schema,
                    *target_id,
                    fields,
                    arrays,
                    branches,
                    wire_bit_cursor,
                    dst_byte_cursor,
                    is_choice_branch_root,
                    record_fill_byte,
                    name_prefix,
                )
            }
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
