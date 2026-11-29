//! Layout computation and field extraction from DFDL schema IR.

use dfdl_core::infoset::DfdlSimpleType;
use dfdl_core::io::traits::ByteOrder;
use dfdl_core::schema::ir::{
    AlignmentUnits, CompiledElement, CompiledSchema, CompiledTerm, CompiledType,
    LengthKind, LengthUnits, NodeId, Representation, TermKind,
};

use crate::error::{JitError, JitResult};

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

        let mut fields = Vec::new();
        let mut branches = Vec::new();
        let mut wire_bit_cursor = 0usize;
        let mut dst_byte_cursor = 4usize; // Reserve 4 bytes for discriminant tag

        Self::flatten_term(
            schema,
            child_id,
            &mut fields,
            &mut branches,
            &mut wire_bit_cursor,
            &mut dst_byte_cursor,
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

        Ok(Self {
            root_name: root_elem.name.local_name.clone(),
            fields,
            choice_branches: branches,
            record_size,
            min_wire_bytes,
        })
    }

    fn flatten_term(
        schema: &CompiledSchema,
        node_id: NodeId,
        fields: &mut Vec<JitFieldMeta>,
        branches: &mut Vec<JitBranchLayout>,
        wire_bit_cursor: &mut usize,
        dst_byte_cursor: &mut usize,
    ) -> JitResult<()> {
        let term = schema.get_term(node_id).ok_or_else(|| {
            JitError::UnsupportedSchema(format!("node {node_id:?} not found in schema graph"))
        })?;

        match &term.kind {
            TermKind::Sequence(seq) => {
                for &member_id in &seq.members {
                    Self::flatten_term(
                        schema,
                        member_id,
                        fields,
                        branches,
                        wire_bit_cursor,
                        dst_byte_cursor,
                    )?;
                }
                Ok(())
            }
            TermKind::Element(elem) => {
                if term.properties.representation != Representation::Binary
                    && !matches!(elem.type_ir, CompiledType::Simple(DfdlSimpleType::String))
                {
                    return Err(JitError::UnsupportedSchema(format!(
                        "element '{}' has non-binary representation (text formats require interpreter)",
                        elem.name.local_name
                    )));
                }

                // Check alignment
                let align_bits = match term.properties.alignment_units {
                    AlignmentUnits::Bits => term.properties.alignment,
                    AlignmentUnits::Bytes => term.properties.alignment.saturating_mul(8),
                };
                if align_bits > 1 {
                    let rem = wire_bit_cursor.checked_rem(align_bits).unwrap_or(0);
                    if rem > 0 {
                        let pad = align_bits.saturating_sub(rem);
                        *wire_bit_cursor = wire_bit_cursor.saturating_add(pad);
                    }
                }

                if term.properties.leading_skip > 0 {
                    let skip_bits = match term.properties.alignment_units {
                        AlignmentUnits::Bits => term.properties.leading_skip,
                        AlignmentUnits::Bytes => term.properties.leading_skip.saturating_mul(8),
                    };
                    *wire_bit_cursor = wire_bit_cursor.saturating_add(skip_bits);
                }

                if let Some(ref init) = term.properties.initiator {
                    if !init.is_empty() {
                        let init_bits = init.len().saturating_mul(8);
                        *wire_bit_cursor = wire_bit_cursor.saturating_add(init_bits);
                    }
                }

                match &elem.type_ir {
                    CompiledType::Simple(st) => {
                        let bit_len = Self::get_simple_type_bit_length(elem, term, *st)?;
                        let (dst_size, is_signed, is_float) = Self::get_dst_storage_info(*st, bit_len);

                        // Align destination cursor to natural alignment (1, 2, 4, 8)
                        let align_mask = dst_size.saturating_sub(1);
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
                    ),
                }
            }
            TermKind::Choice(choice) => {
                // Top-level choice branch layout
                let mut discriminant_counter = 0u32;
                for &branch_id in &choice.branches {
                    let mut branch_fields = Vec::new();
                    let mut dummy_branches = Vec::new();
                    let mut branch_wire_cursor = *wire_bit_cursor;
                    let mut branch_dst_cursor = *dst_byte_cursor;

                    Self::flatten_term(
                        schema,
                        branch_id,
                        &mut branch_fields,
                        &mut dummy_branches,
                        &mut branch_wire_cursor,
                        &mut branch_dst_cursor,
                    )?;

                    let b_term = schema.get_term(branch_id).ok_or_else(|| {
                        JitError::UnsupportedSchema("choice branch term missing".to_string())
                    })?;

                    // Check for choiceBranchKey or initiator
                    let tag_val = if let Some(ref bk) = b_term.properties.choice_branch_key {
                        if let Ok(num) = bk.trim().parse::<u64>() {
                            num
                        } else if let Some(c) = bk.chars().next() {
                            c as u64
                        } else {
                            discriminant_counter as u64
                        }
                    } else if let Some(ref init) = b_term.properties.initiator {
                        if !init.is_empty() {
                            let bytes = init.as_bytes();
                            let mut val = 0u64;
                            for &b in bytes.iter().take(8) {
                                val = (val << 8) | (b as u64);
                            }
                            val
                        } else {
                            discriminant_counter as u64
                        }
                    } else {
                        discriminant_counter as u64
                    };

                    let min_bytes = branch_wire_cursor.saturating_add(7) / 8;
                    branches.push(JitBranchLayout {
                        discriminant: discriminant_counter,
                        tag_value: tag_val,
                        tag_bit_offset: *wire_bit_cursor,
                        tag_bit_length: 8, // Standard byte initiator/tag
                        fields: branch_fields,
                        min_wire_bytes: min_bytes,
                    });

                    discriminant_counter = discriminant_counter.saturating_add(1);
                }
                Ok(())
            }
            TermKind::GroupRef(target_id) => Self::flatten_term(
                schema,
                *target_id,
                fields,
                branches,
                wire_bit_cursor,
                dst_byte_cursor,
            ),
        }
    }

    fn get_simple_type_bit_length(
        elem: &CompiledElement,
        term: &CompiledTerm,
        st: DfdlSimpleType,
    ) -> JitResult<usize> {
        if term.properties.length_kind == LengthKind::Explicit {
            if let Some(l) = term.properties.length {
                return Ok(match term.properties.length_units {
                    LengthUnits::Bits => l,
                    LengthUnits::Bytes => l.saturating_mul(8),
                    LengthUnits::Characters => l.saturating_mul(8),
                });
            }
        }

        match st {
            DfdlSimpleType::Boolean | DfdlSimpleType::Byte | DfdlSimpleType::UnsignedByte => Ok(8),
            DfdlSimpleType::Short | DfdlSimpleType::UnsignedShort => Ok(16),
            DfdlSimpleType::Int | DfdlSimpleType::UnsignedInt | DfdlSimpleType::Float => Ok(32),
            DfdlSimpleType::Long | DfdlSimpleType::UnsignedLong | DfdlSimpleType::Double => Ok(64),
            DfdlSimpleType::String => {
                if let Some(l) = term.properties.length {
                    Ok(l.saturating_mul(8))
                } else if let Some(ml) = term.properties.facets.max_length {
                    Ok(ml.saturating_mul(8))
                } else {
                    Ok(8)
                }
            }
            DfdlSimpleType::Time | DfdlSimpleType::Date | DfdlSimpleType::DateTime => {
                if let Some(l) = term.properties.length {
                    Ok(l.saturating_mul(8))
                } else {
                    Ok(24) // 3 bytes BCD
                }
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
