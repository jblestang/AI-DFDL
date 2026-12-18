# AI-DFDL Phase 2 Review — `InfosetArena`, Direct Zero-Alloc Engines & Residual Path Elision

**Date :** `2026-12-18 08:16:47 +01:00`  
**Branche :** `chore/remove-unused-crates` (base `a8fce9f`, changements locaux non commités)  
**Périmètre revu :**
- [`crates/dfdl-core/src/infoset/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/arena.rs) & [`mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/mod.rs)
- [`crates/dfdl-core/src/kernel/shared/binary_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/binary_scalar.rs) & [`crates/dfdl-core/src/io/sink.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/io/sink.rs)
- [`crates/dfdl-core/src/kernel/parser/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs) & [`parser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/mod.rs)
- [`crates/dfdl-core/src/kernel/unparser/arena.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/arena.rs) & [`unparser/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs)
- [`crates/dfdl-core/src/infoset/tree/query.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs), [`tree/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/mod.rs), [`expr/eval/mod.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/mod.rs), [`expr/eval/navigation.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/expr/eval/navigation.rs)
- [`crates/dfdl-benchmark/src/{lib.rs, main.rs, workloads.rs}`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-benchmark/src/workloads.rs)

---

## 1. Revue d'architecture & sémantique DFDL

1. **Représentation mémoire compacte (`InfosetArena`)**
   - `ArenaValue` = **24 B**, `ArenaElementState` = **24 B** (supposé `<= 24 B` par assertions compile-time), `ArenaNode` = **72 B** (`<= 80 B`), `SemanticTerm` inchangé à **400 B**.
   - Topologie intrusive par indices `u32` (`parent`, `first_child`, `last_child`, `next_sibling`, `child_count`) et slab contigu `Vec<u8>` : `reset()` met à zéro la table logique sans libérer les capacités (`nodes_capacity()`, `bytes_capacity()`), permettant **0 allocation tas** en régime établi.
2. **Contrat strict sans repli silencieux (« fail loudly »)**
   - L'éligibilité est décidée **statiquement en amont** via [`schema_supports_direct_arena`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs) et [`schema_supports_direct_arena_unparse`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/arena.rs) à l'aide d'un bitset pile `[u64; 32]` (0 allocation jusqu'à 2 048 termes).
   - Les schémas non couverts (W3 CSV délimité, W4 expressions dynamiques, W5 backtracking PoU, W6 OVC forward suspendu) délèguent explicitement **avant lecture/écriture** au chemin général (`parse_document_with_diagnostics` + `ingest_document` / `to_document` + `unparse_document_with_diagnostics`).
   - Une fois engagés sur le chemin direct, **toute erreur** (EOF, troncature, initiateur manquant, BCD invalide, clé `choiceDispatchKey` absente, type/longueur invalide à l'unparse, dépassement de cadre explicite `FixedBits`) renvoie directement `Err(DFDLError)` sans jamais tenter un fallback implicite.
3. **Parité DFDL & factorisation**
   - Validation `Limited` / `Full` préservée via [`push_arena_scalar_validation`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs) et [`validate_unparse_facets_and_fixed`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/mod.rs), avec zéro coût lorsque `ValidationMode::Off`.
   - Entités pad (`%#r00;`, `%SP;`) unifiées via [`decode_single_ascii_pad_byte`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs) et encodeurs/trimmeurs partagés dans [`binary_scalar.rs`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/shared/binary_scalar.rs) (`trim_fixed_ascii_slice`, `encode_bcd_layout_parts`, `encode_bcd_layout_arena`).
   - Restauration systématique de `BitReader::bit_limit` en sortie de `arena_parse_complex_element` même en cas d'erreur enfant.
   - Chemin relatif sans allocation [`count_simple_relative_siblings`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/infoset/tree/query.rs) respectant `is_parent()` / `is_self()` même lorsque le parser Pest laisse `PathAxis::Child` sur `..` / `.`, et préservant la priorité `PreferDefaultNamespace` et `ctx.ovc_values`.

---

## 2. Sûreté, `#![no_std]` & Portes CI

Toutes les portes ont été exécutées **après le dernier édit** et ont réussi à 100 % :
- `cargo clippy --workspace --all-targets -- -D warnings` : **0 warning**, **0 erreur** (`#![deny(missing_docs)]` satisfait dans `dfdl-benchmark`, zéro `unsafe`, zéro `unwrap`/`indexing_slicing`).
- `cargo check -p dfdl-core --no-default-features` : **OK** (1.60s).
- `cargo check -p dfdl-core --no-default-features --target thumbv7m-none-eabi` : **OK** (1.72s).
- `cargo test -p dfdl-core --lib -- arena` (debug) : **10 passed, 0 failed**.
- `cargo test -p dfdl-core --lib -- infoset::` (debug) : **25 passed, 0 failed**.
- `cargo test --release -p dfdl-core --lib` : **574 passed, 0 failed**.
- `cargo test --release --workspace --exclude dfdl-tests` : **OK (0 failed)**.
- `cargo test --release -p dfdl-tests -- --skip test_apache_daffodil_official_tdml_suite` : **OK (0 failed)**.
- `cargo test --release -p dfdl-tests test_apache_daffodil_official_tdml_suite -- --nocapture` : **`4,619 Passed (98.5%), 68 XFailed (1.5%), 0 Failed`**.

---

## 3. Benchmarks & Télémétrie Allocations (`dfdl-benchmark`)

### `--qualify [5/5]` — Régime établi (`InfosetArena` + `VecByteSink` réutilisés)

| Workload / Op | Fused Mean | Arena Mean | Speedup vs Fused | Arena Allocs | Arena Bytes |
|---|---:|---:|---:|---:|---:|
| `Parse: W1 Fixed Binary (64B Track)` | 790 ns | 976 ns | 0.81x | **0** | **0 B** |
| `Unparse: W1 Fixed Binary (64B Track)` | 432 ns | 996 ns | 0.43x | **0** | **0 B** |
| `Parse: W2a Repeated Multi-Msg (192B)` | 3.83 µs | **1.61 µs** | **2.38x** | **0** | **0 B** |
| `Unparse: W2a Repeated Multi-Msg (192B)` | 2.45 µs | **1.60 µs** | **1.54x** | **0** | **0 B** |
| `Parse: W2b Repeated uint32x64 (256B)` | 1.07 µs | **936 ns** | **1.14x** | **0** | **0 B** |
| `Unparse: W2b Repeated uint32x64 (256B)` | 677 ns | **625 ns** | **1.08x** | **0** | **0 B** |
| `W3..W6` (délégation amont) | — | — | 0.69x–0.97x | identique + arène | identique + arène |

### Standalone FakeTDL (`--nocapture`, 10 000 itérations)

| Opération | Baseline | Phase 1 | Phase 2 Raw | Phase 2 **`InfosetArena`** | Gain Arena vs Baseline |
|---|---:|---:|---:|---:|---:|
| `64B Parse` | 1.11 µs | 772 ns | 772 ns | 1.05 µs (`0 allocs`) | +5% (`-9 allocs`) |
| `64B Unparse` | 580 ns | 446 ns | 448 ns | 1.00 µs (`0 allocs`) | `-2 allocs` (cf. §5) |
| `64B Roundtrip` | 1.51 µs | 1.25 µs | 1.29 µs | 1.89 µs (`0 allocs`) | `-11 allocs` |
| **`192B File Parse`** | 4.09 µs | 3.89 µs | 3.91 µs | **1.54 µs** (`117.18 MB/s`) | **2.66x (`-49 allocs`)** |
| **`192B File Unparse`** | 2.87 µs | 2.92 µs | **2.46 µs** *(Step 2.3)* | **1.56 µs** (`115.55 MB/s`) | **1.84x (`-29 allocs`)** |
| **`192B File Roundtrip`** | 7.19 µs | 7.03 µs | 6.84 µs | **3.19 µs** (`56.90 MB/s`) | **2.25x (`-78 allocs`)** |

---

## 4. Compteurs PMU Apple M2 (`xctrace` Standalone FakeTDL)

Traces capturées sur Apple M2 (`p2_*` dans `scratch/traces/`), extraites via [`extract_exact.py`](file:///Users/jean-baptiste/.gemini/antigravity/brain/6207d396-3daf-477a-9b62-3f2af7c8c02d/scratch/extract_exact.py) (note : la passe `p2_ftdl_*` inclut désormais le stage `[3b/5]` `InfosetArena` en plus des stages existants) :

| Métrique PMU (Standalone FakeTDL) | Baseline | Phase 1 | **Phase 2** | Évolution Phase 1 → Phase 2 |
|---|---:|---:|---:|---|
| **IPC** (`bottlenecks`) | 4.943 | 4.971 | **5.122** | **+0.151** (`+3.0%`) |
| **IPC** (`delivery` / `l1d`) | — | 5.055 / 5.004 | **5.139 / 5.246** | **+0.084 / +0.242** |
| **Useful Work %** | 66.50% | 67.82% | **71.22%** | **+3.40 pts** |
| **Delivery Stall %** (BW / Lat) | 20.23% (11.59% / 8.18%) | 20.10% (12.03% / 7.30%) | **16.87% (10.97% / 6.00%)** | **-3.23 pts** |
| **Processing %** | 8.18% | 7.50% | 7.92% | +0.42 pt |
| **Discarded %** | 5.13% | 4.60% | **4.03%** | **-0.57 pt** |
| **`l1d_load_miss` MPKI** | — | 1.621 | **0.817** | **-49.6%** |
| **`l1d_store_miss` MPKI** | — | 1.673 | **0.491** | **-70.7%** |
| **`l1d_tlb_miss` MPKI** | — | 0.120 | **0.032** | **-73.3%** |
| **`discarded_branch` MPKI** | — | 0.534 | **0.414** | **-22.5%** |
| **`discarded_memory` MPKI** | — | 0.355 | **0.258** | **-27.3%** |

---

## 5. Remarques & piste d'amélioration immédiate identifiée par PMI

1. **[P0 — Micro-opt] Précalculer l'éligibilité `direct_arena` dans `SemanticSchema` :**  
   Sur `W1` (64B Track), `InfosetArena` atteint **0 allocation** mais reste plus lent que le chemin fusionné classique (`976 ns` vs `790 ns` en parse, `996 ns` vs `432 ns` en unparse). Les échantillons PMI `p2_ftdl_l1d.trace` et `p2_ftdl_discarded.trace` pointent directement le coupable : [`term_framing_ok`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs), [`check_term_parse`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs), [`check_term_unparse`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/unparser/arena.rs) et [`simple_codec_supported`](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-core/src/kernel/parser/arena.rs) consomment ~15 % des cycles totaux et ~22 % des échecs de prédiction / miss L1D (`Counter 6` = 17.7 % dans `check_term_unparse`), car l'éligibilité des 49 termes est recalculée à **chaque appel** au lieu d'être mémorisée une fois pour toutes sous forme de 2 booléens sur `SemanticSchema`.  
   -> **Gain attendu :** suppression de ~400–550 ns par appel (rendant `W1 64B` plus rapide que le chemin fusionné classique en plus du `0 alloc`).
2. **[P1 — DFDL couverture]** Pour les workloads orientés texte (`W3 CSV`) ou à expressions dynamiques (`W4`/`W5`/`W6`), l'ajout progressif d'un codec délimité/expression dans `parser/arena.rs` & `unparser/arena.rs` permettrait d'éliminer les dernières allocations (`35–148 allocs` actuelles dues à la délégation vers `InfosetBuilder` / `to_document()`).
