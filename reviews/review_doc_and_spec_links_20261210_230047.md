# Documentation & Normative Spec-Link Review — AI-DFDL Workspace

- **Date:** 2026-12-10 23:00:47
- **Scope:** All 11 workspace crates (268 production `.rs` files) + [SPEC_MAPPING.md](file:///Users/jean-baptiste/AI-DFDL/SPEC_MAPPING.md)
- **Diff Footprint:** `269 files changed` (`+724 / -187`), strictly documentation comments (`//!`, `///`) and Markdown; **0 executable code lines changed**.

---

## 1. Rustdoc Warnings Fixed (`-D warnings`)

Fixed all public and `--document-private-items` rustdoc warnings across the workspace:

- **Unresolved intra-doc links & private-link warning in `dfdl-core`:** qualified cross-module symbols in [expr/eval/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs#L3), [context.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/context.rs#L129), [namespace.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/functions/namespace.rs#L107), [scope.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/scope.rs#L54), [query.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs#L64), [delimiters/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/delimiters/mod.rs#L37), [kernel/parser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L73), [zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/numbers/zoned.rs#L242), [kernel/unparser/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs#L75), [ir/properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L106), and [types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/types.rs#L439); escaped `#[cfg(test)]`-gated symbols in [numbers/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/numbers/mod.rs#L152) and [numbers/pattern.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/numbers/pattern.rs#L1119).
- **Other workspace crates:** escaped `MAX_LOOKAROUND_DEPTH` in [dfdl-regex/src/error.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-regex/src/error.rs#L154); wrapped bare URL in `<...>` in [xsd_ast.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs#L303); qualified `JitRecordLayout` in [optimizer.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-jit/src/optimizer.rs#L3); qualified `DFDLError` across [dfdl-example/src/lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/src/lib.rs#L98-L185); and wrapped ADEXP syntax `<placeholder>` tags in backticks in [adexp.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-example/src/adexp.rs#L22-L126).

---

## 2. Stale Docs & Mismapped OGF GFD-R-P.240 Section Citations Fixed

Corrected misattached/duplicated doc comments and ~80 mismapped OGF GFD-R-P.240 section references across `dfdl-core` and `dfdl-schema`:

- **Stale/duplicated docs fixed:**
  - Replaced misattached `decode_zoned_digit` docstring on `decode_ebcdic_alternate_negative_digit` in [zoned.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/numbers/zoned.rs#L9).
  - Removed duplicated docstring paragraph on `lookup_dfdl_property` in [properties.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/properties.rs#L1415).
- **Systematically corrected section citations:**
  - Expressions / XPath / Functions / Paths / `UnqualifiedPathStepPolicy`: `§23.*` → `§6.1` / `§6.3.2` / `§18` / `§18.1` / `§18.2` / `§18.4` / `§18.5.x` (preserving true `§23` Optional Features).
  - Text Zoned Numbers (`TextNumberRep::Zoned`, `textZonedSignStyle`): `§13.7.2` / `§13.7.3` → `§13.6` / `§13.6.2` (and `decimalSigned` → `§13.5`).
  - Validation (`ValidationMode` & validation errors): `§21` → `§9.6`.
  - Byte/Bit Order (`bitOrder` boundary checks): `§11.2` → `§11.3` / `§11.4` (preserving true `§11.2.1` `encodingErrorPolicy`).
  - Mandatory Text Alignment (MTA): `§12.1.4` → `§12.1.2`.
  - Unparser Suspensions / Augmentation: `§20` → `§9.7` / `§17` / `§18.6`.
  - `lengthKind="prefixed"` (`PrefixLengthDescriptor`): `§12.3.5` → `§12.3.4` in [enums.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/enums.rs#L665).

---

## 3. Standardized `//!` Module Headers & Verified Standard Links (268 / 268 Files)

Added missing `//!` headers on the 5 unheaded files ([layer_test_mocks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer_test_mocks.rs#L1), [choice.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/choice.rs#L1), [emptiness.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/emptiness.rs#L1), [ordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/ordered.rs#L1), [unordered.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/unordered.rs#L1)) and appended standardized `//! Normative reference:` / `//! Standard reference:` lines across **all 268 production `.rs` files** linking directly to:

- Verified OGF GFD-R-P.240 HTML section anchors (`https://daffodil.apache.org/docs/dfdl/#_Toc62570...`),
- W3C XML 1.0, Namespaces in XML 1.0, XML Schema 1.0 Part 1/2, XPath 2.0, XPath 2.0 Functions & Operators,
- Apache Daffodil Extensions, Layers, TDML, and UDF specifications,
- Domain specs where applicable (RFC 4648/1952/791/5322, BCP 47, IANA Time Zone Database, Unicode LDML Dates/Numbers, IEEE 754, FakeTDL, PCAP).

Updated [SPEC_MAPPING.md](file:///Users/jean-baptiste/AI-DFDL/SPEC_MAPPING.md) with matching clickable anchors and current workspace module paths.

---

## 4. Verification Results

- **Anchor & diff integrity check:** `268/268` production `.rs` files + `SPEC_MAPPING.md` verified (`760` DFDL 1.0 `#_Toc...` anchor links checked against the live OGF GFD-R-P.240 TOC, `0` errors); `git diff -U0 -- crates/` confirmed `0` executable/non-doc lines modified.
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace`: **passed** (0 warnings).
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items`: **passed** (0 warnings).
- `cargo check --workspace --tests`: **passed** (0 warnings).
- `cargo test --doc --workspace`: **passed** (`dfdl_core`: 4 passed, 0 failed; remaining 10 crates: 0 doctests, 0 failed).
