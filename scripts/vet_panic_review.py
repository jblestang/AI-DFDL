#!/usr/bin/env python3
"""Automated `panic-free` static evidence scanner for `cargo-vet` exempted crates.

Reads `supply-chain/config.toml`, resolves every exemption requiring the
`panic-free` criterion against `cargo metadata --locked`, scans each crate's
non-test `src/` Rust files using a comment/string/raw-string-aware lexer, and
outputs a structured Markdown or JSON evidence report with exact `file:line`
citations for every panic surface.

Design principle:
    This tool NEVER modifies `supply-chain/audits.toml` or `config.toml`.
    It generates auditable, reproducible static evidence so human reviewers
    can certify Tier A/B candidates with full line-level provenance.
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime as dt
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Iterable

# Core 16 `#![no_std]` + `alloc` crates defining the DFDL 1.0 audit boundary.
CORE16_CRATES: frozenset[str] = frozenset(
    {
        "dfdl-core",
        "dfdl-encodings",
        "dfdl-expression",
        "dfdl-hir",
        "dfdl-infoset",
        "dfdl-io",
        "dfdl-kernel",
        "dfdl-layers",
        "dfdl-parser",
        "dfdl-regex",
        "dfdl-schema",
        "dfdl-sir",
        "dfdl-types",
        "dfdl-unparser",
        "dfdl-validator",
        "dfdl-xml",
    }
)

# Threshold separating low-surface Tier B (enumerated for direct review) from Tier C.
TIER_B_MAX_EXPLICIT_SITES = 15

# Maximum sample panic sites emitted inline for Tier C / non-runtime crates.
MAX_SITES_LARGE_BUCKET = 20

# Regexes applied ONLY to lexer-stripped Rust code (no comments, strings, or chars).
RE_EXEMPTION_BLOCK = re.compile(
    r"\[\[exemptions\.([a-zA-Z0-9_-]+)\]\]\n(.*?)(?=\n\[|\Z)", re.DOTALL
)
RE_VERSION = re.compile(r'^\s*version\s*=\s*"([^"]+)"', re.MULTILINE)
RE_CRITERIA = re.compile(r'^\s*criteria\s*=\s*(\[[^\]]+\]|"[^"]+")', re.MULTILINE)
RE_CFG_TEST = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]")
RE_UNSAFE = re.compile(r"\bunsafe\b")

# Explicit panic-capable constructs; excludes `debug_assert*!` and `const_assert*!`.
EXPLICIT_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("unwrap", re.compile(r"\.\s*unwrap\s*\(")),
    ("expect", re.compile(r"\.\s*expect\s*\(")),
    ("panic", re.compile(r"(?<![A-Za-z0-9_])panic!\s*[\(\[{]")),
    ("todo", re.compile(r"(?<![A-Za-z0-9_])todo!\s*[\(\[{]")),
    ("unimplemented", re.compile(r"(?<![A-Za-z0-9_])unimplemented!\s*[\(\[{]")),
    ("unreachable", re.compile(r"(?<![A-Za-z0-9_])unreachable!\s*[\(\[{]")),
    ("assert", re.compile(r"(?<![A-Za-z0-9_])assert(?:_eq|_ne)?!\s*[\(\[{]")),
)

# Heuristic slice/index expression matcher on stripped code (avoids attrs, types, vec!).
RE_INDEX_EXPR = re.compile(r"(?<![A-Za-z0-9_!#:])([A-Za-z_][A-Za-z0-9_]*)\s*\[")
INDEX_SKIP_IDENTS = frozenset(
    {
        "let",
        "mut",
        "const",
        "static",
        "type",
        "fn",
        "pub",
        "impl",
        "struct",
        "enum",
        "trait",
        "where",
        "return",
        "match",
        "if",
        "else",
        "for",
        "in",
        "as",
        "ref",
        "Some",
        "None",
        "Ok",
        "Err",
        "vec",
        "cfg",
        "allow",
        "deny",
        "warn",
        "forbid",
    }
)

# Crate-level attribute detectors applied to stripped `src/lib.rs` (attributes kept).
RE_INNER_ATTR = re.compile(r"#!\[(.*?)\]", re.DOTALL)


@dataclasses.dataclass
class PanicSite:
    """Single panic-capable source occurrence with exact repository-relative location."""

    kind: str
    path: str
    line: int
    snippet: str


@dataclasses.dataclass
class CrateReport:
    """Aggregated static `panic-free` and safety scan result for one exempted crate."""

    name: str
    version: str
    criteria: list[str]
    bucket: str  # CORE_RUNTIME | PROC_MACRO | OPTIONAL_FEATURE | MISSING
    tier: str  # A | B | C | NON_RUNTIME | MISSING
    prod_loc: int = 0
    has_no_std: bool = False
    forbid_unsafe: bool = False
    has_build_rs: bool = False
    clippy_denies: list[str] = dataclasses.field(default_factory=list)
    unsafe_count: int = 0
    index_count: int = 0
    counts: dict[str, int] = dataclasses.field(default_factory=dict)
    sites: list[PanicSite] = dataclasses.field(default_factory=list)
    source_dir: str = ""
    error: str = ""

    @property
    def explicit_total(self) -> int:
        """Total explicit panic, unwrap, expect, unreachable, todo, unimplemented, assert sites."""
        return sum(self.counts.values())


def parse_exemptions(config_path: Path) -> list[tuple[str, str, list[str]]]:
    """Extracts `(crate_name, version, criteria_list)` requiring `panic-free`."""
    text = config_path.read_text(encoding="utf-8")
    results: list[tuple[str, str, list[str]]] = []
    for name, body in RE_EXEMPTION_BLOCK.findall(text):
        vm = RE_VERSION.search(body)
        cm = RE_CRITERIA.search(body)
        if not vm or not cm:
            continue
        raw_crit = cm.group(1)
        crit = re.findall(r'"([^"]+)"', raw_crit)
        if "panic-free" in crit:
            results.append((name, vm.group(1), crit))
    return sorted(results)


def run_cargo_metadata(repo_root: Path, extra_args: list[str]) -> dict:
    """Executes `cargo metadata --locked --format-version 1` and parses JSON output."""
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1", *extra_args]
    out = subprocess.check_output(cmd, cwd=repo_root, text=True)
    return json.loads(out)


def collect_reachable_packages(
    meta: dict, root_names: Iterable[str], allow_proc_macro_edges: bool
) -> tuple[set[tuple[str, str]], set[tuple[str, str]]]:
    """Returns `(runtime_pkgs, proc_macro_only_pkgs)` reachable from `root_names`.

    Walks normal dependency edges while tracking whether a dependency is only
    reached through a `proc-macro` target (compile-time only).
    """
    pkgs = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}

    def is_proc_macro(pkg_id: str) -> bool:
        return any("proc-macro" in t.get("kind", []) for t in pkgs[pkg_id]["targets"])

    # DFS tracking `(pkg_id, via_proc_macro)`.
    seen_runtime: set[str] = set()
    seen_macro: set[str] = set()
    stack: list[tuple[str, bool]] = [
        (p["id"], is_proc_macro(p["id"]))
        for p in meta["packages"]
        if p["name"] in root_names
    ]

    while stack:
        pid, via_macro = stack.pop()
        target_set = seen_macro if via_macro else seen_runtime
        if pid in target_set:
            continue
        target_set.add(pid)
        node = nodes.get(pid)
        if not node:
            continue
        for dep in node["deps"]:
            kinds = {dk.get("kind") for dk in dep.get("dep_kinds", [])}
            if None not in kinds:
                continue
            child = dep["pkg"]
            child_macro = via_macro or is_proc_macro(child)
            if child_macro and not allow_proc_macro_edges:
                continue
            stack.append((child, child_macro))

    def to_keys(ids: set[str]) -> set[tuple[str, str]]:
        return {
            (pkgs[i]["name"], pkgs[i]["version"])
            for i in ids
            if pkgs[i]["source"] is not None
        }

    rt_keys = to_keys(seen_runtime)
    macro_keys = to_keys(seen_macro) - rt_keys
    return rt_keys, macro_keys


def strip_rust_comments_and_literals(src: str) -> list[str]:
    """Strips Rust comments and string/char literals while preserving line numbers.

    Handles:
      - `//` line comments
      - Nested `/* ... */` block comments
      - Standard `"..."` strings with `\\` escapes
      - Raw strings `r#"..."#` / `br#"..."#`
      - Character literals `'a'`, `'\\n'` (without mis-parsing lifetimes `'a`)
    Returns one sanitized code string per original source line.
    """
    n = len(src)
    i = 0
    block_depth = 0
    out: list[str] = []

    while i < n:
        ch = src[i]
        # Inside nested block comment: preserve newlines and track nesting depth.
        if block_depth > 0:
            if ch == "/" and i + 1 < n and src[i + 1] == "*":
                block_depth += 1
                i += 2
            elif ch == "*" and i + 1 < n and src[i + 1] == "/":
                block_depth -= 1
                i += 2
            elif ch == "\n":
                out.append("\n")
                i += 1
            else:
                i += 1
            continue

        # Line comment: skip until newline (keep newline for line numbering).
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                i += 1
            continue

        # Block comment open.
        if ch == "/" and i + 1 < n and src[i + 1] == "*":
            block_depth = 1
            i += 2
            continue

        # Raw string literal: r"...", r#"..."#, br#"..."#.
        if ch == "r" or (ch == "b" and i + 1 < n and src[i + 1] == "r"):
            # Ensure `r`/`br` is not part of a longer identifier.
            prev_is_ident = i > 0 and (src[i - 1].isalnum() or src[i - 1] == "_")
            if not prev_is_ident:
                j = i + (2 if ch == "b" else 1)
                hashes = 0
                while j < n and src[j] == "#":
                    hashes += 1
                    j += 1
                if j < n and src[j] == '"':
                    closing = '"' + ("#" * hashes)
                    out.append('""')
                    j += 1
                    while j < n:
                        if src.startswith(closing, j):
                            j += len(closing)
                            break
                        if src[j] == "\n":
                            out.append("\n")
                        j += 1
                    i = j
                    continue

        # Normal string / byte-string literal.
        if ch == '"' or (ch == "b" and i + 1 < n and src[i + 1] == '"'):
            prev_is_ident = i > 0 and (src[i - 1].isalnum() or src[i - 1] == "_")
            if ch == '"' or not prev_is_ident:
                out.append('""')
                i += 2 if ch == "b" else 1
                while i < n:
                    if src[i] == "\\":
                        if i + 1 < n and src[i + 1] == "\n":
                            out.append("\n")
                        i += 2
                        continue
                    if src[i] == "\n":
                        out.append("\n")
                    if src[i] == '"':
                        i += 1
                        break
                    i += 1
                continue

        # Character literal `'x'` or `'\\x'` (skip lifetimes like `'a` followed by non-quote).
        if ch == "'":
            if i + 2 < n and src[i + 1] != "\\" and src[i + 2] == "'":
                out.append("''")
                i += 3
                continue
            if i + 3 < n and src[i + 1] == "\\":
                end = src.find("'", i + 2, min(n, i + 12))
                if end != -1 and "\n" not in src[i:end]:
                    out.append("''")
                    i = end + 1
                    continue

        out.append(ch)
        i += 1

    return "".join(out).splitlines()


def detect_crate_attrs(lib_path: Path) -> tuple[bool, bool, list[str]]:
    """Extracts `(#![no_std], #![forbid(unsafe_code)], clippy_denies)` from `src/lib.rs`."""
    if not lib_path.is_file():
        return False, False, []
    sanitized = "\n".join(
        strip_rust_comments_and_literals(lib_path.read_text(encoding="utf-8", errors="replace"))
    )
    has_no_std = False
    forbid_unsafe = False
    denies: set[str] = set()
    wanted = ("unwrap_used", "expect_used", "panic", "indexing_slicing")

    for attr in RE_INNER_ATTR.findall(sanitized):
        compact = re.sub(r"\s+", "", attr)
        if compact == "no_std" or "no_std" in compact.split(","):
            has_no_std = True
        if "forbid(unsafe_code)" in compact:
            forbid_unsafe = True
        if "deny(" in compact or "forbid(" in compact:
            for lint in wanted:
                if f"clippy::{lint}" in compact or re.search(rf"\b{lint}\b", compact):
                    denies.add(lint)
    return has_no_std, forbid_unsafe, sorted(denies)


def is_test_path(rel_path: Path) -> bool:
    """Returns True for test, bench, or example files excluded from runtime analysis."""
    parts = set(rel_path.parts)
    if parts & {"tests", "benches", "examples"}:
        return True
    name = rel_path.name
    return name in {"tests.rs", "test.rs"} or name.endswith("_tests.rs") or name.startswith("test_")


def scan_rust_file(
    file_path: Path, rel_path: str, counts: dict[str, int], sites: list[PanicSite]
) -> tuple[int, int, int]:
    """Scans one `.rs` file for non-test LOC, unsafe count, index ops, and panic sites.

    Tracks `#[cfg(test)]` scopes using brace depth on sanitized code so unit tests
    embedded inside production modules are excluded accurately.
    """
    raw_text = file_path.read_text(encoding="utf-8", errors="replace")
    raw_lines = raw_text.splitlines()
    code_lines = strip_rust_comments_and_literals(raw_text)

    prod_loc = 0
    unsafe_count = 0
    index_count = 0

    brace_depth = 0
    pending_cfg_test = False
    in_cfg_test = False
    cfg_test_depth: int | None = None
    in_test_fn = False

    for idx, code in enumerate(code_lines):
        stripped = code.strip()
        if not stripped:
            continue

        # Detect start of a `#[cfg(test)]` module or item.
        if not in_cfg_test and RE_CFG_TEST.search(stripped):
            pending_cfg_test = True
            # Handle inline `#[cfg(test)] mod tests {` on the same line.
            if "{" not in stripped:
                continue

        opens = stripped.count("{")
        closes = stripped.count("}")

        if pending_cfg_test:
            pending_cfg_test = False
            if opens > 0:
                in_cfg_test = True
                cfg_test_depth = brace_depth
            elif stripped.endswith(";"):
                # External module declaration `#[cfg(test)] mod tests;`.
                continue
            else:
                # Single-item attribute (rare); treat next braced block as test scope.
                in_test_fn = True
                cfg_test_depth = brace_depth

        if in_cfg_test or in_test_fn:
            brace_depth += opens - closes
            if cfg_test_depth is not None and brace_depth <= cfg_test_depth:
                in_cfg_test = False
                in_test_fn = False
                cfg_test_depth = None
            continue

        prod_loc += 1
        unsafe_count += len(RE_UNSAFE.findall(stripped))

        # Ignore attribute lines (`#[...]`, `#![...]`) when scanning panics/indexing.
        is_attr = stripped.startswith("#[") or stripped.startswith("#![")
        if not is_attr:
            raw_snippet = raw_lines[idx].strip()[:140] if idx < len(raw_lines) else stripped[:140]
            for kind, pat in EXPLICIT_PATTERNS:
                hits = len(pat.findall(stripped))
                if hits:
                    counts[kind] = counts.get(kind, 0) + hits
                    sites.append(
                        PanicSite(kind=kind, path=rel_path, line=idx + 1, snippet=raw_snippet)
                    )
            for m in RE_INDEX_EXPR.finditer(stripped):
                ident = m.group(1)
                if ident not in INDEX_SKIP_IDENTS:
                    index_count += 1

        brace_depth += opens - closes

    return prod_loc, unsafe_count, index_count


def classify_tier(report: CrateReport) -> str:
    """Assigns objective audit tier (`A`, `B`, `C`, `NON_RUNTIME`, or `MISSING`)."""
    if report.bucket == "MISSING":
        return "MISSING"
    if report.bucket != "CORE_RUNTIME":
        return "NON_RUNTIME"
    if report.explicit_total == 0:
        return "A"
    if report.explicit_total <= TIER_B_MAX_EXPLICIT_SITES:
        return "B"
    return "C"


def scan_crate(
    name: str,
    version: str,
    criteria: list[str],
    bucket: str,
    manifest_path: Path | None,
) -> CrateReport:
    """Scans all non-test Rust sources under `<crate>/src/` and returns a `CrateReport`."""
    report = CrateReport(name=name, version=version, criteria=criteria, bucket=bucket, tier="MISSING")
    if manifest_path is None or not manifest_path.is_file():
        report.bucket = "MISSING"
        report.error = "Source manifest missing from local Cargo registry cache"
        return report

    crate_dir = manifest_path.parent
    src_dir = crate_dir / "src"
    report.source_dir = str(crate_dir)
    report.has_build_rs = (crate_dir / "build.rs").is_file()
    report.has_no_std, report.forbid_unsafe, report.clippy_denies = detect_crate_attrs(
        src_dir / "lib.rs"
    )

    if not src_dir.is_dir():
        report.error = "No src/ directory found"
        report.tier = classify_tier(report)
        return report

    for root, dirs, files in os.walk(src_dir):
        # Prune non-runtime directories early.
        dirs[:] = sorted(d for d in dirs if d not in {"tests", "benches", "examples"})
        for fname in sorted(files):
            if not fname.endswith(".rs"):
                continue
            fpath = Path(root) / fname
            rel = fpath.relative_to(crate_dir)
            if is_test_path(rel):
                continue
            loc, u_cnt, idx_cnt = scan_rust_file(fpath, rel.as_posix(), report.counts, report.sites)
            report.prod_loc += loc
            report.unsafe_count += u_cnt
            report.index_count += idx_cnt

    report.tier = classify_tier(report)
    return report


def render_markdown(reports: list[CrateReport], generated_at: str) -> str:
    """Formats the complete evidence report as GitHub-flavored Markdown."""
    lines: list[str] = [
        "# Automated `panic-free` Static Evidence Review (`cargo-vet`)",
        "",
        f"- **Generated:** `{generated_at}`",
        "- **Scanner:** `scripts/vet_panic_review.py` (stdlib-only, comment/string/raw-string/`#[cfg(test)]`-aware)",
        "- **Scope:** All `supply-chain/config.toml` exemptions requiring `panic-free` (read-only; no files in `supply-chain/` modified)",
        "- **Note:** Static evidence only — `index` counts are heuristic and explicit sites inside `const` contexts or invariant-guarded branches require reviewer confirmation before certifying `panic-free`.",
        "",
    ]

    by_tier = {
        "A": [r for r in reports if r.tier == "A"],
        "B": [r for r in reports if r.tier == "B"],
        "C": [r for r in reports if r.tier == "C"],
        "PROC_MACRO": [r for r in reports if r.bucket == "PROC_MACRO"],
        "OPTIONAL_FEATURE": [r for r in reports if r.bucket == "OPTIONAL_FEATURE"],
        "MISSING": [r for r in reports if r.bucket == "MISSING"],
    }

    lines += [
        "## Summary",
        "",
        "| Bucket / Tier | Count | Description |",
        "| :--- | ---: | :--- |",
        f"| **CORE_RUNTIME — Tier A** | **{len(by_tier['A'])}** | `0` explicit panic/unwrap/expect/unreachable/todo/assert sites |",
        f"| **CORE_RUNTIME — Tier B** | **{len(by_tier['B'])}** | `1..={TIER_B_MAX_EXPLICIT_SITES}` explicit sites (all locations listed below) |",
        f"| **CORE_RUNTIME — Tier C** | **{len(by_tier['C'])}** | `>{TIER_B_MAX_EXPLICIT_SITES}` explicit sites (keep exempted or rely on caller guards) |",
        f"| **PROC_MACRO** | **{len(by_tier['PROC_MACRO'])}** | Compile-time only (not linked into deployed runtime) |",
        f"| **OPTIONAL_FEATURE** | **{len(by_tier['OPTIONAL_FEATURE'])}** | Pulled only via `--all-features` (not in default Core-16 `no_std`) |",
        f"| **MISSING** | **{len(by_tier['MISSING'])}** | Missing source in local Cargo cache |",
        f"| **Total** | **{len(reports)}** | |",
        "",
    ]

    def add_table(title: str, items: list[CrateReport]) -> None:
        lines.append(f"## {title} ({len(items)})")
        lines.append("")
        if not items:
            lines.append("_None._")
            lines.append("")
            return
        lines.append(
            "| Crate | Ver | LOC | `no_std` | `unsafe` | `build.rs` | Explicit | `unw` | `exp` | `pan` | `unr` | `tod` | `asr` | `idx~` | Clippy Denies |"
        )
        lines.append(
            "| :--- | :--- | ---: | :---: | ---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | :--- |"
        )
        for r in sorted(items, key=lambda x: (x.explicit_total, x.prod_loc, x.name)):
            c = r.counts
            u_str = "forbid" if r.forbid_unsafe else str(r.unsafe_count)
            denies = ", ".join(r.clippy_denies) if r.clippy_denies else "—"
            lines.append(
                f"| `{r.name}` | `{r.version}` | {r.prod_loc} | {'yes' if r.has_no_std else 'no'} | "
                f"{u_str} | {'yes' if r.has_build_rs else 'no'} | **{r.explicit_total}** | "
                f"{c.get('unwrap', 0)} | {c.get('expect', 0)} | {c.get('panic', 0)} | "
                f"{c.get('unreachable', 0)} | {c.get('todo', 0) + c.get('unimplemented', 0)} | "
                f"{c.get('assert', 0)} | {r.index_count} | {denies} |"
            )
        lines.append("")

    add_table("CORE_RUNTIME — Tier A (Zero Explicit Panic Sites)", by_tier["A"])
    add_table(f"CORE_RUNTIME — Tier B (1–{TIER_B_MAX_EXPLICIT_SITES} Explicit Sites)", by_tier["B"])
    if by_tier["B"]:
        lines.append("### Tier B Exact Site Listing (All Sites)")
        lines.append("")
        for r in sorted(by_tier["B"], key=lambda x: (x.explicit_total, x.name)):
            lines.append(f"#### `{r.name} {r.version}` ({r.explicit_total} explicit sites)")
            for s in r.sites:
                lines.append(f"- `{s.path}:{s.line}` (`{s.kind}`): `{s.snippet}`")
            lines.append("")

    add_table(f"CORE_RUNTIME — Tier C (>{TIER_B_MAX_EXPLICIT_SITES} Explicit Sites)", by_tier["C"])
    if by_tier["C"]:
        lines.append(f"### Tier C Sample Sites (first {MAX_SITES_LARGE_BUCKET} per crate)")
        lines.append("")
        for r in sorted(by_tier["C"], key=lambda x: (x.explicit_total, x.name)):
            lines.append(
                f"<details><summary><code>{r.name} {r.version}</code> — {r.explicit_total} explicit sites</summary>\n"
            )
            for s in r.sites[:MAX_SITES_LARGE_BUCKET]:
                lines.append(f"- `{s.path}:{s.line}` (`{s.kind}`): `{s.snippet}`")
            if len(r.sites) > MAX_SITES_LARGE_BUCKET:
                lines.append(f"- _... {len(r.sites) - MAX_SITES_LARGE_BUCKET} more sites omitted._")
            lines.append("\n</details>\n")

    add_table("Non-Runtime — PROC_MACRO (Compile-Time Only)", by_tier["PROC_MACRO"])
    add_table("Non-Runtime — OPTIONAL_FEATURE (--all-features Only)", by_tier["OPTIONAL_FEATURE"])

    if by_tier["MISSING"]:
        lines.append("## Missing Sources")
        lines.append("")
        for r in by_tier["MISSING"]:
            lines.append(f"- `{r.name} {r.version}`: {r.error}")
        lines.append("")

    return "\n".join(lines)


def run_self_test() -> int:
    """Runs unit self-tests verifying lexing, `#[cfg(test)]` skipping, and classification."""
    # 1. Nested block comments, line comments, raw strings, normal strings, char literals.
    sample = '''
    pub fn ok(x: &[u8]) -> u8 {
        let s = "x.unwrap() panic!(\\"nope\\")";
        let rs = r#"foo.expect("no") unreachable!()"#;
        let _c = '"';
        // x.unwrap()
        /* outer panic!() /* nested todo!() */ still outer unimplemented!() */
        let _ = (s, rs);
        debug_assert!(x.len() > 0);
        x[0]
    }
    #[cfg(test)]
    mod tests {
        #[test]
        fn t() {
            let v: Option<u8> = None;
            v.unwrap();
            assert_eq!(1, 1);
        }
    }
    '''
    with tempfile.TemporaryDirectory() as td:
        p = Path(td) / "lib.rs"
        p.write_text(sample, encoding="utf-8")
        counts: dict[str, int] = {}
        sites: list[PanicSite] = []
        loc, u_cnt, idx_cnt = scan_rust_file(p, "src/lib.rs", counts, sites)
        assert counts == {}, f"expected zero explicit sites, got {counts} / {sites}"
        assert u_cnt == 0, f"expected 0 unsafe, got {u_cnt}"
        assert idx_cnt == 1, f"expected 1 index op (x[0]), got {idx_cnt}"
        assert loc > 0

        # 2. Real explicit panic sites outside cfg(test) must be caught with exact lines.
        bad = "pub fn f(o: Option<u8>) -> u8 {\n    let a = o.unwrap();\n    assert!(a > 0);\n    unreachable!();\n}\n"
        p2 = Path(td) / "bad.rs"
        p2.write_text(bad, encoding="utf-8")
        c2: dict[str, int] = {}
        s2: list[PanicSite] = []
        scan_rust_file(p2, "src/bad.rs", c2, s2)
        assert c2 == {"unwrap": 1, "assert": 1, "unreachable": 1}, f"unexpected counts: {c2}"
        assert [(s.kind, s.line) for s in s2] == [
            ("unwrap", 2),
            ("assert", 3),
            ("unreachable", 4),
        ]

        # 3. Tier classification invariants.
        r_a = CrateReport("a", "1.0.0", ["panic-free"], "CORE_RUNTIME", "MISSING")
        assert classify_tier(r_a) == "A"
        r_b = CrateReport("b", "1.0.0", ["panic-free"], "CORE_RUNTIME", "MISSING", counts={"unwrap": 3})
        assert classify_tier(r_b) == "B"
        r_c = CrateReport("c", "1.0.0", ["panic-free"], "CORE_RUNTIME", "MISSING", counts={"unwrap": 20})
        assert classify_tier(r_c) == "C"
        r_m = CrateReport("m", "1.0.0", ["panic-free"], "PROC_MACRO", "MISSING", counts={"unwrap": 99})
        assert classify_tier(r_m) == "NON_RUNTIME"

    print("vet_panic_review.py self-test: ALL PASSED")
    return 0


def main(argv: list[str]) -> int:
    """CLI entrypoint for automated `panic-free` static evidence reporting."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--config", default="supply-chain/config.toml", help="Path to cargo-vet config.toml"
    )
    parser.add_argument("--format", choices=("markdown", "json"), default="markdown")
    parser.add_argument("--out", help="Write report to this file instead of stdout")
    parser.add_argument("--only-runtime", action="store_true", help="Include CORE_RUNTIME crates only")
    parser.add_argument("--self-test", action="store_true", help="Run internal unit tests and exit")
    args = parser.parse_args(argv)

    if args.self_test:
        return run_self_test()

    repo_root = Path.cwd()
    config_path = Path(args.config)
    exemptions = parse_exemptions(config_path)

    # Query both full `--all-features` graph and default Core-16 graph to classify reachability.
    meta_all = run_cargo_metadata(repo_root, ["--all-features"])
    meta_default = run_cargo_metadata(repo_root, ["--no-default-features"])

    manifest_map: dict[tuple[str, str], Path] = {}
    proc_macro_set: set[tuple[str, str]] = set()
    for p in meta_all["packages"]:
        key = (p["name"], p["version"])
        manifest_map[key] = Path(p["manifest_path"])
        if any("proc-macro" in t.get("kind", []) for t in p["targets"]):
            proc_macro_set.add(key)

    core_rt_default, core_macro_default = collect_reachable_packages(
        meta_default, CORE16_CRATES, allow_proc_macro_edges=True
    )
    _, core_macro_all = collect_reachable_packages(
        meta_all, CORE16_CRATES, allow_proc_macro_edges=True
    )

    reports: list[CrateReport] = []
    for name, version, crit in exemptions:
        key = (name, version)
        if key in proc_macro_set or key in core_macro_default or (
            key in core_macro_all and key not in core_rt_default
        ):
            bucket = "PROC_MACRO"
        elif key in core_rt_default:
            bucket = "CORE_RUNTIME"
        else:
            bucket = "OPTIONAL_FEATURE"
        rep = scan_crate(name, version, crit, bucket, manifest_map.get(key))
        if args.only_runtime and rep.bucket != "CORE_RUNTIME":
            continue
        reports.append(rep)

    generated_at = dt.datetime.now(dt.timezone.utc).astimezone().isoformat(timespec="seconds")
    if args.format == "json":
        payload = {
            "generated_at": generated_at,
            "crates": [
                {
                    **dataclasses.asdict(r),
                    "explicit_total": r.explicit_total,
                }
                for r in reports
            ],
        }
        output = json.dumps(payload, indent=2) + "\n"
    else:
        output = render_markdown(reports, generated_at)

    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(output, encoding="utf-8")
        print(f"Wrote {out_path} ({len(reports)} crates scanned)")
    else:
        sys.stdout.write(output)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
