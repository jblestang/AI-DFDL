# Revue multi-domaines — Qualité de couplage & SoC `dfdl-schema` (P0–P3)

- **Date (UTC)** : `2026-12-30T22:18:30Z`
- **Périmètre** : `crates/dfdl-schema` (+ ré-export `pub use dfdl_sir::types;` dans `crates/dfdl-hir/src/lib.rs`)
- **Objectif** : Appliquer intégralement le plan de remédiation **P0 à P3** issu de l’analyse de couplage et de séparation des préoccupations (SoC) de `dfdl-schema`.

---

## 1. Métriques avant / après

| Indicateur | Avant | Après | Gain |
|---|---:|---:|---|
| Fichiers `.rs` dans `crates/dfdl-schema/src` | 48 | 67 | Découpage modulaire fin |
| Fichiers ouvrant `impl SchemaCompiler` | **30** (31 blocs) | **8** (8 blocs) | **−73 %** |
| Arêtes implicites inter-fichiers `self.<method>()` | **59** | **1** | **−98 %** |
| Cycles SCC implicites `self.*` | **4** | **0** | **−100 %** |
| Fonctions production avec `>= 7` paramètres | **5** | **0** | **−100 %** |
| Imports/chemins `dfdl_sir::` hors `compiler.rs` (prod) | ~60 occurrences | **0** (seul `SemanticSchema` dans `compiler.rs` + docs) | **−100 %** |
| Plus gros fichier prod (hors `compiler/tests`) | **1 738** code LOC (`lower/groups.rs`) | **987** code LOC (`prefix_length.rs`) | **−43 %** |
| Plus longue fonction prod | **702** code LOC (`resolve_prefix_length_descriptor_with_depth`) | **614** code LOC (`resolve_element_ref_and_props`) | −13 % (voir risques résiduels) |
| Duplication constructeur 24 champs | 3 copies (`10_485_760` hardcodé ×2) | 1 `const fn new_with_policy` + test de parité | Dédupliqué |
| Duplication filtrage warnings sur erreur | 3 copies | 1 méthode `filter_error_warnings` | Dédupliqué |
| Duplication `is_known_layer` | 2 implémentations (instance + libre) | 1 seule source de vérité sur `SchemaCompiler` | Dédupliqué |

---

## 2. Changements réalisés par priorité

### P0 — Visibilité, déduplication & isolation des pré-scans
- Sous-modules internes scellés en `pub(crate) mod` dans `compiler.rs` (`annotations`, `elements`, `extensions`, `groups`, `lower`, `schema_doc`) et dans `compiler/lower/mod.rs` (`element`, `groups`, `helpers`, `validation`).
- `resolve_schema_location` restreint en `pub(crate)` (ré-export `#[cfg(test)]` dans `schema_doc/mod.rs`).
- Champs internes accidentellement `pub` resserrés sur `FormatAnnotationState`, `SimpleTypeBodyArgs`, `SimpleTypeBodyResult`, `ResolvedElementMeta`.
- `DEFAULT_MAX_SCHEMA_BYTES` + `const fn new_with_policy` centralisés dans `compiler.rs` avec test de parité contre `ResourceLimits::default().max_schema_bytes`.
- `SchemaCompiler::filter_error_warnings` mutualise les 3 boucles de filtrage/déduplication des warnings sur erreur.
- `compiler/extensions.rs::check_disallowed_extensions_xml` extrait hors de `impl SchemaCompiler` en réutilisant `crate::annotation::{is_dfdlx_ns, is_daf_ns}` tout en conservant le blocage strict des préfixes littéraux `dfdlx`/`daf` (`AUD-04`, `AUD-H05`).
- Suppression du doublon `compiler::lower::helpers::is_known_layer` (`tests/elements_and_validation.rs` teste désormais `SchemaCompiler::new().is_known_layer(...)`).

### P1 — Détachement du God Struct `SchemaCompiler` & cassure des cycles `self.*`
- Création du module feuille `compiler/annotations/common.rs` regroupant `COMPONENT_TAGS_WITH_SHORT_FORM`, `resolve_qname_properties` et les 7 helpers sans état : **Cycle 1 (`annotations/*`) éliminé**.
- Détachement complet de `impl SchemaCompiler` sur 22 fichiers (`annotations/*`, `elements/*`, `groups/*`, `schema_doc/types.rs`, `lower/validation/*`, `lower/element/validation/{mod,required_props}.rs`, `repr_checks/*`, `pre_resolution/*` via `PreResolutionConfig<'a>`, `prefix_length.rs` via `PrefixResolveCtx<'a>`).
- Élimination des 5 fonctions à 7 paramètres grâce à `PrefixResolveCtx<'a>`, `GroupLowerCtx<'a>` et `MemberResolveScope<'a>`.

### P2 — Découpage des méga-fichiers & décomposition de fonctions
- `lower/element/type_resolution.rs` → `type_resolution.rs` + `prefix_length.rs`.
- `lower/groups.rs` → `lower/groups/{mod,choice,sequence,framing}.rs`.
- `lower/mod.rs` (1 841 → 491 lignes brutes) → `lower/{mod,variables,root_select,diagnostics}.rs`.
- `lower/validation.rs` → `lower/validation/{mod,var_refs,enum_subsets,polymorphic_groups}.rs`.
- `elements/simple_type.rs` → `elements/simple_type.rs` + `elements/facets.rs`.
- `groups.rs` → `groups/{mod,validation}.rs`.
- `lower/element/validation/rep_type_and_facets.rs` → `rep_type_and_facets/{mod,warnings}.rs`.
- `repr_checks/calendar_checks.rs::validate_calendar_resolved` décomposé en `validate_calendar_common`, `validate_calendar_pattern`, `validate_text_standard_base`, `validate_calendar_binary`, `validate_calendar_packed_bcd`.
- `elements/mod.rs::parse_element_node` allégé par extraction de `ElementAttrs`, `parse_element_attrs`, `record_xsd_raw_type_meta` et `validate_element_rep_type_and_ovc`.

### P3 — Frontières inter-crates & modularisation périphérique
- Ajout de `pub use dfdl_sir::types;` dans `crates/dfdl-hir/src/lib.rs` (en complément de `dfdl_hir::ir::*` qui ré-exportait déjà `dfdl_sir::common::*`).
- Migration des 16 fichiers de `compiler/{annotations,lower}/**` de `dfdl_sir::types::*` / `dfdl_sir::common::*` vers `dfdl_hir::types::*` / `dfdl_hir::ir::*`.
- `xsd_ast.rs` → `xsd_ast/{mod,arena,index,merge}.rs` (API publique préservée, `XsdArena`/`TermId` documentés comme stockage optionnel non utilisé en interne).
- `resolver.rs` → `resolver/{mod,builtins}.rs` (`include_str!("../../assets/...")` mis à jour, ré-export `pub use self::builtins::*;`).

---

## 3. Points forts & remarques multi-domaines

- **Architecture / Couplage** : La disparition des 4 cycles SCC implicites et la chute de `impl SchemaCompiler` de 30 à 8 fichiers rendent le flux de compilation lisible et testable unitairement. Les dépendances inter-crates respectent strictement la hiérarchie `dfdl-xml` / `dfdl-core` → `dfdl-hir` → `dfdl-schema` → `dfdl-sir` (uniquement au point d’orchestration final `compiler.rs`).
- **Sécurité / Robustesse** : Aucune régression sur les garde-fous `AUD-03` (`max_schema_bytes` cumulatif), `AUD-04` / `AUD-H05` (`disallow_extensions`), `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, ni les lints workspace Clippy (`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `too_many_arguments`).
- **Surface API** : Aucune rupture d’API externe dans le workspace (`cargo check --workspace` passe sans modification).
- **Hygiène git** : `Cargo.toml` racine n’a pas été modifié.

---

## 4. Risques résiduels / suites éventuelles (non bloquants)

1. **`resolve_element_ref_and_props` (`614` code LOC)** et **`prefix_length.rs` (`987` code LOC)** restent les deux plus gros blocs de production : une seconde vague ciblée pourra les découper par phase (lookup `ref`, fusion de doc-format, résolution de type préfixe, construction de descripteur) sans changer l’architecture désormais acyclique.
2. **`validate_simple_type_facets` (`467` code LOC)** et **`parse_element_node` (`538` code LOC)** peuvent être scindés davantage par famille de facets / boucle d’événements XML lors d’un prochain chantier.
3. **`XsdArena` / `TermId`** restent ré-exportés dans `lib.rs` pour compatibilité publique alors qu’aucun crate externe ne les consomme.

---

## 5. Vérifications exécutées

- `cargo test -p dfdl-schema --no-default-features` : **214/214 unit + 9/9 intégration PASS**
- `cargo test -p dfdl-schema --all-features` : **214/214 unit + 9/9 intégration PASS**
- `cargo test -p dfdl-hir` : **102/102 unit + 3/3 capability + 29/29 expr_core + 10/10 expression_schema PASS**
- `cargo clippy -p dfdl-schema -p dfdl-hir --all-targets` : **0 warnings, 0 errors** (après correction de 3 lints mineurs `empty_line_after_doc_comments`, `doc_lazy_continuation`, `manual_is_multiple_of`)
- `cargo check --workspace` : **PASS**
- `graft build` : exécuté pour rafraîchir le graphe de contexte.
