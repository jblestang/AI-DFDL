# Revue multi-domaines — Pull streaming à la Daffodil (`dfdl-io`, `dfdl-kernel`, `dfdl-layers`, `dfdl-parser`)

- **Date :** 2027-01-01T23:31:24+01:00
- **Périmètre :** `crates/dfdl-io`, `crates/dfdl-kernel`, `crates/dfdl-layers`, `crates/dfdl-parser`, `crates/dfdl-tests/tests/streaming_tcp_udp.rs`
- **Objectif :** Implémenter l'Option 1 (consommation pull à la demande façon Apache Daffodil), API unifiée flux/datagramme (`StreamMode::{Stream, Datagram}`), notification explicite des déconnexions, compatibilité `dfdlx:layer`, et routage multi-couches découplé (`LayeredRouter`) — 0 nouveau crate, 0 dépendance externe, 100 % `#![no_std]` + `alloc` dans les bibliothèques.

---

## 1. Architecture & Qualité de couplage

**Points forts :**
- **Zéro nouveau crate, zéro nouvelle dépendance :** `Cargo.toml` et `Cargo.lock` sont inchangés ; le découplage entre `dfdl-parser`, `dfdl-unparser`, `dfdl-validator` et `dfdl-layers` est intégralement préservé.
- **Framing 100 % porté par le schéma DFDL :** aucun `FramingHint` ni re-parse ; `MessageStream` réutilise `ParserEngine::parse_one_into_sink` (en mode `Stream`) et `ParserEngine::parse_into_sink` (en mode `Datagram`).
- **Séparation des responsabilités :**
  - `dfdl-io::io::stream` : transport abstrait (`BytePuller`, `BytePusher`, `DisconnectReason`, `StreamingByteSource`, `SlicePuller`).
  - `dfdl-parser::stream` : session message (`MessageStream`, `StreamItem`, `DisconnectReport`) et routage multi-couches agnostique du transport (`LayeredRouter`, `RouteRule`, `DecodedStack`).

**Remarque mineure (dette acceptable) :**
- `LayeredRouter::decode_nested` copie le payload `xs:hexBinary` de chaque couche intermédiaire via `to_vec` pour contourner l'emprunt de `outer_doc` déplacé dans `layers`. Pour des trames réseau classiques, le coût est négligeable ; une variante par référence pourrait être envisagée uniquement si un profilage montre un goulot sur très gros blobs imbriqués.

---

## 2. Sûreté Rust & `#![no_std]` + `alloc`

**Points forts :**
- Aucun `unsafe` (`#![forbid(unsafe_code)]`), zéro `unwrap`/`expect`/`panic`/`indexing_slicing`/`arithmetic_side_effects` dans tout le code de production.
- Compilation `cargo check --no-default-features -p dfdl-io -p dfdl-core -p dfdl-kernel -p dfdl-layers -p dfdl-parser` propre (0 warning).
- `std::net::{TcpListener, TcpStream, UdpSocket}` strictement confiné à `crates/dfdl-tests/tests/streaming_tcp_udp.rs`.
- `discard_consumed_and_rebase()` comptabilise les octets consommés en `u64` et remet `base_byte_offset` à `0`, évitant tout dépassement de `BitOffset(usize)` sur cible 32 bits.

**Point d'attention :**
- Sur une cible embarquée dont le PDU se termine à un offset non aligné sur l'octet (`!is_byte_aligned()`), `compact_after_message()` appelle `discard_before_current()` sans remettre `base_byte_offset` à `0` tant que le curseur reste mid-byte. C'est intentionnel pour préserver la phase binaire courante.

---

## 3. Réseau / TCP-UDP & Gestion des déconnexions

**Points forts :**
- **Anti-deadlock requête/réponse :** `StreamingByteSource::ensure_available(min_bytes)` s'arrête dès que `buffered_unread() >= min_bytes` sans tenter de remplir `read_chunk_size`. Vérifié par test TCP réel avec acquittement entre message 1 et message 2.
- **Invariant `peek_slice` / `peek_slice_at` :** retourne `None` tant que `avail < max_bytes && !eof`, forçant le basculement automatique sur lecture octet par octet quand un délimiteur multi-octets (ex. `\r\n`) est coupé entre deux segments TCP.
- **Cycle de vie déconnexion complet :** `GracefulEof`, `PeerReset`, `Timeout`, `LocalClose`, `TransportError(i32)` distingués proprement entre fermeture inter-messages (`StreamItem::Disconnected`, `trailing_bytes == 0`) et coupure en plein PDU (`StreamItem::TruncatedDisconnect` avec `rewind_whole_bytes()` préalable donnant le nombre exact d'octets incomplets, ex. 3 B pour un en-tête seul ou 5 B pour en-tête + début de payload).
- **Mode Datagramme strict :** `StreamMode::Datagram` réutilise exactement la même API (`MessageStream`) et rejette tout octet excédentaire avec `ParseKind::LeftoverData`.

**Remarque :**
- Pour un appelant `BytePuller` qui renvoie `PullResult::Bytes(0)` (convention POSIX/Rust `Read`), le résultat est normalisé en `GracefulEof`. Pour `BytePusher`, `PushResult::Written(0)` est converti en `DisconnectReason::TransportError(0)` afin d'éviter toute boucle infinie dans `push_all`.

---

## 4. Conformité DFDL & `dfdlx:layer`

**Points forts :**
- Zéro régression sur les 23 crates du workspace et sur la suite officielle TDML Apache Daffodil (`cargo test --workspace` : exit 0).
- `BitReader::has_bits()` respecte systématiquement `bit_limit` en amont et ne tire jamais d'octets au-delà d'une fenêtre bornée.
- `FixedLengthLayer` et `IPv4ChecksumLayer` émettent désormais `ParseKind::InsufficientData` avec `.with_shortage_bits(...)`.
- `layer_exec.rs` tire d'un seul coup les octets des couches bornées (`bit_limit` / `max_input_bytes`) et boucle de manière ciblée uniquement sur `InsufficientData` / `DelimiterMismatch` pour les couches auto-délimitées non bornées (`boundaryMark`, `gzip`), tout en laissant intacts les octets du PDU suivant.

**Limitation connue (identique à Apache Daffodil) :**
- Les couches gloutonnes bornées à EOF (`byteSwap`, `base64_MIME`, `lineFolded_IMF`, `aisPayloadArmor`, `checkDigit`) doivent être placées sous un parent borné (`explicit`, `prefixed`, `fixedLength` ou `boundaryMark`) sur un flux TCP ouvert ; le test `base64_MIME` vérifie ce pattern.

---

## 5. Sécurité & Résilience (Anti-DoS)

**Points forts :**
- `StreamingConfig::max_buffer_bytes` borne strictement la fenêtre glissante (défaut 16 MiB) ; tout dépassement positionne `limit_exceeded` et remonte en `DFDLErrorKind::ImplementationLimit` (`LimitKind::OutOfMemory`) — jamais masqué en `GracefulEof` ni en `InsufficientData`.
- Toutes les croissances de buffer passent par `Vec::try_reserve` et arithmétique vérifiée (`checked_add_usize`, `saturating_*`).
- `LayeredRouter` impose `max_depth` (défaut 16) pour empêcher toute encapsulation récursive infinie ou DoS CPU.
- `find_element` est itératif (pile explicite) pour éviter tout débordement de pile sur infoset profond.
- Mémoire O(1 PDU) vérifiée sur un flux TCP continu de 5 000 messages (fenêtre bornée à ≤ 8 192 octets).

---

## 6. Vérifications exécutées

| Gate | Résultat |
|---|---|
| `cargo check --no-default-features -p dfdl-io -p dfdl-core -p dfdl-kernel -p dfdl-layers -p dfdl-parser` | PASS (0 warning) |
| `cargo test -p dfdl-io -p dfdl-kernel -p dfdl-layers -p dfdl-parser` | PASS (`dfdl-io` 31/31, `dfdl-kernel` 36/36, `dfdl-parser` 141/141) |
| `cargo test -p dfdl-tests --test streaming_tcp_udp` | PASS (10/10 en 0,11 s) |
| `cargo test --workspace` | PASS (exit 0, suite TDML Daffodil incluse) |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS (0 warning) |
| `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` | PASS (0 warning) |
| `cargo fmt --all -- --check` | PASS |
| Ratio doc (`dfdl-io/src/io/stream.rs` / `dfdl-parser/src/stream.rs` / `dfdl-unparser/src/stream.rs`) | 48,68 % / 33,54 % / 52,80 % (≥ 1/3) |

## 7. Complément TX symétrique (`MessageSink`) & assert `magic`
- `crates/dfdl-unparser/src/stream.rs` : `MessageSink<'a, W: BytePusher>` + `SendOutcome::{Sent, Disconnected}`, réutilisation du `VecByteSink`, `#![no_std]` + `alloc`, test unitaire d'écritures partielles (1 octet/appel) et de coupure `PeerReset`.
- `crates/dfdl-tests/tests/streaming_tcp_udp.rs` : `test_tcp_message_sink_to_message_stream_roundtrip` vérifie le round-trip complet `MessageSink` → TCP → `MessageStream` (11/11 PASS).
- `crates/dfdl-example/schemas/tcp_multilayer_envelope.dfdl.xsd` : `<dfdl:assert>{ . eq 57089 }</dfdl:assert>` sur `magic` (`0xDF01`) + test `test_invalid_magic_rejected_by_assert` (3/3 PASS).
