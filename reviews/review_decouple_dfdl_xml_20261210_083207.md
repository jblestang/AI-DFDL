# Post-Fix Review: Breaking `dfdl-xml` Dependency on `dfdl-core`

- **Timestamp:** 2026-12-10T08:32:07+01:00
- **Architecture:** Option 1 — Pure `#![no_std]` Leaf `dfdl-xml` (`xmlparser` only) ← `dfdl-core` ← downstream crates (`dfdl-schema`, `dfdl-benchmark`, `dfdl-tests`)
- **Reviewers (Domain Perspectives):** Rust Architecture / `no_std` Systems Engineering, DFDL 1.0 / XML Infoset & TDML Conformance

---

## 1. Summary of Structural Changes

### A. Pure Leaf `dfdl-xml` (`xmlparser` only)
- **[crates/dfdl-xml/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/Cargo.toml#L1-L18):** Removed `dfdl-core` dependency and `dfdl-core/std` feature forwarding. Verified via `cargo tree -p dfdl-xml` (`dfdl-xml v0.1.0 -> xmlparser v0.13.6` only).
- **[crates/dfdl-xml/src/error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/error.rs#L1-L162):** Introduced `#![no_std]` + `alloc` primitives `SourceLocation`, `XmlErrorKind` (`Parse`, `NamespaceViolation`, `DisallowedDtd`, `LimitExceeded`, `InternalInvariant`), `XmlErrorMessage`, `XmlError` (implementing `Display` and `core::error::Error`), and `XmlResult<T>`.
- **[crates/dfdl-xml/src/event.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/event.rs#L1-L82):** Introduced owned `XmlQName` with prefix-independent equality/hashing matching XML namespace semantics and updated `QNameRef<'a>`, `Attribute<'a>`, and `XmlEvent<'a>` to use `XmlQName` and `crate::error::SourceLocation`.
- **[crates/dfdl-xml/src/reader.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/reader.rs#L1-L1390):** Replaced `dfdl_core` imports with internal panic-free `get_checked`/`try_push` helpers and mapped errors to exact `XmlErrorKind` variants while preserving every diagnostic string verbatim (crucial for anti-XXE DTD and namespace TDML matching).
- **[crates/dfdl-xml/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-xml/src/lib.rs#L1-L18):** Exported `error` module types cleanly with `#![warn(missing_docs)]` satisfied.

### B. Inverted `dfdl-core` → `dfdl-xml` Bridge
- **[crates/dfdl-core/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml#L10-L18):** Added `dfdl-xml = { path = "../dfdl-xml", default-features = false }` and wired `std = ["dfdl-regex/std", "dfdl-xml/std"]`.
- **[crates/dfdl-core/src/types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs#L268-L310):** Replaced duplicate `SourceLocation` definition with `pub use dfdl_xml::SourceLocation;` and implemented `From<XmlQName>`, `From<&XmlQName>`, `From<QNameRef<'_>>`, and `PartialEq<XmlQName>` for `QName`.
- **[crates/dfdl-core/src/error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/error.rs#L164-L184):** Implemented `From<dfdl_xml::XmlError> for DFDLError`, mapping `NamespaceViolation | DisallowedDtd` → `DFDLErrorKind::SchemaDefinition`, `LimitExceeded` → `ImplementationLimit`, preserving zero-allocation `Static` vs `Allocated` messages and `SourceLocation`.
- **[crates/dfdl-core/src/kernel/unparser/groups.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups.rs#L2131-L2136):** Annotated `Ok::<_, crate::error::DFDLError>(...)` where adding `From<XmlError>` introduced a second `From<_>` candidate for `?` type inference.

### C. Downstream Updates & Unused Dependencies
- Updated 4 `&XmlQName` helper parameters in [compiler.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs#L30-L33), [schema_doc/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc/mod.rs#L77-L84), [elements.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L441-L449), and [annotations.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L211-L219).
- Updated 4 direct `XmlReader` error-kind assertions in [sections_a_to_f.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-tests/src/tests/sections_a_to_r/sections_a_to_f.rs#L134-L176) to `XmlErrorKind`.
- Removed unused `dfdl-xml` dependencies from [crates/dfdl-example/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/Cargo.toml#L9-L11) and [crates/dfdl-payload-generator/Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-payload-generator/Cargo.toml#L9-L12).

---

## 2. Domain Review Findings

1. **Error & TDML Diagnostic Preservation:** Mapping `XmlErrorKind::NamespaceViolation` and `XmlErrorKind::DisallowedDtd` → `DFDLErrorKind::SchemaDefinition` and preserving static anti-XXE / prefix-binding strings verbatim passed the full Apache Daffodil TDML suite and DFDLSchemas (`185 passed; 0 failed`) without any regression.
2. **Panic-Free & `#![no_std]` Contracts:** `dfdl-xml` remains `#![no_std]` + `alloc` with 0 panics, checked `slice.get` / `Vec::try_reserve(1)`, and passes `cargo check -p dfdl-xml --no-default-features` and `cargo check -p dfdl-core --lib --no-default-features`.
3. **Zero Unnecessary Downstream Churn:** Re-exporting `dfdl_xml::SourceLocation` from `dfdl-core::types` and providing `From<XmlError>` kept all 21 `reader.next_event()?` calls unchanged.

---

## 3. Observed Verification Results

- `cargo tree -p dfdl-xml`: only `xmlparser v0.13.6` (zero `dfdl-core` dependency).
- `cargo check -p dfdl-xml --no-default-features` & `cargo check -p dfdl-core --lib --no-default-features`: **passed**.
- `cargo clippy -p dfdl-xml -p dfdl-schema --all-targets -- -D warnings`: **passed** (0 warnings).
- `cargo test --release -p dfdl-xml -p dfdl-schema -p dfdl-benchmark -p dfdl-example -p dfdl-dump -p dfdl-jit -p dfdl-payload-generator -p dfdl-layers -p dfdl-regex`: **all passed**:
  - `dfdl-xml`: `10 passed; 0 failed`
  - `dfdl-schema`: `190 passed; 0 failed`
  - `dfdl-benchmark`: `16 passed; 0 failed`
  - `dfdl-dump`: `11 passed; 0 failed; 2 ignored`
  - `dfdl-example`: `6 + 7 + 29 + 9 passed; 0 failed`
  - `dfdl-jit`: `16 + 1 + 2 passed; 0 failed` (`4 + 1` ignored)
  - `dfdl-layers`: `11 passed; 0 failed`
  - `dfdl-payload-generator`: `1 + 20 passed; 0 failed`
  - `dfdl-regex`: `18 passed; 0 failed`
- `cargo test --release -p dfdl-tests`: **passed** (`185 passed; 0 failed; 2 ignored`).
- `cargo test --doc -p dfdl-core --release`: **passed** (`4 passed; 0 failed`).
- `graft build`: **passed** (`5563` nodes, `10399` edges, `316` files).
- **Note on `dfdl-core --tests`:** Unit tests inside `dfdl-core` (`cargo test -p dfdl-core --lib`) were not run because unrelated concurrent `SpinMutex` `unsafe` edits in `crates/dfdl-core/src/expr/eval/functions/registry.rs` and `crates/dfdl-core/src/kernel/layer.rs` fail `cfg(test)` compilation under `#![forbid(unsafe_code)]`.
