# PR 1 — Cartographie HIR / SIR, Évaluation de l'Audit et Baseline Mémoire

**Date :** 2026-12-17  
**Commit de référence :** `6fc0b12` (`refactor(sir): eliminate SemanticSchema::cold_props and decouple runtime from schema::ir`)  
**Branche :** `chore/remove-unused-crates`  
**Objet :** Réaliser l'étape **PR 1** (aucune modification fonctionnelle du code de production) :
1. Évaluer de manière critique les remarques de l'audit externe HIR/SIR (`https://chatgpt.com/share/6b23b433-09e0-83ed-bc06-de7869d262aa`).
2. Capturer la baseline exacte `core::mem::size_of` des structures HIR et SIR via `test_pr1_hir_sir_memory_footprint_baseline`.
3. Dresser la cartographie exacte des sources de vérité, des duplications internes au SIR et des points de vigilance pour **PR 2 → PR 6**, en synergie avec les goulots mesurés par `sample` sur 64B Track.

---

## 1. Évaluation critique de l'audit ChatGPT (`6fc0b12`)

L'audit est globalement très juste et ses constats sont vérifiés dans le code. Le tri ci-dessous intègre aussi les contraintes de performance issues du profilage CPU 64B Track (`1.67 µs` parse / `811 ns` unparse) :

| Constat / Recommandation de l'audit | Statut | Détails vérifiés & adaptations |
| :--- | :--- | :--- |
| Conserver les deux IR (`CompiledSchema` HIR + `SemanticSchema` SIR), sans fusion ni 3e IR | **Pertinent & Adopté** | Rôles distincts confirmés : HIR = résolution XML/XSD/scoping/diagnostics de schéma ; SIR = plans d'exécution, analyses statiques, inventaire d'expressions, pools mutualisés. |
| **P0 — Retirer `semantic: SemanticSchema` de `CompiledSchema` et les ~25 méthodes de délégation** | **Pertinent & Adopté (PR 2)** | Pièges réels identifiés dans le code : `CompiledSchema::warnings()` délègue encore à `self.semantic.warnings()`, `validate_query_style_paths` croise HIR + SIR et doit être orchestré lors du lowering explicite, et les tests appellent ~634 fois `SchemaBuilder::new()`, 39 fois `compile_hir*` et ~90 fois `.semantic()` (besoin d'un helper explicite `build_semantic()` / `SemanticLowerer::lower()`). |
| **P0 — Démanteler `FramingExtrasPlan` (43 champs)** | **Pertinent & Adopté (PR 3)** | `FramingExtrasPlan` pèse **576 B** et mélange trois rôles : champs opérationnels runtime (souvent dupliqués avec `SequencePlan`/`OccurrencePlan`/`FramingPlan`), chaînes brutes de délimiteurs re-parsées à chaud, et métadonnées froides pour `dfdl:property()`. Recommandation étendue : conditionner l'allocation des métadonnées froides `dfdl:property()` à la présence d'un appel `dfdl:property(...)` dans le schéma (`0 B` sinon) et remplacer les `*_raw` chauds par des plans précompilés (`StaticDelimId`). |
| **P1 — Unifier les expressions (`RuntimeValue<T> { Static(T), Dynamic(ExprId) }`)** | **Pertinent & Adopté avec synergie perf (PR 4)** | `PhysicalCodecPlan` embarque 11 champs `DfdlProp<ByteOrder | EncodingKind | BinaryFloatRep>` (clonés depuis le HIR avec leur AST). Passer à `RuntimeValue<T>` supprime ces clones AST tout en complétant `TermExprPlan::direct_expr_id` (`encoding_expr`, `byte_order_expr`), qui corrige directement les scans linéaires `term_expr_entry` / `term_expr_ast` mesurés à **3.1 % parse / 5.1 % unparse** sur 64B Track. |
| **P1 — Dédupliquer `CompiledValidationPlan` / `LoweredValidationConstraints`** | **Pertinent & Adopté (PR 5)** | `LoweredValidationConstraints` pèse **528 B** et embarque `facets: Option<SimpleTypeFacets>` (**320 B**) **plus** 7 copies séparées de champs déjà présents dans `SimpleTypeFacets` (`enumeration`, `min/max_inclusive`, `min/max_exclusive`, `rep_values`, `rep_values_numeric`). |
| **P1 — Recouvrement `PhysicalCodecPlan` / `FramingPlan` / `*FormatPlan`** | **Adopté avec garde-fou perf (PR 5)** | **Ne pas** retirer les caches immuables compacts (`bit_order`, `explicit_bits`, `RuntimeValue<ByteOrder>`) du hot path `PhysicalCodecPlan` / `FixedBinarySequencePlan` : `PhysicalCodecPlan` ne fait que **72 B** et éviter une indirection supplémentaire vers `FramingPlan`/`BinaryFormatPlan` est essentiel pour l'interpréteur et `dfdl-jit`. En revanche, supprimer les vrais doublons non chauds (`TextFormatPlan::text_number_rep` vs `PhysicalCodecPlan::TextNumber::rep`, `encoding` AST cloné, `binary_boolean_true_rep` dupliqué si non utilisé). |
| **P2 — Séparation physique des modules et types neutres (`schema::common`)** | **Pertinent & Adopté (PR 6)** | `crates/dfdl-core/src/schema/semantic/mod.rs:39-45` réexporte 12 types depuis `schema::ir` ; `kernel/parser/mod.rs` cite encore `crate::schema::ir::{InScopeDelimiter, AlignmentKind, BinaryFloatRep}` (6 sites hors test) et `expr/properties/entities.rs:736-738` cite `crate::schema::ir::{LengthKind, TextPadKind, TextTrimKind}` (3 sites). Note : `calendar/format.rs:55`, `element/mod.rs:25`, `eval/context.rs:89` et `entities.rs:743` sont déjà uniquement `#[cfg(test)]`. |
| Renommage cosmétique `schema::ir → schema::hir`, `schema::semantic → schema::sir` | **Différé (PR 6+)** | Conforme à l'audit : à faire seulement après stabilisation complète des frontières pour éviter le bruit dans les diffs. |

---

## 2. Baseline mémoire mesurée (`size_of` sur cible 64 bits macOS)

Mesure issue de `cargo test -p dfdl-core test_pr1_hir_sir_memory_footprint_baseline -- --nocapture` ([tests.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/tests.rs)) :

### A. Structures HIR (`crates/dfdl-core/src/schema/ir/`)

| Type | Taille (`size_of`) | Observation |
| :--- | ---: | :--- |
| `CompiledSchema` | **640 B** | Contient encore `semantic: SemanticSchema` (**456 B**, soit **71 %** de `CompiledSchema`) |
| `CompiledTerm` | **104 B** | Compact (`Arc<ResolvedProperties>` partagé entre termes identiques) |
| `ResolvedProperties` | **1 008 B** | Porté via `Arc` dans le HIR |
| `TermKind` | **80 B** | Discriminant élément / séquence / choix |
| `SimpleTypeFacets` | **320 B** | Stocké dans `ResolvedProperties` |

### B. Structures SIR (`crates/dfdl-core/src/schema/semantic/`)

| Type | Taille (`size_of`) | Observation critique |
| :--- | ---: | :--- |
| `SemanticSchema` | **456 B** | Arène SIR + pools |
| **`SemanticTerm`** | **992 B** | **~1 KB inline par nœud** dans `Vec<Option<SemanticTerm>>` — principal levier de localité cache |
| **`TermExprPlan`** | **400 B** | Inline dans **chaque** `SemanticTerm` (10 `Vec` + 10 `Option<ExprId>`), même avec 0 expression (40 % de `SemanticTerm`) |
| `SemanticTermKind` | **144 B** | Inline dans `SemanticTerm` |
| `FramingPlan` | **168 B** | Inline dans `SemanticTerm` (champs `usize` et nombreux `bool` non compactés) |
| `SuspensionPlan` | **104 B** | Inline dans `SemanticTerm` |
| `StatementPlan` | **96 B** | Inline dans `SemanticTerm` |
| `TermAnalysis` | **56 B** | Inline dans `SemanticTerm` |
| `CompiledValidationPlan` | **16 B** | Compact (pointeur `Option<Box<LoweredValidationConstraints>>`) |
| **`TextFormatPlan`** | **1 048 B** | **Plus gros que `ResolvedProperties` (1 008 B)** — contient de nombreux `Option<String>` et `CompiledNumberPattern` inline |
| **`FramingExtrasPlan`** | **576 B** | Fourre-tout de 43 champs (poolé via `Option<FramingExtrasId>`, alloué dès qu'une prop rare ou un délimiteur est défini) |
| **`LoweredValidationConstraints`** | **528 B** | Contient `Option<SimpleTypeFacets>` (**320 B**) + 7 champs clonés en double (**208 B**) |
| `CalendarPlan` | **240 B** | Poolé via `Option<CalendarPlanId>` |
| `ChoicePlan` | **120 B** | Inline dans `SemanticTermKind::Choice` |
| `SequencePlan` | **96 B** | Inline dans `SemanticTermKind::Sequence` |
| `BinaryFormatPlan` | **88 B** | Poolé via `Option<BinaryFormatPlanId>` |
| `PhysicalCodecPlan` | **72 B** | Inline dans `SemanticTermKind::SimpleElement` |
| `StaticDelimiterLiterals` | **72 B** | `Option<Box<...>>` sur `SemanticTerm` (raw `String` non pré-tokenisées) |
| `FixedBinarySequencePlan` | **48 B** | Fused fast path |
| `NilPlan` | **48 B** | Poolé via `Option<NilPlanId>` |
| `OccurrencePlan` | **40 B** | Inline dans `SemanticTermKind::*Element` |

> **Constat mémoire majeur :** Pour chaque terme SIR, `SemanticTerm` consomme **992 B** contigus en mémoire (dont **600 B** pour `TermExprPlan` + `SuspensionPlan` + `StatementPlan` presque toujours vides sur les termes statiques), soit **9.5×** la taille de `CompiledTerm` (`104 B`). De plus, `TextFormatPlan` (`1 048 B`) + `FramingExtrasPlan` (`576 B`) totalisent **1 624 B** par entrée unique de pool.

---

## 3. Cartographie des sources de vérité et duplications

Classification utilisée :
- **Déclarative (HIR / Introspection)** : forme source / syntaxique nécessaire uniquement à `dfdl:property()` ou aux diagnostics.
- **Normalisée (SIR canonique)** : unité / structure canonique prête à l'exécution (bits, plans, handles).
- **Dérivée (SIR analyse)** : fait statique calculé (bornes, présence, `can_suspend`, `EffectFlags`).
- **Cache perf** : duplication volontaire en chemin critique validée par benchmark (`FixedBinarySequencePlan`, `PhysicalCodecPlan::explicit_bits`).
- **Copie redondante** : donnée dupliquée sans justification claire de performance ou de sémantique distincte.

### 3.1 `CompiledSchema` ([crates/dfdl-core/src/schema/ir/schema.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/ir/schema.rs#L85-L706))

| Élément | Statut actuel | Consommateurs hors SIR | Action PR 2 |
| :--- | :--- | :--- | :--- |
| `CompiledSchema::semantic` (`SemanticSchema`) | **Couplage structurel** | `schema::ir::schema`, tests (~90 `.semantic()`), `compile_hir_*` (39 sites) | Supprimer le champ de `CompiledSchema`; introduire `SemanticLowerer::lower(&CompiledSchema)` / `into_semantic` explicite |
| `~25` méthodes délégantes (`semantic_term`, `term_analysis`, `codec_plan`, `framing_plan`, `choice_plan`, `sequence_plan`, `validation_plan`, `expr_plan`, etc.) + `AsRef<SemanticSchema>` | **Façade SIR sur HIR** | `crates/dfdl-core/src/schema/builder.rs`, `ir/path_validation.rs`, tests | Supprimer toutes les délégations sur `CompiledSchema`; migrer `builder::validate_sir_semantic_parts` et `path_validation` sur `(hir, &sir)` |
| `CompiledSchema::warnings()` | **Délégation inverse** (`self.semantic.warnings()`) | Tests compilateur & API publique | Stocker `warnings: Vec<String>` sur `CompiledSchema` puis transférer/fusionner lors du lowering vers `SemanticSchema` |

### 3.2 `FramingExtrasPlan` ([crates/dfdl-core/src/schema/semantic/format.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/format.rs#L363-L450)) — 43 champs

Audit exhaustif de tous les consommateurs non-test dans `crates/` (`property_lookup.rs` vs moteurs runtime) :

| Groupe de champs `FramingExtrasPlan` | Nb champs | `property_lookup` | Consommateurs runtime (hors `format.rs`) | Nature & Cible PR 3 |
| :--- | :---: | :---: | :---: | :--- |
| `sequence_kind`, `separator_suppression_policy` | 2 | 0 | **0** | **Mort dans `FramingExtrasPlan`** (déjà sur `SequencePlan`) → **Supprimer** |
| `choice_length` | 1 | 1 | **0** | **Redondant** avec `FramingPlan::content_boundary` → Migrer vers table froide `dfdl:property()` ou `FramingPlan` |
| `choice_branch_key`, `occurs_count_raw`, `input_value_calc_is_expr`, `output_value_calc_is_expr`, `alignment`, `alignment_units`, `alignment_is_implicit`, `leading_skip`, `trailing_skip`, `encoding_error_policy_defined`, `byte_order_raw`, `encoding_raw`, `length_raw`, `hidden_group_ref`, `escape_scheme_ref` | 15 | 15 | **0** | **Uniquement `dfdl:property()`** (ou `0` consommateur comme `binding_source_lines`) → Isoler dans une table froide `PropertyIntrospectionPool` (optionnelle si `dfdl:property()` absent) |
| `binding_source_lines` | 1 | 0 | **0** (dans SIR) | **Mort en SIR** (seul `ir/properties.rs` l'utilise) → **Supprimer de `FramingExtrasPlan`** |
| `separator_position` | 1 | 0 | 1 (`unparser/groups/ordered.rs:1611`) | **Redondant** avec `SequencePlan::separator_position` → Lire `SequencePlan` et supprimer |
| `choice_length_kind` | 1 | 0 | 3 (`choice.rs:26`, `measure.rs:401`, `unparser/mod.rs:1489`) | **Opérationnel groupe** → Déplacer sur `ChoicePlan` |
| `occurs_count_kind` | 1 | 0 | 1 (`unparser/mod.rs:1061`) | **Redondant** avec `OccurrencePlan::occurs_count_kind` → Lire `OccurrencePlan` et supprimer |
| `initiated_content`, `choice_dispatch_key`, `occurs_count_constant`, `occurs_stop_value`, `use_nil_for_default` | 5 | 5 | 1–4 chacun | **Opérationnel groupe / occurrence** → Propriété canonique sur `SequencePlan` / `ChoicePlan` / `OccurrencePlan` (+ texte brut uniquement si `dfdl:property()`) |
| `length_prop_constant`, `length_pattern`, `length_pattern_regex`, `prefix_length_type`, `prefix_includes_prefix_length`, `fill_byte_raw`, `output_new_line`, `layer` | 8 | 5 | 1–6 chacun | **Opérationnel cadrage/longueur** → Garder normalisé dans `FramingPlan` / `LengthPlan` / `PrefixPlan` (et pré-valider `fill_byte` au lowering) |
| `initiator_raw`, `terminator_raw`, `separator_raw` | 3 | 3 | 6–24 chacun | **Dupliqué + re-parsé à chaud** avec `StaticDelimiterLiterals` → Remplacer par `StaticDelimId` pré-tokenisé pour runtime + table froide si `dfdl:property()` |
| `input_value_calc_raw`, `output_value_calc_raw` | 2 | 2 | 4–5 chacun | **Indicateur booléen déguisé en `String`** : les moteurs testent surtout `.is_some()` ou affichent un diagnostic → remplacer par flags `has_ivc`/`has_ovc` (`EffectFlags`) + `PropertyIntrospectionPool` |
| `rep_type`, `rep_simple_type`, `is_blob` | 3 | 0 | 1–4 chacun | **Opérationnel élément/codec** → `rep_simple_type` déjà sur `PhysicalCodecPlan::RepType` ; déplacer `is_blob` / `rep_type` présence vers `SemanticTermKind::SimpleElement` / `TermFlags` |

### 3.3 `PhysicalCodecPlan` ([crates/dfdl-core/src/schema/semantic/codec.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/codec.rs#L25-L195))

- **11 champs `DfdlProp<T>`** embarqués dans les variantes du codec (`byte_order: DfdlProp<ByteOrder>` ×5, `encoding: DfdlProp<EncodingKind>` ×5, `float_rep: DfdlProp<BinaryFloatRep>` ×1) → chaque `DfdlProp::Expression(Box<ExprAst>)` duplique un AST déjà stocké dans `SemanticSchema::expr_inventory`.
  - **Cible PR 4 :** Remplacer par `RuntimeValue<T> { Static(T), Dynamic(ExprId) }` (et `EncodingId` / `RuntimeEncoding` quand statique).
- **Doublons légitimes à conserver (garde-fou perf)** : `explicit_bits`, `bit_order`, `signed`, `trim_kind` sur les variantes chaudes de `PhysicalCodecPlan` et dans `FixedBinarySequencePlan` (aucune indirection supplémentaire).

### 3.4 `CompiledValidationPlan` & `LoweredValidationConstraints` ([crates/dfdl-core/src/schema/semantic/validation.rs](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/validation.rs#L60-L165))

| Champ `LoweredValidationConstraints` | Présent dans `SimpleTypeFacets` ? | Statut | Action PR 5 |
| :--- | :---: | :--- | :--- |
| `enumeration: Vec<String>` | Oui (`facets.enumeration`) | **Copie redondante** | Source unique (ne pas cloner 2×) |
| `min_inclusive`, `max_inclusive`, `min_exclusive`, `max_exclusive` | Oui (`facets.*`) | **Copie redondante** | Source unique (+ pré-parser bornes numériques si pertinent) |
| `rep_values`, `rep_values_numeric` | Oui (`facets.rep_values*`) | **Copie redondante** quand `facets` présent | Dissocier `RepTypeMapping` de `SimpleTypeFacets` au lowering |
| `facets: Option<SimpleTypeFacets>` (**320 B**) | — | Contient aussi `compiled_pattern`, `extra_patterns`, `union_members`, etc. | Compiler en `ValidationOp` canoniques sans clone double |

### 3.5 Frontières résiduelles `crate::schema::ir` (PR 6)

| Localisation | Nature des références | Nombre |
| :--- | :--- | :---: |
| [semantic/mod.rs:L39-L45](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/schema/semantic/mod.rs#L39-L45) | Réexport de 12 types depuis `schema::ir` (`CompiledEscapeScheme`, `PrefixLengthDescriptor`, `CompiledNumberPattern`, `CompiledCalendarPattern`, `InScopeDelimiter`, etc.) | 12 symboles |
| [kernel/parser/mod.rs:L794-L875](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs#L794-L875) | `crate::schema::ir::InScopeDelimiter`, `AlignmentKind`, `BinaryFloatRep` (hors test) | 6 sites |
| [expr/properties/entities.rs:L736-L738](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/properties/entities.rs#L736-L738) | `crate::schema::ir::{LengthKind, TextPadKind, TextTrimKind}` (hors test) | 3 sites |
| `kernel/parser/element/mod.rs:25`, `kernel/shared/calendar/format.rs:55`, `expr/eval/context.rs:89`, `entities.rs:743` | Uniquement sous `#[cfg(test)]` (aides/fixtures de tests) | 4 sites test |

---

## 4. Roadmap consolidée (PR 1 → PR 6) et synergie performance

| PR | Scope exact | Risque | Gains architecture + perf SIR |
| :--- | :--- | :---: | :--- |
| **PR 1 (courant)** | Cartographie vérité + test baseline `size_of` + évaluation audit | Nul | Baseline chiffrée posée, 0 régression |
| **PR 2** | Séparation physique HIR / SIR : retirer `semantic` et les ~25 délégations de `CompiledSchema`, migrer `warnings` et `validate_query_style_paths` dans `SemanticLowerer::lower`, mettre à jour les tests (`build_semantic`) | Modéré | Fin du HIR-façade, séparation de cycle de vie et tests indépendants HIR vs SIR |
| **PR 3** | Démanteler `FramingExtrasPlan` (43 → ~0 champs fourre-tout) + précompiler `StaticDelimId` + `SchemaCapabilities` (`HAS_HIDDEN_GROUPS`, `HAS_LENGTH_FN_EXPRS`) + table froide `dfdl:property()` | Élevé | Supprime les duplications P0 + élimine **~6–10 %** parse/unparse en re-tokenisation délimiteurs & allocs |
| **PR 4** | Unifier expressions (`RuntimeValue<T>` avec `ExprId`, retirer `DfdlProp<T>` de `PhysicalCodecPlan`, compléter `TermExprPlan::{encoding_expr, byte_order_expr}`) + **pooler `TermExprPlan` / `StatementPlan` hors de `SemanticTerm`** | Élevé | Supprime la double représentation d'AST + réduit `SemanticTerm` de **992 B** vers < 400 B + élimine **3.1 % parse / 5.1 % unparse** de scan linéaire `term_expr_entry` |
| **PR 5** | Consolider `LoweredValidationConstraints` (supprimer le double clone avec `SimpleTypeFacets`), nettoyer les vrais doublons `*FormatPlan` tout en préservant les caches hot path (`PhysicalCodecPlan`, `FixedBinarySequencePlan`, interning canonique `QName` / `DirectByteTable`) | Modéré–Élevé | Supprime la redondance **208 B + 320 B** en validation + gains unparse `QName` `Arc::ptr_eq` |
| **PR 6** | Extraire les types communs vers `schema::common`, supprimer les 9 références `crate::schema::ir::` résiduelles hors test dans `kernel/` + `expr/`, verrouiller les frontières en CI (`no_std`, taille SIR, TDML, gate Q) | Faible–Modéré | Frontière compilateur/runtime 100 % hermétique |

---

## 5. Critères d'acceptation (DoD global)

- [x] **PR 1** : Baseline `size_of` automatisée (`test_pr1_hir_sir_memory_footprint_baseline`) et cartographie vérité complète.
- [ ] **Séparation** : Aucun `SemanticSchema` ni délégation SIR dans `CompiledSchema` (PR 2).
- [ ] **Introspection & Extras** : `FramingExtrasPlan` démantelé ; données opérationnelles dans leurs plans propriétaires ; métadonnées `dfdl:property()` isolées (PR 3).
- [ ] **Expressions** : Inventaire canonique unique via `ExprId` / `RuntimeValue<T>` ; zéro `DfdlProp<T>` dans `PhysicalCodecPlan` (PR 4).
- [ ] **Validation & Formats** : Zéro double-clone dans `LoweredValidationConstraints` ; aucun recul sur les fast paths binaires/JIT (PR 5).
- [ ] **Frontières** : Zéro référence `crate::schema::ir` hors test dans `kernel/` et `expr/eval` hors `schema::common` (PR 6).
- [ ] **Vérification continue** : Suites TDML/Daffodil + `dfdl-jit` + `BENCH_ITERS=5000 --qualify` (Gate Q) + `#![no_std]` sans régression après chaque PR.
