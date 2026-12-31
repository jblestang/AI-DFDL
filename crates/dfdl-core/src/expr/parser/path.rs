//! Standalone and embedded DFDL/XPath location path parser.

extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use pest::Parser;

use super::{
    build_expr_at, check_ast_depth, check_expr_input_limits, int_str_to_ast, map_pest_error,
    DfdlPestParser, Rule,
};
use crate::error::{DFDLError, DFDLResult};
use crate::expr::model::{ExprAst, InfosetPath, PathAxis, PathStep, StepTarget};
use crate::util::try_push;

impl InfosetPath {
    /// Parses a path string (e.g., `"/root/header/length"` or `"parent::ex:root/len"`) using the Pest path grammar.
    ///
    /// Delegates to [`parse_path`] so dynamic predicates are pre-compiled into
    /// `PathStep::predicate_ast`. If parsing fails, falls back to an empty path while
    /// preserving whether `path_str` began with `'/'`.
    ///
    /// Fallible callers should prefer [`InfosetPath::try_parse`] (`AUD-L03`).
    ///
    /// # Arguments
    ///
    /// * `path_str` - Raw DFDL / XPath location path string.
    ///
    /// # Returns
    ///
    /// Parsed `InfosetPath`, or an empty fallback path preserving leading-slash absoluteness.
    pub fn parse(path_str: &str) -> Self {
        Self::try_parse(path_str)
            .unwrap_or_else(|_| Self::from_parts(Vec::new(), path_str.starts_with('/')))
    }

    /// Parses a DFDL / XPath location path string, returning any syntax or limit error.
    ///
    /// Prefer this over [`InfosetPath::parse`] in fallible contexts where malformed paths
    /// must not silently collapse to an empty path (`AUD-L03`).
    ///
    /// # Arguments
    ///
    /// * `path_str` - Raw DFDL / XPath location path string.
    ///
    /// # Returns
    ///
    /// Parsed `InfosetPath`.
    ///
    /// # Errors
    ///
    /// Propagates errors from [`parse_path`].
    pub fn try_parse(path_str: &str) -> DFDLResult<Self> {
        parse_path(path_str)
    }
}

/// Parses a standalone DFDL location path string into an `InfosetPath`.
///
/// Normalizes Windows-style backslashes (`\`) to forward slashes (`/`) and trims
/// surrounding whitespace before parsing with `Rule::standalone_path` (`SOI ~ path ~ EOI`),
/// rejecting trailing non-path tokens.
///
/// # Arguments
///
/// * `path_str` - Raw location path string (e.g., `"/root/header/length"` or `"../item[1]"`).
///
/// # Returns
///
/// A validated `InfosetPath` with pre-compiled dynamic predicates when present.
///
/// # Errors
///
/// - `DFDLErrorKind::ExpressionError` if the path syntax is invalid, empty, or contains trailing tokens.
/// - `DFDLErrorKind::SchemaDefinition` if the path uses unsupported axes, wildcards, variables,
///   stacked predicates, or descendant `//` separators.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn parse_path(path_str: &str) -> DFDLResult<InfosetPath> {
    // DFDL §18.4 / XPath 2.0: `/` is the sole path step separator (do not rewrite `\`).
    let trimmed = path_str.trim();
    // Reject oversized or deeply nested paths before invoking Pest (`AUD-008`).
    check_expr_input_limits(trimmed)?;
    crate::util::init_pest_call_limit();
    // Parse with `Rule::standalone_path` so SOI/EOI anchoring rejects trailing junk.
    let mut pairs = DfdlPestParser::parse(Rule::standalone_path, trimmed)
        .map_err(|e| map_pest_error(e, trimmed, false))?;
    // Extract the inner `Rule::path` node inside `standalone_path`.
    let pair = pairs
        .next()
        .and_then(|p| p.into_inner().find(|inner| inner.as_rule() == Rule::path))
        .ok_or_else(|| DFDLError::expr_static(crate::ExprKind::Syntax, "Empty path pair"))?;
    parse_path_from_pair_at(pair, 0)
}

/// Converts a Pest `Rule::path` parse tree pair into an `InfosetPath`.
///
/// Processes each `Rule::path_step` sequentially to resolve its `PathAxis` (`Child`,
/// `Parent`, or `SelfAxis`), `StepTarget` (`..`, `.`, `node()`, unprefixed QName, or
/// prefixed QName), and at most one predicate:
/// - Integer literals (`[1]`, 1-based per XPath) populate `PathStep::index_predicate`.
/// - General expressions (`[$idx + 1]`) populate both `predicate_expr` and pre-compiled
///   `predicate_ast` to avoid runtime re-parsing.
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `Rule::path`.
///
/// # Returns
///
/// An `InfosetPath` recording step sequence and whether the path is root-anchored (`/`).
///
/// # Errors
///
/// - `DFDLErrorKind::SchemaDefinition` for unsupported axes (`@`, `attribute::`, `ancestor::`,
///   etc.), wildcard `*` or `ns:*` steps, `$var` steps, multiple predicates on one step,
///   or the descendant axis `//`.
/// - `DFDLErrorKind::ExpressionError` for malformed predicate expressions or allocation failures.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
pub fn parse_path_from_pair(pair: pest::iterators::Pair<Rule>) -> DFDLResult<InfosetPath> {
    parse_path_from_pair_at(pair, 0)
}

/// Depth-bounded implementation of [`parse_path_from_pair`].
fn parse_path_from_pair_at(
    pair: pest::iterators::Pair<Rule>,
    depth: usize,
) -> DFDLResult<InfosetPath> {
    check_ast_depth(depth)?;
    // Determine root-anchoring from leading `/` before consuming `pair`.
    let raw_str = pair.as_str();
    let is_absolute = raw_str.starts_with('/');
    let mut steps = Vec::new();
    let mut has_descendant_axis = false;

    for step in pair.into_inner() {
        // Record `//` occurrence; rejected after step validation with SchemaDefinition error.
        if step.as_rule() == Rule::descendant_sep {
            has_descendant_axis = true;
            continue;
        }
        if step.as_rule() == Rule::path_step {
            // Default axis is `Child` when no explicit `axis::` specifier precedes the node test.
            let mut axis = PathAxis::Child;
            let mut target = StepTarget::Unprefixed(String::new());
            let mut step_node_empty = true;
            let mut index_predicate = None;
            let mut predicate_expr = None;
            let mut predicate_ast = None;

            for sub in step.into_inner() {
                match sub.as_rule() {
                    // Validate optional explicit XPath axis specifier; DFDL §18.4 allows only child/parent/self.
                    Rule::axis_specifier => match sub.as_str() {
                        "parent::" => axis = PathAxis::Parent,
                        "self::" => axis = PathAxis::SelfAxis,
                        "child::" => axis = PathAxis::Child,
                        "@" | "attribute::" => {
                            let msg = "Schema Definition Error: The 'attribute' axis is an unsupported axis in path expression.";
                            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, msg));
                        }
                        other => {
                            let axis_name = other.strip_suffix("::").unwrap_or(other);
                            let msg = alloc::format!(
                                "Schema Definition Error: Unsupported axis '{}' in path expression.",
                                axis_name
                            );
                            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
                        }
                    },
                    // Classify the node test following any axis specifier.
                    Rule::step_node => {
                        step_node_empty = false;
                        for node_inner in sub.into_inner() {
                            match node_inner.as_rule() {
                                Rule::parent_step => target = StepTarget::ParentNode,
                                Rule::self_step => target = StepTarget::SelfNode,
                                // KindTest `node()` is excluded from the DFDL §23.2 XPath 2.0 subset.
                                Rule::node_test => {
                                    let msg = "Schema Definition Error: Node kind test 'node()' is unsupported in DFDL Expression Syntax.";
                                    return Err(DFDLError::sde(
                                        crate::SdeKind::ExpressionSyntax,
                                        msg,
                                    ));
                                }
                                // Bare `*` wildcard is forbidden in DFDL §18.4 path expressions.
                                Rule::wildcard_step => {
                                    let msg = "Schema Definition Error: Wildcard '*' is unsupported in DFDL Expression Syntax.";
                                    return Err(DFDLError::sde(
                                        crate::SdeKind::ExpressionSyntax,
                                        msg,
                                    ));
                                }
                                // Variables (`$x`) cannot appear as path steps in DFDL expressions.
                                Rule::var_step => {
                                    let msg = "Schema Definition Error: Variables cannot be used in path expressions.";
                                    return Err(DFDLError::sde(
                                        crate::SdeKind::ExpressionSyntax,
                                        msg,
                                    ));
                                }
                                // Qualified or unqualified element name step (`prefix:local` or `local`).
                                Rule::qname_step => {
                                    let mut prefix = None;
                                    let mut local = String::new();
                                    let raw =
                                        alloc::string::ToString::to_string(node_inner.as_str());
                                    for qpart in node_inner.into_inner() {
                                        match qpart.as_rule() {
                                            Rule::prefix => {
                                                prefix = Some(alloc::string::ToString::to_string(
                                                    qpart.as_str(),
                                                ))
                                            }
                                            Rule::local_name => {
                                                local = alloc::string::ToString::to_string(
                                                    qpart.as_str(),
                                                )
                                            }
                                            _ => {}
                                        }
                                    }
                                    // Also reject namespace-qualified wildcards such as `ns:*`.
                                    if local == "*" {
                                        let msg = "Schema Definition Error: Wildcard '*' is unsupported in DFDL Expression Syntax.";
                                        return Err(DFDLError::sde(
                                            crate::SdeKind::ExpressionSyntax,
                                            msg,
                                        ));
                                    }
                                    if let Some(pfx) = prefix {
                                        target = StepTarget::Prefixed {
                                            prefix: pfx,
                                            local,
                                            raw,
                                        };
                                    } else {
                                        target = StepTarget::Unprefixed(local);
                                    }
                                }
                                // Fallback to `StepTarget::parse` for any other node-test rule.
                                _ => {
                                    target = StepTarget::parse(node_inner.as_str());
                                }
                            }
                        }
                    }
                    // Parse at most one `[...]` occurrence predicate on this step.
                    Rule::predicate => {
                        // DFDL §18.4 permits only a single predicate per step (no `a[1][2]`).
                        if predicate_expr.is_some() || index_predicate.is_some() {
                            return Err(DFDLError::sde_static(crate::SdeKind::ExpressionSyntax,
                                "Schema Definition Error: Multiple predicates on a single path step are not supported in DFDL.",
                            ));
                        }
                        let pred_pair = sub.into_inner().next().ok_or_else(|| {
                            DFDLError::expr_static(
                                crate::ExprKind::Syntax,
                                "Empty predicate expression",
                            )
                        })?;
                        match pred_pair.as_rule() {
                            // Static 1-based integer index predicate (falls back to dynamic AST if > usize::MAX).
                            Rule::int_predicate => {
                                let raw = pred_pair.as_str();
                                if let Ok(idx) = raw.parse::<usize>() {
                                    index_predicate = Some(idx);
                                } else {
                                    predicate_expr = Some(alloc::string::ToString::to_string(raw));
                                    predicate_ast = Some(Box::new(int_str_to_ast(raw)));
                                }
                            }
                            // General dynamic predicate expression: preserve source text and pre-compile AST.
                            _ => {
                                predicate_expr = Some(alloc::string::ToString::to_string(
                                    pred_pair.as_str().trim(),
                                ));
                                predicate_ast = Some(Box::new(build_expr_at(
                                    pred_pair,
                                    depth.saturating_add(1),
                                )?));
                            }
                        }
                    }
                    _ => {}
                }
            }

            // Reject invalid abbreviated node tests `parent::.`, `parent::..`, and `self::.` (`AUD-M06`).
            if axis == PathAxis::Parent
                && (target == StepTarget::ParentNode || target == StepTarget::SelfNode)
            {
                return Err(DFDLError::sde_static(
                    crate::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: Invalid abbreviated step after 'parent::' axis",
                ));
            }
            if axis == PathAxis::SelfAxis && target == StepTarget::SelfNode {
                return Err(DFDLError::sde_static(
                    crate::SdeKind::ExpressionSyntax,
                    "Schema Definition Error: Invalid abbreviated step after 'self::' axis",
                ));
            }
            // Normalize bare axis steps (`parent::` / `self::`) when no node test was provided.
            if axis == PathAxis::Parent && step_node_empty {
                target = StepTarget::ParentNode;
            } else if axis == PathAxis::SelfAxis && step_node_empty {
                target = StepTarget::SelfNode;
            }

            // Skip synthetic empty `Child` steps while keeping explicit axis steps.
            if !step_node_empty || axis != PathAxis::Child {
                let path_step = PathStep {
                    axis,
                    target,
                    index_predicate,
                    predicate_expr,
                    predicate_ast,
                };
                try_push(&mut steps, path_step)?;
            }
        }
    }

    // Reject descendant-or-self (`//`) paths per DFDL §18.4.
    if has_descendant_axis {
        return Err(DFDLError::sde_static(
            crate::SdeKind::ExpressionSyntax,
            "Schema Definition Error: Descendant axis '//' is not supported in DFDL expressions.",
        ));
    }

    Ok(InfosetPath::from_steps(steps, is_absolute))
}

/// Lowers a Pest `Rule::path` pair into an `ExprAst::Path` node.
///
/// # Arguments
///
/// * `pair` - Pest parse pair matching `Rule::path`.
///
/// # Returns
///
/// `ExprAst::Path` wrapping the parsed `InfosetPath`.
///
/// # Errors
///
/// Propagates any `ExpressionError` or `SchemaDefinition` returned by `parse_path_from_pair`.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
pub(super) fn build_path(pair: pest::iterators::Pair<Rule>, depth: usize) -> DFDLResult<ExprAst> {
    let path = parse_path_from_pair_at(pair, depth)?;
    Ok(ExprAst::Path(path))
}

