//! Structural operations, segment parsing, and formatting for `StepTarget`, `PathStep`, and `InfosetPath`.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::error::{DFDLError, DFDLResult};
use crate::expr::model::{InfosetPath, PathAxis, PathStep, StepTarget};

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

