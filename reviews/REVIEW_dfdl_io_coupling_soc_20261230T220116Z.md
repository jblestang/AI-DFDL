# Revue Couplage, Séparation des Préoccupations & Multi-Domaines — `dfdl-io` (P0–P3)

- **Date (UTC)** : `2026-12-30T22:01:16Z`
- **Crate ciblé** : `crates/dfdl-io`
- **Périmètre** : P0 (encapsulation `Checkpoint` + `codec/mod.rs` pure façade), P1 (découpage `io/bitstream.rs`), P2 (découpage `codec/packed.rs` + suppression des duplications), P3 (unification `source.rs`/`sink.rs` + découpage `codec/decimal.rs` + documentation `ibm390.rs`).
- **Contraintes respectées** : `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, zéro régression d'API publique.

---

## 1. Métriques Avant / Après

| Métrique | Avant | Après | Évolution |
| --- | ---: | ---: | --- |
| Fichiers `.rs` dans `crates/dfdl-io/src` | 11 | 19 | +8 fichiers cohésifs |
| LOC totales | 6 043 | 6 114 | +71 (en-têtes/tests ajoutés) |
| LOC code de production | 2 584 | 2 608 | Stable (24 LOC net pour les nouveaux constructeurs/tests/façades) |
| Plus gros fichier prod code | **1 001** (`io/bitstream.rs`) | **657** (`io/bitstream/reader.rs`) | **−34,4 %** |
| Cycles top-level / sous-modules | 0 / 0 | **0 / 0** | Maintenu |
| Fonctions dans `codec/mod.rs` | 1 (`decode_binary_boolean_bits`) | **0** | Pure façade |
| Champs writer exposés en `pub` sur `Checkpoint` | **2** (`writer_bit_buf`, `writer_bits_in_buf`) | **0** (`pub(crate)`) | Invariant scellé |
| Double `parse_packed_sign_codes` dans `comp3` | Présent | **Supprimé** | 1 seule passe |
| Duplication `i64::MIN` (`comp3` ↔ `ibm4690`) | Présente | **Supprimée** | `parse_signed_digits_to_i64` unique |

---

## 2. Changements Réalisés

### P0 — Encapsulation de `Checkpoint` & pure façade `codec/mod.rs`
- Dans [traits.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/io/traits.rs) : `writer_bit_buf` et `writer_bits_in_buf` passés en `pub(crate)` avec `Checkpoint::for_reader` (`pub const fn`) et `Checkpoint::for_writer` (`pub(crate) const fn`, clampant `writer_bits_in_buf` à `0..=7`).
- Création de [boolean.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/boolean.rs) (incluant `test_decode_binary_boolean_bits_all_modes`) ; [codec/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/mod.rs) réduit à une pure façade de ré-exports (**0 fonction**).

### P1 — Séparation lecture / écriture de `io/bitstream.rs`
- Remplacement de `io/bitstream.rs` (`1 001` LOC prod) par :
  - [bitstream/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/io/bitstream/mod.rs) (`bit_mask_u64`, ré-exports, suite de tests)
  - [bitstream/reader.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/io/bitstream/reader.rs) (`BitReader<S>` + `BitCursor`, utilise `Checkpoint::for_reader`)
  - [bitstream/writer.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/io/bitstream/writer.rs) (`BitWriter<W>` + `BitCursor`, utilise `Checkpoint::for_writer`)

### P2 — Découpage de `codec/packed.rs` & déduplication
- Remplacement de `codec/packed.rs` (`501` LOC prod) par :
  - [packed/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/packed/mod.rs) (helper partagé `parse_signed_digits_to_i64` + tests des bornes `i64::MIN`/`i64::MAX`/overflow et single-pass `comp3`)
  - [packed/comp3.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/packed/comp3.rs) (`decode_packed_digits_and_sign`, `decode_packed_decimal_with_signs` en passe unique sans double parsing de `binaryPackedSignCodes`)
  - [packed/bcd.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/packed/bcd.rs)
  - [packed/ibm4690.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/packed/ibm4690.rs) (délègue à `super::parse_signed_digits_to_i64`)

### P3 — Cohérence `source.rs`/`sink.rs`, découpage `codec/decimal.rs` & note `ibm390.rs`
- [source.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/io/source.rs) : extraction de `BoundedSource::checked_elapsed()` et harmonisation des `ParseKind` (`InsufficientData` pour dépassement de région sur `read_byte` et `read_bytes`, `InputSourceError` pour alignement sur `set_position`).
- [sink.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/io/sink.rs) : extraction de `require_aligned_byte_offset(pos)` harmonisant `UnparseKind::OutputSinkError` entre `FixedSliceByteSink` et `VecByteSink`.
- `codec/decimal.rs` → [decimal/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/decimal/mod.rs), [decimal/radix.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/decimal/radix.rs), [decimal/str_math.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/decimal/str_math.rs).
- [ibm390.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-io/src/codec/ibm390.rs) : note explicite documentant pourquoi `decode_ibm390_f64` est infaillible contrairement à `decode_ibm390_f32`.

---

## 3. Revue Multi-Domaines

### Architecture & Couplage
- **Points forts** : zéro cycle ; invariant interne `writer_bits_in_buf < 8` protégé par le système de modules Rust ; séparation nette lecture/écriture et des 3 familles packed DFDL §13.7.1 ; suppression du double parsing `parse_packed_sign_codes`.
- **Piste future mineure** : `io/byte_order.rs` (`46` LOC prod) pourrait rester à sa place actuelle (API stable utilisée par 13 crates via `dfdl_core::io`) ou être déplacé si un chantier dédié réorganise `codec`/`io`.

### Rust, `#![no_std]` & Sécurité
- **Points forts** : `#![no_std]` + `alloc` et `#![forbid(unsafe_code)]` conservés ; `clippy --all-targets -- -D warnings` propre sur `--no-default-features` et `--all-features` ; vérification explicite des `ErrorClass` (`ParseKind::InsufficientData`, `ParseKind::InputSourceError`, `UnparseKind::OutputSinkError`) ajoutée aux tests.
- **Isolation Git & Graft** : `git status --short` vérifié propre (aucun crate local-only suivi) ; index Graft reconstruit (`9 267` nœuds, `15 933` arêtes, `579` cartes).

---

## 4. Résultats de Vérification

| Commande | Résultat |
| --- | --- |
| `cargo check -p dfdl-io --no-default-features` | PASS (0 warning) |
| `cargo clippy -p dfdl-io --all-targets --no-default-features -- -D warnings` | PASS (0 warning) |
| `cargo clippy -p dfdl-io --all-targets --all-features -- -D warnings` | PASS (0 warning) |
| `cargo test -p dfdl-io --no-default-features` | PASS (**27/27** unit) |
| `cargo test -p dfdl-io --all-features` | PASS (**27/27** unit) |
| `cargo test -p dfdl-core --all-features` | PASS (**77/77** unit + **2/2** doc-tests) |
| `cargo check --workspace` | PASS |
| `graft build` | PASS (`9 267` nœuds, `15 933` arêtes) |
