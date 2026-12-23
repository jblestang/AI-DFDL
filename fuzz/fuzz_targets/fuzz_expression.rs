#![no_main]
//! Fuzz target exercising `dfdl_core::expr::parse_expr` and `dfdl_expression::eval_expr`.

use libfuzzer_sys::fuzz_target;

use dfdl_core::expr::parse_expr;
use dfdl_core::types::InfosetPath;
use dfdl_expression::{eval_expr, ExprContext};

fuzz_target!(|data: &[u8]| {
    if let Ok(src) = core::str::from_utf8(data) {
        if let Ok(ast) = parse_expr(src) {
            let root = InfosetPath::parse("/root");
            let mut ctx = ExprContext::new(None, &root, &[]).with_max_work(10_000);
            let _ = eval_expr(&ast, &mut ctx);
        }
    }
});
