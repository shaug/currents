# Bounded synthetic import profiles

CUR012 implements C07 evidence capture and pure publication planning. It does not
connect accounts, fetch resources, recognize purchases, select provider revisions,
write SQL, or enable a production client. All examples are synthetic.

## Explicit formats and versions

`ParserProfile` selects parser version `1` or `2`, an exact unit definition,
and one format. Unknown versions fail visibly. Version 2 is a
separately retained parser product using the same currently supported grammar.
`ImportContext` supplies the accepted receipt, source, capture instant, coverage
and row/product/facet IDs. Capture and receipt times are separate explicit inputs. No parser or replay code generates IDs or samples time.
Only the synthetic source contract is enabled; live file formats require inventory
and their own reviewed profile.

- `SyntheticCsv`: UTF-8 with the exact header
  `original_id,amount,unit,effective,description`. RFC-style quoted fields are
  supported, but malformed/unclosed quotes, inconsistent column counts and text
  after a closing quote are rejected. Every cell is an explicit known string.
- `SyntheticManual`: a bounded JSON array of objects with exactly `original_id`,
  `amount`, `unit`, `effective`, and `description`. All except `unit` use the
  existing explicit SourceValue states. Absent, Missing, Unknown, Null, Deleted,
  and Known are preserved. Unknown fields and excessive nesting are rejected.
- `SyntheticHoldings`: one bounded JSON holdings snapshot, parsed by
  `FileParser::parse_holdings` (see [holdings snapshots](#holdings-snapshots)).
- `SyntheticRates`: one bounded JSON array of dated FX rates, parsed by
  `FileParser::parse_rates` (see [FX rates](#fx-rates)).
- `InertText`: UTF-8 text retained as an attachment without observations or parsed
  money. It exposes bytes, not an executable viewer, URL loader or local path.
  Markup, remote resource URLs, archives, executable headers and binary payloads
  are rejected. PDFs/OCR and live statement grammars remain unsupported.

Numbers use an optional minus sign, decimal digits and optional dot fraction.
Thousands separators, exponents, mixed decimal locales and precision beyond the
selected unit are rejected, never rounded. Dates are strict Gregorian YYYY-MM-DD;
unknown date states stay unknown. No date becomes a fabricated midnight.

## Staged files

A client that stages a file over the wire (C03) names its profile and context
in `StagedImportV1`. `ImportProfileV1` names a format and its parser version
and units by ID: `SyntheticCsv`, `SyntheticManual` and `InertText` name a
parser version and one unit, `SyntheticHoldings` names the currency and each
declared security by identifier and security ID, and `SyntheticRates` names
the currencies. Holdings and rates use parser version `1`. `QueryImportFormats`
lists each format, its parser versions and the kind of values its profile
holds (C09). `ImportContextV1`
gives the source, the capture instant and the coverage. The owner builds
`ParserProfile`, `HoldingsProfile` or `RatesProfile` and `ImportContext` from
them: it resolves each unit from the dataset's catalog and each security's
unit from its declaration, sets the receipt time, counts the file's rows as
the profile's parser reads them, and allocates the receipt's record IDs. The client never
supplies a receipt time or a record ID for a staged import.

## Holdings snapshots

A `SyntheticHoldings` file is one JSON object with exactly these fields:

- `as_of`: the snapshot's day, strict YYYY-MM-DD.
- `scope`: the local account IDs the snapshot covers, at least one, none
  repeated. A live profile needs its own reviewed mapping from provider
  accounts.
- `completeness`: `Complete`, `Partial` or `Unknown`. A missing or other value
  is refused.
- `market_value`: optional total market value for the scope.
- `positions`: objects with exactly `source`, `identifier`, optional `symbol`,
  `quantity` and optional `market_value`.
- `prices`: objects with exactly `source`, `identifier`, `venue`,
  `price`, `currency`, `observed` (strict YYYY-MM-DD), `precision` (decimal
  places, at most 18) and `basis` (the security's quantity basis, from 1).

`HoldingsProfile` supplies parser version `1`, the currency for market
values, each declared security's identifier and unit, and the snapshot
record's ID. A position whose identifier the profile names gets a `Holding`
facet with its quantity in that security's unit; a quantity beyond the unit's
exponent is refused. Any other position keeps its observation with an
`Unknown` facet amount, and the snapshot lists it as unmapped. The symbol is
retained and never matched. A file that names one identifier twice is
refused. The batch's snapshot draft has no absences; publication derives them
from the dataset's positions.

Each price follows the positions and becomes one `Valuation` observation whose
facet states the price. Its `currency` must be the profile's currency, so a
price in a security unit is refused, and a missing `basis` is refused. A price
with more decimal places than its own `precision` is refused, never rounded;
the precision may exceed the currency's exponent. The price names the security
its identifier names, or none.

## FX rates

A `SyntheticRates` file is one JSON array of rate rows, each with exactly
these fields:

- `base`: the code of the priced currency.
- `quote`: the code of the currency that states the rate.
- `rate`: the price of one `base` unit in `quote`.
- `observed`: the day the venue observed the rate, strict YYYY-MM-DD.
- `venue`: the source that quoted it.
- `precision`: the decimal places the venue quotes, at most 18.

`RatesProfile` supplies parser version `1`, the currency units a row may
name, by native code, and the rates record's ID. Each row becomes one
`Valuation` observation whose facet states the rate as an amount in the quote
currency. The parser refuses an empty file, a profile unit that is not a
currency, a code missing from the profile, a row whose base equals its quote,
a rate that is not positive, a rate with more decimal places than its own
precision (never rounded), a precision beyond 18, and one pair observed twice
on one day. The capture metadata names the profile's first currency as its
unit, since it holds one unit; each rate names its own.

## Limits and completion

Files are at most 100 MiB and exposed in chunks no larger than 1 MiB. Manual JSON,
individual normalized rows and serialized evidence records are at most 1 MiB.
The storage contract still caps observations at 10,000 and total commit items at
20,000. This profile rejects more than 9,998 rows, reserving room for a receipt,
frozen no-effect manifest and command decision. Oversize input returns an error
without a success receipt, partial commit or advanced cursor. It does not silently
truncate. Larger sources require a future explicitly linked incomplete-batch
contract, not an increased limit.

A complete receipt means the selected file was fully processed. It does not make
unknown account/time coverage complete. Explicit supplied coverage is retained.
The synthetic profile has no provider cursor; its cursor remains Absent.

## Immutable evidence and adoption

Every receipt names exactly one capture metadata content blob using media type
`application/vnd.currents.capture-metadata.v1+json`. Its required fields are
receipt_id, source_identity, original_capture_time, file_digest,
sanitizer_version, profile_id, parser_version and unit. Unknown fields, missing
metadata, mismatched identity/profile/time, invalid
lengths and digests fail before publication. The metadata is encrypted and retained
through the existing content store, for both structured sources and zero-product
attachments. Capture time is supplied provenance, never file modification time or
reparse time. Receipt time remains the separate ImportReceipt.received_time.

The exact file and lossless normalized row representations are retained by digest.
Row order and original identifiers are preserved, including file/row identities
when no stable provider ID exists. A later file does not establish provider
revision order. An observation version's `revision` and `tombstone_of` are not
inferred from receipt time. Similar observations from different files are
returned as review candidates, never silently merged or recognized.

`AddressedParseProductV1` adds an explicit accepted `ParseProductId` and
the balance facets' kinds around `ParseProductV1`. Its authoritative record kind is
`AddressedParseProduct`. Its ID cannot alias its source or facet identity. It is an
explicit reference role in decisions and interpretation evidence. Storage validates
same/prior-prefix closure, including source observation and facet relationships.
Reparse appends a new addressed product, retaining the original source,
facet lineage and all previous adoption references. Publication, storage and
replay refuse an unsupported wrapper version through
`AddressedParseProductV1::validate`.

## Publication and privacy

`FileParser::parse` returns a capture batch. `ValidatedEvidenceBatchV1::new`
checks bounds, content digests, source/receipt bindings and product references.
The host stages its exposed contents through the existing encrypted store, then
appends the `EvidenceEngine::publish` plan atomically through the existing command
lifecycle. The plan has `AccountingIntent::NoEffect`; acquisition and domain have
no storage or native accounting writer dependencies. `EvidenceEngine::publish`
also publishes a holdings batch with its snapshot and a rates batch with its
rates record.

Unexpected secret markers fail before any capture batch is returned. No raw error
or input body appears in errors. Rejected input is quarantined from authoritative
history by rejection; no plaintext quarantine file is created. This conservative
synthetic allowlist is not a claim that a general secret scanner can prove arbitrary
live files safe. Production transport envelopes, credentials, PDF viewing and
provider precedence remain disabled and separately owned.

## Verification

Run `cargo test --locked -p currents-acquisition --test file_import` and
`cargo xtask ticket CUR-012`. The suite uses only synthetic inputs and the existing
encrypted store, and awaits shutdown explicitly. Acceptance requires actual
current/MSRV platform runs, the affected predecessor regressions and repository
quality/privacy/docs gates; this document is not a passed-test claim.
