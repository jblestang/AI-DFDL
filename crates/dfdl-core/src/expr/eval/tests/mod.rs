//! Unit tests for DFDL expression evaluation.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

pub(super) use super::*;
pub(super) use super::context::*;
pub(super) use super::functions::*;
pub(super) use super::helpers::*;
pub(super) use super::navigation::*;
pub(super) use super::operators::*;
pub(super) use crate::expr::ast::{BinaryOp, ExprAst, UnaryOp};
pub(super) use crate::infoset::tree::{InfosetDocument, InfosetElement, InfosetNode};use crate::types::QName;
pub(super) use alloc::boxed::Box;


mod arithmetic;
mod casts_and_edges;
mod extended;
mod functions;
mod operators;
mod paths_and_vars;
