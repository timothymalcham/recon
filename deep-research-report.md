# High-Level Technical Architecture for a Human-Centric Codebase Analyzer / Viewer

## Executive recommendation

The strongest architecture is **not “RAG versus graph database.”** It is a layered code-intelligence system in which the code graph is the structural source of truth, lexical and semantic retrieval are complementary access paths into that graph, and the LLM is used primarily to interpret, summarize, and guide—not to reconstruct program structure from raw text every time.

For an MVP, I would build a **local-first indexing daemon backed by SQLite**, using Tree-sitter for broad structural extraction, optional SCIP/compiler indexes for precise symbol resolution, SQLite FTS5 for lexical search, and an optional vector index for natural-language semantic retrieval. Represent the graph as ordinary `nodes` and `edges` tables rather than adopting a dedicated graph database at first. SQLite already gives you transactional local storage and BM25-capable FTS5; graph traversals needed for code understanding are usually shallow and can be handled efficiently in application code or recursive SQL. PostgreSQL plus pgvector is the natural hosted/team evolution, while Spanner Graph is attractive mainly when cross-repository scale, shared enterprise deployment, and GCP are explicit product requirements. citeturn646197search0turn646197search2turn646197search5

The key modeling decision should be **symbol-first, hierarchical chunks rather than fixed token windows**. A function, class, module, route, package, config declaration, and service endpoint should each exist as a first-class entity with source ranges, parentage, relationships, provenance, and a content hash. Text chunks should be *views of those entities* for retrieval and model consumption. This matches the way SCIP represents symbols and relationships, the way Sourcegraph separates precise semantic navigation from search-based navigation, and the way systems such as Aider build repository maps around definitions and references instead of arbitrary sliding windows. citeturn270032search5turn638604search9turn638604search11turn150970search1

The retrieval path should therefore be **hybrid and staged**: exact identifiers and lexical search first; structural graph expansion second; vector search when the question is semantic or lacks code vocabulary; then reranking and evidence assembly. Research on repository-level completion supports iterative and selective retrieval rather than indiscriminately injecting more repository text, while recent work also cautions against assuming dense embeddings automatically beat a strong lexical baseline on realistic code search. citeturn515345academia6turn515345academia8turn515345search4

The LLM-facing layer should return an **evidence bundle**, not “chunks”: exact source spans, symbol identities, dependency paths, confidence levels, snapshot IDs, and optionally precomputed hierarchical summaries. This is what lets the product generate trustworthy architectural tours while visibly distinguishing “the compiler proves A calls B” from “the architecture model inferred these files form a subsystem.” That distinction matters because syntax parsers, compiler indexes, conventions, runtime traces, and LLM inference have very different epistemic strength. SCIP explicitly records symbol identities and semantic relationships; Tree-sitter provides syntax rather than compiler semantics; Sourcegraph likewise distinguishes precise indexes from syntactic/search-based navigation. citeturn270032search5turn638604search0turn638604search10

A recommended high-level shape is:

```text
                         ┌─────────────────────────┐
                         │  Canvas / Chat / Tour   │
                         └────────────┬────────────┘
                                      │
                         Evidence-oriented query API
                                      │
                    ┌─────────────────▼─────────────────┐
                    │       Retrieval / Query Planner   │
                    │                                   │
                    │ exact symbol → lexical → graph    │
                    │ → vector → rerank → evidence pack │
                    └───────┬──────────┬─────────┬──────┘
                            │          │         │
                 ┌──────────▼───┐ ┌────▼────┐ ┌──▼──────────┐
                 │ Code Graph   │ │ FTS/BM25│ │ Embeddings  │
                 │ nodes/edges  │ │ index   │ │ optional    │
                 └──────────┬───┘ └─────────┘ └─────────────┘
                            │
                 ┌──────────▼────────────────────────────┐
                 │ Canonical code-intelligence store    │
                 │ snapshots, symbols, spans, summaries │
                 │ provenance, runtime edges, hashes    │
                 └──────────┬────────────────────────────┘
                            │
            ┌───────────────▼────────────────────────────┐
            │             Ingestion pipeline             │
            │ Tree-sitter │ SCIP │ manifests │ configs   │
            │ LSP/compiler APIs │ traces │ repo metadata │
            └───────────────┬────────────────────────────┘
                            │
                       Git working tree
```

The rest of the report explains why this architecture is preferable and how I would evolve it.

## What to take from SpannerCG and related systems

SpannerCG is unusually relevant because it already embodies several of the right architectural ideas. It builds a graph containing symbols and relationships such as calls, imports, inheritance, containment, instantiation, references, and decorators; it can overlay compiler-produced SCIP data for precise references; it supports AST-only fallback; it exposes graph exploration to coding agents over MCP; and it maintains a shared graph for multiple engineers. Its public documentation also separates team-wide Cloud Spanner deployment from single-machine Spanner Omni use. citeturn797512search1turn747366view0

The important part is not Spanner itself. The strongest idea is the **two-tier extraction model**: fast broad syntax extraction for every supported language, then compiler-verified edges where a SCIP artifact exists. Google's codelab explicitly describes AST mode as best-effort cross-file name matching and SCIP as the way to disambiguate overloads and polymorphic references. That is almost exactly the accuracy hierarchy this product should adopt. citeturn270032search2turn856912view3

SpannerCG also gets incremental synchronization directionally right. Its documented workflow transfers only changed files on sync, requires SCIP artifacts to correspond to the same commit when maintaining compiler-verified coverage, and tracks the indexed commit so consumers know how fresh the graph is. Its README shows timing examples such as a three-file sync completing in roughly a second, but those examples are illustrative command output rather than controlled benchmark evidence and should not be treated as performance guarantees. citeturn856912view3turn747366view0

The implementation is permissively reusable: SpannerCG is MIT-licensed and derived from another MIT-licensed CodeGraph project. Its package currently depends on `web-tree-sitter`, packaged Tree-sitter WASMs, and Google Cloud Spanner, and its build copies separate Spanner schemas into the distribution. That makes it a useful extraction reference or source of reusable modules, but the product described here should avoid making Spanner part of its core abstraction unless GCP is an explicit product constraint. citeturn182735view0turn182735view1

My recommendation is therefore **reuse ideas and selectively reuse extraction code, not fork the whole application**. A fork buys you language extractors, SCIP integration, graph semantics, and some incremental logic, but it also inherits a CLI/MCP-oriented product shape and a persistence architecture optimized around Spanner. Since your differentiated product needs a persistent visual architecture model, hierarchical summarization, local working-tree freshness, multiple inference-provider modes, and a browser/desktop-facing query API, keeping storage and model orchestration behind your own interfaces will be cleaner. The MIT license leaves that option open. citeturn182735view1turn182735view0

Aider is another useful design reference for the *presentation-level graph*. It extracts definitions and references with Tree-sitter, constructs a file-dependency graph, uses PageRank-like ranking to choose important definitions, and fits the resulting repository map into a token budget. This demonstrates an important separation: the full graph can remain large, while an LLM receives a deliberately compressed projection of it. citeturn150970search1turn150970search3

Sourcegraph demonstrates a similar layered strategy at larger scale. Its code navigation distinguishes search-based navigation, syntactic indexing, and precise SCIP-based navigation; precise indexes use symbol identity rather than name matching, and its documentation explicitly notes that syntactic navigation does not have the same semantic information as compiler-derived indexes. That is a good conceptual model for your own confidence and provenance layers. citeturn638604search9turn638604search10turn638604search11

GitHub code navigation provides another useful data point: GitHub uses Tree-sitter to extract definitions and references for automatic navigation across many languages, which reinforces Tree-sitter's suitability as the zero-configuration baseline. Tree-sitter itself is designed for incremental parsing and can efficiently update an existing syntax tree after an edit rather than reparsing from scratch conceptually, making it especially appropriate for rapidly changing agent-authored working trees. citeturn638604search6turn638604search0turn638604search1

Code Property Graph systems go substantially deeper by combining ASTs, control-flow graphs, and data/program-dependence information. The original Code Property Graph work showed why this richer representation is valuable for queries whose answer depends on structure, control flow, and data dependencies simultaneously. CodeQL similarly stores hierarchical AST, control-flow, and data-flow representations in language-specific databases. For your product, that depth is valuable for later “deep dive” modes, but it is too expensive and language-specific to make mandatory for an architecture-learning MVP. citeturn515345search9turn638604search8

The resulting lesson is that the system should support **progressive semantic precision**:

| Evidence tier | Typical source | What it can safely claim |
|---|---|---|
| Compiler-verified | SCIP, compiler API, precise index | Exact definition/reference and many implementation relationships. citeturn270032search5turn638604search11 |
| Syntax-exact | Tree-sitter AST | Definitions, containment, imports and many syntactically explicit relationships. citeturn638604search0turn638604search6 |
| Convention-derived | Framework analyzers, manifests, configuration | Routes, dependency injection, build/package boundaries when conventions are recognized. |
| Runtime-observed | Traces, service telemetry, test instrumentation | Actual paths observed for a particular run or environment. |
| Heuristic | Name matching, type-shape guesses | Candidate relationship, never a guaranteed call/reference. |
| LLM-inferred | Architectural clustering and summaries | Human-useful hypothesis requiring source evidence and a confidence marker. |

That last separation is crucial for a human-centric tool. The system should never render an LLM-inferred “Payments module depends on Inventory” edge with the same visual or semantic authority as a compiler-derived reference.

## Canonical data model and storage architecture

The database should model **immutable code snapshots plus mutable working-tree overlays**. Git already gives you a content-addressed foundation: blob object IDs derive from object contents, unchanged files across commits reuse the same blob IDs, and commits point to immutable trees. This makes Git blob identity an excellent cache key for parsing, chunk extraction, embeddings, and source summaries. citeturn644579search0turn644579search3

A practical logical schema is:

```text
Repository
  id, origin, default_branch

Snapshot
  id, repository_id, commit_sha, parent_snapshot_id, indexed_at

FileVersion
  snapshot_id, path, blob_hash, language, generated, excluded

Symbol
  symbol_id, snapshot_id, file_path, language
  qualified_name, kind, signature
  start_byte, end_byte, start_line, end_line
  parent_symbol_id
  semantic_id
  provenance, confidence

Edge
  snapshot_id
  source_symbol_id, target_symbol_id
  kind
  source_span
  provenance
  confidence
  metadata

Chunk
  chunk_id, symbol_id/file_id
  chunk_type
  content_hash
  text
  start/end span
  token_count

Embedding
  chunk_id, model_id, vector, created_at

Summary
  entity_id
  summary_kind
  model_id
  source_fingerprint
  text
  evidence_entity_ids

RuntimeEdge
  source_entity_id, target_entity_id
  environment, trace/source, observed_at, count

ArchitectureGroup
  group_id, snapshot_id
  label, members
  derivation_method
  confidence
  evidence
```

`semantic_id` should be stable across snapshots whenever possible. If SCIP gives you a symbol identity, preserve it because SCIP symbols are designed as durable identifiers for classes, methods, terms, namespaces, and related program entities. When no compiler-grade symbol exists, derive a fallback identity from language, qualified name, symbol kind, normalized signature, and repository-relative structural context; maintain a lineage table to map renamed or moved symbols across revisions rather than pretending path-based IDs are stable. citeturn270032search5

Do **not** use raw Tree-sitter node IDs as persistent identities. Tree-sitter is ideal for incremental syntax maintenance and changed-range detection, but its tree objects are parser structures rather than a repository-wide semantic identity scheme. Use Tree-sitter positions and syntax structure to derive your own durable anchors. citeturn644579search6turn644579search7

Chunks should exist at several granularities. A file may contribute a file-outline chunk, each class/function/type contributes a symbol chunk, very large functions can additionally expose statement-region chunks, and modules/packages get synthetic overview chunks. This allows lexical/vector search to return the smallest useful unit while graph expansion can move upward to package/module context or downward to code. The model does not need to decide in advance whether the “correct chunk size” is 500 or 1,000 tokens.

For the MVP, SQLite is enough. FTS5 supplies full-text indexing and BM25 ranking, including external-content configurations if you do not want duplicate source storage. Graph edges are ordinary indexed rows keyed by source and target, and the common code-intelligence traversals—callers, callees, contains, imports, implements, dependents—are usually one to a few hops rather than arbitrary social-network-style path discovery. citeturn646197search0

When the product becomes multi-user or centrally hosted, PostgreSQL is the natural next step. Recursive CTEs handle hierarchical graph walks, ordinary B-tree indexes handle symbol and edge lookups, and pgvector can provide exact or approximate vector search with HNSW or IVFFlat. pgvector documents HNSW as having a better speed/recall tradeoff than IVFFlat at the cost of slower builds and more memory; that matters once embeddings reach millions of chunks. citeturn646197search2turn646197search5

A dedicated graph database becomes justified when users regularly perform complex, variable-depth, cross-repository traversals and graph analytics, not merely because the domain contains edges. Neo4j's natural abstraction is traversal over nodes and relationships, while Spanner Graph can expose relational tables as a property graph and query them using GQL. Spanner Graph is particularly attractive if you need globally shared code intelligence, relational plus graph workloads, and already operate on Google Cloud; it is available in Spanner Enterprise-class offerings rather than being a lightweight embedded dependency. citeturn646197search3turn646197search4

My storage decision matrix is therefore:

| Option | MVP suitability | Local-first | Vector search | Graph traversal | Team scale | Recommendation |
|---|---:|---:|---:|---:|---:|---|
| SQLite + FTS + in-process graph | Excellent | Excellent | Add extension/side index | Excellent for shallow traversals | Moderate | **Default MVP** |
| PostgreSQL + pgvector | Excellent after MVP | Poorer | Excellent | Good via adjacency/recursive SQL | Excellent | **Default hosted evolution** |
| Neo4j / dedicated graph DB | Moderate | Possible but heavier | Product-dependent | Excellent | Excellent | Add only if graph analytics justify it |
| Spanner Graph | Poor for lightweight MVP | Spanner Omni is heavier | Cloud-dependent | Excellent GQL | Very high | Good enterprise/GCP option |
| Pure vector DB | Poor | Varies | Excellent | Weak | High | Never canonical store |
| No index, agentic grep/read | Excellent fallback | Excellent | None | Reconstructed ad hoc | Poor for repeated use | Keep as fallback/validation path |

## Retrieval, architectural projection, and tour generation

The query system should be designed around **question intent**, because different retrieval methods win for different kinds of questions.

Exact symbol and identifier questions should hit the symbol catalog and FTS first. “Where is `ReservationService.release` implemented?” should not require an embedding model. Lexical retrieval remains especially strong for code because identifiers, error strings, route names, table names, and API symbols are highly discriminative. A 2026 repository-level code-search study argues that dense retrieval advantages shrink substantially against stronger lexical baselines and recommends lexical+dense fusion rather than replacing lexical search. citeturn515345search4

Structural questions should start from one or more symbols and traverse typed relationships. “What happens after `POST /checkout`?” can resolve the route symbol, follow controller/service/call edges, then surface boundary transitions such as database calls, message publication, or HTTP client invocations. “What breaks if this changes?” is the inverse traversal. This is exactly the category where SpannerCG positions graph exploration and where Sourcegraph precise navigation links definitions, references, callers, and implementations. citeturn797512search1turn638604search9

Natural-language architecture questions need semantic retrieval as an additional recall mechanism. “Where does authentication happen?” may contain no identifier appearing in the repository. In that case vector search can find semantically relevant symbols, comments, configuration, and summaries; those candidates should then be resolved back into graph entities and expanded structurally before context reaches the model. Repository-level retrieval research supports retrieving relevant remote context rather than blindly feeding entire repositories, and GraphCoder's experiments specifically use graph context to improve coarse-to-fine retrieval. citeturn515345academia6turn150970academia10turn150970search0

A good query flow is:

```text
User question
     │
     ▼
Intent + entity extraction
     │
     ├── identifiers / files / paths ──► exact symbol + FTS
     │
     ├── architecture / flow ──────────► seed symbols + typed graph walk
     │
     └── semantic concept ─────────────► vector retrieval
                                          │
                    ┌─────────────────────┘
                    ▼
           Candidate entity fusion
        lexical + semantic + structural
                    │
                    ▼
      confidence / centrality / recency /
        snapshot / user-focus reranking
                    │
                    ▼
           Evidence-pack construction
   source spans + paths + provenance + summary
                    │
                    ▼
                 LLM
                    │
                    ▼
      Answer / architecture tour / projection
```

The retrieval planner should cap graph expansion rather than dumping entire neighborhoods. One or two semantically chosen hops often provides a better model context than mechanically expanding to depth five. Repoformer found that indiscriminate retrieval can be unnecessary or even harmful, and earlier long-context research showed that merely placing more information into a long prompt does not ensure the model uses all of it reliably. Models have improved since that 2023 long-context study, so its quantitative results should not be treated as a current ceiling, but the architectural implication—rank and compress evidence rather than assuming “bigger context solves retrieval”—remains sensible. citeturn515345academia8turn515345search5

The canvas should not visualize the raw symbol graph. A medium repository may contain tens of thousands of symbols; SpannerCG's own illustrative example describes tens of thousands of nodes and hundreds of thousands of edges for a few thousand files. The visualization layer instead needs a **graph projection service** that aggregates symbols upward into files, packages, modules, services, and inferred architectural groups. citeturn270032search1

These aggregates should be deterministic wherever possible. Directory/package structure, build manifests, import boundaries, exported public APIs, route tables, workspace manifests, Maven/Gradle modules, npm packages, Cargo crates, Go modules, Bazel targets, protobuf packages, and deployment manifests can provide explicit module boundaries. Community detection or LLM-assisted clustering can augment this when the repository lacks clean module metadata, but those groupings should be tagged as inferred rather than structural facts.

Hierarchical summaries can be cached over this projection:

```text
Repository summary
   ├── Service/package summary
   │      ├── Module summary
   │      │      ├── File outline
   │      │      │      └── Symbol summary + source
   │      │      └── ...
   │      └── ...
   └── Cross-cutting concerns
          auth / persistence / messaging / observability
```

A summary's cache key should contain the fingerprints of its children plus the summarizer model/version and prompt schema. Changing one function invalidates that function's summary and ancestors that depend on it, not summaries for unrelated packages. This is where content-addressed Git blobs are particularly useful because unchanged files retain identical object identities across commits. citeturn644579search0

Tours should then be generated from a **structured route through the graph**, not from an unconstrained prompt asking a model to “explain the repo.” A tour specification might contain ordered stops such as repository → API package → request handler → service → storage adapter, with every stop carrying source entities, reason-for-inclusion, and graph path evidence. The model can narrate the route, but the route itself should be inspectable and reproducible.

## Indexing, freshness, provenance, and difficult language cases

The ingestion pipeline should treat the repository as a rapidly changing event stream rather than as a document corpus that occasionally gets re-embedded.

For every working-tree change, calculate the file content hash, reuse all parse/index products for unchanged content, incrementally parse changed files with Tree-sitter, replace the affected local symbols and edges, update FTS rows, and invalidate only embeddings or summaries whose source fingerprint changed. Tree-sitter explicitly supports reparsing with an edited prior tree and exposes changed ranges, while Git's immutable content IDs make unchanged blobs straightforward to reuse. citeturn638604search1turn644579search6turn644579search0

Compiler-grade indexing should operate on a slower lane. SCIP indexers often require language toolchains, dependencies, or build configuration; Sourcegraph's documentation notes that precise indexing can require project builds and correctly configured dependencies. Therefore, interactive freshness should come from Tree-sitter and lightweight language adapters, while SCIP artifacts produced locally or in CI periodically upgrade or correct the graph's semantic edges. citeturn638604search11

This yields two concurrent snapshots:

```text
Committed semantic snapshot
  commit abc123
  SCIP + Tree-sitter
  high semantic confidence

        plus

Working-tree overlay
  modified A.ts, B.py
  Tree-sitter / lightweight analyzers
  instant freshness
```

Queries merge the overlay over the committed snapshot. A symbol changed locally masks the committed version; new symbols appear immediately; deleted symbols disappear. When a new precise index arrives, the overlay or next committed snapshot reconciles heuristic edges with compiler-derived identities.

Multi-language monorepos should use a common graph schema but language-specific extractors. SCIP is explicitly language-agnostic at the protocol level, while Sourcegraph recommends separate appropriate indexers for languages such as Go, TypeScript/JavaScript, C/C++, Java/Kotlin, Rust, Python, Ruby, and .NET. SpannerCG likewise permits multiple SCIP artifacts for a mixed-language repository. citeturn270032search5turn638604search11turn747366view0

Cross-language boundaries need explicit adapters. Examples include JavaScript → REST endpoint, Python → SQL table, protobuf producer → Go server, Terraform → deployed service, or Java → Kafka topic. Static call graphs alone will not discover these. Treat API specifications, protobuf definitions, package manifests, route registries, environment/config keys, database schemas, message topic names, and deployment metadata as first-class graph entities. Runtime traces can then add another overlay showing *observed* communication paths.

Dynamic dispatch must carry confidence. A compiler can often resolve static dispatch precisely; reflection, monkey-patching, dependency injection, generated code, event registration, string-based routing, template lookup, and plugin systems may require conventions or runtime evidence. Do not collapse them into a single `calls` relation. Use fields such as `edge.kind`, `resolution_method`, `confidence`, and `evidence_span`. SCIP's richer relationship model and Sourcegraph's distinction between precise and syntactic/search-based results support this provenance-oriented design. citeturn270032search5turn638604search10

Runtime-only relationships should remain a separate overlay rather than mutating the static graph. “A can call B” and “A called B 184 times in staging yesterday” are different facts. The first belongs to static semantics; the second depends on environment and time.

Security is especially important because arbitrary repositories are untrusted input. The baseline syntax path should parse source without running repository code. Compiler/LSP/SCIP jobs may invoke build systems, package managers, generated-code steps, or plugins and therefore should run in an isolated worker/container with explicit filesystem, network, CPU, memory, and timeout limits. MCP's own security guidance warns that tools can create arbitrary data-access and code-execution paths and emphasizes explicit user control and authorization. citeturn859898search4

The model layer should also be prevented from silently exfiltrating proprietary source. Every provider request should be constructed by a local “context broker” that knows exactly which source spans are leaving the machine, applies provider/workspace policy, and can operate in a “metadata/summaries only” or fully local mode. Sourcegraph's documentation is instructive here: its AI hover feature explicitly notes that selected source snippets, paths, and symbol information are sent to the configured model, illustrating why this boundary should be explicit in your design. citeturn638604search10

## AI-provider and subscription integration

Treat **model access** and **code intelligence** as separate layers. Your analyzer should work without an LLM: indexing, graph navigation, search, dependency queries, and evidence generation should all be deterministic services. The provider adapter consumes the resulting evidence pack.

The cleanest provider abstraction is:

```text
InferenceProvider
  capabilities()
  generate(messages, tools, limits)
  embed(texts)           optional
  authMode()
  privacyMetadata()
```

Support three classes of provider: direct API/BYOK; local inference; and officially supported subscription-backed coding agents.

For OpenAI, ChatGPT billing and API billing are separate. OpenAI's current documentation states that API usage is normally billed separately from ChatGPT, while Codex can be used with a ChatGPT account and its subscription/credit allowance when authenticated through ChatGPT; Codex sessions authenticated with an API key are billed through the API instead. Therefore, you should not attempt to turn a ChatGPT login into a generic OpenAI API credential. citeturn253514search0turn253514search1turn253514search4

A good integration is consequently either **BYOK OpenAI API** or **Codex as an external agent client** consuming your analyzer through MCP. SpannerCG already demonstrates this pattern by exposing its graph as an MCP tool installable into Codex and other coding agents. citeturn253514search1turn797512search3

Anthropic currently includes Claude Code in its Pro and higher individual plans, while its help center distinguishes Claude consumer subscriptions from separately billed API Console usage. That supports the same two-mode architecture: BYOK through the Anthropic API for an in-app chat experience, or let subscription-authenticated Claude Code call your local MCP server. citeturn694559search0turn694559search2

Google's situation changed materially in 2026. Consumer Google-login access for Gemini CLI / Gemini Code Assist was discontinued on June 18, 2026, with Google directing consumer users toward Antigravity. Current Antigravity documentation says personal Google AI Pro/Ultra subscriptions provide Antigravity quota, and Antigravity separately supports BYOK Gemini API credentials. Therefore, implement Google subscription support through the officially supported Antigravity integration surface rather than assuming old Gemini CLI OAuth behavior still exists. citeturn253514search7turn558581search0turn558581search9

For local models, Ollama exposes local generation and embedding APIs and supports OpenAI-compatible interfaces, so it is a convenient first local provider adapter. Local embeddings are especially useful because they let users obtain semantic retrieval without uploading their repository merely to build the index. citeturn859898search0turn859898search1turn859898search2

The strategic implication is important: **do not make the canvas application responsible for scraping or impersonating consumer web subscriptions**. Instead, expose your code-intelligence engine as MCP plus a native query API. Users who want an integrated chat can provide an API key or local model; users who want to consume an existing paid coding subscription can run the official subscription-authenticated client and let that client invoke your MCP tools. MCP is explicitly designed as a protocol between LLM hosts and external context/tool servers. citeturn859898search4

This also reduces lock-in. Your durable intellectual property becomes the repository model, graph, retrieval planner, summaries, source anchoring, and tour-generation logic—not a thin wrapper around whichever LLM subscription happens to be popular.

## Recommended MVP and scalable evolution

The MVP should prove one thing: **can a developer ask an architectural question and get a fast, source-grounded explanation that is substantially better than grep plus raw chat?**

I would implement the first release as a desktop/local daemon architecture with one embedded database and one background indexer. The only required external service would be whichever model provider the user chooses.

A concrete MVP sequence is:

1. Build Tree-sitter indexing for an initial high-value language set—likely TypeScript/JavaScript, Python, Go, Java, and Rust—extracting files, modules, definitions, signatures, imports, references, explicit calls, inheritance, containment, and doc comments. Store everything in SQLite with FTS5 and source spans; use Git blob hashes for parse-cache keys. Add SCIP import as an enhancement rather than a prerequisite. Tree-sitter provides the broad incremental syntax layer, while SCIP provides the language-agnostic precise semantic layer. citeturn638604search0turn270032search5
2. Add exact symbol search, BM25 code search, callers/callees, dependency paths, package/module aggregation, and an evidence-pack API. Do not add embeddings until the lexical/graph baseline is measurable.
3. Add semantic embeddings for symbol chunks and module summaries, fuse them with lexical results, and measure whether they improve recall for natural-language architecture queries rather than assuming that they will. Recent repository-search evidence specifically argues for fair lexical baselines and hybrid fusion. citeturn515345search4
4. Add hierarchical architecture summaries and source-backed tour plans, marking every fact by provenance. The model narrates deterministic graph paths and explicit inferred groupings rather than inventing the topology.
5. Expose the analyzer through both the application's own query endpoint and MCP. SpannerCG demonstrates that one graph-oriented MCP explore tool can provide agents with source, call paths, and dependency information without forcing them through many file reads. citeturn797512search3
6. Add BYOK adapters and local Ollama first; subscription-backed integrations should be external MCP consumers such as Codex, Claude Code, and supported Antigravity surfaces, respecting each provider's current authentication terms. citeturn253514search1turn694559search0turn558581search0

The scalable evolution should remain compatible with that MVP schema. Replace SQLite with PostgreSQL when you need shared workspaces and centralized indexing; add pgvector when vector volume justifies ANN indexes; offload parsing/SCIP generation to worker queues; maintain immutable commit snapshots plus per-user overlays; then consider a graph-native backend only when graph traversal itself becomes a demonstrated bottleneck or cross-repository graph analytics becomes a primary workload. PostgreSQL's recursive queries and pgvector's ANN options make a separate graph service unnecessary for many team-scale deployments. citeturn646197search5turn646197search2

Spanner Graph becomes a credible enterprise backend if you eventually need organization-wide shared code intelligence across many repositories and already target Google Cloud. SpannerCG shows that this design can support a registry plus per-repository graph databases and shared agent access, while Spanner Graph provides GQL over relationally stored property graphs. citeturn856912view3turn646197search4

The recommendation changes with repository scale as follows:

| Scenario | Suggested architecture |
|---|---|
| Small repo: roughly ≤50k LOC / ≤1k files | Tree-sitter + SQLite FTS; in-memory adjacency graph; embeddings optional; no SCIP required to deliver value. Agentic grep/read remains a strong fallback. |
| Medium repo: roughly 50k–1M LOC / 1k–20k files | SQLite or PostgreSQL; Tree-sitter + SCIP for major languages; hierarchical summaries; lexical + graph + vector hybrid retrieval; aggressive incremental caching. |
| Large repo / monorepo: >1M LOC or tens of thousands of files | Central workers; PostgreSQL/pgvector or enterprise graph backend; partition by repo/package; CI-produced SCIP; immutable snapshot store; precomputed package projections; background embedding and summary jobs. |
| Multi-repo enterprise | Central registry; cross-repo package/API identities; service/runtime overlay; dedicated graph backend becomes more defensible if cross-repository traversals dominate. |

Those scale buckets are design scenarios rather than published performance thresholds; benchmark the crossover points on your own implementation.

A no-index agentic baseline should remain in the product permanently. SWE-agent's work found that specialized search/file-navigation tools were important partly because unrestricted shell output could flood agent context, and modern coding agents routinely achieve useful repository navigation through grep-like search plus file reads. This baseline is valuable both for repositories not yet indexed and for testing whether your indexes actually improve latency, recall, or token usage. citeturn150970search11turn150970search12

## Performance, cost, and benchmark methodology

Do not optimize against synthetic “retrieve this function” tasks alone. Your core benchmark should reflect the product's human-understanding goal.

Create a fixed corpus of representative repositories and a question set authored by developers who know those repositories. Questions should include architecture (“where are the system boundaries?”), flows (“what happens from HTTP request to DB write?”), ownership (“which package owns authentication?”), dependency impact (“what depends on this interface?”), cross-cutting concerns (“where are retries handled?”), and code-level dives. For each question, record relevant files/symbols/path edges and a human-authored reference explanation.

Measure retrieval separately from generation. Retrieval metrics should include relevant-symbol recall@5/10/20, relevant-edge/path recall, false-edge rate, exact-symbol resolution rate, and evidence redundancy. Compiler-produced SCIP data can serve as ground truth for many definition/reference relationships; at least one open-source code-graph implementation has used SCIP this way to evaluate heuristic graph accuracy, although its published numbers are self-reported rather than independent results. citeturn270032search6turn270032search5

Generation metrics should include human ratings for factual correctness, completeness, navigational usefulness, and whether every substantive claim is traceable to source evidence. Also measure unsupported architectural claims separately from ordinary answer errors, because hallucinated architecture is particularly damaging in a learning tool.

Measure systems performance at cold-index, warm incremental-index, and query time. SpannerCG provides illustrative timings for indexing and delta sync, while Tree-sitter's architecture explicitly targets interactive incremental reparsing, but neither should substitute for your own end-to-end measurements on the exact extractors and storage design you ship. citeturn747366view0turn638604search0

For an MVP I would set the following **engineering targets, explicitly as hypotheses to validate rather than claimed existing performance**:

| Metric | Proposed target |
|---|---:|
| Exact symbol / FTS query, local medium repo | p50 < 100 ms; p95 < 300 ms |
| Graph expansion to 1–2 hops | p95 < 500 ms |
| Full retrieval/evidence pack before LLM | p95 < 1 s medium repo |
| Tree-sitter update after ordinary single-file edit | visible graph freshness < 1 s |
| Multi-file agent edit of ~10 changed files | local structural graph freshness < 3 s |
| Relevant evidence recall@20 | ≥ 90% on curated architecture benchmark |
| Compiler-ground-truth precise edges | ≥ 99% precision where claimed “verified” |
| Unsupported factual claims in generated tours | < 1% of evaluated claims, with a goal of zero |
| Query-token reduction versus no-index agent baseline | ≥ 50% on architecture questions |
| Reindex work on unchanged files | effectively zero beyond metadata/hash checks |

The first numbers to challenge should be token reduction and retrieval recall. A graph system that is technically elegant but cannot beat a strong grep/read baseline on answer quality, latency, or tokens is not yet earning its complexity. RepoCoder and Repoformer both reinforce that retrieval design materially affects repository-level model performance, while the recent embeddings-versus-grep study is a useful warning that benchmark setup can overstate the advantage of dense retrieval. citeturn515345academia6turn515345academia8turn515345search4

Cost should be decomposed into indexing and query costs. Syntax extraction and lexical indexing are local CPU/storage costs. Compiler indexing is build/CI cost. Embedding cost is proportional to changed chunks rather than repository size once content-addressed caching is in place. LLM cost should be proportional to the compact evidence pack rather than the repository. Hierarchical summaries add background generation cost but can be reused across many questions until their source fingerprint changes.

The main architectural bet is therefore simple: **invest in durable code intelligence, not durable prompt text**. Store semantic entities, edges, evidence, provenance, hashes, and summaries; generate model context on demand. That architecture remains useful as context windows, model providers, and agent frameworks change.

The strongest final design is a hybrid:

```text
                Deterministic foundation
        ┌─────────────────────────────────┐
        │ Git snapshots / working overlay │
        │ Tree-sitter structural index    │
        │ SCIP/compiler precision         │
        │ lexical search + typed graph    │
        │ source spans + provenance       │
        └─────────────────┬───────────────┘
                          │
                 Optional enrichment
        ┌─────────────────▼───────────────┐
        │ semantic embeddings             │
        │ runtime traces                  │
        │ framework-specific analyzers    │
        │ hierarchical summaries          │
        └─────────────────┬───────────────┘
                          │
                  Human-facing layer
        ┌─────────────────▼───────────────┐
        │ graph projection / canvas       │
        │ evidence-backed tours           │
        │ chat / code-path exploration    │
        │ MCP for external coding agents  │
        └─────────────────────────────────┘
```

That gives you the useful parts of RAG without making embeddings the database, the useful parts of a graph database without forcing graph infrastructure into the MVP, and the useful parts of long-context LLMs without expecting them to rediscover the architecture of a rapidly changing codebase from scratch on every question.