# dfdl-regex

DFDL 1.0 §19 regular expression compiler and ReDoS-bounded backtracking bytecode VM (`#![no_std]` + `alloc`).

## Overview & Architecture Role

- **Workspace layer:** Layer 0 — leaf crate (no internal workspace dependencies; see [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md)).
- **Environment:** `#![no_std]` + `alloc` by default, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`.
- **Responsibilities:** Implements the inclusive Java 7 ∩ ICU regular expression subset (UTS #18 Level 1) for `dfdl:lengthKind="pattern"`, pattern-based `dfdl:assert`/`dfdl:discriminator`, and W3C XML Schema 1.0 `xs:pattern` facet validation.
- **Key invariants:**
  - Rejects DFDL Table 68 disallowed constructs (such as `\N{...}`, `\X`, `\Uhhhhhhhh`, `(?#...)`, `(?w)`, `(?d)`, `(?u)`, `(?U)`, and `\p{java...}`) and warns on non-portable `\w`/`\W`.
  - Bounds VM execution steps (`CompileOptions::max_steps`), lookaround recursion, and backtracking/undo stacks against ReDoS and stack exhaustion.
  - All match offsets are UTF-8 byte indices aligned on scalar boundaries.
  - DFDL character entities (e.g., `%SP;`, `%NL;`) are not expanded here; callers must resolve them before compiling.

## Key Modules & APIs

- `parser` & `ast`: tokenizer and AST parser enforcing nesting limits and Table 68 rejections.
- `compiler`: lowers ASTs into bytecode (`Program`) with leading-character prefilters (`StartPrefilter`) and `CompileOptions`.
- `unicode`: `#![no_std]` Unicode case-folding, General Category, Script, Block, and POSIX tables.
- `vm`: iterative backtracking bytecode VM with reusable `RegexScratch` buffers.
- `error`: `RegexError`, `RegexErrorKind`, `MatchError`, and `RegexWarning`.

## Features & Dependencies

- **Features:** `default = []`, `std = ["regex-syntax/std"]`.
- **Dependencies:** `regex-syntax` (`0.8`, `default-features = false`, Unicode data features enabled; zero dependency on the `regex` crate).

## Usage / Commands

```bash
cargo check --no-default-features -p dfdl-regex
cargo test -p dfdl-regex
```

## License

Dual-licensed under Apache License 2.0 ([`../../LICENSE-APACHE`](../../LICENSE-APACHE)) or MIT ([`../../LICENSE-MIT`](../../LICENSE-MIT)). See [`../../ARCHITECTURE.md`](../../ARCHITECTURE.md) for the workspace architecture.
