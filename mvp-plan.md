# Recon MVP plan

Based on [deep-research-report.md](deep-research-report.md), the engine spike in [crates/recon-core](crates/recon-core/), the canvas spike in [crates/recon-canvas-spike](crates/recon-canvas-spike/) and the chat spike in [crates/recon-codex-spike](crates/recon-codex-spike/). This says what the first version is, how it is built, what it deliberately leaves out, and in what order to build it.

Revised 2026-12-23 for four decisions: an all-Rust app on GPUI, languages in the order Rust, Python, TypeScript/JavaScript with framework support later, Codex as the only model route, and strict limits on what is sent to the model. The engine spike's measured numbers replace the earlier guesses, the canvas spike's results settle the GPUI question, and the chat spike's results (2026-12-24) settle the Codex one.

## What the MVP is

Open a folder. Within seconds you get a calm, animated map of the codebase (crates or packages, then modules, then files), a guide rail listing its entry points and traced code paths, and a chat that answers by moving the map and citing source.

The structure is computed locally and costs nothing. The model is spent only on naming, narrating and answering.

Two tests decide whether the MVP works:

1. **Understanding.** A developer new to a repo can explain its main parts and follow one code path end to end after ten minutes, and gets better answers to architecture questions than grep plus raw chat gives them.
2. **Cost.** A typical answer uses well under half the tokens that plain Codex spends on the same question in the same repo, with an answer at least as good, and the app stays inside the resource budget below. The chat spike's one test question came in at 36%.

## Decisions

| Decision | Choice | Why |
|---|---|---|
| App | One Rust binary. UI in GPUI 0.3 with GPUI Kit 1.1 for panels, inputs, lists, markdown and the code view. No webview, no JavaScript | Your call. It also removes the web stack's memory and the bridge between two languages. The engine is already Rust, so the UI calls it directly |
| Structure source | Tree-sitter only | Zero setup, never runs repository code. Compiler-grade indexes (SCIP, rust-analyzer) stay a later upgrade lane |
| Store | One SQLite file per repo in the app data folder, never inside the repo | The report's default. Works as built |
| Text search | FTS5 over symbol names, the words inside identifiers, and doc comments. Full-text search runs live with ripgrep's libraries | Indexing all source text would roughly double the index |
| Embeddings | None in the MVP | The report says to add them only after measuring the lexical and graph baseline |
| Languages | Rust, then Python, then TypeScript/JavaScript. No framework analyzers yet | Your call. All three already extract and resolve in the spike |
| Model access | Codex only, through its app server, in an isolated thread that carries only Recon's instructions and tools | Your call. See "Model access" for the version requirement and the policy limit |
| Platform | macOS first | GPUI also targets Windows and Linux. The build turns on GPUI's `runtime_shaders` feature, which avoids needing Xcode's separately downloaded Metal Toolchain, and `font-kit`, without which no text is drawn on macOS |

## Architecture

```text
┌───────────────────── recon (one Rust binary) ─────────────────────┐
│  UI (GPUI + GPUI Kit)                                             │
│   Guide rail │ Canvas (custom element) │ Chat │ Code drawer       │
│                        ▲ direct calls                             │
│  recon-core            ▼                                          │
│   index    scan → hash → Tree-sitter → resolve → SQLite           │
│   query    projection, flows, search, outlines, neighbours        │
│   ai       Codex client, context broker, summary cache, meter     │
└───────────────────────────────────────────────────────────────────┘
                         │ JSON-RPC over stdio
                         ▼
              `codex app-server` (the user's own install and login)
```

`recon-core` is a library with a thin CLI (`recon index`, `search`, `outline`, `sym`, `trace`, `dump`). The app and the CLI share it.

### Index

As built in the spike:

1. Walk the tree, respecting `.gitignore`, skipping vendored, generated, minified and oversized files.
2. Skip files whose size and modified time are unchanged. Hash the rest. An unchanged hash means no work.
3. Parse changed files with Tree-sitter on half the cores. One pass per file extracts symbols, imports, references and doc comments, then the syntax tree is dropped.
4. Resolve references to symbols, per language:
   - **Rust.** Crates from `Cargo.toml`, modules by path, `use` bindings, re-exports and globs, `impl` blocks, trait default methods, `self`, and receivers whose type is written down: parameters, `let` bindings, struct fields, and the declared return types of the calls that produced them.
   - **Python.** Dotted and relative imports, bindings, `__init__` re-exports, `self`, `cls` and `super()` through base classes.
   - **TypeScript/JavaScript.** Relative specifiers, tsconfig `paths`, workspace packages, export and re-export chains, `this` and `super`.

Still to build: the file watcher, and resolving only what a change touched (see "Resource budget").

Every edge records how it was derived:

| Provenance | Example | Shown as |
|---|---|---|
| Resolved | `foo()` where `foo` is an imported binding, or `s.save()` where `s: &Store` | Solid line |
| Self | `self.flush()` found on the enclosing type or its bases | Solid line |
| Type-level | A path that reaches a type but not the specific member | Solid line to the type |
| Name match | `x.release()` where exactly one `release` is visible from this file | Dashed line |
| Inferred | Model-proposed domain grouping | Tinted, labelled as inferred |

References the engine cannot place are counted, not drawn: several candidates (ambiguous), ubiquitous method names such as `get` or `len` (common), and names defined outside the repository (external).

### Schema

As built: `files`, `symbols`, `imports`, `refs`, `edges`, `file_deps`, `symbols_fts`, `meta`. To add for the app: `groups` (package, module, domain), `entrypoints`, `flows` (computed lazily), `summaries` (keyed by input fingerprint, model and prompt version), and `layout` (saved positions, so the map stays put).

### Projection: what the canvas shows

The canvas never shows the raw symbol graph. It shows three levels, built without a model:

- **System.** Cargo workspace members, Python packages, JS workspaces, or top-level directories when there are none. Around 5 to 20 nodes.
- **Module.** Directories and files inside one package, with import edges lifted and weighted. `file_deps` already holds these.
- **File.** Symbols inside one file, with call edges.

Domains ("Auth", "Billing") are an optional model-proposed layer over the System level, always marked as inferred.

### Guide: entry points and flows

Both lists are computed without a model:

- **Entry points.** Rust: `fn main`, `[[bin]]` targets, library roots. Python: `if __name__ == "__main__"`, `__main__.py`, `[project.scripts]`. JS: `bin`, `main` and `scripts` in `package.json`.
- **Flows.** From an entry point, or from any function the user picks, a bounded walk along call edges that stops at a boundary: a database client, an outbound HTTP call, a queue, the filesystem. Boundaries are recognised from imports of known libraries. Name-matched hops stay dashed, so a flow never claims more than the index knows.

**Routes are deferred** with the framework analyzers (axum and actix, FastAPI, Flask and Django, Next.js and Express). The guide rail gets its Routes section when those land.

## Interface

Left: the **guide rail** (Start here, Entry points, Flows, Domains). Centre: the **canvas**. Right: **chat**. A **code drawer** slides in when you drill down.

Principles for the calm feel:

- **Quiet by default.** At rest the map shows nodes and only the strongest edges. Hovering or focusing a node reveals its connections. A flow draws itself as one animated path while everything else dims.
- **The map stays put.** Positions are saved per repo, so the Auth module is in the same place tomorrow. Expanding a node grows it in place and neighbours move aside smoothly.
- **One motion language.** Camera moves and node transitions share one easing and a 300 to 500 ms range. Reduced-motion settings are respected.
- **Never more than about 200 nodes on screen.** This keeps the picture readable.
- **Labels rest during a zoom.** While the zoom level is changing, labels become soft bars; they fade back as text 120 ms after the camera settles. Pans keep real text. The reason is in the next section.

The chat drives the canvas. Answers cite entities as chips that highlight on hover, and the model has one presentation tool (`show`) so that "how does checkout work?" moves the camera along the real path while it explains.

**Tours** are a path through the graph plus narration. The path comes from the index. The model narrates every stop in one call.

**Line-by-line walkthrough** is on demand for one symbol: one call returns ordered steps (line range plus a note), the code drawer spotlights each range in turn, and the result is cached by content hash.

### What GPUI gives us and what it does not

| Part | Plan | Risk |
|---|---|---|
| Panels, splitters, lists, inputs | GPUI Kit's dock, resizable panels, virtual list, input | Low |
| Chat | GPUI Kit's markdown view, which fades in streamed text | Low |
| Code drawer | GPUI Kit's Tree-sitter editor in read-only mode, with range decorations for the walkthrough spotlight | Low |
| Canvas | A custom GPUI element that we write. Pan, zoom, hit testing, edges and animation are ours | Medium, down from high after the spike |
| Graph layout | Our own: pack children inside each group, order groups by dependency direction, persist the result. I have not surveyed Rust layout crates | Medium |

**The canvas spike says yes.** GPUI has no transform that applies to a whole subtree, so the canvas computes every position, size and font size by hand each frame. That turned out to be cheap: with 180 nodes, 300 curved edges and 372 labels it held 60 fps through zoom, tour, expand and pan on an M3 MacBook, with 3 to 5 ms of paint time per frame on average.

Text during zoom was the open question. GPUI caches glyphs by exact font size and cannot scale a cached glyph, so each zoom step rasterises the text again. The spike tried four ways to draw it:

| Text while zooming | Paint, average / worst | Memory under continuous zoom | How it looks (measured from stills) |
|---|---|---|---|
| Exact size every frame | 5.3 / 10.2 ms | Climbs, then swings between 255 and 430 MB; one run reached 579 MB | Grows smoothly but hops one device pixel against its box now and then |
| Size snapped to steps | 3.4 / 7.8 ms | Flat near 116 MB | Holds, then pops. One step was 27% larger |
| **Bars while zooming, text at rest** | **2.7 / 6.2 ms** | **Flat near 111 MB** | **Nothing to shimmer** |
| Vector outlines | 4.6 / 7.2 ms | Flat near 550 MB | Glides smoothly, but dropped frames on expand and needs its own font reader with no shaping or fallback fonts |

**Choice:** bars while the zoom level changes, exact-size text at rest and during pans, and bars below about 3.5 px font size. If losing labels during a 400 ms camera flight feels wrong in use, the fallback is exact size every frame, which holds 60 fps at the cost of the pixel hops and the memory swings.

What the spike did not settle:

- **Nobody has watched it move.** The text findings come from stills taken in small zoom steps. Run `cargo run --release -p recon-canvas-spike` and judge it by eye before Phase 2.
- **Pinch and real trackpad scrolling** are wired but were only driven with synthetic events.
- **120 Hz displays.** Average paint fits an 8.3 ms frame; the 10 ms worst cases would not.
- **Occasional dropped frames.** An earlier run showed 0 to 4 per phase in every mode, some right after a 1 ms paint, which points outside the canvas code. The cause was not found.

Other GPUI behaviour to design around: boxes and text baselines snap to whole device pixels independently (curves do not), an inactive window is capped at 30 fps by default, and the glyph cache is cleared whole at 16,384 entries.

GPUI is pre-1.0 and its API still breaks between releases. GPUI Kit pins one exact GPUI version, so upgrades move both together.

## Model access: Codex only

Recon starts the user's installed `codex app-server` as a child process and talks JSON-RPC to it over stdio. That needs no HTTP client and no second async runtime.

Each chat runs in an **isolated thread**. From Codex 0.179.0, `thread/start` accepts `isolatedDynamicTools: true`, which creates a thread with no inherited instructions, no MCP servers and no built-in tools. Recon supplies its own `baseInstructions`, `developerInstructions` and tool list, and answers each tool call in-process from the index.

**The chat spike confirms this works.** The same question was asked three ways about ripgrep, at medium reasoning effort, on the default model (`gpt-6.3-astra`):

| Thread | Input for a one-word reply | Model requests | Input tokens, total | Of which uncached | Output tokens |
|---|---|---|---|---|---|
| Plain Codex, as configured on this machine | 16,820 | 4 | 81,502 | 12,623 | 979 |
| Recon's tools on a normal thread, Codex's own tools switched off by config (0.178.0) | 11,660 | 7 | 109,009 | 18,859 | 691 |
| **Isolated thread with Recon's tools (0.180.0)** | **530** | 7 | **28,969** | **8,384** | 844 |

- **Fixed cost.** An isolated thread starts at 530 tokens. A default thread starts at 16,820, because it carries Codex's own instructions, the user's `AGENTS.md`, and tool definitions from 13 MCP servers.
- **Per answer.** The isolated thread used 36% of plain Codex's input tokens and two thirds of its uncached input. Both answers named the same call path. All 21 file-and-line citations in the isolated answer were checked against the source and are correct.
- **Config switches are not enough.** On 0.178.0, turning Codex's tools off by config still started every MCP server, ran two hooks and loaded `AGENTS.md`. Isolation is a hard requirement, not an optimisation.

Limits of this result: one question, one repository, one run of each, and the model's output varies from run to run. Codex reported zero reasoning tokens in every run, which I have not explained.

Things to know:

- **Version.** Recon requires Codex 0.179.0 or later and checks on start-up: the server must echo `isolatedDynamicTools: true`, and 0.178.0 does not. This machine now has 0.180.0. The flag is marked experimental, so it may change.
- **Sign-in.** Recon reuses the existing Codex login and never reads, stores or forwards the token. Codex can also be signed in with an API key, which gives a pay-per-token path with no extra work on our side. Not yet tested.
- **Usage.** Codex reports input, cached input and output tokens after every model request. That feeds the meter.
- **Start-up.** An isolated thread answered a one-word question 3.7 s after the process started. A long-lived app server should be faster per question; not yet measured.
- **Policy.** OpenAI's app-server docs say: "App-server authentication has never been permitted for commercial or hosted services." By the research pass's reading of the same page, local and open-source apps are tolerated and OpenAI points product builders to a "Sign in with ChatGPT" partner programme with a waitlist. So this route fits a free local tool. **If Recon is ever sold, it needs that programme or an API-key-only mode.** Read the page yourself before any release.

Out of the MVP by decision: Claude, direct API keys for other providers, and serving Recon's tools over MCP to an outside agent.

## Keeping context small

The rule: the model sees handles and outlines, and asks for source only by exact span. Every limit below is enforced by the engine, not requested in the prompt.

**Fixed overhead per thread**

- Recon's instructions and tool definitions together: measured at 530 tokens with five tools (`search`, `trace`, `neighbors`, `outline`, `read`). The sixth, `show`, is not built yet.
- A repo map of 1,000 tokens or less: the System-level nodes with one line each.
- These three come first and never change during a thread, so Codex's prompt cache covers them.

**Per tool result**

Every tool except `search` takes up to three items per call, so several lookups cost one round trip.

| Tool | Returns | Cap per item | Measured |
|---|---|---|---|
| `search` | Signature and location per hit | 8 hits | 62 to 146 tokens for 4 to 5 hits |
| `trace` | The call tree below a function, as deep as fits | 500 tokens | 236 to 577 tokens |
| `neighbors` | What a symbol calls and what calls it, with provenance marks and "+N more" | 10 per side | About 200 tokens |
| `outline` | A file's symbols. Drops docs, then private members, as the budget tightens | 500 tokens | 495 tokens for a file of 4,322 |
| `read` | Source for one symbol or line span, from indexed files only | 60 lines | 130 to 690 tokens |
| `show` | Moves the canvas. Returns "ok" | 5 tokens | Not built yet |

**Fewer, fuller round trips.** The spike's first tool set returned one small thing per call. The model spent its six calls on single lookups and gave an incomplete answer, where plain Codex batched several greps into one shell command and answered fully. Adding `trace` and three-item batching fixed that. The lesson for every later tool: shape it so one call can settle a whole sub-question.

**Per question**

- **Start from where the user is.** The selected node and visible module become a header of 300 tokens or less, so many questions need one tool call or none.
- **No repeats.** The engine keeps a ledger of what this thread has already been shown. Asking again returns a ten-token pointer instead of the content. Built in the spike.
- **Hard stop.** At most 6 tool calls and 8,000 tokens of tool results per question. At the limit the model must answer from what it has. Built in the spike. In every run the model used all six calls, so the cap is what sets the cost: the test question drew 6,820 tokens of tool results. Whether four calls would answer as well is worth testing.
- **No whole files, ever.** There is no tool that returns one.

**Per conversation**

- A thread continues for follow-ups until its input passes about 15,000 tokens. Then Recon starts a fresh thread from a recap it builds itself without a model call: the questions asked, the symbols cited, and the first sentence of each answer.
- Cards and tour narration run at low reasoning effort. Chat uses what the user picks.
- Every generated card, tour and walkthrough is keyed by the fingerprint of its inputs, so unchanged code never costs twice.

**Visible**

- Each answer shows its tokens (new, cached, output). A session total and an optional cap sit in the status bar. A "what was sent" inspector shows the exact context of any turn.

Still to measure: the same comparison over ten or more questions across the three languages, follow-up questions in one thread, and the cost of cards and tours.

## Resource budget

Measured on an Apple Silicon Mac, release build, 4 threads, cold cache:

| Repo | Main language | Files | Lines | Cold index | Peak memory | Index on disk | Edit one file | Reopen, no changes |
|---|---|---|---|---|---|---|---|---|
| ripgrep | Rust | 105 | 59 K | 0.1 s | 27 MB | 1.7 MB | not measured | 2 ms |
| cal.com | TypeScript | 5,026 | 555 K | 1.0 s | 65 MB | 13 MB | not measured | 69 ms |
| django | Python | 2,986 | 543 K | 1.2 s | 94 MB | 21 MB | 0.7 s | 69 ms |
| zed | Rust | 1,846 | 1.68 M | 2.9 s | 230 MB | 55 MB | 1.7 s | 26 ms |
| vscode | TypeScript | 15,660 | 5.55 M | 19 s | 464 MB | 211 MB | 13 s | 183 ms |

Against the earlier targets:

| Measure | Earlier target | Result | Now |
|---|---|---|---|
| Cold index, 5,000 files | Under 30 s | 1 s | Met with room to spare |
| Symbol search | Under 100 ms | 0.3 to 8 ms | Met |
| Index size | About 5% of source | 77% to 111% of source | **The 5% guess was wrong.** New target: half the source size or less |
| Update after one edit | Under 1 s | 0.7 s to 13 s | **Missed on large repos** |
| Memory while indexing | Under 250 MB | 27 to 464 MB | Missed only at vscode's size |
| App bundle | Under 30 MB | Canvas spike binary: 11 MB, 8 MB stripped. The engine CLI is separate and not yet added in | On track |
| Idle memory | Under 250 MB | Canvas spike alone: 124 to 138 MB, with no panels, code view or open index | Plausible, not yet shown for the whole app |

What fixes the misses:

- **Index size.** References are the largest table. Packing them into one compressed blob per file, and doing the same for imports, would bring the five repos to 50% to 80% of source. Also reading signatures and docs from the source file instead of storing a copy brings them to 37% to 58%. These are estimates from compressing the real data, not a built feature. In absolute terms the index is already modest: 55 MB for 1.7 million lines.
- **Update after an edit.** Parsing the changed file takes about 0.1 s. The rest is that every change re-resolves the whole repo. Resolving only the changed file and the files that depend on it removes that.
- **Memory.** vscode's peak comes from the resolver holding every symbol in memory at once (122 MB before that step). Resolving one package at a time bounds it.

### How much of the call graph is solid

Share of in-repo references that are resolved by a rule rather than matched by name or left ambiguous:

| Repo | Language | Solid | Name match | Ambiguous |
|---|---|---|---|---|
| ripgrep | Rust | 85% | 496 | 470 |
| vscode's Rust code | Rust | 82% | 545 | 203 |
| zed | Rust | 56% | 55,542 | 43,959 |
| django | Python | 71% | 12,836 | 10,381 |
| cal.com | TS/JS | 80% | 2,915 | 2,339 |
| vscode | TS/JS | 64% | 120,140 | 152,489 |

Reading declared types and return types took Rust from 50% to 84% on ripgrep and from 43% to 56% on zed. The chat spike then exposed two gaps, both fixed, which brought ripgrep to 85%: `extern crate a as b` was not followed, which cut every flow at ripgrep's crate boundary, and name-only matches from shipping code into test files were being drawn. The other repos have not been re-measured since. Zed is a hard case: heavy generics, closures and handle types whose inner type is never written at the call site.

Two limits on these numbers. They measure how an edge was derived, not whether it is right. I checked 16 sampled Rust edges against their call sites and all 16 matched, which is a small sample from one repo. Name-matched edges have not been checked at all.

## Build order

**Phase 0. Three spikes.**

- *Engine.* **Done.** Results above. Six end-to-end tests pass.
- *Canvas.* **Done.** GPUI holds 60 fps on a map of 180 text-bearing nodes, with labels shown as bars during zoom. Still owed: a look at it in motion by a person, real pinch input, and a 120 Hz display.
- *Chat.* **Done.** An isolated Codex thread starts at 530 tokens against 16,820 for a default one, and answered the test question as well as plain Codex for 36% of the input tokens. Still owed: more questions, more repos, follow-ups.

**Phase 1. Engine hardening.** Packed references, change-scoped resolving, the file watcher, groups, entry points, flows. Done when a single edit updates in under a second on zed and the index is under half the source size.

**Phase 2. Map.** The spike's canvas rebuilt on real index data: projection, three zoom levels, saved layout, the motion language. Done when a stranger can open a repo and name its main parts with no model call.

**Phase 3. Guide.** Entry points, flows, flow playback, code drawer. Done when clicking an entry point plays its path to a boundary.

**Phase 4. AI.** The spike's Codex client made long-lived and streaming, the six tools, context broker, cards, tours, meter and inspector. Done when the two MVP tests pass.

**Phase 5. Depth and packaging.** Line-by-line walkthrough, signed macOS build.

## Left out on purpose

In rough order of when to revisit:

1. **Framework analyzers and routes.** axum, actix, FastAPI, Flask, Django, Next.js, Express.
2. **What changed.** A map diff since your last visit or between commits. This is the most direct answer to "I don't understand what the agent just built". File hashes already support it.
3. More receiver typing: closures, generics with trait bounds, TypeScript annotations, Python type hints.
4. Compiler-grade precision (rust-analyzer or SCIP) for call edges.
5. Other model routes: Claude, direct API keys, Recon as an MCP server for outside agents.
6. Embeddings for concept questions, if measurement shows lexical plus graph falls short.
7. Go, Java, Swift, Kotlin.
8. Learning features, commit snapshots, multi-repo, runtime traces, Windows and Linux.

## Risks

- **Canvas feel.** The spike showed GPUI is fast enough, but its text findings come from stills, not from watching. Labels turning to bars during every zoom may read as calm or as flicker. Mitigation: judge the spike by eye before Phase 2; exact-size text is the fallback. A webview for the canvas is no longer expected to be needed.
- **Smoothness beyond the test machine.** Unexplained occasional dropped frames, and no 120 Hz measurement. Mitigation: test on a ProMotion display early in Phase 2 and keep worst-case paint under 8 ms.
- **Rust call resolution on generic-heavy code.** 56% solid on zed means many dashed hops in its flows. Mitigation: more receiver typing first, then the compiler-grade lane.
- **Codex terms.** The app-server route is not permitted for commercial or hosted products. Mitigation: decide early whether Recon will be sold. If so, apply to the partner programme or plan an API-key mode.
- **Experimental Codex flag.** `isolatedDynamicTools` could change or be removed, and without it a thread costs about 30 times more before the question is even read. Mitigation: keep the Codex client behind one small interface, pin a tested version range, and refuse to start a chat on a server that does not confirm isolation.
- **One-question evidence.** The 36% figure comes from a single flow question on a well-resolved Rust repo. Questions the index answers badly (zed's generic-heavy code, concept questions with no symbol to start from) may cost more or answer worse. Mitigation: a fixed set of test questions per language, run before and after every change to the tools.
- **GPUI churn.** Pre-1.0, breaking releases. Mitigation: pin GPUI and GPUI Kit together and upgrade on purpose.
- **Layout stability.** Automatic layout tends to reshuffle on every change. Mitigation: lay out each group's children inside the group and persist positions.

## Sources checked

- [GPUI](https://gpui.rs/) and its [repository](https://github.com/zed-industries/gpui): version, rendering model, animation and input APIs
- [GPUI Kit](https://github.com/longbridge/gpui-kit): components, pinned GPUI version
- [Codex app server](https://developers.openai.com/codex/app-server): thread and turn methods, token usage events, the authentication policy sentence
- The Codex source and JSON schema for 0.178.0 and 0.180.0: `isolatedDynamicTools` and its requirements
- The five repositories in the tables, shallow-cloned on 2026-12-23
- The canvas spike's own measurements, taken on an M3 MacBook with a 60 Hz panel
- The chat spike's runs against Codex 0.178.0 and 0.180.0 on 2026-12-24
