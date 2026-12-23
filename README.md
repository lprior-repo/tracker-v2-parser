# Track scrapper v2

A Rust CLI for collecting published athletics data into PostgreSQL and exporting
observed, comparable results to XLSX. PostgreSQL stores business facts and atomic
effect receipts; native Restate orchestrates production acquisition, imports and
verified single-sheet exports. The integration adapts the reference
`athletic-rust-pipeline` attempt/receipt patterns to PostgreSQL.

See [native Restate setup and recovery](docs/restate-native.md) for the durable
entry point, restart semantics, fixed workbook delivery and native recovery test.

## Prerequisites

- PostgreSQL 18, kept on the current 18.x minor release, and a database URL with
  migration permission for scraping/imports. The November 22, 2026 qualification
  uses PostgreSQL 18.7 (`server_version_num = 180007`); verify the running server
  with `SHOW server_version` rather than relying on the client executable version.
  Export requires SELECT access to a compatible schema and `_sqlx_migrations`;
  it does not apply migrations or repair the database.
- The Rust toolchain pinned in `rust-toolchain.toml`.
- Native Restate server/CLI 1.8.1 for durable production workflows; the application
  pins Rust SDK 0.13.0. Docker is not needed for the native deployment.
- Moon 2.2.4 for the project tasks.
- For integration tests, `TEST_DATABASE_URL` pointing to a disposable PostgreSQL
  database where the test user may create and drop schemas.
- Chromium or Chrome installed and discoverable on `PATH`. Chromiumoxide launches
  locally owned Chromium and an isolated acquisition context. Documents execute
  their JavaScript; certificate verification remains enabled. External
  `driver_url` endpoints are rejected because their network and cleanup ownership
  cannot be established. Other browser contexts are not used.
  Fixture provenance records representative third-party markup and sanitization.

## Configuration and commands

Edit `config.toml` to select states, graduation years, source transports, request
limits, and export settings. Set `DATABASE_URL` to a PostgreSQL URL, or supply
`--database-url` on the command line. The CLI also loads a local `.env` file if
one exists; keep credentials out of version control.

Production uses `durable serve`, a registered native endpoint and `durable crawl`:

```sh
track-scrapper-v2 durable serve --bind 127.0.0.1:9085 --artifacts /absolute/private/artifacts
restate deployments register http://127.0.0.1:9085 --yes
track-scrapper-v2 durable crawl --config config.toml --generation unique-statewide-run
track-scrapper-v2 durable export --config config.toml --operation-id unique-export
```

The CLI exposes only durable commands. Keep one production acquisition owner;
fixture replay and imports also run as recorded Restate operations.

```sh
cargo run -- durable --help
cargo run -- durable operation --help
```
The checked-in configuration targets Michigan, Minnesota, Iowa, Illinois, and
Colorado for graduation year 2028. Discovery uses competition season 2026,
independently of graduation year. The starter budget is 1,000 pages with
MileSplit enabled. Enable Athletic.net only when ordinary public access is available.
Changing states restricts resumed checkpoint acquisition and unfinished-work
reporting without deleting or resetting saved data from other states. Unknown
checkpoint scope is not permission to start an unrelated national crawl.
Provider-wide access stops still require human review.
For MileSplit HTTP public results with school-contact collection disabled,
`continue_on_state_access_stop = true` under `[acquisition]` skips states whose
state-specific HTTPS site returned a recorded access denial. The denied host
and checkpoint stay blocked and appear in the crawl report with the HTTP status.
Acquisition continues for eligible states in the same request. A shared or
unconfirmed source stop still requires review. The workbook's Review sheet
retains the original blocked checkpoint when it falls within the export scope.
If a batch export ends in a terminal error under this policy, the crawl report
records the export error and eligible work can continue.
Graduation-year filtering skips athlete-profile checkpoints already known to
belong to another cohort without changing their saved status or attempts.
Profiles with unknown graduation years remain eligible for discovery.

On November 30, 2026, the operator reported that MileSplit granted permission to
collect Class of 2028 results. The approved access method and any conditions of
the grant have yet to be documented.

The worker recorded HTTP 403 access denials for Colorado, Illinois, Iowa,
Michigan, Minnesota, and Wisconsin. Treat those records as access stops and use
the access method or results export that MileSplit provides for the campaign.

Scraping uses bounded attempts and checkpoints; access challenges require human
handling. MileSplit requests matching the observed robots exclusions
(`/rankings`, `/virtual-meets`, `/api/`, and `/contact`) stop before acquisition,
including redirect and browser subresource routes. The restriction is applied
conservatively across MileSplit subdomains; encoded or ambiguous path forms
cannot bypass it. The evidence is the `User-agent: *` section of
`https://www.milesplit.com/robots.txt`, reviewed on 2026-10-28. This narrow denial
guard is not a complete robots interpreter, a freshness check, or permission to
crawl other paths or origins. Host-specific policy review and existing access
stops remain binding. Parser-discovered API targets remain evidence/checkpoints;
they are not silently discarded or acquired despite the restriction.
 Export reads one repeatable-read, read-only snapshot without scraping
or migrating. It stages and reopens new XLSX files before non-overwriting
publication. A completion manifest is published last, listing every part, byte
length and SHA-256. An absent manifest or mismatched part is not a completed set.
The collecting `write_spreadsheets` and `write_spreadsheets_with_issues` APIs
also publish a manifest for empty, single-part and split exports. Their returned
paths contain only workbooks; the manifest is beside the requested output with
the extension `manifest.json`.

`Database::athlete_records` and `athlete_records_for` use the same bounded
collector as `export_snapshot`, returning only its athlete records. Collection
limits include coverage issues even though these two convenience APIs discard
them: at most 10,000 combined rows and 32 MiB of serialized content, plus the
snapshot's per-athlete/component limits. Exceeding a limit returns
`ExportLimitExceeded`, never a partial result. Use `begin_export_snapshot` for
bounded batches or `write_export` for larger exports. These reads use a
read-only transaction without migrations; use `connect_for_export` to connect
without migrating the existing schema.

Ordinary rollback atomically claims this invocation's visible entries before
checking ownership. Concurrent replacements are restored without overwriting a
newer destination; if restoration conflicts, the unrelated entry is retained at
the recovery path reported by the error. Abrupt process death can leave
unmanifested partial files, which are not automatically deleted. Choose a new
output name rather than overwriting another file.

The checked-in configuration selects `layout = "single_sheet"` under `[export]`.
This writes exactly one workbook with an `Athletes` worksheet across database
batches: school/address, published track/XC coach names and emails, profile links,
and every captured source-published PR. PR columns retain the published sport, event, competition level and provider;
all-level and middle-school marks remain visible with their own labels. Raw event
labels and marks remain visible even when numeric normalization is unsupported.
Repeated claims within a column are sorted deterministically and all retained.
Public all-season headline PRs retain their published attribution. Ordinary
results also provide event bests within compatible timing, wind, event and course
contexts; they do not compete across levels or incompatible contexts. The athlete
cohort/state settings still apply; this layout includes only confirmed selected
graduation years. School addresses require a published street address and retain
postal order. Raw JSON and overflow sheets are omitted.

Set `review_sheet = true` under `[export]` to add exactly one second `Review`
worksheet. The default is `false`, which preserves the one-sheet workbook. Review
contains scoped failed/blocked checkpoints, exact source IDs, bounded diagnostics,
durable retry state/time, and investigation guidance. It also flags selected-cohort
athletes with no saved results or public PR rows whose retained progression
section explicitly shows a subscription prompt. These entries retain the
successful capture status and point to alternate public results; they do not
invent marks or authorize retrying restricted sections. Disabled providers' existing
failures and unscoped discovery roots remain visible. Saved access stops require
human handling; the sheet never authorizes bypassing restrictions. Review permits
at most 100,000 rows and 64 MiB of serialized diagnostics, read in 1,000-row
snapshot batches. Both tabs are
frozen together and verified cell by cell before publication. Compact prepared
cells are retained across batches; raw profile JSON and result records are
discarded after each batch. The total athlete count must fit `rows_per_file` and
Excel's row capacity. Prepared rows stream through a private, automatically
removed disk spool limited to 8 GiB, with 8 MiB per row and 128 MiB per incoming
batch in memory. Frozen export aggregates and final workbook artifacts also allow
8 GiB; hashing, verification and delivery stream files. Individual JSON/input
artifacts retain their 64 MiB memory limit. XLSX containers enable ZIP64 for large
worksheet members. Headers remain sorted across all chunks; workbook writing and
full-cell verification stream rows without loading the complete sheet into memory.
Exceeding a row, byte, cell or column capacity fails explicitly without publishing
a complete export or adding overflow tabs. Empty issue-only batches do not create
extra empty files.

Durable single-sheet exports project workbook fields inside the read-only database
snapshot before transferring each athlete. The original complete-record byte,
component and observation guards still apply. Full canonical snapshot APIs retain
all original data. New frozen exports combine small projected record batches up to
1,000 athletes and 8 MiB before preparing a chunk; larger individual projections
retain the existing artifact limit. Already frozen manifests and chunks replay
unchanged. `qualify_export_transfer` compares ordered projected record hashes and
database transfer bytes against the original Rust projection in one repeatable-read
snapshot; this benchmark makes no source HTTP requests.

Acquisition Review first selects failed, blocked and source-availability checkpoint
IDs before loading their school/profile details. Availability lookup uses the
existing profile index while retaining the base-profile URL restriction, earliest
checkpoint per athlete, state/year scope and original page-ID cursor.

The library's `layout = "detailed"` selects the diagnostic export described below.
Durable CLI exports require `single_sheet`.
The main sheet has one row per selected canonical athlete ID. Only explicitly
published high-school observations compete for PRs. All-level, middle-school,
college, unknown-level and unconfirmed prior-revision observations remain in
`Observations` and `Issues`, but cannot win. Graduation year, grade and school
membership never manufacture HS eligibility. Indoor, outdoor, XC, timing, wind,
implement and competition-category distinctions remain separate.

Current source-profile school claims supply the main school's address and
contacts; historical represented schools stay attached to results. Unknown
current affiliation remains blank and flagged. Unknown cohorts or school states
remain visible review candidates, not accepted scope membership; known
out-of-scope records remain excluded.
State selection trims surrounding Unicode whitespace and ignores ASCII case
through both database selection and workbook writing.

Main rows use at most 5,455 stable PR keys; further keys and overlong comparison
keys remain in `PR_overflow`. Review summaries are limited to 1,024 UTF-16 units
with explicit continuation notices. Complete issues use continuation rows and
coverage issues occur once across the completed workbook set. Other oversized
cells use `Cell_details`. Worksheets split before Excel row, column, cell or
hyperlink limits. `Observations` is always present, independently of the optional
per-athlete worksheets.

Published coach names appear in `coach_names`, independently of `coach_emails`.
A named track/XC coach remains visible when no mailbox is published; an
unambiguously associated mailbox may remain without a published name. Missing
coach names or mailboxes are explicit review issues even when another coach has
that fact. Missing emails stay blank, never guessed or inferred from names.
District-wide or otherwise unconfirmed school associations and unknown current
tenure remain explicit contact review notes, not accepted affiliations. Replaying
a contacts page retains earlier claims but flags those not confirmed by the new
parse; unchanged current claims keep their identity and clear that earlier-claim
flag. Names and old mailboxes remain visible with their warnings rather than
being silently discarded or presented as verified current contacts. Replaying a
completed contact capture does not consume another automatic attempt, and an
existing access stop for that contact authority still prevents replay.

Public coaching tables can establish row-local claims through explicit sport,
coach and email headers, or an unambiguous labeled coaching section. Hidden,
merged, student and unrelated-sport rows do not establish coaching claims.
Conflicting visible and linked mailboxes remain unresolved. Cross-country skiing
is excluded unless the published role also explicitly establishes a running duty.
The original school-affiliation and appointment-tenure review rules still apply.


MileSplit profiles retain public sport/competition-level PRs, visible career
results, biography/identity sections, JSON-LD, progression values, links and media
metadata. `Profile_details` contains sanitized public JSON in ordered chunks and
one supporting source URL per profile, without multiplying athlete rows.
Conflicting schema/progression category claims are retained and flagged on the
first parse. Masked cells and subscription examples never become performances.
Only explicit provenance-link columns become hyperlinks; JSON remains literal.

An explicit user-reviewed same-person decision can link two existing profiles
from one provider. Their source IDs and original observed names remain separate
source facts; the canonical `Athlete ID` supplies one spreadsheet row. For example:

```json
{
  "schema_revision": 1,
  "canonical_athlete_id": 1250,
  "preferred_name": "Truman Lefevre",
  "accepted_names": ["Truman LeFerve", "Truman Lefevre"],
  "reviewed_by": "user",
  "reason": "Truman LeFerve / Truman Lefevre: that is same person",
  "profiles": [
    {"source": "milesplit", "source_id": "14441466", "expected_athlete_id": 1250},
    {"source": "milesplit", "source_id": "17866032", "expected_athlete_id": 1251}
  ]
}
```

Use the IDs from the target database. Stage the reviewed file with the library's
`durable::operations::stage_input` helper under the worker's artifact root, then
save an `OperationRequest` as `reviewed-identity-operation.json`:

```json
{
  "operation_id": "reviewed-identity-1",
  "spec": {
    "kind": "reviewed_identity",
    "manifest": {
      "path": "/absolute/private/artifacts/inputs/ACTUAL_SHA256.input",
      "sha256": "ACTUAL_SHA256",
      "bytes": 1234
    }
  }
}
```

Replace the descriptor with the helper's exact path, SHA-256 and byte length.
The path must be inside the artifact root used by the registered worker.

```sh
track-scrapper-v2 durable operation --request reviewed-identity-operation.json
```

This offline action requires the crawler's acquisition lock, so run it between
batches. It validates the digest, both existing profile URLs/IDs, expected owners,
explicit names and retained school/state/gender/cohort compatibility, then commits
one transaction. The smallest expected canonical ID survives; both source-profile
rows, URLs and all result rows/keys remain intact. Protected profile metadata
records the original identities, retired canonical ID, human reason and manifest
hash. Reapplying the same manifest is idempotent. Checkpoints, attempt counters and
access stops are not edited. The digest verifies file integrity, not reviewer
authentication; only supply a decision the user actually confirmed.

Only the two reviewed profiles and explicitly accepted names receive this
permission. It does not extend to a third profile or to similar names. Existing
source contradictions remain audited and `needs_review` stays set. Later hard
fact conflicts on the approved person are flagged without discarding the user's
identity decision or preferred name; an unaccepted name retains the ordinary
conflict/separation behavior. Published `sameAs` links retain the existing
automatic identity safeguards.

The Minnesota 2027 run template is `config/runs/minnesota.toml`; it uses a
separate named export while retaining the same durable acquisition path.
The full Michigan template is `config/runs/michigan.toml`, including both
peninsulas. Existing reviewed media exclusions must be retained when preparing
another state configuration; a remaining source stop reports its checkpoint and
URL before new acquisition.

A narrowly evidenced team-admin redirect stop remains blocked without stopping
unrelated public MileSplit profiles, rosters and result routes. Qualification
requires exactly one retained 302 response, the exact local interception-stop
error, one matching blocked operation/attempt and no captured response or
recorded origin denial. Unknown evidence, access challenges and HTTP
401/402/403/429/451 keep the origin stopped. Admin routes and their descendants
are excluded before public-results acquisition. A derived local stop remains
blocked in Review. Recovery of a failed native page handler must preserve its
exact original input, operation binding and reserved attempt; repeating an old
completed invocation only returns its retained failure. The native upgrade proof
reproduces that failure with the previous worker, recovers the same reservation
with a frozen recovery key and verifies the recovered athlete in an export.

Public findings researched manually can be applied only through a Restate
`reviewed_research` operation. The schema-1 manifest records the exact user
authorization quote, `reviewed_by: "codex"`, `researcher: "gpt-6-luna"`, a UTC
review time, and staged capture artifacts with their primary URLs, UTC capture
times and capture kinds (`web_tool_text`, `browser_dom`, or `retained_html`).
Evidence references are zero-based indexes into the manifest's evidence list.
Address changes cite `evidence`; coach claims cite separate
`name_role_evidence` and `email_evidence` lists, so claims drawn from different
URLs retain both source records. Stage the manifest and every referenced capture
under the worker's private artifact root, then submit an ordinary
`OperationRequest` with `spec.kind = "reviewed_research"` and its staged manifest
descriptor using `durable operation --request ...`.

The importer bounds and verifies every artifact before opening its database
transaction and rejects unknown fields, stale school IDs/names/cities/states,
duplicate targets, invalid public URLs, and mismatched capture hashes or lengths.
School addresses and postal codes are filled only when blank; conflicting
populated values reject the complete transaction. Coach claims require an exact
provider school identity, published name, sport, gender, role and email. Existing
contacts are retained, and the existing source-claim key (source URL, name,
role, sport and normalized email) prevents exact duplicate claims. Each saved field records the honest AI reviewer,
research model, manifest hash, source URL, evidence hash, capture time and user
authorization quote. This operation does not merge athlete identities. Later
crawler observations preserve manually reviewed nonblank address fields while
allowing unresearched blank fields, such as a missing postal code, to be filled.
Conflicting street, postal or school identity claims leave the reviewed values in
place and append `needs_review` entries under
`schools.address_provenance.manual_research_conflicts`. Coach audit records live
under `contacts.raw.manual_research` and survive exact source-claim replays.

The same manifest accepts `school_website` changes with `source`, `source_id`,
`expected_school_id`, `expected_name`, `expected_city`, `expected_state`,
`website`, `contact_url`, `season` and `evidence`. The referenced retained text
must publish the exact school name and both exact URLs together. Both URLs must
use public DNS HTTPS without credentials, secrets or fragments, and share an
origin. Existing nonblank websites cannot be replaced. The operation records
website evidence under `schools.website_provenance.manual_research` and queues
the published contact page in the same receipt transaction, before acquiring
school mutation locks. It preserves existing checkpoints, source stops and
attempt counters, including across seasons. Later observations retain the
reviewed website and known identity fields; conflicting claims are deduplicated
under `schools.website_provenance.manual_research_conflicts` and included on
Review. This intake does not fetch a URL or start a replacement campaign.


A separate `reviewed_result_links` operation attributes an existing unassigned
MileSplit XC result to an exact existing athlete profile. Its bounded schema-1
manifest retains the published row coordinates, result facts, target identity,
and hashed source evidence. The transaction rejects stale or conflicting
facts, known gender mismatches and existing source owners. It keeps the original
result, PR flag and profile identities unchanged. Exports use a link only while
both stored snapshots still match; changed evidence produces a Review entry.
Each result accepts one immutable reviewed claim. Reassigning that claim to
another athlete requires a separate audited correction workflow, which is not
implemented by this importer.


Before parsing a source response, the durable worker retains its
transport-sanitized bytes under their SHA-256 content address inside its private
artifact root. Per-page database
metadata records the artifact, hash, byte length, effective URL, status and
retention time. Replay reuses identical bytes and refuses to overwrite corrupt
evidence. An evidence-write failure leaves the page failed, not successful.
Library fixture replay takes an explicit `evidence_root`; it does not discover
capture directories from environment variables or the home directory.
Unsupported sensitive JavaScript expressions cause their entire script body to
be removed before retention, followed by another complete redaction pass.
The recognized WIAA New Relic SPA 1.324.0 telemetry loader is removed entirely
before assignment classification; its configuration is never retained. Unknown
computed scripts and ambiguous boundaries still fail closed.
Public DOM and separate athletic JSON remain available; unsupported sensitive
syntax outside safely located scripts fails the capture instead of retaining
partial secrets. Retained evidence is sanitized, not an archival original.


Reconcile a local Slate export against retained public MileSplit results:

```sh
native-ops slate-reconcile --workbook slate.xlsx --source-urls public-raw-urls.txt \
  --captures public-captures --output slate-reconciliation \
  --competition-year 2026 --graduation-year 2028
```

Supply one full raw result URL per line. The capture filename is the lowercase
SHA-256 of that URL. The command reads the Slate `Export` tab locally and uses
the scraper's MileSplit result parser. A normalized name and school must identify
a single Slate row. Duplicate matches and unconfirmed schools appear in the
review records. Capture and result parsing failures appear in the source flags.
The output contains the structured comparison and aggregate totals.

Import the published CSV from
[`rust-athletic-school-addresses`](https://github.com/lprior-repo/rust-athletic-school-addresses)
using a SHA-256 obtained independently for the exact file:

```sh
track-scrapper-v2 durable operation --request public-schools-operation.json
track-scrapper-v2 durable operation --request download-public-schools-operation.json
```

The first request uses `spec.kind = "public_schools"`, a staged `csv` artifact
descriptor and `origin: null`. The second uses
`spec.kind = "download_public_schools"` and `expected_sha256`; it downloads the
repository's `output/all_us_high_schools.csv` over HTTPS into its operation
workspace. Both use a unique `operation_id` and verify the supplied digest before
database changes. The
downloader is pinned to repository commit
`b7058732f05ab59105aa042e66d8a8cad467bf3c`; its CSV SHA-256 is
`e141d147329289f957dbc160ce6b765a844754ba32ecf970697398043fa2c0ee`.
A digest provided by the caller is not an independent signature. The importer accepts
the published `high_school_addresses.csv` and `all_us_high_schools.csv`
schemas, requires unique twelve-digit NCES IDs and `NCES_CSV` rows, and adds
schools under the NCES source without merging them with athletic-provider
identities. It preserves the exact NCES ID, supplied artifact path and hash,
source, coordinates and reported validation/geocode fields as provenance.
Downloaded records retain the pinned GitHub URL as `source_url`; local imports
use the supplied filesystem path there, and both record the local artifact path.
Address type is unspecified by the CSV, not assumed physical or mailing.
Despite the file names the dataset contains schools of multiple grade levels.
Same-ID NCES corrections update only fields whose recorded import owner and exact
prior value still match. Sparse reimports preserve known values; manual and
unverifiable legacy conflicts remain unchanged and are reported. Stable IDs and
UUIDs survive replay. Import and enrichment commit in one transaction, without
name-only identity joins or a Python runtime.

The retained NCES PSS 2023–24 public-use CSV can also be imported offline:

```sh
track-scrapper-v2 durable operation --request private-schools-operation.json
```

The request uses `spec.kind = "private_schools"` and a staged `csv` artifact
descriptor. PSS identities use `pss:<uppercase PPIN>`, preserving eight-character IDs and
leading zeros without colliding with public-school IDs. The published
`PADDRS`/`PCITY`/`PSTABB`/`PZIP`/`PZIP4` tuple is explicitly **mailing** data.
Physical-location columns never fill missing mailing components. Raw phone,
grade range, enrollment, coordinates, source hash and school year remain in
provenance. UUIDs remain stable; corrected import-owned facts follow the same
guarded update policy. All grade levels are retained; directory membership alone
does not establish an athlete's school affiliation.

Every existing and new school receives a unique, persistent PostgreSQL UUID.
Existing numeric foreign keys stay intact. The spreadsheet includes canonical
school UUIDs; an imported NCES row and an unlinked athletics-site row retain
separate UUIDs until reliable identity evidence establishes that they are the
same school. PostgreSQL 18 supplies `gen_random_uuid()` for UUID generation.

To enrich already-observed schools without contacting providers, supply both a
local reference directory CSV and its manifest:

```sh
track-scrapper-v2 durable operation --request school-directory-operation.json
```

This request uses `spec.kind = "school_directory"` plus staged `csv` and `manifest`
artifact descriptors. It does not start a crawl or require a scraper configuration.
It checks the CSV's SHA-256 and byte length against the supplied manifest before
database changes. Duplicate `(sources, key)` identities reject the entire directory
before database access; the same key in distinct source namespaces stays separate.
The manifest is not an independently authenticated signature; choose trusted
inputs. Initial enrichment requires unique normalized name,
state and city plus a corroborating street address or unique matching website.
Later corrections follow the full saved `(source, source_id)` identity even when
its name/city changes, but only still-owned fields may change. Manual or ambiguous
conflicts remain intact and counted. Each imported field records its source identity,
exact saved value, artifact/hash and address kind. CSV input is limited to
128 MiB and 250,000 rows; a directory manifest is limited to 1 MiB. Accepted
imports still retain parsed rows and indexes in memory.
The flattened directory does not identify whether an address is physical or
mailing, so the stored provenance explicitly records its type as unspecified;
it must not be interpreted as a verified physical address. A later source
observation replacing an imported field removes that field's provenance.
The input artifact may itself combine physical and mailing addresses; no
components are borrowed from another directory row.

Browser acquisition uses fresh tabs in one owned context, retaining cookies
within the running session. HTTP requests are paused and fulfilled through
validated, public-DNS-pinned connections before redirects or subresources reach
their destinations. Native transports have a nonforwarding local sink; auxiliary
frames, workers, sockets and popups are restricted and attempted use is reported
as incomplete. Caller credentials remain origin-bound. Page requests, bodies,
queued work, concurrency and cleanup have finite limits. Challenges are not
bypassed, and failed/cancelled acquisition does not establish complete coverage.

`limits.max_pages` bounds selection turns and acquired pages in each durable
batch. A turn that commits 100 source-policy exclusions checkpoints successful
progress and consumes one turn without acquiring a page. It continues at the
next selection turn instead of entering transient-error backoff. Only an actual
empty selection establishes queue exhaustion; reaching the turn budget preserves
processing and schedules the ordinary same-generation continuation. Existing
successful page/null journal payloads replay unchanged. Deadline stops drain
admitted children and retain processing rather than claiming an empty queue.
The workflow exports its verified snapshot and schedules a continuation while
its original deadline and batch count permit.
A durable crawl request rejects invalid generation IDs, batch bounds, cooldowns,
and absolute deadlines when it is decoded, before any work is scheduled.
Serialized page bindings reject a scope or digest that does not match their
operation ID. Valid requests keep their existing JSON and identity digests.

An explicitly authorized deadline extension uses a separately persisted crawl
request with `deadline_extension.previous_deadline_ms` and
`deadline_extension.effective_deadline_ms`; the effective value must equal the
request's `deadline_ms`. Compatible retained pages reuse their original operation
ID and immutable binding while keeping cumulative retry limits. Original retained
inputs and journals stay unchanged. Ordinary changed-deadline requests fail closed
on an existing same-generation owner; the extension field does not grant a new
deadline or reset attempts automatically.

Public-discovery selection checks registered athlete identity with an indexed
existence probe instead of materializing the full registered-ID set for every
candidate. Candidate eligibility, ordering, ownership exclusions and retry
policy remain unchanged.

Repeated authorized extensions can include `earlier_deadlines_ms`: at most 128
positive, unique deadlines in ascending order, all before `previous_deadline_ms`.
Retained owners must match an explicitly listed deadline or the immediate
previous deadline, with unchanged generation, target, configuration, cooldown and
retry ancestry. Each resumed page retains its original operation binding and
names that binding's exact original deadline. Omitting the list preserves the
legacy single-extension contract and serialization.

Checkpoints remain available when the bounded run ends. Nonblocked page failures
remain recorded while untouched pages continue; automatic attempts and saved
access stops are preserved across restarts and new runs.

Source data rejected during persistence also becomes a recorded page rejection.
This includes text PostgreSQL cannot represent, source values that exceed the
verified PostgreSQL index-entry limits, and a published result identity that
conflicts with a different athlete. The complete page transaction rolls
back before the rejection is saved; earlier accepted data stays intact. Its
capture and parsed artifact remain available for review, and replay returns the
same rejection without another request or partial write. Other pages can continue.
This rejects the complete conflicting page, so valid rows from that page remain
in its retained evidence until the conflict is reviewed.

NUL characters in failure diagnostics are escaped before saving the bounded
message. Raw capture bytes retain the original evidence. A parsed page that
would exceed the 64 MiB artifact grant is rejected with its capture retained.
JSON encoding stops at that limit; the already constructed parser model and
parser CPU time are separate resource costs. Authentication, unexpected SQL
constraints, schema failures, corrupt artifacts and changed bindings remain
errors requiring intervention. PostgreSQL restart, unavailable-connection and
idle-session-disconnect errors use the existing durable retry policy.

Assigned result writes use one parameterized upsert for eligible chunks of 8–128
rows, within a 1 MiB encoded bind budget. Reference lookups remain bounded to the
same chunk. Sparse marks/events, repeated result keys, unresolved references,
school-evidence replay and oversized chunks retain ordered single-row handling.
The batch uses the existing conflict-update rules and checks returned source keys
against every input; a cross-athlete conflict rolls back the enclosing page
transaction. Canonical athlete ownership is still resolved from its current
provider profile in PostgreSQL. Result-only writes acquire shared row locks on
referenced athlete profiles before the result statement starts, and retain them
through commit. Identity splits and merges therefore cannot change the result's
owner between its lookup and write. Cached reference lookups acquire profile locks
in ID order; oversized references use the existing per-row fallback. Locks are
retained until page commit, and unrelated profiles remain independently writable.
No acquisition, retry or durability limit changes.

Athletic.net results without a published result ID use its row code where
available and unique across that response (including the meet API's `ShortCode`).
Native result IDs retain precedence when their rows share a code. Without a unique
code, the key includes the original
source-array coordinates and a digest of the entire
published row, not the mark alone. Reordering or changing such a row can create
duplicates, but cannot overwrite a different row merely because it occupied the
same coordinates. Existing keys are not rewritten or deleted; refreshing older
records can also create duplicates requiring manual reconciliation. No automatic
match is safe when the provider supplies insufficient identity evidence.
Repeated native result IDs in a bio or meet response are retained as separate
unassigned observations using those coordinates and full-row digests. Bio track
and cross-country histories are checked together. These ambiguous occurrences
cannot overwrite an existing trusted result; a later unique native ID can still
correct that result. Relay rows retain their published legs and member evidence.
Other rows without either an ID or source row use their page position and full
parsed result content, with the same duplication risk after changes or reorder.
MileSplit raw-result identifiers likewise include the full published line as
well as its coordinates; correcting or moving a line can therefore create a
duplicate rather than overwrite an unrelated result.
Legacy raw/table reconciliation admits at most 10,000 candidate observations per
meet set. Already file-identified observations are excluded before that budget,
so current-format results in other files do not block a small file replay.
Nonunique partial hash indexes cover MileSplit meet IDs and both retained raw-file
identity paths. Reconciliation keeps its existing predicates, exact equality
checks, observation budget and transaction locks; installing these derived
indexes does not rewrite observations or resolve Review gaps.
MileSplit HY-TEK results with `Year` and `Finals` columns are retained, including
the reported school text when no school identifier is published. Team-score
sections are not interpreted as individual results.
Published manual and spreadsheet-style result tables are retained as unassigned
results when no source athlete identifier is available. When the published
canonical file matches the selected result, its rows are not queued twice.
AthleticRUNMEET tables retain individual and relay rows, including DNS/DQ and
duplicate published rows, without inventing athlete IDs. The library diagnostic
scheduler uses each source's
eight scheduling turns, five reservations go to profiles, one to rosters, one to
official-school contacts and one to bulk pages; empty classes fall back to
available work. This prevents roster/bulk backlogs from starving profiles or
contact discovery.

Export staging reads at most 1,000 athletes and 1,000 coverage issues per batch,
with 8 MiB serialized budgets per category. An athlete may have at most 10,000
observations; constituent rows and a 32 MiB constituent budget are checked before
aggregation. A single oversized record fails explicitly rather than disappearing
from the output. The collecting API also has a 32 MiB/10,000-item total cap; the
CLI streams batches. These are application admission limits, not a PostgreSQL
peak-memory guarantee: PostgreSQL can materialize one stored JSONB/varlena value
before measuring it. At most 10,000 workbook parts can be staged.
Coverage is read in bounded status/note/unassigned phases, filling batches across
phase boundaries; exact page-URL lookups use a crash-safe PostgreSQL hash index.
Unfinished contact checkpoints have a partial authority index so propagating a
blocked site's stop does not scan the national page backlog.


Discover published Wisconsin WIAA school contacts after collecting provider
schools, with `WI` selected and contact collection enabled:

```sh
track-scrapper-v2 durable contacts --config config.toml --operation-id wiaa-directory-1
track-scrapper-v2 durable crawl --config config.toml --generation school-contacts-1
track-scrapper-v2 durable export --config config.toml --operation-id athletes-with-contacts-1
```

The first command reads the public WIAA directory and enqueues school-detail
pages matched by exact normalized school name, Wisconsin state and city. It
reports missing, uncorroborated and ambiguous matches without guessing identities.
The subsequent crawl acquires those pages and persists published track/XC coach
names, emails and school addresses; discovery alone does not populate those
fields. Provider school IDs remain intact. Existing site access stops apply,
and WIAA global navigation is not crawled.

Reviewed cooperative programs can import their designated host's published
coach contacts from retained WIAA evidence:

```sh
track-scrapper-v2 durable operation --request cooperative-contacts-operation.json
```

The request uses `spec.kind = "wiaa_cooperatives"` and a staged `manifest` artifact.
Use `stage_cooperative_manifest` to stage its referenced captures under the worker
artifact root. The manifest supplies all four 2026–2027 boys/girls track/XC reports and each
host-school capture, with URLs, request scope, capture times and SHA-256 hashes.
The importer reparses those captures, checks the existing provider identity and
designated host, and imports only the supported sport/gender coaches. It preserves
the cooperative's school identity and address. Published expiration years at or
before 2026 require supplemental hash-verified current schedules that explicitly
affirm the same cooperative, host, school year, sport/gender and head coach;
otherwise those programs remain unconfirmed. Raw expiration/deadline fields
remain in provenance without treating renewal deadlines as employment dates.
This offline import respects saved WIAA contact access stops and the acquisition
lock; it makes no network requests.

Scraping backfills contact checkpoints from existing in-scope athletic-provider
school websites and discovers them when new school pages are parsed. Plain
published DNS hostnames/paths are requested with HTTPS while the original
website string remains stored; ambiguous malformed addresses are not repaired.
A full-page access challenge blocks contact acquisition for that site's
authority, not unrelated school sites or athlete pages. Public sign-in links and
embedded contact-form CAPTCHA widgets do not by themselves block a page.
Staff links use the effective response URL and published HTML base without
changing checkpoint identity or broadening the school-site crawl authority.
Contact HTML is sanitized before durable capture retention;
recognized credential-bearing derived URLs are omitted before storage or
queueing, without discarding other published contact or postal records.
An initial GET contact URL returning HTTP 404 can discover its same-site root in
the same failure transaction; this does not reset the old page's consumed
attempts or override access stops. A previously completed root is not retried.
Office mailboxes require unambiguous matching school headings and visible
evidence; hidden links and stale hidden text do not create ambiguity.

Published role text and sport scope stay attached to each contact claim; names
are never inferred from mailbox spelling. Contacts are source claims, not
canonical people or assertions of current tenure. Their source URLs remain
stored as evidence, and capture/check time does not establish employment dates.

Migration `202610270005_contact_source_claims.sql` preserves existing contact
rows, permits null coach email, and backfills a 64-hex SHA-256 `source_key` from
PostgreSQL's UTF-8 JSONB array text of source URL, name, role, sport and normalized
email (`lower(btrim(email))`, including null). Uniqueness is now
`(school_id, kind, source_key)`: unchanged replay is idempotent, while different
names, sports or source URLs remain separate claims, including shared-mailbox
and no-email coaches. Office contacts remain distinct. Every row requires a
nonblank published name or valid email; malformed nonnull email is rejected.
Older migration files and their SQLx checksums are unchanged.

Unnamed linked roster observations remain in `Issues` with profile follow-ups;
named peers are saved without inventing names for the incomplete observations.

MileSplit's public structured performance response supplies athlete identities
only when the athlete ID agrees with a published HTTPS profile URL and the row
belongs to the requested meet and a published result file. Rejected ownership
and relay rows remain unassigned. The captured response has no verified published
total; a successful acquisition does not establish complete meet coverage.
Replay a captured structured response with `--kind results`, `--subject-id` for
the meet, `--sport`, and one `--result-set-id` per published public result file.
MileSplit's explicit unknown graduation markers, including `0`, remain unknown.
Unsupported structured graduation claims remain unset and flag the athlete for
review; the claim and original source JSON remain available. A separately
published failure status does not replace the original mark and cannot win a PR.

## Backup and recovery

PostgreSQL stores the application data. DoltHub synchronizes Beads issues only;
it does not back up athletes, results, checkpoints, retained HTML, or workbooks.
GitHub carries the code and migrations, not the live database or credentials.

The Rust migration tools run through Moon and require PostgreSQL command-line tools.
Use the same PostgreSQL major version on both machines. A version-four backup captures
the six application tables, six durability tables, SQLx migration history, and
reviewed result-link audit records and the derived selector-change index from one
exported database snapshot, plus retained
evidence, the selected configuration, saved exports and the explicitly selected
durable artifact directory. It does
not copy role passwords, `.env`, browser profiles, old backup directories, or
unrelated Downloads. Backup and restore share the same credential-filename
rejection policy. Original evidence paths remain provenance; portable evidence
files are named by SHA-256.
Version-four, version-three and compatible version-two archives verify every
capture and parse
artifact referenced by that snapshot. Version-two archives retain their exact
13-table inventory scope and do not claim to fingerprint reviewed result-link
records. Version-three archives retain their exact 14-table inventory, while
version-four archives fingerprint all 15 tables. A missing or corrupt referenced
blob prevents publication. Restate's
server journals and configuration require a separate stopped-server backup.
Legacy version-one archives verify their original seven-table inventory only;
their durability records and artifacts are not certified by that format.

### Package on the source machine

Use libpq environment variables or a private `PGPASSFILE` for authentication;
never put a password or database URL in command arguments. Stop source writers
before the final cutover so the old and new machines cannot diverge afterward.
The dump and logical fingerprints use one snapshot even if writers are active.

```sh
PGHOST=localhost PGUSER=track_scrapper \
moon run pipeline:native-backup -- \
  --database track_scrapper \
  --data-dir "$HOME/.local/share/track-scrapper-v2" \
  --config config.toml \
  --artifacts /absolute/private/durable-artifacts \
  --output "$HOME/track-scrapper-migration.tar.gz"
```

For exports outside the application's `exports` directory, repeat `--export-file`
for their completion manifest and **every** workbook part. If a recognized
completion manifest exists beside a selected workbook, it must be selected too;
both exact workbook stems and numbered-part manifests are checked. Missing parts,
incomplete metadata and checksum mismatches are rejected. Only workbooks without
applicable completion metadata are treated as legacy files, not certified exports.
The archive has a per-file SHA-256 manifest and full-row database fingerprints.
Existing output files are never overwritten.

### Transfer privately

The archive contains database records and source evidence. Keep it out of Git
and public DoltHub repositories. Tailscale Taildrop encrypts the transfer between
your devices; the archive is permission-restricted but **not encrypted at rest**.
Use an encrypted disk or separately encrypt the archive if it will be stored on
an untrusted disk or cloud service. Checksums detect corruption, not a maliciously
replaced manifest: restore only a bundle from your trusted source machine.

```sh
sha256sum "$HOME/track-scrapper-migration.tar.gz"
tailscale file cp "$HOME/track-scrapper-migration.tar.gz" lewiss-mac-mini:
```

Receive the file in the Mac's Tailscale app. Compare `shasum -a 256` against the
source checksum before restoring. Do not expose PostgreSQL's port to the internet
or copy its live data directory between Linux and macOS.

### Hydrate a new machine

Fetch this repository's `main` first. On macOS, Rust, Moon and Homebrew must already
be available. `--bootstrap-macos` installs and starts the matching PostgreSQL
Homebrew service; omit it on Linux where PostgreSQL is already running.

```sh
git pull --ff-only origin main
moon run pipeline:native-restore -- \
  --archive "$HOME/Downloads/track-scrapper-migration.tar.gz" \
  --database track_scrapper \
  --data-dir "$HOME/.local/share/track-scrapper-v2" \
  --bootstrap-macos
```

Use a role allowed to create the new database, not a PostgreSQL superuser when
restoring an external dump. Dumps execute SQL; archive validation is not a SQL
sandbox. The restore refuses an existing database or data directory. It checks
paths, file types, checksums, PostgreSQL major version, and all logical row
fingerprints before publishing the restored files. It never cleans or drops an
existing database. A failed restore identifies any newly created partial target.

The new data directory contains `config.toml`, `evidence`, `exports`, and a private
`.env` configured for the destination, plus `durable-artifacts` for version-two and
version-three bundles and a JSON-string `private.env` for the Rust worker installer. Build from
the repository root, then start
a dedicated worker from that data directory so its dotenv loader reads the
restored database settings. Use a separate Restate server with its own data
directory and free loopback ports. Set `RESTORED_RESTATE_ADMIN` and
`RESTORED_RESTATE_INGRESS` to that server's URLs; an existing production worker
would still use its own database, regardless of the client's local `.env`.

```sh
REPO="$PWD"
env -u CI moon run pipeline:build
(
  cd "$HOME/.local/share/track-scrapper-v2"
  env -u DATABASE_URL \
    "$REPO/target/release/track-scrapper-v2" durable serve \
    --bind 127.0.0.1:9086 --artifacts "$PWD/durable-artifacts" \
    --published-workbook "$PWD/exports/restored-athletes.xlsx"
)
```

In another terminal, register that worker with the isolated server and submit
the export:

```sh
RESTATE_ADMIN_URL="$RESTORED_RESTATE_ADMIN" \
  RESTATE_INGRESS_URL="$RESTORED_RESTATE_INGRESS" \
  restate deployments register http://127.0.0.1:9086 --yes
track-scrapper-v2 durable export \
  --config "$HOME/.local/share/track-scrapper-v2/config.toml" \
  --operation-id restored-export-1 --ingress "$RESTORED_RESTATE_INGRESS"
```

Wait for the operation receipt, then reopen the delivered export and check its
completion manifest before starting acquisition.
Restoration preserves captured data; it does not fill missing PRs or contacts or
prove complete source coverage. Keep the old machine unchanged until the new
database and files have been verified. Older captures without retained response
bodies do not gain original bytes retroactively.

PostgreSQL WAL protects ordinary process-crash recovery. This logical backup does
not include role passwords, cluster configuration, or point-in-time recovery.
Beads issues move separately using `bd dolt push` on the source and `bd dolt pull`
on the destination.

## Checks

### Native macOS

Use native Apple Silicon tools on an ARM64 Mac. Chrome can be installed as a
macOS application; it need not have a `chrome` command on `PATH` when the browser
discovery library finds `/Applications/Google Chrome.app`. Keep its sandbox
enabled and let the application create its own temporary browser profile.
Build from source with the pinned toolchain; do not copy Linux executables,
`target` directories, profiles, or systemd launch wrappers.

Install PostgreSQL through Homebrew if needed. For a migration, first discover
the source server's major version and install the matching formula. A private
local cluster on a separate loopback port can keep this application independent
of other services. Provision separate application and disposable test databases,
with non-superuser login roles. Provision the read-only NOLOGIN test role and
grant membership as described below, without granting the test user CREATEROLE.
Keep destination credentials in private local settings; never copy Linux `.env`.

Bound compiler and test resources when running the documented checks:

```sh
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 MOON_CONCURRENCY=1 moon ci --force
```

Set `TEST_DATABASE_URL` and `TEST_EXPORT_READONLY_ROLE` privately before that
command. The durable worker is a native HTTP endpoint registered with Restate.
Start its database and owned server/worker before submitting operations. Library
tests may replay representative fixtures directly against isolated schemas;
native qualification sends `offline_replay` operations through Restate twice,
verifies stable identities/results/checkpoints, then exports and reopens the
workbook and checks every manifest part's byte length and SHA-256.

Each worker retains at most eight owned blocking tasks, shared by retained page
artifacts and access stops, export chunks and workbook publication, and operation
file preparation. Retained capture publication waits for a slot so saturation
does not discard a live response. Other stages can return a typed transient
error on saturation, and closed intake rejects new work. Restate retries
transient errors with backoff. Cancelling an awaiter does not free its slot;
worker shutdown drains admitted work. Shutdown distinguishes unreceived file
failures from task panics and cancellations, and reports any tasks still owned
when the 90-second drain budget expires. Running blocking work cannot be cancelled.
Runtime timeouts, temporary database capacity failures and disk-full errors also
retry. Invalid inputs, artifact mismatches and source access stops remain
terminal. Configured crawl deadlines and finite retry budgets still apply;
durability preserves checkpoints and published exports, rather than promising
that every possible failure can finish without operator intervention.

For unattended macOS workers, keep the live workbook and manifest under the
private Application Support runtime. A LaunchAgent opening a file in Documents
can wait indefinitely for a macOS folder-access prompt, retaining blocking tasks
across Restate retries. Create user-facing symbolic links from the workspace to
the live workbook and manifest when setting up the worker. Atomic replacement of
the private files keeps those links current without background Documents access.
Keep worker configuration snapshots private and preserve the prior snapshot
when changing the delivery path. No additional folder permission is required.

macOS temporary-directory paths can contain a `/var` symlink. Migration backup
inputs must use canonical, existing paths: source symlinks and symlinked parents
are intentionally rejected. Test fixture roots are canonicalized before creating
their contents so security assertions exercise the selected path itself.

A fresh database does not restore the real dataset. Durable source access stops
apply across machines and databases. The checked-in starting settings keep
Athletic.net disabled, one request per second and a 1,000-page budget.
A production operator can choose a 2,000-page batch to reduce export
pauses without changing those checked-in defaults.

For an explicitly requested fresh collection of public results, an operator can
select this acquisition policy:

```toml
[acquisition]
mode = "public_results"
reviewed_media_stops = ["https://mn.milesplit.com/athletes/13557507-tana-borland/photos"]
collect_contacts = true
```

Normal public-results runs prioritize saved school chains before broad
discovery: team, roster, matching athlete profile and published result sections.

To finish the queued school chains in the selected state and graduation cohort,
add `profile_coverage_only = true` to `[acquisition]`. This
optional setting defaults to false and requires MileSplit enabled with
Athletic.net disabled. Focused runs complete queued team and roster parents,
then the matching athletes' base profiles and published stats/progression
sections within those school chains, then saved school contacts when
`collect_contacts = true`. A queued roster can discover additional matching
athletes before the crawler advances to the next school. Focused runs add no
directory seeds or contact backfill and do not expand into media, articles or
broad meet discovery. Optional contact requests that exhaust their attempt
budget retain their failure details and allow the next school to proceed;
unfinished team or athlete stages still prevent a false completion.
Durable focused workflows perform one school-chain sweep: saved deferrals remain
intact while the workflow advances through contact refresh into public results.
The public-results phase resumes deferred work and reserves every eighth
selection by default for public discovery, prioritizing meet/results work on that turn.
Set `limits.public_results_every` to an integer from 1 through 128 to change that
reservation frequency; omitting it preserves the default and older request hashes.
Other turns retain school/profile/contact priority, with fallback when a class
has no eligible work. Contact failures therefore cannot indefinitely starve
published results. Phase advancement describes scheduling progress, not complete
athlete or PR coverage.
Roster profiles with no graduation year receive a base-page check to establish
their year. Result follow-ups and the recruiting worksheet require the selected
graduation year; known nonmatching athletes remain outside that work.
Within each school's contacts, saved official WIAA detail pages run first.
Complete WIAA coverage with named coaches and published emails for boys' and
girls' track and cross country, plus a complete school postal address, defers
that school's older website checkpoints. Incomplete official coverage keeps the
website attempts; existing failures remain recorded.
The default rate remains one request per second. Setting
`requests_per_second = 2.0` or `3.0` under `[limits]` selects a higher rate, with a hard
ceiling of three requests per second. Durable crawls accept `concurrency = 1` through
`3`. Offline replay is a durable operation; library test helpers can also replay
retained fixtures directly.
Use a higher rate only where the source policy permits it. HTTP redirect hops and
browser document/resource requests retain wire pacing. School contacts default to
one request per five seconds, or one per thirty seconds for staff-directory URLs.
An explicit `contact_requests_per_second = 3.0` under `[limits]` overrides both
contact defaults and remains capped by `requests_per_second`. Omitting this setting
preserves existing pacing and acquisition hashes.
Nonpersistent HTTP transport prepares its client and request before rate
admission. DNS, request preparation and response handling share a 45-second
network budget; intentional local pacing waits are excluded from that budget.
Slow preparation therefore cannot consume the interval reserved for dispatch.
Legacy durable request-start spacing anchors its cooldown to entry into the HTTP
operation, after preflight SQL and durable intent recording. Database waits before
that entry cannot consume the interval between operations.
Rolling requests commit provider and origin ownership with their wire intent.
They recheck both lease tokens and their database expiry under lock before
polling the HTTP operation, then release ownership with a cooldown anchored to
that start. Independent workers share the start fence without serializing
response headers. For durable HTTP requests, the network deadline stops waiting
for I/O without cancelling the bounded settlement of known outcomes and leases.
External cancellation cannot run settlement: any committed intent prevents the
same attempt from sending again, and a new attempt must honor any outstanding
lease until its bounded expiry. An expired or replaced token cannot release
another request's lease. Persisted intervals round up to
microseconds. Update or drain every active worker before relying on the new
start fence; older rolling workers still use their previous admission behavior.

Three RPS is a provider and origin request-start ceiling. It counts retries,
redirects and preflight requests as requests, and does not mean three successfully
parsed pages per second. The next-states profile enables only MileSplit at three
RPS with three acquisition slots. Slots, response latency, parsing, persistence,
available work and batch continuation delays can lower the achieved rate.
For pages requiring one request each, three fully occupied page slots and an
average slot occupancy of two seconds cannot sustain more than 1.5 pages per
second. HTTP 503s, truncated bodies and network failures retain finite retries;
HTTP 401/402/403/429/451 and detected challenges retain their access stops.
Database outages and required provider pauses take precedence over throughput.

Run the opt-in mixed-failure qualification against a disposable PostgreSQL test
database after the ordinary quality gates:

```sh
RESILIENCE_CADENCE_REPORT=/absolute/path/resilience-cadence.json \
  cargo test --workspace --release --all-features --locked --lib \
  release_mixed_failure_page_cadence -- --ignored --nocapture
```

This exercises real local HTTP, shared PostgreSQL acquisition admission and
pacing, retained artifacts, parsing, persistence, finite retries and replay. The
responsive scenario combines valid profiles, malformed JSON-LD, HTTP 503s and
truncated bodies and requires at least 90% of the configured three-RPS cadence.
The slow scenario also stalls response bodies beyond an explicit test-only
eight-second timeout and checks progress and exact attempt counts without imposing
a throughput floor. Production HTTP budgets stay unchanged. Reports measure
operation-start timestamps; they do not measure remote packet arrival or qualify
live providers, and the bounded page driver does not measure Restate scheduling.
The configured page budget and access-stop guards still apply. Profiles already fetched
without public marks do not gain invented PRs; this mode does not establish
statewide completeness.

### Editable run configurations

Use `config/runs/wisconsin.toml` and `config/runs/next-states.toml` as run profiles.
Both use the same Rust workflow and database. Edit values in the TOML file, then
start a new generation; a running generation keeps its frozen configuration.

| Value | Purpose |
| --- | --- |
| `states` | Selected state codes; the next-states profile includes MI, MN, IA, IL and CO |
| `graduation_years` | Explicit published class years, such as `[2027]` or `[2028, 2029]` |
| `season` | Competition season used for discovery; independent of graduation year |
| `run.hours` | Duration from submission, from 1 to 24 hours |
| `run.max_batches` | Maximum number of durable batches, from 1 to 10,000 |
| `run.cooldown_seconds` | Bound workflow cooldown, from 15 to 3,600 seconds; never replenishes page attempts |
| `acquisition.profile_coverage_only` | `true` sweeps saved school chains; use `false` to discover an empty state/cohort |
| `acquisition.collect_contacts` | Discover and parse published school contacts |
| `acquisition.continue_on_state_access_stop` | Flag verified state-specific MileSplit HTTP denials and continue elsewhere. Enabled in the 2028 next-states profile with contact collection disabled. |
| `limits.requests_per_second` | Shared provider and origin request ceiling, at most 3 |
| `limits.contact_requests_per_second` | Contact request ceiling within the provider limit |
| `limits.concurrency` | At most 3 simultaneous acquisition slots, shared across campaigns |
| `limits.public_results_every` | Public discovery reservation frequency across batch boundaries, from 1 to 128 |
| `limits.max_pages` | Work units per durable batch |
| `limits.max_attempts` | Total acquisition attempts per page and crawl generation, from 1 to 3; shared across phases and batches |
| `export.name` | Separate publication name for this state/cohort set |
| `export.rows_per_file` | Single-sheet athlete capacity, at most 1,000,000 |

```sh
env -u CI moon run pipeline:run -- durable crawl --config config/runs/next-states.toml --generation next-states-2028-unique-run
```

For a combined 2028/2029 cohort, copy a run profile, set
`graduation_years = [2028, 2029]` and choose a different `export.name`, such as
`next-states-2028-2029`. No Rust changes are
needed. Keep years together in one campaign per state set: overlapping year runs
share school/unknown-year work and must not compete for the same checkpoints.
Optional `--hours`, `--max-batches` and `--cooldown-seconds` override the TOML values.
Omitting `[run]` preserves the existing defaults: 24 hours, 10,000 batches and a
60-second bound cooldown. Each submitted generation freezes its resolved
deadline, batch count, cooldown and scraper settings; editing the file does not
change a running generation. New crawl submissions pass the same deadline and
cooldown into WIAA contact refresh; a child does not receive a fresh run window.
Failed pages stop after the configured total attempt limit and remain on Review.
Use repeatable `--inherit-retry-campaign PRIOR_GENERATION` flags on `durable crawl`
when continuing unfinished pages in a new state campaign. The frozen request stores
at most eight distinct, unsuffixed campaign roots in `inherited_retry_campaigns`;
include the full ancestor list explicitly. Their acquisitions and related child
campaigns share the configured total page budget across phases and continuations.
Visible omitted ancestors are rejected. Keep predecessor campaigns quiescent;
this flag does not cancel or rewrite their frozen requests. Empty lineage preserves
the existing independent campaign behavior for later cohorts such as 2028 and 2029.
Inherited retry campaigns are rejected when configured states include Wisconsin:
legacy WIAA index operations used opaque scopes and require a separate reviewed
reconciliation. Existing Wisconsin campaigns with empty lineage remain unchanged.
Cooldowns, restarts, phase changes and batch continuations do not reset that limit.
Already over-budget pages settle without another acquisition; retained captures
and parsed results can still finish without refetching. Earlier attempts and source
access stops remain preserved.
Fresh WIAA directory operations can refetch their official index pages while
preserving cumulative attempts, prior receipts and normal access-stop checks.
Changing `season` or graduation years also does not
refresh already successful profile sections; it changes discovery and cohort scope.
The request-rate, concurrency, memory and admission ceilings remain safety bounds.
Saved access-stop reviews belong to the actual operator configuration; templates
do not grant access or reset stops.

After a reviewed WIAA script-sanitizer repair, an operator can add
`reviewed_legacy_failures = ["wiaa_script_sanitization"]` to `[acquisition]`
with `mode = "public_results"` and `collect_contacts = true`. Start a fresh
operation or generation with that file. This permits another attempt only for
the saved computed-script sanitization error on canonical public WIAA directory
URLs. Existing completed outcomes remain immutable and attempt counts continue.
The default is an empty list. Login, CAPTCHA, access denials and challenge markers
remain excluded; this setting does not clear blocked checkpoints.
The Wisconsin run template includes this reviewed repair setting. Existing frozen
generations retain their original configuration and need a fresh recovery scope
to revisit their saved rejections. Exact uncaptured browser queue-saturation
failures can also be retried in a fresh scope; combined destination-block errors,
captured invalid responses and saved access stops remain excluded from that retry.
Browser request admission retains at most the 512-request page budget in its
pending queue, so it can detect an excess burst without waiting for a consumer.
The 512-request page limit and eight request workers remain unchanged; shutdown
still reports any request that could not be admitted. Smaller queues apply
backpressure without blocking quiescence or stop commands.

Named exports use independent canonical pointers and workbook filenames within
the configured publication directory. A name cannot be reassigned to a different
state/cohort set. Existing unnamed requests retain their original target so an
already-running Wisconsin workflow can resume without changing its input binding.

`collect_contacts = true` enables the existing school-contact parser/backfill
while retaining authority-scoped contact access stops. Its default is false.
The listed stop was reviewed as subscription photos. Its blocked checkpoint is
retained and never requested again by this policy. Only exact canonical athlete
photo/video URLs may be reviewed this way. Public-results mode excludes media,
external school-contact acquisition unless enabled, and published robots restrictions before
making requests. Excluded pages receive a rejected outcome for the configured
run without consuming an attempt or changing the shared checkpoint. Selection,
reservation and fetch apply the same policy. Reserved requests restore saved
outcomes, access stops and valid captures before exclusion; captured work can
finish without a new request. A saved local robots restriction
does not stop other public work only when its exact policy error and retained
evidence establish that no response, receipt or network request exists for it.
That checkpoint remains blocked and unchanged. Any other blocked
checkpoint still stops its source; new HTTP denials, challenges, login demands,
and paywalls retain the existing immediate stop behavior. Omitting this policy
retains the original complete acquisition behavior. Preserve source-stop evidence
and disclose any unavailable source inventory when starting fresh.

### Canonical gate

```sh
moon run pipeline:fmt
moon run pipeline:check
moon run pipeline:lint-src
moon run pipeline:test
moon ci --force
```

Integration tests require `TEST_DATABASE_URL`; they create isolated PostgreSQL
schemas and remove them afterward. Do not point tests or smoke checks at a
production database.
The migration scenario additionally requires `TEST_MIGRATION_ADMIN_DATABASE_URL`
for creating and removing uniquely named disposable databases. All dump, restore
and fingerprint work uses the ordinary test role. Keep administrator credentials
in a private environment; the scenario never falls back to a production URL.
The read-only export scenario requires either permission to create a temporary
test role or a preprovisioned NOLOGIN role named by `TEST_EXPORT_READONLY_ROLE`.
Grant the test user membership in that role, not `CREATEROLE`; each scenario
grants/revokes SELECT access only to its disposable schema. On this workstation:

```sh
TEST_EXPORT_READONLY_ROLE=track_scrapper_export_readonly moon ci --force
```


## Issue tracking

Beads stores project issues in its own Dolt database, separate from the
application's PostgreSQL database. Synchronize issue changes with `bd dolt push`
and retrieve remote changes with `bd dolt pull`. The configured DoltHub remote
is `priorlewis43/track-scrapper-v2`.

New immutable page bodies and parsed payloads of at least 64 KiB can use transparent
filesystem compression on macOS before publication. The writer checks logical
bytes, length, SHA-256, permissions and physical savings, retains the original
raw temporary for fallback, and bounds and reaps its compression subprocess.
Published blobs are never recompressed or replaced. Artifact references, native
requests, source rules and acquisition budgets remain unchanged; older workers
can read the same logical bytes through the filesystem. Other platforms and
small or incompressible bodies retain raw publication.

### Compare a Slate Excel export against Athletic.net locally

The `native-ops slate-athletic` command reads the `Export` sheet. It needs
`Person First`, `Person Last`, `Schools Name` and
`Address Mailing / Permanent Region`. Sport may be blank. It never starts
a crawl, modifies the input or submits student information. Select a new
output path. The command reopens the staged workbook and checks the result
cells and summaries before publishing.

```sh
native-ops slate-athletic --workbook "$SLATE" --graduation-year 2028 \
  --captures "$CAPTURES" --xc-races "$XC_ARCHIVE" --output "$NEW_XLSX"
```

The capture directory holds saved outdoor team directories, track batches
and `slate-browser-rankings.ndjson`. The optional XC archive contains
`five-state-results.json` and its checksum-verified files. For additional
stored individual marks from this tool, add `--pg-socket DIR --pg-database NAME`
and optionally `--pg-port PORT`. This uses a read-only local PostgreSQL
connection and filters by cohort. The only bound query parameter is the
graduation year. Contact fields are excluded.

A fresh comparison uses normalized name, school, state, published class
evidence and athlete and team IDs. Raw school labels can miss aliases.
A single appearance of a school in a ranking establishes only partial
coverage. Conflicting IDs, teams or duplicate Slate rows require review.
No match in checked sources (partial) refers only to the saved sources.
Not searched means no usable school-specific comparison. Neither outcome
rules out participation. For a different class, supply its graduation year
and corresponding saved evidence. Run again with a new output path after
new sources arrive.

For the existing 2028 reviewed snapshot, add `--reviewed DIR` containing
`after.json` and `proof.json`. This mode preserves the audited school
crosswalk and statuses, validates the exact input hash and source rows,
and checks each matched identity against saved observations. It is a replay
of that snapshot by default. Add `--refresh` to compare all rows again
and flag conflicts, including multiple teams or inconsistent grades.
This conservative pass keeps previously ambiguous rows under review. It
requires an established campus and team link before promoting a new match.
Keep all inputs, local checkpoints and results outside Git.

### All-class inventory and local Restate

`--inventory` adds a second workbook. The graduation year selects the Slate
cohort. Other high school classes are kept in the inventory. The first tabs
list the requested class, the other classes follow, and Review lists IDs
with unknown or conflicting class evidence. Each tab holds up to 100,000 IDs.
Each ID has one example per observed sport. Repeated performances and
transfers may refer to the same ID. Only the verified matches get Slate row
numbers. Empty sport cells indicate missing evidence. Sources lists unique
URLs, including incomplete race captures. A profile URL covering several
seasons is counted once. School records with historical display grades need
explicit `grade_basis: season` or other dated evidence. The legacy 2026
track record archive uses its captured grade. Rankings use season plus 12
minus grade for track, and season plus 13 minus grade for XC.

Use a dedicated loopback Restate instance for this local operation. Supply
the project's existing local PostgreSQL environment file. The worker reads
the configured URL inside the process. Do not put credentials or workbook
contents in Restate requests. Use new destinations for a new run.

```sh
native-ops slate-athletic --workbook "$SLATE" --graduation-year 2028 \
  --captures "$CAPTURES" --xc-races "$XC_ARCHIVE" --reviewed "$REVIEW" \
  --refresh --inventory "$INVENTORY_XLSX" --output "$NEW_XLSX" \
  --project-env "$LOCAL_ENV" --restate-listen-port 26747
```

Register once on the dedicated instance. Set ADMIN and INGRESS to the
local Restate URLs and RUN_KEY to a unique ID for the input snapshot.
Use the same key to retrieve the same receipt.

```sh
curl --noproxy '*' -fsS "$ADMIN/deployments" -H 'content-type: application/json' \
  -d '{"uri":"http://127.0.0.1:26747"}'
curl --noproxy '*' -fsS "$INGRESS/SlateInventory/reconcile" \
  -H "idempotency-key: $RUN_KEY" -H 'content-type: application/json' \
  -d '"local-checkpoints"'
```

Check for a successful receipt before delivering either output. Files can
exist after a failed database transaction. The service verifies both files
and writes a single PostgreSQL transaction to `slate_athletic.runs`,
`profiles`, `decisions` and `pages` in the existing application database.
Filter every table by the returned run_id. Staging keeps candidates separate
from canonical athletes. The decisions table uses row IDs and omits Slate
contact data. The local worker does not acquire new pages. The separate
`--pg-socket` mode reads preexisting cohort marks for fresh comparisons.

The durable collector accepts a deduplicated `athletic_seasons` list for
Athletic.net browser results. It requires one attempt, one in flight and
at most 1 RPS. Configure only seasons supported by the provider.
`config/runs/slate-athletic-2028.toml` covers 50 states and D.C. and
the two ranking seasons found in the local archive at 0.08 RPS.
The additional `config/runs/athletic-high-school-2025-2026.toml` template
covers all high school classes for these two seasons. For more published
seasons, extend both arrays. Include every graduation year from the first
season through the last season plus four, accounting for fall XC.
Each season seeds indoor and outdoor navigation. Team discovery includes
XC. It cannot establish
exhaustive historical coverage. The native collector isolates its browser
and does not inherit a personal Chrome login. Do not start public collection
for signed-in-only work. Stop on access limits, challenges or the Athletic.net
wait screen. No automatic restart or scheduling is included.

### Dedicated headless rankings worker on macOS

The Rust worker can launch the installed Chrome binary in headless mode.
It owns a private browser directory at
`~/Library/Application Support/ScraperV2Native/AthleticRankings`.
It never opens the personal Chrome profile in this mode. The initial
sign-in command opens a separate visible Athletic.net window without
an automation connection. Sign in there and quit that app before starting
the headless worker. Repeat this step if the provider expires access.
Browser storage stays under the browser's control.

Run the modes separately. The blank check only tests startup, tab
controls and shutdown. Stop the previous launcher at a completed batch
and check that no pages are running before switching collectors.

```sh
native-ops athletic-browser --project-env "$LOCAL_ENV" --captures "$CAPTURES" --port 26802 --sign-in
native-ops athletic-browser --project-env "$LOCAL_ENV" --captures "$CAPTURES" --port 26802 --headless --check-browser
native-ops athletic-browser --project-env "$LOCAL_ENV" --captures "$CAPTURES" --port 26802 --headless --approved-rps "$APPROVED_RPS" --approved-in-flight "$SLOTS"
```

The live worker checks a signed ranking through the same request clock
before serving Restate. A failed check leaves PostgreSQL reservations
untouched. With eight slots, register the ready worker with the dedicated
local Restate server and use `athletic_resume headless` for 100-entry
batches. This series has separate idempotency keys. Existing access
stops and checkpoint verification still apply.

If the first document receives HTTP 403, the worker exits before
registering with Restate. The queue can still read `ready`. Check the
worker log and actual invocation history to verify live operation.
An `HTTP stop` line records the response status, resource category,
number of releases on the tab, whether signed content was observed,
and whether the reported headers contained Retry-After or
WWW-Authenticate. It omits header values and response bodies.

To measure the shared request clock locally, run
`cargo test --locked --lib given_eight_slots_when_three_batches_follow_warmup_then_hold_one_ten_rps_limit -- --ignored --nocapture`.
This loopback test uses eight slots with a 500 ms response delay,
210 warmup requests and three consecutive batches of 100 requests.
It reports request starts and completions separately, checks the
rolling one-second maximum across batch boundaries, and makes no
requests to Athletic.net.

For an offline minimized-window check, set `ATHLETIC_LOCAL_FIXTURE` to
the verified page 79 capture and run
`cargo test --locked --lib given_local_chrome_when_minimized_then_read_only_the_saved_ranking -- --ignored --nocapture`.
Close the dedicated worker first. This test uses a private Chrome
window and a blank local document. It checks the capture digest,
renders only row hashes and verifies layout and window state before
closing Chrome. It does not test sign-in, contact the provider or
change the collection queue.

### Approved local Chrome connection on macOS

Use the normal Chrome instance with the reviewed Athletic.net page 79 open
in exactly one LPrior11 tab. Chrome requires the user to enable remote debugging
in `chrome://inspect/#remote-debugging` and approve the connection. Approval
applies to the browser instance. Only enable this for a trusted local worker.
The worker waits up to 24 hours for one connection. It reuses that session
for the full run and never approves prompts or reconnects automatically.
The worker uses Chrome's DevToolsActivePort connection metadata on loopback.
It checks the exact Athletic.net tab for signed access and creates its own
background tab in that context. It does not launch Chrome, close user tabs,
read login files, change settings or select a fallback browser.

```sh
native-ops athletic-browser --attach-chrome --project-env "$LOCAL_ENV" --captures "$CAPTURES" --port 26773
```

Register that worker once with the dedicated local Restate server. Use the
existing PostgreSQL queue and capture directory. The driver uses ingress 28097.

```sh
curl --noproxy '*' -fsS http://127.0.0.1:29097/deployments -H 'Content-Type: application/json' -d '{"uri":"http://127.0.0.1:26773"}'
cargo run --locked --example athletic_resume -- trial
cargo run --locked --example athletic_browser_status -- "$LOCAL_ENV" "$WORKER_LOG"
cargo run --locked --example athletic_resume -- fresh
cargo run --locked --example athletic_resume -- resume
```

The optional second status argument points to the current worker's stderr
log. The report compares release timestamps with the latest PostgreSQL
reservation. A running page with no release in 60 seconds is marked
`no_recent_request`. A request can still be in flight. Confirm actual
progress with new saved receipts, page URLs and rows. The minimum gap
covers observed worker releases only. The serial status check flags gaps
below one second. A concurrent worker writes the slot count and minimum
gap at startup. Use a separate log for each worker. The status report
counts gaps below the configured minimum in `pacing_violations`. It omits
per-request latency samples when several tabs share the log.
The rolling `rps_60s` and `rps_300s` fields are empty until the log
spans each full window. These rates count browser request releases across
all slots, including background resources. Use the difference between
two verified capture totals to measure saved pages over the same period.

The original trial archived the missing-pagination failure and then stopped
on a redirect. The rendered_trial handler is restricted to that exact reviewed
checkpoint. It reads the open signed page without navigation, preserves both
attempts, and requires the 2026 girls grade 10 100 m ranking, page 80
continuation, 100 source rows and at least 99 distinct school-linked results
with marks. A receipt tagged open_signed_tab proves parsing only. Check a
fresh queued page separately before unattended collection. The fresh command
calls diagnose_xc once for the reviewed XC page 40 access incident. It archives
the exact previous attempt and requires a fresh signed result with a mark.
The worker records changes in the access signal and page readiness. A generic
sign-in link during loading cannot qualify results. Only the signed state
enables extraction. Explicit sign-in demands, restricted rows, challenges,
rate limits and password forms stop the worker immediately. A settled unsigned
page also stops the worker. Status zero is valid only for a browser-local
static GET redirect matching the active request or a redirect between two
browser-local static resources. Same-site JavaScript
redirects remain subject to pacing and HTTP access checks. A script URL
does not authorize a document redirect. Only a separate same-origin child
frame using GET can load a second document. New main navigations, login
frames and challenge frames stop collection. Other external HTTPS child
documents remain paused until the collection tab closes. The worker never
dispatches them or uses them as result evidence. A stable signed ranking
with at least 100 visible rows, a season heading, a mark and a visible next
page can finish after data requests settle while images are still queued. For visible marks, both legacy HTTP links and
HTTPS links on www.athletic.net are stored as relative result paths. The
worker does not visit these links. The worker disables real-time sockets only in the
collection tab and stops on any WebSocket handshake. It removes canceled
requests from the waiting queue, prioritizes browser preflight and same-origin
data requests, and spaces releases from the browser acknowledgment. When
waiting, it reports request type, queue length and page readiness every
30 seconds. The resume driver reuses the verified ranking receipts and checks the
reviewed boys’ page 26 grade incident before taking the next job. Individual
ranking rows without matching grade evidence are excluded from results
and recorded in grade_reviews with a row number, provider ID and reason.
An entirely unqualified page still stops collection. Each subsequent
one-page call has a distinct stable key and requires a saved trial in PostgreSQL.
Stop for review on a failure or an interrupted reservation. Do not reset holds,
change keys to retry failures or run a second driver. Restate retains keys
for 30 days. Check the database before continuing after that interval.

In attached mode the worker reuses one background tab for the exact
next ranking link. Each continuation uses the visible numeric control and
requires the intended URL, page number, signed access, changed athlete
IDs, stable rows and settled data before storage. A branch change closes
the owned tab. Static images, media, fonts and unrelated third-party scripts
are canceled locally. The attached worker waits for the previous request to
finish and for at least 1,050 ms after its release acknowledgment, preserving
this deadline across pagination. A fresh tab waits at least 1,050 ms.
The separate standalone mode retains its 1.5 s and 12.5 s delays.

The reviewed XC page 185 incident is isolated to the recorded timestamps,
reason, request counts and page 184 continuation. The reservation archives
the prior failed attempt. The WebSocket stop remains active. After registering
the attached worker, run the following modes sequentially on the dedicated
local Restate server. The second mode reuses the trial receipt. It uses new
keys for subsequent jobs, preserving the historical stopped response.

```sh
cargo run --locked --example athletic_resume -- warm-trial
cargo run --locked --example athletic_resume -- warm
```

Supply the active worker log to the status tool. Warm page reservations
can be closer together than the old standalone page delay. Check wire
spacing, saved rows, warm requests and blocked jobs separately.
The gate covers HTTP and HTTPS, including static redirects. Chrome
loads its own extension and inline data resources locally. The collection
tab holds Firestore real-time listen streams in the queue until the tab
closes. Browser sign-in and result requests still go through the gate.
Retry-After, HTTP access challenges, unexpected navigation, loss of
signed access and timeouts stop dispatch. Turn off remote debugging after use.

### National ranking lists and receipt audits

Run the Rust planner against the existing captures. It performs no provider
requests. Discovery covers grades 9 through 12 for boys and girls in each
listed season. The admissions workbook still uses the requested graduation year.
Use the Rust examples with the local project environment file to audit progress.

```sh
cargo run --example athletic_coverage_gaps -- "$LOCAL_ENV" > coverage.json
cargo run --example athletic_event_evidence -- "$LOCAL_ENV" "$CAPTURES" check
cargo run --example slate_receipt_audit -- "$LOCAL_ENV" "$CAPTURES"
```

The coverage report separates known pages, saved pages and unresolved menu
entries. A gap-free sequence can still have an undiscovered next page.
The evidence check rolls back its transaction. After reviewing the proposed
changes, use `apply` to record unambiguous standard event routes from archived
national ranking headings. This does not mark pending pages as saved.

The national_class_results view covers signed browser receipts. It uses
national grade-filtered rankings first, then team records with dated grade
evidence and activity for gaps in the same athlete, discipline and season.
Ungraded rosters remain raw evidence. The separate 2028 Slate matching job
still targets its own admissions class.

The 172 published distance
values include unusual and zero distances. All are candidates. A menu entry
alone does not prove a result exists in any particular season.

The attached worker can inventory the existing signed ranking controls with
`athletic-browser --read-directories --attach-chrome` and the normal arguments.
The Rust planner uses the distance values in `athletic-us-hs-xc.json`, the
track labels in `athletic-us-hs-track.json` and the published national division
IDs. For track, the selector supplies text labels. The planner stores one
`ranking_menu` job per discipline, group and label. The `ranking_targets`
view expands these to season, division, sex and grade. These targets overlap
the direct URLs. Never add the two counts to estimate unique results.

After the last page of a signed track list, the worker reuses its tab to
select the pending controls for the discipline, one Restate step at a time.
A matching heading, active group, national division, sex, grade and valid
URL are required before the worker expands a route across seasons. A missing
route is marked for review. Access failures stop the queue. Fresh observed
groups preserve eventType. The 2026 outdoor selector is the initial label
source. Check seasonal variations and group availability before claiming
complete coverage. The reviewed XC page 91 transport failure uses
`athletic_resume national` on this deployment. Its prior attempt is archived
only if the exact timestamps, request count, reason and page 90 continuation
match. This mode reuses earlier Restate receipts.

The live 20-tab run uses a PostgreSQL trigger to give queued rankings a
turn between filter checks. Without it, one tab can consume the entire
batch checking selector options while the other tabs wait. After a
resolved or review result, the next pending control for that discipline
stays pending until a ranking page is saved or there are no eligible
track pages queued for that discipline. This affects only new claims.
It leaves running work, stored results and access stops unchanged.

The Rust example `athletic_menu_turn` accepts the local environment
file path followed by `check`, `install` or `remove`. Check runs the
installation in a transaction and rolls back. Install once per database.
Remove drops just the scheduling trigger and its function. Revision 32
already has this rule in its database. Each 200-item launcher receipt
may contain both ranking pages and directory checks. Count only page
receipts with a URL when calculating saved pages per second. Review
unresolved controls separately before claiming coverage.

The subsequent class-scoped run uses `athletic_resume classes` on the
dedicated local service. The one-time page 260 reservation checks the
exact reviewed WebSocket failure, timestamps, single request and saved
page 259 continuation. HTTP access stops remain ineligible. The worker
retires its owned ranking tab after a saved page once the tab reaches
11 minutes. It preserves pagination and measures the next navigation as
a fresh load. The worker still stops on an unpaced handshake.

The Rust launcher can group work on the same local service. At a handoff,
pause only the previous launcher and keep the worker running. Use
`athletic_resume batch N` to join single invocation N and start groups
of eight. Use `athletic_resume batch20 N K` to join group K of that same
run and start groups of twenty. N and K identify the pending Restate
invocations, not ranking page numbers. Confirm the pending key and the
prior saved receipt before switching. Retire the paused launcher once
the new launcher has received the matching receipt. Never run both loops.

Each group is one local command. By default the browser loads pages serially
and saves each capture and queue checkpoint before the next page. Monitor
the worker log for individual pages and the launcher log for complete
groups. A stop, malformed receipt or truncated reply halts dispatch.
An explicit empty queue ends the run.

The reviewed page 445 stop uses `athletic_resume xc445`. It checks the
single unpaced WebSocket attempt, timestamps and saved page 444 continuation,
archives the failed attempt and requires a saved result before requesting
groups of twenty. The separately reviewed outdoor 100 m page 80 stop uses
`athletic_resume track80`. The page 79 continuation is required. The first
attempt stopped at 14 requests. Chrome canceled an XHR during the next
attempt. The current recovery key covers that reviewed cancellation after
34 cumulative requests and checks the archived first attempt. The scheduler
now prioritizes access checks over ordinary scripts. Other stops need
separate review.
The worker reports the WebSocket destination and first initiator category
when available, without recording a socket URL or call stack.

For an account with permission for concurrent access, the attached
worker accepts `--approved-rps R` for an integer R from 2 to 10 together
with `--approved-in-flight N` for two through eight slots. At the 10 RPS
setting the worker also accepts nine through twenty slots. Choose N within
the account limit. These flags configure the worker and do not establish
provider permission. Leave both unset if the higher rate is unconfirmed.
Use a single registered worker and one launcher for the queue. Allow a
running group to finish before changing workers. All slots share one connection to
the signed Chrome context. A new connection can require Chrome approval.

The worker takes ranking continuations first and fills spare slots with
independent ranking lists in priority order. Team jobs wait until the
ranking queue clears. PostgreSQL reserves each group under the control
row lock. A tab that has saved a
page can immediately reserve its own pending continuation while a peer
is busy. Every such reservation counts against the original group limit.
A shared clock spaces intercepted requests across all slots. It uses
500 ms for the first 60 intervals, at least 200 ms for the next 150,
and the approved interval afterward. It always respects the requested
ceiling and rounds the interval up to whole microseconds. The interval
begins at Chrome acknowledgment. This includes scripts and
other browser resources. Each page is saved independently. An access stop
halts new dispatch across the group and a later success cannot clear it.
Check blocked and running reservations before resuming after any failure.
The loopback timing test measures request starts under simulated latency.
Measure live pages and requests separately with the status example.

With six to twenty authorized slots, `athletic_resume pipeline` can submit 100
pages at once. This gives the worker five groups of twenty to draw from
before it waits for the last active tab. Capture files and database rows
are still committed per page. The launcher gets a receipt for the entire
command. Each tab retains a 500 ms minimum gap and a single outstanding
request. The serial worker retains its 1050 ms gap. The concurrent
worker measures the eleven minutes of tab reuse from the first successful
load. Run only one launcher. Compare complete minutes of pagination after
startup, as first loads include many script requests.

The status example reports `worker.throughput_60s` and
`worker.throughput_300s` after a full window of releases. Both measures
use the PostgreSQL snapshot time. Each window reports request starts from
the worker log and saved pages from PostgreSQL. The two benchmarks are
120 starts and 60 saved pages per minute. Check pacing violations as
well. A window with 119 starts is below the request benchmark even if
there are no idle slots. The `recent_warm` request count belongs to
completed pages and can cross the observation window during concurrency.
Use `worker.rps_60s` and `worker.rps_300s` for the live release rates.
The two-RPS field remains a comparison to the earlier benchmark.
For higher rates check `gap_floor_us`, `current_gap_us` and
`pacing_violations` as well as actual starts in the selected window.
The `ten_requests_per_second_met` field requires exactly 600 starts
in 60 seconds or 3,000 starts in 300 seconds. Always check pacing
violations alongside it. The count covers HTTP releases acknowledged
by Chrome. A full window also includes any time spent waiting for
filter results or the slowest tab.

Revision 32 used one approved Chrome connection on port 26792.
An XHR cancellation on XC page 247 interrupted the fourth group.
The one-time `athletic_unissued` modes `check-reviewed-xc247` and
`resume-reviewed-xc247` have already verified and archived the exact
20 affected attempts after 4,208 saved pages. Revision 33 reused the
eight-tab worker on port 26790 with the same 10 RPS ceiling. Its
`athletic_resume xc247` series uses separate 100-item invocation keys.

After two full 100-page groups and three additional saves, Chrome
canceled an XHR on girls XC page 191. The queue had 4,411 verified
pages. The replacement worker on port 26793 rechecks the signed
document before continuing a pending access-related XHR during
pagination. Chrome events received during the check can withdraw
a queued request. Active access failures still stop collection.
The one-time `athletic_unissued` modes `check-reviewed-xc191` and
`resume-reviewed-xc191` require the eight exact unfinished reservations.
The launcher `athletic_resume xc191` uses fresh keys for 200-item
groups across 20 tabs. One running launcher owns the queue.

At 4,758 verified pages Chrome canceled a pagination request on girls
XC page 212. The one-time `check-reviewed-xc212` and
`resume-reviewed-xc212` modes matched 20 reservations. The latter
archived the interrupted attempts before returning them to the queue.
Revision 35 uses port 26794 and `athletic_resume xc212` with 200 entries
per group and one shared 10 RPS limit across 20 tabs.

For an access-related XHR canceled by Chrome during pagination, Rust
discards the render. A single fresh navigation to the expected ranking
is possible only for an unanswered browser abort without a redirect,
block or CORS error. The current ranking must still show signed access.
The new page must pass normal checks and contain different athlete IDs.
Both attempts share the page budget and deadline. HTTP access errors,
Retry-After, challenges and failed fresh navigations stop collection.

After 5,185 saves Chrome canceled an XHR on XC page 249 while the
previous ranking was settling before a click. The worker
on port 26795 applies the same single-navigation checks to that
stage on a previously verified tab. It allows 450 ms for Chrome to
withdraw a pending access check before taking a shared request slot.
An initial navigation cannot use this recovery. The one-time
`check-reviewed-xc249` and `resume-reviewed-xc249` modes require
the exact 13 interrupted reservations. Use `athletic_resume xc249`
for the corresponding series of 200-entry groups.

After 5,823 saves Chrome canceled an XHR during a fresh load of
girls track page 344. The worker on port 26796 timestamps each
pending access XHR and allows 1.8 seconds for Chrome to withdraw it.
This applies to fresh loads and pagination, including requests arriving
while waiting for the shared permit. Active failures during fresh
loads stopped this version. The one-time `check-reviewed-track344`
and `resume-reviewed-track344` modes validate 17 exact reservations.
The corresponding series is `athletic_resume track344`.

The second track344 group hit a PostgreSQL lock timeout after 36 pages
had committed and 13 more captures had reached disk. The shared Rust
worker uses a separate asynchronous mutex for checkpoint writes and
continuation claims. The HTTP release clock is independent of this mutex.
The local `athletic_check_capture_group` example takes the project
environment path and capture directory and rolls back its transaction.
The reviewed `reconcile_saved` handler only accepts this incident. It
checks the exact reservation interval and totals, verifies the 49 files
against the queue, and commits the missing pages and links together.
The 13 individual request counts remain unknown. No browser fetch is
needed to restore these pages. The `dbresume` launcher uses a fixed
Restate idempotency key for this recovery before starting its own
sequence of 200-entry groups on the worker registered on port 26797.

Restate records each collection group. Check the phase on each returned
receipt even when an invocation completed successfully. A terminated
group can leave individual pages committed in PostgreSQL or captured
on disk. Compare the journal, database and captures before resuming.
An access stop requires review. Neither the launcher nor the browser
worker automatically restarts on application exit.

The next interruption was a canceled XHR on girls track page 356
after 6,306 saved pages. The `check-reviewed-track356` and
`resume-reviewed-track356` modes match the 20 affected reservations.
The `athletic_resume track356` series uses its own keys on port 26798.
During a single reload of a previously signed ranking, Chrome may
withdraw one unanswered access XHR. The worker then waits for the
page to produce both an HTTP 200 access response and an HTTP 200
same-origin XHR before it accepts a fresh signed ranking. The worker
does not replay the withdrawn XHR. A second cancellation of that kind,
an access refusal or a failed verification stops the run.

XC page 449 stopped on the same reservation set during initial
loading. The `check-reviewed-xc449` and `resume-reviewed-xc449`
modes preserve a second attempt record and verify cumulative requests.
The worker on port 26799 uses eight tabs and `athletic_resume xc449`
uses 100-entry groups. A fresh ranking must have shown signed access
at the exact expected location within 30 seconds to qualify for the
same check after a browser cancellation. The required subsequent
responses, signed result checks and stop conditions still apply.

At 6,324 saved pages the worker stopped on an unpaced WebSocket
handshake while opening boys’ 100 m page 21. The replacement enables
page notifications and disables WebSocket and WebTransport in each
worker-owned tab. It verifies the controls on the blank tab before
navigation and on the ranking document during collection. A missing
control or any detected handshake still stops the worker.

The one-time `check-reviewed-track21` and `resume-reviewed-track21`
modes of `athletic_unissued` validate the eight affected reservations
against timestamps, reasons, request counts and pagination evidence.
The second command archives those rows in
`slate_athletic.reviewed_socket_stop` and puts them first in the queue.
The worker on port 26801 uses eight tabs. The `athletic_resume track21`
driver uses distinct Restate keys for batches of up to 100 entries.
Check each page receipt even when the Restate invocation completes.

The local Rust status report includes the connected PostgreSQL database,
port, receipt count and last save time. The `slate_athletic.browser_pages`
table holds the queue and JSONB receipts. The
`slate_athletic.national_class_results` view selects eligible rankings
and adds team results for missing athlete, discipline and season combinations.

On December 18 a Chrome XHR cancellation on girls XC page 103 stopped
eight reservations after 1,250 saves. The `athletic_unissued` example
accepts the local environment path and `check-cancellation` to validate
the eight rows and roll back. The one-time `resume-cancellation` command
archives that exact set in `slate_athletic.canceled_group`, retaining
the prior request counts in the queue. It verifies the original
reasons, timestamps, preceding saves and pagination links.
An explicit browser cancellation of a same-origin pagination XHR can
wait for the page's own replacement. The worker requires another
successful same-origin XHR and stable signed results. It does not
resubmit the canceled request. Access checks and HTTP stops still apply.

The live recovery used the previously approved four-slot worker on port
26785 with `athletic_resume compact` and 50-page groups. The six-slot
worker never acquired a page. The reviewed eight-row recovery has been
applied once. The four-slot log includes its previous run, so select
the new interval when comparing startup and pagination.

At 1,800 verified pages the four-slot launcher finished its last group.
Revision 27 on port 26788 uses eight slots with the cancellation
handling above. Its launcher is `athletic_resume steady` with a separate
series of 100-page idempotency keys. The old `pipeline` keys include an
interrupted batch. Keep one active launcher. Compare successive batch
receipt timestamps against worker releases and count distinct saved
URLs across groups. Report the first batch separately for startup cost.

Revision 27 saved 300 more pages. Chrome canceled the first XHR of
batch four on boys XC page 67. The worker recorded no response for that
request and stopped with seven other reservations still unissued. The
one-time `check-reviewed-xc67` and `resume-reviewed-xc67` modes of
`athletic_unissued` verified and archived all eight original attempts.
They require those exact pages, timestamps, reasons and previous saves.
The recovery has already run.

Revision 28 on port 26789 uses `athletic_resume settled` for 100-page
groups. It checks signed access and finishes pending work on the
previous page before clicking a ranking continuation. Earlier requests
count against the same global budget. A fresh request must finish
before the next page can be saved. The worker still stops on access
failures. Earlier launcher keys refer to their original receipts.

After 2,172 saves, an XHR cancellation on girls XC page 233 stopped
revision 28. The one-time `check-reviewed-xc233` and
`resume-reviewed-xc233` modes of `athletic_unissued` checked and
archived those eight reservations. The transaction has already run.
Revision 29 on port 26790 uses the account holder's confirmed ceiling
of 10 requests per second across eight tabs. Its `athletic_resume ramp`
launcher has its own 100-page key series. Only the worker
arguments configure the shared budget. Stop on HTTP 401, 403, 407,
408, 425, 429, any 5xx response or Retry-After. The shared clock covers
one worker. Avoid concurrent collectors or other account traffic while
using the full account allowance.

Revision 30 on port 26791 took over after 2,572 verified pages. It uses
twenty tabs on the same 10 RPS clock. The `athletic_resume twenty`
launcher requests 200 pages per group and requires all twenty slots.
The first group includes loading the tabs. Check the rate over later
groups including their boundary delays. Large groups still save each
page independently. The application measures the collector's requests.
Other use of the same account consumes part of its allowance.

During revision 30 Chrome aborted an XHR on boys XC page 252. All
2,821 saves were verified before recovery. The one-time
`check-reviewed-xc252` and `resume-reviewed-xc252` modes validated
and archived 17 unfinished reservations. Revision 31 resumed with
eight tabs using `athletic_resume xc252`. These keys have already
been used. An archive retains each attempt and its request count.

The shared transport uses one Chrome connection for up to 20 tabs in
the verified profile. Each tab has a bounded event queue. Rust matches
responses by command ID and events by tab session. It waits for 160 ms
without another tab event before clicking the next page. Any transport
failure stops collection. The `athletic_resume shared` launcher uses
a separate series of 200-page invocations for this deployment. Wait
for the previous invocation to finish before switching launchers.
Compare the 10 RPS setting against 600 starts in a full minute, and
check successful page saves separately.


The extended loopback test uses the same Rust release clock with limits
of 8, 12 and 20 slots and two fixed response times. It sends traffic
only to a local test listener. The attached browser supports up to
twenty live slots. Run the comparison from the repository root.

```sh
cargo test --locked --lib given_more_slots_when_latency_changes -- --ignored --nocapture
```

For a local load test, use a SHA-256 manifest of at least 300 saved
ranking files, with each entry relative to the capture directory and
beginning with `./track-batch-signed-`. The replay example accepts only
5 or 10 starts per second. Its listener is bound to IPv4 loopback and
returns a fixed response after 500 ms. It reads and checks the matching
capture locally and writes to a temporary table in local PostgreSQL.
It rolls back and checks that the table is gone. This measures Rust and
local storage work without browser rendering or any provider traffic.

```sh
cargo build --locked --example athletic_local_load
for rate in 5 10; do
  /usr/bin/time -l "$CARGO_TARGET_DIR/debug/examples/athletic_local_load" "$LOCAL_ENV" "$CAPTURES" "$MANIFEST" "$rate"
done
```

The reviewed December 18 Chrome disconnect left four page reservations
with zero requests after 877 saves. The `athletic_unissued` example takes
the local environment path. It rolls back by default. The one-time
`release-reviewed` argument archives those four original rows and
returns them to pending only if the exact failure window, reasons, prior
continuations and queue counts agree. This transaction has already run.
The dedicated launcher for that deployment is `athletic_resume concurrent`.
It uses a new series of idempotency keys with groups of twenty. Only the
worker arguments control pacing. Never start another launcher alongside it.

```sh
cargo run --locked --example athletic_national_rankings -- plan "$LOCAL_ENV" "$CAPTURES"
cargo run --locked --example athletic_national_rankings -- enqueue "$LOCAL_ENV" "$CAPTURES" "$COUNT"
cargo run --locked --example athletic_browser_status -- "$LOCAL_ENV" "$WORKER_LOG" "$CAPTURES"
```

COUNT is the number of new list roots in the plan. The enqueue transaction
checks the local database sort order and skips known lists. Active
continuations take priority. A new list goes before the pending team pages.
The planner moves unattempted team jobs to priority 100. A signed ranking
moves represented team seasons to 101 so unrepresented teams run first.
Historical teams with a known state and ranking evidence can enter at 102.
Missing individual results with an explicit empty or relay-only view go to
review. Team jobs, archives and blocked reservations stay intact. A second
plan should return no new roots for unchanged inputs. Passing the capture
folder to the status example cross-checks the signed ranking receipts against
a read-only PostgreSQL snapshot, detects repeated tables and reports page
ranges separately for every filter. The regular two-argument status command
avoids re-reading every file.

### Normal Chrome and monitored browser batches

Use the existing signed LPrior11 page 79 and an already enabled Chrome connection.
The worker waits up to 24 hours for Chrome approval, rejects separate profiles and locks the captures directory. Serial mode uses two seconds between releases. For the approved parallel run append `--approved-rps 10 --approved-in-flight 20`. All tabs share one request clock that ramps from 2 to 5 and then 10 requests per second. A stop on any tab stops dispatch across the pool. Leave access holds in place until reviewed.

```sh
native-ops athletic-browser --attach-chrome --project-env "$LOCAL_ENV" --captures "$CAPTURES" --port 26801
```

Use the registered loopback AthleticSignedBrowser service. Start with collect
input 1 and a unique idempotency key. Inspect the receipt before another batch.
A 403, challenge, authentication failure, Retry-After or rate limit stops dispatch.
Keep the worker under observation. Never run a second collector alongside it.

For discovery run the athletic_national_rankings example with plan, the project
environment path and the captures directory. After checking the new URL count,
use enqueue with the same paths and that count. This includes grades 9 through
12 for every listed division, restores untouched pages deferred by the former
2027–2030 filter, and keeps saved receipts. Menu combinations are discovery
targets. They do not establish that results exist.

### Rust-only Slate acquisition and coverage

The Rust-only path uses the existing SlateInventory service. Its public_page
handler accepts the JSON string "one-public-page" via loopback Restate. Use a
stable idempotency key per requested page. This handler shares the PostgreSQL
reservation with the browser queue. It takes only a pending ranking page, waits
12.5 seconds, sends one unauthenticated HTTPS GET with no redirect or retry and
requires the expected page number and actual result rows in the HTML.
It cannot run a JavaScript application or reuse a Chrome session. A missing
table, login, access challenge, Retry-After or non-200 response stops dispatch.
The phase stays stopped pending review, including after restarts. Preserve
running reservations after interruption until files and receipts are reconciled.
Never automatically reset an access hold. The browser command requires --attach-chrome.

The US high school selectors observed on 2026-12-17 are recorded in
`config/runs/athletic-us-hs-divisions.json`. Each reconciliation adds missing
sport, season, division and sex combinations to `slate_athletic.season_discovery`
without replacing earlier work. They still require event directories. These
entries are separate from URL jobs, and do not prove that any result exists.
The Seasons and Event coverage tabs distinguish available filters from saved
evidence. Observations and profile counts overlap across sources. Marks uses
the athlete ID and public result URL, falling back to the source URL when a
result link was absent. An appearance on a roster or list does not create a mark.

For an authorized bulk export, the local reconciliation accepts a normalized
UTF-8 CSV via `--bulk-csv "$LOCAL_FILE"`. This is the import contract of this
project. It does not assume a particular vendor download format. Use these
columns in order and one individual result per record.

```csv
athlete_id,name,team_id,school,state,sport,season,grade,division,event,mark,result_url
```

Use numeric provider IDs, two-letter US state, Outdoor, Indoor or XC, integer
season and grade 9 through 12, Boys or Girls, and a canonical public
https://www.athletic.net/result/ link without query parameters. Invalid rows
are reported by record number. Exact duplicates count once. Conflicting rows
for one result URL interrupt publishing so the conflicting evidence can be
reviewed. Keep input files immutable and provide a new operation key and new
workbook paths on refresh. Use the archived inputs plus the complete current
bulk file on each new reconciliation. The 2028 proof file is tied to its exact
source hash. For 2029 use a new Slate workbook and graduation year without the
2028 reviewed snapshot. The same comparison and export code applies.

### Direct JSON API rankings lane (`athletic_api_lane`)

Athletic.net rankings pages render a thin Angular shell with data loaded from
JSON endpoints. For pending `%/rankings/list/%` rows in
`slate_athletic.browser_pages`, `examples/athletic_api_lane.rs` queries the
JSON API directly without launching a browser:

- Event catalog: `GET https://www.athletic.net/api/v1/tfRankings/GetEventsTFRI?gender=f|m`
  (maps numeric event IDs to `short` codes; unknown `eventShort` values fall back to `100m`).
- Track & Field rankings: `POST https://www.athletic.net/api/v1/tfRankings/GetRankings`
  with `"reportType":"div"`, `"mode":"list"`, `"divListId"`, `"eventShort"`, `"gender"`,
  `"qParams":{"depth":100,"grades":[<grade>]}`, `"version":2`. Rows are in `groupedRankings[0]`.
- Cross Country rankings: `POST https://www.athletic.net/api/v1/xcRankings/GetRankings`
  with numeric `"distance"` (meters, not `eventShort`). Rows are in flat `rankings`.
- Signed-in cookies: unauthenticated `GetRankings` responses blur athlete names
  past rank 5 server-side (`blurred: true`). Store your local session cookie header
  in a `0600` file outside the repo (for example `~/.config/track-scrapper-v2/athletic.cookies`)
  and pass `--cookie-file`; never commit cookies or credentials.
- Optional `--proxy <url>` routes all API requests through an HTTP/SOCKS5 proxy.
- Validated pacing bounds: `--rps` in `2..=10` and `--in-flight` in `2..=8`.
- Known queue gotcha: `divListId=2021536` resolves to `division: null` (dead/team ID).

```sh
set -a && . ./.env.athletic && set +a
cargo run --example athletic_api_lane -- \
  --captures captures-athletic \
  --limit 500 \
  --rps 6 \
  --in-flight 6 \
  --cookie-file ~/.config/track-scrapper-v2/athletic.cookies
```

