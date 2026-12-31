//! Small `#![no_std]` deduplicating vector helpers shared by `expr_plan` submodules.

use alloc::vec::Vec;

/// Pushes `item` into `vec` only if not already present (preserving deterministic insertion order).
///
/// # Complexity
///
/// Linear `O(n)` scan per insertion; suitable for small bounded sets (`<= MAX_COMPILE_NODE_CONTEXTS`
/// or per-term variable/target lists) without hash-table allocation overhead in `#![no_std]`.
#[inline]
pub(super) fn push_unique<T: PartialEq>(vec: &mut Vec<T>, item: T) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

/// Merges unique elements from `src` into `dst` while preserving first-seen order.
///
/// # Complexity
///
/// `O(|dst| * |src|)` preserving deterministic insertion order across repeated Pass-4 joins.
pub(super) fn extend_unique<T: Copy + PartialEq>(dst: &mut Vec<T>, src: &[T]) {
    for &item in src {
        push_unique(dst, item);
    }
}
