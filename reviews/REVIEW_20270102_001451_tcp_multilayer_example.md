# Revue multi-domaines — Exemple TCP 2 couches (`<xs:import>` + `dfdl:choiceDispatchKey`)

- **Date :** 2027-01-02T00:14:51+01:00
- **Périmètre :**
  - `crates/dfdl-example/schemas/tcp_management.dfdl.xsd`
  - `crates/dfdl-example/schemas/tcp_multilayer_envelope.dfdl.xsd`
  - `crates/dfdl-example/examples/tcp_multilayer_dispatch.rs`
  - `crates/dfdl-example/tests/test_tcp_multilayer_dispatch.rs`
  - `crates/dfdl-example/Cargo.toml`

## 1. Architecture & DFDL
- **100 % DFDL 1.0 standard** : l'enveloppe `TcpFrame` (sans `targetNamespace`) importe deux schémas indépendants via `<xs:import schemaLocation="..."/>` (`urn:dfdl:example:management` et `urn:com.owlcyberdefense.fakeTDL`) et dispatche sur `dfdl:choiceDispatchKey="{ xs:string(../protocolId) }"` (`0` → `mgmt:ManagementMessageType`, `1` → `fakeTDL:fakeTDLType`).
- **Résolution d'URI pluggable** : `resolve_schema_uri` sert `tcp_management.dfdl.xsd` en mémoire et délègue `fakeTDLType.dfdl.xsd` (plus ses includes transitifs) à `dfdl_benchmark::resolve_faketdl_schema`, sans aucune modification des crates cœur.
- **Découpage réseau propre** : un seul `MessageStream<TcpPuller>` consomme les 2 couches à la demande sur TCP (goutte-à-goutte 1 B, coupure mid-payload, coupure mid-header, rafale coalescée).
- **Corrections trouvées à la vérification** :
  - `compile_str_with_resolver_and_root(..., Some("TcpFrame"))` requis (comme `dfdl_benchmark::compile_faketdl_schema`) à cause de la référence amont inutilisée `fakeTDL:fakeTDL` dans `fakeTDL-base.dfdl.xsd`.
  - Préfixe namespace `../mgmt:detailLen` requis dans `tcp_management.dfdl.xsd` (`elementFormDefault="qualified"`).

## 2. Sûreté Rust & Qualité
- Zéro `unsafe`, zéro `unwrap`/`expect`/`panic`/`indexing_slicing`/`arithmetic_side_effects` dans `examples/tcp_multilayer_dispatch.rs` (aucun `#![allow(...)]`).
- Ratio doc dans `examples/tcp_multilayer_dispatch.rs` : **40,86 %** (76 commentaires / 186 lignes de code, ≥ 1/3).
- `as_chunks::<64>()` utilisé conformément à clippy Rust 1.98.
- Gestion propre des déconnexions (`GracefulEof`, `PeerReset`, `Timeout`, `TransportError`) et des erreurs de thread expéditeur.

## 3. Sécurité
- `detailLen` borné sur `u8` (≤ 255 octets), `payloadLength` borné sur `u16`, et tout `protocolId` inconnu (ex. `9`) échoue proprement avec `DFDLErrorKind::Parse`.
- Réseau strictement confiné à `127.0.0.1:0` (loopback éphémère).

## 4. Vérifications
- `cargo run -p dfdl-example --example tcp_multilayer_dispatch` : **PASS** (6/6 trames décodées, 342 octets, `GracefulEof`, 0 trailing).
- `cargo test -p dfdl-example` : **PASS** (tous les tests existants + `test_tcp_multilayer_dispatch` 2/2).
- `cargo clippy -p dfdl-example --all-targets -- -D warnings` : **PASS** (0 warning).
- `RUSTDOCFLAGS="-D warnings" cargo doc -p dfdl-example --no-deps` : **PASS**.
- `cargo fmt --all -- --check` : **PASS**.
