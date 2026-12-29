# `indexLimit` (`section23/dfdl_expressions/expressions.tdml`)

| Field | Value |
| :--- | :--- |
| TDML Test | `indexLimit` |
| Bucket | `standard-non-compliance/` |
| Suite | [`crates/dfdl-tests/tests/daffodil/section23/dfdl_expressions/expressions.tdml`](../../tests/daffodil/section23/dfdl_expressions/expressions.tdml#L3604-L3621) (lines 3604–3621) |
| Schema | Missing: `csv_mod_hidden.dfdl.xsd` (not present in upstream snapshot) |
| Classification | `MissingFixture` (Schema or data file missing from upstream repository) |
| AI-DFDL Registry | [`upstream_defects.rs:L330-L338`](../../src/tdml/upstream_defects.rs#L330-L338) |
| Verified Substring | `Schema file 'csv_mod_hidden.dfdl.xsd' was not found` |

## Upstream TDML Excerpt

### Missing schema (`csv_mod_hidden.dfdl.xsd`)

```text
Schema file 'csv_mod_hidden.dfdl.xsd' was not found in the vendored upstream TDML tree.
```

### Test case (lines 3604–3621)

```xml
  <tdml:parserTestCase name="indexLimit" model="csv_mod_hidden.dfdl.xsd" root="file"
    description="Section 23 - Uses of Expression Language - DFDL-23-003R">
    <tdml:document>
      <tdml:documentPart type="file">csv_1.6m</tdml:documentPart>
    </tdml:document>
    <tdml:infoset>
      <tdml:dfdlInfoset>
        <file>
          <header>
            <title>last</title>
            <title>first</title>
            <title>sigil</title>
          </header>
          <scoop>lannister</scoop>
        </file>
      </tdml:dfdlInfoset>
    </tdml:infoset>
  </tdml:parserTestCase>
```

## 1. Our Understanding of the Standard

Large-file indexing test targeting a 1.6 MB CSV fixture (`expressions.tdml:3604`).

| Referenced Asset | Present in Repo? |
| :--- | :--- |
| `csv_mod_hidden.dfdl.xsd` | **Missing** |
| `csv_1.6m` (1.6 MB CSV data) | **Missing** |

## 2. What Our Implementation Does Today

Schema loading fails cleanly on the missing schema file.

| Step | Action | Result |
| :--- | :--- | :--- |
| 1 | Resolve `model="csv_mod_hidden.dfdl.xsd"` | `Schema file 'csv_mod_hidden.dfdl.xsd' was not found` |

The TDML runner ([`upstream_defects.rs:L330-L338`](../../src/tdml/upstream_defects.rs#L330-L338)) strictly checks suite suffix `section23/dfdl_expressions/expressions.tdml` and exact diagnostic substring `Schema file 'csv_mod_hidden.dfdl.xsd' was not found` so no unrelated regression can hide behind this `xfailed` entry.

## 3. Why We Believe the Test Is Incorrect (or Not Applicable)

| Asset | Status |
| :--- | :--- |
| Model & data fixture | Omitted from the upstream TDML repository snapshot |

Restore both external assets to execute this benchmark test.

**Verdict:** Missing external fixture in upstream repository.
