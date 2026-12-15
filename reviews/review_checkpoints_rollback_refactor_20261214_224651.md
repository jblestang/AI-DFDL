# Revue de code : Refactoring des Checkpoints et Rollbacks (`dfdl-core` — Lots 1 à 3)

**Date :** 2026-12-14 22:46:51 +01:00  
**Scope :** `crates/dfdl-core` (`io`, `expr::variables`, `kernel::parser`, `kernel::unparser`)

---

## 1. Résumé des modifications (3 lots)

### Lot 1 — Primitives de checkpoint I/O, variables et OVC
- [`crates/dfdl-core/src/io/traits.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/traits.rs) & [`crates/dfdl-core/src/io/bitstream.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/bitstream.rs) : suppression du champ mort `sequence: u64` dans `Checkpoint` et `BitReader`.
- [`crates/dfdl-core/src/expr/variables.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/variables.rs) & [`crates/dfdl-core/src/expr/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/mod.rs) : promotion du checkpoint de `VariableMap` en `VariableCheckpoint { undo_len, warnings_len }` pour tronquer les warnings spéculatifs lors d'un `rollback` (DFDL §7.7 / §9.5), plus `clear_undo_log()` et `clone_without_undo_log()` (évite de cloner un historique mort dans les sous-moteurs).
- [`crates/dfdl-core/src/kernel/unparser/suspensions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs) : ajout de `UndoMap<K, V>` (checkpoint `O(1)` / rollback `O(k)`) pour `ovc_values`.

### Lot 2 — Unification des checkpoints et scopes bornés dans `ParserEngine`
- [`crates/dfdl-core/src/kernel/parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs) : promotion en `pub(crate) struct ParserCheckpoint` avec `checkpoint_state`, `rollback_state`, `rollback_state_with_opts`, `rollback_fatal_err`, `rollback_scope_stacks` et `with_bounded_scope`.
- [`crates/dfdl-core/src/kernel/parser/element/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/mod.rs), [`groups/choice.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/choice.rs), [`element/unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/unordered.rs), [`groups/sequence.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/groups/sequence.rs), [`element/occurrence/complex.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/element/occurrence/complex.rs) : suppression d'`OccurrenceCheckpoint`, remplacement des 13 blocs manuels de rollback par `ParserCheckpoint` et remplacement des 3 duplications de scope borné par `with_bounded_scope`.
- Préservation explicite de `dynamic_overrides` lors des rollbacks d'enfants spéculatifs et isolation des erreurs fatales (§9.5.2) via `rollback_fatal_err`.

### Lot 3 — Centralisation des checkpoints de suspension dans `UnparserEngine`
- [`crates/dfdl-core/src/kernel/unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs) & [`suspensions.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/suspensions.rs) : ajout de `UnparseCheckpoint`, `checkpoint_for_suspension` et `rollback_for_suspension`, et passage de `ovc_values` à `UndoMap<String, DfdlValue>`.
- [`groups/ordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/ordered.rs), [`groups/unordered.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/unordered.rs), [`groups/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/mod.rs), [`groups/suspension_replay.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/groups/suspension_replay.rs), [`prefix.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/prefix.rs), [`measure.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/measure.rs) : remplacement de tous les blocs manuels de capture/rollback de suspension et adaptation des sous-moteurs de mesure/préfixe/replay.

---

## 2. Revue critique & points d'architecture corrigés pendant l'implémentation

1. **Conditionnement de `skip_next_leading_sep` lors du rollback (`unparser/mod.rs:498-514`)** :  
   `self.skip_next_leading_sep` ne doit être restauré que lorsque `rollback_writer == true` (échec d'un séparateur dynamique `write_sequence_separator`), jamais lorsque `rollback_writer == false` après qu'un séparateur préliminaire a réussi/été consommé et que seul l'élément suivant suspend.
2. **Convergence point fixe des deltas OVC (`suspension_replay.rs`)** :  
   Dans `resolve_suspensions`, `eval_suspended_segment` évalue `seg0` sur l'état courant (`ovc_values` / `unparsed_start_bits`). Remplacer `seg0_ovc_updates` / `seg0_start_bits` par le seul delta de réévaluation faisait disparaître les entrées inchangées entre itérations ; l'extraction de `upsert_delta_pairs` fusionne proprement les nouveaux deltas dans `seg0_ovc_updates` et `seg0_start_bits`.
3. **`unparsed_start_bits` est une table d'ancres monotone (`value_length.rs:562-576`)** :  
   Une tentative initiale de mettre `unparsed_start_bits` dans `UndoMap` et de l'annuler dans `rollback_for_suspension` a révélé une régression sur `mil-std-2045` (`test_2045_C_msghdr1_unparsed`, `test_2045_C_operator_machine_ind_on_unparsed`, `test_2045_D1_all_fields_x2u`) : lorsqu'un élément complexe/structurant suspend sur `outputValueCalc`, effacer son ancre de bit de départ empêche les expressions `dfdl:contentLength`/`dfdl:valueLength` situées dans le tail d'observer son offset de début (`"Forward contentLength/valueLength awaits target element start bit offset"`). Garder `unparsed_start_bits` en `BTreeMap<String, usize>` non annulée sur suspension préserve l'invariant DFDL §18.5.3.
4. **Sûreté `#![no_std]` / Clippy / Rustdoc** :  
   Aucun `unwrap`/`expect`/`panic` hors tests (`#[cfg(test)]`), aucun `unsafe`, documentation privée complète vérifiée sans avertissement (`RUSTDOCFLAGS="-D warnings"`).
5. **Remarque mineure (non bloquante)** :  
   `UndoMap::clear_undo_log` est conservée uniquement sous `#[cfg(test)]` pour garder une surface interne zéro dead-code ; `VariableMap::clear_undo_log` reste disponible en API publique `dfdl-core`. Dans le futur, les boucles d'échec de séparateur dynamique (`groups/mod.rs`, `ordered.rs`, `unordered.rs`, `suspension_replay.rs`) partagent toujours le motif d'invocation `suspend_*_tail`, qui pourrait être factorisé ultérieurement sans changer la logique de checkpoint.

---

## 3. Vérifications exécutées

| Contrôle | Commande | Résultat |
|---|---|---|
| Clippy workspace | `cargo clippy --workspace --all-targets -- -D warnings` | OK (0 warning) |
| Documentation privée & publique | `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --workspace --document-private-items` | OK (0 warning) |
| Tests `dfdl-core` (`--release`) | `cargo test --release -p dfdl-core` | 552 passés, 0 échec, 0 ignoré (491 unit + 57 intégration sur 10 binaires + 4 doc-tests) |
| Tests `dfdl-schema` (`--release`) | `cargo test --release -p dfdl-schema` | 190 passés, 0 échec, 0 ignoré |
| Tests `dfdl-tests` (`--release`) | `cargo test --release -p dfdl-tests` | 185 passés, 0 échec, 2 ignorés (incluant `mil-std-2045` 33/33 passés) |
| Nouveaux tests unitaires ajoutés | `variables.rs`, `suspensions.rs`, `internal_engine_and_pous.rs` | Tous inclus dans les 491 unit tests de `dfdl-core` |
