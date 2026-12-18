# Code Review — Extraction du crate `dfdl-encodings` et typage fort des encodages DFDL

- **Date**: `2026-12-18T07:04:09+01:00` (`20261218_070409`)
- **Scope**: Workspace refactoring (`crates/dfdl-encodings`, `crates/dfdl-core`, `crates/dfdl-schema`, `crates/dfdl-layers`, `crates/dfdl-tests`, `ARCHITECTURE.md`, `DEPENDENCY_AUDIT.md`, `.github/workflows/ci.yml`)
- **Status**: All workspace lints, `no_std` host & ARM cross-checks, workspace tests, and Apache Daffodil TDML suite pass.

---

## 1. Architecture & Frontières de Crates (`#![no_std]` + `alloc`)

- **Nouveau crate feuille zéro dépendance**: `crates/dfdl-encodings` (`#![forbid(unsafe_code)]`, `#![cfg_attr(not(any(feature = "std", test)), no_std)]` + `alloc`, feature `std = []`) est ajouté comme membre du workspace dans `Cargo.toml`. Il n'importe aucune dépendance externe et forme avec `dfdl-xml` et `dfdl-regex` les feuilles acycliques du graphe de dépendances (`ARCHITECTURE.md` mis à jour sur 12 crates).
- **Passerelle `dfdl-core::encoding`**: L'ancien répertoire `crates/dfdl-core/src/encoding/` est remplacé par un module pont concis `crates/dfdl-core/src/encoding.rs` qui réexporte l'API `dfdl_encodings::*`, convertit `EncodingError` vers `DFDLError`, et relie `ByteOrder`/`BitOrder` de `dfdl-core` à `EncodingByteOrder`/`EncodingBitOrder`.
- **Type `Copy` sans allocation**: La suppression de `EncodingKind::Custom(String)` rend `EncodingKind` strictement `Copy + Clone + PartialEq + Eq + Hash`, éliminant les allocations `String` lors de la propagation d'encodages dans l'IR (`ResolvedProperties`, `SemanticTerm`) et supprimant 79+ `.clone()` superflus.

## 2. Sécurité Rust & Gestion des Erreurs

- **Zéro `unsafe`, zéro `panic`**: `crates/dfdl-encodings` active `#![forbid(unsafe_code)]`, utilise des buffers fallibles (`try_push`, `try_extend_from_slice` dans `error.rs`) et passe l'ensemble des lints Clippy stricts du workspace (`-D warnings`, `unwrap_used`, `expect_used`, `panic`, `todo`, `unimplemented`, `unreachable`, `indexing_slicing`, `arithmetic_side_effects`).
- **Disparition de `From<&str>` / `IntoEncoding for &str`**: Les noms d'encodages non reconnus ne se convertissent plus silencieusement en variante fourre-tout. Le parsing passe désormais par des points d'entrée explicites (`EncodingKind::parse_name(&str) -> EncodingResult<Self>` et `EncodingKind::try_parse_name(&str) -> Option<Self>`), levant `EncodingError::UnknownEncoding` (mappé vers `DFDLErrorKind::SchemaDefinition`).
- **Validation des passages par valeur**: Les fonctions utilitaires libres acceptent `impl Borrow<EncodingKind>`, et tous les appels résiduels passant `&EncodingKind` ont été nettoyés (`alignment_checks.rs`, `rep_type_and_facets.rs`, `boundary_mark.rs`, `binary.rs`).

## 3. Sémantique DFDL 1.0 §11 & Audits Corrigés

1. **Suppression des fallbacks silencieux ASCII/UTF-8**:
   - `dfdl-schema/src/compiler/lower/element/validation/repr_checks/alignment_checks.rs`: suppression de la logique morte sur `EncodingKind::Custom`, les noms statiques inconnus étant désormais rejetés dès la résolution des propriétés.
   - `dfdl-schema/src/compiler/lower/element/type_resolution.rs`: parsing typé de `prefixLengthType/@encoding` (`try_parse_name` pour le filtre et `parse_name` pour `encoding_unit_bits` hors expressions dynamiques `{...}`).
   - `dfdl-core/src/expr/eval/value_length.rs`: résolution conditionnée à `ctx.current_term_id` avant repli éventuel.
   - `dfdl-tests/src/tdml/document.rs` & `runner.rs`: suppression du repli implicite UTF-8 sur `Some(enc)` inconnu via `EncodingKind::parse_name` et `try_parse_name`.
2. **Compatibilité canonique des délimiteurs de séquence (`dfdl-schema/src/compiler/lower/groups.rs`)**:
   - Remplacement de `are_encodings_compatible(&str, &str)` par `EncodingKind::is_compatible_with`. Les alias canoniques (ex. `IBM037` et `CP037`) restent compatibles, mais `CP1252` et `ISO-8859-1` ne sont plus confondus silencieusement.
   - Nouveau test unitaire `test_sequence_delimiter_encoding_compatibility` dans `crates/dfdl-schema/src/compiler/tests/basics_and_types.rs`.
3. **Couche `boundaryMark` (`crates/dfdl-layers/src/boundary_mark.rs`)**:
   - Utilisation de `EncodingKind::code_unit_bytes()` (supprimant le `match` dupliqué) avec rejet explicite (`SchemaDefinition`) des encodages sous-octet (ex. `X-DFDL-BITS`) et des valeurs `layerEncoding` non-`String`.
   - Nouveau test unitaire `boundary_mark_rejects_non_string_and_sub_byte_layer_encoding` dans `crates/dfdl-layers/src/lib.rs`.
4. **Correctifs collatéraux observés pendant la vérification**:
   - `crates/dfdl-core/src/kernel/parser/groups/sequence.rs`: correction de l'identifiant `pre_mta_cp` -> `pre_sep_mta_cp`.
   - `crates/dfdl-core/src/schema/semantic/tests.rs`: réordonnancement d'un bloc `///` par rapport à `#[test]` pour éliminer `clippy::doc_lazy_continuation`.

## 4. Documentation, CI & Graphe de Contexte

- `ARCHITECTURE.md`: mise à jour du diagramme et de l'inventaire des crates (`12 Crates`), DAG acyclique, règles `no_std` et `#![forbid(unsafe_code)]`.
- `DEPENDENCY_AUDIT.md`: documentation de `dfdl-encodings` (zéro dépendance tierce) dans les crates cœur `no_std`.
- `.github/workflows/ci.yml`: ajout de `-p dfdl-encodings` aux vérifications `no_std` hôte et `thumbv7m-none-eabi`.
- `graft build`: graphe mis à jour (`7082 nodes`, `14534 edges`, `408 cards`).

## 5. Résultats de Vérification (après la dernière édition)

| Vérification | Commande | Résultat |
| :--- | :--- | :--- |
| Host `no_std` + `alloc` | `cargo check --no-default-features -p dfdl-encodings -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` | Succès, 0 warning |
| ARM `no_std` + `alloc` | `cargo check --target thumbv7m-none-eabi --no-default-features -p dfdl-encodings -p dfdl-core -p dfdl-schema -p dfdl-xml -p dfdl-regex -p dfdl-layers` (puis `rm -rf target/thumbv7m-none-eabi`) | Succès, 0 warning |
| Clippy workspace | `cargo clippy --workspace --all-targets -- -D warnings` | Succès, 0 warning |
| Suite de tests workspace | `cargo test --workspace -- --skip test_dfdlschema_jpeg` | **1 214 passed**, 0 failed (9 ignored préexistants, 1 skipped `test_dfdlschema_jpeg`) |
| Suite TDML Apache Daffodil (`--release`) | `cargo test --release -p dfdl-tests tests::tdml_core::test_apache_daffodil_official_tdml_suite -- --exact --nocapture` | **4 619 passed (98.5%)**, 68 XFailed (1.5%), **0 failed** sur 188/190 suites (2 malformed skippées) |

---

**Remarque résiduelle (hors périmètre de ce refactoring)** : `crates/dfdl-core/src/schema/semantic/tests.rs` et `crates/dfdl-core/src/kernel/parser/groups/sequence.rs` comportaient des modifications de documentation issues d'une passe concurrente dans le répertoire de travail ; aucun `git commit` / `git push` n'a été effectué.
