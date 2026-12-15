//! External schema, import/include, infoset file, and TDML config/tunable resolution.
//!
//! Normative reference: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use dfdl_xml::{XmlEvent, XmlReader};

use super::parser::{read_xml_file_to_string, resolve_external_file_string};
use super::upstream_defects::{is_upstream_defect, UpstreamDefectKind};
use super::{
    IBM_GENERAL_PURPOSE_FORMAT_XSD, SchemaCacheKey, TdmlRunner, TdmlTestCase, TdmlTestSuite,
};

pub(super) struct CaseSchemaResolution {
    pub(super) loaded_schema_xml: Option<String>,
    pub(super) schema_source_name: Option<String>,
    pub(super) resolved_dirs: Vec<std::path::PathBuf>,
}

pub(super) struct CaseConfig {
    pub(super) file_bindings: Vec<(String, String)>,
    pub(super) allow_signed_len1: bool,
    pub(super) max_occurs_bounds: Option<usize>,
    pub(super) require_encoding_error_policy: bool,
    pub(super) require_text_bidi: bool,
    pub(super) require_floating: bool,
    pub(super) warn_encoding_error_policy: bool,
    pub(super) warn_text_bidi: bool,
    pub(super) warn_floating: bool,
    pub(super) escalate_warnings: bool,
    pub(super) suppressed_warnings: Vec<String>,
    pub(super) allow_expression_result_coercion: bool,
    pub(super) unqualified_path_step_policy: dfdl_core::types::UnqualifiedPathStepPolicy,
    pub(super) max_hex_binary_length_in_bytes: Option<usize>,
    pub(super) invalid_restriction_policy: dfdl_schema::InvalidRestrictionPolicy,
    pub(super) check_delimiter_encoding: bool,
    pub(super) delim_enc_defect: bool,
}

impl CaseConfig {
    pub(super) fn to_cache_key(
        &self,
        schema_xml: &str,
        inferred_root: Option<&str>,
        schema_source_name: Option<&str>,
    ) -> SchemaCacheKey {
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
            check_delimiter_encoding: self.check_delimiter_encoding,
            suppressed_warnings: self.suppressed_warnings.clone(),
            unqualified_path_step_policy: self.unqualified_path_step_policy,
            max_hex_binary_length_in_bytes: self.max_hex_binary_length_in_bytes,
            invalid_restriction_policy: self.invalid_restriction_policy,
            schema_source_name: schema_source_name.map(String::from),
        }
    }

    pub(super) fn effective_ext_bindings<'a>(
        &'a self,
        suite: &'a TdmlTestSuite,
        tc: &TdmlTestCase,
    ) -> &'a [(String, String)] {
        tc.config
            .as_deref()
            .and_then(|c| {
                suite
                    .external_variable_bindings
                    .iter()
                    .find(|(n, _)| n == c)
            })
            .or_else(|| {
                suite.default_config.as_deref().and_then(|c| {
                    suite
                        .external_variable_bindings
                        .iter()
                        .find(|(n, _)| n == c)
                })
            })
            .map(|(_, b)| b.as_slice())
            .unwrap_or(&self.file_bindings)
    }

    pub(super) fn validation_mode(tc: &TdmlTestCase) -> dfdl_core::kernel::ValidationMode {
        match tc.validation.as_deref() {
            Some("limited") => dfdl_core::kernel::ValidationMode::Limited,
            Some("full") | Some("on") => dfdl_core::kernel::ValidationMode::Full,
            _ => dfdl_core::kernel::ValidationMode::Off,
        }
    }
}

pub(super) fn schema_name_stem(raw_name: &str) -> &str {
    let clean = raw_name.trim_start_matches('/');
    let filename = clean.rsplit('/').next().unwrap_or(clean);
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

fn find_named_file_recursive(
    search_root: &std::path::Path,
    target_name: &str,
    depth: usize,
) -> Option<std::path::PathBuf> {
    if depth > 3 {
        return None;
    }
    if let Ok(entries) = std::fs::read_dir(search_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(file_name) = p.file_name().and_then(|n| n.to_str()) {
                if file_name.starts_with('.') || file_name == "target" {
                    continue;
                }
                if p.is_dir() {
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

fn push_unique_dir(search_dirs: &mut Vec<std::path::PathBuf>, dir: std::path::PathBuf) {
    if !search_dirs.contains(&dir) {
        search_dirs.push(dir);
    }
}

fn collect_repo_and_ancestor_dirs(
    start_dir: &std::path::Path,
    search_dirs: &mut Vec<std::path::PathBuf>,
    deduplicate_ancestors: bool,
) -> Option<std::path::PathBuf> {
    let mut curr = Some(start_dir);
    let mut repo_root = None;
    while let Some(d) = curr {
        if deduplicate_ancestors {
            push_unique_dir(search_dirs, d.to_path_buf());
        } else {
            search_dirs.push(d.to_path_buf());
        }
        if let Some(parent) = d.parent() {
            if parent.file_name().and_then(|n| n.to_str()) == Some("dfdl_schemas") {
                repo_root = Some(d.to_path_buf());
                break;
            }
        }
        if d.file_name().and_then(|n| n.to_str()) == Some("daffodil") {
            break;
        }
        curr = d.parent();
    }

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

fn parse_sbt_schemas(repo_root: &std::path::Path) -> Vec<String> {
    let mut sbt_schemas = Vec::new();
    let sbt_path = repo_root.join("build.sbt");
    let Ok(sbt_text) = std::fs::read_to_string(&sbt_path) else {
        return sbt_schemas;
    };
    for line in sbt_text.lines() {
        if let Some(pos) = line.find("DaffodilBinInfo(") {
            let Some(after) = line.get(pos.saturating_add("DaffodilBinInfo(".len())..) else {
                continue;
            };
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

fn record_resolved_parent(
    path: &std::path::Path,
    resolved_dirs: &mut Vec<std::path::PathBuf>,
) {
    if let Some(parent) = path.parent() {
        push_unique_dir(resolved_dirs, parent.to_path_buf());
    }
}

fn try_load_candidate(
    cand: &std::path::Path,
    resolved_dirs: &mut Vec<std::path::PathBuf>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> Option<String> {
    if let Some(content) = file_cache.get(cand) {
        record_resolved_parent(cand, resolved_dirs);
        return Some(content.clone());
    }
    if cand.exists() {
        if let Ok(content) = read_xml_file_to_string(cand) {
            record_resolved_parent(cand, resolved_dirs);
            file_cache.insert(cand.to_path_buf(), content.clone());
            return Some(content);
        }
    }
    None
}

fn load_found_recursive(
    roots: &[&std::path::Path],
    filename: &str,
    resolved_dirs: &mut Vec<std::path::PathBuf>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> Option<String> {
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

pub(super) fn resolve_case_schema_and_dirs(
    suite: &TdmlTestSuite,
    tc: &TdmlTestCase,
    base_dir: Option<&std::path::Path>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> CaseSchemaResolution {
    let mut loaded_schema_xml: Option<String> = None;
    let mut schema_source_name: Option<String> = suite.suite_path.clone();
    let mut resolved_dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(bd) = base_dir {
        resolved_dirs.push(bd.to_path_buf());
    }

    if let Some(ref model_name) = tc.model {
        let clean_model = model_name.trim_start_matches('/');
        let model_stem = schema_name_stem(clean_model);
        if clean_model.ends_with("GeneralPurposeFormat.xsd")
            || clean_model == "IBMdefined/GeneralPurposeFormat.xsd"
        {
            loaded_schema_xml = Some(IBM_GENERAL_PURPOSE_FORMAT_XSD.to_string());
        } else {
            let exact_found = suite.embedded_schemas.iter().find(|(n, _)| {
                let clean_n = n.trim_start_matches('/');
                clean_n == clean_model
            });
            let found = exact_found.or_else(|| {
                suite.embedded_schemas.iter().find(|(n, _)| {
                    let clean_n = n.trim_start_matches('/');
                    schema_name_stem(clean_n) == model_stem
                })
            });
            if let Some((_, xml)) = found {
                loaded_schema_xml = Some(xml.clone());
            } else if let Some(dir) = base_dir {
                schema_source_name = Some(clean_model.to_string());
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

                let sbt_schemas = if clean_model.ends_with(".bin") {
                    repo_root.as_deref().map(parse_sbt_schemas).unwrap_or_default()
                } else {
                    Vec::new()
                };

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

                if loaded_schema_xml.is_none() {
                    let roots = collect_up_to_two_ancestors(dir);
                    loaded_schema_xml =
                        load_found_recursive(&roots, filename, &mut resolved_dirs, file_cache);
                }
            }
        }
    } else if suite.embedded_schemas.len() == 1 {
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

pub(super) fn resolve_schema_import(
    loc: &str,
    suite: &TdmlTestSuite,
    base_dir: Option<&std::path::Path>,
    resolved_dirs: &mut Vec<std::path::PathBuf>,
    file_cache: &mut std::collections::BTreeMap<std::path::PathBuf, String>,
) -> Option<String> {
    let clean_loc = loc.trim_start_matches('/');
    let loc_stem = schema_name_stem(clean_loc);
    if clean_loc.ends_with("GeneralPurposeFormat.xsd")
        || clean_loc == "IBMdefined/GeneralPurposeFormat.xsd"
    {
        return Some(IBM_GENERAL_PURPOSE_FORMAT_XSD.to_string());
    }
    if let Some((_, xml)) = suite.embedded_schemas.iter().find(|(n, _)| {
        let clean_n = n.trim_start_matches('/');
        clean_n == clean_loc || schema_name_stem(clean_n) == loc_stem
    }) {
        return Some(xml.clone());
    }

    let default_manifest_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/daffodil");
    let search_base = base_dir.unwrap_or(&default_manifest_dir);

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
    for rd in resolved_dirs.iter().rev() {
        push_unique_dir(&mut search_dirs, rd.clone());
    }
    collect_repo_and_ancestor_dirs(search_base, &mut search_dirs, true);
    push_unique_dir(&mut search_dirs, default_manifest_dir.clone());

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

    let res_roots = collect_up_to_two_ancestors(search_base);
    load_found_recursive(&res_roots, filename, resolved_dirs, file_cache)
}

pub(super) fn load_case_infoset_and_root(
    tc: &TdmlTestCase,
    base_dir: Option<&std::path::Path>,
) -> Result<(Option<String>, Option<String>), String> {
    let mut tc_infoset_text = tc.infoset_text.clone();
    if let Some(ref text) = tc_infoset_text {
        let trimmed = text.trim();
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

    let inferred_root = tc
        .root
        .as_deref()
        .map(|r| match tc.root_ns.as_deref() {
            Some(ns) if !r.starts_with('{') => format!("{{{}}}{}", ns, r),
            _ => String::from(r),
        })
        .or_else(|| {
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

pub(super) fn load_case_config_tunables_and_bindings(
    suite: &TdmlTestSuite,
    tc: &TdmlTestCase,
    base_dir: Option<&std::path::Path>,
) -> CaseConfig {
    let effective_config = tc.config.as_deref().or(suite.default_config.as_deref());
    let mut file_tunables = Vec::new();
    let mut file_bindings = Vec::new();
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
            if let Some(content) = content_opt {
                let mut r = XmlReader::new(&content);
                let mut in_tunables = false;
                let mut curr_tunable_name = None;
                let mut curr_bind_name = None;
                while let Ok(Some(ev)) = r.next_event() {
                    match ev {
                        XmlEvent::StartElement {
                            name, attributes, ..
                        } => {
                            if name.local_name == "tunables" {
                                in_tunables = true;
                            } else if in_tunables {
                                curr_tunable_name = Some(name.local_name.clone());
                            } else if name.local_name == "bind" {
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

    let tunables: &[(String, String)] = effective_config
        .and_then(|c| suite.configs.iter().find(|(n, _)| n == c))
        .map(|(_, t)| t.as_slice())
        .unwrap_or(&file_tunables);
    let tunable = |key: &str| {
        tunables
            .iter()
            .rev()
            .find(|(n, _)| n == key)
            .map(|(_, v)| v.as_str())
    };
    let allow_signed_len1 = tunable("allowSignedIntegerLength1Bit") != Some("false");
    let max_occurs_bounds = tunable("maxOccursBounds").and_then(|v| v.parse::<usize>().ok());
    let require_encoding_error_policy =
        tunable("requireEncodingErrorPolicyProperty") == Some("true");
    let warn_encoding_error_policy =
        tunable("requireEncodingErrorPolicyProperty") == Some("false");
    let require_text_bidi = tunable("requireTextBidiProperty") == Some("true");
    let warn_text_bidi = tunable("requireTextBidiProperty") == Some("false");
    let require_floating = tunable("requireFloatingProperty") == Some("true");
    let warn_floating = tunable("requireFloatingProperty") == Some("false");
    let escalate_warnings = tunable("escalateWarningsToErrors") == Some("true");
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
    let unqualified_path_step_policy = match tunable("unqualifiedPathStepPolicy") {
        Some("noNamespace") => dfdl_core::types::UnqualifiedPathStepPolicy::NoNamespace,
        Some("defaultNamespace") => {
            dfdl_core::types::UnqualifiedPathStepPolicy::DefaultNamespace
        }
        _ => dfdl_core::types::UnqualifiedPathStepPolicy::PreferDefaultNamespace,
    };
    let max_hex_binary_length_in_bytes =
        tunable("maxHexBinaryLengthInBytes").and_then(|v| v.parse::<usize>().ok());
    let invalid_restriction_policy = match tunable("invalidRestrictionPolicy") {
        Some("error") => dfdl_schema::InvalidRestrictionPolicy::Error,
        Some("ignore") => dfdl_schema::InvalidRestrictionPolicy::Ignore,
        _ => dfdl_schema::InvalidRestrictionPolicy::Validate,
    };

    let delim_enc_defect = is_upstream_defect(
        &tc.name,
        UpstreamDefectKind::UpstreamDelimiterEncodingMismatch,
    );
    let check_delimiter_encoding = !delim_enc_defect;

    CaseConfig {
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
        unqualified_path_step_policy,
        max_hex_binary_length_in_bytes,
        invalid_restriction_policy,
        check_delimiter_encoding,
        delim_enc_defect,
    }
}
