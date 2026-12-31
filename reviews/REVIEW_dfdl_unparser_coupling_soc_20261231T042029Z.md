# Multi-Domain Review — `dfdl-unparser` Coupling Quality & Separation of Concerns (Wave 1)

- **Timestamp (UTC):** `2026-12-31T04:20:29Z`
- **Crate:** `crates/dfdl-unparser` (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`)
- **Garde-fous:** Aucune modification sur `Cargo.toml` racine.

---

## 1. Métriques Avant / Après

| Métrique | Avant | Après | Delta |
| :--- | ---: | ---: | ---: |
| Fichiers prod `.rs` (`src/`) | 33 | 42 | +9 |
| Code prod LOC | 19 255 | 19 962 | +707 (+3,7 %, headers/contexts) |
| **Cycles SCC top-level** (`element ↔ measure`) | **1** (seul cycle prod du workspace !) | **0** | **-1** |
| **`lib.rs` (code LOC)** | **2 969** (record du workspace) | hors top 10 | **>-75 %** |
| Plus gros fichier prod (code LOC) | `lib.rs` (2 969) | `groups/emptiness.rs` (1 177) | **-1 792** (-60 %) |
| Fonctions à 7 paramètres | **2** | **0** | **-2** |
| Fonctions à ≥ 6 paramètres | **9** | **0** | **-9** |
| `#[allow(...)]` ajoutés en prod | — | **0** | — |
| Régressions workspace (23 crates) | — | **0** | — |

---

## 2. Changements réalisés

1. **Rupture du cycle SCC `element ↔ measure` :** extraction des validateurs binaires purs (`binary_value_fits_exact_bits`, `check_binary_int_fits_bits`, `check_unsigned_range`, `check_signed_range`) dans le module feuille [binary_bounds.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/binary_bounds.rs), appelé directement par [measure.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/measure.rs#L1386).
2. **Décomposition de `lib.rs` (2 969 LOC) :**
   - [engine/props.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/engine/props.rs) : résolution effective des propriétés, encodage, byte-order, overrides et évaluation d'expressions.
   - [engine/dispatch.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/engine/dispatch.rs) : dispatch de termes, framing gauche/droit, validation occurs, séquences à couche, choix, group ref, bit-order.
   - [element/lifecycle.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/lifecycle.rs) : cycle de vie élémentaire (`unparse_element*`, IVC/OVC, nil/empty/default, coercition, fast-path arène) + `check_escape_delim_conflict` ramenée de 6→3 params (`EscapeDelimConflictCheck`).
3. **Découpage des 2 plus gros sous-fichiers :**
   - `groups/suspension_replay.rs` (1 659 LOC) → [suspension_replay/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/groups/suspension_replay/mod.rs), [segments.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/groups/suspension_replay/segments.rs), [replay.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/groups/suspension_replay/replay.rs) (`ReplaySegmentCtx` : `replay_fixed_point_from_seg0` 7→4p, `replay_tail_continuation` 6→3p).
   - `element/validation.rs` (1 283 LOC) → [validation/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/validation/mod.rs), [text_number.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/validation/text_number.rs), [blob_and_types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/validation/blob_and_types.rs).
4. **Arité 0×≥6p & conversion feuille :**
   - [framing/prefix/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/framing/prefix/mod.rs) : `PrefixParentCtx`, `PrefixFormatTarget`, `PrefixMeasureTarget`, `PrefixResolveTarget` (les 5 fns 6–7p → ≤ 4p).
   - [element/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/element/mod.rs) : `ResolvedSimpleWrite` (`unparse_simple_value_with_resolved_plan_and_exact` 6→3p).
   - [framing/nibble_packed.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-unparser/src/framing/nibble_packed.rs) converti de `impl UnparserEngine` en fonction libre `write_nibble_packed_bytes(&mut BitWriter<BS>, ...)`.

---

## 3. Revue Multi-Domaine

- **Couplage & SoC :** Le **seul cycle SCC top-level prod du workspace** (`element ↔ measure`) est éliminé. Le point d'entrée `lib.rs` est drastiquement allégé. Note : la dispersion `impl UnparserEngine` est restée à 33 fichiers car la décomposition de `lib.rs`, `suspension_replay.rs` et la conversion de `nibble_packed.rs` ont créé 4 fichiers cohésifs spécialisés (contre 1 feuille convertie) ; une passe ultérieure dédiée pourrait regrouper les méthodes par sous-contextes (`WriterCtx`/`PropsCtx`) si souhaité.
- **Rust / `#![no_std]` / Sûreté :** `#![forbid(unsafe_code)]`, `#![no_std]` + `alloc` vérifié, 0 nouveau `#[allow(...)]`, 0 `unwrap`/`panic`/`indexing_slicing`.
- **Sémantique DFDL :** Aucun changement de comportement. Parité confirmée par 100 % des tests unitaires et d'intégration (`--no-default-features` et `--all-features`).

---

## 4. Vérifications exécutées

| Commande | Résultat |
| :--- | :--- |
| `cargo clippy -p dfdl-unparser --all-targets` | **PASS** — 0 warning, 0 error |
| `cargo test -p dfdl-unparser --no-default-features` | **PASS** — 73/73 (`71 + 2`) |
| `cargo test -p dfdl-unparser --all-features` | **PASS** — 73/73 (`71 + 2`) |
| `cargo check --workspace --all-targets` | **PASS** — 23 crates (warning `MAX_BLOB_URI_BYTES` sous `--all-features` corrigé immédiatement après) |
