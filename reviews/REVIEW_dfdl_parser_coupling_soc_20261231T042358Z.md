# Multi-Domain Review — `dfdl-parser` Coupling Quality & Separation of Concerns (Wave 2)

- **Timestamp (UTC):** `2026-12-31T04:23:58Z`
- **Crate:** `crates/dfdl-parser` (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`)
- **Garde-fous:** Aucune modification sur `Cargo.toml` racine.

---

## 1. Métriques Avant / Après

| Métrique | Avant | Après | Delta |
| :--- | ---: | ---: | ---: |
| Fichiers prod `.rs` (`src/`) | 39 | 49 | +10 |
| Code prod LOC | 24 035 | 25 135 | +1 100 (+4,6 %, headers/contexts) |
| Fichiers > 1 300 code LOC | **7** | **0** | **-7** |
| Plus gros fichier prod (code LOC) | `binary.rs` (1 734) | `groups/sequence.rs` (1 197) | **-537** (-31 %) |
| **Fonctions à 7 paramètres** | **8** | **0** | **-8** |
| Fonctions à ≥ 6 paramètres | **27** | **13** | **-14** (-52 %) |
| `#[allow(...)]` ajoutés en prod | — | **0** | — |
| Régressions workspace (23 crates) | — | **0** | — |

---

## 2. Changements réalisés

1. **Découpage des 7 fichiers > 1 300 code LOC :**
   - `binary.rs` (1 734 LOC) → [binary/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/binary/mod.rs), [packed.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/binary/packed.rs), [float_bool_hex.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/binary/float_bool_hex.rs).
   - `element/mod.rs` (1 637 LOC) → [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/mod.rs) + [element/separated.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/separated.rs).
   - `text/parse_scalar.rs` (1 593 LOC) → [parse_scalar/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/parse_scalar/mod.rs), [numeric.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/parse_scalar/numeric.rs), [decode.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/parse_scalar/decode.rs).
   - `text/escape.rs` (1 505 LOC) → [escape/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/escape/mod.rs) + [byte_delimited.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/text/escape/byte_delimited.rs).
   - `delimiters/scanning.rs` (1 447 LOC) → [scanning/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/delimiters/scanning/mod.rs) + [peeks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/delimiters/scanning/peeks.rs).
   - `lib.rs` (1 438 LOC) → [lib.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/lib.rs) + [engine_props.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/engine_props.rs).
   - `element/occurrence/nil.rs` (1 313 LOC) → [nil/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/occurrence/nil/mod.rs), [text.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/occurrence/nil/text.rs), [binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/occurrence/nil/binary.rs).
2. **Élimination des 8 fonctions à 7 paramètres (`8 → 0`) :**
   - `decode_text_numeric` & `decode_text_calendar` (7→3 via `TextScalarDecodeTarget`).
   - `try_match_nil_text` & `try_match_nil_binary` (7→4 via `NilMatchCtx`).
   - `parse_non_element_sequence_member` (7→5 via `SeqMemberTarget`) & `apply_sequence_trailing_separator_policy` (7→3 via `TrailingSepCtx`) dans [sequence.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/groups/sequence.rs).
   - `parse_separators_none_element` (7→4 via `SepNoneElemCtx`).
   - `adjust_prefix_includes_length` (7→3 via `PrefixAdjustCtx`) dans [prefix.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-parser/src/element/checks/prefix.rs).

---

## 3. Revue Multi-Domaine

- **Couplage & SoC :** Tous les fichiers > 1 300 LOC ont disparu (`7 → 0`), et toutes les fonctions à 7 paramètres sont éliminées (`8 → 0`). Les 13 fonctions à 6 paramètres restantes et la consolidation `impl ParserEngine` restent documentées comme améliorations incrémentales futures.
- **Rust / `#![no_std]` / Sûreté :** `#![forbid(unsafe_code)]`, `#![no_std]` + `alloc` vérifié, 0 nouveau `#[allow(...)]`.
- **Sémantique DFDL :** Zéro changement de comportement ; 139/139 tests passent sous `--no-default-features` et `--all-features`.

---

## 4. Vérifications exécutées

| Commande | Résultat |
| :--- | :--- |
| `cargo clippy -p dfdl-parser --all-targets` | **PASS** — 0 warning, 0 error (après retrait des 2 commentaires déplacés) |
| `cargo test -p dfdl-parser --no-default-features` | **PASS** — 139/139 |
| `cargo test -p dfdl-parser --all-features` | **PASS** — 139/139 |
| `cargo check --workspace --all-targets` | **PASS** — 23 crates, 0 warning |
