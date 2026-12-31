# Multi-Domain Review — `dfdl-sir` Coupling Quality & Separation of Concerns (P0, P2, P3)

- **Timestamp (UTC):** `2026-12-30T23:09:47Z`
- **Crate:** `crates/dfdl-sir` (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`)
- **Scope implemented:** **P0, P2, P3 uniquement**
- **Scope explicitement exclu (demande utilisateur):** **P1 non implémenté** — `pest`, `pest_derive`, les grammaires `.pest` (`calendar_pattern.pest`, `calendar_props.pest`, `number_pattern.pest`) et la feature `dfdl-core/expr-parser` sont **intacts**.
- **Garde-fou workspace:** `Cargo.toml` racine n'a pas été modifié.

---

## 1. Métriques Avant / Après

| Métrique | Avant | Après | Delta |
| :--- | ---: | ---: | ---: |
| Fichiers `.rs` (`src/`) | 35 | 51 | +16 (découpage modulaire) |
| Grammaires `.pest` (`src/`) | 3 | 3 | 0 (P1 exclu) |
| Dépendance morte `dfdl-io` | présente | supprimée | **-1** |
| Cycles SCC top-level (`types`/`common`/`semantic`) | 0 | 0 | 0 |
| Cycles SCC ciblés par P0 (`calendar↔format`, `analysis↔expr_plan↔framing`, `choice↔lowering`) | **3** | **0** | **-3** |
| Cycle SCC résiduel préexistant (`capability↔lowering::verify`) | 1 (non ciblé) | 1 (façade `impl SemanticSchema`) | 0 (documenté §4) |
| LOC code prod | 13 558 | 13 812 | +254 (+1,9 %, headers/re-exports) |
| LOC brut total | 25 731 | 26 045 | +314 |
| LOC code test | 961 | 961 | 0 |
| Plus gros fichier prod (code LOC) | `capability.rs` (1 017) | `tz_table.rs` (678, table statique) | **-339** (-33 %) |
| Plus longue fonction prod (code LOC) | `lookup_dfdl_property` (621) | `verify_term_invariants` (420) | **-201** (-32 %) |
| `walk_subtree` paramètres | 6 | 3 (`WalkCtx`) | **-3** |
| Fonctions `#[allow(...)]` en prod | 1 (`upper_case_acronyms`) | 1 (`upper_case_acronyms`) | 0 (0 nouveau) |
| Régressions API publique (`dfdl-sir`, 15 crates clients) | — | **0** | Tous réexports conservés |
| Graphe `graft build` | 9 329 nœuds / 15 943 arêtes | 9 370 nœuds / 15 962 arêtes | +41 nœuds / +19 arêtes |

### Top 6 fichiers découpés (Avant → Après)

| Fichier monolithique (avant, code LOC) | Modules résultants (après, lignes totales) |
| :--- | :--- |
| `semantic/capability.rs` (1 017 code / 1 807 brut) | `capability/{mod (395), types (372), walker (268), term_checks (468), codec_checks (367)}` |
| `common/calendar_props.rs` (963 code / 1 444 brut) | `calendar_props/{mod (546), tz_table (722), epoch (201)}` |
| `common/facets.rs` (935 code / 1 466 brut) | `facets/{mod (568), numeric (574), string_pattern (362)}` |
| `semantic/lowering/verify.rs` (893 code / 1 052 brut) | `lowering/verify/{mod (393), invariants (711)}` |
| `common/coercion.rs` (835 code / 1 427 brut) | `coercion/{mod (433), ivc (698), literal (325)}` |
| `semantic/property_lookup.rs` (760 code / 1 198 brut) | `property_lookup/{mod (483), framing (215), text_binary (332), calendar_group (324)}` |

---

## 2. Changements réalisés

### P0 — Rupture des cycles SCC et suppression de dépendance morte
- Suppression de la dépendance morte `dfdl-io` (0 référence dans `src/`) dans [Cargo.toml](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/Cargo.toml). `pest`, `pest_derive` et `dfdl-core` (`features = ["expr-parser"]`) n'ont pas été touchés.
- **Cycle 1 (`calendar ↔ format`) :** extraction de `CompiledPadSpec` et `CompiledPadEncoding` dans le module feuille [pad.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/pad.rs), réexporté depuis `semantic/mod.rs` et `semantic/format.rs`.
- **Cycle 2 (`analysis ↔ expr_plan ↔ framing`) :** déplacement de `Requirement` vers [types.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/types.rs), réexporté depuis `semantic/analysis.rs`.
- **Cycle 3 (`choice ↔ lowering`) :** déplacement des deux helpers `#[cfg(any(test, feature = "test-helpers"))]` hors de `semantic/choice.rs` vers [validation_ops.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/lowering/validation_ops.rs) (et suppression des imports conditionnels devenus inutiles dans `choice.rs` — tout en conservant `alloc::string::String` et `dfdl_types::types::QName` requis sans condition).

### P2 & P3 — Séparation des responsabilités et découpage des gros fichiers/fonctions
- **Lookup de propriétés (§12–§17) :** [property_lookup/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/property_lookup/mod.rs) introduit `LookupCtx<'a, 'b>` (durée de vie `'b` distincte pour les closures `sde`/`yes_no`) et délègue aux modules [framing.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/property_lookup/framing.rs), [text_binary.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/property_lookup/text_binary.rs) et [calendar_group.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/property_lookup/calendar_group.rs). Correctif final dans `calendar_group.rs` (`Ok(Some(Cow::Borrowed(raw)))` et `schema.static_delim(sd_id)`).
- **Vérification post-lowering :** [verify/invariants.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/lowering/verify/invariants.rs) décompose `verify_self_invariants` en `verify_term_invariants`, `verify_expr_inventory_invariants`, `verify_dynamic_delimiter_invariants` et `verify_pool_and_pattern_invariants`.
- **Analyse de capacité :** [capability/walker.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/capability/walker.rs) regroupe le contexte DFS dans `WalkCtx` (6 → 3 paramètres), expose `is_jit` et `supported_term_count` en `pub(super)`, et supprime les doublons morts des constantes `JIT_MAX_SCALAR_ARRAY` / `JIT_MAX_COMPLEX_ARRAY` (conservées uniquement dans `term_checks.rs`). Doc comment de `walk_subtree` remis au-dessus de la fonction.
- **Validation des pools :** extraction de `push_facet_validation_errors` et `push_fixed_value_validation_error` vers [validation_ops.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/lowering/validation_ops.rs). Suppression de la struct inutilisée `#[allow(dead_code)] ValidationTarget`.
- **Utilitaires `common/` :** séparation de `calendar_props` (`tz_table.rs` isole les tables IANA/CLDR, `epoch.rs` conserve `CalendarPropsPestParser`), `facets` (`numeric.rs`, `string_pattern.rs`), et `coercion` (`ivc.rs`, `literal.rs`). Réexport manquant `is_valid_decimal_lexical` restauré dans [coercion/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/common/coercion/mod.rs) pour `dfdl-kernel`.

---

## 3. Revue Multi-Domaine

### Architecture, Couplage & SoC
- **Points forts :** Les 3 cycles SCC ciblés par P0 sont éliminés sans casser aucun des 15 crates consommateurs. La frontière `types` (`Ca=2, Ce=0`) → `common` (`Ca=1, Ce=1`) → `semantic` (`Ca=0, Ce=2`) reste strictement acyclique au niveau top-level.
- **Point d'attention :** Les constantes `JIT_MAX_*` avaient été copiées lors du split initial de `capability.rs` et ont été nettoyées (`term_checks.rs` est désormais la source unique). Les imports inutilisés générés par les splits ont été purgés par `cargo fix`.

### Rust, Sécurité & `#![no_std]`
- `#![no_std]` + `alloc` vérifié (`--no-default-features`), `#![forbid(unsafe_code)]` respecté, **0 avertissement Clippy** (`cargo clippy -p dfdl-sir --all-targets`).
- Aucun `unwrap`, `expect`, `panic`, ni `#[allow(dead_code)]` ajouté.
- La durée de vie séparée `'b` dans `LookupCtx<'a, 'b>` évite tout sur-contrainte de borrowing sur les closures `sde`/`yes_no`.

### Sémantique DFDL & Compatibilité
- La parité de table de fuseaux horaires IANA/CLDR est confirmée par le test `sir_iana_tz_table_matches_jiff_bundled_tzdb` (`dfdl-kernel`).
- La signature publique 7 paramètres de `SemanticSchema::push_fixed_value_validation_error` est volontairement préservée pour ne pas impacter `dfdl-parser` et `dfdl-unparser`.
- L'audit des réexports (`pub fn`/`pub struct`/`pub enum`/`pub use`) sur les 4 modules `common/{coercion,calendar_props,facets}` et `semantic/capability` a permis de détecter et restaurer immédiatement `is_valid_decimal_lexical` utilisé par `dfdl-kernel`.

---

## 4. Points résiduels documentés (hors périmètre actuel)

1. **P1 (volontairement ignoré) :** `pest`, `pest_derive`, `calendar_pattern.pest`, `calendar_props.pest`, `number_pattern.pest` et `dfdl-core/expr-parser` restent inchangés conformément à la réserve utilisateur.
2. **Cycle SCC préexistant `semantic::capability ↔ semantic::lowering` :** causé uniquement par 3 méthodes de délégation de façade sur `impl SemanticSchema` dans [verify/mod.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-sir/src/semantic/lowering/verify/mod.rs) (`check_capability`, `check_subtree_capability`, `check_choice_branch_capability`). Préexistant dans `HEAD` ; pourra être cassé plus tard en déplaçant ces méthodes dans un bloc `impl SemanticSchema` dans `semantic/capability/mod.rs` si souhaité.
3. **Fonctions encore longues :** `verify_term_invariants` (420 LOC), `check_simple_codec` (263 LOC), `property_lookup::text_binary::lookup` (260 LOC), `check_common_term` (251 LOC), `property_lookup::calendar_group::lookup` (243 LOC) — acceptables car ce sont des `match` plats de règles DFDL.
4. **Signatures à 6–7 paramètres :** `push_fixed_value_validation_error` (7 params, API publique), `try_compile` (6 params), `push_facet_validation_errors*` (6 params), `push_fixed_value_validation_error_with` (6 params).

---

## 5. Vérifications exécutées

| Commande | Résultat |
| :--- | :--- |
| `cargo clippy -p dfdl-sir --all-targets` | **PASS** — 0 warning, 0 error |
| `cargo test -p dfdl-sir --no-default-features` | **PASS** — 16/16 |
| `cargo test -p dfdl-sir --all-features` | **PASS** — 16/16 |
| `cargo test -p dfdl-hir` | **PASS** — 144/144 (102 + 3 + 29 + 10) |
| `cargo test -p dfdl-kernel -- sir_iana_tz_table_matches_jiff_bundled_tzdb` | **PASS** — 1/1 |
| `cargo check --workspace` | **PASS** — 14 crates, 0 warning, 0 error |
| `graft build` | **PASS** — 9 370 nœuds, 15 962 arêtes, 614 fichiers |
