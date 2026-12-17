# Revue multi-domaines — PR 3 : Démantèlement de `FramingExtrasPlan`, délimiteurs statiques précompilés & `SchemaCapabilities`

Date : 2026-12-17T12:16:21+01:00  
Base commit PR 1-2 : `4156cbc` (`refactor(sir): physically separate CompiledSchema HIR from SemanticSchema SIR (PR 1-2)`)  
Scope : 36 fichiers modifiés (+1804 / -885 lignes)

---

## 1. Synthèse exécutive

PR 3 supprime intégralement `FramingExtrasPlan` (43 champs, 576 B), `FramingExtrasId`, et `StaticDelimiterLiterals` :
- Les champs opérationnels ont été redistribués vers leurs propriétaires SIR canoniques (`ChoicePlan`, `OccurrencePlan`, `FramingPlan`, `SequencePlan`, `EffectFlags::HAS_REP_TYPE` / `HAS_INPUT_VALUE_CALC` / `HAS_OUTPUT_VALUE_CALC`).
- Les champs rares réellement opérationnels sont isolés dans `ExtendedFramingPlan` (**136 B**, -76.4% vs 576 B).
- Les métadonnées purement déclaratives / d'introspection `dfdl:property()` (et la re-validation `fillByte` sous `encoding` dynamique) sont déplacées hors de `SemanticTerm` dans un pool froid dédupliqué `PropertyIntrospectionPlan` (`term_introspection_ids` sur `SemanticSchema`, **0 B** sur `SemanticTerm`).
- Les délimiteurs statiques sont internés via `CompiledStaticDelimiter` / `StaticDelimId(u16)` dans `DelimiterKind::Static(StaticDelimId)`, précalculant `is_empty`, `is_whitespace_only`, `can_match_empty` et le décodage d'unparse (`unparse_first_alt`, `unparse_has_nl`, `unparse_has_raw_byte`, `unparse_decoded_text`).
- `SchemaCapabilities` et la prévalidation statique de `fillByte` + `write_fill_padding` par blocs de 64 octets accélèrent sensiblement le parseur et l'unparseur sans aucun contournement sémantique.

---

## 2. Revue par domaine d'expertise

### 2.1 Sémantique DFDL 1.0 (§11, §12, §13, §14, §15, §16, §18)
- **Parité `dfdl:property()` (§18.5.3)** :
  - `lookup_dfdl_property` et `lookup_dfdl_property_ast` consultent d'abord les plans canoniques (`FramingPlan`, `SequencePlan`, `ChoicePlan`, `OccurrencePlan`, `static_delims`, `ExtendedFramingPlan`), puis le pool froid `PropertyIntrospectionPlan` pour la syntaxe déclarative (`*_raw`, `alignment`, `leadingSkip`, `trailingSkip`, `encodingErrorPolicy_defined`, etc.) et les propriétés héritées sur termes non propriétaires.
  - Les chaînes vides explicites (`initiator=""`, `terminator=""`, `separator=""`) restent distinguées de l'absence de propriété via `initiator_defined`, `terminator_defined`, `separator_defined` sur `FramingPlan` (crucial pour `dfdl:initiatedContent="yes"` : RSDE vs SDE, et pour `dfdl:property()`).
  - Couvert par `test_sir_lookup_dfdl_property_parity_with_hir` et le nouveau test `test_sir_lookup_dfdl_property_inherited_and_static_parity`.
- **Délimiteurs (%ES;, %WSP*;, %NL;, %#rXX;)** :
  - `CompiledStaticDelimiter::compile` réplique exactement `is_empty_only_delimiter` (`%ES;`) et `delim_token_matches_empty` (`%ES;`/`%WSP*;`).
  - L'unparse via `emit_term_delimiter` utilise `unparse_decoded_text` directement lorsque ni `%NL;` ni `%#rXX;` ne sont présents, et délègue à `write_delimiter_first_alt_with_mta` dans le cas contraire pour respecter `dfdl:outputNewLine` dynamique et les octets bruts `%#rXX;` indépendants du jeu de caractères (§6.3.1.3).
- **`dfdl:fillByte` & padding (MSBF / LSBF)** :
  - `FramingPlan::fill_byte_unmappable` pré-vérifie la représentabilité pour les encodages statiques sans allouer à l'exécution ; les encodages dynamiques conservent la re-validation runtime via `PropertyIntrospectionPlan::fill_byte_raw`.
  - `write_fill_padding` utilise `BitWriter::write_bytes` après alignement de tête : vérifié dans `io/bitstream.rs` que `write_bytes` gère à la fois MSBF et LSBF à l'identique de `write_bits(..., 8)`.
- **Gating par `SchemaCapabilities`** :
  - `HAS_HIDDEN_GROUPS` : vérifie `framing.is_hidden || properties.hidden_group_ref().is_some()` sur tous les termes avant d'autoriser le contournement de `.into_stripped_hidden()`.
  - `HAS_LENGTH_FN_EXPRS` : inspecte récursivement tous les `ExprAst` de `expr_inventory` (y compris prédicats de chemins) ainsi que `ivc_fallback_raw` / `ovc_fallback_raw` pour `valueLength`/`contentLength`, ne sautant l'empilement `enclosing_complex_elements` que lorsque ces fonctions sont absentes du schéma.
  - `HAS_DYNAMIC_BO_ENC_OR_UNSIGNALED_UTF` : ne court-circuite `evaluate_dynamic_bo_enc_sir` / `evaluate_unparse_dynamic_bo_enc` que lorsqu'aucun terme du schéma n'a `byteOrder`/`encoding` dynamique ni UTF-16/UTF-32 sans endianness.

### 2.2 Sûreté Rust, `#![no_std]` & invariants mémoire
- `dfdl-core` conserve `#![no_std]` + `#![forbid(unsafe_code)]` (`cargo check -p dfdl-core --no-default-features` validé).
- Aucune indexation non bornée : tous les pools (`static_delims`, `extended_framing`, `property_introspection`) passent par `intern_u16_pool` (borné à `u16::MAX` avec erreur `ImplementationLimit`), `.get(...)` sûr à la lecture, et vérification complète dans `SemanticSchema::verify_self_invariants()` + `SemanticSchema::verify_invariants()`.
- Factorisation unparse : ajout de `emit_term_delimiter` et `push_term_active_delimiters` dans `kernel/unparser/framing.rs`, éliminant la duplication de logique d'évaluation/push de délimiteurs dans `unparser/mod.rs`, `unparser/groups/ordered.rs`, et `unparser/measure.rs`.

### 2.3 Empreinte mémoire (`size_of`) & performance (Benchmarks)

| Type | Baseline PR 1 / PR 2 | Après PR 3 | Delta |
|---|---:|---:|---:|
| `FramingPlan` | 168 B | **144 B** | **−24 B** |
| `FramingExtrasPlan` → `ExtendedFramingPlan` | 576 B | **136 B** | **−440 B (−76.4%)** |
| `StaticDelimiterLiterals` | 72 B (+ Box 8 B sur `SemanticTerm`) | supprimé (`StaticDelimId(u16)` + `CompiledStaticDelimiter` 56 B interné) | **0 B heap sur termes non délimités** |
| `PropertyIntrospectionPlan` | N/A (inclus dans 576 B) | **296 B** (pool froid externe) | **0 B sur `SemanticTerm` & `FramingPlan`** |
| `SemanticTerm` | 992 B | **976 B** | **−16 B** (−32 B framing/delim, +16 B `OccurrencePlan::occurs_count_constant` ; PR 4 résoudra `-400 B` via pooling `TermExprPlan`) |

Mesures `dfdl-benchmark` (Mac release, baseline `6fc0b12` entre parenthèses) :
- **Raw DFDL parse (64B Track)** : **787 ns** mean (vs 1.67 µs → **−52.9% / 2.12×**) — 1,107,624 o/s
- **Raw DFDL unparse (64B Track)** : **495 ns** mean (vs 811 ns → **−39.0% / 1.64×**) — 1,884,570 o/s
- **Raw DFDL roundtrip (64B Track)** : **1.40 µs** mean — 657,226 o/s
- **Gate Q W1 Fused (parse)** : **808 ns**, **9 allocs / 2,332 B** (vs 1.11 µs, 18 allocs / 3,299 B)
- **Gate Q W1 Fused (unparse)** : **505 ns**, **2 allocs / 352 B** (vs 651 ns, 4 allocs / 354 B)
- **Gate Q W2b Repeated uint32x64 (256B)** : Parse **1.12 µs** (2 allocs), Unparse **645 ns** (3 allocs)

---

## 3. Vérifications exécutées

- `cargo test -p dfdl-core --lib "schema::semantic::tests"` : **41 passed, 0 failed** (incluant `test_pr1_hir_sir_memory_footprint_baseline`, `test_pr3_compiled_static_delimiter_flags`, `test_pr3_schema_capabilities_and_fill_byte_validation`, `test_sir_lookup_dfdl_property_inherited_and_static_parity`, `test_sir_lookup_dfdl_property_parity_with_hir`).
- `cargo clippy --workspace --all-targets -- -D warnings` : **0 warnings**.
- `cargo check -p dfdl-core --no-default-features` : **OK** (`no_std`).
- `grep -rn "FramingExtrasPlan\|FramingExtrasId\|StaticDelimiterLiterals" crates/` : **0 occurrences**.
- `cargo test --workspace --release` : **0 échecs** sur les 9 crates (dont 573 unit tests `dfdl-core`, 194 tests `dfdl-tests` incluant la suite TDML Apache Daffodil & JPEG, `dfdl-schema`, `dfdl-jit`, `dfdl-benchmark`, `dfdl-payload-generator`, `dfdl-xml`, `dfdl-example`, `dfdl-dump`, `dfdl-layers`).
- `graft build` : **405 fichiers indexés** (`6995 nodes`, `14313 edges`).

---

## 4. Prochaines étapes (Roadmap PR 4–6)
1. **PR 4** : Unifier `DfdlProp<T>` → `RuntimeValue<T>`, déplacer `TermExprPlan` (400 B) + `StatementPlan` (96 B) hors de `SemanticTerm` (cible `SemanticTerm` ≤ 480 B) et ajouter des handles `ExprId` directs pour `encoding`/`byteOrder`.
2. **PR 5** : Consolider `CompiledValidationPlan`/`LoweredValidationConstraints` et nettoyer les tables/duplications `*FormatPlan`.
3. **PR 6** : Extraire `schema::common` et finaliser les garde-fous d'architecture CI.
