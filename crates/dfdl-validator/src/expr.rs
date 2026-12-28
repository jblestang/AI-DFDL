//! Zero-allocation stack bytecode mini-VM for `ValidatorPlan v2` IPS predicates and dynamic bounds.
//!
//! Compiles a restricted, deterministic subset of DFDL XPath expressions (`ExprAst`) into a flat
//! sequence of [`SlotExprOp`] instructions evaluated purely over a fixed-size 16-slot stack and
//! preallocated `IndexedValueStore` slots without heap allocation or infoset construction.
//!
//! # Supported Subset
//! - Integer (`xs:byte`..`xs:unsignedLong`) and boolean literals.
//! - Unambiguous scalar path references (self `.` or single-target `ValueRead` `ResolvedPathRef`).
//! - Unary `+`, `-`, `not` (`fn:not(...)`).
//! - Integer arithmetic `+`, `-`, `*`, `idiv`, `mod` (checked `i128`; overflow returns `None`).
//! - Comparisons `=`, `!=`, `<`, `<=`, `>`, `>=` (on integers; `=`/`!=` also on booleans).
//! - Boolean connectives `and`, `or`.
//! - Pass-through integer casts (`xs:integer`, `xs:int`, `xs:long`, `xs:unsignedInt`,
//!   `xs:unsignedShort`, `xs:unsignedByte`, `xs:short`, `xs:byte`).
//!
//! Any construct outside this subset (floating-point `div`, string operations, ambiguous paths,
//! predicates, variables, or stack depth above [`MAX_EXPR_STACK`]) causes [`SlotExpr::compile`]
//! to return `None` so callers fail closed.
//!
//! # Normative References
//! - [DFDL 1.0 §7.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570083) (`dfdl:assert`)
//! - [DFDL 1.0 §12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150) (`dfdl:length` expressions)
//! - [DFDL 1.0 §16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199) (`dfdl:occursCount` expressions)
//! - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) (DFDL Expression Language)

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use dfdl_core::expr::ast::{BinaryOp, ExprAst, UnaryOp};
use dfdl_core::expr::path::InfosetPath;
use dfdl_core::infoset::DfdlValue;
use dfdl_core::kernel::state::{
    CompactScalar, IndexedValueStore, SemanticValueView, SlotValue, ValueSlotId,
};
use dfdl_sir::semantic::{DependencyDirection, PathDependencyKind, ResolvedPathRef};
use dfdl_sir::types::NodeId;

/// Hard stack depth bound for [`SlotExpr`] compilation and evaluation.
///
/// Sized so the runtime evaluation stack `[SlotVal; MAX_EXPR_STACK]` always lives inline in
/// registers/stack frame with zero heap allocation and bounded execution time.
pub const MAX_EXPR_STACK: usize = 16;

/// Typed operand residing on the [`SlotExpr`] stack machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotVal {
    /// 128-bit signed integer covering full `i64` and `u64` wire ranges without truncation.
    Int(i128),
    /// Logical boolean value.
    Bool(bool),
}

/// Single stack-machine instruction inside a compiled [`SlotExpr`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotExprOp {
    /// Push a constant 128-bit signed integer onto the evaluation stack.
    PushInt(i128),
    /// Push a constant boolean onto the evaluation stack.
    PushBool(bool),
    /// Load a previously retained scalar from [`IndexedValueStore`] by dense [`ValueSlotId`].
    LoadSlot(ValueSlotId),
    /// Checked integer addition (`a + b`).
    Add,
    /// Checked integer subtraction (`a - b`).
    Sub,
    /// Checked integer multiplication (`a * b`).
    Mul,
    /// Checked truncating integer division (`a idiv b`).
    IDiv,
    /// Checked integer remainder (`a mod b`).
    Mod,
    /// Checked integer unary negation (`-a`).
    Neg,
    /// Equality comparison (`=`) supporting `(Int, Int)` and `(Bool, Bool)`.
    Eq,
    /// Inequality comparison (`!=`) supporting `(Int, Int)` and `(Bool, Bool)`.
    Ne,
    /// Integer strictly less-than comparison (`<`).
    Lt,
    /// Integer less-than-or-equal comparison (`<=`).
    Le,
    /// Integer strictly greater-than comparison (`>`).
    Gt,
    /// Integer greater-than-or-equal comparison (`>=`).
    Ge,
    /// Boolean conjunction (`and`).
    And,
    /// Boolean disjunction (`or`).
    Or,
    /// Boolean negation (`not`).
    Not,
}

/// Precompiled, zero-allocation stack bytecode expression evaluated against [`IndexedValueStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotExpr {
    /// Linear instruction stream executed left-to-right on a fixed [`MAX_EXPR_STACK`] stack.
    ops: Vec<SlotExprOp>,
}

/// Mutable compile-time context mapping `ExprAst::Path` leaves to dense [`ValueSlotId`] entries.
struct CompileCtx<'a> {
    /// Schema node owning the expression (used to resolve self-path `.`).
    owner_node: NodeId,
    /// Pre-resolved non-self path references emitted during SIR lowering (`CompiledExprEntry::deps.path_refs`).
    path_refs: &'a [ResolvedPathRef],
    /// Sequential cursor consuming `path_refs` in exact AST traversal order.
    path_cursor: usize,
    /// Mapping from schema `NodeId.0` to preallocated runtime `ValueSlotId`.
    live_slots: &'a BTreeMap<u32, ValueSlotId>,
    /// Emitted bytecode instruction buffer.
    ops: Vec<SlotExprOp>,
    /// Current abstract stack depth during compilation.
    depth: usize,
}

impl CompileCtx<'_> {
    /// Pushes an instruction and verifies the abstract stack stays within [`MAX_EXPR_STACK`].
    fn emit(&mut self, op: SlotExprOp, pops: usize, pushes: usize) -> Option<()> {
        let after_pop = self.depth.checked_sub(pops)?;
        let next_depth = after_pop.checked_add(pushes)?;
        if next_depth > MAX_EXPR_STACK {
            return None;
        }
        self.ops.push(op);
        self.depth = next_depth;
        Some(())
    }

    /// Resolves a path leaf to an unambiguous retained [`ValueSlotId`].
    fn resolve_path_slot(&mut self, path: &InfosetPath) -> Option<ValueSlotId> {
        if path.is_self_only() {
            // SIR lowering (`dfdl-hir::lowering::expr_plan::ast_analysis`) pushes a `SelfRef`
            // entry for `.` as well; consume it when present so `path_cursor` stays aligned.
            if self
                .path_refs
                .get(self.path_cursor)
                .is_some_and(|pr| pr.direction == DependencyDirection::SelfRef)
            {
                self.path_cursor = self.path_cursor.checked_add(1)?;
            }
            return self.live_slots.get(&self.owner_node.0).copied();
        }
        let pref = self.path_refs.get(self.path_cursor)?;
        self.path_cursor = self.path_cursor.checked_add(1)?;
        if pref.kind != PathDependencyKind::ValueRead || pref.has_predicate {
            return None;
        }
        let [target_id] = pref.target_nodes.as_slice() else {
            return None;
        };
        self.live_slots.get(&target_id.0).copied()
    }

    /// Recursively compiles `ast` into postfix bytecode instructions.
    fn lower(&mut self, ast: &ExprAst) -> Option<()> {
        match ast {
            ExprAst::Literal(val) => match val {
                DfdlValue::Byte(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::UnsignedByte(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::Short(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::UnsignedShort(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::Int(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::UnsignedInt(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::Long(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::UnsignedLong(v) => self.emit(SlotExprOp::PushInt(i128::from(*v)), 0, 1),
                DfdlValue::Boolean(b) => self.emit(SlotExprOp::PushBool(*b), 0, 1),
                DfdlValue::Decimal(s) => {
                    let parsed = s.trim().parse::<i128>().ok()?;
                    self.emit(SlotExprOp::PushInt(parsed), 0, 1)
                }
                _ => None,
            },
            ExprAst::Path(path) => {
                let slot = self.resolve_path_slot(path)?;
                self.emit(SlotExprOp::LoadSlot(slot), 0, 1)
            }
            ExprAst::Unary { op, expr } => {
                self.lower(expr)?;
                match op {
                    UnaryOp::Plus => Some(()),
                    UnaryOp::Negate => self.emit(SlotExprOp::Neg, 1, 1),
                    UnaryOp::Not => self.emit(SlotExprOp::Not, 1, 1),
                }
            }
            ExprAst::Binary { op, left, right } => {
                self.lower(left)?;
                self.lower(right)?;
                let insn = match op {
                    BinaryOp::Add => SlotExprOp::Add,
                    BinaryOp::Sub => SlotExprOp::Sub,
                    BinaryOp::Mul => SlotExprOp::Mul,
                    BinaryOp::IDiv => SlotExprOp::IDiv,
                    BinaryOp::Mod => SlotExprOp::Mod,
                    BinaryOp::Eq => SlotExprOp::Eq,
                    BinaryOp::Ne => SlotExprOp::Ne,
                    BinaryOp::Lt => SlotExprOp::Lt,
                    BinaryOp::Le => SlotExprOp::Le,
                    BinaryOp::Gt => SlotExprOp::Gt,
                    BinaryOp::Ge => SlotExprOp::Ge,
                    BinaryOp::And => SlotExprOp::And,
                    BinaryOp::Or => SlotExprOp::Or,
                    // Floating-point / decimal `div` is excluded from the integer mini-VM.
                    BinaryOp::Div => return None,
                };
                self.emit(insn, 2, 1)
            }
            ExprAst::FnCall { name, args } => {
                let [arg] = args.as_slice() else {
                    return None;
                };
                match name.local_name.as_str() {
                    "not" => {
                        self.lower(arg)?;
                        self.emit(SlotExprOp::Not, 1, 1)
                    }
                    "integer" | "int" | "long" | "short" | "byte" | "unsignedLong"
                    | "unsignedInt" | "unsignedShort" | "unsignedByte" => self.lower(arg),
                    _ => None,
                }
            }
            ExprAst::Variable(_) | ExprAst::IfThenElse { .. } => None,
        }
    }
}

impl SlotExpr {
    /// Compiles a DFDL [`ExprAst`] into a flat [`SlotExpr`] bytecode sequence.
    ///
    /// Returns `None` if the expression uses unsupported constructs, ambiguous or unretained
    /// path targets, floating-point division, or exceeds [`MAX_EXPR_STACK`].
    ///
    /// # Arguments
    /// - `ast`: Parsed DFDL expression AST from `CompiledExprEntry::ast`.
    /// - `owner_node`: Schema element `NodeId` owning the expression (resolves self `.`).
    /// - `path_refs`: Pre-resolved path dependencies from `CompiledExprEntry::deps.path_refs`.
    /// - `live_slots`: Retained scalar slot map (`NodeId.0 -> ValueSlotId`).
    #[must_use]
    pub fn compile(
        ast: &ExprAst,
        owner_node: NodeId,
        path_refs: &[ResolvedPathRef],
        live_slots: &BTreeMap<u32, ValueSlotId>,
    ) -> Option<Self> {
        let mut ctx = CompileCtx {
            owner_node,
            path_refs,
            path_cursor: 0,
            live_slots,
            ops: Vec::new(),
            depth: 0,
        };
        ctx.lower(ast)?;
        // Require a single result value on the stack and all non-self refs consumed cleanly.
        if ctx.depth != 1 || ctx.path_cursor != path_refs.len() {
            return None;
        }
        Some(Self { ops: ctx.ops })
    }

    /// Returns `true` when `ast` is exactly `dfdl:checkConstraints(.)`.
    ///
    /// Used by `ValidatorPlan::compile_protocol_inspector` to escalate XSD facet mismatches on
    /// the owning scalar element into fatal `ProcessingFailureKind::AssertionFailed` errors.
    #[must_use]
    pub fn is_check_constraints_self(ast: &ExprAst) -> bool {
        matches!(
            ast,
            ExprAst::FnCall { name, args }
                if name.local_name == "checkConstraints"
                    && matches!(args.as_slice(), [ExprAst::Path(p)] if p.is_self_only())
        )
    }

    /// Returns the compiled instruction slice in execution order.
    #[inline]
    #[must_use]
    pub fn ops(&self) -> &[SlotExprOp] {
        &self.ops
    }

    /// Evaluates the expression against `store` and returns the integer result if valid.
    ///
    /// Performs zero heap allocation and returns `None` on overflow, division by zero,
    /// missing slot, stack error, or non-integer result.
    #[inline]
    #[must_use]
    pub fn eval_int(&self, store: &IndexedValueStore) -> Option<i128> {
        match self.eval(store)? {
            SlotVal::Int(v) => Some(v),
            SlotVal::Bool(_) => None,
        }
    }

    /// Evaluates the expression against `store` and returns the boolean result if valid.
    ///
    /// Performs zero heap allocation and returns `None` on overflow, division by zero,
    /// missing slot, stack error, or non-boolean result.
    #[inline]
    #[must_use]
    pub fn eval_bool(&self, store: &IndexedValueStore) -> Option<bool> {
        match self.eval(store)? {
            SlotVal::Bool(b) => Some(b),
            SlotVal::Int(_) => None,
        }
    }

    /// Executes the stack machine into a single [`SlotVal`] without heap allocation.
    fn eval(&self, store: &IndexedValueStore) -> Option<SlotVal> {
        let mut stack = [SlotVal::Int(0); MAX_EXPR_STACK];
        let mut sp = 0usize;

        let pop = |stack: &[SlotVal; MAX_EXPR_STACK], sp: &mut usize| -> Option<SlotVal> {
            let next = sp.checked_sub(1)?;
            let val = *stack.get(next)?;
            *sp = next;
            Some(val)
        };
        let push = |stack: &mut [SlotVal; MAX_EXPR_STACK], sp: &mut usize, v: SlotVal| {
            let dst = stack.get_mut(*sp)?;
            *dst = v;
            *sp = sp.checked_add(1)?;
            Some(())
        };

        for op in &self.ops {
            match *op {
                SlotExprOp::PushInt(v) => push(&mut stack, &mut sp, SlotVal::Int(v))?,
                SlotExprOp::PushBool(b) => push(&mut stack, &mut sp, SlotVal::Bool(b))?,
                SlotExprOp::LoadSlot(slot) => {
                    let SlotValue::Value(scalar) = store.read_slot(slot).ok()? else {
                        return None;
                    };
                    let val = match scalar {
                        CompactScalar::Signed(v) => SlotVal::Int(i128::from(v)),
                        CompactScalar::Unsigned(v) => SlotVal::Int(i128::from(v)),
                        CompactScalar::Bool(b) => SlotVal::Bool(b),
                        _ => return None,
                    };
                    push(&mut stack, &mut sp, val)?;
                }
                SlotExprOp::Neg => {
                    let SlotVal::Int(a) = pop(&stack, &mut sp)? else {
                        return None;
                    };
                    push(&mut stack, &mut sp, SlotVal::Int(a.checked_neg()?))?;
                }
                SlotExprOp::Not => {
                    let SlotVal::Bool(a) = pop(&stack, &mut sp)? else {
                        return None;
                    };
                    push(&mut stack, &mut sp, SlotVal::Bool(!a))?;
                }
                SlotExprOp::Add
                | SlotExprOp::Sub
                | SlotExprOp::Mul
                | SlotExprOp::IDiv
                | SlotExprOp::Mod
                | SlotExprOp::Lt
                | SlotExprOp::Le
                | SlotExprOp::Gt
                | SlotExprOp::Ge => {
                    let SlotVal::Int(b) = pop(&stack, &mut sp)? else {
                        return None;
                    };
                    let SlotVal::Int(a) = pop(&stack, &mut sp)? else {
                        return None;
                    };
                    let out = match *op {
                        SlotExprOp::Add => SlotVal::Int(a.checked_add(b)?),
                        SlotExprOp::Sub => SlotVal::Int(a.checked_sub(b)?),
                        SlotExprOp::Mul => SlotVal::Int(a.checked_mul(b)?),
                        SlotExprOp::IDiv => SlotVal::Int(a.checked_div(b)?),
                        SlotExprOp::Mod => SlotVal::Int(a.checked_rem(b)?),
                        SlotExprOp::Lt => SlotVal::Bool(a < b),
                        SlotExprOp::Le => SlotVal::Bool(a <= b),
                        SlotExprOp::Gt => SlotVal::Bool(a > b),
                        SlotExprOp::Ge => SlotVal::Bool(a >= b),
                        _ => return None,
                    };
                    push(&mut stack, &mut sp, out)?;
                }
                SlotExprOp::Eq | SlotExprOp::Ne => {
                    let b = pop(&stack, &mut sp)?;
                    let a = pop(&stack, &mut sp)?;
                    let eq = match (a, b) {
                        (SlotVal::Int(x), SlotVal::Int(y)) => x == y,
                        (SlotVal::Bool(x), SlotVal::Bool(y)) => x == y,
                        _ => return None,
                    };
                    let res = if matches!(op, SlotExprOp::Eq) {
                        eq
                    } else {
                        !eq
                    };
                    push(&mut stack, &mut sp, SlotVal::Bool(res))?;
                }
                SlotExprOp::And | SlotExprOp::Or => {
                    let SlotVal::Bool(b) = pop(&stack, &mut sp)? else {
                        return None;
                    };
                    let SlotVal::Bool(a) = pop(&stack, &mut sp)? else {
                        return None;
                    };
                    let res = if matches!(op, SlotExprOp::And) {
                        a && b
                    } else {
                        a || b
                    };
                    push(&mut stack, &mut sp, SlotVal::Bool(res))?;
                }
            }
        }

        if sp != 1 {
            return None;
        }
        stack.first().copied()
    }
}
