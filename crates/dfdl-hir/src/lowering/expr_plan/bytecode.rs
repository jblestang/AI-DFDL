//! Compiles eligible DFDL `ExprAst` trees into flat [`ExprProgram`] stack bytecode.
//!
//! Covers relative path reads, `fn:count`/`fn:exists`/`fn:empty`, `dfdl:valueLength`/
//! `dfdl:contentLength`, `dfdlx:lookAhead`, `dfdl:occursIndex`, variable slot loads,
//! arithmetic, comparisons, unary operators, short-circuit `and`/`or`, `if/then/else`,
//! and common XSD/XPath casts (`xs:string`, `xs:int`, `xs:long`, `xs:unsignedInt`,
//! `xs:boolean`). Any construct outside this safe subset returns `None` and falls back
//! transparently to the general AST interpreter.

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use dfdl_core::expr::ast::{BinaryOp, ExprAst, UnaryOp};
use dfdl_core::expr::fn_signatures::{resolve_fn_target_static, FnNamespace};
use dfdl_core::expr::path::{InfosetPath, PathAxis, StepTarget};
use dfdl_core::expr::variables::VariableMap;
use dfdl_infoset::DfdlValue;
use dfdl_sir::semantic::{ExprOp, ExprProgram, LengthFnUnits};
use dfdl_sir::types::NodeId;

use super::dfs::{match_const_lookahead, resolve_var_expr_slot};
use crate::ir::CompiledTerm;

/// Maximum operand stack depth allowed for a compiled [`ExprProgram`].
const MAX_VM_STACK: usize = 64;

/// Stateful compiler turning an `ExprAst` into a verified [`ExprProgram`].
struct ExprBytecodeCompiler<'a> {
    /// Emitted bytecode instruction stream.
    ops: Vec<ExprOp>,
    /// Deduplicated constant value pool referenced by `ExprOp::PushConst`.
    consts: Vec<DfdlValue>,
    /// Flattened child step names referenced by `*RelPath` instructions.
    names: Vec<Box<str>>,
    /// Current simulated operand stack depth.
    cur_stack: usize,
    /// Peak simulated operand stack depth across the compiled program.
    max_stack: usize,
    /// Schema root element identifier for resolving variable slots.
    root_element_id: NodeId,
    /// Compiled HIR term slice for variable resolution.
    terms: &'a [CompiledTerm],
    /// Active XML namespace bindings at the expression site.
    ns_env: &'a [(String, String)],
    /// Schema variable map supplying pre-resolved `VarSlot` handles.
    variable_map: &'a VariableMap,
}

impl<'a> ExprBytecodeCompiler<'a> {
    /// Creates a new empty bytecode compiler bound to schema lookup context.
    fn new(
        root_element_id: NodeId,
        terms: &'a [CompiledTerm],
        ns_env: &'a [(String, String)],
        variable_map: &'a VariableMap,
    ) -> Self {
        Self {
            ops: Vec::new(),
            consts: Vec::new(),
            names: Vec::new(),
            cur_stack: 0,
            max_stack: 0,
            root_element_id,
            terms,
            ns_env,
            variable_map,
        }
    }

    /// Emits `op` and adjusts the tracked operand stack depth by `(pops, pushes)`.
    ///
    /// Returns `None` if stack depth would underflow, exceed [`MAX_VM_STACK`], or
    /// the instruction stream would exceed `u16::MAX` entries.
    fn emit(&mut self, op: ExprOp, pops: usize, pushes: usize) -> Option<u16> {
        let idx = u16::try_from(self.ops.len()).ok()?;
        let after_pop = self.cur_stack.checked_sub(pops)?;
        let after_push = after_pop.checked_add(pushes)?;
        if after_push > MAX_VM_STACK {
            return None;
        }
        self.cur_stack = after_push;
        if after_push > self.max_stack {
            self.max_stack = after_push;
        }
        self.ops.push(op);
        Some(idx)
    }

    /// Patches the target PC of a previously emitted `Jump` or `JumpIfFalse` instruction.
    fn patch_jump(&mut self, patch_idx: u16, target: u16) -> Option<()> {
        let slot = self.ops.get_mut(usize::from(patch_idx))?;
        match slot {
            ExprOp::Jump(t) | ExprOp::JumpIfFalse(t) => {
                *t = target;
                Some(())
            }
            _ => None,
        }
    }

    /// Returns the current instruction index (`u16`).
    fn current_pc(&self) -> Option<u16> {
        u16::try_from(self.ops.len()).ok()
    }

    /// Interns `val` in the constant pool and emits `PushConst(idx)`.
    fn emit_const(&mut self, val: DfdlValue) -> Option<()> {
        let idx = match self.consts.iter().position(|c| *c == val) {
            Some(i) => u16::try_from(i).ok()?,
            None => {
                let i = u16::try_from(self.consts.len()).ok()?;
                self.consts.push(val);
                i
            }
        };
        self.emit(ExprOp::PushConst(idx), 0, 1)?;
        Some(())
    }

    /// Encodes a simple relative path into `(up, name_start, step_count)`.
    ///
    /// Accepts only relative paths containing zero predicates, zero wildcards,
    /// leading `..` parent steps, optional `.` self steps, and plain unprefixed
    /// child element names so runtime lookup matches `normalize_infoset_path`
    /// identically without namespace ambiguity.
    fn encode_rel_path(&mut self, path: &InfosetPath) -> Option<(u8, u16, u8)> {
        if path.is_absolute() || path.steps().is_empty() {
            return None;
        }
        let mut up: u8 = 0;
        let mut saw_child = false;
        let mut collected: Vec<&str> = Vec::new();
        for step in path.steps() {
            if step.index_predicate.is_some()
                || step.predicate_expr.is_some()
                || step.predicate_ast.is_some()
            {
                return None;
            }
            if step.is_self() {
                continue;
            }
            if step.is_parent() {
                if saw_child {
                    return None;
                }
                up = up.checked_add(1)?;
                continue;
            }
            if step.axis != PathAxis::Child {
                return None;
            }
            saw_child = true;
            match &step.target {
                StepTarget::Unprefixed(name) => collected.push(name.as_str()),
                _ => return None,
            }
        }
        let name_start = u16::try_from(self.names.len()).ok()?;
        let step_count = u8::try_from(collected.len()).ok()?;
        for name in collected {
            self.names.push(Box::from(name));
        }
        Some((up, name_start, step_count))
    }

    /// Parses a literal length-unit expression (`'bits'`, `'bytes'`, `'characters'`).
    fn parse_units_literal(ast: &ExprAst) -> Option<LengthFnUnits> {
        match ast {
            ExprAst::Literal(DfdlValue::String(s)) => match s.as_str() {
                "bits" => Some(LengthFnUnits::Bits),
                "bytes" => Some(LengthFnUnits::Bytes),
                "characters" => Some(LengthFnUnits::Characters),
                _ => None,
            },
            _ => None,
        }
    }

    /// Compiles one `ExprAst` node leaving exactly one value on top of the operand stack.
    fn compile_node(&mut self, ast: &ExprAst) -> Option<()> {
        match ast {
            ExprAst::Literal(val) => self.emit_const(val.clone()),
            ExprAst::Variable(qname) => {
                let slot = resolve_var_expr_slot(
                    self.root_element_id,
                    self.terms,
                    self.ns_env,
                    self.variable_map,
                    qname,
                )?;
                self.emit(ExprOp::LoadVar(slot), 0, 1)?;
                Some(())
            }
            ExprAst::Path(path) => {
                if path.is_self_only() {
                    self.emit(ExprOp::LoadSelf, 0, 1)?;
                    return Some(());
                }
                let (up, name_start, step_count) = self.encode_rel_path(path)?;
                self.emit(
                    ExprOp::LoadRelPath {
                        up,
                        name_start,
                        step_count,
                    },
                    0,
                    1,
                )?;
                Some(())
            }
            ExprAst::Unary { op, expr } => match op {
                UnaryOp::Plus => self.compile_node(expr),
                UnaryOp::Negate => {
                    self.compile_node(expr)?;
                    self.emit(ExprOp::UnaryNeg, 1, 1)?;
                    Some(())
                }
                UnaryOp::Not => {
                    self.compile_node(expr)?;
                    self.emit(ExprOp::UnaryNot, 1, 1)?;
                    Some(())
                }
            },
            ExprAst::Binary { op, left, right } => self.compile_binary(*op, left, right),
            ExprAst::IfThenElse {
                cond,
                then_expr,
                else_expr,
            } => {
                self.compile_node(cond)?;
                let jmp_else = self.emit(ExprOp::JumpIfFalse(0), 1, 0)?;
                let saved_stack = self.cur_stack;
                self.compile_node(then_expr)?;
                let jmp_end = self.emit(ExprOp::Jump(0), 0, 0)?;
                let else_pc = self.current_pc()?;
                self.patch_jump(jmp_else, else_pc)?;
                // Reset simulated stack height to the branch entry point before compiling `else`.
                self.cur_stack = saved_stack;
                self.compile_node(else_expr)?;
                let end_pc = self.current_pc()?;
                self.patch_jump(jmp_end, end_pc)?;
                Some(())
            }
            ExprAst::FnCall { name, args } => self.compile_fn_call(ast, name, args),
        }
    }

    /// Compiles a binary operator, using short-circuit jumps for `and` / `or`.
    fn compile_binary(&mut self, op: BinaryOp, left: &ExprAst, right: &ExprAst) -> Option<()> {
        match op {
            BinaryOp::And => {
                // `left and right`: if EBV(left) is false -> push false, else EBV(right).
                self.compile_node(left)?;
                let jmp_false = self.emit(ExprOp::JumpIfFalse(0), 1, 0)?;
                let saved_stack = self.cur_stack;
                self.compile_node(right)?;
                self.emit(ExprOp::CastToBoolean, 1, 1)?;
                let jmp_end = self.emit(ExprOp::Jump(0), 0, 0)?;
                let false_pc = self.current_pc()?;
                self.patch_jump(jmp_false, false_pc)?;
                self.cur_stack = saved_stack;
                self.emit_const(DfdlValue::Boolean(false))?;
                let end_pc = self.current_pc()?;
                self.patch_jump(jmp_end, end_pc)?;
                Some(())
            }
            BinaryOp::Or => {
                // `left or right`: if EBV(left) is false -> EBV(right), else push true.
                self.compile_node(left)?;
                let jmp_rhs = self.emit(ExprOp::JumpIfFalse(0), 1, 0)?;
                let saved_stack = self.cur_stack;
                self.emit_const(DfdlValue::Boolean(true))?;
                let jmp_end = self.emit(ExprOp::Jump(0), 0, 0)?;
                let rhs_pc = self.current_pc()?;
                self.patch_jump(jmp_rhs, rhs_pc)?;
                self.cur_stack = saved_stack;
                self.compile_node(right)?;
                self.emit(ExprOp::CastToBoolean, 1, 1)?;
                let end_pc = self.current_pc()?;
                self.patch_jump(jmp_end, end_pc)?;
                Some(())
            }
            _ => {
                let instr = match op {
                    BinaryOp::Add => ExprOp::Add,
                    BinaryOp::Sub => ExprOp::Sub,
                    BinaryOp::Mul => ExprOp::Mul,
                    BinaryOp::Div => ExprOp::Div,
                    BinaryOp::IDiv => ExprOp::Idiv,
                    BinaryOp::Mod => ExprOp::Mod,
                    BinaryOp::Eq => ExprOp::Eq,
                    BinaryOp::Ne => ExprOp::Ne,
                    BinaryOp::Lt => ExprOp::Lt,
                    BinaryOp::Le => ExprOp::Le,
                    BinaryOp::Gt => ExprOp::Gt,
                    BinaryOp::Ge => ExprOp::Ge,
                    BinaryOp::And | BinaryOp::Or => return None,
                };
                self.compile_node(left)?;
                self.compile_node(right)?;
                self.emit(instr, 2, 1)?;
                Some(())
            }
        }
    }

    /// Compiles supported built-in XPath, XSD, DFDL, and DFDLX function calls.
    fn compile_fn_call(
        &mut self,
        full_ast: &ExprAst,
        name: &dfdl_types::types::QName,
        args: &[ExprAst],
    ) -> Option<()> {
        if let Some((offset, bits)) = match_const_lookahead(full_ast, self.ns_env) {
            let off_u16 = u16::try_from(offset).ok()?;
            let bits_u8 = u8::try_from(bits).ok()?;
            self.emit(
                ExprOp::LookAhead {
                    offset: off_u16,
                    bits: bits_u8,
                },
                0,
                1,
            )?;
            return Some(());
        }
        let (ns, _) = resolve_fn_target_static(name, self.ns_env);
        match (ns, name.local_name.as_str(), args) {
            (FnNamespace::Fn, "not", [arg]) => {
                self.compile_node(arg)?;
                self.emit(ExprOp::UnaryNot, 1, 1)?;
                Some(())
            }
            (FnNamespace::Fn, "count", [ExprAst::Path(path)]) => {
                let (up, name_start, step_count) = self.encode_rel_path(path)?;
                self.emit(
                    ExprOp::CountRelPath {
                        up,
                        name_start,
                        step_count,
                    },
                    0,
                    1,
                )?;
                Some(())
            }
            (FnNamespace::Fn, "exists", [ExprAst::Path(path)]) => {
                let (up, name_start, step_count) = self.encode_rel_path(path)?;
                self.emit(
                    ExprOp::ExistsRelPath {
                        up,
                        name_start,
                        step_count,
                    },
                    0,
                    1,
                )?;
                Some(())
            }
            (FnNamespace::Fn, "empty", [ExprAst::Path(path)]) => {
                let (up, name_start, step_count) = self.encode_rel_path(path)?;
                self.emit(
                    ExprOp::EmptyRelPath {
                        up,
                        name_start,
                        step_count,
                    },
                    0,
                    1,
                )?;
                Some(())
            }
            (FnNamespace::Dfdl, "occursIndex", []) => {
                self.emit(ExprOp::OccursIndex, 0, 1)?;
                Some(())
            }
            (FnNamespace::Dfdl, "valueLength", [ExprAst::Path(path), unit_ast]) => {
                let units = Self::parse_units_literal(unit_ast)?;
                let (up, name_start, step_count) = self.encode_rel_path(path)?;
                self.emit(
                    ExprOp::ValueLengthRelPath {
                        up,
                        name_start,
                        step_count,
                        units,
                    },
                    0,
                    1,
                )?;
                Some(())
            }
            (FnNamespace::Dfdl, "contentLength", [ExprAst::Path(path), unit_ast]) => {
                let units = Self::parse_units_literal(unit_ast)?;
                let (up, name_start, step_count) = self.encode_rel_path(path)?;
                self.emit(
                    ExprOp::ContentLengthRelPath {
                        up,
                        name_start,
                        step_count,
                        units,
                    },
                    0,
                    1,
                )?;
                Some(())
            }
            (FnNamespace::Xsd | FnNamespace::Fn, "string", [arg]) => {
                self.compile_node(arg)?;
                self.emit(ExprOp::CastToString, 1, 1)?;
                Some(())
            }
            (FnNamespace::Xsd, "int", [arg]) => {
                self.compile_node(arg)?;
                self.emit(ExprOp::CastToInt, 1, 1)?;
                Some(())
            }
            (FnNamespace::Xsd, "long", [arg]) => {
                self.compile_node(arg)?;
                self.emit(ExprOp::CastToLong, 1, 1)?;
                Some(())
            }
            (FnNamespace::Xsd, "unsignedInt", [arg]) => {
                self.compile_node(arg)?;
                self.emit(ExprOp::CastToUnsignedInt, 1, 1)?;
                Some(())
            }
            (FnNamespace::Xsd | FnNamespace::Fn, "boolean", [arg]) => {
                self.compile_node(arg)?;
                self.emit(ExprOp::CastToBoolean, 1, 1)?;
                Some(())
            }
            _ => None,
        }
    }
}

/// Attempts to compile `ast` into a validated [`ExprProgram`].
///
/// Returns `None` if the expression uses unsupported constructs (predicates, absolute or
/// prefixed paths, general UDFs), exceeds the 64-slot stack limit, or overflows `u16` indices.
pub(super) fn compile_expr_program(
    ast: &ExprAst,
    root_element_id: NodeId,
    terms: &[CompiledTerm],
    ns_env: &[(String, String)],
    variable_map: &VariableMap,
) -> Option<ExprProgram> {
    let mut compiler = ExprBytecodeCompiler::new(root_element_id, terms, ns_env, variable_map);
    compiler.compile_node(ast)?;
    // Well-formed compiled expressions must leave exactly one result value on the stack.
    if compiler.ops.is_empty() || compiler.cur_stack != 1 {
        return None;
    }
    let max_stack = u16::try_from(compiler.max_stack).ok()?;
    Some(ExprProgram {
        ops: compiler.ops.into_boxed_slice(),
        consts: compiler.consts.into_boxed_slice(),
        names: compiler.names.into_boxed_slice(),
        max_stack,
    })
}
