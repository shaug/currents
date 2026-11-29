# Currents

A personal, local-first financial system: a trustworthy present, a durable record, and explainable forecasts.

The shared financial engine is independent of its clients. The primary client will be a native macOS application. Institutional access is read-only; local ledger changes are validated and auditable.

## Project state

The Rust engine is partly built, and clients and command routing are still to come. The workspace holds 14 crates and the `xtask` build tool; the Swift client under `native/` is not a finished app. Everything runs on synthetic data. The repository has no live provider access and no release.

What the code does today:

- Types, a bounded v1 JSON protocol and canonical command preimages.
- Domain rules for investments, loans, FX, recognition, reconciliation, corrections and organization.
- An accounting adapter over a `doubleentry` revision locked in `Cargo.toml`.
- Encrypted SQLite storage with ordered history, audit and rebuild.
- A service that admits, plans and replays commands.
- Portable planning and synthetic evidence acquisition.
- An offline verifier for synthetic fixtures.

What does not exist yet: production command routing, the CLI (`currents-cli`), the MCP server (`currents-mcp`), the FFI layer (`currents-ffi`) and the transfer archive writer. SQLCipher and the unified Rust/Swift path are still qualification gates. The [live issue tracker](https://github.com/shaug/currents/issues) owns current work state.

## Crates

| Crate | Role |
| --- | --- |
| `currents-types` | Versioned, platform-independent values; no I/O. |
| `currents-protocol` | Bounded v1 JSON and canonical command preimages. |
| `currents-cipher` | Shared SQLCipher initialization. |
| `currents-transfer` | Encrypted transfer archives (stub). |
| `currents-domain` | Financial rules and derived facts. |
| `currents-accounting` | Private accounting boundary over `doubleentry`. |
| `currents-storage` | Encrypted SQLite ledger, ordered history and audit. |
| `currents-service` | Command admission, planning, commit and replay. |
| `currents-planning` | Portable calendar and commitment planning. |
| `currents-acquisition` | Bounded synthetic evidence acquisition. |
| `currents-verify` | Offline verifier for synthetic fixtures. |
| `currents-ffi` | Swift bridge (stub). |
| `currents-cli` | Command-line client (stub). |
| `currents-mcp` | MCP server (stub). |

## Build and check

Install the toolchain named in `rust-toolchain.toml` (Rust 1.99.0) and the candidate MSRV 1.94.0, then follow [CONTRIBUTING.md](CONTRIBUTING.md) to install the CI tools and set `CURRENTS_TOOLS_BIN` and `CURRENTS_MSRV_BIN`. Build and test with `cargo build --workspace` and `cargo test --workspace`. Run these gates:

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
- [Review record](docs/review-record.md): review findings and remaining qualification gates.
- [Historical preliminary design](docs/preliminary-technical-design.md): superseded proposal.
- [Constitution provenance](docs/constitution-provenance.md): source identity and preservation check.

The design is a client-independent Rust engine with a native SwiftUI/AppKit Mac client. Institutional access is read-only, and local ledger changes are validated and auditable.

## Public development, private state

The intended code and design can be public. Actual financial data, credentials, exports, backups, and user-derived interpretations must stay outside the repository. Public tests and demonstrations must use synthetic fixtures. Ignore rules are a backstop, not a data-security boundary.

## Documentation checks

Before changing the constitution, identify the deliberate amendment and preserve its source history. Review every design against the invariants and scenario acceptance checks. The [source package checks](docs/planning/README.md#contents-and-regeneration) cover generation, validation and tooling tests.
