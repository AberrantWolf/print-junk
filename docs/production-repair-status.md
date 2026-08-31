# Production correctness repair — implementation ledger

Status: **substantial implementation, incomplete repair** (2026-08-31, macOS
ARM64). This is not production sign-off and does not claim all eight review
findings or every agreed invariant are closed. Existing work is preserved in
this implementation checkpoint. The user authorized a local checkpoint commit;
no branch publishing, fork publication, pushes, tags or renderer replacement
are included.

## Implemented in this checkpoint

### Production geometry and signatures

- Regression cases first exposed dropped pages, negative printable clearance
  and accepted missing finished-page content. Shared `SignatureOptions`, policies
  and `PlannedSignature` records now drive allocation/order/creep/collation/stats.
  Whole-book and tail balancing, minimum overrides and all five agreed 100-page
  schedules pass; folio/quarto/octavo allocation is exercised exhaustively.
- Manual creep reaches the same entered total in each actual signature; caliper
  uses actual nesting; single-sheet signatures have zero creep with a diagnostic.
- Source Form BBox stays in source coordinates. Quarter-turn normalization lives
  in pdf-units; each placement owns its full normalized-source-to-sheet matrix.
  Rendering consumes that matrix, source snapshot and planned mark primitives.
- Transformed source coverage drives preflight. Missing finished-page content is
  non-waivable. Raw source bleed, transformed supplied bleed and effective output
  bleed are distinct; accepting a shortfall does not turn it into sufficient bleed.
- Artwork, bleed and stroked marks fit the printable-area exclusion on both
  duplex faces. Orientation uses that same fit. Removed fixed-width overpainting
  and text-object deletion from bleed repair.
- Raster dimensions/allocation are checked before rendering (512 MiB ceiling).
  ToUnicode inspection is token-aware and filter decoding is bounded to 16 MiB
  per stage, before expansion allocation; malformed/unsupported decoding fails
  explicitly. Signature planning has a generous one-million-page safety limit.
- Ownership is split across config/legacy schemas, immutable source analysis,
  signature allocation, placement planning, marks, preflight, statistics and
  rendering. Placement planning still needs further simplification.

### Publication model and approvals

- pj-document owns source-qualified item/section/generated IDs, complete source
  section ranges, edit resolution and shared immutable asset storage. Exclusion
  removes bodies and descendants; title/level changes retain original ownership.
  Ambiguous legacy edits and duplicate IDs are retained/reported, not discarded.
- Removed parallel semantic edit resolvers and CSS-only exclusion policy.
  The HTML adapter applies resolved heading annotations without redefining
  hierarchy. Intra-document and cross-document links receive qualified targets.
- Generated contents, title pages, intentional blanks and page breaks are typed
  items. Whole-item insertion/replacement and generated inclusion/order work.
  Title pages do not fall through to source-asset lookup.
- Focus proofs resolve current edits before taking a local slice. Full and focus
  output fixtures verify excluded bodies/children, renamed headings and generated
  title content; pagination remains explicitly local.
- Removed drop-cap lowercasing and character-count paragraph splitting. Detected
  drop-cap and raster-fit presentation fallbacks carry specific approval IDs bound
  to source fingerprint, layout/edit settings and renderer version. GUI/CLI
  production paths require the corresponding approvals. No blanket acceptance
  bypass was added. Source errors and invalid physical geometry are non-waivable.
- These changes do **not** establish complete publisher compatibility or content
  completeness; see the open items and measured renderer failure below.

### Work ownership, sources and persistence

- Shared session/request/revision/destination/lane envelopes govern progress,
  errors, completions and viewer handoff. Sessions survive mode-state replacement.
  Preview/import/focus/export/save lanes are independent; exports do not cancel
  previews. Removed global preview counters and recursive unrelated command drains.
- Stale sessions cannot install viewer documents or hand off into a new project.
  Superseded viewer documents are closed; presentation ordering also rejects late
  import viewer loads after a newer preview. Expensive publication jobs are bounded.
- Immutable PDF snapshots share identity, fingerprint, bytes and parsed metadata
  across analysis, preview and export. Explicit reload/export rechecks source bytes;
  same-path replacement fails approval/preview matching. Local EPUB production
  also checks source content; embedded EPUB restoration remains offline-capable.
- New desktop-only pj-project owns GUI-independent DTOs, version-first JSON/RON
  migrations, archive validation/hashing and portable blobs. GUI adapters capture
  immutable inputs directly, never via payload-dropping serialization. Removed
  the old GUI archive implementation and duplicate GUI snapshot methods.
- One FIFO background archive worker handles reads/compression/hashing/writes.
  Atomic sibling-temp replacement preserves existing files on failure. Save
  completion marks clean only if captured inputs still match; later edits remain
  dirty. Preview reports/inspector state do not dirty the input fingerprint.
- Explicit archives retain editable text, pasted flashcards, import assets and EPUB
  package bytes when embedding is enabled. Reference-only saves disclose omitted
  buffers; automatic eframe persistence remains payload-free. Plain-text reload
  and pasted-flashcard restoration now use worker commands.
- pj-storage centrally stages multi-file output roles and promotes them only after
  all writes succeed; it attempts rollback and reports unrecovered paths.

### Reproducibility and migration

- Imposition configuration is v3; project format is v6. Version probes precede
  schema decoding for explicit JSON/ZIP projects and automatic RON sessions.
  v2 imposition becomes PadToSize; new jobs remain Balanced. Manual margins retain
  their values and require review under the stricter exclusion interpretation.
- Fixed a pre-existing PageStart RON round-trip defect, preserving old bare
  recto/verso values without rewriting text inside strings/comments. Portable
  source blobs and unresolved structural edits survive migration.
- Narrow vendor ignore exceptions expose required Fulgur source, tests, license,
  provenance and existing patch. No new Fulgur patch was introduced. Removed a
  clean-source build dependency on an untracked/private sample PDF by generating
  the import regression's vector fixture in its test.
- README/AGENTS describe portable saves, current CLI flags and module ownership.
  Historical imposition diagrams are explicitly not certified production
  instructions; their complete replacement is still pending.

## Verification evidence

Completed locally during this implementation:

- `cargo clippy --workspace --all-targets --locked -- -D warnings`.
- `cargo test --workspace --locked` (including project DTO/archive/legacy-session
  tests, job ordering, source replacement and production regressions).
- Desktop workspace builds with and without default features.
- `cargo build -p print-junk-gui --target wasm32-unknown-unknown --no-default-features --locked`.
- Isolated source-copy `cargo check --workspace --all-targets --locked --offline`
  with implementation files/vendor sources but no user samples. This check was
  performed before the checkpoint commit, not from a committed clean checkout.
- A fresh final source copy also passes `cargo build --workspace --locked
  --offline`; user samples and scratch outputs are absent. Vendor application
  builds are reproducible, but upstream vendor-only unit tests still reference
  an external `examples/.fonts` fixture. That separate packaging gap is recorded
  in `vendor/fulgur/PRINT_JUNK_PATCH.md`; the retained WOFF2 fixture now has its
  matching OFL license alongside it.
- All eight Poppler corner-marker checks pass: raw origins, inherited Rotate
  0/90/180/270 and UserUnit 1/2; independent assertions verify physical size and
  all four corner colors. Reusable checker: `tools/renderer-evaluation/check_coordinates.py`.
- Four publication PDFs pass independent pypdf text checks. Poppler page images
  were visually reviewed for retained/excluded body text, renamed headings and
  separate title/body pages in both current output paths.

Native CI configuration now includes Linux x64, Windows x64, macOS ARM/Intel,
WASM compilation and independent PDF fixture jobs. **These remote jobs were not
run**; no push or workflow dispatch was authorized. Runner labels were checked
against [GitHub's runner reference](https://docs.github.com/en/actions/reference/runners/github-hosted-runners).
Compilation is not evidence that the deferred browser-filesystem workflows work.

## Renderer evaluation — recommendation, replacement still unapproved

Follow-up evaluation now recommends a bundled WeasyPrint worker after comparing
18 source documents from nine local unencrypted EPUBs and eight synthetic cases.
An actual macOS ARM bundled-runtime prototype runs locally. Native MathML,
oversized figures, whole-book completeness and signed cross-platform packaging
remain gates; the application backend is unchanged. See the updated
`docs/renderer-evaluation.md` and anonymous `decision-2026-08-31.json` metrics.

The following table preserves the **initial** synthetic baseline, not the later
font-controlled comparison:

See `docs/renderer-evaluation.md` and
`tools/renderer-evaluation/baseline-2026-08-31.json`. Initial synthetic findings:

| Candidate | Nested 300-token paragraph | Physical dimensions |
| --- | --- | --- |
| Patched Fulgur 0.40.0 | 12 tokens missing, 3 pages | Within 0.1 pt |
| Upstream Fulgur 0.40.0 wheel | Raw text present but 1,879 characters off-page; visually blank first page | Within 0.1 pt |
| WeasyPrint 69.0 | All tokens present and on-page, 4 pages | Within 0.1 pt |
| Chrome 151 + Paged.js 0.4.3 | All tokens present and on-page, 4 pages | Height short by about 0.236 pt |

WeasyPrint is the strongest initial candidate, not an approved replacement.
The current patched backend's content loss is non-waivable; passing ordinary
workspace tests does not certify publisher output. Candidate execution stayed
local; no user books were uploaded. Timing/peak-RSS samples are exploratory,
not optimized cold/warm or packaging benchmarks.

## Required work still open

1. Finish the renderer matrix with licensed/local books, fonts/math, CJK/RTL,
   floats/tables/SVG, links/anchors, mirrored starts, intentional blanks and mixed
   layout. Measure bounded memory, cancellation, offline resource enforcement,
   optimized performance and native bundle/signing costs. Deliver the final
   recommendation; replacement remains blocked on explicit approval.
2. Implement source-range insertion/replacement inside reading-order items and
   insertion relative to generated nodes. Current unsupported operations fail
   explicitly; they are not implemented by silently moving file boundaries.
3. Finish effective generated-node properties and GUI structure unification.
   Remove UI-only generated-row policy. Split/cached lightweight resolution must
   avoid materializing/fingerprinting an entire publication on every UI frame.
4. Replace heading-title matching with stable PDF destinations for physical
   anchors; align focus approval contexts with whole-book approval records.
   Finish shared binding/page-start interpretation and rich EPUB math helpers.
5. Detect all required publisher presentation degradations and missing-content
   failures. Current approval detection covers only known drop-cap/raster-fit
   transformations, not every unsupported construct or renderer content loss.
6. Complete publication-wide immutable snapshots and invalidation signaling.
   Finish exact edit-revision ownership (some lanes currently use request IDs),
   broader deliberately reordered GUI completion tests and project worker
   failure/cancellation lifecycle tests. Further reduce frame-time dirty-state
   work and remove remaining obsolete UI serialization surfaces.
7. Add independent physical fold/duplex registration fixtures across all formats,
   scaling/alignment/bleed combinations and actual production documents. Replace
   historical diagrams with validated conventions, not merely current planner
   tables. Test promotion rollback failure injection and all migration fixtures.
8. Finish final clean-checkout/native CI/release verification, visual fixture
   coverage and documentation. Existing source-copy checks do not substitute
   for native builds/signing on every supported platform.

The repair is not complete while these items remain. No backend replacement
approval has been inferred from approval to implement the other repairs.
