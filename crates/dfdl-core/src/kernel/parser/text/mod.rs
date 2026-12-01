//! Text parsing and character decoding logic for the DFDL parser engine.

mod delim_scan;
mod parse_scalar;
mod read_payload;
mod zoned;

extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::DFDLResult;
use crate::infoset::{DfdlSimpleType, DfdlValue, InfosetBuilder};
use crate::io::traits::ByteSource;
use crate::schema::ir::ResolvedProperties;

use super::ParserEngine;

impl<'a, S: ByteSource> ParserEngine<'a, S> {
    pub(crate) fn parse_text_value(
        &mut self,
        simple_type: DfdlSimpleType,
        props: &ResolvedProperties,
        dynamic_len: Option<usize>,
        builder: &InfosetBuilder,
        elem_name: Option<&str>,
    ) -> DFDLResult<DfdlValue> {
        let (raw_val_string, bytes): (String, Vec<u8>) =
            self.read_text_payload(props, dynamic_len, builder, elem_name)?;
        self.decode_text_scalar_value(
            simple_type,
            props,
            raw_val_string,
            bytes,
            builder,
            elem_name,
        )
    }
}
