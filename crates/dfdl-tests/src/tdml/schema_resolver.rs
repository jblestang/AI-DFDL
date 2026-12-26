//! External schema, `<xs:import>`/`<xs:include>`, infoset file, and TDML config/tunable resolution.
//!
//! # Architecture Role
//!
//! Within the TDML test harness (`crates/dfdl-tests/src/tdml`), this module sits
//! between `super::parser` (which deserializes `.tdml` XML documents into
//! `TdmlTestSuite` and `TdmlTestCase` values) and `super::runner` (which compiles
//! schemas, caches compiled artifacts under `SchemaCacheKey`, and runs parser,
//! unparser, and round-trip assertions).
//!
//! # Resolution Strategy and Precedence
//!
//! Schema and import lookup (`resolve_case_schema_and_dirs` and `resolve_schema_import`)
//! follows a deterministic cascade:
//! 1. Built-in IBM `GeneralPurposeFormat.xsd` embedded constant (`IBM_GENERAL_PURPOSE_FORMAT_XSD`).
//! 2. Suite-local `<tdml:defineSchema>` entries matched first by normalized path, then by
//!    multi-suffix filename stem (`schema_name_stem`).
//! 3. External filesystem lookup across previously resolved directories, `base_dir`,
//!    ancestor/repository roots (`dfdl_schemas` and `daffodil` layouts), `build.sbt`
//!    `DaffodilBinInfo`/`schema` hints (for `.bin` models), and standard resource subdirs.
//! 4. Bounded recursive fallback (`depth <= 3`, skipping hidden directories and `target/`).
//!
//! # Key Invariants
//!
//! - Loaded external files are memoized in a caller-supplied `BTreeMap` (`file_cache`)
//!   and their parent directories are appended to `resolved_dirs` so transitive relative
//!   `<xs:include>` and `<xs:import>` directives resolve against the importing file's directory.
//! - Tunable lookup inside a configuration applies rightmost-wins precedence via reverse scan.
//! - Known upstream Daffodil TDML suite defects (such as `UpstreamDelimiterEncodingMismatch`)
//!   can override compile-time delimiter encoding checks on a per-test-case basis.
//!
//! # Normative References
//!
//! - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
//! - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
//! - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
//! - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use dfdl_xml::{XmlEvent, XmlReader};

use super::parser::{read_xml_file_to_string, resolve_external_file_string};
use super::upstream_defects::{is_upstream_defect, UpstreamDefectKind};
use super::{
    SchemaCacheKey, TdmlRunner, TdmlTestCase, TdmlTestSuite, IBM_GENERAL_PURPOSE_FORMAT_XSD,
};

/// Result of resolving the primary schema for a single `TdmlTestCase`.
///
/// Returned by `resolve_case_schema_and_dirs` and consumed by the TDML test runner
/// to compile the primary schema and seed directory search context for subsequent
/// `<xs:import>` and `<xs:include>` resolution.
pub(super) struct CaseSchemaResolution {
    /// Raw XML text of the resolved primary schema, or `None` if no matching
    /// embedded schema or external `.xsd`/`.dfdl.xsd` file could be located.
    pub(super) loaded_schema_xml: Option<String>,
    /// Human-readable diagnostic identifier for the schema source (initially
    /// `suite.suite_path`, updated to the normalized external `model` path when
    /// resolved from disk).
    pub(super) schema_source_name: Option<String>,
    /// Ordered list of directories from which the suite or schema files were
    /// resolved, later searched in reverse (most-recently-resolved first) when
    /// resolving transitive `<xs:import>` and `<xs:include>` locations.
    pub(super) resolved_dirs: Vec<std::path::PathBuf>,
}

/// Effective compiler tunables, diagnostic policies, external variable bindings,
/// and defect overrides resolved for a single `TdmlTestCase`.
///
/// Constructed by `load_case_config_tunables_and_bindings` from either an inline
/// `<tdml:defineConfig>` in `TdmlTestSuite` or an external `.xml` config file,
/// combined with upstream defect flags from `is_upstream_defect`.
///
/// # Normative References
///
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) struct CaseConfig {
    /// External DFDL variable bindings `(var_name, value)` parsed from `<bind>`
    /// elements in an external `.xml` configuration file when no inline suite
    /// `<tdml:defineConfig>` entry matched.
    pub(super) file_bindings: Vec<(String, String)>,
    /// Whether signed integer types (`xs:byte`, `xs:short`, `xs:int`, `xs:long`)
    /// with `dfdl:length="1"` bit are permitted (`allowSignedIntegerLength1Bit`,
    /// defaults to `true` unless explicitly `"false"`).
    pub(super) allow_signed_len1: bool,
    /// Optional upper bound on `xs:element/@maxOccurs` parsed from `maxOccursBounds`
    /// (in occurrences; `None` when unset or non-numeric).
    pub(super) max_occurs_bounds: Option<usize>,
    /// When `true` (`requireEncodingErrorPolicyProperty="true"`), omitting
    /// `dfdl:encodingErrorPolicy` raises a Schema Definition Error (SDE).
    pub(super) require_encoding_error_policy: bool,
    /// When `true` (`requireTextBidiProperty="true"`), omitting `dfdl:textBidi`
    /// raises a Schema Definition Error (SDE).
    pub(super) require_text_bidi: bool,
    /// When `true` (`requireFloatingProperty="true"`), omitting `dfdl:floating`
    /// raises a Schema Definition Error (SDE).
    pub(super) require_floating: bool,
    /// When `true` (`requireEncodingErrorPolicyProperty="false"`), omitting
    /// `dfdl:encodingErrorPolicy` emits a Schema Definition Warning (SDW) instead of SDE.
    pub(super) warn_encoding_error_policy: bool,
    /// When `true` (`requireTextBidiProperty="false"`), omitting `dfdl:textBidi`
    /// emits a Schema Definition Warning (SDW) instead of SDE.
    pub(super) warn_text_bidi: bool,
    /// When `true` (`requireFloatingProperty="false"`), omitting `dfdl:floating`
    /// emits a Schema Definition Warning (SDW) instead of SDE.
    pub(super) warn_floating: bool,
    /// Whether Schema Definition Warnings are escalated into compilation errors
    /// (`escalateWarningsToErrors="true"`).
    pub(super) escalate_warnings: bool,
    /// Diagnostic warning identifiers listed in `suppressSchemaDefinitionWarnings`
    /// (split on whitespace or commas) that should be suppressed during compilation.
    pub(super) suppressed_warnings: Vec<String>,
    /// Whether XPath expression results may be implicitly coerced to the target
    /// property or element type (`allowExpressionResultCoercion`, defaults to `true`
    /// unless `"false"`).
    pub(super) allow_expression_result_coercion: bool,
    /// Whether `xs:dateTime` fractional seconds truncate to milliseconds (`truncateDateTimeToMillis`).
    pub(super) truncate_datetime_to_millis: bool,
    /// Policy controlling how unqualified XPath path steps match elements in
    /// namespaced schemas (`unqualifiedPathStepPolicy`, defaulting to
    /// `UnqualifiedPathStepPolicy::PreferDefaultNamespace`).
    pub(super) unqualified_path_step_policy: dfdl_core::types::UnqualifiedPathStepPolicy,
    /// Optional byte limit for `xs:hexBinary` elements parsed from
    /// `maxHexBinaryLengthInBytes` (`None` when unset or non-numeric).
    pub(super) max_hex_binary_length_in_bytes: Option<usize>,
    /// Policy governing invalid XSD simpleType facet restrictions
    /// (`invalidRestrictionPolicy`: `"error"`, `"ignore"`, or `"validate"` default).
    pub(super) invalid_restriction_policy: dfdl_schema::InvalidRestrictionPolicy,
    /// Policy controlling enforcement of missing DFDL representation properties (§10).
    pub(super) missing_property_policy: dfdl_schema::MissingPropertyPolicy,
    /// Whether compile-time delimiter encoding compatibility checks are enabled
    /// (`false` only when `delim_enc_defect` suppresses the check for a known
    /// upstream TDML suite defect).
    pub(super) check_delimiter_encoding: bool,
    /// Whether the test case matches `UpstreamDefectKind::UpstreamDelimiterEncodingMismatch`,
    /// tracked so round-trip execution knows an upstream defect workaround applied.
    pub(super) delim_enc_defect: bool,
}

impl CaseConfig {
    /// Builds a `SchemaCacheKey` capturing all schema inputs and compiler tunables
    /// that affect compilation output or emitted diagnostics.
    ///
    /// # Arguments
    ///
    /// * `schema_xml` - Resolved primary schema XML source text.
    /// * `inferred_root` - Optional root element name (in local or `{ns}local`
    ///   Clark notation) derived from `tc.root` or the test infoset.
    /// * `schema_source_name` - Optional diagnostic path/name of the schema source.
    ///
    /// # Returns
    ///
    /// A `SchemaCacheKey` suitable for looking up or inserting compiled schemas
    /// in the runner's `BTreeMap` cache.
    pub(super) fn to_cache_key(
        &self,
        schema_xml: &str,
        inferred_root: Option<&str>,
        schema_source_name: Option<&str>,
    ) -> SchemaCacheKey {
        // Mirror every compilation-affecting tunable and source identity field so
        // cases with differing warning or coercion settings never collide in cache.
        SchemaCacheKey {
            schema_xml: String::from(schema_xml),
            inferred_root: inferred_root.map(String::from),
            allow_signed_len1: self.allow_signed_len1,
            max_occurs_bounds: self.max_occurs_bounds,
            require_encoding_error_policy: self.require_encoding_error_policy,
            require_text_bidi: self.require_text_bidi,
            require_floating: self.require_floating,
            warn_encoding_error_policy: self.warn_encoding_error_policy,
            warn_text_bidi: self.warn_text_bidi,
            warn_floating: self.warn_floating,
            escalate_warnings: self.escalate_warnings,
            allow_expression_result_coercion: self.allow_expression_result_coercion,
            truncate_datetime_to_millis: self.truncate_datetime_to_millis,
            check_delimiter_encoding: self.check_delimiter_encoding,
            suppressed_warnings: self.suppressed_warnings.clone(),
            unqualified_path_step_policy: self.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: self.max_hex_binary_length_in_bytes,
            invalid_restriction_policy: self.invalid_restriction_policy,
            missing_property_policy: self.missing_property_policy,
            schema_source_name: schema_source_name.map(String::from),
        }
    }

    /// Resolves the effective external DFDL variable bindings slice `(var_name, value)`
    /// for a test case.
    ///
    /// Precedence order:
    /// 1. Inline `<tdml:defineConfig>` bindings matching `tc.config`.
    /// 2. Inline `<tdml:defineConfig>` bindings matching `suite.default_config`.
    /// 3. External `.xml` config file `<bind>` entries stored in `self.file_bindings`.
    ///
    /// # Arguments
    ///
    /// * `suite` - Parsed TDML test suite holding inline `external_variable_bindings`
    ///   and `default_config`.
    /// * `tc` - Current test case optionally specifying `tc.config`.
    ///
    /// # Returns
    ///
    /// Borrowed slice of `(variable_name, literal_value)` pairs.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub(super) fn effective_ext_bindings<'a>(
        &'a self,
        suite: &'a TdmlTestSuite,
        tc: &TdmlTestCase,
    ) -> &'a [(String, String)] {
        // First look up bindings by the test case's explicit config attribute.
        tc.config
            .as_deref()
            .and_then(|c| {
                suite
                    .external_variable_bindings
                    .iter()
                    .find(|(n, _)| n == c)
            })
            // Fall back to the suite-level defaultConfig if the case config had no inline entry.
            .or_else(|| {
                suite.default_config.as_deref().and_then(|c| {
                    suite
                        .external_variable_bindings
                        .iter()
                        .find(|(n, _)| n == c)
                })
            })
            .map(|(_, b)| b.as_slice())
            // Finally fall back to bindings loaded from an external XML config file.
            .unwrap_or(&self.file_bindings)
    }

    /// Maps a test case's TDML `validation` attribute string to `ValidationMode`.
    ///
    /// Recognizes `"limited"` as `ValidationMode::Limited`, `"full"` or `"on"`
    /// as `ValidationMode::Full`, and treats `"off"`, `None`, or any unrecognized
    /// value as `ValidationMode::Off`.
    ///
    /// # Arguments
    ///
    /// * `tc` - Test case whose `validation` field (already merged with
    ///   `suite.default_validation` during parsing) is inspected.
    ///
    /// # Returns
    ///
    /// The corresponding `dfdl_core::kernel::ValidationMode`.
    ///
    /// # Normative References
    ///
    /// - [DFDL 1.0 §9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130)
    /// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
    pub(super) fn validation_mode(tc: &TdmlTestCase) -> dfdl_core::kernel::ValidationMode {
        // Match the canonical TDML validation attribute values ("on" aliases "full").
        match tc.validation.as_deref() {
            Some("limited") => dfdl_core::kernel::ValidationMode::Limited,
            Some("full") | Some("on") => dfdl_core::kernel::ValidationMode::Full,
            _ => dfdl_core::kernel::ValidationMode::Off,
        }
    }

    /// Returns the raw custom validator SPI name when `tc.validation` is not one of the
    /// built-in TDML validation modes (`"off"`, `"limited"`, `"full"`, `"on"`), so callers
    /// fail loudly or XFail explicitly instead of silently downgrading to `Off` (`AUD-010`).
    pub(super) fn custom_validator_name(tc: &TdmlTestCase) -> Option<&str> {
        match tc.validation.as_deref() {
            None | Some("off") | Some("limited") | Some("full") | Some("on") => None,
            Some(custom) => Some(custom),
        }
    }
}

/// Extracts the normalized stem from a schema name or slash-separated path.
///
/// Strips leading `/` characters, isolates the final `/` path component, and removes
/// the first matching DFDL/XSD extension in priority order: `.dfdl.xsd`, `.xsd`,
/// or `.dfdl`. Used as a fallback identifier when matching TDML `model` or
/// `<xs:import schemaLocation="...">` references against embedded `<tdml:defineSchema>`
/// names.
///
/// # Arguments
///
/// * `raw_name` - Raw schema identifier or slash-delimited relative/classpath path.
///
/// # Returns
///
/// Borrowed slice containing the filename stem without its trailing schema suffix.
pub(super) fn schema_name_stem(raw_name: &str) -> &str {
    // Strip leading slashes and isolate the final path segment before suffix stripping.
    let clean = raw_name.trim_start_matches('/');
    let filename = clean.rsplit('/').next().unwrap_or(clean);
    // Check compound `.dfdl.xsd` before `.xsd` so only the full schema suffix is removed.
    if let Some(stem) = filename.strip_suffix(".dfdl.xsd") {
        stem
    } else if let Some(stem) = filename.strip_suffix(".xsd") {
        stem
    } else if let Some(stem) = filename.strip_suffix(".dfdl") {
        stem
    } else {
        filename
    }
}

/// Performs a depth-bounded recursive search for a file with an exact basename match.
///
/// Used as a last-resort fallback when direct candidate paths under `search_dirs`
/// do not contain a referenced external schema or import. Hidden entries (`.` prefix)
/// and Cargo `target` build directories are skipped to avoid scanning build artifacts
/// or VCS metadata.
///
/// # Arguments
///
/// * `search_root` - Directory currently being inspected.
/// * `target_name` - Exact file basename (including extension) to locate.
/// * `depth` - 0-based recursion depth; traversal halts immediately when `depth > 3`
///   (bounding exploration to 4 directory levels `0..=3`).
///
/// # Returns
///
/// `Some(PathBuf)` for the first matching file encountered, or `None` if no match
/// exists within the depth bound or `search_root` cannot be read.
fn find_named_file_recursive(
    search_root: &std::path::Path,
    target_name: &str,
    depth: usize,
) -> Option<std::path::PathBuf> {
    // Enforce hard depth ceiling so fallback searches stay bounded on large trees.
    if depth > 3 {
        return None;
    }
    if let Ok(entries) = std::fs::read_dir(search_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(file_name) = p.file_name().and_then(|n| n.to_str()) {
                // Skip hidden dotfiles/directories and Cargo `target/` artifacts.
                if file_name.starts_with('.') || file_name == "target" {
                    continue;
                }
                if p.is_dir() {
                    // Recurse into subdirectory with saturating depth increment.
                    if let Some(found) =
                        find_named_file_recursive(&p, target_name, depth.saturating_add(1))
                    {
                        return Some(found);
                    }
                } else if file_name == target_name {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Appends `dir` to `search_dirs` only if an equal `PathBuf` is not already present.
///
/// Preserves the caller's priority ordering without needing a separate hash set.
///
/// # Arguments
///
/// * `search_dirs` - Ordered list of candidate search directories.
/// * `dir` - Candidate directory path to append if absent.
fn push_unique_dir(search_dirs: &mut Vec<std::path::PathBuf>, dir: std::path::PathBuf) {
    if !search_dirs.contains(&dir) {
        search_dirs.push(dir);
    }
}

/// Walks upward from `start_dir` to collect ancestor and repository resource directories.
///
/// Traverses parent directories until reaching either a direct child of `dfdl_schemas`
/// (which is recorded as `repo_root`) or a directory named `daffodil`. When a
/// `dfdl_schemas` repository root is found, probes standard Maven/SBT resource layouts
/// (`src/main/resources`, `src/test/resources`, `src`) inside both that repository and
/// sibling repositories under `dfdl_schemas` so cross-repo schema imports resolve.
///
/// # Arguments
///
/// * `start_dir` - Initial directory (typically `base_dir` or `CARGO_MANIFEST_DIR/tests/daffodil`).
/// * `search_dirs` - Output list populated in priority order from innermost to outermost.
/// * `deduplicate_ancestors` - When `true`, avoids duplicating entries already seeded in
///   `search_dirs` (used by `resolve_schema_import`, which pre-seeds `resolved_dirs`).
///
/// # Returns
///
/// `Some(repo_root)` when `start_dir` lies beneath a `dfdl_schemas/<repo>` directory,
/// or `None` otherwise.
fn collect_repo_and_ancestor_dirs(
    start_dir: &std::path::Path,
    search_dirs: &mut Vec<std::path::PathBuf>,
    deduplicate_ancestors: bool,
) -> Option<std::path::PathBuf> {
    let mut curr = Some(start_dir);
    let mut repo_root = None;
    // Walk up the directory hierarchy, stopping at the repository boundary.
    while let Some(d) = curr {
        if deduplicate_ancestors {
            push_unique_dir(search_dirs, d.to_path_buf());
        } else {
            search_dirs.push(d.to_path_buf());
        }
        // A directory whose parent is `dfdl_schemas` marks an external schema repo root.
        if let Some(parent) = d.parent() {
            if parent.file_name().and_then(|n| n.to_str()) == Some("dfdl_schemas") {
                repo_root = Some(d.to_path_buf());
                break;
            }
        }
        // Do not ascend past the bundled `daffodil` test suite root.
        if d.file_name().and_then(|n| n.to_str()) == Some("daffodil") {
            break;
        }
        curr = d.parent();
    }

    // Add standard resource directories within the discovered schema repo and its siblings.
    if let Some(ref rr) = repo_root {
        for sub in ["src/main/resources", "src/test/resources", "src"] {
            let p = rr.join(sub);
            if p.exists() {
                if deduplicate_ancestors {
                    push_unique_dir(search_dirs, p);
                } else {
                    search_dirs.push(p);
                }
            }
        }
        // Probe sibling schema repositories under `dfdl_schemas/` for shared schema imports.
        if let Some(schemas_parent) = rr.parent() {
            if let Ok(entries) = std::fs::read_dir(schemas_parent) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() && &p != rr {
                        for sub in ["src/main/resources", "src"] {
                            let neighbor = p.join(sub);
                            if neighbor.exists() {
                                if deduplicate_ancestors {
                                    push_unique_dir(search_dirs, neighbor);
                                } else {
                                    search_dirs.push(neighbor);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    repo_root
}

/// Extracts `.xsd` schema paths from a Daffodil schema repository's `build.sbt`.
///
/// External DFDL schema suites sometimes reference precompiled parser binaries (`.bin`)
/// in `tdml:testCase/@model`; in those cases, `build.sbt` maps the binary via
/// `DaffodilBinInfo("...")` or `schema = "..."` to the underlying `.xsd` source so
/// the Rust runner can compile from source instead of loading JVM `.bin` blobs.
///
/// # Arguments
///
/// * `repo_root` - Root directory of a `dfdl_schemas/<repo>` checkout containing `build.sbt`.
///
/// # Returns
///
/// Vector of relative `.xsd` paths with leading `/` characters stripped (empty if
/// `build.sbt` is missing, unreadable, or contains no matching declarations).
fn parse_sbt_schemas(repo_root: &std::path::Path) -> Vec<String> {
    let mut sbt_schemas = Vec::new();
    let sbt_path = repo_root.join("build.sbt");
    let Ok(sbt_text) = std::fs::read_to_string(&sbt_path) else {
        return sbt_schemas;
    };
    // Scan line-by-line for `DaffodilBinInfo(...)` or `schema = "..."` declarations.
    for line in sbt_text.lines() {
        if let Some(pos) = line.find("DaffodilBinInfo(") {
            let Some(after) = line.get(pos.saturating_add("DaffodilBinInfo(".len())..) else {
                continue;
            };
            // Extract the first double-quoted string literal following `DaffodilBinInfo(`.
            if let Some(q1) = after.find('"') {
                let start_idx = q1.saturating_add(1);
                if let Some(rest) = after.get(start_idx..) {
                    if let Some(q2) = rest.find('"') {
                        if let Some(extracted) = rest.get(..q2) {
                            if extracted.ends_with(".xsd") {
                                sbt_schemas.push(extracted.trim_start_matches('/').to_string());
                            }
                        }
                    }
                }
            }
        } else if let Some(pos) = line.find("schema = \"") {
            let Some(after) = line.get(pos.saturating_add("schema = \"".len())..) else {
                continue;
            };
            // Extract the quoted schema path immediately after `schema = "`.
            if let Some(q2) = after.find('"') {
                if let Some(extracted) = after.get(..q2) {
                    if extracted.ends_with(".xsd") {
                        sbt_schemas.push(extracted.trim_start_matches('/').to_string());
                    }
                }
            }
        }
    }
    sbt_schemas
}

/// Records the parent directory of a successfully resolved schema file in `resolved_dirs`.
///
/// Ensures relative `<xs:include>` or `<xs:import>` references inside that file can
/// subsequently search its containing directory first.
///
/// # Arguments
///
/// * `path` - File path whose parent directory should be tracked.
/// * `resolved_dirs` - Accumulator of unique resolved directories.
fn record_resolved_parent(path: &std::path::Path, resolved_dirs: &mut Vec<std::path::PathBuf>) {
    if let Some(parent) = path.parent() {
        push_unique_dir(resolved_dirs, parent.to_path_buf());
    }
}

/// Attempts to load XML schema text from `cand` via `file_cache` or disk.
///
/// On a cache hit or successful file read, records `cand`'s parent directory in
/// `resolved_dirs` and caches the file contents in `file_cache` before returning.
///
/// # Arguments
///
/// * `cand` - Candidate filesystem path to probe.
/// * `resolved_dirs` - Directory trail updated with `cand`'s parent on success.
/// * `file_cache` - Memoization map from file path to XML text.
///
/// # Returns
///
/// `Some(content)` if `cand` was cached or exists and was read cleanly; `None` otherwise.
fn try_load_candidate(
    cand: &std::path::Path,
    resolved_dirs: &mut Vec<std::path::PathBuf>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> Option<String> {
    // Check in-memory cache first to avoid repeated filesystem reads across test cases.
    if let Some(content) = file_cache.get(cand) {
        record_resolved_parent(cand, resolved_dirs);
        return Some(content.clone());
    }
    // Probe disk only when the candidate path exists, then populate the cache.
    if cand.exists() {
        if let Ok(content) = read_xml_file_to_string(cand) {
            record_resolved_parent(cand, resolved_dirs);
            file_cache.insert(cand.to_path_buf(), content.clone());
            return Some(content);
        }
    }
    None
}

/// Searches `roots` recursively (up to depth 3) for `filename` and loads the first match.
///
/// On success, updates `resolved_dirs` with the matched file's parent directory and
/// stores the file content in `file_cache`.
///
/// # Arguments
///
/// * `roots` - Ordered slice of root directories to search sequentially.
/// * `filename` - Exact target filename (basename with extension).
/// * `resolved_dirs` - Directory trail updated on match.
/// * `file_cache` - Memoization cache updated on match.
///
/// # Returns
///
/// `Some(content)` for the first readable match across `roots`, or `None`.
fn load_found_recursive(
    roots: &[&std::path::Path],
    filename: &str,
    resolved_dirs: &mut Vec<std::path::PathBuf>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> Option<String> {
    // Try each root in priority order, stopping at the first readable match.
    for root in roots {
        if let Some(found) = find_named_file_recursive(root, filename, 0) {
            if let Ok(content) = read_xml_file_to_string(&found) {
                record_resolved_parent(&found, resolved_dirs);
                file_cache.insert(found, content.clone());
                return Some(content);
            }
        }
    }
    None
}

/// Collects `start`, its parent, and its grandparent (up to 3 directories) as recursive
/// fallback search roots.
///
/// Bounding to two ancestor hops keeps recursive fallback discovery close to the
/// originating suite/schema directory without scanning unrelated workspace trees.
///
/// # Arguments
///
/// * `start` - Starting directory path.
///
/// # Returns
///
/// Vector containing `[start]`, `[start, parent]`, or `[start, parent, grandparent]`.
fn collect_up_to_two_ancestors(start: &std::path::Path) -> Vec<&std::path::Path> {
    let mut roots = vec![start];
    if let Some(p) = start.parent() {
        roots.push(p);
        if let Some(p2) = p.parent() {
            roots.push(p2);
        }
    }
    roots
}

/// Resolves the primary schema XML and initial search directories for a `TdmlTestCase`.
///
/// Handles all TDML `model` resolution modes:
/// 1. Built-in `IBMdefined/GeneralPurposeFormat.xsd` (or any path ending in
///    `GeneralPurposeFormat.xsd`), returning `IBM_GENERAL_PURPOSE_FORMAT_XSD`.
/// 2. Embedded `<tdml:defineSchema>` blocks in `suite.embedded_schemas`, matched first
///    by exact normalized path and then by `schema_name_stem`.
/// 3. External schema files resolved relative to `base_dir`, ancestor/repo resource
///    directories, `build.sbt` `.xsd` mappings (when `model` ends in `.bin`), and
///    finally a bounded recursive search (`depth <= 3`) up to two ancestors above `base_dir`.
/// 4. Implicit single-schema fallback: if `tc.model` is `None` and `suite.embedded_schemas`
///    contains exactly one schema, that sole embedded schema is selected.
///
/// # Arguments
///
/// * `suite` - Parsed TDML test suite containing `embedded_schemas` and optional `suite_path`.
/// * `tc` - Test case whose `model` attribute drives resolution.
/// * `base_dir` - Directory containing the `.tdml` file (used to seed `resolved_dirs`
///   and anchor filesystem lookups; `None` disables external disk lookups).
/// * `file_cache` - Shared memoization map caching disk reads across cases in a suite.
///
/// # Returns
///
/// A `CaseSchemaResolution` holding `loaded_schema_xml`, `schema_source_name`, and
/// the populated `resolved_dirs` search trail.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn resolve_case_schema_and_dirs(
    suite: &TdmlTestSuite,
    tc: &TdmlTestCase,
    base_dir: Option<&std::path::Path>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> CaseSchemaResolution {
    let mut loaded_schema_xml: Option<String> = None;
    let mut schema_source_name: Option<String> = suite.suite_path.clone();
    let mut resolved_dirs: Vec<std::path::PathBuf> = Vec::new();
    // Always seed `resolved_dirs` with the suite directory so relative imports can find siblings.
    if let Some(bd) = base_dir {
        resolved_dirs.push(bd.to_path_buf());
    }

    if let Some(ref model_name) = tc.model {
        let clean_model = model_name.trim_start_matches('/');
        let model_stem = schema_name_stem(clean_model);
        // Short-circuit IBM's standard GeneralPurposeFormat schema to the built-in copy.
        if clean_model.ends_with("GeneralPurposeFormat.xsd")
            || clean_model == "IBMdefined/GeneralPurposeFormat.xsd"
        {
            loaded_schema_xml = Some(IBM_GENERAL_PURPOSE_FORMAT_XSD.to_string());
        } else {
            // Prefer exact normalized path match among inline `<tdml:defineSchema>` entries.
            let exact_found = suite.embedded_schemas.iter().find(|(n, _)| {
                let clean_n = n.trim_start_matches('/');
                clean_n == clean_model
            });
            // Fall back to stem matching when `model` omits directories or `.dfdl.xsd` suffixes.
            let found = exact_found.or_else(|| {
                suite.embedded_schemas.iter().find(|(n, _)| {
                    let clean_n = n.trim_start_matches('/');
                    schema_name_stem(clean_n) == model_stem
                })
            });
            if let Some((_, xml)) = found {
                loaded_schema_xml = Some(xml.clone());
            } else if let Some(dir) = base_dir {
                // Switch diagnostic source name to the external model path before probing disk.
                schema_source_name = Some(clean_model.to_string());
                // Strip Apache Daffodil classpath prefixes for local filesystem layout lookups.
                let stripped1 = clean_model
                    .strip_prefix("org/apache/daffodil/")
                    .unwrap_or(clean_model);
                let stripped2 = clean_model
                    .strip_prefix("org/apache/daffodil/layers/")
                    .unwrap_or(clean_model);
                let stripped3 = clean_model
                    .strip_prefix("org/apache/daffodil/xsd/")
                    .unwrap_or(clean_model);
                let filename = model_name.rsplit('/').next().unwrap_or(model_name);

                let mut search_dirs = Vec::new();
                let repo_root = collect_repo_and_ancestor_dirs(dir, &mut search_dirs, false);

                // Precompiled `.bin` parser models map back to `.xsd` sources via `build.sbt`.
                let sbt_schemas = if clean_model.ends_with(".bin") {
                    repo_root
                        .as_deref()
                        .map(parse_sbt_schemas)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };

                // Probe candidate subpaths across each collected search directory until one loads.
                'outer: for d in &search_dirs {
                    let mut cands = vec![
                        d.join(clean_model),
                        d.join(stripped1),
                        d.join(stripped2),
                        d.join(stripped3),
                        d.join(filename),
                        d.join("xsd").join(filename),
                        d.join("xsd").join(clean_model),
                        d.join("src").join(clean_model),
                        d.join("src").join(filename),
                        d.join("src/main/resources").join(clean_model),
                        d.join("src/main/resources").join(filename),
                        d.join("src/test/resources").join(clean_model),
                        d.join("src/test/resources").join(filename),
                    ];
                    // Append SBT-derived `.xsd` candidate paths when resolving a `.bin` model.
                    for s in &sbt_schemas {
                        cands.push(d.join(s));
                        let s_filename = s.rsplit('/').next().unwrap_or(s);
                        cands.push(d.join(s_filename));
                        cands.push(d.join("xsd").join(s_filename));
                        cands.push(d.join("xsd").join(s));
                        cands.push(d.join("src/main/resources").join(s));
                    }
                    for cand in &cands {
                        if let Some(content) =
                            try_load_candidate(cand, &mut resolved_dirs, file_cache)
                        {
                            loaded_schema_xml = Some(content);
                            break 'outer;
                        }
                    }
                }

                // Last-resort bounded recursive filename search near `base_dir`.
                if loaded_schema_xml.is_none() {
                    let roots = collect_up_to_two_ancestors(dir);
                    loaded_schema_xml =
                        load_found_recursive(&roots, filename, &mut resolved_dirs, file_cache);
                }
            }
        }
    } else if suite.embedded_schemas.len() == 1 {
        // When `model` is omitted and the suite defines a single inline schema, select it.
        if let Some((_, xml)) = suite.embedded_schemas.first() {
            loaded_schema_xml = Some(xml.clone());
        }
    }

    CaseSchemaResolution {
        loaded_schema_xml,
        schema_source_name,
        resolved_dirs,
    }
}

/// Resolves an `<xs:import schemaLocation="...">` or `<xs:include schemaLocation="...">` target.
///
/// Searches in priority order:
/// 1. Built-in `IBMdefined/GeneralPurposeFormat.xsd`.
/// 2. Suite-local `<tdml:defineSchema>` entries by normalized path or `schema_name_stem`.
/// 3. Directories already present in `resolved_dirs` (iterated in reverse so the most
///    recently resolved importing schema's directory wins), followed by ancestor/repo
///    directories from `base_dir` (or `CARGO_MANIFEST_DIR/tests/daffodil` when `base_dir`
///    is `None`) and `CARGO_MANIFEST_DIR/tests/daffodil` itself.
/// 4. Bounded recursive filename lookup (`depth <= 3`) up to two ancestors above `search_base`.
///
/// # Arguments
///
/// * `loc` - Raw `schemaLocation` attribute value from `<xs:import>` or `<xs:include>`.
/// * `suite` - Parsed TDML test suite providing embedded schemas.
/// * `base_dir` - Optional directory of the `.tdml` suite.
/// * `resolved_dirs` - Mutable directory trail searched in reverse and extended whenever
///   a candidate file is loaded from disk.
/// * `file_cache` - Shared memoization cache of loaded XML schema files.
///
/// # Returns
///
/// `Some(schema_xml)` when the imported/included schema is found, or `None` if unresolved.
///
/// # Normative References
///
/// - [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058)
/// - [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/)
pub(super) fn resolve_schema_import(
    loc: &str,
    suite: &TdmlTestSuite,
    base_dir: Option<&std::path::Path>,
    resolved_dirs: &mut Vec<std::path::PathBuf>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> Option<String> {
    let clean_loc = loc.trim_start_matches('/');
    let loc_stem = schema_name_stem(clean_loc);
    // Serve IBM's GeneralPurposeFormat schema directly from the embedded constant.
    if clean_loc.ends_with("GeneralPurposeFormat.xsd")
        || clean_loc == "IBMdefined/GeneralPurposeFormat.xsd"
    {
        return Some(IBM_GENERAL_PURPOSE_FORMAT_XSD.to_string());
    }
    // Check suite-local embedded schemas by exact normalized path or stem match.
    if let Some((_, xml)) = suite.embedded_schemas.iter().find(|(n, _)| {
        let clean_n = n.trim_start_matches('/');
        clean_n == clean_loc || schema_name_stem(clean_n) == loc_stem
    }) {
        return Some(xml.clone());
    }

    // Fall back to the bundled Daffodil test root when no explicit suite directory exists.
    let default_manifest_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/daffodil");
    let search_base = base_dir.unwrap_or(&default_manifest_dir);

    // Strip standard Daffodil classpath prefixes to match repo-relative file trees.
    let stripped1 = clean_loc
        .strip_prefix("org/apache/daffodil/")
        .unwrap_or(clean_loc);
    let stripped2 = clean_loc
        .strip_prefix("org/apache/daffodil/layers/")
        .unwrap_or(clean_loc);
    let stripped3 = clean_loc
        .strip_prefix("org/apache/daffodil/xsd/")
        .unwrap_or(clean_loc);
    let filename = loc.rsplit('/').next().unwrap_or(loc);

    let mut search_dirs = Vec::new();
    // Search previously resolved directories in reverse (most recent importer's parent first).
    for rd in resolved_dirs.iter().rev() {
        push_unique_dir(&mut search_dirs, rd.clone());
    }
    collect_repo_and_ancestor_dirs(search_base, &mut search_dirs, true);
    push_unique_dir(&mut search_dirs, default_manifest_dir.clone());

    // Probe standard resource/xsd relative paths within each candidate directory.
    for d in &search_dirs {
        let cands = [
            d.join(clean_loc),
            d.join(stripped1),
            d.join(stripped2),
            d.join(stripped3),
            d.join(filename),
            d.join("xsd").join(filename),
            d.join("src").join(clean_loc),
            d.join("src").join(filename),
            d.join("src/main/resources").join(clean_loc),
            d.join("src/main/resources").join(filename),
            d.join("src/test/resources").join(clean_loc),
            d.join("src/test/resources").join(filename),
        ];
        for cand in &cands {
            if let Some(content) = try_load_candidate(cand, resolved_dirs, file_cache) {
                return Some(content);
            }
        }
    }

    // Fall back to bounded recursive filename lookup around `search_base`.
    let res_roots = collect_up_to_two_ancestors(search_base);
    load_found_recursive(&res_roots, filename, resolved_dirs, file_cache)
}

/// Loads any external `<tdml:infoset type="file">` XML and determines the case's root element.
///
/// When `tc.infoset_is_file` is `true`, or when the trimmed `infoset_text` does not begin
/// with `<` and looks like a file path (ends with `.xml` or contains `/`), loads the
/// external infoset file via `resolve_external_file_string`.
///
/// Root element resolution (`inferred_root`):
/// 1. If `tc.root` is specified, formats `{root_ns}root` in Clark notation when `tc.root_ns`
///    is present and `tc.root` does not already begin with `{`; otherwise uses `tc.root` verbatim.
/// 2. Otherwise, parses the resolved infoset XML via `TdmlRunner::parse_infoset_xml` and
///    extracts its root element QName (`{ns}local` or `local`).
///
/// # Arguments
///
/// * `tc` - Test case providing `infoset_text`, `infoset_is_file`, `root`, and `root_ns`.
/// * `base_dir` - Optional directory of the `.tdml` suite for external infoset lookup.
///
/// # Returns
///
/// `Ok((infoset_xml, inferred_root))` on success.
///
/// # Errors
///
/// Returns `Err(String)` with `"The infoset file '<path>' was not found"` if an external
/// infoset file reference cannot be located on disk.
///
/// # Normative References
///
/// - [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049)
/// - [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn load_case_infoset_and_root(
    tc: &TdmlTestCase,
    base_dir: Option<&std::path::Path>,
) -> Result<(Option<String>, Option<String>), String> {
    let mut tc_infoset_text = tc.infoset_text.clone();
    if let Some(ref text) = tc_infoset_text {
        let trimmed = text.trim();
        // Load external infoset when flagged as `type="file"` or heuristically shaped like a path.
        if tc.infoset_is_file
            || (!trimmed.starts_with('<') && (trimmed.ends_with(".xml") || trimmed.contains('/')))
        {
            if let Some(content) = resolve_external_file_string(trimmed, base_dir) {
                tc_infoset_text = Some(content);
            } else {
                return Err(format!("The infoset file '{}' was not found", trimmed));
            }
        }
    }

    // Prefer explicit `tc.root` (+ `tc.root_ns`), falling back to the infoset's root element.
    let inferred_root = tc
        .root
        .as_deref()
        .map(|r| match tc.root_ns.as_deref() {
            // Avoid double-bracing if `tc.root` already uses Clark `{ns}local` syntax.
            Some(ns) if !r.starts_with('{') => format!("{{{}}}{}", ns, r),
            _ => String::from(r),
        })
        .or_else(|| {
            // Parse inline/loaded infoset XML only when `tc.root` was omitted.
            tc_infoset_text.as_ref().and_then(|xml| {
                if let Ok(doc) = TdmlRunner::parse_infoset_xml(xml) {
                    doc.root.map(|r| {
                        if let Some(ref ns) = r.name.namespace {
                            format!("{{{}}}{}", ns.as_str(), r.name.local_name)
                        } else {
                            r.name.local_name.clone()
                        }
                    })
                } else {
                    None
                }
            })
        });

    Ok((tc_infoset_text, inferred_root))
}

/// Resolves compiler tunables, external variable bindings, and defect flags into `CaseConfig`.
///
/// Determines `effective_config` from `tc.config` or `suite.default_config`. If the
/// config name ends with `.xml` and is not defined inline in `suite.configs`, searches
/// `base_dir`, direct path, `CARGO_MANIFEST_DIR/tests/daffodil/<rel>` (for `org/apache/daffodil/`
/// paths), and `base_dir/<filename>` to parse `<tunables>` child elements and `<bind name="...">`
/// external variable bindings via `XmlReader`.
///
/// Tunable values are queried with rightmost-wins precedence (`.rev().find(...)`), and
/// `check_delimiter_encoding` is disabled when `is_upstream_defect` flags the test case
/// with `UpstreamDefectKind::UpstreamDelimiterEncodingMismatch`.
///
/// # Arguments
///
/// * `suite` - Parsed TDML suite containing inline `configs` and `default_config`.
/// * `tc` - Current test case providing `name` and optional `config`.
/// * `base_dir` - Optional directory of the `.tdml` suite for external `.xml` config files.
///
/// # Returns
///
/// Fully populated `CaseConfig` ready for schema compilation and runner execution.
///
/// # Normative References
///
/// - [DFDL 1.0 §6](https://daffodil.apache.org/docs/dfdl/#_Toc62570068)
/// - [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076)
/// - [DFDL 1.0 §11.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570135)
/// - [DFDL 1.0 §12.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570151)
/// - [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215)
/// - [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
pub(super) fn load_case_config_tunables_and_bindings(
    suite: &TdmlTestSuite,
    tc: &TdmlTestCase,
    base_dir: Option<&std::path::Path>,
) -> Result<CaseConfig, String> {
    let effective_config = tc.config.as_deref().or(suite.default_config.as_deref());
    let mut file_tunables = Vec::new();
    let mut file_bindings = Vec::new();
    // Load external `.xml` config file when not already satisfied by an inline `suite.configs` entry.
    if let Some(cfg_name) = effective_config {
        if cfg_name.ends_with(".xml") && !suite.configs.iter().any(|(n, _)| n == cfg_name) {
            let daffodil_stripped = cfg_name
                .trim_start_matches('/')
                .strip_prefix("org/apache/daffodil/")
                .map(|rel| {
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("tests/daffodil")
                        .join(rel)
                });
            let base_file_name = base_dir.and_then(|d| {
                std::path::Path::new(cfg_name)
                    .file_name()
                    .map(|f| d.join(f))
            });
            // Probe suite-relative, verbatim, stripped Daffodil-root, and basename paths in order.
            let content_opt = base_dir
                .map(|d| d.join(cfg_name))
                .and_then(|p| read_xml_file_to_string(&p).ok())
                .or_else(|| read_xml_file_to_string(std::path::Path::new(cfg_name)).ok())
                .or_else(|| {
                    daffodil_stripped
                        .as_deref()
                        .and_then(|p| read_xml_file_to_string(p).ok())
                })
                .or_else(|| {
                    base_file_name
                        .as_deref()
                        .and_then(|p| read_xml_file_to_string(p).ok())
                });
            // Stream `<tunables>` child elements and `<bind name="...">` entries from the config XML.
            // Return an explicit error when a referenced external `.xml` config is missing or malformed (`AUD-F19`).
            let Some(content) = content_opt else {
                return Err(format!(
                    "Test '{}' missing external config XML '{}'",
                    tc.name, cfg_name
                ));
            };
            {
                let mut r = XmlReader::new(&content);
                let mut in_tunables = false;
                let mut curr_tunable_name = None;
                let mut curr_bind_name = None;
                loop {
                    let ev_opt = r.next_event().map_err(|e| {
                        format!(
                            "Test '{}' malformed external config XML '{}': {:?}",
                            tc.name, cfg_name, e
                        )
                    })?;
                    let Some(ev) = ev_opt else {
                        break;
                    };
                    match ev {
                        XmlEvent::StartElement {
                            name, attributes, ..
                        } => {
                            if name.local_name == "tunables" {
                                in_tunables = true;
                            } else if in_tunables {
                                // Each direct child tag under `<tunables>` names a tunable key.
                                curr_tunable_name = Some(name.local_name.clone());
                            } else if name.local_name == "bind" {
                                // `<bind name="var">` carries the external variable name in `@name`.
                                curr_bind_name = attributes
                                    .iter()
                                    .find(|a| a.name.local_name == "name")
                                    .map(|a| a.value.to_string());
                            }
                        }
                        XmlEvent::EndElement { name, .. } => {
                            if name.local_name == "tunables" {
                                in_tunables = false;
                            } else if in_tunables {
                                curr_tunable_name = None;
                            } else if name.local_name == "bind" {
                                curr_bind_name = None;
                            }
                        }
                        XmlEvent::Text { content, .. } => {
                            // Capture trimmed text payload for the active tunable or variable binding.
                            if let Some(ref t_name) = curr_tunable_name {
                                file_tunables.push((t_name.clone(), content.trim().to_string()));
                            } else if let Some(ref b_name) = curr_bind_name {
                                file_bindings.push((b_name.clone(), content.trim().to_string()));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    // Prefer inline `suite.configs` tunables over externally parsed file tunables.
    let tunables: &[(String, String)] = effective_config
        .and_then(|c| suite.configs.iter().find(|(n, _)| n == c))
        .map(|(_, t)| t.as_slice())
        .unwrap_or(&file_tunables);
    // Reverse scan implements rightmost-wins semantics when a tunable key appears multiple times.
    let tunable = |key: &str| {
        tunables
            .iter()
            .rev()
            .find(|(n, _)| n == key)
            .map(|(_, v)| v.as_str())
    };
    // Default to allowing 1-bit signed integers unless explicitly disabled.
    let allow_signed_len1 = tunable("allowSignedIntegerLength1Bit") != Some("false");
    let max_occurs_bounds = tunable("maxOccursBounds").and_then(|v| v.parse::<usize>().ok());
    // Tri-state required-property tunables: `"true"` => SDE (`require_*`), `"false"` => SDW (`warn_*`).
    let require_encoding_error_policy =
        tunable("requireEncodingErrorPolicyProperty") == Some("true");
    let warn_encoding_error_policy = tunable("requireEncodingErrorPolicyProperty") == Some("false");
    let require_text_bidi = tunable("requireTextBidiProperty") == Some("true");
    let warn_text_bidi = tunable("requireTextBidiProperty") == Some("false");
    let require_floating = tunable("requireFloatingProperty") == Some("true");
    let warn_floating = tunable("requireFloatingProperty") == Some("false");
    let escalate_warnings = tunable("escalateWarningsToErrors") == Some("true");
    // Warning IDs may be separated by whitespace or commas (e.g., `"id1, id2"`).
    let suppressed_warnings: Vec<String> = tunable("suppressSchemaDefinitionWarnings")
        .map(|s| {
            s.split(|c: char| c.is_whitespace() || c == ',')
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let allow_expression_result_coercion =
        tunable("allowExpressionResultCoercion") != Some("false");
    // Opt-in Daffodil/ICU millisecond truncation tunable for `xs:dateTime`.
    let truncate_datetime_to_millis =
        tunable("truncateDateTimeToMillis").is_some_and(|v| v.eq_ignore_ascii_case("true"));
    // Map unqualified XPath step matching policy (defaulting to `PreferDefaultNamespace`).
    let unqualified_path_step_policy = match tunable("unqualifiedPathStepPolicy") {
        Some("noNamespace") => dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace,
        Some("defaultNamespace") => dfdl_core::types::UnqualifiedPathStepPolicy::DefaultNamespace,
        _ => dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace,
    };
    let max_hex_binary_length_in_bytes =
        tunable("maxHexBinaryLengthInBytes").and_then(|v| v.parse::<usize>().ok());
    // Map invalid simpleType facet restriction handling (defaulting to `Validate`).
    let invalid_restriction_policy = match tunable("invalidRestrictionPolicy") {
        Some("error") => dfdl_schema::InvalidRestrictionPolicy::Error,
        Some("ignore") => dfdl_schema::InvalidRestrictionPolicy::Ignore,
        _ => dfdl_schema::InvalidRestrictionPolicy::Validate,
    };

    // Disable strict delimiter-encoding validation only for known upstream TDML defects.
    let delim_enc_defect = is_upstream_defect(
        &tc.name,
        suite.suite_path.as_deref(),
        UpstreamDefectKind::UpstreamDelimiterEncodingMismatch,
    );
    let check_delimiter_encoding = !delim_enc_defect;

    Ok(CaseConfig {
        file_bindings,
        allow_signed_len1,
        max_occurs_bounds,
        require_encoding_error_policy,
        require_text_bidi,
        require_floating,
        warn_encoding_error_policy,
        warn_text_bidi,
        warn_floating,
        escalate_warnings,
        suppressed_warnings,
        allow_expression_result_coercion,
        truncate_datetime_to_millis,
        unqualified_path_step_policy,
        max_hex_binary_length_in_bytes,
        invalid_restriction_policy,
        missing_property_policy: dfdl_schema::MissingPropertyPolicy::Compat,
        check_delimiter_encoding,
        delim_enc_defect,
    })
}
