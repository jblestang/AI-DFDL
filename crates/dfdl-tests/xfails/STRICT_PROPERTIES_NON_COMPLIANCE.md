# Strict Properties Checking — Non-Compliant Upstream TDML Files (199 Cases / 30 Files)

Back to index: [`INDEX.md`](INDEX.md)  
Nominative baseline: [`crates/dfdl-tests/strict_tdml_baseline.txt`](../strict_tdml_baseline.txt)  
CI gate: [`.github/workflows/ci.yml:L216-L221`](../../../.github/workflows/ci.yml#L216-L221) (`TDML_STRICT_PROPS=1`, `TDML_STRICT_MAX_FAILURES=199`, `TDML_STRICT_UPDATE_BASELINE=0`)

## Executive Summary (Live Verified Run)

Running the official Apache Daffodil TDML suite under `TDML_STRICT_PROPS=1` (`MissingPropertyPolicy::StrictDfdl10`, AI-DFDL's **default** production policy):

| Metric | Value |
| :--- | ---: |
| Discovered TDML files | 192 (190 executed, 2 malformed skipped) |
| Total test cases evaluated | 4,689 |
| Passed (`StrictDfdl10`) | **4,404** (93.9%) |
| XFailed (upstream catalog) | **86** (1.8%) |
| Failed (strict-mode baseline) | **199** (4.2%) across **30** TDML files |
| Confirmed AI-DFDL strict-mode runtime bugs | **0** |

> **Why `xfailed` drops from 88 (Compat) to 86 (Strict):** Two `tunables.tdml` cases that are cataloged as `xfailed` under `Compat` ([`encodingErrorPolicyError`](daffodil-non-compliance/encodingErrorPolicyError.md) and [`floatingYes`](daffodil-non-compliance/floatingYes.md)) fail *earlier* during schema compilation under `StrictDfdl10` because their schemas omit the mandatory `dfdl:bitOrder` property (§10).

Baseline breakdown by runner category:
- `schema_compile`: **149** (74.9%)
- `other`: **35** (17.6%) — negative TDML tests whose schemas hit a strict-mode SDE *before* reaching their secondary target error
- `error_msg_mismatch`: **13** (6.5%) — Daffodil RSDE expectations vs strict GFD.240 backtrackable `Parse` errors
- `expected_error_not_raised`: **2** (1.0%) — Daffodil RSDE expectations (`ockImplicit24`, `assertSDENotPE1`) vs strict GFD.240 backtrackable `Parse` errors

---

## 1. Our Understanding of the Standard

- **OGF GFD.240 (DFDL 1.0) §10 & Appendix G** prohibit silent processor defaults for mandatory representation properties. Schemas must explicitly specify (directly or via `<dfdl:format>` / `ref`) properties such as `dfdl:bitOrder`, `dfdl:escapeCharacterPolicy`, `dfdl:leadingSkip`, `dfdl:encodingErrorPolicy`, and `dfdl:outputNewLine` whenever applicable.
- **OGF GFD.240 §8.2** forbids non-scoping properties such as `dfdl:length` inside `<dfdl:format>` or `<dfdl:defineFormat>`.
- **OGF GFD.240 §6.2 / §7** restrict where DFDL annotations may appear: `<dfdl:assert>` is invalid directly on `<xs:complexType>`, and `<dfdl:format>` is invalid directly on `<xs:restriction>`.
- **OGF GFD.240 §7.3.1 & §23.5.3** treat missing infoset nodes and out-of-bounds array indices in expressions (`inputValueCalc`, `<dfdl:assert>`) as backtrackable **Processing Errors** (`Parse`) unless promoted by an explicit Daffodil-compatibility mode — whereas Apache Daffodil historically promotes several of them to non-backtrackable Runtime SDEs.

---

## 2. What Our Implementation Does Today

- **`SchemaCompiler::new()` defaults to `MissingPropertyPolicy::StrictDfdl10`** ([`crates/dfdl-schema/src/compiler.rs`](../../dfdl-schema/src/compiler.rs#L176-L348)).
- Strict checks are enforced across:
  - [`crates/dfdl-schema/src/compiler/lower/element/validation/required_props.rs`](../../dfdl-schema/src/compiler/lower/element/validation/required_props.rs#L165-L660) (mandatory §10 representation properties on elements, simple types, sequences, choices)
  - [`crates/dfdl-schema/src/compiler/lower/mod.rs`](../../dfdl-schema/src/compiler/lower/mod.rs#L273-L310) (rejects non-scoping properties on `<dfdl:format>` / `<dfdl:defineFormat>`)
  - [`crates/dfdl-schema/src/compiler/lower/groups.rs`](../../dfdl-schema/src/compiler/lower/groups.rs#L650-L1215) (rejects deprecated `separatorPolicy` and enforces sequence/choice §10 properties)
  - [`crates/dfdl-schema/src/compiler/annotations/mod.rs`](../../dfdl-schema/src/compiler/annotations/mod.rs#L789-L796) & [`crates/dfdl-schema/src/compiler/elements/mod.rs`](../../dfdl-schema/src/compiler/elements/mod.rs#L796-L802) (invalid annotation placements)
  - [`crates/dfdl-schema/src/compiler/lower/element/type_resolution.rs`](../../dfdl-schema/src/compiler/lower/element/type_resolution.rs#L1671-L1675) & [`crates/dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs`](../../dfdl-schema/src/compiler/lower/element/validation/rep_type_and_facets.rs#L632-L636)
- **`MissingPropertyPolicy::Compat`** is strictly opt-in (used by the default TDML runner `TdmlRunner::run_suite_with_base_dir` to tolerate legacy Apache Daffodil TDML schemas; `TDML_STRICT_PROPS=1` switches to `run_suite_with_base_dir_strict` in [`crates/dfdl-tests/src/tests/tdml_core.rs`](../src/tests/tdml_core.rs#L778-L785)).

---

## 3. Root-Cause Clusters (199 Cases)

| Root Cause | Cases | Share |
| :--- | ---: | ---: |
| `MissingRequiredProperty`: `'escapeCharacterPolicy'` (GFD.240 §10) | **80** | 40.2% |
| `NonScopingProperty`: `'length'` in `<dfdl:format>` (GFD.240 §8.2) | **76** | 38.2% |
| Daffodil RSDE expectation vs GFD.240 §7.3.1 / §23.5.3 backtrackable `Parse` error | **15** | 7.5% |
| `MissingRequiredProperty`: `'bitOrder'` (GFD.240 §10) | **11** | 5.5% |
| `InvalidAnnotationPlacement`: `<dfdl:format>` on `xs:restriction` | **8** | 4.0% |
| `InvalidAnnotationPlacement`: `<dfdl:assert>` on `xs:complexType` | **6** | 3.0% |
| `MissingRequiredProperty`: `'leadingSkip'` (GFD.240 §10) | **1** | 0.5% |
| `MissingRequiredProperty`: `'outputNewLine'` (GFD.240 §10) | **1** | 0.5% |
| `MissingRequiredProperty`: `'encodingErrorPolicy'` (GFD.240 §10) | **1** | 0.5% |

> Note that the 15 `error_msg_mismatch` / `expected_error_not_raised` cases are **not** missing-property errors: they surface under `StrictDfdl10` because `Compat` also enables `compat_ivc_infoset_rsde` to match Apache Daffodil's RSDE promotion behavior.

---

## 4. Summary by Affected TDML File (30 Files)

| TDML File | Cases | Baseline Categories | Root Causes |
| :--- | ---: | :--- | :--- |
| [`section00/general/testElementFormDefault.tdml`](../tests/daffodil/section00/general/testElementFormDefault.tdml) | **6** | `other`: 3, `schema_compile`: 3 | `NonScopingProperty: length` (6) |
| [`section00/general/tunables.tdml`](../tests/daffodil/section00/general/tunables.tdml) | **13** | `error_msg_mismatch`: 5, `other`: 4, `schema_compile`: 4 | `Missing: bitOrder` (8), Daffodil RSDE vs GFD.240 PE (5) |
| [`section02/processing_errors/ProcessingErrorsUnparse.tdml`](../tests/daffodil/section02/processing_errors/ProcessingErrorsUnparse.tdml) | **1** | `schema_compile`: 1 | `NonScopingProperty: length` (1) |
| [`section02/schema_definition_errors/SchemaDefinitionErrors.tdml`](../tests/daffodil/section02/schema_definition_errors/SchemaDefinitionErrors.tdml) | **1** | `other`: 1 | `Missing: leadingSkip` (1) |
| [`section05/simple_types/SimpleTypes.tdml`](../tests/daffodil/section05/simple_types/SimpleTypes.tdml) | **1** | `schema_compile`: 1 | `Missing: escapeCharacterPolicy` (1) |
| [`section06/entities/Entities.tdml`](../tests/daffodil/section06/entities/Entities.tdml) | **2** | `schema_compile`: 2 | `Missing: escapeCharacterPolicy` (2) |
| [`section06/namespaces/namespaces.tdml`](../tests/daffodil/section06/namespaces/namespaces.tdml) | **12** | `other`: 3, `schema_compile`: 9 | `<dfdl:format>` on `xs:restriction` (8), `Missing: escapeCharacterPolicy` (4) |
| [`section07/annotations/annotations.tdml`](../tests/daffodil/section07/annotations/annotations.tdml) | **6** | `other`: 1, `schema_compile`: 5 | `<dfdl:assert>` on `xs:complexType` (6) |
| [`section07/assertions/assert.tdml`](../tests/daffodil/section07/assertions/assert.tdml) | **2** | `error_msg_mismatch`: 1, `schema_compile`: 1 | Daffodil RSDE vs GFD.240 PE (1), `Missing: escapeCharacterPolicy` (1) |
| [`section07/defineFormat/defineFormat.tdml`](../tests/daffodil/section07/defineFormat/defineFormat.tdml) | **2** | `schema_compile`: 2 | `NonScopingProperty: length` (2) |
| [`section07/discriminators/discriminator.tdml`](../tests/daffodil/section07/discriminators/discriminator.tdml) | **2** | `expected_error_not_raised`: 1, `schema_compile`: 1 | Daffodil RSDE vs GFD.240 PE (1), `NonScopingProperty: length` (1) |
| [`section07/escapeScheme/escapeScenarios.tdml`](../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml) | **21** | `other`: 4, `schema_compile`: 17 | `Missing: escapeCharacterPolicy` (21) |
| [`section07/escapeScheme/escapeSchemeUnparse.tdml`](../tests/daffodil/section07/escapeScheme/escapeSchemeUnparse.tdml) | **12** | `other`: 2, `schema_compile`: 10 | `Missing: escapeCharacterPolicy` (12) |
| [`section07/variables/variables.tdml`](../tests/daffodil/section07/variables/variables.tdml) | **2** | `schema_compile`: 2 | `Missing: escapeCharacterPolicy` (2) |
| [`section08/property_scoping/PropertyScoping.tdml`](../tests/daffodil/section08/property_scoping/PropertyScoping.tdml) | **2** | `schema_compile`: 2 | `NonScopingProperty: length` (2) |
| [`section08/property_scoping/PropertyScoping_01.tdml`](../tests/daffodil/section08/property_scoping/PropertyScoping_01.tdml) | **9** | `other`: 6, `schema_compile`: 3 | `NonScopingProperty: length` (9) |
| [`section10/representation_properties/RepProps.tdml`](../tests/daffodil/section10/representation_properties/RepProps.tdml) | **3** | `schema_compile`: 3 | `Missing: bitOrder` (1), `Missing: outputNewLine` (1), `Missing: encodingErrorPolicy` (1) |
| [`section12/aligned_data/Aligned_Data.tdml`](../tests/daffodil/section12/aligned_data/Aligned_Data.tdml) | **2** | `other`: 1, `schema_compile`: 1 | `Missing: bitOrder` (2) |
| [`section14/occursCountKind/ockImplicit.tdml`](../tests/daffodil/section14/occursCountKind/ockImplicit.tdml) | **1** | `expected_error_not_raised`: 1 | Daffodil RSDE vs GFD.240 PE (1) |
| [`section15/choice_groups/ChoiceGroupInitiatedContent.tdml`](../tests/daffodil/section15/choice_groups/ChoiceGroupInitiatedContent.tdml) | **3** | `schema_compile`: 3 | `Missing: escapeCharacterPolicy` (3) |
| [`section16/array_optional_elem/UnparseArrayDelimitedOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayDelimitedOptionalElem.tdml) | **11** | `other`: 3, `schema_compile`: 8 | `NonScopingProperty: length` (11) |
| [`section16/array_optional_elem/UnparseArrayExpressionConstant.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayExpressionConstant.tdml) | **11** | `other`: 1, `schema_compile`: 10 | `NonScopingProperty: length` (11) |
| [`section16/array_optional_elem/UnparseArrayFixedOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayFixedOptionalElem.tdml) | **8** | `other`: 2, `schema_compile`: 6 | `NonScopingProperty: length` (8) |
| [`section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml) | **15** | `other`: 4, `schema_compile`: 11 | `NonScopingProperty: length` (15) |
| [`section16/array_optional_elem/UnparseArrayParsedOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayParsedOptionalElem.tdml) | **9** | `schema_compile`: 9 | `NonScopingProperty: length` (9) |
| [`section17/calc_value_properties/AA.tdml`](../tests/daffodil/section17/calc_value_properties/AA.tdml) | **1** | `schema_compile`: 1 | `NonScopingProperty: length` (1) |
| [`section17/calc_value_properties/outputValueCalc2.tdml`](../tests/daffodil/section17/calc_value_properties/outputValueCalc2.tdml) | **2** | `schema_compile`: 2 | `Missing: escapeCharacterPolicy` (2) |
| [`section23/dfdl_expressions/expressions.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions.tdml) | **7** | `error_msg_mismatch`: 7 | Daffodil RSDE vs GFD.240 PE (7) |
| [`section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml) | **2** | `schema_compile`: 2 | `Missing: escapeCharacterPolicy` (2) |
| [`section31/escape_characters/Escapes.tdml`](../tests/daffodil/section31/escape_characters/Escapes.tdml) | **30** | `schema_compile`: 30 | `Missing: escapeCharacterPolicy` (30) |

---

## 5. Complete Nominative Reference (199 Cases)


### [`section00/general/testElementFormDefault.tdml`](../tests/daffodil/section00/general/testElementFormDefault.tdml) (6 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `delimOptPresentMissing` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresentQualified01` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresentQualified02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresentQualified02_additionalByte` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresentUnqualified01` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresentUnqualified02` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section00/general/tunables.tdml`](../tests/daffodil/section00/general/tunables.tdml) (13 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `encodingErrorPolicyError` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `floatingYes` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `requireEncodingErrorPolicyFalse` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `requireEncodingErrorPolicyTrue` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `requireFloatingFalse` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `requireFloatingTrue` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `requireTextBidiFalse` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `requireTextBidiTrue` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `unqualifiedPathStepPolicy_test_02_noNamespace` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error"]) |
| `unqualifiedPathStepPolicy_test_03_defaultNamespace` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error"]) |
| `unqualifiedPathStepPolicy_test_03_noNamespace` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error"]) |
| `unqualifiedPathStepPolicy_test_03_preferDefaultNamespace` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error"]) |
| `unqualifiedPathStepPolicy_test_04_defaultNamespace` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error"]) |

### [`section02/processing_errors/ProcessingErrorsUnparse.tdml`](../tests/daffodil/section02/processing_errors/ProcessingErrorsUnparse.tdml) (1 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `roundTripErrorHalfwayThrough` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section02/schema_definition_errors/SchemaDefinitionErrors.tdml`](../tests/daffodil/section02/schema_definition_errors/SchemaDefinitionErrors.tdml) (1 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `schema_component_err` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'leadingSkip' is not defined for sequence (DFDL 1.0 §10). |

### [`section05/simple_types/SimpleTypes.tdml`](../tests/daffodil/section05/simple_types/SimpleTypes.tdml) (1 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `padding_escape` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'string10' (DFDL 1.0 §10). |

### [`section06/entities/Entities.tdml`](../tests/daffodil/section06/entities/Entities.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `whitespace_04` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `whitespace_06` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |

### [`section06/namespaces/namespaces.tdml`](../tests/daffodil/section06/namespaces/namespaces.tdml) (12 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `long_chain_01` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_A_03.dfdl.xsd' in 'multi_base_03.dfdl.xsd' |
| `long_chain_02` | `other` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_A_03.dfdl.xsd' in 'multi_base_03.dfdl.xsd' |
| `long_chain_03` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_A_03.dfdl.xsd' in 'multi_base_03.dfdl.xsd' |
| `long_chain_04` | `other` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_A_03.dfdl.xsd' in 'multi_base_03.dfdl.xsd' |
| `long_chain_05` | `other` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_A_03.dfdl.xsd' in 'multi_base_03.dfdl.xsd' |
| `long_chain_06` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' in 'multi_A_03.dfdl.xsd' |
| `long_chain_06b` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' in 'multi_A_03.dfdl.xsd' |
| `long_chain_07` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:format> is not allowed on xs:restriction at location '/org/apache/daffodil/section06/namespaces/multi_C_03.dfdl.xsd' at location '/org/apache/daffodil/section06/namespaces/multi_B_03.dfdl.xsd' in 'multi_A_03.dfdl.xsd' |
| `namespaces_qnames2` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `namespaces_qnames3` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `noTargetNamespace_01` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'one' (DFDL 1.0 §10). |
| `noTargetNamespace_02` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'one' (DFDL 1.0 §10). |

### [`section07/annotations/annotations.tdml`](../tests/daffodil/section07/annotations/annotations.tdml) (6 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `annotationInComplexTypeWarn` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:assert> is not allowed on xs:complexType in 'org/apache/daffodil/section07/annotations/annotations.tdml' |
| `annotationInElementFail` | `other` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:assert> is not allowed on xs:complexType in 'org/apache/daffodil/section07/annotations/annotations.tdml' |
| `annotationInElementPass` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:assert> is not allowed on xs:complexType in 'org/apache/daffodil/section07/annotations/annotations.tdml' |
| `multipleAppsInfosWarn` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:assert> is not allowed on xs:complexType in 'org/apache/daffodil/section07/annotations/annotations.tdml' |
| `noAnnotationsInCTPass` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:assert> is not allowed on xs:complexType in 'org/apache/daffodil/section07/annotations/annotations.tdml' |
| `noDFDLAnnotationsInCTPass` | `schema_compile` | `SchemaDefinition(InvalidAnnotationPlacement)`: Schema Definition Error: <dfdl:assert> is not allowed on xs:complexType in 'org/apache/daffodil/section07/annotations/annotations.tdml' |

### [`section07/assertions/assert.tdml`](../tests/daffodil/section07/assertions/assert.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `assertExpressionRefFail` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error", "less", "does not exist"]) |
| `assertPatternMatch` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'e9' (DFDL 1.0 §10). |

### [`section07/defineFormat/defineFormat.tdml`](../tests/daffodil/section07/defineFormat/defineFormat.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `defineFormat_01` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `formatOnlyDefine` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section07/discriminators/discriminator.tdml`](../tests/daffodil/section07/discriminators/discriminator.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `assertSDENotPE1` | `expected_error_not_raised` | Backtrackable PE succeeded / not promoted to RSDE (expected ["Runtime Schema Definition Error", "{}flag", "Expression Evaluation Error", "hasFlag1"]) |
| `discrimOnChoiceArray_01` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section07/escapeScheme/escapeScenarios.tdml`](../tests/daffodil/section07/escapeScheme/escapeScenarios.tdml) (21 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `scenario1_1` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_10` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_10_postfix` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_11` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_11_postfix` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_12` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_12_postfix` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_13` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_13_postfix` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_2` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_3` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_4` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_5` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_6` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_7` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_7_postfix` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_8` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_8_req_term` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_9` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario1_9_postfix` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `scenario5_1` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'field' (DFDL 1.0 §10). |

### [`section07/escapeScheme/escapeSchemeUnparse.tdml`](../tests/daffodil/section07/escapeScheme/escapeSchemeUnparse.tdml) (12 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `parseDelimitedEscapedString01` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `parseDelimitedEscapedString03` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `parseDelimitedEscapedString04` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's2' (DFDL 1.0 §10). |
| `runtimeUnparseDelimiterEscapeConflict` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString01` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString02` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString03` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString04` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's2' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString08` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString09` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString10` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |
| `unparseDelimitedEscapedString22` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 's1' (DFDL 1.0 §10). |

### [`section07/variables/variables.tdml`](../tests/daffodil/section07/variables/variables.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `escapeCharVars_01` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'field' (DFDL 1.0 §10). |
| `escapeCharVars_02` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'field' (DFDL 1.0 §10). |

### [`section08/property_scoping/PropertyScoping.tdml`](../tests/daffodil/section08/property_scoping/PropertyScoping.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `multipleDefinition` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `multipleDefinition2` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section08/property_scoping/PropertyScoping_01.tdml`](../tests/daffodil/section08/property_scoping/PropertyScoping_01.tdml) (9 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `property_scoping_02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `property_scoping_03` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `property_scoping_07` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `property_scoping_08` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `unparse_property_scoping_02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `unparse_property_scoping_03` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `unparse_property_scoping_07` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `unparse_property_scoping_08` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `unparse_property_scoping_12` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section10/representation_properties/RepProps.tdml`](../tests/daffodil/section10/representation_properties/RepProps.tdml) (3 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `hexBinary_01` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for element 'hb_01' (DFDL 1.0 §10). |
| `temporaryDefaultProps_01` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'outputNewLine' is not defined for element 'one' (DFDL 1.0 §10). |
| `temporaryDefaultProps_02` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'encodingErrorPolicy' is not defined for element 'two' (DFDL 1.0 §10). |

### [`section12/aligned_data/Aligned_Data.tdml`](../tests/daffodil/section12/aligned_data/Aligned_Data.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `alignmentFillByteDefined` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |
| `alignmentFillByteNotDefined` | `other` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'bitOrder' is not defined for sequence (DFDL 1.0 §10). |

### [`section14/occursCountKind/ockImplicit.tdml`](../tests/daffodil/section14/occursCountKind/ockImplicit.tdml) (1 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `ockImplicit24` | `expected_error_not_raised` | Backtrackable PE succeeded / not promoted to RSDE (expected ["Schema Definition Error", "expression evaluation error", "missing", "does not exist"]) |

### [`section15/choice_groups/ChoiceGroupInitiatedContent.tdml`](../tests/daffodil/section15/choice_groups/ChoiceGroupInitiatedContent.tdml) (3 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `Lesson5_choice_county` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'houseNumber' (DFDL 1.0 §10). |
| `Lesson5_choice_province` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'houseNumber' (DFDL 1.0 §10). |
| `Lesson5_choice_state` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'houseNumber' (DFDL 1.0 §10). |

### [`section16/array_optional_elem/UnparseArrayDelimitedOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayDelimitedOptionalElem.tdml) (11 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `delimOptAbsentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptArrayThenScalar` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptArrayThenScalar02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptArrayThenScalar03` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresent` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptPresentArrayMax2` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptScalarThenArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptScalarThenArray02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptScalarThenArray03` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `delimOptTwoArrays` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section16/array_optional_elem/UnparseArrayExpressionConstant.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayExpressionConstant.tdml) (11 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `exprOptAbsentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptArrayThenScalar` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptParsedData_01` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptParsedData_02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptParsedData_03` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptParsedData_04` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptPresent` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptPresentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptScalarThenArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprOptTwoArrays` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `exprReqAbsentArray_01` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section16/array_optional_elem/UnparseArrayFixedOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayFixedOptionalElem.tdml) (8 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `fixedOptAbsentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `fixedOptArrayThenScalar` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `fixedOptPresent` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `fixedOptPresentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `fixedOptScalarThenArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `fixedOptTwoArrays` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `fixedUnparseArrayTooFewElements01` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `fixedUnparseArrayTooManyElements01` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayImplicitOptionalElem.tdml) (15 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `impOptAbsentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptArrayThenScalar` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptArrayThenScalar02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptArrayThenScalar02parse` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptArrayThenScalar03` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptPresent` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptPresentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptPresentArrayMax2` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptScalarThenArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptScalarThenArray02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptScalarThenArray03` | `other` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `impOptTwoArrays` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `scalarThenImpOptArray01` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `scalarThenImpOptArray02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `scalarThenImpOptArray03` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section16/array_optional_elem/UnparseArrayParsedOptionalElem.tdml`](../tests/daffodil/section16/array_optional_elem/UnparseArrayParsedOptionalElem.tdml) (9 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `parsedOptAbsentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptArrayThenScalar` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptArrayThenScalar02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptArrayThenScalar03` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptPresent` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptPresentArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptScalarThenArray` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptScalarThenArray02` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |
| `parsedOptTwoArrays` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section17/calc_value_properties/AA.tdml`](../tests/daffodil/section17/calc_value_properties/AA.tdml) (1 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `AA000` | `schema_compile` | `SchemaDefinition(NonScopingProperty)`: Schema Definition Error: Non-scoping property 'length' is not allowed in dfdl:format |

### [`section17/calc_value_properties/outputValueCalc2.tdml`](../tests/daffodil/section17/calc_value_properties/outputValueCalc2.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `ovc_w_runtime_escape_char` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |
| `ovc_w_runtime_escape_escape_char` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'x' (DFDL 1.0 §10). |

### [`section23/dfdl_expressions/expressions.tdml`](../tests/daffodil/section23/dfdl_expressions/expressions.tdml) (7 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `arrayIndexOutOfBounds_01` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error", "expression evaluation error", "Child element", "password", "does not exist"]) |
| `arrayIndexOutOfBounds_02` | `error_msg_mismatch` | `Parse(ArrayIndexOutOfRange)` vs expected Daffodil RSDE (["Schema Definition Error", "expression evaluation error", "Value -1 is out of range", "with length 1"]) |
| `arrayIndexOutOfBounds_03` | `error_msg_mismatch` | `Parse(ArrayIndexOutOfRange)` vs expected Daffodil RSDE (["Schema Definition Error", "expression evaluation error", "Value 10 is out of range", "with length 1"]) |
| `arrayIndexOutOfBounds_05` | `error_msg_mismatch` | `Parse(MissingNode)` vs expected Daffodil RSDE (["Schema Definition Error", "expression evaluation error", "Child element", "password", "does not exist"]) |
| `array_index_oob_03` | `error_msg_mismatch` | `Parse(ArrayIndexOutOfRange)` vs expected Daffodil RSDE (["Schema Definition Error", "expression evaluation error", "Value 0", "arr", "length 3"]) |
| `array_index_oob_04` | `error_msg_mismatch` | `Parse(ArrayIndexOutOfRange)` vs expected Daffodil RSDE (["Schema Definition Error", "expression evaluation error", "Value 4", "arr", "length 3"]) |
| `array_index_oob_05` | `error_msg_mismatch` | `Parse(ArrayIndexOutOfRange)` vs expected Daffodil RSDE (["Schema Definition Error", "expression evaluation error", "Value -1", "arr", "length 3"]) |

### [`section23/dfdl_functions/Functions.tdml`](../tests/daffodil/section23/dfdl_functions/Functions.tdml) (2 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `valueLength_3` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'str' (DFDL 1.0 §10). |
| `valueLength_unparse_0` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'str' (DFDL 1.0 §10). |

### [`section31/escape_characters/Escapes.tdml`](../tests/daffodil/section31/escape_characters/Escapes.tdml) (30 cases)

| Test Case | Baseline Category | Strict-Mode Failure Diagnostic |
| :--- | :--- | :--- |
| `escape_entry1` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry10` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry11` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry12` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry2` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry2_1` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_10` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_11` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_12` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_13` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_14` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_15` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_16` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element3' (DFDL 1.0 §10). |
| `escape_entry2_17` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element3' (DFDL 1.0 §10). |
| `escape_entry2_18` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element3' (DFDL 1.0 §10). |
| `escape_entry2_2` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_3` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_4` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_5` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_6` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_7` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_8` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry2_9` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element2' (DFDL 1.0 §10). |
| `escape_entry3` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry4` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry5` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry6` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry7` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry8` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
| `escape_entry9` | `schema_compile` | `SchemaDefinition(MissingRequiredProperty)`: Schema Definition Error: Property 'escapeCharacterPolicy' is not defined for element 'element1' (DFDL 1.0 §10). |
