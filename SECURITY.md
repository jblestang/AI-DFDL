# Security Policy

## Supported Versions

| Version | Supported |
|---|---|
| `0.1.x` (pre-release) | Yes (best effort during pre-audit hardening) |

## Reporting a Vulnerability

Please do **not** open a public issue for security vulnerabilities, including:

- Denial-of-service / algorithmic complexity bypasses in XML, regex, schema compilation, or parsing
- Out-of-bounds memory access or panics on untrusted binary or schema input
- Resource-limit bypasses that silently alter parsing or unparsing semantics
- Sandbox or `disallow_extensions` bypasses

Instead, report vulnerabilities privately via **GitHub Security Advisories** (or the maintainers' designated private security channel) with:

1. A minimal general-purpose schema and/or binary payload reproducing the issue.
2. Expected vs. actual behavior and error classification.
3. Affected commit SHA and Cargo feature flags (`std` vs. `--no-default-features`).

Maintainers aim to acknowledge reports within 5 business days and provide a remediation timeline based on severity.

## Operational Limits

All resource bounds (attribute counts, schema byte totals, regex step budgets, pattern lookahead windows, nesting depth, backtracking budgets, and CLI file size caps) are documented in [OPERATIONAL_LIMITS.md](OPERATIONAL_LIMITS.md). Hitting a configured limit is required to fail explicitly with `ImplementationLimit` rather than silently altering semantic output.

## Supply-Chain Verification

Run the repository supply-chain checks before releases and external audits:

```bash
cargo deny check
cargo vet --locked
cargo audit --deny warnings
cargo audit --deny warnings --file fuzz/Cargo.lock
```

See [DEPENDENCY_AUDIT.md](DEPENDENCY_AUDIT.md) and [PANIC_SAFETY.md](PANIC_SAFETY.md) for current third-party audit coverage and first-party panic-safety guarantees.
