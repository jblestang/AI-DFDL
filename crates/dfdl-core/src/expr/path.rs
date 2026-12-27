//! XPath/DFDL path types (`PathAxis`, `StepTarget`, `PathStep`, `InfosetPath`).
//!
//! Hosted inside `expr` so `expr::ast::ExprAst` and `PathStep::predicate_ast` live in the same
//! module layer, keeping `crate::types` a pure re-export facade with no `types <-> expr` cycle.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::error::{DFDLError, DFDLResult};
use dfdl_types::types::*;

/// Path navigation axis for an XPath / DFDL path step.
///
/// DFDL restricts path expressions to downward child steps, upward parent steps, and
/// self-context references; downward wildcard axes such as `descendant-or-self` (`//`)
/// are prohibited by the DFDL expression subset.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PathAxis {
    /// Default child axis (`child::` or bare element name).
    #[default]
    Child,
    /// Parent axis (`parent::` or `..` / `..(name)`).
    Parent,
    /// Self axis (`self::` or `.` / `.(name)`).
    SelfAxis,
}

/// Target node test in a DFDL / XPath path step.
///
/// Captures the syntactic form of the step target (unprefixed name, prefixed QName,
/// Clark-notated `{uri}local`, wildcard `*`, current node `.`, or parent node `..`)
/// without eagerly resolving XML prefixes against a namespace scope.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/)
#[derive(Debug, Clone, Eq)]
pub enum StepTarget {
    /// Unprefixed element name (for example `item`), resolved according to `UnqualifiedPathStepPolicy`.
    Unprefixed(String),
    /// Prefixed element name (for example `ex:item`).
    Prefixed {
        /// Lexical element namespace prefix (for example `"ex"`).
        prefix: String,
        /// Element local name (for example `"item"`).
        local: String,
        /// Full raw target string `prefix:local` preserved for canonical formatting.
        raw: String,
    },
    /// Clark-notated element name (for example `{urn:test}item`) carrying an explicit namespace URI.
    Clark {
        /// Target namespace URI inside `{...}`.
        uri: String,
        /// Target local name following `}`.
        local: String,
        /// Full raw target string `{uri}local` preserved for canonical formatting.
        raw: String,
    },
    /// Shared compiled/infoset `QName` step avoiding per-step `String` allocations (`Arc` clone).
    QName(QName),
    /// Wildcard step (`*`) matching any child element regardless of name.
    Wildcard,
    /// Current element self-reference (`.`).
    SelfNode,
    /// Parent element reference (`..`).
    ParentNode,
}

/// Structural equality on `StepTarget` with cross-representation matching for `StepTarget::QName`.
///
/// Allows compiled `StepTarget::QName` steps to compare equal symmetrically against
/// `StepTarget::Unprefixed` (when `namespace` is `None`) and `StepTarget::Clark` (when
/// `namespace` URI and `local_name` match). `StepTarget::Prefixed` is intentionally not
/// equated with `StepTarget::QName` because lexical prefix equality alone is insufficient
/// without in-scope namespace resolution.
impl PartialEq for StepTarget {
    /// Returns `true` when both step targets represent the same syntactic or expanded node test.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unprefixed(a), Self::Unprefixed(b)) => a == b,
            (Self::QName(a), Self::QName(b)) => a == b,
            // Match unnamespaced `QName` symmetrically with `Unprefixed`.
            (Self::QName(q), Self::Unprefixed(s)) | (Self::Unprefixed(s), Self::QName(q)) => {
                q.namespace.is_none() && q.local_name == *s
            }
            // Match namespaced `QName` symmetrically with explicit Clark `{uri}local`.
            (Self::QName(q), Self::Clark { uri, local, .. })
            | (Self::Clark { uri, local, .. }, Self::QName(q)) => {
                q.namespace.as_deref() == Some(uri.as_str()) && q.local_name == *local
            }
            (
                Self::Prefixed {
                    prefix: p1,
                    local: l1,
                    raw: r1,
                },
                Self::Prefixed {
                    prefix: p2,
                    local: l2,
                    raw: r2,
                },
            ) => p1 == p2 && l1 == l2 && r1 == r2,
            (
                Self::Clark {
                    uri: u1,
                    local: l1,
                    raw: r1,
                },
                Self::Clark {
                    uri: u2,
                    local: l2,
                    raw: r2,
                },
            ) => u1 == u2 && l1 == l2 && r1 == r2,
            (Self::Wildcard, Self::Wildcard)
            | (Self::SelfNode, Self::SelfNode)
            | (Self::ParentNode, Self::ParentNode) => true,
            _ => false,
        }
    }
}

impl StepTarget {
    /// Parses a raw step target string (optionally preceded by an axis prefix) into a structured `StepTarget`.
    ///
    /// Strips any leading `child::`, `parent::`, or `self::` axis specifier before classifying
    /// wildcards, self/parent dots, Clark notation, prefixed QNames, or unprefixed names.
    ///
    /// # Arguments
    ///
    /// * `s` - Raw target segment (without `[predicate]` brackets).
    ///
    /// # Returns
    ///
    /// A classified `StepTarget`. Malformed inputs (such as unclosed `{` or `::` colons) fall
    /// back safely to `StepTarget::Unprefixed`.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        // Remove explicit XPath axis prefix if the caller passed one without separating it first.
        let stripped = s
            .strip_prefix("child::")
            .or_else(|| s.strip_prefix("parent::"))
            .or_else(|| s.strip_prefix("self::"))
            .unwrap_or(s);
        if stripped == "*" {
            Self::Wildcard
        } else if stripped == "." {
            Self::SelfNode
        } else if stripped == ".." {
            Self::ParentNode
        } else if stripped.starts_with('{') {
            // Clark notation `{uri}local`: check closing brace before splitting so URIs containing `:` are preserved.
            if let Some(end) = stripped.find('}') {
                Self::Clark {
                    uri: alloc::string::ToString::to_string(&stripped[1..end]),
                    local: alloc::string::ToString::to_string(&stripped[end.saturating_add(1)..]),
                    raw: alloc::string::ToString::to_string(stripped),
                }
            } else {
                // Unclosed `{`: fall back to unprefixed literal rather than failing.
                Self::Unprefixed(alloc::string::ToString::to_string(stripped))
            }
        } else if let Some((pfx, loc)) = stripped.split_once(':') {
            // Guard against empty prefixes, `::` axis remnants, or dot-prefixed tokens like `.:foo`.
            if !pfx.is_empty() && !loc.starts_with(':') && pfx != "." && pfx != ".." {
                Self::Prefixed {
                    prefix: alloc::string::ToString::to_string(pfx),
                    local: alloc::string::ToString::to_string(loc),
                    raw: alloc::string::ToString::to_string(stripped),
                }
            } else {
                Self::Unprefixed(alloc::string::ToString::to_string(stripped))
            }
        } else {
            Self::Unprefixed(alloc::string::ToString::to_string(stripped))
        }
    }
}

/// A structured step in an `InfosetPath`.
///
/// Combines a navigation `PathAxis`, a `StepTarget` node test, an optional 1-based static
/// integer index predicate (e.g., `[1]`), an optional dynamic predicate expression string,
/// and an optional pre-parsed predicate `ExprAst` cache.
///
/// # Normative References
///
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
/// - [XPath 2.0](https://www.w3.org/TR/xpath20/)
#[derive(Debug, Clone)]
pub struct PathStep {
    /// Navigation axis (`Child`, `Parent`, or `SelfAxis`).
    pub axis: PathAxis,
    /// Target node test (`Unprefixed`, `Prefixed`, `Clark`, `Wildcard`, `SelfNode`, or `ParentNode`).
    pub target: StepTarget,
    /// Optional 1-based array occurrence index when the predicate is a static integer literal (e.g., `[1]`).
    pub index_predicate: Option<usize>,
    /// Optional raw predicate expression string when present (excluding outer `[` and `]`).
    pub predicate_expr: Option<String>,
    /// Pre-parsed predicate AST populated by `crate::expr::parser::parse_path` to avoid runtime re-parsing.
    ///
    /// Excluded from `PartialEq` because it is a derived cache of `predicate_expr`.
    pub predicate_ast: Option<alloc::boxed::Box<crate::expr::ast::ExprAst>>,
}

/// Structural equality on `PathStep`, ignoring the derived `predicate_ast` cache.
impl PartialEq for PathStep {
    /// Compares `axis`, `target`, `index_predicate`, and `predicate_expr`.
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.axis == other.axis
            && self.target == other.target
            && self.index_predicate == other.index_predicate
            && self.predicate_expr == other.predicate_expr
    }
}

/// Marks `PathStep` as a total equivalence relation; reflexivity holds because `PartialEq` ignores `predicate_ast`.
impl Eq for PathStep {}

impl PathStep {
    /// Creates a new `PathStep` with the specified axis, target, index predicate, and expression predicate.
    ///
    /// Initializes `predicate_ast` to `None`; callers needing pre-compiled dynamic predicates
    /// should construct steps via `crate::expr::parser::parse_path`.
    ///
    /// # Arguments
    ///
    /// * `axis` - Step navigation axis.
    /// * `target` - Structured step target.
    /// * `index_predicate` - Optional 1-based integer index predicate.
    /// * `predicate_expr` - Optional raw predicate expression text.
    #[inline]
    #[must_use]
    pub fn new(
        axis: PathAxis,
        target: StepTarget,
        index_predicate: Option<usize>,
        predicate_expr: Option<String>,
    ) -> Self {
        Self {
            axis,
            target,
            index_predicate,
            predicate_expr,
            predicate_ast: None,
        }
    }

    /// Creates a new child-axis `PathStep` from a target name string without predicates.
    ///
    /// # Arguments
    ///
    /// * `name` - Raw target name (unprefixed, `prefix:local`, `{uri}local`, `*`, `.`, or `..`).
    ///
    /// # Returns
    ///
    /// A `PathStep` on `PathAxis::Child` with no index or expression predicates.
    #[inline]
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        let name_str = name.into();
        let target = StepTarget::parse(&name_str);
        Self {
            axis: PathAxis::Child,
            target,
            index_predicate: None,
            predicate_expr: None,
            predicate_ast: None,
        }
    }

    /// Returns the raw target token as a string slice (e.g., `"root"`, `"ex:item"`, `"*"`, `"."`, `".."`).
    ///
    /// Excludes any axis prefix or `[...]` predicate suffix.
    ///
    /// # Returns
    ///
    /// Borrowed `&str` slice corresponding to the full target token.
    #[inline]
    #[must_use]
    pub fn raw_target(&self) -> &str {
        match &self.target {
            StepTarget::Unprefixed(s) => s.as_str(),
            StepTarget::Prefixed { raw, .. } => raw.as_str(),
            StepTarget::Clark { raw, .. } => raw.as_str(),
            StepTarget::QName(q) => q.clark_or_local(),
            StepTarget::Wildcard => "*",
            StepTarget::SelfNode => ".",
            StepTarget::ParentNode => "..",
        }
    }

    /// Returns the local element name without any prefix or namespace (e.g., `"item"` from `"ex:item"` or `"{uri}item"`).
    ///
    /// # Returns
    ///
    /// Local name slice, or `"*"`, `"."`, or `".."` for wildcard/self/parent node tests.
    #[inline]
    #[must_use]
    pub fn local_name(&self) -> &str {
        match &self.target {
            StepTarget::Unprefixed(s) => s.as_str(),
            StepTarget::Prefixed { local, .. } => local.as_str(),
            StepTarget::Clark { local, .. } => local.as_str(),
            StepTarget::QName(q) => q.local_name.as_str(),
            StepTarget::Wildcard => "*",
            StepTarget::SelfNode => ".",
            StepTarget::ParentNode => "..",
        }
    }

    /// Returns the lexical namespace prefix if the target is `StepTarget::Prefixed` (e.g., `Some("ex")` from `"ex:item"`).
    ///
    /// # Returns
    ///
    /// `Some(prefix)` for `StepTarget::Prefixed`, or `None` for all other variants.
    #[inline]
    #[must_use]
    pub fn prefix(&self) -> Option<&str> {
        match &self.target {
            StepTarget::Prefixed { prefix, .. } => Some(prefix.as_str()),
            _ => None,
        }
    }

    /// Returns the Clark namespace URI if the target carries an explicit namespace URI.
    ///
    /// # Returns
    ///
    /// `Some(uri)` for `StepTarget::Clark` or namespaced `StepTarget::QName`, or `None` otherwise.
    #[inline]
    #[must_use]
    pub fn clark_uri(&self) -> Option<&str> {
        match &self.target {
            StepTarget::Clark { uri, .. } => Some(uri.as_str()),
            StepTarget::QName(q) => q.namespace.as_deref(),
            _ => None,
        }
    }

    /// Returns `true` if this step navigates to the parent Infoset node (`PathAxis::Parent` or `StepTarget::ParentNode`).
    ///
    /// Checks both `axis` and `target` so hand-constructed `StepTarget::ParentNode` steps are
    /// recognized even if paired with default `PathAxis::Child`.
    #[inline]
    #[must_use]
    pub fn is_parent(&self) -> bool {
        self.axis == PathAxis::Parent || self.target == StepTarget::ParentNode
    }

    /// Returns `true` if this step refers to the current Infoset node (`PathAxis::SelfAxis` or `StepTarget::SelfNode`).
    ///
    /// Checks both `axis` and `target` so `StepTarget::SelfNode` steps are recognized
    /// regardless of how the step was constructed.
    #[inline]
    #[must_use]
    pub fn is_self(&self) -> bool {
        self.axis == PathAxis::SelfAxis || self.target == StepTarget::SelfNode
    }

    /// Parses a single path segment string (such as `"item[1]"`, `".."`, `"."`, `"..(node)[1]"`, or `"parent::bar[1]"`) into a `PathStep`.
    ///
    /// Extracts a trailing `[...]` predicate if `[` precedes `]`; if the trimmed predicate
    /// parses as a `usize`, both `index_predicate` and `predicate_expr` are populated.
    /// Reversed or unpaired brackets (e.g., `"item]reversed["`) are kept as part of the
    /// step name rather than failing.
    ///
    /// # Arguments
    ///
    /// * `seg` - Single `/`-delimited segment string.
    ///
    /// # Returns
    ///
    /// Structured `PathStep` with `predicate_ast: None`.
    pub fn from_segment(seg: &str) -> Self {
        // Split optional `[predicate]` suffix only when `[` appears strictly before `]`.
        let (raw_step, pred_expr, index_pred) =
            if let (Some(b_open), Some(b_close)) = (seg.find('['), seg.rfind(']')) {
                if b_open < b_close {
                    let s_head = &seg[..b_open];
                    let s_pred = &seg[b_open.saturating_add(1)..b_close];
                    let trimmed = s_pred.trim();
                    let idx = trimmed.parse::<usize>().ok();
                    (
                        s_head,
                        Some(alloc::string::ToString::to_string(trimmed)),
                        idx,
                    )
                } else {
                    (seg, None, None)
                }
            } else {
                (seg, None, None)
            };

        // Classify axis shorthand (`..`, `..(target)`, `.`, `.(target)`), explicit XPath axes,
        // wildcard `*`, or default child element step.
        if raw_step == ".." {
            Self {
                axis: PathAxis::Parent,
                target: StepTarget::ParentNode,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(inner) = raw_step.strip_prefix("..(") {
            // Canonical parent-with-target notation `..(name)`.
            let target_name = inner.strip_suffix(')').unwrap_or(inner);
            Self {
                axis: PathAxis::Parent,
                target: StepTarget::parse(target_name),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if raw_step == "." {
            Self {
                axis: PathAxis::SelfAxis,
                target: StepTarget::SelfNode,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(inner) = raw_step.strip_prefix(".(") {
            // Canonical self-with-target notation `.(name)`.
            let target_name = inner.strip_suffix(')').unwrap_or(inner);
            Self {
                axis: PathAxis::SelfAxis,
                target: StepTarget::parse(target_name),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(rest) = raw_step.strip_prefix("parent::") {
            // Explicit XPath `parent::` axis; empty or `node()` maps to `ParentNode`.
            let target = if rest.is_empty() || rest == "node()" {
                StepTarget::ParentNode
            } else {
                StepTarget::parse(rest)
            };
            Self {
                axis: PathAxis::Parent,
                target,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(rest) = raw_step.strip_prefix("self::") {
            // Explicit XPath `self::` axis; empty or `node()` maps to `SelfNode`.
            let target = if rest.is_empty() || rest == "node()" {
                StepTarget::SelfNode
            } else {
                StepTarget::parse(rest)
            };
            Self {
                axis: PathAxis::SelfAxis,
                target,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if let Some(rest) = raw_step.strip_prefix("child::") {
            // Explicit XPath `child::` axis strips the prefix and parses the node test.
            Self {
                axis: PathAxis::Child,
                target: StepTarget::parse(rest),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else if raw_step == "*" {
            Self {
                axis: PathAxis::Child,
                target: StepTarget::Wildcard,
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        } else {
            Self {
                axis: PathAxis::Child,
                target: StepTarget::parse(raw_step),
                index_predicate: index_pred,
                predicate_expr: pred_expr,
                predicate_ast: None,
            }
        }
    }

    /// Formats this step into its canonical string segment representation.
    ///
    /// Prefers `predicate_expr` over `index_predicate` if both are present so dynamic
    /// expression text is preserved verbatim. Emits shorthand `..` / `.` for bare parent/self
    /// steps, or `..(target)` / `.(target)` when a specific node test is attached.
    ///
    /// # Returns
    ///
    /// Canonical segment string (without surrounding `/` separators).
    pub fn to_segment_string(&self) -> String {
        // Render predicate bracket suffix (`predicate_expr` supersedes `index_predicate`).
        let pred_str = if let Some(ref p) = self.predicate_expr {
            alloc::format!("[{}]", p)
        } else if let Some(idx) = self.index_predicate {
            alloc::format!("[{}]", idx)
        } else {
            String::new()
        };
        let target_str = self.raw_target();
        match self.axis {
            PathAxis::Parent => {
                // Emit bare `..` for untargeted parent steps, or `..(target)` when a node test is attached.
                if target_str.is_empty() || target_str == ".." || target_str == "." {
                    alloc::format!("..{pred_str}")
                } else {
                    alloc::format!("..({target_str}){pred_str}")
                }
            }
            PathAxis::SelfAxis => {
                // Emit bare `.` for untargeted self steps, or `.(target)` when a node test is attached.
                if target_str.is_empty() || target_str == "." {
                    alloc::format!(".{pred_str}")
                } else {
                    alloc::format!(".({target_str}){pred_str}")
                }
            }
            PathAxis::Child => {
                // Child axis is implicit in canonical XPath/DFDL segment formatting.
                alloc::format!("{target_str}{pred_str}")
            }
        }
    }
}

/// Structured path navigating the DFDL Infoset tree.
///
/// Represents either an absolute path rooted at the Document Information Item (`/`) or
/// a relative path evaluated from the current context Element Information Item.
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
/// - [DFDL 1.0 §18.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570221)
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InfosetPath {
    /// Ordered sequence of path steps from root or context element.
    steps: Vec<PathStep>,
    /// `true` when anchored at the Infoset document root (`/`), `false` when relative.
    is_absolute: bool,
}

impl InfosetPath {
    /// Creates an empty absolute Infoset path representing the document root (`/`).
    ///
    /// # Returns
    ///
    /// A `const`-constructible `InfosetPath` with `is_absolute: true` and no steps.
    #[inline]
    #[must_use]
    pub const fn root() -> Self {
        Self {
            steps: Vec::new(),
            is_absolute: true,
        }
    }

    /// Creates an empty `InfosetPath` with pre-allocated step capacity.
    ///
    /// # Arguments
    ///
    /// * `capacity` - Initial step capacity reserved in the backing `Vec<PathStep>`.
    /// * `is_absolute` - `true` for root-anchored paths (`/`), `false` for relative paths.
    ///
    /// # Returns
    ///
    /// An empty `InfosetPath` capable of holding `capacity` steps before reallocating.
    #[inline]
    #[must_use]
    pub fn with_capacity(capacity: usize, is_absolute: bool) -> Self {
        Self {
            steps: Vec::with_capacity(capacity),
            is_absolute,
        }
    }

    /// Clears all steps in place while retaining the backing vector allocation and setting `is_absolute`.
    ///
    /// Enables hot-path path builders to reuse heap buffers across sibling/element traversals
    /// without repeated `Vec` allocations.
    ///
    /// # Arguments
    ///
    /// * `is_absolute` - New absoluteness flag (`true` for `/`-rooted, `false` for relative).
    #[inline]
    pub fn clear_as(&mut self, is_absolute: bool) {
        self.steps.clear();
        self.is_absolute = is_absolute;
    }

    /// Fallibly reserves capacity for at least `additional` additional steps.
    ///
    /// # Arguments
    ///
    /// * `additional` - Minimum number of extra `PathStep` elements to reserve beyond `len()`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if `Vec::try_reserve` fails under OOM.
    #[inline]
    pub fn try_reserve_steps(&mut self, additional: usize) -> DFDLResult<()> {
        self.steps.try_reserve(additional).map_err(|_| {
            DFDLError::limit(
                crate::LimitKind::OutOfMemory,
                "InfosetPath growth allocation failed",
            )
        })
    }

    /// Constructs an `InfosetPath` directly from raw segment strings and an absoluteness flag.
    ///
    /// Each segment string is parsed via `PathStep::from_segment`.
    ///
    /// # Arguments
    ///
    /// * `segments` - Ordered segment strings (e.g., `["root", "item[1]"]`).
    /// * `is_absolute` - `true` for root-anchored paths, `false` for relative paths.
    ///
    /// # Returns
    ///
    /// Newly constructed `InfosetPath` containing parsed `PathStep` entries.
    #[inline]
    #[must_use]
    pub fn from_parts(segments: Vec<String>, is_absolute: bool) -> Self {
        let steps = segments
            .iter()
            .map(|s| PathStep::from_segment(s.as_str()))
            .collect();
        Self { steps, is_absolute }
    }

    /// Constructs an `InfosetPath` directly from pre-built `PathStep` items and an absoluteness flag.
    ///
    /// # Arguments
    ///
    /// * `steps` - Structured path steps.
    /// * `is_absolute` - `true` for root-anchored paths, `false` for relative paths.
    ///
    /// # Returns
    ///
    /// Newly constructed `InfosetPath` wrapping `steps`.
    #[inline]
    #[must_use]
    pub fn from_steps(steps: Vec<PathStep>, is_absolute: bool) -> Self {
        Self { steps, is_absolute }
    }

    /// Parses a path string (e.g., `"/root/header/length"` or `"parent::ex:root/len"`) using the Pest path grammar.
    ///
    /// Delegates to `crate::expr::parser::parse_path` so dynamic predicates are pre-compiled
    /// into `PathStep::predicate_ast`. If parsing fails, falls back to an empty path while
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
    /// Propagates errors from `crate::expr::parser::parse_path`.
    pub fn try_parse(path_str: &str) -> DFDLResult<Self> {
        crate::expr::parser::parse_path(path_str)
    }

    /// Returns `true` if this path is anchored at the Infoset root (`/`).
    ///
    /// # Returns
    ///
    /// `true` for absolute paths, `false` for context-relative paths.
    #[inline]
    #[must_use]
    pub const fn is_absolute(&self) -> bool {
        self.is_absolute
    }

    /// Returns a borrowed slice of all structured `PathStep` items in order.
    ///
    /// # Returns
    ///
    /// Ordered slice `&[PathStep]` from outermost step to target step.
    #[inline]
    #[must_use]
    pub fn steps(&self) -> &[PathStep] {
        &self.steps
    }

    /// Materializes canonical segment strings for every step in the path.
    ///
    /// Allocates a `Vec<String>` using `PathStep::to_segment_string`.
    ///
    /// # Returns
    ///
    /// Owned vector of formatted segment strings in traversal order.
    #[inline]
    #[must_use]
    pub fn segments(&self) -> Vec<String> {
        self.steps.iter().map(|s| s.to_segment_string()).collect()
    }

    /// Pushes a structured `PathStep` onto the path using fallible allocation.
    ///
    /// # Arguments
    ///
    /// * `step` - Structured step to append.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if `Vec::try_reserve(1)` fails under memory pressure.
    pub fn try_push_step(&mut self, step: PathStep) -> DFDLResult<()> {
        // Reserve fallibly before pushing to prevent OOM aborts on deeply nested paths.
        self.steps.try_reserve(1).map_err(|_| {
            DFDLError::limit(
                crate::LimitKind::OutOfMemory,
                "InfosetPath growth allocation failed",
            )
        })?;
        self.steps.push(step);
        Ok(())
    }

    /// Pushes a segment onto the path using fallible allocation, stripping any QName prefix while preserving Clark notation and predicates.
    ///
    /// Used when constructing normalized Infoset paths where lexical prefixes (`pfx:item[1]`)
    /// should reduce to `item[1]`, while explicit Clark URIs (`{http://...}elem[2]`) remain intact.
    ///
    /// # Arguments
    ///
    /// * `segment` - Raw segment string, optionally including a QName prefix and/or `[...]` predicate.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if backing storage growth fails.
    pub fn try_push(&mut self, segment: &str) -> DFDLResult<()> {
        /// Strips any `prefix:` from a QName while leaving `{uri}local` Clark notation untouched.
        fn strip_qname_prefix(name_slice: &str) -> &str {
            if name_slice.starts_with('{') && name_slice.contains('}') {
                name_slice
            } else {
                name_slice.split(':').next_back().unwrap_or(name_slice)
            }
        }
        // Only treat `[...]` as a predicate when `[` strictly precedes `]`, leaving reversed brackets intact.
        let clean = if let (Some(open), Some(close)) = (segment.find('['), segment.rfind(']')) {
            if open < close {
                let raw_name = segment.get(..open).unwrap_or("");
                let pred_part = segment.get(open..=close).unwrap_or("");
                alloc::format!("{}{}", strip_qname_prefix(raw_name), pred_part)
            } else {
                alloc::string::ToString::to_string(strip_qname_prefix(segment))
            }
        } else {
            alloc::string::ToString::to_string(strip_qname_prefix(segment))
        };
        let step = PathStep::from_segment(&clean);
        self.try_push_step(step)
    }

    /// Pushes a segment verbatim onto the path using fallible allocation, preserving any QName prefix.
    ///
    /// # Arguments
    ///
    /// * `segment` - Raw segment string parsed directly via `PathStep::from_segment`.
    ///
    /// # Errors
    ///
    /// Returns `DFDLErrorKind::ImplementationLimit` if backing storage growth fails.
    pub fn try_push_raw(&mut self, segment: &str) -> DFDLResult<()> {
        let step = PathStep::from_segment(segment);
        self.try_push_step(step)
    }

    /// Pops and returns the last structured step from the path, or `None` if empty.
    ///
    /// # Returns
    ///
    /// Removed trailing `PathStep`, or `None` if `self` has no steps.
    #[inline]
    pub fn pop(&mut self) -> Option<PathStep> {
        self.steps.pop()
    }

    /// Truncates the path in place to at most `len` steps.
    ///
    /// Used when unwinding scope stacks back to a saved path depth checkpoint.
    ///
    /// # Arguments
    ///
    /// * `len` - Maximum number of leading steps to retain.
    #[inline]
    pub fn truncate(&mut self, len: usize) {
        self.steps.truncate(len);
    }

    /// Pops and returns the last structured step from the path, or `None` if empty.
    ///
    /// Equivalent to `InfosetPath::pop`, provided for symmetry with `try_push_step` / `last_step`.
    ///
    /// # Returns
    ///
    /// Removed trailing `PathStep`, or `None` if empty.
    pub fn pop_step(&mut self) -> Option<PathStep> {
        self.steps.pop()
    }

    /// Returns a reference to the final `PathStep` in the path, or `None` if empty.
    ///
    /// # Returns
    ///
    /// `Some(&PathStep)` for non-empty paths, or `None` when empty.
    #[inline]
    #[must_use]
    pub fn last_step(&self) -> Option<&PathStep> {
        self.steps.last()
    }

    /// Returns `true` if this path resolves strictly to the current context node itself
    /// (empty path, or a single bare `.` / `self::node()` step with no predicate or node test).
    ///
    /// Rejects indexed or filtered self steps (such as `.[1]`) and typed self node tests
    /// (such as `self::foo`) so fast-path optimizations like `BoundExprOp::SelfEqLiteral`
    /// never bypass predicate validation or SDE checks.
    ///
    /// # Returns
    ///
    /// `true` when `steps` is empty or consists solely of an unqualified, unpredicated self step.
    #[inline]
    #[must_use]
    pub fn is_self_only(&self) -> bool {
        self.steps.is_empty()
            || (self.steps.len() == 1
                && self.steps.first().is_some_and(|s| {
                    s.is_self()
                        && matches!(s.target, StepTarget::SelfNode)
                        && s.index_predicate.is_none()
                        && s.predicate_expr.is_none()
                        && s.predicate_ast.is_none()
                }))
    }

    /// Returns a cloned path with its final step removed, or `None` if already empty/root.
    ///
    /// # Returns
    ///
    /// `Some(parent)` when at least one step exists; `None` when `steps` is empty.
    #[must_use]
    pub fn parent_path(&self) -> Option<Self> {
        if self.steps.is_empty() {
            None
        } else {
            let mut p = self.clone();
            p.pop_step();
            Some(p)
        }
    }

    /// Normalizes this relative or absolute path against a `base` path using structured steps.
    ///
    /// Absolute paths discard `base` and start from `InfosetPath::root()`. Relative paths
    /// clone `base` and fold each step:
    /// - `self` steps (`.`) are skipped as no-ops.
    /// - `parent` steps (`..`) pop the last step if non-empty (clamping safely at root/empty).
    /// - Child steps are appended in order.
    ///
    /// # Arguments
    ///
    /// * `base` - Context base path used when `self.is_absolute` is `false`.
    ///
    /// # Returns
    ///
    /// Normalized `InfosetPath` with redundant `.` and resolved `..` steps folded.
    /// Fallibly normalizes this relative or absolute path against a `base` path,
    /// propagating allocation failures instead of silently dropping path steps.
    pub fn try_normalized_against(&self, base: &InfosetPath) -> DFDLResult<Self> {
        // Absolute paths ignore `base`; relative paths extend a clone of `base`.
        let mut norm = if self.is_absolute {
            Self::root()
        } else {
            base.clone()
        };
        for step in &self.steps {
            if step.is_self() {
                // `self::QName` only matches if the current step's local name matches.
                if step.target != StepTarget::SelfNode {
                    if let Some(last) = norm.steps.last() {
                        if last.local_name() != step.local_name() {
                            norm.try_push_step(step.clone())?;
                            continue;
                        }
                    } else {
                        norm.try_push_step(step.clone())?;
                        continue;
                    }
                }
                continue;
            } else if step.is_parent() {
                if !norm.steps.is_empty() {
                    let _ = norm.pop_step();
                    // `parent::QName` must match the new top step name if specified.
                    if step.target != StepTarget::ParentNode {
                        if let Some(last) = norm.steps.last() {
                            if last.local_name() != step.local_name() {
                                norm.try_push_step(step.clone())?;
                            }
                        } else {
                            norm.try_push_step(step.clone())?;
                        }
                    }
                } else {
                    // Stepping above root must not silently clamp to root.
                    norm.try_push_step(step.clone())?;
                }
            } else {
                norm.try_push_step(step.clone())?;
            }
        }
        Ok(norm)
    }

    /// Infallible compatibility wrapper around [`Self::try_normalized_against`].
    ///
    /// Prefer [`Self::try_normalized_against`] in runtime and compiler paths so
    /// allocation failures propagate as `ImplementationLimit(OutOfMemory)`.
    #[must_use]
    pub fn normalized_against(&self, base: &InfosetPath) -> Self {
        self.try_normalized_against(base)
            .unwrap_or_else(|_| Self::root())
    }
}

/// Formats `InfosetPath` in slash-delimited notation (`/` for root, `/a/b` for absolute, `a/b` for relative).
impl fmt::Display for InfosetPath {
    /// Writes the formatted path string to `f`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_absolute {
            // Empty absolute path represents the root document itself (`/`).
            if self.steps.is_empty() {
                write!(f, "/")
            } else {
                for step in &self.steps {
                    write!(f, "/{}", step.to_segment_string())?;
                }
                Ok(())
            }
        } else {
            // Relative path joins segments with `/` and omits any leading slash (empty => `""`).
            for (i, step) in self.steps.iter().enumerate() {
                if i > 0 {
                    write!(f, "/")?;
                }
                write!(f, "{}", step.to_segment_string())?;
            }
            Ok(())
        }
    }
}

/// Resolves the namespace URI associated with a [`PathStep`] against lexical bindings.
#[must_use]
pub fn resolve_step_ns<'a>(
    step: &'a PathStep,
    ns: &'a [(alloc::string::String, alloc::string::String)],
) -> Option<&'a str> {
    match &step.target {
        StepTarget::Clark { uri, .. } => Some(uri.as_str()),
        StepTarget::QName(q) => match q.namespace.as_deref() {
            Some(uri) => Some(uri),
            None => ns
                .iter()
                .rev()
                .find(|(p, _)| p.is_empty())
                .map(|(_, u)| u.as_str()),
        },
        StepTarget::Prefixed { prefix, .. } => ns
            .iter()
            .rev()
            .find(|(p, _)| p == prefix)
            .map(|(_, u)| u.as_str()),
        StepTarget::Unprefixed(_) => ns
            .iter()
            .rev()
            .find(|(p, _)| p.is_empty())
            .map(|(_, u)| u.as_str()),
        _ => None,
    }
}

/// Compares two normalized [`PathStep`]s for node and occurrence equivalence.
#[must_use]
pub fn steps_match_node(
    a: &PathStep,
    b: &PathStep,
    ns: &[(alloc::string::String, alloc::string::String)],
    is_last_norm: bool,
    occurs_index: usize,
) -> bool {
    let a_local = a.local_name();
    let b_local = b.local_name();
    if a_local.is_empty() || a_local != b_local {
        return false;
    }
    if let (Some(ans), Some(bns)) = (resolve_step_ns(a, ns), resolve_step_ns(b, ns)) {
        if ans != bns {
            return false;
        }
    }
    if is_last_norm {
        if a.predicate_expr.is_some() {
            return false;
        }
        if let Some(ni) = a.index_predicate {
            let ci = b.index_predicate.unwrap_or_else(|| occurs_index.max(1));
            if ni != ci {
                return false;
            }
        }
        true
    } else {
        match (a.index_predicate, b.index_predicate) {
            (Some(ai), Some(bi)) => ai == bi,
            (Some(ai), None) => ai == 1,
            (None, Some(bi)) => bi <= 1,
            (None, None) => true,
        }
    }
}

/// Checks whether normalized path `norm` refers to the same element instance as `curr`.
#[must_use]
pub fn paths_refer_to_same_node_with_ns(
    norm: &InfosetPath,
    curr: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    occurs_index: usize,
) -> bool {
    let n_steps = norm.steps();
    let c_steps = curr.steps();
    if n_steps.is_empty() || n_steps.len() != c_steps.len() {
        return false;
    }
    let last_idx = n_steps.len().saturating_sub(1);
    n_steps
        .iter()
        .zip(c_steps.iter())
        .enumerate()
        .all(|(i, (a, b))| steps_match_node(a, b, in_scope_namespaces, i == last_idx, occurs_index))
}

/// Checks whether an axis step's namespace mismatches `curr_step`'s resolved namespace.
#[must_use]
pub fn axis_step_ns_mismatch_with_ns(
    expected_step: &PathStep,
    curr_step: &PathStep,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> bool {
    match (
        &expected_step.target,
        resolve_step_ns(curr_step, in_scope_namespaces),
    ) {
        (StepTarget::Clark { uri, .. }, Some(cu)) => uri.as_str() != cu,
        (StepTarget::Clark { .. }, None) => true,
        (StepTarget::QName(q), Some(cu)) if q.namespace.is_some() => {
            q.namespace.as_deref() != Some(cu)
        }
        (StepTarget::QName(q), None) if q.namespace.is_some() => true,
        (StepTarget::Prefixed { prefix, .. }, curr_ns) => {
            let exp_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p == prefix)
                .map(|(_, u)| u.as_str());
            exp_ns.is_some() && exp_ns != curr_ns
        }
        (StepTarget::Unprefixed(_), Some(cu)) | (StepTarget::QName(_), Some(cu)) => {
            let def_ns = in_scope_namespaces
                .iter()
                .rev()
                .find(|(p, _)| p.is_empty())
                .map(|(_, u)| u.as_str());
            match unqualified_path_step_policy {
                UnqualifiedPathStepPolicy::PreferDefaultNamespace => {
                    def_ns.is_some_and(|du| du != cu)
                }
                UnqualifiedPathStepPolicy::DefaultNamespace => def_ns != Some(cu),
                UnqualifiedPathStepPolicy::NoNamespace => true,
                _ => true,
            }
        }
        (StepTarget::Unprefixed(_), None) | (StepTarget::QName(_), None) => {
            unqualified_path_step_policy == UnqualifiedPathStepPolicy::DefaultNamespace
                && in_scope_namespaces
                    .iter()
                    .rev()
                    .any(|(p, u)| p.is_empty() && !u.is_empty())
        }
        _ => false,
    }
}

/// Validates and applies a `self::` or `parent::` axis step against `norm`.
pub fn normalize_axis_step(
    path: &InfosetPath,
    step: &PathStep,
    norm: &mut InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<()> {
    if step.index_predicate.is_some() || step.predicate_expr.is_some() {
        let msg = alloc::format!(
            "Schema Definition Error: Indexing is only allowed on arrays. Invalid index expression '{}'",
            step.to_segment_string()
        );
        return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
    }
    if step.is_parent() {
        if norm.steps().len() <= 1 {
            let msg = alloc::format!(
                "Schema Definition Error: Relative path step '..' navigates past root element in path '{}'",
                path
            );
            return Err(DFDLError::sde(crate::SdeKind::PastRootNavigation, &msg)
                .with_code(crate::error::DFDLErrorCode::PastRootNavigation));
        }
        norm.pop();
    }
    let clean_expected = step.local_name();
    if clean_expected != "." && clean_expected != ".." && !clean_expected.is_empty() {
        let curr_step = norm.last_step();
        let clean_curr_head = curr_step.map(|s| s.local_name()).unwrap_or("");
        let ns_mismatch = curr_step.is_some_and(|cs| {
            (!step.is_self() || !clean_curr_head.is_empty())
                && axis_step_ns_mismatch_with_ns(
                    step,
                    cs,
                    in_scope_namespaces,
                    unqualified_path_step_policy,
                )
        });
        let name_mismatch = if step.is_self() {
            !clean_curr_head.is_empty() && clean_curr_head != clean_expected
        } else {
            clean_curr_head != clean_expected
        };
        if name_mismatch || ns_mismatch {
            let axis_kind = if step.is_self() { "self" } else { "parent" };
            let noun = if step.is_self() { "current" } else { "parent" };
            let msg = alloc::format!(
                "Schema Definition Error: {}::{} does not match {} element '{}'",
                axis_kind,
                step.raw_target(),
                noun,
                clean_curr_head
            );
            return Err(DFDLError::sde(crate::SdeKind::ExpressionSyntax, &msg));
        }
    }
    Ok(())
}

/// Normalizes a predicate-free [`InfosetPath`] against `current_path`.
pub fn normalize_plain_infoset_path(
    path: &InfosetPath,
    current_path: &InfosetPath,
    in_scope_namespaces: &[(alloc::string::String, alloc::string::String)],
    unqualified_path_step_policy: UnqualifiedPathStepPolicy,
) -> DFDLResult<InfosetPath> {
    let mut norm = if path.is_absolute() {
        InfosetPath::root()
    } else {
        current_path.clone()
    };
    for step in path.steps() {
        if step.is_self() || step.is_parent() {
            normalize_axis_step(
                path,
                step,
                &mut norm,
                in_scope_namespaces,
                unqualified_path_step_policy,
            )?;
        } else {
            if step.index_predicate.is_some() || step.predicate_expr.is_some() {
                return Err(DFDLError::sde_static(
                    crate::SdeKind::ExpressionSyntax,
                    "Predicated path step requires full expression evaluation",
                ));
            }
            norm.try_push_step(step.clone())?;
        }
    }
    Ok(norm)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    /// Verifies `InfosetPath::root`, `try_push`, `pop`, and slash-delimited `Display` formatting.
    #[test]
    fn test_infoset_path() {
        // Arrange: start from root path `/`.
        let mut path = InfosetPath::root();
        assert_eq!(path.to_string(), "/");

        // Act: push two child steps and verify formatted path.
        path.try_push("root").unwrap();
        path.try_push("header").unwrap();
        assert_eq!(path.to_string(), "/root/header");

        // Assert: popping returns `"header"` and leaves `"/root"`.
        assert_eq!(path.pop().as_ref().map(|s| s.raw_target()), Some("header"));
        assert_eq!(path.to_string(), "/root");
    }

    /// Verifies `Namespace`, `QName` parsing, `SourceLocation`, `InfosetPath` predicates/fallbacks, and checked offset math.
    #[test]
    fn test_types_extended_coverage() {
        // Namespace `as_str` accessor returns the original URI slice.
        let ns = Namespace::new("urn:test");
        assert_eq!(ns.as_str(), "urn:test");

        // QName `parse_element_name` splits `pfx:elem` and preserves unprefixed names.
        let qn_prefixed = QName::parse_element_name("pfx:elem");
        assert_eq!(qn_prefixed.local_name, "elem");
        assert_eq!(qn_prefixed.prefix.as_deref(), Some("pfx"));
        assert_eq!(qn_prefixed.prefixed_name(), "pfx:elem");

        let qn_noprefix = QName::parse_element_name("elemOnly");
        assert_eq!(qn_noprefix.prefix, None);
        assert_eq!(qn_noprefix.prefixed_name(), "elemOnly");

        // SourceLocation records 0-based byte offset and optional 1-based line/column.
        let loc = SourceLocation::at_offset(42).with_line_col(10, 5);
        assert_eq!(loc.byte_offset, 42);
        assert_eq!(loc.line, Some(10));
        assert_eq!(loc.column, Some(5));

        // InfosetPath root absoluteness and Display formatting.
        let root_path = InfosetPath::root();
        assert!(root_path.is_absolute());
        assert_eq!(alloc::format!("{}", root_path), "/");

        // Relative path construction and `try_push` prefix stripping vs `try_push_raw` retention.
        let mut path = InfosetPath::from_parts(alloc::vec!["root".into()], false);
        assert!(!path.is_absolute());
        assert_eq!(&path.segments()[..], &["root"]);

        // `try_push` strips `pfx:` while preserving `[1]` index predicate.
        path.try_push("pfx:item[1]").unwrap();
        assert_eq!(path.segments()[1], "item[1]");

        // Reversed brackets `]reversed[` are not treated as predicates, only prefix is stripped.
        path.try_push("pfx:item]reversed[").unwrap();
        assert_eq!(path.segments()[2], "item]reversed[");

        // `try_push_raw` retains the `raw:` prefix verbatim.
        path.try_push_raw("raw:segment").unwrap();
        assert_eq!(path.segments()[3], "raw:segment");
        assert_eq!(
            alloc::format!("{}", path),
            "root/item[1]/item]reversed[/raw:segment"
        );

        let popped = path.pop();
        assert_eq!(popped.as_ref().map(|s| s.raw_target()), Some("raw:segment"));

        // InfosetPath `parse` uses Pest grammar and preserves leading-slash absoluteness on fallback.
        let parsed = InfosetPath::parse("/root/header");
        assert!(parsed.is_absolute());
        let bad_parsed = InfosetPath::parse("/[invalid]]path");
        assert!(bad_parsed.is_absolute());
        let rel_bad = InfosetPath::parse("[invalid]]rel");
        assert!(!rel_bad.is_absolute());

        // Policy enum variants are distinct.
        let p1 = UnqualifiedPathStepPolicy::DefaultNamespace;
        let p2 = UnqualifiedPathStepPolicy::PreferDefaultNamespace;
        assert_ne!(p1, p2);

        // BitOffset checked arithmetic including underflow and `usize::MAX` overflow.
        let bo1 = BitOffset(10);
        let bo2 = BitOffset(20);
        assert_eq!(bo1.checked_add(bo2), Some(BitOffset(30)));
        assert_eq!(bo2.checked_sub(bo1), Some(BitOffset(10)));
        assert_eq!(bo1.checked_sub(bo2), None);
        assert_eq!(BitOffset(usize::MAX).checked_add(BitOffset(1)), None);

        // ByteOffset checked arithmetic and `to_bit_offset` overflow guard at `usize::MAX`.
        let by1 = ByteOffset(5);
        let by2 = ByteOffset(15);
        assert_eq!(by1.checked_add(by2), Some(ByteOffset(20)));
        assert_eq!(by2.checked_sub(by1), Some(ByteOffset(10)));
        assert_eq!(by1.checked_sub(by2), None);
        assert_eq!(ByteOffset(usize::MAX).checked_add(ByteOffset(1)), None);
        assert_eq!(ByteOffset(usize::MAX).to_bit_offset(), None);

        // SymbolId stores its raw `u32` handle.
        let sym = SymbolId(42);
        assert_eq!(sym.0, 42);
    }

    /// Verifies structured `PathStep` construction, segment roundtripping, Clark/parent/self steps, and `InfosetPath::from_steps`.
    #[test]
    fn test_path_step_structured_and_infoset_path() {
        // Arrange: construct a prefixed child step with 1-based index `[2]`.
        let step = PathStep::new(
            PathAxis::Child,
            StepTarget::Prefixed {
                prefix: "ns".into(),
                local: "field".into(),
                raw: "ns:field".into(),
            },
            Some(2),
            None,
        );
        assert_eq!(step.axis, PathAxis::Child);
        assert_eq!(step.raw_target(), "ns:field");
        assert_eq!(step.prefix(), Some("ns"));
        assert_eq!(step.local_name(), "field");
        assert_eq!(step.index_predicate, Some(2));
        assert!(!step.is_self());
        assert!(!step.is_parent());
        assert_eq!(step.to_segment_string(), "ns:field[2]");

        // Roundtrip parsing from canonical segment string `"ns:field[2]"`.
        let from_seg = PathStep::from_segment("ns:field[2]");
        assert_eq!(from_seg.raw_target(), "ns:field");
        assert_eq!(from_seg.index_predicate, Some(2));
        assert_eq!(from_seg.to_segment_string(), "ns:field[2]");

        // Clark notation target parses URI and local name separately.
        let clark_step = PathStep::from_segment("{urn:test}elem");
        assert_eq!(clark_step.clark_uri(), Some("urn:test"));
        assert_eq!(clark_step.local_name(), "elem");
        assert_eq!(clark_step.raw_target(), "{urn:test}elem");

        // Parent `..` and Self `.` shorthand steps map to their respective axes and node targets.
        let parent_step = PathStep::from_segment("..");
        assert!(parent_step.is_parent());
        assert_eq!(parent_step.axis, PathAxis::Parent);
        assert_eq!(parent_step.target, StepTarget::ParentNode);

        let self_step = PathStep::from_segment(".");
        assert!(self_step.is_self());
        assert_eq!(self_step.axis, PathAxis::SelfAxis);
        assert_eq!(self_step.target, StepTarget::SelfNode);

        // Construct an `InfosetPath` from structured steps and verify `pop_step` / `try_push_step`.
        let mut path = InfosetPath::from_steps(alloc::vec![step, parent_step], true);
        assert!(path.is_absolute());
        assert_eq!(path.steps().len(), 2);
        assert_eq!(&path.segments()[..], &["ns:field[2]", ".."]);

        let popped_step = path.pop_step();
        assert!(popped_step.is_some());
        assert!(popped_step.unwrap().is_parent());
        assert_eq!(path.steps().len(), 1);

        path.try_push_step(self_step).unwrap();
        assert_eq!(path.steps().len(), 2);
        assert!(path.steps()[1].is_self());
    }

    /// Verifies `InfosetPath` relative vs absolute `Display` formatting,
    /// Clark URI preservation in `try_push`, and axis prefixes (`child::`/`parent::`/`self::`).
    #[test]
    fn test_wave_c4b_infoset_path_display_clark_and_axis() {
        // Relative paths render empty when empty and omit leading `/` when non-empty.
        let rel_empty = InfosetPath::from_parts(alloc::vec![], false);
        assert_eq!(alloc::format!("{}", rel_empty), "");
        let rel = InfosetPath::from_parts(alloc::vec!["a".into(), "b".into()], false);
        assert_eq!(alloc::format!("{}", rel), "a/b");

        // `try_push` preserves Clark URI even when the URI contains colons (`http://...:8080/...`).
        let mut clark_path = InfosetPath::root();
        clark_path
            .try_push("{http://example.com:8080/ns}elem[2]")
            .unwrap();
        assert_eq!(
            alloc::format!("{}", clark_path),
            "/{http://example.com:8080/ns}elem[2]"
        );

        // Explicit XPath axes (`child::`, `parent::`, `self::`) resolve to the expected `PathAxis` and `StepTarget`.
        assert_eq!(
            StepTarget::parse("child::foo"),
            StepTarget::Unprefixed("foo".into())
        );
        let p_step = PathStep::from_segment("parent::bar[1]");
        assert_eq!(p_step.axis, PathAxis::Parent);
        assert_eq!(p_step.target, StepTarget::Unprefixed("bar".into()));
        assert_eq!(p_step.index_predicate, Some(1));
        let s_step = PathStep::from_segment("self::baz");
        assert_eq!(s_step.axis, PathAxis::SelfAxis);
        assert_eq!(s_step.target, StepTarget::Unprefixed("baz".into()));
    }

    /// Verifies `StepTarget::QName` equality/accessor parity and `InfosetPath::clear_as` buffer reuse.
    #[test]
    fn test_step_target_qname_and_infoset_path_reuse() {
        // Arrange: build a namespaced `QName` step and an equivalent parsed Clark step.
        let mut qn_ns = QName::with_namespace("urn:ns", "item", Some("p"));
        assert_eq!(qn_ns.clark_or_local(), "{urn:ns}item");
        let step_qname_ns = PathStep::new(
            PathAxis::Child,
            StepTarget::QName(qn_ns.clone()),
            None,
            None,
        );
        let step_clark = PathStep::new(
            PathAxis::Child,
            StepTarget::parse("{urn:ns}item"),
            None,
            None,
        );

        // Assert: `StepTarget::QName` compares equal symmetrically against `StepTarget::Clark` and exposes identical accessors.
        assert_eq!(step_qname_ns, step_clark);
        assert_eq!(step_clark, step_qname_ns);
        assert_eq!(step_qname_ns.raw_target(), "{urn:ns}item");
        assert_eq!(step_qname_ns.local_name(), "item");
        assert_eq!(step_qname_ns.clark_uri(), Some("urn:ns"));
        assert_eq!(step_qname_ns.prefix(), None);

        // Act & Assert: `set_local_name` and `set_namespace` recompute the cached `clark_name`.
        qn_ns.set_local_name("item2");
        assert_eq!(qn_ns.clark_or_local(), "{urn:ns}item2");
        qn_ns.set_namespace(None);
        assert_eq!(qn_ns.clark_or_local(), "item2");

        // Arrange & Assert: unnamespaced `StepTarget::QName` compares equal symmetrically with `StepTarget::Unprefixed`.
        let qn_local = QName::local("plain");
        let step_qname_local =
            PathStep::new(PathAxis::Child, StepTarget::QName(qn_local), None, None);
        let step_unpref = PathStep::new(
            PathAxis::Child,
            StepTarget::Unprefixed(String::from("plain")),
            None,
            None,
        );
        assert_eq!(step_qname_local, step_unpref);
        assert_eq!(step_unpref, step_qname_local);
        assert_ne!(step_qname_ns, step_qname_local);
        assert_eq!(step_qname_local.raw_target(), "plain");
        assert_eq!(step_qname_local.clark_uri(), None);

        // Arrange, Act & Assert: `clear_as` retains the backing `Vec` allocation pointer across reuse.
        let mut path = InfosetPath::with_capacity(8, true);
        path.try_push_step(step_clark).unwrap();
        path.try_push_step(step_qname_local).unwrap();
        let cap_before = path.steps().as_ptr();
        path.clear_as(false);
        assert!(!path.is_absolute());
        assert!(path.steps().is_empty());
        path.try_reserve_steps(4).unwrap();
        path.try_push_step(step_unpref).unwrap();
        assert_eq!(path.steps().as_ptr(), cap_before);
    }
}
