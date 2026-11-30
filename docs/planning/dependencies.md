# Dependencies and reproducible qualification

Status: selected purposes and candidate pins, not a claim of production qualification. No dependency has been installed for this plan. CUR-001 owns resolution and security/license/MSRV review; CUR-006 owns actual encrypted linkage; CUR-004 owns Apple SDK qualification. Exact application resolution lives in the future committed Cargo.lock. Small focused libraries replace commodity implementations, not Currents' financial semantics. No ORM, event framework, web server, second SQLite stack or UI web shell.

## Evidence-backed starting pins

| Package | Starting version / features | Purpose and evidence | Qualification |
|---|---|---|---|
| doubleentry | upstream 0.9.0 commit3c514c97169a98d96f0668e6addfd92e1e8f6f69; SQLite only | Selected audited kernel; MIT OR Apache-2.0; private vendored patch | Preserve native canonical vectors; separate atomic/key-init/multi-op patches, upstream test suite and patch review on every update |
| sqlx / sqlx-core / sqlx-sqlite | exact0.9.0; defaults=false, Tokio and narrow SQLite driver features | Existing compatible transaction stack | CUR-001 verifies exact feature spellings against pinned manifests; no broad all-features PostgreSQL/MySQL compile; CUR-006 proves runtime link |
| libsqlite3-sys | exact0.37.0; macOS bundled-sqlcipher; Linux bundled-sqlcipher-vendored-openssl | SQLCipher 4.10.0/SQLite3.50.4 source-supported build, not yet Currents-qualified | One instance, Apple crypto on Mac; pinned vendored OpenSSL on Linux; sanitize provider override environment, inspect final binaries |
| tokio | 1.53.3; rt-multi-thread,sync,time,macros plus only required SQLx I/O | Observed resolved spike version | Runtime only at service/adapter boundaries; explicit awaited shutdown |
| serde / serde_json | 1.0.229 /1.0.154; derive/std, bounded parser | Observed resolution; wire records | Explicit decimal strings; depth and message limits; JSON alone is not canonical |
| time | 0.3.55; serde,parsing,formatting | Observed; civil dates/instants align kernel | No local-offset ambient reads; original temporal precision separate |
| thiserror | 2.0.21 | Observed typed error stack | No raw private errors across boundary |
| sha2 | 0.11.1; std | Observed; SHA256 domain/evidence commitments | Domain-separated canonical preimages; does not replace native hash algorithm |
| clap | 4.6.7; derive,std | Observed lock, CLI use unproved | CLI only; no key argv options |
| tracing | 0.1.44; std | Observed structured diagnostics | Allowlist fields, no financial payloads; subscriber host-only |
| proptest / tempfile | 1.12.0 /3.27.0; dev only | Observed | Synthetic seeds, tempfile never real-data default |
| reqwest | 0.13.5; defaults=false, explicit rustls and streaming feature set qualified from0.13 docs | Source-supported candidate, acquisition only | Verify feature names rather than copying0.12 recipe; disable redirects across origins, timeout/size/auth redaction tests |

These observed versions are not asserted latest or vulnerability-free. If an advisory or incompatible MSRV blocks one, produce a reviewed update with reason and rerun its qualification suite; never keep a vulnerable pin to preserve this table. A source checksum accompanies the vendored native snapshot. For libsqlite3-sys0.37.0 the source-supported SQLCipher amalgamation SHA256 is de78ef087cbc26e8fe584de05f1790f3e34897db8731e8154dc674d3f2df28cb; reverify it before adoption.

## Selected additional commodity packages

Exact patches are deliberately **unqualified**, selected by the reproducible procedure below, not invented current versions. Initial major families constrain the search. If a family cannot pass the named proof, stop that gate and propose a reviewed replacement rather than silently reimplementing it.

| Selection | Initial family / minimal features | Purpose; tradeoff and owner |
|---|---|---|
| jiff + jiff-tzdb | jiff0.2, bundled tzdb via its documented feature; no OS/system-time implicit lookup | IANA-zone conversions and versioned timezone data. Bridge explicit instants to time, never reinterpret date-only sources. CUR-001 pins actual tzdb release; CUR-025 saves expanded calendar data and original zone rules for exact run reproduction. Test DST ambiguity/nonexistence and historical offset changes. Keeps business recurrence rules in Currents. |
| serde_json_canonicalizer | current stable0.x pinned exactly | RFC8785/JCS encoder, not serde_json ordering. CUR-002 verifies official JCS vectors, UTF16 key order, escaping, forbidden numeric forms, stable bytes and rejects nonfinite values. Financial numbers are strings. Smaller maintenance footprint warrants explicit review of activity/license and external vectors before adoption. |
| num-bigint + num-integer + num-traits | 0.4 /0.1 /0.2; std only | Mature exact widened products, division and rational reduction; bound operand size and convert checked back to i128. `currents_types::rounding` holds half-even and largest remainder; its tests prove ties and negative/overflow behavior. Never arbitrary unbounded deserialization or binary float. |
| uuid | 1; v4,serde,std, randomness from OS-backed getrandom | Stable accepted IDs generated once at service acceptance. CUR-002 freezes test generator input and excludes regeneration during replay; no timestamp UUID as source identity. |
| zeroize + secrecy | 1 /0.10; minimal std/alloc support | Secret ownership/non-Debug wrappers and best-effort clearing. CUR-006/CUR-032 validate diagnostics and lifecycle; no claim to erase swap/crash memory or copied old keys. Cryptographic generation uses OS CSPRNG, not homemade crypto. |
| csv | 1; default parser | Bounded CSV import/export with quoted/newline/BOM and formula-disclosure tests. CUR-012 defines per-profile columns, units and locale, not automatic ambiguous money parsing. Statements/PDF remain inert evidence; CSV/manual baseline does not pretend full PDF extraction exists. |
| cbindgen | qualified current stable exact tool pin | Generate C header from narrow Rust ABI, CUR-034 golden header and Swift layout tests. Not a memory-safety proof. |
| tracing-subscriber | 0.3; fmt,registry, no default environment-driven verbose SQL | Host allowlisted tracing only. CUR-049 tests synthetic canary leaks in normal/error/panic paths. |

Apple APIs are Swift 6, SwiftUI/AppKit, Foundation/XPC, Security/Keychain, LocalAuthentication, and gated FinanceKit. OS crypto and SQLCipher do encryption. iOS QR parsing uses platform camera/QR APIs with explicit permission; no new cryptographic protocol. Add no blanket network permission to domain crates. Test-only Ledger and Beancount are independent subprocess oracles, not shipped runtime libraries; pin both versions/source and disclose their separate licenses.

## Exact-pin qualification procedure (CUR-001 and CUR-004)

1. Record current date, official registry/tag/source URL and license for every runtime/development/build dependency. Resolve the listed starting pins and proposed families in a fresh synthetic workspace. Select newest non-prerelease compatible patch within the chosen family **on that date**, then replace floating recommendations in tools/versions.lock.json with exact version, source commit or verified download SHA256, enabled features, Rust requirement and rationale. Commit the actual Cargo.lock in the implementation task. Registry checksum and signed vendor verification, when supplied, must match.
2. Run cargo metadata/tree for production target-feature combinations, Rust 1.99.0, and candidate MSRV1.94.0. Edition2024/resolver3. `rust-version=1.94` is a promise only after complete production build/test at1.94; otherwise record the exact incompatibility and deliberate reviewed MSRV increase. Never claim resolver fallback proves compatibility.
3. Select a currently vendor-supported stable full Xcode release with Swift 6 supporting deployment target macOS 15.0 and target iOS 18.0 (FinanceKit eligibility/API availability still separately gated), record exact Xcode build/SDK versions and Swift toolchain. Qualify minimum macOS 15 and current OS on actual machines; initial architecture arm64. CLT selection alone does not establish whether Xcode is installed. No system developer-directory changes without authorization.
4. Resolve exact versions/checksums for cargo-deny, cargo-nextest, cargo-llvm-cov, cargo-fuzz, cargo-cyclonedx, git-cliff, Gitleaks, cbindgen and actionlint. Pin every GitHub Action to full commit, with release/tag comment and update process. Use official sources, no copied stale workflow pins. Record chosen runner image identifiers and native compilers/crypto provider. Workflows cannot merge with placeholders or moving latest tags.
5. Execute the focused crate/tool smoke tests, JCS/calendar/numeric golden vectors, license/advisory scans, all-target locked builds and feature graph audit. Record result/version/command/output digest. Gate fails on unresolved vulnerability, license conflict or missing binary checksum unless an explicit owner-reviewed, scoped, expiring exception is permitted; no global suppression. Final app license choice remains a release-owner decision, not inferred from dependencies.
6. Verify cache-free build, then source-vendored `--frozen` offline build. Rebuild unsigned artifacts twice in equivalent controlled environments; report unexplained byte differences honestly. Requalify crypto/kernel updates with full replay, ciphertext, faults, ABI and restore suites. Weekly reviewed update PRs; urgent security changes separate. No unattended releases.

## Public references and useful precedents

- [Pinned kernel source](https://github.com/hupe1980/doubleentry/tree/3c514c97169a98d96f0668e6addfd92e1e8f6f69), [its CI](https://github.com/hupe1980/doubleentry/blob/3c514c97169a98d96f0668e6addfd92e1e8f6f69/.github/workflows/ci.yml): canonical tests, read-only tokens, locked builds; do not copy PostgreSQL/publication scope.
- [SQLx SQLCipher tests](https://github.com/transact-rs/sqlx/blob/75bc0487eb661da811bb7a3c5d158f1bd463fef4/tests/sqlite/sqlcipher.rs), [sys manifest](https://docs.rs/crate/libsqlite3-sys/0.37.0/source/Cargo.toml), [SQLCipher API](https://www.zetetic.net/sqlcipher/sqlcipher-api/).
- [Jiff](https://github.com/BurntSushi/jiff), [JCS specification](https://www.rfc-editor.org/rfc/rfc8785), [canonicalizer](https://crates.io/crates/serde_json_canonicalizer), [num-bigint](https://github.com/rust-num/num-bigint), [uuid](https://github.com/uuid-rs/uuid), [secrecy](https://github.com/iqlusioninc/crates/tree/main/secrecy), [csv](https://github.com/BurntSushi/rust-csv), [cbindgen](https://github.com/mozilla/cbindgen).
- [Helix CI](https://github.com/helix-editor/helix/blob/ba40e547426b0f9896c8bdc699a4ab11f2b37dbc/.github/workflows/build.yml): separate MSRV/docs; [Automerge Swift](https://github.com/automerge/automerge-swift/blob/658cb91e914cabca4cba75557ed35a7de6ad1bfc/.github/workflows/ci.yaml): Rust/native build precedent, not CRDT adoption or automatic Swift 6 compatibility.
- [uv release config](https://github.com/astral-sh/uv/blob/3e2f08f8e75624ec942f864cd56b816885b80b7c/dist-workspace.toml): provenance without copying multi-registry complexity; [Zed bundle script](https://github.com/zed-industries/zed/blob/22580c6e6970de1aebf653a012765025fe8bf0f7/script/bundle-mac): explicit nested signing/Xcode inputs.
- [cargo-deny](https://github.com/EmbarkStudios/cargo-deny), [Gitleaks](https://github.com/gitleaks/gitleaks), [CycloneDX](https://github.com/CycloneDX/cyclonedx-rust-cargo), [git-cliff](https://github.com/orhun/git-cliff), [GitHub attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations).
- [FinanceKit](https://developer.apple.com/financekit/), [framework](https://developer.apple.com/documentation/FinanceKit), [Apple notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution).

## CUR-001 source refresh, 2026-11-09 (under qualification)

The implementation candidate retains SQLx0.9.0 and the sys0.37 Rust interface,
but replaces its native build input with unmodified official SQLCipher4.20.0 /
SQLite3.54.1 from exact sqlcipher-src420.0.0. The historical 4.10.0 amalgamation
above retains the defect covered by RUSTSEC-2026-0459. This source-only refresh
uses the existing Apple CommonCrypto and Linux vendored-OpenSSL composition;
no crypto implementation or private transaction seam is changed. Exact source
checksums, provenance, runtime smoke tests and remaining qualification are in
[the implementation dependency record](../dependencies.md). The old checksum is
historical evidence, not the current build input. This does not qualify CUR-006
key initialization, ciphertext behavior or runtime recovery.
