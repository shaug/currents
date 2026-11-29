# Currents

A personal, local-first financial system: a trustworthy present, a durable record, and explainable forecasts.

The shared financial engine is independent of its clients. Institutional access is read-only, and local ledger changes are validated and auditable.

## Principles

The [constitution](docs/constitution.md) governs every design. Four of its principles shape the code most:

- Evidence is preserved, and corrections keep the decisions they replace.
- The journal is double-entry and can be rebuilt from recorded decisions.
- Forecasts stay separate from facts, and unknown values are never treated as zero.
- Every client reaches the same financial rules through defined interfaces.

## Crates

| Crate | Role |
| --- | --- |
| `currents-types` | Versioned, platform-independent values; no I/O. |
| `currents-protocol` | Bounded v1 JSON and canonical command preimages. |
| `currents-cipher` | Shared SQLCipher initialization. |
| `currents-transfer` | Encrypted transfer archives. |
| `currents-domain` | Financial rules and derived facts. |
| `currents-accounting` | Private accounting boundary over `doubleentry`. |
| `currents-storage` | Encrypted SQLite ledger, ordered history and audit. |
| `currents-service` | Command admission, planning, commit and replay. |
| `currents-planning` | Portable calendar and commitment planning. |
| `currents-acquisition` | Bounded synthetic evidence acquisition. |
| `currents-verify` | Offline verifier for synthetic fixtures. |
| `currents-ffi` | Swift bridge. |
| `currents-cli` | Command-line client. |
| `currents-mcp` | MCP server. |

## Build and check

Install the toolchain that `rust-toolchain.toml` names, then follow [CONTRIBUTING.md](CONTRIBUTING.md) to install the CI tools and set `CURRENTS_TOOLS_BIN` and `CURRENTS_MSRV_BIN`. Build and test with `cargo build --workspace` and `cargo test --workspace`. Run these gates:

- `cargo xtask check quality`
- `cargo xtask check core`
- `cargo xtask check msrv`
- `cargo xtask check docs`
- `cargo xtask check privacy`

[AGENTS.md](AGENTS.md) says which gates cover which changes.

## Documents

- [Architectural constitution](docs/constitution.md): the governing principles.
- [Technical design](docs/technical-design.md): the authoritative architecture and the financial, storage, security and client contracts.
- [Engineering guide](docs/engineering-guide.md): how work moves from ticket to merge.
- [Source package](docs/planning/README.md): reviewed requirement definitions and acceptance content.
- [Review record](docs/review-record.md): review findings and final artifact hashes.
- [Historical preliminary design](docs/preliminary-technical-design.md): superseded proposal.
- [Constitution provenance](docs/constitution-provenance.md): source identity and preservation check.

The design pairs a client-independent Rust engine with a native SwiftUI/AppKit Mac client.

## Public development, private state

The intended code and design can be public. Actual financial data, credentials, exports, backups, and user-derived interpretations must stay outside the repository. Public tests and demonstrations must use synthetic fixtures. Ignore rules are a backstop, not a data-security boundary.

## Documentation checks

Before changing the constitution, identify the deliberate amendment and preserve its source history. Review every design against the invariants and scenario acceptance checks. The [source package checks](docs/planning/README.md#contents-and-regeneration) cover generation, validation and tooling tests.
