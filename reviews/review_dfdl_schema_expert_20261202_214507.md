# OGF DFDL v1.0 (GFD.240) Expert Review — `crates/dfdl-schema`

- **Date:** 2026-12-02 21:45:07 CET
- **Scope:** Strictly `crates/dfdl-schema` (all 20 non-test Rust source files, ~13,800 LOC; cross-checked at boundaries with `dfdl-core` to eliminate false positives).
- **Standard:** OGF DFDL v1.0 (GFD.240) — all schema-related normative sections (§5, §6, §7, §8, §11–§17, §23) + W3C XML Schema 1.0 Part 1 & Part 2 + XML Namespaces 1.0.
- **Note on Verification:** Every finding below was verified directly against source lines and cross-checked against DFDL v1.0 and Apache Daffodil TDML tests (for example, UTF-16/UTF-32 8-bit implicit alignment in `lower/helpers.rs:26-46` was verified as **normatively correct** per DFDL v1.0 Table 13/14 and `DFDL-12-019R` and is intentionally excluded).

---

## Executive Summary

| Severity | Count | Summary |
|---|---:|---|
| **P0 (Critical)** | **28** | Silent miscompiles, valid schemas dropped, cross-document `<dfdl:format>` leakage, `<xs:documentation>` executed as DFDL, zero XML namespace checks, parser stream corruption (`xs:complexType` early `break`, `element name="restriction"` early `break`), hardcoded TDML hacks & `bindings().len()` thresholds, false SDEs from unguarded inherited property checks, missing `prefixLengthType` & circularity SDEs, `outputValueCalc` bypassing physical checks. |
| **P1 (High)** | **26** | Missing Table 10 placement & cardinality checks, unknown properties/annotations silently accepted, short-form on `xs:schema`/`xs:restriction`, `dfdl:` prefix allowed on annotation attrs, QName/default-NS/cross-NS fallback bugs, duplicate `defineEscapeScheme`/`defineVariable`/`setVariable` allowed, facet & derived-integer misclassifications, nillable/binary/calendar/escape-scheme/model-group static SDE gaps, `dfdlx:repType` errors swallowed. |
| **P2 (Medium)** | **11** | XSD element/group structural attribute edge cases, `CachingResolver` ignoring `base_uri`, `PropertyStore` attribute leaks, stale outer `separator`, unresolved `global_format` extension flags, `YesNoEnum` laxity, `endOfParent` unimplemented, empty complex delimited sequence false SDE, `occursStopValue` & positional sequence edge cases, dead/duplicated checks. |
| **Total** | **65** | Full coverage of all 20 non-test files in `crates/dfdl-schema/src/`. |

### Normative Coverage Matrix (OGF DFDL v1.0)

| DFDL v1.0 Section | Topic | Status | Key Defect IDs |
|---|---|---|---|
| **§5.1** | XSD 1.0 subset, excluded constructs/attrs, circularity, UPA, `cos-element-consistent` | Gaps (Critical) | P0-1, P0-2, P0-6–P0-10, P1-1–P1-4, P2-1, P2-2 |
| **§5.2** | 19 simple types, derived integers, XSD facets, `default`/`fixed` | Gaps (Critical) | P0-2, P0-3, P1-1, P1-18, P1-19 |
| **§5.3** | `xs:include`, `xs:import`, chameleon include, pure-XSD imports, duplicates | Gaps (Critical) | P0-4, P0-5, P1-5, P1-6, P2-3 |
| **§6.1–§6.3** | XML Namespaces, `appinfo/@source`, QNames, `{...}` expressions, string literals | Gaps (Critical) | P0-11, P0-12, P1-7–P1-9, P1-14, P1-19 |
| **§7.1–§7.8** | Table 10 placement, 3 forms, `format`/`defineFormat`, `escapeScheme`, `assert`/`discriminator`, variables | Gaps (Critical) | P0-13–P0-15, P1-10–P1-16, P2-4 |
| **§8.1–§8.3** | Lexical scoping, cross-doc format isolation, `dfdl:ref`, component combining & overlap | Gaps (Critical) | P0-19–P0-22, P1-17, P2-5 |
| **§11–§12** | `encoding`, `byteOrder`, `bitOrder`, `alignment`, skip, `lengthKind`, `prefixLengthType`, `lengthUnits` | Gaps (Critical) | P0-23, P0-24, P0-27, P1-20, P1-21, P2-6, P2-7 |
| **§13** | `representation`, escape schemes, text/binary numbers, booleans, calendars, `hexBinary`, `nillable` | Gaps (Critical) | P0-27, P0-28, P1-18, P1-21–P1-23 |
| **§14–§16** | Sequences (`unordered`, `hiddenGroupRef`, `initiatedContent`), choices (`choiceDispatchKey`), arrays (`occursCount*`) | Gaps (Critical) | P0-26, P1-24, P2-8–P2-10 |
| **§17 & §23** | `inputValueCalc`, `outputValueCalc`, static expression type & variable checks | Gaps (Critical) | P0-15, P0-25, P0-26, P1-25, P1-26 |

---

## P0 — Critical Conformance Defects (28)

### A. §5 — XML Schema 1.0 Subset & Schema Composition

#### [P0-1] Excluded XSD constructs silently accepted or corrupt parse stream
- **Spec:** OGF DFDL v1.0 §5.1 (Table 2), §5.2
- **Code:**
  - [schema_doc.rs:1306-1320](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1306-L1320): Top-level exclusion check omits `xs:redefine` and `xs:notation`. Because `parse_schema_document_internal` lacks depth tracking, `<xs:redefine>` is skipped while its children leak out as top-level schema declarations.
  - [schema_doc.rs:236-253](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L236-L253): Named `xs:complexType` omits `complexContent`, `simpleContent`, `extension`, `restriction` (silently compiling an extension's inner `<xs:sequence>` while discarding the base type).
  - [elements.rs:756-776,799-801](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L756-L776): Inline `xs:complexType` falls into `push_back; break` on `complexContent`/`simpleContent`/`extension` (silently typing the element as `xs:string`), and line 775 explicitly exempts `unique | key | keyref | union`, ignoring identity constraints (`unique`/`key`/`keyref`/`selector`/`field`).
  - [groups.rs:29-87](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L29-L87): Global `<xs:group>` never rejects `xs:all`, `xs:any`, `xs:attribute*` (compiling `<xs:all>` to an empty sequence).
  - [schema_doc.rs:482-523](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L482-L523), [elements.rs:707-755](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L707-L755): `<xs:whiteSpace>` is silently ignored in named `simpleType` and truncates local inline `simpleType` parsing.
- **Minimal failing schema:**
  ```xml
  <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:dfdl="http://www.ogf.org/dfdl/dfdl-1.0/">
    <xs:notation name="n" public="p"/>
    <xs:element name="e" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="4">
      <xs:unique name="u"><xs:selector xpath="."/><xs:field xpath="."/></xs:unique>
    </xs:element>
  </xs:schema>
  ```
- **Actual vs. Normative:** Compiles without error (or corrupts type/stream). Must raise an SDE for every excluded XSD construct.

#### [P0-2] `xs:fixed` on `xs:element` completely dropped; `default`+`fixed` mutual exclusion and `default` on complex elements unchecked
- **Spec:** OGF DFDL v1.0 §5.1, §5.2, §9.4.2.2; W3C XSD 1.0 §3.3.3 (`src-element.1`, `e-props-correct.2`)
- **Code:** [annotation.rs:231](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs#L231), [elements.rs:401-429](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L401-L429), [xsd_ast.rs:33-50](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs#L33-L50), [complex_type.rs:87-107](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs#L87-L107)
- **Mechanism:** `fixed` is whitelisted in `is_known_xsd_attribute` but has no match arm in `parse_element_node` and no field on `XsdElement`. `default` on complex types is silently dropped (`None`).
- **Minimal failing schema:**
  ```xml
  <xs:element name="a" type="xs:int" default="1" fixed="2"/>
  <xs:element name="c" default="abc"><xs:complexType><xs:sequence><xs:element name="x" type="xs:int"/></xs:sequence></xs:complexType></xs:element>
  ```
- **Actual vs. Normative:** Both compile cleanly with `fixed` and complex `default` silently discarded. Must raise SDE for `default`+`fixed` and for `default`/`fixed` on complex elements, and enforce `fixed`.

#### [P0-3] Unprefixed user-defined types colliding with XSD built-in names are hijacked as XSD primitives; default-NS XSD unsupported types bypass check
- **Spec:** OGF DFDL v1.0 §5.1, §6.3; W3C XSD 1.0 §3.15.2
- **Code:** [elements.rs:691-694,856-860,940-943](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L940-L943), [schema_doc.rs:433-436](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L433-L436)
- **Mechanism:** `parse_xsd_type_name` sets `is_xsd_ns = true` whenever `prefix_opt` is `None`, regardless of the in-scope default `xmlns`. Conversely, lines 691-694, 856-860, and `schema_doc.rs:433-436` set `is_xsd = false` when unprefixed, bypassing unsupported-XSD-type checks when `xmlns="http://www.w3.org/2001/XMLSchema"`.
- **Minimal failing schema:**
  ```xml
  <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="urn:ex" targetNamespace="urn:ex">
    <xs:complexType name="date"><xs:sequence><xs:element name="y" type="xs:int"/></xs:sequence></xs:complexType>
    <xs:element name="root" type="date"/>
  </xs:schema>
  ```
- **Actual vs. Normative:** `root` silently compiles as built-in `xs:date` instead of complexType `{urn:ex}date`.

#### [P0-4] Valid pure-XSD imported schema files (without `dfdl:` or DFDL NS URI) are silently skipped
- **Spec:** OGF DFDL v1.0 §5.3, §6
- **Code:** [schema_doc.rs:701-731](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L701-L731)
- **Mechanism:** If an `<xs:import>` target does not textually contain `http://www.ogf.org/dfdl/dfdl-1.0/`, `http://www.dfdl.org/7793`, or `dfdl:`, it is skipped with warning `"Non-DFDL Schema file ignored"`.
- **Minimal failing schema:** Main schema imports `types.xsd` (`targetNamespace="urn:types"`) defining `<xs:simpleType name="ZipCode"><xs:restriction base="xs:string"><xs:length value="5"/></xs:restriction></xs:simpleType>` with no DFDL annotations.
- **Actual vs. Normative:** `types.xsd` is dropped and referencing `t:ZipCode` fails. Pure XSD files imported into a DFDL schema are valid DFDL schema documents and must be compiled.

#### [P0-5] Chameleon `xs:include` fails to adopt `targetNamespace` on qualified local elements, `GroupRef` QNames, `XsdType::Complex` QNames, variable references, and `doc_formats`
- **Spec:** OGF DFDL v1.0 §5.3; W3C XSD 1.0 §4.2.1 (Chameleon include)
- **Code:** [schema_doc.rs:801-939,1335-1437](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L801-L939)
- **Mechanism:** `update_term_clark` updates only `ref`/`escapeSchemeRef` string properties. It never updates `el.name.namespace` for qualified local elements (`elementFormDefault="qualified"` / `form="qualified"`), `XsdTerm::GroupRef(qname, _)` (ignored as `_` at line 855), `XsdType::Complex(qname)` type refs, `setVariable`/`newVariableInstance` QNames, or `doc_formats` keys and already-stamped `__dfdl_target_ns=""`.
- **Minimal failing schema:** `main.xsd` (`targetNamespace="urn:a"`) includes no-TNS `chameleon.xsd` (`elementFormDefault="qualified"`) defining `<xs:group name="G">` with local `<xs:element name="child"/>` and `<xs:complexType name="CT"><xs:sequence><xs:group ref="G"/></xs:sequence></xs:complexType>`.
- **Actual vs. Normative:** `child` stays no-namespace, `GroupRef` stays `namespace: None`, `doc_formats` keeps `(None, ...)`. All chameleon components and qualified local elements must adopt `urn:a`.

#### [P0-6] Unresolved `<xs:element ref="..."/>` silently compiles as `xs:string` (and unprefixed refs match across namespaces)
- **Spec:** W3C XSD 1.0 §3.3.2; OGF DFDL v1.0 §5.1, §8.3
- **Code:** [type_resolution.rs:40-80](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L40-L80), [elements.rs:876](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L876)
- **Mechanism:** When `is_ref == true` and `target_global` is `None`, lowering falls back to `elem.elem_type`, which `elements.rs:876` initialized to `XsdType::Simple(DfdlSimpleType::String)`. Lines 54 and 58-62 also allow unprefixed `ref="foo"` to match `{urn:other}foo`.
- **Minimal failing schema:** `<xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="tns:doesNotExist"/></xs:sequence></xs:complexType></xs:element>`
- **Actual vs. Normative:** Compiles cleanly as `xs:string`. Must raise an SDE.

#### [P0-7] `<xs:element ref="..."/>` silently drops `nillable="true"` from the referenced global element
- **Spec:** W3C XSD 1.0 §3.3.2; OGF DFDL v1.0 §13.15
- **Code:** [type_resolution.rs:556](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L556), [lower/element/mod.rs:165](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/mod.rs#L165)
- **Mechanism:** Both sites read `elem.is_nillable` (always `false` on a ref) instead of `target_global.is_nillable`.
- **Minimal failing schema:** Global `<xs:element name="g" type="xs:int" nillable="true" dfdl:nilKind="literalValue" dfdl:nilValue="-"/>` referenced via `<xs:element ref="tns:g"/>`.
- **Actual vs. Normative:** `CompiledElement.is_nillable` is `false`, silently disabling nil handling and nillable validation.

#### [P0-8] Named `xs:simpleType` restricting an unknown base type or a `complexType` silently falls back to `xs:string`
- **Spec:** W3C XSD 1.0 §3.14.2; OGF DFDL v1.0 §5.1
- **Code:** [type_resolution.rs:227-264](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L227-L264), [complex_type.rs:143-164](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs#L143-L164)
- **Mechanism:** When `find_named_simple_type` returns `None` (or `type_depth >= 32`), `complex_type.rs:163` maps the unresolved `XsdType::Complex(...)` via `_ => DfdlSimpleType::String`.
- **Minimal failing schema:** `<xs:simpleType name="Bad"><xs:restriction base="tns:NonExistent"/></xs:simpleType><xs:element name="e" type="tns:Bad"/>`
- **Actual vs. Normative:** Compiles cleanly as `xs:string`. Must raise an SDE.

#### [P0-9] Circular `complexType`, circular `<xs:element ref>`, and cross-element circular `<xs:group ref>` silently truncate at `depth >= 64` instead of SDE
- **Spec:** OGF DFDL v1.0 §5.1 (recursive element/type/group definitions are forbidden)
- **Code:** [lower/element/mod.rs:48-62](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/mod.rs#L48-L62), [lower/groups.rs:130,150-159,739-748,991-993,1011-1024](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L130-L159), [complex_type.rs:89,99,187,197](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs#L89-L99)
- **Mechanism:** No cycle tracking exists for `complexType` or `element ref`, and `active_groups` is reset to `Vec::new()` every time lowering crosses an `<xs:element>`. At `depth >= 64`, lowering returns `Ok(...)` with a fabricated `xs:string` leaf or empty `CompiledSequence`/`CompiledChoice` (also silently corrupting valid non-recursive schemas deeper than ~32 levels).
- **Minimal failing schema:**
  ```xml
  <xs:complexType name="Node">
    <xs:sequence>
      <xs:element name="val" type="xs:int"/>
      <xs:element name="next" type="tns:Node" minOccurs="0"/>
    </xs:sequence>
  </xs:complexType>
  <xs:element name="root" type="tns:Node"/>
  ```
- **Actual vs. Normative:** Unrolls 32+ times and returns `Ok(CompiledSchema)` with a bogus `xs:string` leaf. Must raise an SDE for circular references.

#### [P0-10] `xs:sequence` completely omits `cos-element-consistent` polymorphic sibling validation (and `xs:choice` check is shallow/unresolved)
- **Spec:** W3C XSD 1.0 §3.8.6 (`cos-element-consistent`); OGF DFDL v1.0 §5.1
- **Code:** [lower/groups.rs:141-709,579-638,800](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L579-L638), [compiler/groups.rs:500-522](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L500-L522)
- **Mechanism:** `lower_sequence_to_ir_with_groups` never calls `validate_model_group_members`, emitting only a warning for duplicate names even when types differ. On `xs:choice`, `validate_model_group_members` does not recurse into nested sequences/choices/groupRefs and compares placeholder `XsdType::Simple(String)` for `<xs:element ref>`.
- **Minimal failing schema:** `<xs:sequence><xs:element name="x" type="xs:int"/><xs:element name="x" type="xs:string"/></xs:sequence>`
- **Actual vs. Normative:** Warning only; compiles cleanly. Must raise an SDE.

---

### B. §6 & §7 — XML Namespaces, Annotations & Parser Corruption

#### [P0-11] `<xs:documentation>` subtrees are NEVER skipped in `parse_annotation_container`
- **Spec:** OGF DFDL v1.0 §6.1, §7.1; W3C XSD 1.0 §3.13.2
- **Code:** [annotations.rs:312-1062](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L312-L1062)
- **Mechanism:** `documentation` is exempted at lines 325 and 434, but has no subtree-skip loop until `</xs:documentation>`. Any inner XML elements are executed as live DFDL annotations/properties (`<p class="note">` injects `class="note"`, `<assert>` runs as live `<dfdl:assert>`, `<xs:element>` triggers `"Invalid dfdl annotation: xs:element"`).
- **Minimal failing schema:**
  ```xml
  <xs:annotation><xs:documentation>Example: <xs:element name="docExample"/></xs:documentation></xs:annotation>
  ```
- **Actual vs. Normative:** Raises spurious SDE (or injects attributes/asserts). `<xs:documentation>` and all descendants must be ignored.

#### [P0-12] Zero XML namespace verification on DFDL annotation elements and XSD elements
- **Spec:** OGF DFDL v1.0 §6.1, §7.1; XML Namespaces 1.0
- **Code:** [annotations.rs:322,345-1049,709](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L345-L360), [schema_doc.rs:44-59,84-95,955-1285](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L44-L95), [compiler.rs:404](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs#L404), [annotation.rs:16-18](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs#L16-L18)
- **Mechanism:** Every DFDL annotation and XSD element dispatches solely on `local_name` without verifying `http://www.ogf.org/dfdl/dfdl-1.0/` or `http://www.w3.org/2001/XMLSchema`. Combined with `reader.set_permissive_namespaces(true)`, hardcoded `"xs"`/`"xsd"`/`"daf"` prefixes, `None => prefix == Some("dfdl")`, and legacy `"http://www.dfdl.org/7793"`, arbitrary non-XSD/non-DFDL namespaces and undeclared prefixes compile.
- **Minimal failing schema:**
  ```xml
  <foo:schema xmlns:foo="http://example.com/not-xsd">
    <foo:annotation><foo:appinfo source="http://www.ogf.org/dfdl/">
      <other:format xmlns:other="http://example.com/not-dfdl" byteOrder="littleEndian"/>
    </foo:appinfo></foo:annotation>
    <foo:element name="e" type="xs:int" dfdl:lengthKind="explicit" dfdl:length="4"/>
  </foo:schema>
  ```
- **Actual vs. Normative:** Compiles cleanly. Must reject wrong namespaces and undeclared prefixes with SDE.

#### [P0-13] `<dfdl:property>` inside `<dfdl:escapeScheme>` is silently dropped
- **Spec:** OGF DFDL v1.0 §7.2.2 (Element Form), §7.4
- **Code:** [annotations.rs:227-251](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L227-L251)
- **Mechanism:** `parse_define_escape_scheme_element` only matches `defineEscapeScheme` and `escapeScheme` start elements — there is no match arm for `property`.
- **Minimal failing schema:**
  ```xml
  <dfdl:defineEscapeScheme name="es"><dfdl:escapeScheme>
    <dfdl:property name="escapeKind">escapeCharacter</dfdl:property>
    <dfdl:property name="escapeCharacter">\</dfdl:property>
  </dfdl:escapeScheme></dfdl:defineEscapeScheme>
  ```
- **Actual vs. Normative:** Both properties silently discarded (`scheme_store` is empty). Element-form properties inside `<dfdl:escapeScheme>` must be parsed identically to attribute form.

#### [P0-14] `<dfdl:defineVariable>` silently drops variable or coerces to `xs:string` for invalid/unsupported/user-defined `type`
- **Spec:** OGF DFDL v1.0 §7.6
- **Code:** [annotations.rs:806-827](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L806-L827), [schema_doc.rs:1000-1004](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1000-L1004)
- **Mechanism:** In `annotations.rs`, non-primitive/unknown/unsupported types (`xs:base64Binary`, `xs:duration`, `tns:MySimpleType`) produce `XsdType::Complex(_)`, skipping `if let XsdType::Simple(var_type)` and silently dropping the variable. In `schema_doc.rs`, they silently coerce to `DfdlSimpleType::String`.
- **Minimal failing schema:** `<dfdl:defineVariable name="v" type="xs:base64Binary"/>`
- **Actual vs. Normative:** Silently dropped (no SDE). Must raise SDE on invalid/unsupported/complex types and resolve user-defined restricted simpleTypes.

#### [P0-15] Undefined variable references in `dfdl:setVariable`, `dfdl:newVariableInstance`, and expressions are never checked at compile time
- **Spec:** OGF DFDL v1.0 §7.8, §7.9, §7.10, §23.5.1
- **Code:** [lower/mod.rs:101-239](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L101-L239)
- **Mechanism:** Neither lowering nor IR building verifies that `setVariable/@ref`, `newVariableInstance/@ref`, or `$var` expression AST nodes exist in `schema.defined_variables`. In addition, lines 215-228 misreport *any* `defineVariable/@defaultValue` evaluation failure (undefined var, syntax error, type error) as `"part of a circular definition"`, matching dependencies by `local_name` only (lines 197-201).
- **Minimal failing schema:** `<dfdl:setVariable ref="tns:noSuchVar" value="{ 1 }"/>`
- **Actual vs. Normative:** Compiles without SDE. Must raise an SDE for undefined variable references.

#### [P0-16] Named `<xs:complexType>` breaks out immediately after first model group without consuming `</xs:complexType>`, leaking trailing children into `<xs:schema>`
- **Spec:** W3C XSD 1.0 §3.4.2; OGF DFDL v1.0 §5.1, §7.1
- **Code:** [schema_doc.rs:269,282,297](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L269-L297)
- **Mechanism:** `break;` exits right after parsing the first `<xs:sequence>`/`<xs:choice>`/`<xs:group>`, leaving trailing children and `</xs:complexType>` for the outer `<xs:schema>` loop to consume as top-level schema declarations/annotations.
- **Minimal failing schema:**
  ```xml
  <xs:complexType name="CT">
    <xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence>
    <xs:sequence><xs:element name="leakedGlobal" type="xs:int"/></xs:sequence>
  </xs:complexType>
  ```
- **Actual vs. Normative:** `leakedGlobal` leaks into `schema.top_level_elements` with no SDE. Must consume through `</xs:complexType>` and reject >1 model group with SDE.

#### [P0-17] `parse_element_node` terminates early if an element's `name` matches any XSD child tag (`restriction`, `simpleType`, `annotation`, `enumeration`, etc.)
- **Spec:** W3C XSD 1.0 §3.3.2 (element names may be any valid `NCName`)
- **Code:** [elements.rs:813-817](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L813-L817)
- **Mechanism:** `else if local == "element" || local == elem_qname.local_name || local == name_str { break; }` matches `</xs:restriction>` when `<xs:element name="restriction">`, aborting element parsing and dropping trailing `<xs:annotation>` / facets.
- **Minimal failing schema:**
  ```xml
  <xs:element name="restriction">
    <xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType>
    <xs:annotation><xs:appinfo source="http://www.ogf.org/dfdl/"><dfdl:element lengthKind="explicit" length="4"/></xs:appinfo></xs:annotation>
  </xs:element>
  ```
- **Actual vs. Normative:** Breaks at `</xs:restriction>`, losing `<dfdl:element lengthKind="explicit" length="4"/>`.

#### [P0-18] Unnamed top-level `<xs:complexType>`/`<xs:simpleType>`/`<xs:group>` and direct `<xs:sequence>`/`<xs:choice>`/`<xs:group>` under `<xs:element>` silently corrupt parse stream
- **Spec:** W3C XSD 1.0 §3.3.2, §3.4.2, §3.7.2, §3.14.2
- **Code:** [schema_doc.rs:153,192,319](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L153-L192), [elements.rs:519-557](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L519-L557)
- **Mechanism:** Unnamed top-level type/group declarations skip the `if let Some(name)` body without consuming their subtree, promoting inner `<xs:element>`s to top-level global elements. Direct `<xs:sequence>`/`<xs:choice>`/`<xs:group>` inside `<xs:element>` without `<xs:complexType>` executes `push_back; break`, typing the element as `xs:string` and adopting the child group as a sibling.
- **Actual vs. Normative:** Silently corrupts AST. Both must raise SDEs.

---

### C. §8 — Property Scoping & Component Combining

#### [P0-19] Root document `<dfdl:format>` leaks across schema document boundaries into all imported/included components
- **Spec:** OGF DFDL v1.0 §8.1 (*Scoping Rules*: document `<dfdl:format>` applies ONLY to components declared in that document)
- **Code:** [lower/mod.rs:383-391](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L383-L391), [lower/helpers.rs:171-176](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/helpers.rs#L171-L176), [lower/groups.rs:167,214,756,774](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L167-L214), [lower/element/mod.rs:80-82,127](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/mod.rs#L80-L127), [type_resolution.rs:532,790,943,1108-1113](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L532-L550)
- **Mechanism:**
  1. `lower/mod.rs` passes root `resolved_schema_global_format` as `parent_props`, which `lexical_child_parent_props` clones down every descendant across document boundaries.
  2. `groups.rs:167,756` and `type_resolution.rs:532` merge `parent_props` **before** the `if is_root_doc` guards, defeating them for all inheritable properties.
  3. Passing `Some(parent_props)` into `to_resolved_properties_with_limits` leaks even **non-inheritable** root properties (`separatorPosition`, `sequenceKind`, `lengthKind`, `occursCountKind`) into imported docs.
  4. `lower/element/mod.rs:80-82` unconditionally roots `PropertyScope` at `&schema.global_format`; `type_resolution.rs:790,943,1108` unconditionally extend `prefixLengthType` with root `resolved_global_format`.
- **Minimal failing schema:** `root.dfdl.xsd` defines `<dfdl:format encoding="UTF-8" byteOrder="bigEndian" representation="text" lengthKind="delimited"/>` and imports `sub.dfdl.xsd` (with no `<dfdl:format>`) defining `sub:CT` with element `x`.
- **Actual vs. Normative:** `sub:x` silently inherits `root.dfdl.xsd`'s format. Root's `<dfdl:format>` must never cross document boundaries.

#### [P0-20] Unresolved `ref` / circular `defineFormat` errors in included/imported documents' `doc_formats` are silently swallowed
- **Spec:** OGF DFDL v1.0 §7.3, §7.3.1, §8.2
- **Code:** [compiler.rs:443-445](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler.rs#L443-L445), [schema_doc.rs:1337,1344](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1337-L1344)
- **Mechanism:** `let _ = self.resolve_ref_formats(doc_fmt, &xsd_schema.defined_formats);` discards `Err(...)` for every non-root document.
- **Minimal failing schema:** `main.xsd` includes `sub.xsd` containing `<dfdl:format ref="NonExistentFormat"/>`.
- **Actual vs. Normative:** Silently ignored instead of raising an SDE.

#### [P0-21] `GroupRef` property combining drops global group's `dfdl:ref`, leaks caller's doc format, loses ref namespace bindings, and checks only 9 hardcoded overlap keys
- **Spec:** OGF DFDL v1.0 §8.1, §8.2, §8.3
- **Code:** [lower/groups.rs:1119-1187](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L1119-L1187)
- **Mechanism:**
  1. Overlap check (lines 1130-1155) only inspects 9 hardcoded keys; overlaps on `alignment`, `leadingSkip`, `trailingSkip`, `encoding`, `byteOrder`, `bitOrder`, `ignoreCase`, `choiceDispatchKey`, etc. silently override.
  2. Lines 1119-1122 resolve `dfdl:ref`, then discard the resolved stores and call `combined_seq.properties.override_with(group_props)` on the **unresolved** stores — overwriting the global group's `ref="F2"` with the caller's `ref="F1"` and dropping every property in `F2`.
  3. `override_with` overwrites the global group's `__dfdl_doc_key`/`__dfdl_target_ns` with the caller's (violating inner-wins default precedence) and fails to copy `group_props.in_scope_namespaces`.
- **Minimal failing schema:** Global `<xs:group name="G"><xs:sequence dfdl:ref="tns:F2">...</xs:sequence></xs:group>` referenced via `<xs:group ref="tns:G" dfdl:ref="tns:F1"/>`.
- **Actual vs. Normative:** All properties from `F2` are lost; non-hardcoded overlaps do not raise SDE.

#### [P0-22] Element-to-SimpleType and SimpleType-to-BaseSimpleType §8.3 overlap check skips `dfdl:length`
- **Spec:** OGF DFDL v1.0 §8.3
- **Code:** [type_resolution.rs:266-282,356,371](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L266-L282)
- **Mechanism:** `is_xsd_facet` erroneously lists `"length"` (line 279) alongside `"xsdLength"` (line 280). Since `<xs:length>` facets are stored as `"xsdLength"`, `"length"` is exclusively `dfdl:length` and is skipped during §8.3 overlap detection.
- **Minimal failing schema:**
  ```xml
  <xs:simpleType name="S" dfdl:lengthKind="explicit" dfdl:length="4"><xs:restriction base="xs:string"/></xs:simpleType>
  <xs:element name="e" type="tns:S" dfdl:length="8"/>
  ```
- **Actual vs. Normative:** Compiles without overlap SDE. Must raise an SDE.

---

### D. §11–§17 & §23 — Static Framing, Length, Representation, Calculation & Expression SDEs

#### [P0-23] Hardcoded TDML test fixture strings and magic-number `global_format.bindings().len()` thresholds
- **Spec:** OGF DFDL v1.0 §7.1, §12.1, §12.3, §13.1, §13.6
- **Code:** [pre_resolution.rs:616-672](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L616-L672), [repr_checks.rs:339-343](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L339-L343), [lower/validation.rs:238-283,530-537](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/validation.rs#L238-L283)
- **Mechanism:**
  - `pre_resolution.rs:622` hardcodes `multi_A_03.dfdl.xsd..multi_E_03.dfdl.xsd` in every missing-`lengthKind` error; `lower/validation.rs:238-283,530-537` hardcodes `"Location line 76"`, `"Location line 62"`, `"s1.dfdl.xsd"`, `"../foo/bar"`.
  - Missing `representation` (`pre_resolution.rs:637`) and `textStandardDecimalSeparator`/`ExponentRep` (`repr_checks.rs:339`) are gated on `global_format.bindings().len() > 5`; `leadingSkip`/`trailingSkip` (`pre_resolution.rs:652,666`) are gated on `> 25`.
  - `pre_resolution.rs:628-644` also omits `matches!(compiled_type, CompiledType::Simple(_))`, raising a **false SDE** (`"Property representation is not defined"`) on **complex elements** whenever `global_format` has >5 properties and omits `representation`.
- **Actual vs. Normative:** False SDE on valid complex elements; missed SDEs on small schemas; fabricated diagnostic locations.

#### [P0-24] `dfdl:lengthKind="prefixed"` without `dfdl:prefixLengthType` never raises SDE, plus 6 §12.3.4 `prefixLengthType` validation holes
- **Spec:** OGF DFDL v1.0 §12.3.4
- **Code:** [type_resolution.rs:590-1150](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L590-L1150)
- **Mechanism:**
  1. Missing `prefixLengthType` when `lengthKind="prefixed"` returns `Ok(None)` with no SDE (lines 599-602).
  2. `prefixLengthType` is validated unconditionally even when `lengthKind != "prefixed"` (falsely failing elements inheriting `prefixLengthType` from `<dfdl:format>`).
  3. Unknown user type `prefixLengthType="tns:int"` passes via `is_builtin_int("int")` and falls into the built-in branch (lines 671, 1100); `"xs"`/`"xsd"` prefixes are hardcoded (line 618).
  4. `xs:negativeInteger` and `xs:nonPositiveInteger` are whitelisted in `is_builtin_int` (lines 633-634, 1106, 1131), compiling as bogus unsigned 2-byte lengths.
  5. Built-in `prefixLengthType` skips the `prefixIncludesPrefixLength="yes"` unit-match check (lines 890-901 vs 1100-1146).
  6. Nested `lengthKind="prefixed"` on `prefixLengthType` is allowed (forbidden by §12.3.4), resolved by `local_name` only, and skips all validation (lines 936-991).
  7. Multi-level `prefixLengthType` restriction chains skip §8.3 property overlap and allow `lengthKind="explicit"` without `dfdl:length` (lines 684-786, 934-935).
- **Minimal failing schema:** `<xs:element name="e" type="xs:string" dfdl:lengthKind="prefixed"/>`
- **Actual vs. Normative:** Compiles without SDE. Must raise an SDE.

#### [P0-25] `dfdl:outputValueCalc` wrongly bypasses physical representation and explicit `dfdl:length` SDEs
- **Spec:** OGF DFDL v1.0 §17.2, §12.3.1, §13.1
- **Code:** [pre_resolution.rs:619,631-633,648,662,683](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L619-L683)
- **Mechanism:** All five checks gate on `outputValueCalc.is_none()`, skipping required checks for `lengthKind`, `representation`, `leadingSkip`, `trailingSkip`, and explicit `dfdl:length`.
- **Minimal failing schema:** `<xs:element name="len" type="xs:int" dfdl:representation="binary" dfdl:byteOrder="bigEndian" dfdl:lengthKind="explicit" dfdl:outputValueCalc="{ 4 }"/>`
- **Actual vs. Normative:** Compiles cleanly despite missing `dfdl:length`. Unlike `inputValueCalc`, `outputValueCalc` elements have a full physical representation and must pass all representation/length SDEs.

#### [P0-26] String-heuristic `inputValueCalc` and `occursCount` expression checks cause false SDEs on valid expressions and accept non-expressions without `{...}`
- **Spec:** OGF DFDL v1.0 §6.3, §16.1.4, §17.1, §17.2, §23.2
- **Code:** [pre_resolution.rs:467-566](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L467-L566), [rep_type_and_facets.rs:233-249](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L233-L249)
- **Mechanism:**
  - `pre_resolution.rs:520-529`: Treats any expression starting and ending with `'`/`"` as `xs:string`, falsely rejecting `{ 'a' eq 'b' }` on `xs:boolean` (with `allowExpressionResultCoercion="false"`). Unconditionally rejects decimal literal `1.5` even when coercion is enabled, and skips all `outputValueCalc` expressions.
  - `rep_type_and_facets.rs:233-249`: Uses `ivc.contains(" div ")`, false-triggering on string literals containing `" div "`.
  - `pre_resolution.rs:490-502`: Falsely rejects valid arithmetic `occursCount` expressions like `{ 1 + ../n }` or `{ 2 * /root/n }`.
  - Bare non-expressions without `{...}` (`occursCount="3"`, `inputValueCalc="abc"`, `outputValueCalc="1"`) are accepted; `inputValueCalc`/`outputValueCalc` + XSD `default`/`fixed` mutual exclusion is unchecked.
- **Minimal failing schemas:**
  - `<xs:element name="flag" type="xs:boolean" dfdl:inputValueCalc="{ 'a' eq 'b' }"/>` (false SDE)
  - `<xs:element name="item" type="xs:int" maxOccurs="unbounded" dfdl:occursCountKind="expression" dfdl:occursCount="{ 1 + ../n }"/>` (false SDE)

#### [P0-27] Unguarded inherited property checks falsely reject unrelated simple types and complex elements
- **Spec:** OGF DFDL v1.0 §7.1, §11.3, §12.3.1–§12.3.5, §13.6, §13.7, §13.16
- **Code:**
  - `textNumberRep="zoned"` ([repr_checks.rs:283-337](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L283-L337)): Ignores `representation` and rejects `xs:string`/`xs:boolean`/`xs:hexBinary`/calendars/binary numbers via `_ => Err(...)`.
  - `textNumberPattern` `'V'`/`'P'` ([pre_resolution.rs:443-465](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L443-L465)): Ignores `representation` and single-quoted literals (`'V'00`).
  - `textStandardBase != 10` ([repr_checks.rs:632-673](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L632-L673)): Ignores `representation`, rejecting binary `float`/`double`/`decimal`.
  - `binaryNumberRep="packed"|"bcd"|"ibm4690Packed"` ([repr_checks.rs:113-198](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L113-L198)): Rejects binary `float`/`double`/`boolean`/`hexBinary`/calendars AND sits outside `if let CompiledType::Simple(_)`, failing complex elements inheriting `lengthKind="implicit"`.
  - `lengthUnits="characters"` ([pre_resolution.rs:308-317](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L308-L317), [rep_type_and_facets.rs:491-500](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L491-L500)): Rejects binary elements and `xs:hexBinary` even when `lengthKind` is `implicit` (non-string/hexBinary) or `delimited`/`pattern` where `lengthUnits` does not apply.
  - `useNilForDefault="yes"` ([pre_resolution.rs:335-352](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L335-L352)) and `byteOrder` ([repr_checks.rs:483-488](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L483-L488)): Fail non-nillable or complex elements inheriting these properties from `<dfdl:format>`.
- **Minimal failing schema:**
  ```xml
  <dfdl:format representation="text" encoding="US-ASCII" textNumberRep="zoned" useNilForDefault="yes" lengthKind="delimited"/>
  <xs:element name="s" type="xs:string"/>
  ```
- **Actual vs. Normative:** Raises false SDEs on `s`. Under DFDL §7.1, properties declared on `<dfdl:format>` apply only to components where they are applicable and must be ignored elsewhere.

#### [P0-28] `textBooleanTrueRep`/`textBooleanFalseRep` equal-length check falsely rejects padded explicit-length booleans and omits empty/overlap checks
- **Spec:** OGF DFDL v1.0 §13.9
- **Code:** [repr_checks.rs:432-470](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L432-L470)
- **Mechanism:** Line 454 checks `pad_kind == "none" || pad_kind == "padChar"`, falsely rejecting differing true/false lengths (e.g., `"true"` vs `"false"`) even with `textPadKind="padChar"`; measures raw UTF-8 byte `.len()` instead of decoded character/byte length; never rejects empty or overlapping `textBooleanTrueRep`/`textBooleanFalseRep` tokens.
- **Minimal failing schema:** Explicit-length `5` text boolean with `textPadKind="padChar" textBooleanPadCharacter="%SP;" textBooleanTrueRep="true" textBooleanFalseRep="false"` (false SDE); or `textBooleanTrueRep="1" textBooleanFalseRep="1"` (accepted without SDE).

---

## P1 — High-Severity Conformance Defects (26)

1. **[P1-1] (§5.1, §5.2 Table 3) Unsupported XSD built-in simpleTypes accepted:** [elements.rs:949-950,965-968](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L949-L968) maps excluded `xs:positiveInteger`, `xs:nonPositiveInteger`, `xs:negativeInteger` to `Decimal`, and `xs:normalizedString`, `xs:token`, `xs:language`, `xs:Name`, `xs:NCName`, plus unconditional `xs:anyURI` (without `dfdlx:objectKind="bytes"`) to `String`. Must raise SDE.
2. **[P1-2] (§5.1 Table 2) Excluded XSD attributes accepted & flat attribute whitelist:** [annotation.rs:215-256](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs#L215-L256) allows `abstract`, `block`, `blockDefault`, `final`, `finalDefault`, `substitutionGroup` and accepts any XSD attribute on any XSD element (e.g. `minOccurs` on `xs:schema`, `name`/`default` on `xs:sequence`). Furthermore, [schema_doc.rs:152-317](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L152-L317) (`xs:group name`, named `xs:complexType`) and [elements.rs:652-663](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L652-L663) (inline `xs:complexType`) never validate attributes at all (accepting `abstract="true"`, unknown attrs, and forbidden short-form `dfdl:*` attrs).
3. **[P1-3] (§5.1 Table 2) `xs:union` accepted with name-substring heuristic and broken inline handling:** [schema_doc.rs:383-405,448-481](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L448-L481) accepts excluded `xs:union` and guesses `UnsignedInt` vs `String` via `lower.contains("int") || lower.contains("digit")`; inline `<xs:element><xs:simpleType><xs:union>` aborts element parsing ([elements.rs:775,799-801](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L775-L801)).
4. **[P1-4] (§5.1, §14, §15) `minOccurs`/`maxOccurs` unchecked on `<xs:group ref>`:** [groups.rs:430-498](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L430-L498) & [annotation.rs:171-180](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs#L171-L180) accept `<xs:group ref="G" minOccurs="0" maxOccurs="unbounded"/>` and silently compile it as `1..1` (while rejecting `minOccurs="1" maxOccurs="1"` on `xs:sequence`/`xs:choice`).
5. **[P1-5] (§5.3; XSD 1.0 §4.2.1/§4.2.3) `xs:include`/`xs:import` composition validation bugs:** [schema_doc.rs:605-615,691-698,941-952](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L605-L615) silently ignores `<xs:include/>` without `schemaLocation`, abuses `namespace` as `include` location, allows no-NS schema importing no-NS schema (`src-import.1.2`), allows `namespace=""`, and silently ignores unresolvable `<xs:import schemaLocation="missing.xsd"/>`.
6. **[P1-6] (§5.3, §7.4, §7.6) Duplicate definitions across merged files silently accepted:** [xsd_ast.rs:576-584,602-610,626,644,668,685-702](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs#L576-L702) silently skips duplicate `defineEscapeScheme`, mutates duplicate `defineVariable`, and ignores duplicate global elements/groups/types across distinct files whenever their ASTs compare equal.
7. **[P1-7] (§6.1, §7.1) Non-DFDL `<xs:appinfo>` handling broken:** [annotations.rs:989-993](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L989-L993) matches `src.starts_with("http://www.ogf.org/dfdl")` (executing `source="http://www.ogf.org/dfdl_other"` or `source="http://www.ogf.org/dfdl/dfdl-1.0/"` as DFDL); [schema_doc.rs:1285-1286](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1285-L1286), [elements.rs:586](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L586), and [groups.rs:188,339,466](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L188) extract arbitrary attributes from `<xs:annotation>`/`<xs:appinfo>` into `PropertyStore`; direct `<xs:appinfo>` bypasses the `source` check.
8. **[P1-8] (§6.2, §7.2) `dfdl:` prefix not rejected on attributes inside DFDL annotation elements:** [schema_doc.rs:956-981,1034-1041,1171-1180](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1171-L1180) and [annotations.rs:195-239,452-460,658-666,716-733,893-902](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L195-L239) accept `dfdl:`-prefixed attributes on `defineFormat/format`, `defineEscapeScheme`, `escapeScheme`, `defineVariable`, `newVariableInstance`, `setVariable`, and `property`.
9. **[P1-9] (§6.3, §8.2, §13.2) Systematic QName and namespace resolution bugs:**
   - Undeclared prefixes silently dropped or coerced to `targetNamespace` in `xs:group ref` ([groups.rs:449-457](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L449-L457), [lower/groups.rs:1029-1031](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L1029-L1031)), `xs:element ref` ([elements.rs:477-503](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L477-L503)), `hiddenGroupRef` ([groups.rs:123-136,229-244](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L123-L136)), and `resolve_variable_qname`/`resolve_qname_properties` ([annotations.rs:125-193](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L125-L193)).
   - Unprefixed QNames ignore default `xmlns` (resolving against `targetNamespace` or `None`) in [type_resolution.rs:215,255](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L215-L255), [groups.rs:449-457,478-482](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L449-L482), and [annotations.rs:125-152](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L125-L152).
   - `.find()` instead of `.rfind()` on `in_scope_namespaces()` resolves shadowed outer prefixes; caller namespaces leak into imported simpleTypes ([type_resolution.rs:159,212,251-252,609,749-750,1183-1184,1214-1215](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L212-L255)).
   - `resolve_escape_scheme_ref` ([annotations.rs:1231-1245](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L1231-L1245)) falls back across namespaces by `local_name` (`ns1:es` silently binds to `ns2:es`).
   - `target_root` in [lower/mod.rs:246-278](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L246-L278) loses explicit `{}local` no-namespace constraints and never resolves `pfx:local`.
10. **[P1-10] (§7.1 Table 10) Annotation placement rules largely unvalidated:** [annotations.rs:345-358,442-451,496-650,842-974](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L345-L358), [schema_doc.rs:531-535,955-1285](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L955-L1060), [elements.rs:558-561,602-651](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L558-L651), [groups.rs:37-53,88-92](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L37-L92): `<dfdl:format>`, `<dfdl:element>`, `<dfdl:sequence>`, `<dfdl:choice>`, `<dfdl:simpleType>`, `<dfdl:defineFormat>`, `<dfdl:defineEscapeScheme>`, `<dfdl:setVariable>`, `<dfdl:assert>`, and `<dfdl:discriminator>` are accepted on disallowed components; bare DFDL annotations are accepted outside `<xs:annotation><xs:appinfo>`; DFDL annotations on global `<xs:group name>` only warn instead of SDE.
11. **[P1-11] (§7.1–§7.3, DFDL-7-015R) Multiple format annotations per component / multiple `<dfdl:format>` per `<xs:schema>` silently merged:** [annotations.rs:358-362](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L358-L362) and [schema_doc.rs:1051-1118](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1051-L1118) never enforce at-most-one format annotation per component or per schema document.
12. **[P1-12] (§7.2–§7.4) Structural validation gaps on `defineFormat`, `defineEscapeScheme`, `property`, and `simpleType` `ref`:**
    - `defineFormat` ([schema_doc.rs:1142-1248](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1142-L1248), [annotations.rs:865-967](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L865-L967)): accepts non-`NCName` `name="tns:Bad"`, 0 or >1 `<dfdl:format>` children, and direct `<dfdl:property>` children.
    - `defineEscapeScheme` ([annotations.rs:201-251](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L201-L251)): accepts invented `NCName` attr, extra attrs, and multiple `<dfdl:escapeScheme>` children.
    - `property` ([annotations.rs:658-668,904-915](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L658-L668), [schema_doc.rs:1075-1086,1182-1193](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1075-L1086)): accepts invented `value="..."` attr, extra attrs, and silently ignores missing `name`.
    - Short-form + long-form `ref` overlap check omits `xs:simpleType` ([annotations.rs:418](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L418)).
13. **[P1-13] (§7.1 Table 10, §7.2.1) Short-form DFDL attributes accepted on `<xs:schema>` and `<xs:restriction>`:** [schema_doc.rs:96-100,364-370](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L96-L100), [elements.rs:664-666](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L664-L666).
14. **[P1-14] (§6.2, §7.2) Unknown DFDL properties, unknown `<dfdl:*>` annotations, and foreign-NS attrs on DFDL annotations silently accepted:** [annotation.rs:142-204](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs#L142-L204), [annotations.rs:432-441,712,932](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L432-L441), [schema_doc.rs:1103,1210](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L1103). Misspelled properties like `dfdl:byteOrderr="bigEndian"` and unknown `<dfdl:bogusTag/>` compile silently.
15. **[P1-15] (§7.5) `<dfdl:assert>` and `<dfdl:discriminator>` validation gaps:** [annotations.rs:30-49,536-650](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L536-L650), [elements.rs:602-651](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L602-L651): invalid `testKind`/`failureType` silently defaulted, `testKind` vs `test`/`testPattern` mismatches accepted, empty `<dfdl:assert/>`/`<dfdl:discriminator/>` allowed.
16. **[P1-16] (§7.6–§7.8, §8.3) Variable annotation and distinctness gaps:** [annotations.rs:310-311,452-472,716-768,1008](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L716-L768), [xsd_ast.rs:173-182](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/xsd_ast.rs#L173-L182), [type_resolution.rs:132-135,385,400](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L132-L135), [lower/groups.rs:1160-1161,1176](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L1160-L1176): missing `name`/`ref` silently ignored; `name`/`ref` interchanged; `defineVariable/@name` not validated as `NCName`; `external` unparsed/unvalidated; extra attrs allowed; `validate_expression_namespaces` skipped in `annotations.rs`; duplicate `setVariable`/`newVariableInstance` bypassed across sibling `<xs:appinfo>` blocks AND silently dropped across combined components (element ref + global element + simpleType; group ref + group).
17. **[P1-17] (§8.1, §8.3, §17.1) Inverted Element-Ref vs Global-Element default format precedence & unvalidated `doc_formats`:** [type_resolution.rs:524-531](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs#L524-L531) merges the referencing document's `<dfdl:format>` *before* the global element's own document `<dfdl:format>` (violating §8.3 inner-wins precedence); [lower/mod.rs:65-99](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L65-L99) never checks `schema.doc_formats` for forbidden `inputValueCalc`/`outputValueCalc` or invalid character entities.
18. **[P1-18] (§5.2, §13.6, §13.7; XSD 1.0 §4.3) XSD facets & derived integer type misclassifications:**
    - [elements.rs:97-122,244-361](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L97-L122): Falsely rejects `<xs:fractionDigits value="0"/>` on `xs:int`/`long`/`byte`/`unsigned*` while accepting `fractionDigits="2"` on `xs:integer`; omits `<xs:length>` applicability check; allows ordering facets on unordered `string`/`boolean`/`hexBinary`; allows fractional bounds (`1.5`) on integer types; uses `f64` for bound comparisons (losing >53-bit precision & skipping calendar bounds).
    - [schema_doc.rs:516-521](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L516-L521), [elements.rs:748-753](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L748-L753): Multiple `<xs:pattern>` facets overwrite earlier ones instead of OR-combining; invalid regex syntax swallowed in `dfdl-core`; facet narrowing across restriction chains unchecked (`type_resolution.rs:284-386`).
    - [rep_type_and_facets.rs:416-465](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L416-L465), [repr_checks.rs:119,295-309,651-669](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L119-L125), [pre_resolution.rs:448-456](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L448-L456): `xs:integer` and `xs:nonNegativeInteger` (both lowered to `Decimal`) lose constraints on named/inline subtypes and element refs, falsely allow `binaryNumberRep="bcd"` on signed `xs:integer`, falsely require `'+'` in zoned `xs:nonNegativeInteger`, falsely allow `'V'` on `xs:integer`, and allow `textStandardBase="16"` on `xs:decimal` with `fractionDigits="0"`.
19. **[P1-19] (§5.2, §6.3, §7.8, §9.4) Default value coercion & expression bugs:** [lower/helpers.rs:88-141](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/helpers.rs#L88-L141) trims `xs:string` defaults (violating `whiteSpace="preserve"`), accepts arbitrary unvalidated strings for `decimal`/`hexBinary`/`date`/`time`/`dateTime`, skips facet checks on defaults, and wrongly evaluates `{...}` as a DFDL expression on `xs:element/@default` (rejecting valid literal string `default="{foo}"`).
20. **[P1-20] (§11.1, §11.2, §12.1) Encoding, `bitOrder`, and `alignment` static SDE gaps:** [repr_checks.rs:475-496,818-836](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L475-L496) never rejects unrecognized `encoding` (`EncodingKind::Custom`), never rejects `bitOrder="leastSignificantBitFirst"` on byte-oriented text encodings, misses `"BE"`/`"LSBF"` aliases at line 490, never enforces power-of-2 (`<= 2^30`) on explicit `dfdl:alignment`, and restricts the mandatory 8-bit text alignment check to `DfdlSimpleType::String` (omitting text numbers, booleans, calendars).
21. **[P1-21] (§12.3, §13.1, §13.14) `xs:hexBinary` left as `Representation::Text` & `lengthKind` static SDE gaps:**
    - [rep_type_and_facets.rs:467-472](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L467-L472) coerces `String` → `Text` but forgets to coerce `HexBinary` → `Binary` (per §13.1/§13.14 `dfdl:representation` does not apply to `xs:hexBinary`; leaving it `Text` skips binary validation and enters the text `lengthKind="implicit"` branch).
    - [pre_resolution.rs:227-231,318-330](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L227-L231), [rep_type_and_facets.rs:543-576](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L543-L576), [repr_checks.rs:744-768](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L744-L768): `lengthKind="pattern"` on `hexBinary` omits `ISO-8859-1` check; `lengthKind="implicit"` falsely accepted on text `xs:boolean` and `binaryCalendarRep="packed"`; `dfdl:length` masquerades as `<xs:length>` facet for `implicit` string/hexBinary; `implicit` string with `lengthUnits="bytes"` omits SBCS encoding check.
22. **[P1-22] (§13.15) Nillable element static validation severely incomplete:** [pre_resolution.rs:354-412](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L354-L412) never rejects missing `nilValue` on `nillable="true"`, completely skips nillable complex elements (allowing `logicalValue`, `literalCharacter`, and `nilValue != "%ES;"`), never validates `nilKind="logicalValue"` values against the simpleType or non-emptiness, allows `literalCharacter` on `delimited`/`pattern`, and allows non-byte text in binary `literalValue`.
23. **[P1-23] (§13.2.1, §13.6, §13.7, §13.10–§13.13) Binary numeric/boolean/calendar, escape scheme, and text number static SDE gaps:**
    - [repr_checks.rs:537-545](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L537-L545): `binaryPackedSignCodes` not required for `binaryNumberRep="packed"` and value never validated (4 hex nibbles `A..F`, positive != negative).
    - [repr_checks.rs:43-109,167-280,400-431,530,559-628,705-814](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L167-L280): 0-byte/0-bit binary lengths & packed expression lengths missed; `binaryBooleanTrueRep`/`FalseRep` allow negative and out-of-bit-width values; `binaryCalendarRep="packed"` missing `explicit`, multiple-of-4 bits, and digits-only pattern checks; `binarySeconds`/`Milliseconds` allow expr/`prefixed`/`pattern`; `calendarPattern` accepts unclosed quotes/invalid letters; `calendarTimeZone` accepts `"INVALID_TZ"`.
    - [annotations.rs:1167-1203](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L1167-L1203): Escape-scheme delimiter conflict check omits `initiator`, `escapeBlockStart`, and skips all `%...;` entity escape characters.
    - [repr_checks.rs:283-392,838-866](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L283-L392): `textNumberRep="zoned"` allows non-8-bit/multi-byte encodings; `textStandardInfinityRep`/`NaNRep` not required on text floats; `textStandardExponentRep` missed on decimal/int with `'E'`; `textNumberRoundingIncrement` unvalidated; pad-specifier `*` check mishandles `''`.
24. **[P1-24] (§14.2, §14.5, §15.1) Model group & choice static SDE defects:**
    - `initiatedContent="yes"` ([lower/groups.rs:35-119](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L35-L119)): Uses `.all()` instead of `.any()` on alternative initiators (allowing `initiator="A %ES;"`) and falsely rejects `inputValueCalc` sequence members.
    - `choiceDispatchKey` / `choiceBranchKey` ([lower/groups.rs:799-847](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L799-L847), [compiler/groups.rs:388-425](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L388-L425)): Empty `choiceDispatchKey=""` treated as active (false SDE with `initiatedContent="yes"`); literal non-expression accepted; branch `dfdl:ref` not resolved; choice UPA compares `local_name` only across namespaces (falsely rejecting `a:x` + `b:x`).
    - `sequenceKind="unordered"` ([lower/groups.rs:274-393,1203-1247](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L356-L393)): Empty unordered sequence via `dfdl:ref` not rejected; `resolve_member_occurs_count_kind` ignores `target_global` on `<xs:element ref>`; `inputValueCalc` not forbidden; separated `separatorSuppressionPolicy="anyEmpty"` only warned.
    - `hiddenGroupRef` ([lower/groups.rs:161-215,1079-1080](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L161-L215)): Allows forbidden sequence properties/statements; cycle check tracks `local_name` only (false positive across namespaces).
    - Unseparated sequence delimiter-encoding check ([lower/groups.rs:448-515](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L448-L515)): Compares delimited child against next sibling element (even binary!) instead of enclosing terminator.
25. **[P1-25] (§5.2, §23) False-positive SDEs in `validate_simple_type_enumeration_subsets` and `validate_polymorphic_group_expressions`:** [lower/validation.rs:49-306,310-574](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/validation.rs#L49-L306): `validate_simple_type_enumeration_subsets` tracks `visited` and looks up bases by `local_name` only (falsely rejecting valid cross-namespace `nsB:T -> nsA:T` as circular). `validate_polymorphic_group_expressions` builds a schema-wide `local_name` map and scans group expressions with raw substring search (matching string literals like `{ 'tag' }` and raising bogus SDEs with hardcoded line numbers whenever any two unrelated elements share a local name).
26. **[P1-26] (Daffodil extension `dfdlx:repType`) Unresolved types accepted, errors swallowed, properties dropped:** [rep_type_and_facets.rs:95-190](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L95-L190) silently accepts unknown `dfdlx:repType="tns:NonExistent"`, misses 2-level `xs:decimal` chains, swallows `to_resolved_properties_with_limits` SDEs via `if let Ok(...)`, and drops `byte_order`, `bit_order`, `encoding`, `prefix_length_type`, and `text_number_*`.

---

## P2 — Moderate / Edge-Case Defects (11)

1. **[P2-1] (§5.1; XSD 1.0 §3.3.2–§3.3.3)** `xs:element` structural attribute gaps: [elements.rs:397-486,847-848](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L397-L486), [schema_doc.rs:73,158-161,197-202,324-329](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L73) — allows `ref`+`name`/`nillable`/`default`/`form`/inline type, `type`+inline type, global `minOccurs`/`maxOccurs`/`form`/`ref`; parses `nillable="1"` as `false`; accepts invalid `form`/`elementFormDefault` and non-`NCName` names (`a:b`).
2. **[P2-2] (§5.1; XSD 1.0 §3.7.2, §3.14.2)** [groups.rs:35-92](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/groups.rs#L35-L92), [elements.rs:567-584](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/elements.rs#L567-L584), [schema_doc.rs:348,405-447](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/schema_doc.rs#L348-L447) — `<xs:group name>` allows empty body, multiple sequences (overwriting), and direct `<xs:group ref>`; pure `<xs:documentation>` on `xs:group name` or inline `xs:complexType` triggers false warnings; `<xs:restriction>` without `base` defaults to `xs:string`.
3. **[P2-3] (§5.3)** [resolver.rs:133-140](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/resolver.rs#L133-L140) — `CachingResolver` caches solely by `location`, ignoring `base_uri` (breaking distinct relative paths with the same basename).
4. **[P2-4] (§7.2, §7.5)** [annotations.rs:75-80,432-441,875-902](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/annotations.rs#L75-L80) — `extract_dfdl_attributes` leaks `failureType` and invalid `defineFormat` attrs into `PropertyStore`; `<dfdl:defineFormat>` in `annotations.rs` drops ancestor `<xs:schema>` namespace bindings; `read_annotation_inner_text` trims literal newlines (`&#x0A;` → `""`).
5. **[P2-5] (§8.1, §8.2)** [lower/helpers.rs:193-195](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/helpers.rs#L193-L195) retains stale outer `separator` into nested unseparated sequences; [lower/mod.rs:394-396,434-437](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/mod.rs#L394-L437) reads `unqualifiedPathStepPolicy` and `allowExpressionResultCoercion` from unresolved `schema.global_format` instead of `resolved_schema_global_format`.
6. **[P2-6] (§12.2)** [annotation.rs:83-85](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/annotation.rs#L83-L85) — `documentFinalTerminatorCanBeMissing` accepts `"true"`/`"false"` instead of `YesNoEnum` (`"yes"`/`"no"`).
7. **[P2-7] (§12.3.7, §12.3.2)** [pre_resolution.rs:260-272](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L260-L272) unconditionally rejects `lengthKind="endOfParent"` as unimplemented; cross-component check that enclosing sequence `separator`/`terminator` encoding matches delimited child encoding is missing.
8. **[P2-8] (§14.1)** [complex_type.rs:39-49](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/complex_type.rs#L39-L49) — empty `<xs:sequence/>` inside `<xs:complexType>` is falsely rejected for delimited text complex elements inheriting `representation="text"`/`lengthKind="delimited"`.
9. **[P2-9] (§14, §15)** [lower/groups.rs:1088-1118](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L1088-L1118) — `inner_choice_opt` heuristic misclassifies a single-choice `<xs:sequence>` inside a global `<xs:group>` as a bare choice.
10. **[P2-10] (§16.1)** [pre_resolution.rs:38-40,68-86](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/pre_resolution.rs#L38-L86) — `occursStopValue` tokens are not validated against the simpleType and `minOccurs="0" maxOccurs="0"` skips `occursCountKind` validation; [lower/groups.rs:315-340,1250-1361](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/groups.rs#L315-L340) positional sequence unbounded-`implicit` check misses optional subsequent slots and over-credits nested discriminators.
11. **[P2-11] (Dead / Duplicated Checks)** [repr_checks.rs:71-107](file:///Users/jean-baptiste/AI-DFDL/crates/dfdl-schema/src/compiler/lower/element/validation/repr_checks.rs#L71-L107) shadows `bit_len == 0` branches at lines 239/248; `objectKind` is validated twice (`pre_resolution.rs:192-207`, `414-441`); `textNumberRep="zoned"` on `Float`/`Double` is checked twice (`pre_resolution.rs:157-174`, `repr_checks.rs:288-293`).

---

## Recommended Remediation Roadmap

1. **Wave S1 — Frontend Parser Integrity, Namespaces & Annotations (P0-1, P0-2, P0-3, P0-11–P0-14, P0-16–P0-18, P1-7–P1-15):** Fix `<xs:documentation>` subtree skipping, strict XSD/DFDL XML namespace checking, `xs:complexType`/`parse_element_node` depth-tracked loops, `<dfdl:property>` inside `<dfdl:escapeScheme>`, `xs:fixed`, excluded XSD constructs, Table 10 placement & single-format cardinality, and unknown property/annotation rejection.
2. **Wave S2 — Composition, Scoping, Combining & Cycle Detection (P0-4–P0-10, P0-19–P0-22, P1-5, P1-6, P1-9, P1-16, P1-17):** Stop root `<dfdl:format>` cross-document leakage, fix chameleon `xs:include` and pure-XSD imports, propagate `doc_formats` ref errors, unify QName/default-NS resolution, fix `GroupRef` combining & `dfdl:length` overlap, propagate `nillable` on element refs, reject unresolved refs/bases and circular definitions, and enforce `cos-element-consistent` on `xs:sequence`.
3. **Wave S3 — Static Validation Cleanup & Representation/Expression Accuracy (P0-15, P0-23–P0-28, P1-18–P1-26):** Remove hardcoded TDML filenames and `bindings().len()` hacks, guard inherited property checks by applicability, replace string-heuristic expression checks with AST type/path/variable validation, coerce `xs:hexBinary` to binary, and close `prefixLengthType`, `outputValueCalc`, `nillable`, facet/derived-integer, binary/calendar/escape-scheme, and model-group static SDE gaps.
4. **Wave S4 — P2 Edge Cases & Regression Suite (P2-1–P2-11):** Fix remaining structural/caching/whitespace/edge-case defects and add targeted unit tests per DFDL v1.0 section alongside the full Apache Daffodil TDML suite.
