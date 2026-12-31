# Revue Couplage, Séparation des Préoccupations & Multi-Domaines — `dfdl-core` Vague 2 (P0–P3)

- **Date (UTC)** : `2026-12-30T21:53:50Z`
- **Crate ciblé** : `crates/dfdl-core`
- **Périmètre** : P0 (scanner `entity_parser` pur Rust sans Pest + `pest`/`pest_derive` optionnels), P1 (élimination des duplications Tree ↔ Arena), P2 (décomposition de `variables/runtime`, `expr/path`, `kernel/layer`), P3 (hygiène de façade `util.rs` et `infoset/node_ref.rs`).
- **Contraintes respectées** : `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, zéro `slice[i]` ni arithmétique brute non vérifiée, 100 % rétrocompatible.

---

## 1. Métriques Avant (post-Vague 1) / Après (post-Vague 2)

| Métrique | Post-Vague 1 | Post-Vague 2 | Évolution |
| --- | ---: | ---: | --- |
| Fichiers `.rs` dans `crates/dfdl-core/src` | 45 | 54 | +9 fichiers cohésifs |
| LOC totales | 20 594 | **20 337** | **−257 LOC** |
| LOC code de production (hors commentaires/blancs/tests) | 9 359 | **8 894** | **−465 LOC** de duplication |
| Plus gros fichier prod code | **1 105** (`variables/runtime.rs`) | **466** (`expr/path/steps.rs`) | **−57,8 %** (0 fichier > 500 LOC) |
| Cycles top-level / sous-modules | 0 / 0 | **0 / 0** | Maintenu |
| `properties → util` | Présente (4 appels `init_pest_call_limit`) | **Supprimée (`False`)** | Éliminée |
| `properties → pest` | Présente (`dfdl_entities.pest`) | **Supprimée (`False`)** | Éliminée |
| $C_e$ interne / externe de `properties` | `2 / 5` | **`1 / 3`** | −3 arêtes |
| $I_{\text{int}}$ / $I_{\text{tot}}$ de `properties` | `0.67 / 0.88` | **`0.50 / 0.80`** | Aligné SDP |
| `pest` / `pest_derive` dans `dfdl-core --no-default-features` | Présents (obligatoires) | **ABSENTS (0)** | Véritablement optionnels |
| `pest` / `pest_derive` dans `dfdl-layers --no-default-features` | Présents (transitifs) | **ABSENTS (0)** | Véritablement optionnels |

> **Note de transparence sur `dfdl-kernel`** : `dfdl-core --no-default-features` et `dfdl-layers --no-default-features` n'embarquent plus aucune dépendance `pest` / `pest_derive`. En revanche, `dfdl-kernel --no-default-features` tire encore `pest` transitivement via `dfdl-sir` (qui utilise `pest` directement et active `dfdl-core/expr-parser`).

> **Note sur `types`** : `crates/dfdl-core/src/types.rs` conserve sa façade intentionnelle `pub use crate::expr::path::*;` (`types -> ['expr']`, $I_{\text{int}} = 0.33$), garantissant qu'`expr` n'a aucun cycle retour sur `types`.

---

## 2. Changements Réalisés

### P0 — Scanner `entity_parser` pur Rust et `pest`/`pest_derive` optionnels
- Réécriture de [entity_parser.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/properties/entity_parser.rs) avec un scanner déterministe `O(n)` zéro-copie (sans `pest`, sans `init_pest_call_limit`, avec `.get(...)` et `saturating_add(...)`, limite `MAX_ENTITY_INPUT_BYTES = 65_536`).
- Suppression du fichier `crates/dfdl-core/src/properties/dfdl_entities.pest`.
- Ajout du test `scanner_edge_cases_and_peg_parity` couvrant `%;`, `%foo%SP;`, `%%;`, `%,;` (standard vs délimiteur), `%#X41;`, `%#d65;`, `%#rFF;`, `%#r0;`, UTF-8 multi-octets, listes multi-espaces et `is_empty_matching_delim_token`.
- Passage de `pest` et `pest_derive` en `optional = true` derrière `expr-parser = ["dep:pest", "dep:pest_derive"]` dans [Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/Cargo.toml).
- Conditionnement de `PEST_LIMIT_INITIALIZED` et du corps de `init_pest_call_limit()` derrière `#[cfg(feature = "expr-parser")]` dans [util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs) (no-op propre quand `pest` n'est pas lié).

### P1 — Élimination des duplications Tree ↔ Arena (Connascence d'Algorithme)
- Création de [engine.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/engine.rs) (`InfosetNavBackend<'a>`, `find_nodes_impl`, `count_simple_relative_siblings_impl`) monomorphisé statiquement (zéro coût runtime, zéro allocation supplémentaire).
- Délégation de [document.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/document.rs) (`TreeNavBackend`) et [arena.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/arena.rs) (`ArenaNavBackend`) vers `engine.rs`.
- Unification de `path_step_for_elem` et `step_from_qname` en `pub(crate) fn path_step_from_qname` dans [matcher.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/matcher.rs) (ré-exporté par [query/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/mod.rs) et [tree/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs)), réutilisé par [builder.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/builder.rs), [arena_sink.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/sink/arena_sink.rs) et [null_sink.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/sink/null_sink.rs).
- Nettoyage des helpers devenus morts dans [matcher.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query/matcher.rs) (`non_prefixed_step_matches`, `step_matches_elem`) et import inutilisé dans [sink/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/sink/mod.rs).
- Extraction de `resolve_bound_slot` dans [infoset_views.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/state/infoset_views.rs) pour factoriser `InfosetBuilderView::read_slot` et `InfosetArenaView::read_slot`.

### P2 — Décomposition des 3 derniers blocs multi-responsabilités
- `expr/variables/runtime.rs` (`1 105` LOC prod) scindé en : [runtime.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/runtime.rs) (cycle de vie/définitions), [tx.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/tx.rs) (checkpoint/rollback), [lookup.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/lookup.rs) (résolution/slots/direction), [mutation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/mutation.rs) (`set_variable*`/`new_variable_instance*`/`pop_variable_instance*`), [read_state.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables/read_state.rs) (machine à états de lecture & défauts paresseux).
- `expr/path.rs` (`692` LOC prod) scindé en `expr/path/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/path/mod.rs), [steps.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/path/steps.rs), [normalize.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/path/normalize.rs).
- `kernel/layer.rs` + `layer_test_mocks.rs` scindés en `kernel/layer/` : [mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer/mod.rs), [contract.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer/contract.rs) (`#![no_std]` pur), [registry.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer/registry.rs) (`LayerRegistry` + singleton `std` isolé), [test_mocks.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/layer/test_mocks.rs).

### P3 — Hygiène de façade
- Structuration par sections documentées dans [util.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/util.rs) (primitives panic-free, garde Pest, codecs binaires/décimaux, remapping PUA).
- Séparation explicite dans [node_ref.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/node_ref.rs) entre le bloc `impl` des escape hatches arène (`arena_node`, `id_raw`, `name_id`) et le bloc `impl` backend-agnostique.

---

## 3. Revue Multi-Domaines

### Architecture & Couplage
- **Points forts** : suppression nette de 465 LOC de code de production dupliqué ; source unique de vérité pour la sémantique XPath §18.4 (Tree + Arena) et la résolution `SlotBinding` ; `properties` complètement découplé de `util`, `expr` et `pest`.
- **Piste suivante éventuelle (hors `dfdl-core`)** : pour que `dfdl-kernel --no-default-features` soit également exempt de `pest`, il faudrait rendre `pest` optionnel dans `dfdl-sir`.

### Rust, `#![no_std]` & Sécurité
- **Points forts** : scanner `entity_parser` garanti `O(n)`, zéro backtracking, zéro panique (`.get()` / `saturating_add()`), borné à `MAX_ENTITY_INPUT_BYTES` ; UTF-8 safe (`%` et `;` sont ASCII `< 0x80`) ; zéro `unsafe` ; `clippy -D warnings` propre sur `--no-default-features` et `--all-features`.
- **Correction mineure effectuée pendant la vérification** : visibilité `pub(super)` sur `GlobalRegistryState` (evite `private-interfaces` sous `-D warnings`) et remplacement de `assert_eq!(..., true/false)` par `assert!` / `assert!(!...)` dans `entity_parser::tests`.

### Isolation Git & Graft
- `git status --short` vérifié propre (aucun crate local-only suivi).
- Index Graft reconstruit (`9 242` nœuds, `15 891` arêtes, `571` cartes).

---

## 4. Résultats de Vérification

| Commande | Résultat |
| --- | --- |
| `cargo tree -p dfdl-core --no-default-features \| grep -i pest` | **0 dépendance Pest** |
| `cargo tree -p dfdl-layers --no-default-features \| grep -i pest` | **0 dépendance Pest** |
| `cargo check -p dfdl-core --no-default-features` | PASS (0 warning) |
| `cargo clippy -p dfdl-core --all-targets --no-default-features -- -D warnings` | PASS (0 warning) |
| `cargo clippy -p dfdl-core --all-targets --all-features -- -D warnings` | PASS (0 warning) |
| `cargo test -p dfdl-core --no-default-features` | PASS (**56/56** unit + **2/2** doc-tests) |
| `cargo test -p dfdl-core --all-features` | PASS (**77/77** unit + **2/2** doc-tests) |
| `cargo test -p dfdl-hir --lib properties::` | PASS (**36/36**) |
| `cargo test -p dfdl-expression --lib` | PASS (**65/65**) |
| `cargo test -p dfdl-kernel --lib` | PASS (**36/36**) |
| `cargo check --workspace` | PASS |
| `graft build` | PASS (`9 242` nœuds, `15 891` arêtes) |
