# SPEC_MAPPING.md — Normative Section to Implementation Module Mapping

## 1. Overview

This document maps the normative sections of the [OGF GFD-R-P.240 (DFDL 1.0) Specification](https://daffodil.apache.org/docs/dfdl/#_Toc62570038) and companion standards ([XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/), [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) / [Part 2](https://www.w3.org/TR/xmlschema-2/), [XPath 2.0](https://www.w3.org/TR/xpath20/) / [F&O](https://www.w3.org/TR/xpath-functions/), [Apache Daffodil Extensions](https://daffodil.apache.org/dfdl-extensions/), [Layers](https://daffodil.apache.org/layers/), [TDML](https://daffodil.apache.org/tdml/), and [UDFs](https://daffodil.apache.org/udf/)) to their target crates and modules.

## 2. Dependency-Ordered Architecture & Section Mapping

```mermaid
graph LR
    A[Sec A: Workspace] --> B[Sec B: Errors & Core]
    B --> C[Sec C: XML Parser]
    B --> D[Sec D: Bit/Byte I/O]
    B --> E[Sec E: Infoset]
    E --> F[Sec F: Compiled IR]
    B --> F
    E --> G[Sec G: Expressions]
    F --> G
    C --> H[Sec H: Schema Compiler]
    F --> H
    G --> H
    D --> I[Sec I: Execution Kernel]
    E --> I
    F --> I
    G --> I
    H --> I
    I --> J[Sec J: Binary Primitives]
    I --> K[Sec K: Length & Alignment]
    J --> K
    I --> L[Sec L: Text Encodings]
    K --> L
    K --> M[Sec M: Delimiters & Regex]
    L --> M
    I --> N[Sec N: Sequences & Arrays]
    K --> N
    L --> N
    M --> N
    D --> O[Sec O: Choices & Backtracking]
    G --> O
    I --> O
    M --> O
    N --> O
    G --> P[Sec P: Variables & Nils]
    I --> P
    N --> P
    O --> P
    P --> Q[Sec Q: Advanced Scalars & Layers]
    Q --> R[Sec R: Conformance & Tooling]
```

### Section A — Specification Contract & Workspace Foundation
- **Normative Reference**: [DFDL 1.0 §1](https://daffodil.apache.org/docs/dfdl/#_Toc62570039), [DFDL 1.0 §2](https://daffodil.apache.org/docs/dfdl/#_Toc62570045), [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [DFDL 1.0 §23](https://daffodil.apache.org/docs/dfdl/#_Toc62570233)
- **Dependencies**: None
- **Module Mapping**: Workspace root `Cargo.toml`, `dfdl-core::{lib, spec}`
- **Target Verification**: `#![no_std]` + `alloc` build, `#![forbid(unsafe_code)]`, baseline conformance metadata

### Section B — Core Vocabulary, Errors, Limits & Panic-Free Utilities
- **Normative Reference**: [DFDL 1.0 §3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570047), [DFDL 1.0 §3.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570048), [DFDL 1.0 §9.1.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570106), [DFDL 1.0 §9.1.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570107), [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234), [DFDL 1.0 Appendix E](https://daffodil.apache.org/docs/dfdl/#_Toc62570272), [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273)
- **Dependencies**: Section A
- **Module Mapping**: `dfdl-types::{error, limits, numeric, qname, util}` (re-exported via `dfdl-core::{error, limits, types, util}`)
- **Target Verification**: Checked numeric ops, fallible reservations, typed diagnostic structs

### Section C — Panic-Free Streaming XML Parser
- **Normative Reference**: [XML 1.0 (Fifth Edition)](https://www.w3.org/TR/xml/), [Namespaces in XML 1.0](https://www.w3.org/TR/xml-names/), [DFDL 1.0 §24](https://daffodil.apache.org/docs/dfdl/#_Toc62570234)
- **Dependencies**: Section B
- **Module Mapping**: `dfdl-xml` (`dfdl_xml::{lib, error, event, limits, reader}`)
- **Target Verification**: Standalone `#![no_std]` leaf XML pull reader, streaming namespace stack, entity/depth limits

### Section D — Transactional Bit and Byte I/O
- **Normative Reference**: [DFDL 1.0 §9.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570108), [DFDL 1.0 §11.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570139), [DFDL 1.0 §11.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570140), [DFDL 1.0 §12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)
- **Dependencies**: Section B
- **Module Mapping**: `dfdl-io::io::{traits, source, sink, byte_order, bitstream}` (re-exported via `dfdl-core::io`)
- **Target Verification**: MSBF/LSBF bit readers and writers, checkpoints, rollback/commit

### Section E — Typed Values and DFDL Infoset
- **Normative Reference**: [DFDL 1.0 §4](https://daffodil.apache.org/docs/dfdl/#_Toc62570049) ([§4.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570050)–[§4.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570055)), [DFDL 1.0 §5.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570057), [DFDL 1.0 §11.2.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570138)
- **Dependencies**: Section B, Section D
- **Module Mapping**: `dfdl-infoset::{arena, calendar, events, iso_calendar, pua, state, value}` and `dfdl-core::infoset::tree`
- **Target Verification**: Simple/complex infoset nodes, nil/empty/absent distinctions, XML PUA remapping

### Section F — Compiled Schema Intermediate Representation
- **Normative Reference**: [DFDL 1.0 §§5–8](https://daffodil.apache.org/docs/dfdl/#_Toc62570056), [DFDL 1.0 §10](https://daffodil.apache.org/docs/dfdl/#_Toc62570132), [DFDL 1.0 Appendix G](https://daffodil.apache.org/docs/dfdl/#_Toc62570274)
- **Dependencies**: Section B, Section E
- **Module Mapping**: `dfdl-hir::{builder, ir, properties, lowering}`, `dfdl-sir::{common, semantic, types}`
- **Target Verification**: Pest-compiled pattern/entity IR, graph validation, interned property storage, cycle detection

### Section G — Property Resolution and Expression Engine
- **Normative Reference**: [DFDL 1.0 §6.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570071), [DFDL 1.0 §7](https://daffodil.apache.org/docs/dfdl/#_Toc62570076), [DFDL 1.0 §8.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570095), [DFDL 1.0 §18](https://daffodil.apache.org/docs/dfdl/#_Toc62570215) ([§18.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570216)–[§18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)), [XPath 2.0](https://www.w3.org/TR/xpath20/), [XPath 2.0 F&O](https://www.w3.org/TR/xpath-functions/), [Apache Daffodil UDFs](https://daffodil.apache.org/udf/)
- **Dependencies**: Section B, Section E, Section F
- **Module Mapping**: `dfdl-core::expr::{ast, parser, variables, fn_signatures, properties}`, `dfdl-hir::properties::{keys, meta, scope, store, resolution}`, `dfdl-expression::{context, functions, navigation, operators, value_length}`
- **Target Verification**: Path navigation, XPath 2.0/DFDL/extension functions, UDF registry, scoped property resolution

### Section H — XSD/DFDL Schema Compiler
- **Normative Reference**: [DFDL 1.0 §5.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570058), [DFDL 1.0 §§6–8](https://daffodil.apache.org/docs/dfdl/#_Toc62570068), [XML Schema 1.0 Part 1](https://www.w3.org/TR/xmlschema-1/) / [Part 2](https://www.w3.org/TR/xmlschema-2/)
- **Dependencies**: Section C, Section F, Section G
- **Module Mapping**: `dfdl-schema::{annotation, resolver, xsd_ast, compiler::{elements, groups, schema_doc, annotations, lower}}`
- **Target Verification**: XML event to schema IR lowering, property scoping (`dfdl:ref`, format inheritance), import/include resolution

### Section I — Bidirectional Execution Kernel & JIT Backend
- **Normative Reference**: [DFDL 1.0 §9](https://daffodil.apache.org/docs/dfdl/#_Toc62570103) ([§9.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570104), [§9.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570117), [§9.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570130), [§9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131))
- **Dependencies**: Section D, Section E, Section F, Section G, Section H
- **Module Mapping**: `dfdl-parser`, `dfdl-unparser`, `dfdl-validator`, `dfdl-kernel::shared`, `dfdl-jit::{layout, optimizer, compiler}`
- **Target Verification**: Parse & unparse state machine traversal, validation modes, Cranelift JIT acceleration

### Section J — Fundamental Binary Primitive & Packed Codecs
- **Normative Reference**: [DFDL 1.0 §13.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570168), [DFDL 1.0 §13.7.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570169), [DFDL 1.0 §13.8](https://daffodil.apache.org/docs/dfdl/#_Toc62570170), [DFDL 1.0 §13.10](https://daffodil.apache.org/docs/dfdl/#_Toc62570172), [DFDL 1.0 §13.14](https://daffodil.apache.org/docs/dfdl/#_Toc62570178), [IEEE 754](https://standards.ieee.org/ieee/754/6210/)
- **Dependencies**: Section I
- **Module Mapping**: `dfdl-io::codec::{decimal, packed, ibm390}`, `dfdl-parser::binary`, `dfdl-unparser::element::binary`
- **Target Verification**: Big/little endian, signed/unsigned, sub-byte integers, IEEE/IBM390 floats, packed/BCD/IBM4690, booleans, hexBinary

### Section K — Position, Alignment, Length, Padding & Bounded Regions
- **Normative Reference**: [DFDL 1.0 §12](https://daffodil.apache.org/docs/dfdl/#_Toc62570143) ([§12.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570144)–[§12.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570150))
- **Dependencies**: Section G, Section I, Section J
- **Module Mapping**: `dfdl-kernel::shared::framing`, `dfdl-hir::properties::resolution::framing` (`leadingSkip`/`trailingSkip` caps emit `ImplementationLimit(LimitKind::SkipLength)`, `AUD-H01`), `dfdl-parser::element::{checks, occurrence}`, `dfdl-unparser::{framing, prefix, measure}`
- **Target Verification**: Skips, implicit/MTA/packed alignment, `explicit`/`delimited`/`implicit`/`prefixed`/`pattern`/`endOfParent` lengths

### Section L — Text Encodings and Scalar Text Representation
- **Normative Reference**: [DFDL 1.0 §§11–13](https://daffodil.apache.org/docs/dfdl/#_Toc62570133) ([§11](https://daffodil.apache.org/docs/dfdl/#_Toc62570133), [§13.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570160), [§13.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570163), [§13.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570165), [§13.9](https://daffodil.apache.org/docs/dfdl/#_Toc62570171), [Appendix D](https://daffodil.apache.org/docs/dfdl/#_Toc62570252))
- **Dependencies**: Section G, Section I, Section K
- **Module Mapping**: `dfdl-encodings::{ascii, utf8, utf16, utf32, ebcdic, iso8859_1, iso8859_13, custom, sub_byte}`, `dfdl-kernel::shared::{rounding, numbers}`, `dfdl-parser::{numbers, text}`, `dfdl-unparser::element::text`
- **Target Verification**: Standard & sub-byte encodings, text number patterns (`#`, `0`, `E`, `V`, `P`, `@`), zoned overpunch, text booleans

### Section M — Delimiters, Escaping, and DFDL Regular Expressions
- **Normative Reference**: [DFDL 1.0 §6.3.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570072), [DFDL 1.0 §6.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570074), [DFDL 1.0 §12.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570149), [DFDL 1.0 §13.2.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570161), [DFDL 1.0 §19](https://daffodil.apache.org/docs/dfdl/#_Toc62570229), [DFDL 1.0 Appendix A](https://daffodil.apache.org/docs/dfdl/#_Toc62570240), [DFDL 1.0 Appendix C](https://daffodil.apache.org/docs/dfdl/#_Toc62570248)
- **Dependencies**: Section G, Section K, Section L
- **Module Mapping**: `dfdl-regex`, `dfdl-core::pattern`, `dfdl-kernel::shared::delimiters`, `dfdl-parser::{delimiters, text::{delim_scan, escape}}`
- **Target Verification**: Escape block/character processing, zero-alloc delimiter scanning, bounded DFDL regex matching

### Section N — Sequences, Groups, Optional Elements, and Arrays
- **Normative Reference**: [DFDL 1.0 §14](https://daffodil.apache.org/docs/dfdl/#_Toc62570181) ([§14.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570183), [§14.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570187)), [DFDL 1.0 §16](https://daffodil.apache.org/docs/dfdl/#_Toc62570198) ([§16.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570199))
- **Dependencies**: Section I, Section K, Section L, Section M
- **Module Mapping**: `dfdl-parser::{groups::{sequence, group_ref}, element::{mod, unordered}}`, `dfdl-unparser::groups::{mod, ordered, unordered, emptiness}`
- **Target Verification**: `minOccurs`/`maxOccurs`, `occursCountKind` (`fixed`/`implicit`/`parsed`/`expression`/`stopValue`), separator suppression, unordered sequences

### Section O — Choices, Uncertainty, Assertions, and Discriminators
- **Normative Reference**: [DFDL 1.0 §7.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570086), [DFDL 1.0 §7.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570088), [DFDL 1.0 §9.1.1](https://daffodil.apache.org/docs/dfdl/#_Toc62570105), [DFDL 1.0 §9.3.3](https://daffodil.apache.org/docs/dfdl/#_Toc62570120), [DFDL 1.0 §9.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570125), [DFDL 1.0 §15](https://daffodil.apache.org/docs/dfdl/#_Toc62570193)
- **Dependencies**: Section D, Section G, Section I, Section M, Section N
- **Module Mapping**: `dfdl-parser::{groups::choice, element::{checks::asserts, occurrence::statements}}`, `dfdl-unparser::groups::choice`
- **Target Verification**: Speculative parsing, direct choice dispatch (`choiceDispatchKey`), discriminators, assertions, rollback

### Section P — Defaults, Nils, Variables, Calculated Values & Hidden Groups
- **Normative Reference**: [DFDL 1.0 §7.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570090), [DFDL 1.0 §9.4](https://daffodil.apache.org/docs/dfdl/#_Toc62570121), [DFDL 1.0 §9.7](https://daffodil.apache.org/docs/dfdl/#_Toc62570131), [DFDL 1.0 §13.15](https://daffodil.apache.org/docs/dfdl/#_Toc62570179), [DFDL 1.0 §13.16](https://daffodil.apache.org/docs/dfdl/#_Toc62570180), [DFDL 1.0 §14.5](https://daffodil.apache.org/docs/dfdl/#_Toc62570192), [DFDL 1.0 §17](https://daffodil.apache.org/docs/dfdl/#_Toc62570212), [DFDL 1.0 §18.2](https://daffodil.apache.org/docs/dfdl/#_Toc62570217), [DFDL 1.0 §18.6](https://daffodil.apache.org/docs/dfdl/#_Toc62570228)
- **Dependencies**: Section G, Section I, Section N, Section O
- **Module Mapping**: `dfdl-core::expr::variables`, `dfdl-parser::element::occurrence::{nil, ivc}`, `dfdl-parser::element::checks::asserts` (`MissingNode` RSDE gated by `compat_ivc_infoset_rsde` per GFD.240 §7.3.1 / §23.5.3, `AUD-B05`), `dfdl-unparser::{suspensions, groups::suspension_replay, element::nil}`
- **Target Verification**: Element defaults, nil representations, `inputValueCalc`/`outputValueCalc` suspensions, `hiddenGroupRef`

### Section Q — Calendars, Localization & Layer Transforms
- **Normative Reference**: [DFDL 1.0 §§13.11–13.13](https://daffodil.apache.org/docs/dfdl/#_Toc62570173), [BCP 47](https://www.rfc-editor.org/info/bcp47), [IANA Time Zone Database](https://www.iana.org/time-zones), [Unicode LDML Dates](https://unicode.org/reports/tr35/tr35-dates.html), [Apache Daffodil Layers](https://daffodil.apache.org/layers/)
- **Dependencies**: Sections A through P
- **Module Mapping**: `dfdl-infoset::iso_calendar`, `dfdl-sir::common::validate_calendar_time_zone` (single canonical timezone validator shared by HIR and schema compiler, `AUD-H03`), `dfdl-kernel::shared::calendar` (bundled `jiff` TZDB + ICU4X), `dfdl-parser::calendar`, `dfdl-unparser::element::calendar`, `dfdl-layers` (plus opt-in `truncate_datetime_to_millis` engine tunable). `dfdl:floating="yes"` (§14.4) is implemented in `dfdl-schema::compiler::lower::groups` (`validate_floating_sequence_members`) and `dfdl-parser::element::floating` (`parse_floating_sequence`). Note: `dfdl:textBidi="yes"` is removed/reserved in GFD.240 and explicitly rejected with `SchemaDefinition`; `dfdlx:objectKind="chars"` is a proprietary Daffodil extension (not DFDL 1.0).
- **Target Verification**: ICU4X pattern formatting/parsing, IANA timezone/DST resolution, binary calendar epochs, built-in layer transforms (`base64`, `gzip`, `ipv4_checksum`, `byteswap`, `ais`, `linefold`, etc.)

### Section R — Conformance, Interoperability, Tooling & Hardening
- **Normative Reference**: [DFDL 1.0 §22](https://daffodil.apache.org/docs/dfdl/#_Toc62570232), [DFDL 1.0 Appendix F](https://daffodil.apache.org/docs/dfdl/#_Toc62570273), [Apache Daffodil TDML](https://daffodil.apache.org/tdml/)
- **Dependencies**: Sections A through Q
- **Module Mapping**: `dfdl-tests` (including `escape_scheme_conformance`, `differential_backend_parity`, `fast_path_differential_parity`, and `fuzz_smoke`), `dfdl-fallback-conformance` (7 TDML suites), `fuzz/` (9 libFuzzer targets incl. `fuzz_differential_parity`, `fuzz_expression`, `fuzz_unparser_arbitrary`, and host-only `fuzz_jit`), `dfdl-dump`, `dfdl-benchmark`, `dfdl-example`, `dfdl-payload-generator`
- **Target Verification**: TDML conformance suites, parse/unparse roundtrip suites, fuzzing & PCAP/protocol examples
