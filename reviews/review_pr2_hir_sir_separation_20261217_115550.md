# Multi-Domain Review — PR 2 : Séparation Physique HIR / SIR

- **Date :** 2026-12-17T11:55:50+01:00
- **Scope :** Séparation physique de `CompiledSchema` (HIR) et `SemanticSchema` (SIR), suppression des ~25 méthodes de délégation et de `impl AsRef<SemanticSchema> for CompiledSchema`, introduction de [`SemanticLowerer`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs), découplage du pipeline frontend dans `dfdl-schema`, et migration des appels de tests dans les 9 crates du workspace.

---

## 1. Architecture & Frontière HIR / SIR

1. **Suppression complète du couplage dans `CompiledSchema` ([schema.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs)) :**
   - Retrait du champ `semantic: SemanticSchema`, de toutes les méthodes délégantes SIR (`semantic`, `semantic_term`, `term_analysis`, `codec_plan`, `framing_plan`, `choice_plan`, `sequence_plan`, `validation_plan`, `statement_plan`, `expr_plan`, `term_expr_entry`, `term_expr_ast`, `check_capability`, `into_semantic`, etc.) et de `AsRef<SemanticSchema>`.
   - Ajout de `warnings: Vec<String>` et `into_parts()` pour un transfert zéro-copie des termes, variables, avertissements et tunables vers le SIR lors du lowering explicite.
   - `grep -rn "schema::semantic" crates/dfdl-core/src/schema/ir/schema.rs` (hors commentaires doc) : **0 occurrence**.
2. **Empreinte mémoire (`size_of`) mesurée par [`test_pr1_hir_sir_memory_footprint_baseline`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/tests.rs) :**
   - `CompiledSchema` (HIR) : **640 B → 208 B** (**−432 B / −67.5 %**), désormais nettement inférieur à `SemanticSchema` (**456 B**).
3. **Lowering explicite & Cycle de vie indépendant :**
   - [`SemanticLowerer`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/lowering.rs) expose `lower(CompiledSchema)`, `lower_ref(&CompiledSchema)`, `lower_with_path_validation`, `lower_ref_with_path_validation`, et `lower_for_test` (`#[cfg(test)]`).
   - [`validate_query_style_paths`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/path_validation.rs#L36) prend désormais `&self` (HIR) et `&mut SemanticSchema` (SIR).
   - [`SchemaCompiler`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs) sépare la construction HIR (`compile_hir_raw_*`) du lowering + validation de chemins + vérification §14.2 (`validate_unordered_sequence_ivc`), puis détruit le HIR (`drop(hir)`) avant de retourner `SemanticSchema`.
   - [`test_pr2_hir_and_sir_independent_lifecycle`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/tests.rs) valide l'exécution complète de `ParserEngine` après destruction du HIR.

---

## 2. Rust, `#![no_std]` & Clippy

- **`cargo clippy --workspace --all-targets -- -D warnings`** : **0 warning, 0 erreur** sur les 9 crates.
- **`cargo check -p dfdl-core --no-default-features`** : **OK** (`no_std` + `alloc`, sans dépendance `std`).
- Aucune nouvelle allocation inutile lors du lowering consommateur (`SemanticLowerer::lower` consomme `CompiledSchema::into_parts()` sans cloner `warnings`/`source_name`).

---

## 3. Conformité DFDL 1.0 & Résultats des tests (`cargo test --workspace --release`)

Suite complète passée après la dernière édition de code avec **0 échec** :

| Crate / Cible | Résultat | Notes |
| --- | --- | --- |
| `dfdl-core` (lib) | **570 passed, 0 failed** | Inclut `test_pr1_hir_sir_memory_footprint_baseline` & `test_pr2_hir_and_sir_independent_lifecycle` |
| `dfdl-core` (10 intégration + 4 doc-tests) | **9+5+6+3+5+2+4+7+7+9 + 4 passed, 0 failed** | Tous les moteurs parser / unparser / suspensions |
| `dfdl-schema` (lib + w01–w07) | **193 + 8 passed, 0 failed** | Frontend XSD → HIR → `SemanticLowerer` |
| `dfdl-tests` (TDML & schémas externes) | **194 passed, 0 failed, 2 ignored** | Apache Daffodil TDML, JPEG (`66.23s` total suite), PCAP, PNG, MIL-STD-2045 |
| `dfdl-jit` | **23 + 1 + 2 passed, 0 failed** | Tests JIT & différentiels FakeTDL (4 + 1 ignored préexistants) |
| `dfdl-benchmark`, `dfdl-example`, `dfdl-dump`, `dfdl-layers`, `dfdl-payload-generator`, `dfdl-regex`, `dfdl-xml` | **100 % passed, 0 failed** | Respectivement 19, 6+7+29+9, 11, 11, 4+21, 19, 11 |

---

## 4. Préparation pour PR 3

La PR 2 ferme la séparation physique de cycle de vie HIR/SIR. La voie est prête pour **PR 3 : démantèlement de `FramingExtrasPlan`** (redistribution vers les plans propriétaires, précompilation `StaticDelimId`, isolation froide des métadonnées `dfdl:property()`).
