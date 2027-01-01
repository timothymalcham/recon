# Recon MVP plan

Based on [deep-research-report.md](deep-research-report.md), the engine spike in [crates/recon-core](crates/recon-core/), the canvas spike in [crates/recon-canvas-spike](crates/recon-canvas-spike/), the chat spike in [crates/recon-codex-spike](crates/recon-codex-spike/) and, from Phase 2, the app itself in [crates/recon-app](crates/recon-app/). This says what the first version is, how it is built, what it deliberately leaves out, and in what order to build it.

Revised 2026-12-23 for four decisions (2026-12-24 for the Phase 1 results, 2026-12-25 for the resolver's memory, 2026-12-26 for the Phase 2 results): an all-Rust app on GPUI, languages in the order Rust, Python, TypeScript/JavaScript with framework support later, Codex as the only model route, and strict limits on what is sent to the model. The engine spike's measured numbers replace the earlier guesses, the canvas spike's results settle the GPUI question, and the chat spike's results (2026-12-24) settle the Codex one.

## What the MVP is

Open a folder. Within seconds you get a calm, animated map of the codebase (crates or packages, then modules, then files), its entry points, database tables and traced code paths on the same canvas, and a chat that answers by moving the map and citing source.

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
│   Canvas (custom element): map, pages, paths │ Code and Ask       │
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

`recon-core` is a library with a thin CLI (`recon index`, `watch`, `verify`, `entries`, `flows`, `map`, `search`, `outline`, `sym`, `trace`, `dump`). The app and the CLI share it.

### Index

As built:

1. Walk the tree, respecting `.gitignore`, skipping vendored, generated, minified and oversized files.
2. Skip files whose size and modified time are unchanged. Hash the rest. An unchanged hash means no work.
3. Parse changed files with Tree-sitter on half the cores. One pass per file extracts symbols, imports, references and doc comments, then the syntax tree is dropped.
4. Resolve references to symbols, per language:
   - **Rust.** Crates from `Cargo.toml`, modules by path, `use` bindings, re-exports and globs, `impl` blocks, trait default methods, `self`, and receivers whose type is written down: parameters, `let` bindings, struct fields, and the declared return types of the calls that produced them.
   - **Python.** Dotted and relative imports, bindings, `__init__` re-exports, `self`, `cls` and `super()` through base classes.
   - **TypeScript/JavaScript.** Relative specifiers, tsconfig `paths`, workspace packages, export and re-export chains, `this` and `super`.

5. After an edit, resolve only what the change can reach. Each file carries two fingerprints: one of the names it declares, one of everything other files can see of it (signatures, visibility, imports, base classes). A body edit changes neither, so only that file is resolved again. A change to what a file declares also resolves the files that depend on it, the files with edges into it, and every file that mentions a name that was added, removed or redeclared. Each file keeps a small filter of the names it mentions, so that last set is found without reading any references. A changed glob import or base class, a changed manifest, or a change touching most of a language's files resolves that language in full.
6. `recon watch` keeps the index in step with the working tree: file events are gathered until the tree has been quiet for 150 ms, then applied as one batch. Symbols stay in memory between batches and are released after 45 s without one. A changed manifest or ignore file, a moved directory or a very large batch falls back to the full walk.

**An updated index equals a fresh one.** This is the property the whole phase rests on, so it is checked rather than assumed. `recon verify` rebuilds the index from scratch and compares every edge, file dependency, boundary mark, per-language count, entry point and package. Checked after each of seven kinds of edit (shifted lines, body edit, added function, renamed function, dropped import, new file, deleted file) on all five test repositories. Getting there meant removing every place the resolver chose between candidates by row id or hash-map order: ties now break by file path and position, the cache for re-export chains no longer keeps answers that depended on which question came first, and two crates that share a name (zed has a test fixture named `gpui`) are kept apart instead of merged.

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

As built (schema version 13; an index with another version is rebuilt on open). Versions 4 and 5 changed no table: the Python and TypeScript extractors record more (see "Guide", and calls through `bind`, `call` and `apply`), so an index made by an older build has to be made again. Version 6 added `routes`. Version 7 changed no table: variables and classes record what they hold (Phase 8). Version 8 changed no table: more files count as test code (Phase 11). Version 9 changed no table: a lazy import and a component wrapper record what they lead to (Phase 12). Version 10 added `asks`, the places in a file that seem to name a database table, and `tables`, what the resolver makes of them (Phase 13). Versions 11 to 13 changed no table: what is recorded of names, test code and imports did (Phases 17 and 18):

- `files`: path, language, size, modified time, hash, the two fingerprints, per-file resolve counts, and the contiguous range of symbol ids the file owns.
- `symbols`: one row each, because they are looked up by id and name. Signatures and doc comments are not columns: they sit in one compressed blob per file (`file_text`).
- `file_refs`, `file_head`: every reference, and the imports and base classes, as one compressed blob per file. `file_head` also holds the filter of mentioned names.
- `edges`, `file_deps`, `boundaries`: what the resolver derives. Edges are keyed by the symbol they start in. Since version 3 a file dependency carries two counts: uses the resolver established (imports and resolved references) and uses that rest on a matching name alone. The map is laid out by the first kind only; the second appears only as dashed lines on the item under the pointer.
- `routes`: what each file says about the URLs the program answers, a few rows per file that says anything: a route (method, path, handler as written), a mount of another file or router under a prefix, or the prefix a router was made with. Written and removed with the file.
- `packages`, `entrypoints`: rebuilt from the manifests and from `routes` whenever files or manifests are added or removed, a file's routes change, or, in a repository that has routes, a file's imports or exports change.
- `symbols_fts`, `meta`.

Groups and flows are not stored: the map (`query::map`) and flows (`query::flows`) are computed on demand in a few milliseconds. Still to add for the app: model-proposed domains and `summaries` (keyed by input fingerprint, model and prompt version). The saved layout did not become a table: the app keeps it in a small JSON file beside the index (`<index>.map.json`: camera, which boxes are open, and the order of each open box's children), so rebuilding an index does not lose it.

### Projection: what the canvas shows

The canvas never shows the raw symbol graph. It shows three levels, built without a model:

- **System.** Cargo workspace members, Python packages, JS workspaces, or top-level directories when there are none. Around 5 to 20 nodes.
- **Module.** Directories and files inside one package, with import edges lifted and weighted. `file_deps` already holds these.
- **File.** Symbols inside one file, with call edges.

Domains ("Auth", "Billing") are an optional model-proposed layer over the System level, always marked as inferred.

As built: `recon map <repo> [path]` returns one level at a time. Below the given path it shows the packages found there, or directories and files where there are none, each with its file, line and symbol counts and main language, test-only nodes last, and the dependencies between them summed from `file_deps`. A chain of single-child directories is one node. The System and Module levels both come from this one query; the File level is the existing outline and neighbours queries.

As built for the app (Phase 2): the three levels are not three separate views. `atlas::Atlas` loads the whole tree once (every package, directory and file) with the file-to-file dependencies, and the canvas shows it as boxes that open in place: the repository, then packages and directories, then files, then a file's functions and types. Dependencies are summed to whatever is on screen, so a closed crate carries its files' links and an open one hands them to its files. A file's symbols and the calls between them are read from the index only when the file is opened. Three rules keep the first screen useful with no model: a directory holding 40 packages or fewer shows them directly, a run of single-child directories is one box, and a box that holds at least 60% of the non-test code is opened at the start (up to three deep), so zed opens on its crates and vscode on `src/vs` instead of on one box each. A box shows at most 60 children, largest first, with the rest behind a "+ N more" card.

### Guide: entry points and flows

Both lists are computed without a model:

- **Entry points.** Rust: `src/main.rs`, `[[bin]]` targets, `src/bin`, library roots. Python: `if __name__ == "__main__"`, `__main__.py`, `[project.scripts]` and `console_scripts`. JS: `bin` and `main` in `package.json`, and files with a `#!` line. Not yet read: `scripts` in `package.json`.
- **Flows.** From an entry point, or from any function the user picks, a cheapest-first walk along call edges that stops at a boundary: a database client, an outbound network call, a queue, the filesystem, or starting another program. Boundaries are recognised from the import a call goes through (about 190 known libraries and library functions across the three languages, plus built-ins such as `open` and `fetch`), never from a method name alone. Since Phase 8 the call need not go through the import itself: it may go through a model class, a shared object or a typed parameter that leads back to one, and the reply a handler sends is an ending of its own kind. A name-matched hop costs three resolved ones and stays dashed, so a flow never claims more than the index knows. Test code is never entered.

How good the flows are follows the call graph. From ripgrep's `main` they reach the directory walk, the ignore-file reads and the file search in four to nine hops, in 2 to 6 ms. Where calls go through values whose type is never written, they stop short. Django's `django` command used to reach nothing, because it calls a method on a local variable (`utility = ManagementUtility(argv)`, then `utility.execute()`).

Phase 3 added the rule Rust already had for `let` bindings. In Python a local assigned from a call to a class (`u = User()`), and in TypeScript and JavaScript a local assigned from `new Store()`, is taken to be of that class for the method calls made on it later in the same function, until it is assigned something else. These edges are in the same tier as calls through `self`. The `django` command now has one flow, through `ManagementUtility.execute` and `get_version` to `subprocess`. The commands themselves are still not reached, because which one runs is decided from a name at run time and no rule of this kind follows that. What the rule did to the call graph is in "How much of the call graph is solid".

Each step of a flow also carries the line in the step before it where the call is made, and each boundary the line where the code leaves. The code drawer marks those lines.

**Routes** are entry points of their own kind since Phase 7: Django, FastAPI, Flask, Express-style routers, NestJS controllers and Next.js. How they are found, and what was measured, is under Phase 7. axum and actix are not done.

## Interface

Left: the **guide rail** (What changed, Start here, Entry points, Flows, Domains). Centre: the **canvas**. Right: **chat**. A **code drawer** slides in when you drill down.

**The window was redesigned in Phase 15, lost its sidebar in Phase 16 and was given more room in Phase 17**, and those entries say what it looks like now. Where they differ, the last holds. Wherever a section below speaks of the rail, what it held is now a page on the canvas. What follows up to "What GPUI gives us" is how each part was first built. What each part does still holds, except where it sits and how it is drawn.

Principles for the calm feel:

- **Quiet by default.** At rest the map shows nodes and only the strongest edges. Hovering or focusing a node reveals its connections. A flow draws itself as one animated path while everything else dims.
- **The map stays put.** Positions are saved per repo, so the Auth module is in the same place tomorrow. Expanding a node grows it in place and neighbours move aside smoothly.
- **One motion language.** Camera moves and node transitions share one easing and a 300 to 500 ms range. Reduced-motion settings are respected.
- **Never more than about 200 nodes on screen.** This keeps the picture readable.
- **Labels rest during a zoom.** While the zoom level is changing, labels become soft bars; they fade back as text 120 ms after the camera settles. Pans keep real text. The reason is in the next section.

What Phase 2 built of this, and where it differs:

- **Layout.** Each box arranges its own children in rows: what uses comes above what is used, test code comes last, and a use only pushes a box down a row if it is at least 5% of that box's strongest link, so one stray call does not reorder a crate. The order is saved the first time a box is opened and kept from then on, so new files are added at the end and nothing reshuffles.
- **Lines at rest.** Each box draws its two strongest established dependencies, 140 at most, and a line that would pass behind another card is left out, because it reads as stopping there. Name-only links are never drawn at rest.
- **Lit.** Hovering or selecting a card dims everything it has no link to and tints the border of the rest: blue for what it uses, warm for what uses it. Its lines are drawn over the cards, routed through the gaps when a straight line would cross a card, and dashed grey for name-only links. A card with more than ten such routed lines draws none: on zed's `editor`, with 40 connections, the tinted borders say it and the lines only filled the gaps. A card at the bottom left names what the lit item uses, what uses it and what it only shares names with.
- **Opening.** A click opens or closes a box in place and the rest moves aside over 400 ms. The camera moves only when the opened box would not fit, and never below a readable size. Double-click opens and flies to fit.
- **Not built yet.** Reduced-motion settings are not read. There is no light theme. Chat is Phase 4.

What Phase 3 built of this:

- **Guide rail.** A 276-point column on the left, painted by hand like the map. It lists where the code starts, in groups: programs, commands and libraries. The entry named after the repository comes first and helper scripts, benches and examples last, so zed's `zed` and django's `django` head their lists. A group of more than ten shows eight and a "Show all" row. A library says in a line that it is entered wherever its callers choose.
- **Paths.** Choosing an entry lists up to twelve paths from it to the outside. Each is named by the function it ends in, over what it reaches and how long it is ("Files · std::fs · 6 steps, 1 by name"). The twelve are chosen so that every kind of boundary appears once before any appears twice. Without that, zed's list was twelve two-step file reads; with it the list covers file reads, a listening socket, a child process, an HTTP client and a database.
- **Playing a path.** The path is drawn on whatever the map is showing. Each step is stood for by the innermost thing visible that holds it, and neighbouring steps in one box become one numbered stop ("1–3 crates/core, 4 walk.rs"). A box hidden behind "+ N more" is brought out; nothing is opened without being asked. "Open the boxes on this path" opens every stop one level, down to the functions themselves. The line draws itself from stop to stop (about half a second of travel and a second of rest), everything off the path dims, a step matched only by name is dashed and marked "by name" in the rail, and the last stop carries a chip naming what the code reaches. Between two stops the line takes whichever of several ways round crosses the fewest cards. Arrow keys step, space plays or pauses, escape puts the path away.
- **Code drawer.** Slides in from the right (560 points, or 46% of a narrow window). It shows the function of the current step, with line numbers, the line that calls the next step tinted, and the line where the code leaves tinted warm. With no path playing it shows the selected function or file. It reads at most 600 lines, only from files the index knows, and involves no model.
- **Not built.** "Start here" and Domains in the rail need the model, and routes need the framework analyzers. A path can only start from an entry point, not yet from a function picked on the map. The code has no syntax colouring. Chat will have to share the right side with the drawer.

The chat drives the canvas. Answers cite entities as chips that highlight on hover, and the model has one presentation tool (`show`) so that "how does checkout work?" moves the camera along the real path while it explains.

**Tours** are a path through the graph plus narration. The path comes from the index. The model narrates every stop in one call.

**Line-by-line walkthrough** is on demand for one symbol: one call returns ordered steps (line range plus a note), the code drawer spotlights each range in turn, and the result is cached by content hash.

What Phase 5 built of this:

- **Asking.** "Walk through" in the drawer's header, or `w`, whenever the drawer shows a function or the top of a file: from the map, from a step of a path, or from a citation. The function is sent once with its line numbers, at most 400 lines of it, with no tools and at low effort, and the model replies with one line per step as `FIRST-LAST: text`. Ranges that overlap, run backwards or fall outside the function are put right or dropped, so a careless reply cannot point at the wrong lines.
- **Reading.** A band of light sits on the step's lines and the rest of the function dims. A caption under the code gives the step, its lines and one or two sentences. The arrow keys or the caption's two marks move on and back; the band glides to the next range and the code scrolls only when the band would leave the comfortable part of the drawer. The caption is as tall as the longest note needs, so the code does not shift between steps. Escape ends the walkthrough and leaves the code open. While one is on, the arrow keys belong to it and not to the path on the map.
- **Kept.** Like cards and tours: a fingerprint of the model and every byte sent names the result, so the same function costs nothing again until its text changes, from the window or from `recon walk`. A function reached three ways is asked about under the one name the index has for it.
- **In a question.** With a walkthrough on, a question carries the lines being read ("reading lines 172-192").
- **Not built.** A function longer than 400 lines is walked as far as that and the last caption says where the code runs on to. The request also shows in the chat as its raw reply. Nothing walks a whole path function by function.

What Phase 4 built of this. It was built against a stand-in that answers from a fixed text, and then run against Codex 0.180.0 (see "Build order"):

- **Chat column.** 380 points on the right (a third of a narrow window), opened with `/` or the "Ask" button on the map. The code drawer now slides in to its left and takes 46% of what the chat leaves. Painted by hand like the rail and the drawer: the app still does not depend on GPUI Kit, so the table below describes a plan that was not followed.
- **Asking.** A question box built on GPUI's text-input handler, so typing goes through the system's input method. Return sends, shift-return breaks the line, escape stops an answer or gives the keyboard back to the map. Before anything is asked the column offers three questions made from the repository's name and its first entry point.
- **Answers.** Each lookup the model makes is listed above the answer as it happens ("trace main"). The text is written out as it arrives, at 90 characters a second or faster when it is behind. `Code`, bold text and bullets are drawn as such. The model is told to write no tables, code blocks or headings, since the column is narrow; when it writes them anyway a table row is read across with a mark between its cells and a code block keeps its line breaks and indentation. A stopped answer keeps what had arrived, and the lookups it had made are counted and stay available to the next question.
- **Citations.** Every `path:line` in an answer is a link. Pointing at it lights the box that holds it on the map. Clicking it opens the code in the drawer with that line marked and selects the place on the map.
- **On the map.** When the model calls `show`, or the reader clicks "On the map" under an answer, the places become a path with numbered stops that plays exactly like one of the guide's: it is drawn on whatever is visible, can be stepped with the arrow keys and opened one level deeper. The drawer says "pointed out in the answer" instead of "calls", since nothing says these places call one another. One place alone is selected and brought into view. When every place falls inside one closed box, which would make a path of a single stop, that box is opened until they come apart: on django the three steps from `QuerySet.filter` to the SQL compiler all sat in `db`.
- **Meter.** Under each answer: new input, cached input, output and the number of lookups, as Codex reports them ("4,060 new · 3,700 cached · 360 out · 2 lookups"). The column's header carries the session's total. `token_cap` in `settings.json`, or `RECON_TOKEN_CAP`, sets a limit; there is no setting for it in the window yet. The limit is soft. Once a question in flight has used what was left, its further lookups are refused and the model answers from what it has, and after that nothing more is sent. The requests needed to finish still run, each carrying the thread: a cap of 12,000 ended at 24,964.
- **Inspector.** "What was sent" opens the drawer on the exact text behind one answer: the instructions, the standing notes and repository map, the tool definitions, the message, every lookup with what it returned, and what each model request used. For a later question in a conversation it shows only what that question added and says the rest went once.
- **Cards.** "Explain this" on the selected box, file or function (or `e`) asks for two or three sentences on what it is for. The prompt is built from the index: for a function its callers, callees and at most 30 lines; for a file its outline; for a directory what is in it and what it uses most.
- **Tours.** "Narrate this path" in a path's caption (or `n`) asks once for a line about every step. The lines then show in the caption as the path is stepped through, and the whole reply stays in the chat. Cards and tours are kept in a file beside the index, named by a fingerprint of the model and every byte sent, so asking again sends nothing and says so.
- **Not built.** "Start here" and Domains in the rail. Cards are not shown on the boxes themselves, only in the chat. A conversation is lost when the app closes. A citation to a line more than 600 lines into a file with no function around it opens the file's top. With the rail, the drawer and the chat all open in a 1,440-point window the map is left 270 points.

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
- **Which Codex.** A machine can hold several installs. This one has three: an npm install at 0.125.0 that is first on `PATH`, the standalone 0.180.0 under `~/.codex`, and a bun install. Recon runs `--version` on each one it finds and uses the newest that works. When `RECON_CODEX` names one, that is the only one run. Since Phase 4 the server is started on the first question and kept for the session.
- **Flagged by macOS.** On 2026-12-26, during Phase 4, macOS reported "the codex application" as malware and moved it to the Trash. Which file it was is not confirmed: the npm install's binary is missing and the standalone one was still in place when last looked at. Nothing was restored or overridden. The standalone 0.180.0 is signed by OpenAI's Developer ID (team 2DC432GLL2) with a valid signature, and the user approved running that one install the same day; everything in Phase 4 that names Codex ran on it alone, through `RECON_CODEX`. The other installs were not run and the cause of the warning is still not known.
- **Policy.** OpenAI's app-server docs say: "App-server authentication has never been permitted for commercial or hosted services." By the research pass's reading of the same page, local and open-source apps are tolerated and OpenAI points product builders to a "Sign in with ChatGPT" partner programme with a waitlist. So this route fits Recon, which is open source, runs locally and will not be sold. Read the page yourself before any release.

Out of the MVP by decision: Claude, direct API keys for other providers, and serving Recon's tools over MCP to an outside agent.

## Keeping context small

The rule: the model sees handles and outlines, and asks for source only by exact span. Every limit below is enforced by the engine, not requested in the prompt.

**Fixed overhead per thread**

- Recon's instructions and tool definitions together: measured at 530 tokens with five tools (`search`, `trace`, `neighbors`, `outline`, `read`). With the sixth, `show`, and the paragraphs on how to use it and how to write for a narrow column, a thread's first request is 926 to 963 tokens on ripgrep as Codex counts it, question and repo map included (the estimate at four characters a token was 1,043), 1,189 on django and 1,664 on cal.com. A plain Codex thread on this machine starts at 16,800 to 19,000.
- A repo map of 1,000 tokens or less: the System-level nodes with one line each. Built: one line per top-level box with its kind, size and the three things it uses most, going a level further into any box that holds 60% of the code. By the same estimate it is 216 tokens for ripgrep, 385 for django, 742 for vscode, 804 for cal.com and 977 for zed.
- These three come first and never change during a thread, so Codex's prompt cache covers them.

**Per tool result**

Every tool except `search` takes up to three items per call, so several lookups cost one round trip.

| Tool | Returns | Cap per item | Measured |
|---|---|---|---|
| `search` | Signature and location per hit | 8 hits | 62 to 146 tokens for 4 to 5 hits |
| `trace` | The call tree below a function, as deep as fits. Each function shows its first eight callees; the rest are named in call order, methods of one type grouped (`Builder::{a, b}`) | 500 tokens, plus up to 2,400 characters of names | 236 to 577 tokens; 791 for cal.com's booking worker, which calls 78 functions |
| `neighbors` | What a symbol calls and what calls it, with provenance marks and "+N more" | 10 per side | About 200 tokens |
| `outline` | A file's symbols. Drops docs, then private members, as the budget tightens | 500 tokens | 495 tokens for a file of 4,322 |
| `read` | Source for one symbol or line span, from indexed files only | 60 lines | 130 to 690 tokens |
| `show` | Points at up to eight places on the map, in order. Returns "ok", or names what is not on the map. Does not count as a lookup; two calls a question | 5 tokens | Called once in every flow question asked, with 3 to 10 places. Usually in a request of its own, not with the last lookup as asked, which costs one more round trip |

**Fewer, fuller round trips.** The spike's first tool set returned one small thing per call. The model spent its six calls on single lookups and gave an incomplete answer, where plain Codex batched several greps into one shell command and answered fully. Adding `trace` and three-item batching fixed that. The lesson for every later tool: shape it so one call can settle a whole sub-question.

**Per question**

- **Start from where the user is.** The selected node and visible module become a header of 300 tokens or less, so many questions need one tool call or none.
- **No repeats.** The engine keeps a ledger of what this thread has already been shown. Asking again returns a ten-token pointer instead of the content. Built in the spike.
- **Hard stop.** At most 6 tool calls and 8,000 tokens of tool results per question. At the limit the model must answer from what it has. Built in the spike. In every run the model used all six calls, so the cap is what sets the cost: the test question drew 6,820 tokens of tool results. Whether four calls would answer as well is worth testing.
- **No whole files, ever.** There is no tool that returns one.

**Per conversation**

- A thread continues for follow-ups only while its input is under 4,000 tokens, which in practice means after a light question. Otherwise the next question starts a fresh thread, the old one is released, and the new one is given a recap Recon builds itself without a model call: for each earlier question the first sentence of its answer and the places it cited, and the last answer whole (up to 1,600 characters), since that is what "and which of those…" leans on. The limit was 15,000 until it was measured; see "In one conversation".
- Cards and tour narration run at low reasoning effort. Chat uses what the user picks.
- Every generated card, tour and walkthrough is keyed by the fingerprint of its inputs, so unchanged code never costs twice.

**Visible**

- Each answer shows its tokens (new, cached, output). A session total and an optional cap sit in the status bar. A "what was sent" inspector shows the exact context of any turn.

What `recon ask --dry`, `explain --dry` and `narrate --dry` print without sending anything, on ripgrep: a first question would carry about 1,010 tokens before any lookup; a tour of a four-step path 373 tokens of facts and 71 of instructions; a card 140 tokens for a directory, 445 for a file and 644 for a function. These are estimates at four characters a token. As Codex counts them: a tour of that path 541 tokens in and 116 out, a card for a file 647 in and 55 out, a card for a function 804 in and 59 out, each in 4 to 6 seconds at low effort.

**The cost test, on six questions.** Two flow questions each on ripgrep, django and cal.com, asked once of Recon and once of plain Codex as configured on this machine, same model (`gpt-6.3-astra`), default effort, on 2026-12-26:

| Question | Recon: input (uncached), output | Plain Codex: input (uncached), output | Recon's share of input | of uncached |
|---|---|---|---|---|
| ripgrep: which files are skipped | 47,264 (10,061), 656 | 133,155 (14,603), 1,078 | 35% | 69% |
| ripgrep: from chosen file to printed line | 40,846 (9,119), 742 | 119,586 (20,347), 1,565 | 34% | 45% |
| django: request to view | 19,787 (5,148), 616 | 60,492 (10,882), 951 | 33% | 47% |
| django: `filter` to SQL | 34,019 (7,669), 745 | 131,000 (13,337), 2,428 | 26% | 58% |
| cal.com: booking, handler to database | 27,969 (5,890), 703 | 202,212 (25,713), 3,127 | 14% | 23% |
| cal.com: available time slots | 31,716 (6,635), 739 | 318,521 (30,996), 2,541 | 10% | 21% |
| **All six** | **201,601 (44,522), 4,201** | **964,966 (115,878), 11,690** | **21%** | **38%** |

- **Tokens.** Recon used a fifth of plain Codex's input overall and never more than 35%. Counting only input the cache did not cover, it used 38% overall, but 58% and 69% on two of the six. Recon answered in 26 to 32 seconds, plain Codex in 37 to 100.
- **Citations.** All 40 file-and-line citations in Recon's six answers point at a line within three of where the named function is. Every file and line plain Codex cited exists.
- **Answers.** On the four Rust and Python questions Recon's answer walks the same path end to end as plain Codex's, in about 200 words against 300 to 670. On the two cal.com questions it stopped short, and said so: the booking answer ended at `RegularBookingService::createBooking` without reaching the database write, and the slots answer left out how each host's busy times are subtracted. Plain Codex covered both. So the second half of the cost test, an answer at least as good, held on four questions of six.
- **Why the cal.com answers stopped, and the fix.** Three ordinary TypeScript habits were invisible to the index. The booking service calls its 2,100-line worker as `handler.bind(this)(...)`. The function that saves is exported as `export const createBooking = withReporting(_createBooking, ...)`, a constant, so calls to it led nowhere. The availability service wraps its methods the same way as class fields (`getUsersAvailability = withReporting(this._getUsersAvailability.bind(this), ...)`). All three are now followed: calls through `bind`, `call` and `apply`; a class field assigned from a call that binds one of the class's own methods; and a top-level constant assigned from a call whose first argument is a function the same file has already defined. On cal.com that is 121 more resolved references (18,815 to 18,936) and 32 more through `this`. And a trace used to show a function's first eight callees and "+68 more"; it now names the rest. Asked again, Recon's booking answer goes from the web handler through the worker to `tx.booking.create` at `createBooking.ts:144` for 30,489 tokens of input (15% of plain Codex's), and the slots answer includes the per-host step that subtracts busy times, for 30,798 (10%). Neither says anything is missing. So after the fixes all six answers cover the path asked about, with the caveat that the other four were not asked again.
- **What the wrapper rule does not cover.** A wrapped function that is imported and not defined in the same file, as in most of cal.com's `export const POST = defaultResponderForAppDir(handler)`.
- **The model spends its whole budget.** Recon made 5 or 6 lookups on every question, then usually one more request for `show`: 6 to 8 requests where plain Codex made 3 to 10.

**In one conversation.** Each request carries everything before it, and a question takes seven or eight requests, so a thread's size is paid many times over.

| Run | Question 1 | Question 2 | Question 3 | Question 4 |
|---|---|---|---|---|
| Limit 15,000: one thread throughout | 28,702 | 36,474 (began at 7,209) | 102,101 (began at 10,755) | |
| Limit 6,000 | 40,009 | 18,237, fresh thread | 63,103 (began at 5,583, under the limit) | 32,384, fresh thread |
| Limit 4,000, the default now | 32,652 | 18,001, fresh thread | 31,818, fresh thread | |

Input tokens, same three questions on ripgrep; the fourth was "Which of those steps would I change to add a new output format?".

- A question asked on a thread already at 5,600 tokens cost 63,000; at 10,800 it cost 102,000. A fresh one costs 18,000 to 40,000.
- Carrying costs little that the cache does not cover: uncached input was 3,674 to 6,942 for questions asked in a thread and 5,273 to 9,956 for fresh ones. A fresh thread pays about 2,500 uncached tokens more. So which is cheaper depends on what cached input costs, which a subscription does not say. At a tenth of the price the two break even with a thread near 3,600 tokens; counted at full price a fresh thread always wins.
- A fresh thread lost nothing that showed. The second question ("And where are .gitignore files actually parsed?") made the same lookups either way. The fourth, which only makes sense with the third answer in view, was answered from the recap: "Primarily step 6 (report matches), with some wiring in steps 3 and 7".
- The limit is therefore 4,000. At that setting the three questions cost 82,471 together, against 167,277 at 15,000, and the third answer walks the same seven steps as before.

Still to measure: more questions, and ones that are not about flow; the same question asked several times, since one run of each says nothing about spread (the same first question cost 28,702 in one run and 40,009 in another); whether four lookups would answer as well as six; and a conversation of follow-ups that each need more than the last answer.

## Resource budget

Measured at the end of Phase 1 on an Apple Silicon Mac, release build, 4 threads. The machine was busy with other work throughout (load average 10 to 20), so the times are on the slow side. The memory column was measured again on 2026-12-25 after the resolver's memory was cut; the earlier figures are under "Against the earlier targets":

| Repo | Main language | Files | Lines | Cold index | Peak memory | Index on disk | Share of source | Reopen, no changes |
|---|---|---|---|---|---|---|---|---|
| ripgrep | Rust | 105 | 59 K | 0.1 s | 31 MB | 0.8 MB | 40% | 3 ms |
| cal.com | TypeScript | 5,026 | 555 K | 1.1 s | 50 MB | 6.6 MB | 38% | 76 ms |
| django | Python | 2,986 | 543 K | 1.2 s | 64 to 74 MB | 9.1 MB | 48% | 71 ms |
| zed | Rust | 1,846 | 1.68 M | 3.1 s | 156 to 182 MB | 19.4 MB | 33% | 25 ms |
| vscode | TypeScript | 15,660 | 5.55 M | 12.4 s | 186 to 188 MB | 90.8 MB | 39% | 167 ms |

Update after one edit, with `recon watch` running (the 150 ms wait for the tree to go quiet is not included):

| Repo | Edit inside a function | Add a function to the most depended-upon file | Files that edit re-resolves |
|---|---|---|---|
| django | 0.02 to 0.08 s | 0.15 to 0.17 s | 554 of 2,986 |
| zed | 0.14 to 0.37 s | 0.86 to 0.95 s | 459 of 1,846 |
| vscode | 0.06 to 0.08 s | 1.6 to 1.8 s | 5,750 of 15,660 |

The first update after the watcher has been idle also loads the symbols: 0.05 s more on zed, 0.35 s on vscode. A one-shot `recon index` after an edit pays that load and the directory walk every time: 0.02 s on ripgrep, 0.15 s on django, 0.2 to 0.3 s on zed, 1 to 2 s on vscode.

The worst case is an edit that makes most of a language resolve again: renaming a function in zed's most depended-upon file, or adding a file that declares a name nearly every file mentions (`new`). That takes 1.0 to 1.1 s on zed, just over the bar, and about 3 s on vscode.

Against the earlier targets:

| Measure | Earlier target | Result | Now |
|---|---|---|---|
| Cold index, 5,000 files | Under 30 s | 1 s | Met with room to spare |
| Symbol search | Under 100 ms | 0.7 to 9 ms | Met |
| Index size | Half the source size or less (the first guess of 5% was wrong) | 33% to 48% of source, down from 77% to 111% | Met |
| Update after one edit | Under 1 s | 0.02 to 0.4 s for a body edit; 0.15 to 1.8 s when a widely used file's declarations change | Met for ordinary edits. Over on vscode, and just over on zed, when one edit re-resolves thousands of files |
| Memory while indexing | Under 250 MB | 31 to 188 MB, down from 33 to 568 MB | Met. vscode peaks at 186 to 188 MB |
| Watcher memory | Not set | Idle, then while symbols are held: django 17 and 29 MB, zed 21 and 55 MB, vscode 60 and 86 to 106 MB (was 50, 93 and 331 MB held) | Fine at vscode's size |
| App bundle | Under 30 MB | `recon-app` with the engine and all three grammars: 21.5 MB, 17.3 MB stripped. No chat, code view or icon yet | On track |
| Idle memory | Under 250 MB | `recon-app` with a map open and the index up to date, a minute after launch: 86 to 142 MB as Activity Monitor counts it (36 to 76 MB resident) across the five repos. Re-measured in Phase 3 with a path playing and the drawer open: ripgrep 88 MB resident, zed 100 MB, vscode 159 MB, against 84, 75 and 149 MB with neither | Met, but see the note on memory below. Chat is still to come |
| Memory while the app indexes from nothing | Under 250 MB | Peak resident: ripgrep 99 MB, cal.com 122 MB, django 133 MB, zed 248 MB, vscode 273 to 282 MB. The window and GPU add about 70 to 80 MB to the indexer's own peak (202 MB for vscode in the CLI the same hour) | Missed on vscode, at the line on zed. Parsing on two threads instead of four inside the app is the first thing to try |

What changed the numbers, and what is still open:

- **Idle memory, re-measured (2026-12-26).** The guide and drawer add 4 to 25 MB resident. But the Phase 2 figures for the map alone did not reproduce: the last commit, whose highest figure across the five repos was 76 MB resident, measures 160 to 163 MB on vscode today, the same as the current build. About 75 MB of that is the app's own heap and 40 to 60 MB is the window's drawing surfaces, which grow with the window, not the repository (ripgrep's heap is 13 MB). The figure Activity Monitor shows swung between 126 and 254 MB across runs on vscode, all of the swing in graphics memory. So the earlier range was too low, the cause of the difference is not established, and what the 75 MB of heap on vscode holds once the index is up to date is the next thing to find out. It is still under the 250 MB target as resident size.

- **Index size.** References, imports, signatures and doc comments are packed into one zstd-compressed blob per file. Three indexes went: names are found through the full-text index, and a file's symbols are a contiguous id range. The file is compacted after the first build. The largest tables are now the symbol rows and the edges with their reverse index.
- **Update after an edit.** Only files a change can reach are resolved again (see "Index"). A whole-repo resolve also got more than ten times faster on vscode (28 s to 2.1 s) by fixing a quadratic lookup of methods by name. What remains is a fixed cost of about 0.1 s per update on zed for rebuilding the Rust module tables, and the cost of the full resolve itself in the worst case above.
- **Memory.** Fixed on 2026-12-25. Resolving used to hold every symbol in hash maps keyed by id and by name, about 700 bytes a symbol, which on vscode's half a million symbols came to roughly 360 MB. Three changes brought the peak on vscode from 568 MB to under 190 MB:
  - *A compact symbol table.* Each name is stored once, end to end in one buffer, and referred to by number. A file's symbols are one array of 16-byte records in declaration order, found from a symbol id by binary search over the files' id ranges. Looking a name up within a file or a parent goes through two short sorted lists per file. A whole-repo resolve of vscode went from 426 MB to 126 MB, and of zed from 136 MB to 84 MB.
  - *Limits on the resolver's caches.* Each cache is emptied between files once it passes a fixed number of entries, so the caches no longer grow with the repository.
  - *Compaction through a temporary file.* The rebuild after the first index was held in memory, which on vscode meant a second copy of the 90 MB database. It was the peak once the symbol table had shrunk.

  The database's page cache (up to 32 MB) is also released when a run ends, so an idle watcher does not keep it. Resolve times did not change: about 0.9 s for all of zed and 1.8 to 2.0 s for all of vscode. The output did not change either: the indexes built before the change match fresh ones built after it line for line on all five repos. These are peak resident sizes as the process reports them; the figure Activity Monitor shows is lower (134 to 162 MB on vscode). What is left is mostly parsing: 110 to 145 MB on zed and vscode before resolving starts, with four threads each holding a syntax tree.

### How much of the call graph is solid

Share of in-repo references that are resolved by a rule rather than matched by name or left ambiguous:

| Repo | Language | Solid | Name match | Ambiguous |
|---|---|---|---|---|
| ripgrep | Rust | 85% | 496 | 470 |
| vscode's Rust code | Rust | 82% | 542 | 206 |
| zed | Rust | 54% | 50,863 | 51,191 |
| django | Python | 77% | 10,488 | 8,127 |
| cal.com | TS/JS | 84% | 1,996 | 2,290 |
| vscode | TS/JS | 67% | 107,177 | 142,994 |

Reading declared types and return types took Rust from 50% to 84% on ripgrep and from 43% to 56% on zed. The chat spike then exposed two gaps, both fixed, which brought ripgrep to 85%: `extern crate a as b` was not followed, which cut every flow at ripgrep's crate boundary, and name-only matches from shipping code into test files were being drawn. All six rows were re-measured at the end of Phase 1. The small shifts since the spike come from two rule changes: in Python and TypeScript a call on something imported from outside the repository is now external whatever same-named methods the repository has, and two Rust crates with one name are no longer merged (in zed that merge had been sending calls on the real `gpui` to a lint test fixture). Zed is a hard case: heavy generics, closures and handle types whose inner type is never written at the call site.

The table was measured again on 2026-12-26, during Phase 3. Three rows moved because of the rule that types a local from the class it was made from: django from 72% to 77%, cal.com from 81% to 84% and vscode's TypeScript from 65% to 67%, with 2,069, 791 and 11,095 fewer name matches. The zed row moved for a different reason: it is now measured on today's checkout with the Phase 2 fix for crate names, where the old 58% was flattered by about 11,000 false edges. The two Rust rows above it did not change.

Two limits on these numbers. They measure how an edge was derived, not whether it is right. I checked 16 sampled Rust edges against their call sites and all 16 matched, which is a small sample from one repo. Name-matched edges have not been checked at all.

## Build order

**Phase 0. Three spikes.**

- *Engine.* **Done.** Results above. Six end-to-end tests pass.
- *Canvas.* **Done.** GPUI holds 60 fps on a map of 180 text-bearing nodes, with labels shown as bars during zoom. Still owed: a look at it in motion by a person, real pinch input, and a 120 Hz display.
- *Chat.* **Done.** An isolated Codex thread starts at 530 tokens against 16,820 for a default one, and answered the test question as well as plain Codex for 36% of the input tokens. Still owed: more questions, more repos, follow-ups.

**Phase 1. Engine hardening.** **Done**, with one target met only in part. Packed references, change-scoped resolving, the file watcher, packages and the map query, entry points, boundaries and flows. The bar was a single edit updating in under a second on zed and an index under half the source size. The index is 33% to 48% of source on the five repos. On zed an edit inside a function body updates in 0.14 to 0.37 s and adding a function to the most depended-upon file in 0.9 s, but an edit that makes the whole repo resolve again takes 1.0 to 1.1 s. Sixteen tests pass, including two that replay eleven edits and compare the updated index with a fresh one after each. Memory at vscode's size was missed at first (568 MB) and fixed the next day (under 190 MB, see "Resource budget"). Owed: `scripts` in `package.json`, and a check of name-matched edges by hand. (Typing locals from constructors in Python and TypeScript was owed here and was done in Phase 3.)

**Phase 2. Map.** **Built; the bar itself is not yet tested on a person.** The spike's canvas rebuilt on real index data: projection, three zoom levels, saved layout, the motion language. Done when a stranger can open a repo and name its main parts with no model call.

`cargo run --release -p recon-app -- <folder>` opens a repository (with no folder it asks for one), indexes it on a background thread with progress in the corner, shows the map as soon as there is an index, and keeps it in step with the files while it runs. What was checked, on ripgrep, django, cal.com, zed and vscode:

- *First screen.* Read from stills, each names the repository's main parts: ripgrep's thirteen crates with `core` on top and `matcher` at the bottom, django's `contrib`, `db`, `core`, `template`, `http` and `utils`, cal.com's 40 packages, zed's 59 largest crates of 241, vscode's `workbench`, `platform`, `editor` and `base`. That is my reading, not a stranger's.
- *Paint cost.* 0.1 to 0.7 ms a frame on average and 6.7 ms at worst, with 13 to 66 cards on screen, through zoom sweeps, pans and boxes opening. Under the 8 ms bar.
- *Frame pacing.* Not settled. One early run on django held the display's rate (pan: 16.7 ms a frame on average). Later runs on all five, on a machine with a load average above 15, averaged 19 to 22 ms with 12% to 26% of frames one or two refreshes late, while painting took under a millisecond. Whether that is the busy machine or something in the app outside painting is not established.
- *Staying current.* A file added to ripgrep while the app was open appeared in its crate's box without a restart. Closing and reopening the app brought back the same open boxes, rows and camera.
- *Tests.* 23 pass: 14 end to end and 4 unit tests in the engine, 5 in the app (layout and saved state). Two of the end-to-end tests are new: one for the tree and how dependencies sum to what is on screen, one for the fault below.

A fault in the engine turned up on the map and is fixed. Zed now takes `gpui` from another repository, and the only crate of that name left in the tree is a lint test fixture, so 15,536 uses of the real `gpui` were recorded as established uses of the fixture and every crate appeared to depend on `tooling`. A crate name at the head of a path now goes where the manifest of the crate using it says: a path dependency to that directory (under whatever name it is given), or outside the repository when the manifest or its workspace names a registry or a git source. Zed lost about 11,000 false edges and ripgrep's index did not change. Zed's solid share on today's checkout is 54%; the 58% in the table above was measured on an older checkout and was flattered by those edges, and the table has not been re-measured.

Owed before this phase can be called done: a person who does not know the repository naming its parts from the first screen; a person watching it move; real mouse, trackpad and pinch input, since every interaction so far was driven by a script calling the same code the input handlers call, and the handlers themselves and the folder picker have not been exercised; a 120 Hz display; frame pacing on a quiet machine; memory while indexing vscode inside the app.

**Phase 3. Guide.** **Built, and the bar is met as far as a script can show it.** Entry points, flows, flow playback, code drawer. Done when clicking an entry point plays its path to a boundary.

What was built is under "Interface" (the rail, playing a path, the code drawer) and "Guide" (the rule for locals). What was checked, on the same five repos, on 2026-12-26:

- *The bar.* On ripgrep and django a click on the first entry in the rail, sent through the app's own mouse handler, lists the paths and plays the first to its boundary: `rg` goes `main`, `run`, `search`, `WalkBuilder::build` to "Files · walkdir", and `django` goes `execute_from_command_line`, `ManagementUtility.execute`, `get_version`, `get_git_changeset` to "Another program · subprocess". On zed, cal.com and vscode the entry was chosen by name through the same code the click runs. Every repo's main entry has at least one path: ripgrep 11, zed the 12 the rail lists, django 1, cal.com's CLI 1, vscode's `code` 1.
- *The drawer.* On each of those the last step's drawer shows the right function with the right line marked: ripgrep's `search` at `crates/core/main.rs:107` with line 110 as the call into the walk, django's `get_git_changeset` with line 234 (`subprocess.run`), zed's `os_version` with line 199 (`std::fs`).
- *Listing paths.* 2 to 6 ms on ripgrep, under 1 ms on vscode's `code`, 28 to 45 ms on zed. That query runs on the thread that draws, so on zed a click is two or three frames late.
- *Paint cost.* 0.7 to 1.5 ms a frame on average while a path plays, 2.4 ms at the 95th percentile, 7.9 ms at worst, with 36 to 88 cards on screen. Frame pacing was not measured: nothing asks for frames while a path rests at a stop, so the intervals say nothing.
- *Staying current.* A file was edited and restored while a path stood at step 4 of 6 with the drawer open. The map was put in place again twice and the path, the step and the drawer's contents were unchanged.
- *Input.* Clicks on rail rows, the wheel over the rail and over the drawer, the drawer's close mark and the keys were all sent through the handlers the window calls. No hand has touched it.
- *Engine.* The rule for locals moved references out of the name-matched and ambiguous tiers and left the count of fully resolved edges exactly as it was (18,815 on cal.com, 400,825 on vscode). `recon verify` finds no difference between the index the app had been keeping and a fresh one on all five repos.
- *Tests.* 31 pass: 16 end to end and 4 unit tests in the engine, 11 in the app. New ones cover the rule for locals in Python and TypeScript, the call line of each step, reading a symbol's source, the playback clock, bringing a hidden box out, and the choice of which paths to list.

Faults found on the way and fixed: zed's `zed` was hidden behind "Show all 37" because entries were listed by path; zed's twelve paths were all the same two-step file read; django's main entry had no path at all (the rule for locals); and a path between boxes at different depths ran over cards, which is why the line now picks among several ways round.

Owed: everything Phase 2 still owes, since this phase was also judged from stills; the path query moved off the drawing thread before a repo larger than zed makes it noticeable; a path starting from any function on the map; a way to find one of zed's 37 programs other than scrolling; syntax colouring in the drawer; and a look at what a path through name-matched steps should say when most of its steps are guesses, which the paths looked at did not show (on ripgrep the most was two steps of six).

**Phase 4. AI.** **Built and run against Codex. The cost test is met on tokens, and on the answers once three gaps in the TypeScript index were closed; the understanding test has not been run.** The spike's Codex client made long-lived and streaming, the six tools, context broker, cards, tours, meter and inspector. Done when the two MVP tests pass.

What was built is under "Interface" (the chat column, citations, the meter, the inspector, cards and tours), "Model access" and "Keeping context small". The code is a new crate, `recon-ai`, that the app and the CLI both use: the Codex client, the six tools with their budgets and ledger, the repository map, the recap that starts a fresh thread once one passes 15,000 tokens of input, the card and tour prompts and their cache. The CLI gained `recon ask`, `explain` and `narrate`, each with `--dry`.

macOS flagged a Codex binary as malware partway through (see "Model access"). The window was then built against a stand-in session (`RECON_FAKE_AI`), which answers one fixed text about ripgrep with made-up token counts but builds everything it shows as sent from the real index. Once the user had approved the standalone 0.180.0, everything was run against it.

What was checked against Codex 0.180.0, on 2026-12-26:

- *The client.* It worked on first contact. One server is kept for the session; text arrives in pieces (464 for one answer); each thread is confirmed isolated; cards and tours run on threads with no tools at low effort; a second request for the same card is answered from the file beside the index and sends nothing.
- *Stopping.* An answer stopped 15 seconds in: Codex acknowledged the interrupt, the five lookups already made stayed listed with their 25,364 tokens counted, and the follow-up question used them and needed only two more.
- *A long conversation.* A fresh thread was started from a recap when the limit was passed (see "Keeping context small").
- *The window.* On ripgrep a question typed through the window's key handlers was answered with its lookups listed as they happened, its places played on the map, a citation opened in the drawer and the inspector showing what was sent. A tour and a card made by the command line were found in the cache by the app.
- *The cost test.* Six questions on three repositories; see "Keeping context small".

Faults the real model showed and the stand-in could not, all fixed: it names functions by module (`flags::parse`), which the map could not place; it writes tables, fenced code and headings, which the column drew raw; and calls through `bind` were missing from the index. One fault of the test's own making: the baseline program from the spike, built before the index format changed, reset two test indexes when it opened them. An index is rebuilt at no loss, but an old program and a new one must not share one.

What was checked with the stand-in before that, the same day:

- *The window.* On ripgrep, scripted: a question typed and sent; two lookups listed; the answer written out; its four places played on the map as stops `main`, `run`, `search`, `build`; a citation followed to `HiArgs::walk_builder` at `crates/core/flags/hiargs.rs:896` with the line marked; the inspector opened on 216 lines covering instructions, map, tool definitions, message, both lookups and three requests; a tour's four lines shown step by step in the path's caption; a card for `crates/core/search.rs`.
- *Typing.* Keys were sent through the window's own key dispatch and text-input handler, not the view's functions: `/` opened the box without typing a slash, capitals, spaces, punctuation and backspace arrived, return sent, escape gave the keyboard back. This is GPUI's simulated keystroke, one layer short of the system's own. Paste and an input method composing text are written and untested.
- *Other repos.* The same script on django and vscode: the stand-in's places do not exist there and were ignored without fault.
- *Paint cost.* 0.9 to 1.9 ms a frame on average while an answer is written, 4.3 ms at worst. No frames are asked for while waiting for the model.
- *Memory.* Resident size with a question asked, the inspector open and a card requested: 89 MB on ripgrep against 83 without the chat, 166 MB on vscode against 165.
- *Tests.* 45 pass: 22 in the engine, 7 in `recon-ai`, 16 in the app. New ones cover finding a place by line, name, module path or directory, calls through `bind`, citations, the recap, the tour reply, the fingerprint and cache, the question box, table rows, and how the inspector wraps text.

What a second pass checked against Codex 0.180.0, the same day, after the first left four things open:

- *The cal.com answers and long conversations.* See "Keeping context small".
- *"New conversation".* In the window: a question, the link, then "And what calls it?". The old thread was released, a new one started with no recap, and the model asked which function was meant.
- *Codex stopping partway.* The server process was killed 12 seconds into an answer. The chat said so, the three lookups made and their 5,586 tokens stayed counted, and the next question started a new server and was answered.
- *Signed out.* With Codex pointed at an empty home directory (the user's login was not touched), the first question got "Codex is not signed in. Run `codex login`…" and nothing was sent.
- *Other refusals.* A model that does not exist returns Codex's own message. A `RECON_CODEX` that names nothing says so and runs nothing else.
- *The token cap.* With 12,000 allowed on django, the first question had its last lookup refused and finished at 24,964; the second was refused in the window and nothing was sent. The cap stops new spending but not the question in flight.
- *The window on four more repositories.* One question typed through the key handlers on django, cal.com, zed and vscode: each was answered, its places were drawn on the map (seven places as two stops on zed, eight as six on vscode), its first citation opened in the drawer at the right function, and the inspector opened. 32,641 to 46,528 tokens of input each.

Not checked:

- The understanding test, which needs a person who does not know the repository.
- "New conversation" pressed while an answer is arriving (it now takes effect when the answer ends; the window does not offer the link then, so nothing exercised it).
- The four ripgrep and django questions of the cost test after the changes to the index, the trace and the instructions.
- Each cost figure is one run, and nobody has used the window by hand.

Owed besides: everything Phases 2 and 3 still owe; wrapped functions that are imported; `show` sent with the last lookup, which would save a request on every question; a cap that holds, which means refusing a question that cannot fit in what is left instead of cutting it short; names written the way their language writes them (`QuerySet.filter`, not `QuerySet::filter`); a setting for the token limit in the window (Phase 5 gave it a file); conversations kept across launches; cards on the map itself; and a decision on whether Recon should run every Codex install it finds just to compare versions, given what happened (Phase 5 lets `settings.json` name the one to run, and does not change what happens when nothing is named).

**Phase 5. Depth and packaging.** **The walkthrough is built and was run against Codex. The app is bundled and runs from the Finder under the hardened runtime, with an ad hoc signature: it is not signed with a Developer ID or notarized, because this machine has no certificate.** Line-by-line walkthrough, signed macOS build.

The walkthrough is described under "Interface". What it was run on, with Codex 0.180.0 at low effort:

| Function | Lines | Steps | Input tokens | Output | Time |
|---|---|---|---|---|---|
| ripgrep `run` | 25 | 4 | 598 | 167 | 7 s |
| ripgrep `search`, asked from the bundled app | 49 | 9 | 791 | 258 | |
| django `BaseHandler._get_response` | 53 | 8 | 823 | 251 | 10 s |
| ripgrep `HiArgs::from_low_args` | 224 | 11 | 2,798 | 422 | 27 s |
| cal.com `UserAvailabilityService._getUserAvailability` | 307 | 14 | 3,557 | 473 | 13 s |

- Every reply was in the form asked for, and its steps covered every line of the function with no gaps or overlaps.
- Asked again, each returned from the cache with nothing sent. A walkthrough made by `recon walk` was found by the window, which reaches the function another way.
- Two statements were checked against the source and held (ripgrep's thread count falls back to `RIPGREP_THREADS`; django checks a view's response for `None`). The rest were read, not checked.
- In the window: the band moved and the code scrolled through the eleven steps of the 224-line function, the arrow keys went to the walkthrough while a path was also on the map, and escape ended it.
- The phase used 8,567 input and 1,571 output tokens of Codex in all.

What the packaged app needed, besides a bundle:

- **A menu bar.** Recon (Hide, Quit), File (Open Folder, Close Window), Window (Minimize), with the usual keys.
- **Opening folders.** ⌘O at any time. With nothing named at launch, the folder that was open last comes back. A folder dropped on the app's icon or picked from its recent items is opened in the window that is there.
- **Settings without an environment.** An app started from the Finder is given almost no environment, so `settings.json` in Recon's data folder (`~/Library/Application Support/recon`) can hold `codex`, `model` and `token_cap`. The environment variables of the same meaning win when set.
- **Finding Codex.** Already written for this case in Phase 4: the standalone install and the usual folders are tried, not `PATH`. On this machine a Finder launch finds only the standalone install.
- **An icon**, drawn by a small program in the repository (`cargo run -p recon-app --features shots --example icon`), so it can be changed without a drawing tool.

`packaging/macos/bundle.sh` builds `dist/Recon.app` and signs it:

- The binary is the release build without symbols: 17 MB as an app, 7.2 MB as a disk image. Apple silicon only, built for macOS 11 or later and tried on none but this one.
- The hardened runtime is on for every signature, the ad hoc one too, so what is tried locally behaves as a signed app will. Recon needs no entitlements.
- With `SIGN_IDENTITY` it signs with that Developer ID certificate. With `NOTARY_PROFILE` as well it submits the app to Apple, staples the ticket, and makes, signs, notarizes and staples the disk image.
- `Info.plist` says why Recon reads Documents, Desktop and Downloads, which macOS shows the first time a folder under one of them is opened without the open panel (the reopened last folder, for one).

Checked on the ad hoc build, started with `open` as the Finder starts it:

- `codesign --verify --deep --strict` passes, with the flags `adhoc,runtime`. `spctl` rejects it, as it must: nothing says who made it.
- Driven by a script: the map, a path, a walkthrough and an answer from the stand-in were drawn as in a development build, so the shaders compile and fonts load under the hardened runtime.
- It started Codex 0.180.0 as a child and got a walkthrough back. ⌘Q, sent through the key handlers, ended the app and left no Codex running.
- Without a script: a folder given at launch was indexed into the data folder and remembered; started again with nothing named, it reopened that folder; handed a second folder while running, the same window switched to it. About 100 MB resident a few seconds after opening ripgrep, and 150 MB after switching to django.

Not done, and not checked:

- **Signing with a Developer ID and notarizing.** Those branches of the script have never run. Until they have, the app opens only on the Mac that built it; on any other, Gatekeeper refuses it.
- An Intel or universal build.
- Nobody has clicked the menus, used the open panel, or seen the icon in the Dock; the script pressed ⌘Q and nothing else. The prompts for Documents, Desktop and Downloads have not been seen.
- The bundle identifier is a placeholder, `dev.recon.Recon`, and the version is 0.0.1. There is no update mechanism and no licence or credits screen.
- A function longer than 400 lines, and what a walkthrough is worth to someone who does not know the code. That is the understanding test again.

Owed besides: everything Phases 2 to 4 still owe; several windows, one per folder; a walkthrough's notes drawn with names in the code face, as the chat draws them. (Settings in the window, and functions longer than 400 lines, were done in Phase 6.)

**Phase 6. A guide that starts the reader off, and the finish.** **Built, and checked with scripts, stills and a small run against Codex 0.180.0. Nobody has used it by hand.** The plan's first promise was that the model might suggest where to begin; until now the rail only listed entry points.

What the model now says about a repository as a whole. Both are one request with no tools at low effort, made only when asked for, and kept in `<index>.guide.json` beside the index so that they are there at the next launch with nothing sent:

- **Start here.** Two sentences on what the repository is, then up to five places to begin, each with a reason. The model is given the map's largest parts (what each holds and uses) and the entry points (what each reaches outside the process), and answers by number, so it cannot name a place that is not there. A click on a lead opens and selects that part, or plays that entry point.
- **Domains.** The map's parts grouped into areas of responsibility, each with a sentence. A click lights that domain's boxes in its colour and dims the rest; the card for a box says which domain it is in. Both sections are marked "suggested" and "inferred": they are the model's reading, and the only things on the map that are.

| | Parts sent | Prompt | Reply | Result |
|---|---|---|---|---|
| ripgrep, start | 9 parts, 11 entries | 804 tokens | 135 | 5 leads: `rg`, core, ignore, searcher, printer |
| ripgrep, domains | 9 | 601 | 96 | 5 domains covering 9 of 9 parts |
| django, start | 20, 1 entry | 1,340 | 163 | 4 leads |
| django, domains | 34 | 1,793 | 190 | 7 domains covering 34 of 34 parts |

cal.com, vscode and zed were run with the stand-in only: their domain prompts are about 1,350, 1,060 and 1,580 tokens for 29, 23 and 40 parts. What counts as a part took three tries: a box is divided when its second-largest child holds a tenth of it or when it is four tenths of the repository, and scraps under 1/300 of the code are left out. Before that django was 4 parts and vscode 3.

The smaller things:

- **Code in colour.** A hand-written reader for Rust, Python and TypeScript/JavaScript colours comments, strings, numbers, keywords, types and calls in the drawer, carrying block comments, triple-quoted strings and template strings across lines. It is not a parser and will be wrong on unusual code; it adds no dependency.
- **A path from any function.** "Paths from here" on a selected function, or the rail's new find box (⌘F), which searches entry points and every function by name. A function picked there joins the rail under "Picked functions" with its paths, and is found again after a re-index.
- **Conversations kept.** The last 60 finished messages are written to `<index>.chat.json` and come back, drawn a little dimmer. A new session is told of them through the same recap a fresh thread gets, so a follow-up asked after a restart still knows what "that function" is.
- **Cards on the boxes.** What "Explain this" returned is kept with the box: a small mark on it, and the text in its card whenever it is selected, with a line saying it is the model's reading. A kept card is looked up without starting Codex.
- **Settings in the window.** ⌘, or the Recon menu: light, dark or the system's appearance; reduced or full motion, or the system's; the session's token limit. The model and the Codex path are shown but still set by hand. The panel writes only its own keys to `settings.json` and leaves the rest of the file alone.
- **A light theme.** Every colour is named by its dark value and resolved through the palette in use, so nothing that draws knows which it is.
- **Reduced motion.** Read from macOS (Accessibility, Display) at launch and when the panel opens. Boxes, the map, the drawer and the chat are then where they are going at once, and a path waits to be stepped instead of playing itself.
- **Walking on.** At a walkthrough's last step → goes on: to the next 400 lines of a longer function (up to 2,400), and after that, on a path, to the function at the next stop. The caption says which before the key is pressed.

Checked:

- 55 tests pass, among them the readers of the model's replies, the code colourer, and saving settings into a file with other keys in it.
- By script with the stand-in on all five repos: every feature above, in both themes, with stills read by eye. Resident memory with Start here and domains shown: zed 137 MB, cal.com 133 MB, vscode 168 MB, as before.
- With Codex on ripgrep: Start here and domains came from the cache (nothing sent); a card cost 481 tokens in and 46 out; a question was answered; the app was closed and started again, the conversation and the card were back, and "And where is that function called from?" was answered about the right function (2,484 new tokens, 5,568 cached, 2 lookups).
- A 640-line django function: the first part with the stand-in, the second (lines 1482 to 1721) with Codex, which returned 14 steps covering all 240 lines for 3,087 tokens in and 537 out.
- The phase used 24,977 input tokens of Codex (10,466 of them cached) and 1,495 output.
- `packaging/macos/bundle.sh` was run again: the app is 18 MB with these changes, ad hoc signed under the hardened runtime as before. The rebuilt bundle itself was not started.

Found and fixed on the way:

- **Shortcuts that act on the window did nothing when they arrived as keys.** ⌘O, ⌘W, ⌘M and the new ⌘, reached their handlers while the window was handling the key, and the window cannot be reached from inside that. They now run just after. The menu items were not affected, which is why Phase 5's check of ⌘Q, which needs no window, did not show it.
- A domain written by the model as a bold list item kept its asterisks.
- The stand-in dropped a second request made while it was writing out the first.

Not done, and not checked:

- Whether the leads and the domains are *good*. They were read by the person who built this, on two repositories. A domain is a guess about intent drawn from names and dependencies; on a repository laid out by layer and not by feature it may only restate the folders.
- Following the system's appearance, and its reduce-motion setting, have not been seen to change anything: this machine stayed dark with full motion, and scripted runs ignore the system's appearance on purpose. The light palette was judged from four stills.
- No real click has saved a setting: scripted runs do not write the file, so that path is covered by its test only.
- Going on to the next function of a path asks the model about that function as soon as → is pressed. The caption warns of it, but a long path walked end to end is one request per function.
- The find box does not search boxes: a crate behind zed's "+ 182 more" still cannot be found by name.
- Colouring for anything but the three languages, and for JSX inside TypeScript.

**Phase 7. Routes.** **Built, and checked by tests, on six real repositories from the command line, and by script in the app on two. No model was called. Nobody has used it by hand.** A web application is entered by its URLs, and until now the rail listed only programs, commands and library roots: the Django website showed two entry points and cal.com none of its pages.

How a route is found. Nothing is run and no model is asked: a route is listed only when its path is written out in the code.

- **Each file is read on its own**, in the same pass that reads its symbols, and leaves facts in the new `routes` table: a route, a mount, or a router's prefix. Django: `path`, `re_path` and `url` in a file that imports from `django.urls`, with `include(...)` as a mount and the view read through `.as_view()` and wrappers such as `login_required(...)`. FastAPI and Flask: `@app.get("/x")`, `@bp.route("/x", methods=[...])`, `add_url_rule`, `add_api_route`, `APIRouter(prefix=...)`, `Blueprint(url_prefix=...)`, `include_router` and `register_blueprint`. Express-style (Express, Koa, Fastify, Hono): `app.get('/x', handler)`, `router.route('/x').get(a).post(b)`, `app.use('/api', router)`, `register(routes, { prefix })`. NestJS: `@Get(':id')` on a method of a class marked `@Controller('users')`.
- **The facts are joined afterwards**, when entry points are rebuilt: a file's routes take the prefix of every place that mounts it (up to four), a handler named as `views.index` or `controller.list` is followed through the file's imports to its function, through `__init__.py` re-exports, `export * from` and `export { x as y }`, and `self.index` to the method of that name.
- **Next.js needs no reading.** Under a folder whose `package.json` depends on `next`, `app/**/page.*` is a page, `app/**/route.*` is one route per exported method, and `pages/**` are pages and API routes. Route groups `(shop)` and slots `@modal` are left out of the URL.
- **A handler written in place**, `app.get('/health', (req, res) => {...})`, becomes a function named after its route, so that what it calls is its own and it can be walked from. `exports.list = function ...` is now a function called `list`; before, CommonJS handlers were not symbols at all.
- **A path that starts at a class** (a Django class-based view) goes on through the class's methods and the classes it extends. Before, it stopped at once.
- **Honest about what is not written.** `include_router(api, prefix=settings.API_V1_STR)` gives `/{settings.API_V1_STR}/items/`: the path says something comes first and does not guess what. A controller whose prefix is a constant from another file is left out. Routes in test files are never listed.

Where they show. `recon entries` lists them; `recon flows "GET /users/{id}"` starts from one. The rail has a Routes group after Programs, in URL order, eight shown and the rest behind "Show all"; the find box searches them by URL. A long file path in the rail now keeps its end, the file's own name and line, which is what tells two routes apart. "Start here" is told how many URLs there are and shown the six shortest, so the prompt does not grow with the application: cal.com's, with 362 routes, is about 1,390 tokens. A repository with no routes is given the same prompt as before, so that what was kept for it is still found; that was read from the code, not run.

| | Routes | With no function in the repository | Notes |
|---|---|---|---|
| djangoproject.com (Django site) | 111 | 37 | The 37 are answered by Django itself: `TemplateView`, `RedirectView`, the auth views, the admin |
| django (the framework) | 35 | 0 | The admin's and auth's own URL sets, listed without the prefix a project gives them |
| cal.com | 362 | 5 | 187 Next.js pages and handlers, 175 NestJS. The source has 175 route decorators |
| full-stack-fastapi-template | 23 | 0 | All under `/{settings.API_V1_STR}` |
| flask (its examples) | 16 | 0 | |
| express (its examples) | 52 | 0 | |

Checked:

- 70 tests pass. 12 are new end-to-end tests that write a small application for each framework and compare the list of routes and the function each starts in, among them: a client's `axios.get('/users')` is not a route, `@mock.patch("a.b")` is not a route, a test's own `urls.py` is ignored, a route follows an edit that changes only its path, and a handler follows a change in the `__init__.py` that passes it on.
- `recon verify` on all six: an index kept up to date and one built fresh agree, routes included.
- Cost: nothing measurable. Indexing django and cal.com takes the same 1.1 to 1.2 s and their indexes are 9.7 and 7.1 MB, each under 100 KB larger. The app on cal.com rests at 136 MB with 483 entry points in the rail (133 before).
- In the app, by script with the stand-in, on djangoproject.com and cal.com: the Routes group, choosing a route (the map goes to its handler's box), and finding routes by typing part of a URL. Stills read by eye.

The main thing found: **a route seldom has a path to follow yet.** Of the distinct routes, 9 of 107 on the Django site, 4 of 23 on the FastAPI template, 5 of 14 on Flask's examples and none of Express's 31 reach a database, the network, files or another program. The route opens at the right function and can be read and walked through, but the rail says "no path from here" for most. The reason is not the routes: a path ends where a call goes through a known library's import, and web code reaches its database through its own model classes (`Entry.objects.filter(...)`, `session.exec(...)`, `prisma.user.findMany(...)`) and answers through `render` and `res.json`. The same gap was there for programs; routes make it plain, because nearly every route does exactly this.

Not done, and not checked:

- Recognising an ORM call or a rendered response as where a path ends. Done next, in Phase 8.
- axum, actix and other Rust frameworks; tRPC procedures (cal.com's 30 `/api/trpc/...` routes are each one handler for many procedures); Django REST framework routers (`router.register`), which make their URLs at run time; Flask's `MethodView`; Nest's `@Version` and a global prefix set in `main.ts`; SvelteKit, Remix and other file-routed frameworks.
- Imports through a `tsconfig` path alias or another workspace package are not followed when looking for a handler, which is why 5 of cal.com's routes show only their file. The resolver that builds the call graph does follow them; the route lookup has its own, simpler one.
- A route with no function in the repository opens the top of the file that declares it, not the line.
- A list of 362 routes is long, and nobody has pressed "Show all" on it. It is in URL order and can be searched, but it is not grouped by application: cal.com's web app, API and example apps are in one list.
- Whether the routes found are *all* the routes was checked by count on cal.com's NestJS API only. Elsewhere the lists were read against the URL files by the person who built this.

**Phase 8. Where a path ends.** **Built, and checked by tests, on the same six repositories and vscode from the command line, and by script in the app on three. No model was called. Nobody has used it by hand.** Phase 7 found the routes and found that most led nowhere: a path ended only where a call went straight through a known library's import, and web code almost never does that.

A call now also counts when what it is made on leads back to such an import. Each rule still rests on a library the code names somewhere, not on what a method happens to be called:

- **A model class.** A class of the repository that descends from an ORM's base class, through as many of the repository's own classes as it takes (`class Entry(Base)`, `class Base(models.Model)`). `Entry.objects.filter(...)` and `User.query.all()` count because they go through an attribute of the class; `entry.save()` because `save` is one of about thirty things a model is asked to do. `Item.model_validate(data)` does not: a model class is also plain data. Django, SQLAlchemy, Flask-SQLAlchemy, SQLModel, peewee, mongoengine, Tortoise; Sequelize and TypeORM entities in JavaScript.
- **A shared object.** A module-level name records what it was made from: `engine = create_engine(url)`, `db = SQLAlchemy()`, `export const prisma = new PrismaClient()`, `const User = mongoose.model(...)`. A call on it in any file that imports it counts as a call into that library. `class User(db.Model)` is then a model class too.
- **A typed parameter.** In Python, `def read(session: Session)` makes `session.exec(...)` a call on `Session`. `Optional[...]`, `X | None`, a type in quotes and `Annotated[Session, Depends(get_db)]` are read, and a name that stands for one (`SessionDep = Annotated[...]` in another file) is followed.
- **Django's declarations.** `model = Entry` in a class body is recorded as the query the framework makes for it, and a class that extends one of `django.views.generic` answers through it.
- **Prisma.** Its client is kept in whatever the application chose, and its generated code is not in a checkout, so cal.com's `PrismaClient` is imported from a file that does not exist. Three ways in: the shared-object rule where the import leads to `@prisma/client`; an import of `PrismaClient` that leads nowhere is taken to be that; and, in a repository whose `package.json` depends on Prisma, a call shaped `<client>.<model>.<query>()` whose query is one of Prisma's own words (`findMany`, `findUnique`, `updateMany`, `$queryRaw`) or, when something in the chain is called `prisma`, one it shares with everything else (`create`, `update`, `count`). This last is the one rule that goes by names. A method of the repository that matched the call is taken at its word over it.
- **The reply** is a sixth kind of ending, "Reply" in the app. `render`, `redirect`, `JsonResponse` and the like in Django, Flask, FastAPI and Starlette; `NextResponse` and the built-in `Response`; and in Node, a call that sends (`res.json`, `res.render`, `res.status(404).send`) on the second parameter of a function whose parameters are `(req, res)`. A reply does not stop a path as the others do, since what the handler read to build it is further on, and a path that reaches only a reply is listed after every path that reaches something.

Two things were added because routes could not be followed without them, and they made the call graph firmer everywhere:

- **What a class was given.** `constructor(private readonly users: UsersService)`, or a field with its type written, makes `this.users.create()` a call to `UsersService.create`. This is how NestJS and Angular code is wired, and before it every such call was matched by name or not at all. A field declared by a class this one extends is found too.
- **What a name or parameter holds**, where it is a class of the repository: `service = Service()` at module level and `def notify(mailer: Mailer)` in Python, `export const users = new UserService()` and `function f(repo: UserRepo)` in TypeScript.

Of each repository's distinct routes, how many have a path to a database, the network, files or another program:

| | Routes | Before | Now | A reply only | No path |
|---|---|---|---|---|---|
| djangoproject.com | 107 | 9 | 52 | 18 | 37 |
| full-stack-fastapi-template | 23 | 4 | 20 | 0 | 3 |
| cal.com | 342 | not measured | 216 | 13 | 113 |
| express (its examples) | 31 | 0 | 1 | 25 | 5 |
| flask (its examples) | 14 | 5 | 5 | 0 | 9 |

- On the Django site 34 of the 37 without a path are the routes with no function in the repository, and the other 3 extend a view from a third-party package. Of the 70 routes that have a function, 67 now lead somewhere.
- cal.com reached 138 with the library and Prisma rules alone and 216 once a class called what its constructor was given. `POST /v2/webhooks` goes controller, service, repository, `this.dbWrite.prisma.webhook.create`. Of the 113 left, 13 are NestJS routes, 66 are pages (a React component reads nothing itself) and 34 are tRPC catch-alls, handlers behind a path alias and the example apps.
- The three FastAPI routes and five Express routes left do nothing but return or pass an error on. That is the right answer.
- Flask's examples did not move because the repository is Flask: `render_template` is its own code there, not a library. The same holds for django's own 29 routes. Neither was tried on an application that only uses the framework.

What it did to the call graph, which nothing in this phase set out to change: on cal.com, calls matched by name alone fell from 1,761 to 1,039 and the exact share of internal references rose from 90% to 93%. On vscode, edges through a known type rose from 103,429 to 137,082 and edges matched by name fell from 98,706 to 79,027. ripgrep's index is unchanged: no rule here touches Rust.

Checked:

- 80 tests pass. 9 are new end-to-end tests that write a small application for each rule and compare the paths found, among them the cases that must find nothing: validating a model, a `findMany` in a repository that does not use Prisma, a repository's own method called `findMany`, `update` on something not called `prisma`, lodash's `groupBy`, and `fetch(url).then((res) => res.json())`, where `res` is not a reply.
- `recon verify` on all six: no differences. And on cal.com, changing the type written for the one shared `prisma` object re-resolved the 1,502 files that depend on it and left an index that agrees with a fresh one, there and back.
- Cost. The indexes grew by 37 KB (django) and 377 KB (cal.com, to 7.5 MB); peak memory indexing them is 68 and 50 MB as before; resolving cal.com takes 0.39 s of the whole. Whole index times were 1.8 s for each against 1.1 to 1.2 s before, on a machine that was busy with other work this time; how much of that is this phase was not separated. vscode: 209 MB peak, 95.8 MB index.
- cal.com's "Start here" prompt is about 1,410 tokens, 25 more than before.
- In the app, by script with the stand-in: a Django route played to `Entry.objects.published()` with the line marked, cal.com's webhook route played through its three classes to the Prisma call, and an Express route that only replies.

Found and fixed on the way: a path of one step never showed on the map where it leaves, because the label waited for a move to the last step that such a path does not make. Paths that only reply are mostly one step, which is how it showed.

Not done, and not checked:

- **Which table.** The ending says "Database · django.db", not "Entry". The model class is known when the mark is made and is thrown away.
- What a class was given is followed one step, `this.users.x()`, and only where the type is a class. A type that is an interface (a port with several implementations) falls back to matching by name, as does `this.a.b.x()`, a local with a written type in TypeScript, and in Python an attribute set in `__init__` (`self.repo = repo`).
- The Prisma rule that goes by names will miss `tx.user.update(...)` in a transaction, where nothing is called `prisma` and the word is everyone's, and could mark a call that is not Prisma's in a repository that also uses it. It was read on cal.com, where 854 database marks come from it and 720 from the import, and not audited.
- The built-in `Response` counts wherever it is made. In vscode 286 of the 306 places are tests, which no path enters; the 20 others are a service worker and request handlers.
- Caches (`django.core.cache`), tasks sent to a queue with `.delay()`, Django REST framework serializers and SQLAlchemy sessions made by a factory (`Session = sessionmaker(...)`) are not recognised. SQLAlchemy, Flask-SQLAlchemy, peewee, mongoengine, Sequelize, TypeORM and mongoose were checked by the small tests or not at all, not on a real application.
- A kept "Start here" or domains answer for a repository whose endings changed is asked for again the next time it is wanted, since what is sent changed.
- Light theme, and zed, were not looked at again.

**Phase 9. What changed.** **Built, and checked by tests, from the command line on this repository, ripgrep and vscode, and by script in the app on the FastAPI template. One request was sent to the model. Nobody has used it by hand.** The reader this is for is someone whose code is being written while they are not looking. The question is "what is different from when I last understood this", and the answer should be in functions and where they lead, not in line numbers.

How it works:

- **The comparison** (`recon-core/src/changes.rs`). Git says which files differ from a commit and on which lines; files git has never been told about count as new. Each changed file of a language Recon reads is then read twice, as it was at the commit and as it is, and the two lists of symbols are compared by name and kind. A symbol is *new*, *removed*, or *changed* when the lines that are its own differ. Lines belonging to something declared inside it are not its own, and neither are the comments and attributes written above a member, so adding a documented method does not make its class "changed". Blank lines are ignored, and moving a function within a file changes nothing. Git is run as a program and only asked to read; no library was added.
- **What the index adds.** For each new or changed function still in the index: the repository functions called on its changed lines, and the ways out of the process on them (database, network, files, another program, the reply). A route is part of the change when the line that declares it changed, its file is new, or the function that answers it is new.
- **Three things to compare with.** The last commit ("not yet committed"), where the branch left the main one, and **your last visit**.
- **A visit** is the commit that was checked out plus a fingerprint of every file that differed from it, kept in `<index>.seen.json`. Code files that were being edited are also kept as they were, compressed, in `<index>.seen/`, up to 4 MB a visit, so the next visit is compared with what was actually on screen and not with the commit. A file that was mid-edit then and reads the same now is not listed. One that was put back to what the commit has, or was new then and is gone, is listed, though git sees no difference. Where nothing was kept, the file is compared with the commit and says so.
- **When a visit ends.** Opening a repository after 30 minutes away, or coming back to the window after 30 minutes away, makes what was last looked at the thing compared with. "Mark all of it as seen" does it at once. What "last looked at" means is the repository as it was the last time the index caught up while the window was in front, or when the window was left.
- **In the app.** A section at the top of the rail when there is anything in it, at the foot when there is not: what it is compared with and a switch to the next comparison, counts, the routes, and the files, most changed first, tests after other code. A file opens to its functions, each with where its changed lines leave the process. Clicking a file shows it on the map; clicking a function opens it in the drawer with a bar down the lines that changed. Boxes that changed carry a dot, green for new and amber for changed, as does every box holding one. "Show it on the map" steps everything else back, as a domain does, and brings the files out if there are 24 or fewer. The comparison is worked out on another thread after every index and whenever the window comes forward.
- **The model's part** is one request with no tools: what the commits say, then the list above cut to about 1,500 tokens, asking for three to five sentences. It is asked for by the reader and kept until the change is a different one; without being asked, only a kept answer is looked for, which sends nothing.
- `recon changes <repo> [--since <commit>] [--branch] [--sum [--dry]]` prints the same thing.

Checked:

- 95 tests pass, 15 of them new. Seven build a git repository in a temp folder and cover: each kind of change to a function and a file, a moved file, what the index adds and what it leaves out (a route whose file changed but which did not), a visit compared with what it kept, the same with nothing kept, a file put back, commits made since the visit, and letting go of kept files no visit refers to.
- Cost, from the command line. This repository against its first commit: 68 files, 870 functions and types, 0.20 s, 22 MB at peak. ripgrep with nothing changed: 74 ms. vscode with a function added to 800 files: 2.0 s, 40 MB; 600 files are compared in detail and the other 200 as whole files. The kept copies for the test below were 20 to 32 KB.
- In the app, by script with the stand-in, on the FastAPI template: a first launch, then an edit that adds a route file, changes one function, adds one that calls `httpx`, removes one and touches the README. The next launch listed five files, the route, `items_report` reaching the database, `save` the filesystem and `audit` the network; lit them on the map; and opened a function with its lines marked. After a further edit to two files that were already mid-edit, the launch after that listed only those two, one with `+4 −0` and the single new function, which is the visit's kept copy at work. An edit made while the app was open appeared without doing anything. Switching the comparison, the summary, "Mark all of it as seen" and the light theme were each looked at.
- One request to the model (Codex 0.180.0, 538 tokens in, 115 out, 7 s) on that change. It named the new route and its database and file access, the network call behind `audit`, the removed function, and said of the one function the list gave no detail on that the index does not show what it does.

Found and fixed on the way: comparing a mid-edit file with the commit, which was the first design, listed everything since the commit as new again at every visit. With an agent leaving work uncommitted for days that is the usual case, not the odd one, so the kept copies were added before anything else was built on it.

Not done, and not checked:

- The 30-minute rule was tested as a function and not with a real window left alone. In a scripted run every launch is a visit.
- A renamed function is one removed and one new. A file moved without git being told is one removed and one new as well.
- The index keeps one line for each function a function calls, and one for each kind of way out. A second call to something already called, added on another line, is not listed among the calls on changed lines.
- What removed code called or reached is not known: the index is of the code as it is.
- Two commits are not compared with each other. It is always the files as they are now against an earlier point.
- Past 600 changed code files the rest are compared as whole files, and past 3,000 files no changed lines are worked out. Neither limit was reached on a real change.
- A removed file has no box, so the map says nothing of it; the rail lists it. An open box that holds a change has no dot, only a tinted border while the change is lit.
- The command and the app word the comparison differently in what they send, so an answer kept by one is not found by the other.
- Submodules and git worktrees were not tried. Without `git` on the path, or outside a repository, there is no section.
- cal.com, django and zed were not opened in the app for this.

**Phase 10. What a change affects.** **Built, and checked by tests, from the command line on five repositories, and by script in the app on two. No model was called. Nobody has used it by hand.** Phase 9 says which functions changed. The question after an agent has been at work is one step on: which parts of the product now behave differently.

How it works:

- **A walk backwards** (`query::ways_to`). From every function, method and class that is new or changed, all at once, back through whatever calls it, cheapest first, with the steps and costs a path has going forwards: a call matched by name costs three, a method is reached from its class and a class from the classes that extend it, test code is never entered. Each entry point the walk arrives at is listed with the way from it to the nearest changed function. Libraries are not listed, since a library is entered wherever its callers choose.
- It differs from a path in two things. A path stops where code leaves the process; this passes through, because what a function calls after its database query still runs. And a component that is rendered counts as run by what renders it. Without that, cal.com's pages, which reach most of their code as `<Component />`, were mostly missed: 82 of 362 routes for a change to its six most-used functions, 141 with it.
- **Shown** as a count against the whole, "1 of 3 programs and 8 of 23 routes run it", in the command's output, in what the model is sent (ten of them, shortest way first) and in the rail under the counts. The rail lists four with the way written under each and the rest behind "Show all". Clicking one plays the way on the map as a path, ending at the changed function with its changed lines marked in the drawer; a step that is a render says "renders". An entry point that is itself what changed opens as a changed function does. Where there are entry points and none is reached, the rail says no route or program is known to run it.
- `recon changes` prints it; `affected:<n>` in a script plays the nth.

Checked:

- 96 tests pass, one of them new: two routes named by their nearest changed function with the lines of each call, a third left out, a new function nothing calls, and no index.
- FastAPI template, one line added to the password hashing function: the six routes that create a user or set a password and the program that seeds the database, and not the login route, which only verifies. 105 ms.
- The Django site: a method changed on a class five blog views extend named those five routes, each through the base class; a method on one view class named its route.
- cal.com, its six most-called functions: 141 of 362 routes, 0.41 s. Zed, its hundred most-called: 10 of 37 programs.
- In the app, by script with the stand-in, in both themes: the list, a three-step way played and put away again by a second click and by Escape, its last step in the drawer with the changed line marked, a five-step way from a program, and on cal.com a way through a rendered component.

Found on the way and not fixed: a file named `tests.py`, as Django apps have, is not taken for test code, so its helpers are listed among the functions a change touches. Changing that changes every index, so it wants its own pass.

Not done, and not checked:

- **It is only as complete as the calls are known.** VS Code, a hundred most-called functions changed: no entry point reached, because the index knows two Rust programs, three routes and the package scripts there, and the editor itself is started by a loader. The Django site, six most-called functions: one route of 111, since most are reached from templates and model properties. The rail says "is known to", and that is the most it can say.
- One way for each entry point, to the nearest changed function. That a route also runs three other changed functions further on is not said.
- Only functions, methods and classes are walked back from. A changed constant, type or variable (which is what a component written as `const X = () => ...` may be) is run from nowhere as far as this goes. So is a changed constructor, unless the class is itself the entry point: making an object is not followed, as it is not in a path.
- What used to run removed code is not known.
- The walk stops at a cost of 14 and after 40,000 functions. On VS Code with a hundred changed functions the comparison took 2.8 s against 0.22 s with nothing changed; it runs off the main thread.
- A way reads `create_user > create_user` when a route's function and the function it calls share a name. The file tells them apart in the drawer, not in the list.
- Paths going forwards still do not follow rendering, so a route's listed paths and its way to a change can disagree on cal.com.
- The summary prompt now asks which routes or programs behave differently. No request was made with it, and a summary kept from before is asked for again.

**Phase 11. Two gaps closed.** **Built, and checked by tests, by rebuilding and verifying seven indexes, and by script in the app on one route. No model was called.** Both were found in Phase 10.

- **A path goes on through what is rendered.** `<Form />` runs `Form`, so a path, the call tree and the calls listed for a changed function now follow it as they follow a call, at the same cost. The step is marked: "(rendered)" on the command line, "renders Form on line 12" in the drawer. On cal.com the routes whose paths reach something went from 216 to 235 of 342, those with no path from 113 to 94, and those that reach the network from 14 to 38, since a page's requests are mostly made by hooks inside its components. The four other web repositories have no such code and did not change.
- **A file of tests beside the code is test code.** `tests.py`, `tests.rs`, `tests.ts` and pytest's `conftest.py` now count, as a `tests/` folder and `test_x.py` already did. The Django site went from 28 test files to 39, Zed from 114 to 122 and Django from 2,043 to 2,045, where one entry point that was a test script is no longer listed. What follows from it is what already followed for test code: no path enters it, it is laid out last, and a call from shipping code that matches it only by name is not drawn.
- The index version is 8, so an index made before is made again when it is opened.

Checked: 98 tests pass, two of them new (a Next.js page that reaches the network through a component it renders, and the names that are and are not test code). All nine test indexes were rebuilt; `recon verify` on seven found no differences. cal.com's "Start here" prompt is about 1,419 tokens, nine more than before. In the app, a cal.com route was played through three rendered components to the request at the end.

Not done:

- A component written as `const Form = () => ...` is a variable to the index, and rendering it is not followed. cal.com has about 1,200 such links.
- `test.py`, `test.rs` and names ending in `_tests` are not taken for tests, because each has shipping code under it somewhere (Django's `test` command, Zed's `run_tests.rs`). Zed has some 35 files of tests named that way.
- The prompt that narrates a path still calls it a call path and does not mark a rendered step; the lines it shows do.
- 94 of cal.com's routes still have no path.

**Phase 12. A name that holds a component.** **Built, and checked by tests, by rebuilding and verifying seven indexes, and by script in the app on one route. No model was called.** After Phase 11, cal.com still rendered 204 things the index calls variables, through about 1,200 links, and no path went through them.

What they are, from reading 204 of them: a third are `forwardRef(...)`, a third are icons made by one factory, an eighth are `dynamic(() => import(...))`, and the rest are `memo(...)`, contexts and plain aliases. Two were arrow functions; those the index already takes for functions. So this was never about how a component is written, only about what it is wrapped in.

- **A name that is itself called or rendered is entered.** The calls made where it is set up were already recorded as its calls, so `const Row = forwardRef((props, ref) => ...)` needed no new reading, only a walk that does not stop at it. This holds for a path, the call tree, the calls listed for a changed function and the walk back from a change. Calling a member of a value does not enter it: after `settings.read()`, what `settings` was set up with is not known to run.
- **A lazy import leads to what it loads.** `() => import("./Form")` is recorded as a call to that file's default export, and `() => import("./a").then((m) => m.Form)` as a call to `Form`. An `import()` that is not the whole of such a loader is left as it was, since what the code around it does with the module is not known.
- **A wrapper leads to what it wraps.** `memo(Table)`, `forwardRef(Inner)`, `observer(X)` and `withSomething(X)` call what they are given, also when that is imported or written further down the file, and a cast around the call no longer hides it.
- The index version is 9.

Checked: 99 tests pass, one of them new: a page whose paths go through a lazy import of a default and of a named export, a `forwardRef` with the function written in it and a `memo` of an imported one, a page that only calls a member of a value and has no path, and the way back from a component to the route. All nine indexes were rebuilt; `recon verify` on seven found no differences. cal.com gained 128 links and VS Code 48; the others have the same number as before. On cal.com the routes whose paths reach something went from 235 to 245 of 342, and those with no path from 94 to 84. Most of the ten come through `const getData = withAppDirSsr(getServerSideProps)`, which is how its pages load their data. "Start here" for cal.com is still about 1,419 tokens. In the app, one such route was played to the database with the held name as its second step.

Not done:

- 84 of cal.com's routes still have no path. Sorted by what the index holds for them and not read one by one: 35 are the tRPC endpoints, one for each router, whose procedures are chosen by name at run time; 26 are pages whose calls lead to nothing that leaves the process, error and logout pages among them; 9 belong to an example app; the rest are API handlers with nothing or almost nothing below them. tRPC is the one framework that would move this number.
- An alias, `const Tooltip = Primitive.Root`, and an object of components rendered as `<Bar.Root>` lead nowhere.
- A higher-order component with a name of its own (`connect(...)(Form)`, `styled(Button)`) is not recognised, and neither is a loader that awaits the import inside a block.
- The calls made where a name is set up run when the file loads, not when the name is rendered. For a wrapper that is the same code; for something like `const Icon = createIcon(...)` the path says rendering `Icon` runs `createIcon`, which is true of what `createIcon` returns and loose about when.

**Phase 13. Which tables a path reads and writes.** **Built, and checked by tests, against cal.com's own schema, by verifying seven indexes, and by script in the app on two routes. No model was called.** A path used to end at "database (prisma)". It now ends at "reads VerificationToken, User".

- **Where a table's name comes from.** A model that calls are made on (`Entry.objects.filter()`), a model or a row that a function is given (`session.add(item)`, `get_object_or_404(Feed)`), a Prisma call (`prisma.booking.findMany()`, `tx.booking.update()`), Kysely's `selectFrom("Booking")`, and SQL written in the code, in any of the three languages. A name that leads to no model class is dropped and not guessed at.
- **Read or write is judged by the whole chain.** `Entry.objects.filter(...).delete()` is a write. A method of the project's own manager, `Release.objects.current()`, is said to "use" the table, since what it does is not known.
- **Where it shows.** The rail, the note on the map, the drawer (which marks the first line for each table), the list of what changed, `recon flows`, and what the chat gets from `trace` and `search`. After one path of each kind, the rail prefers a path to tables not yet shown.
- **The other way round.** `recon tables <repo>` lists the tables, and with a name says what writes and reads that one and which entry points come to it. Entry points that rest on a name match are counted and not listed: the first ones listed for cal.com's `Webhook` were nonsense, led there by a method called `disconnect`.
- Two older faults were fixed on the way. A call on the project's own repository class (`this.deps.bookingRepository.deleteMany()`) was taken for the query itself, which ended the path a step early. A path's title ran underneath the Timeline and Ask buttons.

Checked: of cal.com's 1,871 marks, all but 6 name a table in its `schema.prisma`; 4 of the 1,828 that could be compared with the text differ on read or write; and of 2,008 calls on a model in the text, 3 are in a file with no mark for that table. The check looks for calls of the same shape as the extractor does, so it cannot show a way of asking that neither knows. A sample of 40 marks in the Django site and the FastAPI template was read by eye. It showed one fault, a constant kept on a model class, which was fixed. cal.com's routes that reach something went from 245 to 247 of 342 and the Django site's from 52 to 54 of 107. "Start here" for cal.com is still about 1,420 tokens.

Not done:

- What Prisma brings along with `include`, or writes inside another write, is not named. Only the model asked is.
- cal.com's six marks for Salesforce objects (`Lead`, `Contact`, `Event`) are queries in Salesforce's own SQL, sent over the network, and are wrongly called database tables.
- A Django relation followed backwards (`user.entry_set.all()`), and a manager's own `self.filter()`, name no table.
- Drizzle, tables made with SQLAlchemy's `Table(...)`, and SQL kept in a constant or built up in pieces.
- The same table named by its model in one place and in SQL in another is two entries when the names differ by more than case. cal.com's `User` is the table `users`, and three functions that name it so are listed apart.

**Phase 14. Tables in the rail.** **Built, and checked by tests, by walking the other way on three projects, and by script in the app on five. No model was called.** Phase 13 could say who touches a table on the command line only.

- **A Tables section** sits above the entry points, with the most used tables first and how many functions read and write each. It is left out where the code names no table. Opening one lists the routes and programs that reach it, those that write it first, each with its way there. Clicking one plays that way on the map and ends at the table.
- **The box at the top finds tables too.**
- **Each way ends at a write where there is one.** The nearest function a route reaches may only read, with one that writes a step further on, so writers and readers are looked for separately.
- **Name matches are never followed here**, only counted: "9 more may, going by a name that matches". Before, a route was judged by its cheapest way alone, so one with a sure way and a cheaper guess counted as a guess.
- **Code outside any function counts.** A script that asks the database at its top level is now found.
- Names that differ only in case are one table, so cal.com has 83 and not 87.
- A table that no route or program is known to reach lists the functions that touch it instead.

Checked: from each route of cal.com, the Django site and the FastAPI template whose name is its own, every path without a guess was walked forward to its end. Of the 596 pairs of a route and a table that gave, all were in the table's own list, and none was missing its write. Opening cal.com's most used table takes about 23 ms. A route added to a file while a table was open appeared in the list.

**The two gaps left by that, closed.** **Built, and checked by tests, by script in the app on two projects, and by one question asked of the real model twice.**

- **Opening a table lights the files that touch it on the map**, in one colour where they write it and another where they only read or use it, with a key at the top left. Up to 24 files are brought out of their boxes; more than that are shown by the boxes they are in. Playing a route's way takes the map over, and the light comes back when the way is put away. Escape puts the light away, and "Show it on the map" brings it back.
- **The chat is told which routes reach a table.** A search for a table's name, or for something like "routes that write the Booking table", gives the functions that touch it and the routes and programs that reach it, each with its file and line and the function its way ends at. A question also says which table is open in the rail, and which way to a table is playing.
- **What the real model showed.** Asked which routes write cal.com's `Attendee`, it first named 7 of the 10 and spent five more lookups after the rest, because the reply listed six and did not say how each got there. The reply now lists up to twelve, with where each ends. Asked again, it covered all ten, with 26,643 tokens of input where the first took 38,430 (6,380 and 6,979 of them not cached). That lookup is about 1,080 tokens, up from 615. It is one question asked once each way, so the saving is a sign and not a measure.
- Code opened from the rail, for a table or a change, is no longer labelled "Cited in the answer".

Not done: a table that more than twelve routes write is not listed whole to the chat, only counted, with a word that the rail has the rest.

**Phase 15. The window, redesigned.** **Built to a mockup that was agreed first, and checked by tests and by pictures from scripted runs on seven projects. No model was called: the replies in those pictures are a stand-in's.** The old window was noisy: boxes inside boxes with lines between them, many text sizes, and a list down the left that held everything.

- **Five rules.** IBM Plex Sans for words and IBM Plex Mono for code, both carried in the app. Three text sizes and no more: 11, 13 and 17. Light comes from above: what lies higher is lighter, and a raised thing has a light top edge and a dark bottom one, a sunken thing the reverse. Condensed, with room inside each part. One accent, green, for the current step and the selection, and one orange, for what writes data.
- **Green says two things, and says them differently.** What is picked or open, and on the map everything on the way to it, is lit from its edges: the green the lines are drawn in, fading toward the middle, where the surface it would have anyway shows through. A button filled with that green is the main thing to do where it stands, and there is at most one of those together: "Read the code" for something that can be read, "Show on the map" on a page, play for a path. One that costs tokens is not chosen over one that does not. The greys are further apart than they were at first, and the lines and the lesser words are lighter. (Added later.)
- **The map is filled edge to edge.** Each part takes room by its lines of code, with the parts in it drawn inside. Apps stand above what they use, and what everything uses is at the bottom. Test files are left out and counted in the bar. Parts too small to name are gathered into one that can be opened. No lines are drawn at rest: selecting a part lights what it uses and what uses it.
- **Looking into a part** gives it the whole map, with the way back in the bar above. A file shows its functions.
- **A path has its own view.** One column for each part it goes through and one card for each step, with the line that makes the call. A small map in the corner shows where that is. Before, the path was drawn over the map.
- **The list on the left has three tabs**: Routes (or Programs), Tables, Changes. A box above them finds any of it. An orange dot marks a route known to write data. Two routes with one address are told apart by their version or directory.
- **One panel on the right**, for Code or Ask. Before, both could be open and left the map a sliver. "Start here" and Domains are in Ask, since the model suggests them. The timeline opens from the bar.

Not done, and not checked:

- Nobody has used it by hand. The pictures are stills, and the moves between them were not watched.
- Late frames were not measured: the test window was not on show, so the display was not asking for frames. Painting one took 0.6 ms on average and 6 ms at worst on zed.
- A file with hundreds of small functions is mostly one part marked "310 more" (ripgrep's `defs.rs`).

**What a second look at that window found, put right.** **Built, and checked by tests and by pictures from scripted runs on five projects, two of the moves slowed ten times and looked at midway. No model was called.**

- **The map says what each part is for before anything is clicked**, in the code's own words: the description in a package's manifest, the comment a directory's first file or a file opens with, the doc comment of a function, or the first sentence of a README. Where the code says nothing, the names of the largest things inside stand there, and a big part says what it uses. It is read from disk, in the background, for what is on the screen only. Nothing is stored and no tokens are used.
- **"52 more" names what is in it**, largest first, as far as there is room.
- **Selecting a part** raises the parts inside it too, so that what lies on top is still the lighter. What it uses and what uses it are told apart in words and by an arrow, and each part inside says its own share.
- **Explain is last in the bar**, away from where Timeline stands when nothing is selected, since it costs tokens.
- **Moves.** When a part is opened the old names are gone before the new ones come. On a path, a step stays lit until the line leaves it, and the next is lit when the line arrives.
- **Code folds to the width of the panel**, at a point or a comma and not inside a name, and the scrollbar has its own margin. A step's card starts at the call it is there to show.
- **Paths that come to the same are listed under one heading**, by the function that does it.
- **Light mode** has more between its surfaces, and an orange for dots and lines beside the darker one for words. What is stepped back can still be read.
- **A folder that cannot be opened** says so, with a button to open another. Links are underlined.

Not done: a part is only described as well as its author did. VS Code's `terminalContrib` shows a sentence from its README about where tests are kept. The moves have still not been watched at full speed by hand, and late frames are still not measured.

**Phase 16. No sidebar: everything is on the canvas.** **Built, and checked by tests and by pictures from scripted runs on cal.com, VS Code, django and Recon itself, with the clicks, the wheel and the keys sent through the app's own handlers. No model was called. Nobody has used it by hand.**

The column on the left is gone, and the canvas has the whole width. What it listed is reached the way everything else is, by going into a block and coming back out.

- **Three blocks stand over the map**: Routes (or Programs, or both), Tables and Changes, each with its count and the first of what is in it. One is left out where there is nothing for it to hold.
- **Each opens a page that fills the canvas**, with its lists side by side in cards, so that cal.com's 83 tables are seen at once and its 362 routes in a few turns of the wheel.
- **The trail in the bar begins with the project's name** and says where the reader is: `cal.com / Tables / Booking / GET /api/link`. Each part of it can be clicked, and Escape goes back one.
- **The page of a table and the page of what changed show the map drawn small**, with the parts they touch picked out. "Show on the map" lights them on the map itself.
- **The paths from one start** are a list under a button in the bar, "writes Task, 1 of 12".
- **Find** is a box over the canvas, from the bar or with ⌘F: tables first, then routes and programs, then functions. The arrow keys choose, Return goes there, and two functions of one name in one file show their lines.
- **Moves.** What was there is mostly gone before what comes is seen, so that no two texts are read through each other.

Two faults were found on the way. A part that was both selected and under the pointer had the same shade as the parts on it. And the lines added and removed could read "+0 −0" for a file changed since the last visit, because two comparisons running at once shared one scratch file, and because tidying the folder after one took away the file another was reading. Each now has its own and it is left alone while it is new. A test runs several together, and fails without either half of that.

Not done: the moves have not been watched at full speed by hand. A path opened from "Find" or from the chat goes back to the page it was opened over, not to the box or the chat.

**Phase 17. Room, and one meaning for a click.** **Built, and checked by tests and by pictures from scripted runs on cal.com, ripgrep, djangoproject.com, the FastAPI template and Recon itself, dark, light and in the smallest window, with clicks and keys sent through the app's own handlers. No model was called. Nobody has used it by hand.** It answers nine faults found by looking through the window again, and four things asked for with them.

- **The search box is in the middle of the bar.** What it finds drops down under it. ⌘F goes to it. A click elsewhere with nothing typed goes where it was aimed.
- **Each step of the trail is a button**, and the last, which is where the reader is, is lit green from its edges as what is picked is.
- **Nothing is sunk into anything.** Every surface stands on the one under it. The choice between Code and Ask, and those in the settings, are flat words with the chosen one raised.
- **A line under the map says what is looked at.** What is pointed at or selected is said there in full: its size, what it is for or what it holds, and what can be done with it. The bar has only where the reader is and where they can go.
- **Routes, Tables and Changes are buttons** over the map, and no longer look like blocks of code.
- **A click selects what was clicked, and the next click on it goes inside**, as a double click does. What is selected has an arrow in its corner if there is something inside it. A click beside everything, or Escape, lets go. A click on a file used to select the package it is in.
- **The map says less.** The groups of blocks have titles in the largest size. Blocks have one size of name, always whole but for a few in the smallest window: a part without room for its name goes in with "12 more". A description is shown where all of it fits or not at all.
- **The page of routes says what each one does and what it touches**, from the comment over it and the paths from it, read on a thread the first time the page is opened. Where there are too many for that (cal.com's 362), it is said under the page for the one pointed at. A start that comes from the settings, as in `/{settings.API_V1_STR}/users`, is a heading like any other.
- **A path ends in one short line for each thing it touches.** The small map only outlines where the reader is.
- **Uses are said in words**: "Used by canvas.rs 32 times".
- **Light mode** has wider steps between its surfaces, and tests hold the text that has stepped back to 4.5:1 in both.
- **Code loses the indentation that all of it has**, and what is left is drawn at two spaces a step.
- **Descriptions that only say how to run a thing are passed over**, and a Rust `impl` for a reference is called by what it is to. The index is rebuilt once for this.

A third look found eleven more, put right in the same way:

- **Selecting is not going.** The trail says only where the reader is. What is selected is named at the foot of the map. Where the trail is too long for the bar, its middle goes first and where the reader is never does.
- **The timeline asks before it uses the model.** Opening it shows what git alone says, and a button has the model write it, with roughly what that takes beside it.
- **One counter at a time.** While code is walked through, the player of the path is away, and the arrow keys and what is said are the walkthrough's.
- **A short path** stands nearer the middle, and in a window with room its code comes out beside it, until somebody puts that away. A path of one step has no player.
- **What is left over comes last on the map** and is drawn no larger than a part of the rest, so its size there is not to scale. More blocks list what is in them.
- **Every page is as wide as the window.** The tables are one list with their numbers beside the names. What changed has buttons that say what they do, and no small map when nothing of it is on the map.
- **Only what is written is orange.** "Uses files on disk" is not to be taken for a table called files, one line is "1 line", and a comment that is a note to whoever edits the file does not describe it.

A fourth look found ten more:

- **Search finds files, folders and types**, not only routes, tables and functions, by any part of a name. Functions were being crowded out by everything else that matched, so "user" in the FastAPI template found 1. It finds 82. Each is listed with the type it belongs to and its path, with how many there are where not all are shown.
- **More of what is test code is known to be:** a `playwright` or `cypress` folder, `.e2e.`, `.integration-test.`, `__mocks__`, and the test modules inside Rust files. The index is rebuilt once for this.
- **A table's page names the functions** that write, read and use it, beside the routes. The small map is as wide as its card and names the parts that are lit.
- **The list of tables shows the number it is in order of.**
- **A Django pattern is written as other routes are:** `/{lang}/{version}/search/`, with routes that begin with the same value together. What is said of each route starts in the same place all down the page.
- **A block is not left empty by one long name**: where whole names would leave most of it out, they are cut.
- **The Ask panel is a conversation, not a log.** Tours, walkthroughs and explanations fold to their titles once something follows them. The lists at the top no longer announce themselves below. An answer says how many tokens it took and what was looked at, and what can be done with it is on buttons.
- **"More" and "times" are always written out.**

Not done: at the smallest window size a block with a long name can still have it cut, and a thin one says how many parts it has and not which. Helpers for tests that are not in a test folder, such as cal.com's `testUtils.ts`, still count as code. The number of tokens under an answer includes those the model had cached, as the session's limit does; the split is under "What was sent".

**Phase 18. A tree of cards in place of the rectangles.** **Built, and checked by tests and by pictures from scripted runs on Recon, cal.com, zed, vscode, django, ripgrep and flask, dark and light, in the smallest window and part of the way through its movements, with clicks, keys and the wheel sent through the app's own handlers. No model was called. Nobody has used it by hand.** The map was a grid of rectangles inside rectangles, which showed size and hid order. This replaces it, after a round of mockups.

- **The whole repository is a few cards**: the entry points, which nothing else uses, the code that supports them, and what everything uses. Each package is a row with its name and what it is for.
- **Beside what is open, the packages fill the height of the window** and each is a card as tall as it has lines of code, on one scale down the whole column. None is shorter than its name, so the smallest are drawn larger than they are. A tall one says what it is for under its name. Where there are too many to fit, the largest is three rows tall and the column scrolls. (Added after the rest of this phase.)
- **Every row is the taller the more lines of code it has**, on the whole repository and on every list. The smallest is one line of text and the largest at most five, as many times taller as it is larger where there is room for that and less where there is not. Where a list is long, the smallest things on it go into "9 more" so that the others can still be told apart. A tall row has room for all of what it is for. (This took the place of a strip of boxes to scale at the top of each card, which said the same thing twice and away from the names.)
- **Opening something puts a card for it to the right**, with a curved line to each row on it that leaves from its own place down the edge of what was opened, all of them evenly apart, and what it came from stays at the left. The way taken is green. Up to four cards stand side by side; the way further up is in the trail.
- **Rows are in the order the code uses itself**: what uses the others first, what is used by them last. Where things use each other in a circle, the weakest link is ignored for this, so the order there is a judgement. A file lists its types, then its functions, then its values.
- **What something has to do with the rest is on every card at once.** Whatever is open, all that it uses has a green dot and all that uses it a white one, in its own package and in the others.
- **"40 more" is a row that opens the rest in place**, and the card scrolls.
- **Up and down go along a card, right goes in and left goes out.** A click on a row opens it.
- **A table, a domain and what has changed light the rows they are in**, with how many files that is.

Drawing took 1.5 ms on average and 5.7 ms at worst on cal.com.

A crash was found later and put right: with the index brought up to date and something opened before the next frame, the map set out from the old layout, whose numbers meant other things by then.

It also showed a fault in the index that had been there all along: nearly every Rust file was said to use the `main.rs` or `lib.rs` over it, because `use super::*` in a file's own `mod tests { }` was read as if it stood at the top of the file. Imports inside a module are now read from where they are. The index is rebuilt once for this.

Not done: a line is drawn only from a thing to what is in it. What uses what is said with dots and words, not lines. In the smallest window long names are cut in the middle, and the leftmost cards make way.

**Phase 19. The Ask panel talks about one thing at a time.** **Built, and checked by tests, by pictures from scripted runs on Recon, dark and light and in the smallest window, and by one short exchange with the real model (1,777 tokens): an explanation, then "What did you mean by the last sentence of that explanation?", which it answered without looking anything up. Nobody has used it by hand.** The panel was one long log of everything asked, with the lists for the whole repository always at its top. This replaces it, after a round of mockups, and with it what Phase 17 says of the panel.

- **Each thing has its own conversation**: a function, a file, a package, or the repository. The title says which, and the box says "Ask about main".
- **The explanation stays at the top** of the conversation it began, whatever is asked after it, and the model is told it. Before, it folded to its title at the first question and the model never saw it, so "why?" had nothing to refer to.
- **"Start here" and Domains are on the repository's page only.** So are the questions that suit it. Every other page suggests three of its own until something is asked.
- **Selecting something else does not take the conversation away.** A line over the box says what is selected and offers to switch. A page with nothing on it follows the selection by itself.
- **"Asked before"** lists what has been talked about, with the tokens used this session, once. "Clear all" is there and has to be pressed twice.
- **Under an answer is one quiet line**: showing it on the map, and what it cost and looked at.
- **Answers read as text.** A name is the link and its path is not written out, "line 47" is a link, and what belongs to a bullet or a number keeps its indent.
- **Reaching the token limit is said in the box**, with a button for the settings.

Conversations kept by earlier versions are sorted into the new ones by what they were about. An explanation no longer kept with the map is marked as possibly out of date.

Not done: a conversation cannot be cleared by itself, only all of them.

## Left out on purpose

In rough order of when to revisit:

1. **The frameworks not yet read.** axum and actix, tRPC, Django REST framework routers.
2. **More of what changed.** Phase 9 compares the files as they are with an earlier point. Phase 10 says which entry points run the change. Still to do: two commits compared with each other, a renamed function followed as one function, what the removed code used to reach, and every changed function an entry point runs, not only the nearest.
3. More receiver typing: closures, generics with trait bounds, interfaces and locals in TypeScript, attributes set in `__init__` in Python. (Typed parameters, and what a class's constructor was given, were done in Phase 8.)
4. Compiler-grade precision (rust-analyzer or SCIP) for call edges.
5. Other model routes: Claude, direct API keys, Recon as an MCP server for outside agents.
6. Embeddings for concept questions, if measurement shows lexical plus graph falls short.
7. Go, Java, Swift, Kotlin.
8. Learning features, commit snapshots, multi-repo, runtime traces, Windows and Linux.

## Risks

- **Canvas feel.** GPUI is fast enough, but every judgement of the map, and now of a path playing on it, comes from stills, not from watching or using it. Labels turning to bars during every zoom may read as calm or as flicker, nobody has yet opened boxes with a real trackpad, and whether half a second of travel and a second of rest per stop feels guided or slow is a guess. The mitigation named here before, using the app by hand before building on it, has now been skipped twice, before Phase 3 and before Phase 4, and the chat is one more thing judged only from stills. Mitigation: use it by hand before Phase 5; the timings are a handful of constants and exact-size text is the fallback.
- **Smoothness beyond the test machine.** Late frames that painting does not explain (see Phase 2), and no 120 Hz measurement. Worst-case paint is under 8 ms, with a path playing too. Still not measured on a quiet machine or a ProMotion display.
- **Paths that say little.** A path is only as long as the call graph is solid. Django's main entry has one path and it ends in a version check, because the real work is chosen by name at run time; vscode's `code` has one. The rail then looks thin on exactly the repos where a guide is most needed. Mitigation: the framework analyzers (routes and commands are entry points in their own right), and in Phase 4 letting the model propose where to start, marked as inferred. Routes are listed since Phase 7, and showed the same thinness from the other side: most had no path, because a path ended only at a known library and web code reaches its database through its own models. Phase 8 follows those back to the library, and 52 of the Django site's 107 routes and 216 of cal.com's 342 now lead somewhere.
- **Memory on very large repos.** Indexing vscode peaks near 200 MB in the CLI but at 273 to 282 MB inside the app, over the 250 MB target, because the window and GPU are held at the same time. Once indexed the app sits at 86 to 142 MB. A repo several times vscode's size would go further over. Mitigation: parse on fewer threads inside the app, release the symbols sooner when the app is in the background, and load one language at a time, which the resolver already supports.
- **Too many boxes at the top level.** Handled: each card lists what there is room for, and the rest is one click away on a row that says how many. Search finds folders and files by name (Phase 17). What is left is that a card with two hundred rows opened is a long list to scroll.
- **Rust call resolution on generic-heavy code.** 58% solid on zed means many dashed hops in its flows. Mitigation: more receiver typing first, then the compiler-grade lane.
- **Codex flagged as malware.** macOS removed a Codex binary on this machine during Phase 4, and the cause is not known. The standalone install is properly signed and ran without complaint once the user approved it, so the likeliest reading is a false alarm on an old npm install, but that is a guess. Recon must never be the thing that talks a user past such a warning. Mitigation: run only the install the user names, in `RECON_CODEX` or, for the app started from the Finder, in `settings.json`; find out which file it was before trusting the others; keep the stand-in so the window can be worked on without a model.
- **Cheap but incomplete on weakly resolved code.** On cal.com Recon's first answers cost a tenth to a seventh of plain Codex's and missed the part the question was about, because the call graph thinned out exactly where the work is done. Three patterns were behind it and are fixed, and both answers are now complete. But they were found only because two questions happened to cross them. Every codebase has its own habits (decorators, dependency injection, wrappers that are imported) and the next will have gaps nobody has looked for. Plain Codex reads files and does not have this limit. Mitigation: ask the test questions on each new kind of repository and read where the answers hedge, since the model says when a trace ran dry; raise the budget when a trace comes back nearly empty.
- **Follow-ups on a fresh thread.** Nearly every question now starts a thread that knows the conversation only through a recap. That held for the two follow-ups tried. One that needs something from three answers back, of which only a first sentence is kept, may not. Mitigation: the model can look things up again, which costs a lookup and not a wrong answer; watch for it in use.
- **Codex terms.** The app-server route is not permitted for commercial or hosted products. Recon is open source and will not be sold, so this limit stands only in the way of a hosted version, which is not planned. Mitigation: read the page again before any release.
- **Experimental Codex flag.** `isolatedDynamicTools` could change or be removed, and without it a thread costs about 30 times more before the question is even read. Mitigation: keep the Codex client behind one small interface, pin a tested version range, and refuse to start a chat on a server that does not confirm isolation.
- **Thin evidence.** The cost figures are six flow questions, one run each, judged by the person who built the tool. Concept questions with no symbol to start from, zed's generic-heavy code, and the spread between runs are all unmeasured. Mitigation: a fixed set of test questions per language, run several times, before and after every change to the tools, with the answers read by someone else.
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
