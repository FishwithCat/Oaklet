# Refactor benchmark

The default suite runs against the published `regex-syntax 0.8.11` crate. The
source archive has 34 Rust files and roughly 58,500 lines, including Unicode
tables. The runner verifies its SHA-256 and preserves the upstream lockfile.
Fixture preparation enables Cargo integration test discovery so the grader can
add a hidden test for each task.

| id | operation | preserved behavior |
| --- | --- | --- |
| `regex-rename-unicode-range` | rename a type across four modules | the debug label and byte range type |
| `regex-reorder-printer-args` | reorder the HIR printer's arguments | HIR display, AST printer argument order, and round trips |
| `regex-extract-unicode-bytes` | extract symbolic-name buffer preparation to a sibling function | checked UTF-8 conversion and Unicode property aliases |

### Read-only localization

Build the core library test executable with `cargo test --lib --no-run` in
`packages/core`. Pass the executable path printed by Cargo to this command
from the repository root.

```sh
python3 scripts/bench/localization.py --worker /absolute/path/to/oaklet_lib-test-executable
```

The check uses the pinned regex-syntax fixture and rust-analyzer on PATH. It
runs a text search and a grouped semantic query in fresh workers, then repeats
the semantic query in the same worker. It uses no model API. The JSON reports
definitions, reference bindings, enclosing functions, output size, per-query
time and LSP startup time. Both semantic queries must find both definitions
and all four expected references in the right groups.

Four behavior-only questions run in fresh workers with LSP disabled. They
have no symbol hints or path filters. The report records each expected
declaration's rank plus recall in the first five and eight candidates. The
check requires all expected declarations in the first eight. Pass
`--behavior-only` to run just these queries without rust-analyzer.

## Small regression fixtures

Use `--regression` to run the original suite. Its scenarios exercise targeted
refactoring edge cases with short builds. Selecting an existing ID with
`--scenario` also selects the regression suite.

| id | operation | trap |
| --- | --- | --- |
| `rename-field` | rename | another struct has the same field name |
| `rename-reexport` | rename | same-named type in another module, reached through `pub use` |
| `rename-trait-method` | rename | inherent method with the same name |
| `add-parameter` | change signature | closure call site |
| `change-return` | change signature | error-handling call site |
| `move-type` | move | imports and a re-export must follow the type |
| `extract-function` | extract | must not capture the label local |
| `inline-helper` | inline | one call is inside an expression |
| `delete-referenced` | safe delete | the only references are in a test module |
| `rename-conflict` | refusal | the requested name already exists |
| `ipc-rename` | rename | the protocol key is a string, not a symbol |
| `macro-generated` | rename | the declaration is a macro invocation |

Three wide scenarios run against a four-crate workspace (`fixtures/wide-lab`):

| id | operation | trap |
| --- | --- | --- |
| `wide-rename` | rename | 74 references across three crates, plus an unrelated same-named type |
| `wide-signature` | change signature | eleven calls plus two function pointers |
| `wide-reexport` | rename | a re-export plus uses across two crates |

Six of Rider's eight families are represented (`rename`, `extract_method`,
`change_api_signature`, `move_type`, `safe_delete`, and the interface-extraction
shape as `hard-extract-trait`) plus `inline`. Rider's `extract_base_class` and
`reorganize_namespaces` are not here: Rust has no standard equivalent, and
inventing one would test the fixture rather than the agent.

Six hard scenarios are designed to fail for a grep-first agent; a green run is
not expected every time:

| id | operation | trap |
| --- | --- | --- |
| `hard-rename-node` | rename | 90+ references through glob and alias imports, plus two other `Node` types |
| `hard-extract-trait` | extract | no single symbol to rename; it needs a trait and two impls |
| `hard-wire-field` | rename | the Rust field and the JSON key are separate contracts |
| `hard-object-safe-trait` | extract | a generic method makes the trait unusable behind `&dyn` |
| `hard-wire-compat` | rename | field, serialized key and accepted input key are three contracts |
| `budget-rename-node` | rename | Repeat of `hard-rename-node`, with the same prompt and grading |

One scale scenario runs against a single-crate fixture with a 1,200-line module.
It is the only case sized to make a text-search or file-read result expensive:

| id | operation | trap |
| --- | --- | --- |
| `scale-rename` | rename | 217 references in a 1,200-line module, plus an unrelated same-named type |

`budget-rename-node` keeps its historical ID. It uses the run's `--max-steps`
setting, which defaults to 40. Earlier reports for this ID used a four-turn cap
and a prompt that mentioned the turn budget.

## Running

From the Oaklet checkout, run this with Python 3.10+ and a local Docker daemon
running Linux containers.

```sh
python3 scripts/bench/run.py --all
python3 scripts/bench/run.py --compare-lsp --repeat 5
python3 scripts/bench/run.py --regression --all
```

Docker builds and loads the benchmark image from this checkout and reuses its
build cache. The first build downloads the Rust toolchain and dependencies.
The host runs Python. Docker provides Cargo, rust-analyzer, and the native build
dependencies. The host prepares the pinned source from Cargo's archive cache
or downloads it from crates.io to `.data/bench/fixtures/`. `--image TAG` reuses a
trusted local image. Use an image built with the current Dockerfile for the
default suite's locked dependencies.

The runner reads the Oaklet desktop configuration when available. On another
machine, pass `--config /path/to/config.json` or set `OAKLET_BENCH_BASE_URL`,
`OAKLET_BENCH_API_KEY`, and `OAKLET_BENCH_MODEL` in the environment. The JSON file
uses `baseUrl`, `apiKey`, and `model`. The host Python probe owns the API key,
model connection, and transcript.

```sh
# list the default scenarios and run a named case with semantic tools
python3 scripts/bench/run.py --list
python3 scripts/bench/run.py --scenario regex-rename-unicode-range --lsp
python3 scripts/bench/run.py --regression --list

# check fixtures and grading rules with host Cargo
python3 scripts/bench/run.py --self-check --no-offline
python3 scripts/bench/run.py --regression --self-check

# run the Docker integration test with a scripted model and no real API key
OAKLET_BENCH_TEST_DOCKER=1 python3 scripts/bench/test_isolation.py
```

`--no-offline` only applies to the host `--self-check`.

Use `--compare-lsp --repeat 5` to run paired text and operation-scoped attempts
against the same model, image, prompt, workspace snapshot, and turn budget. Each
attempt has fresh worker and grading containers. Pair order alternates between
scenarios and repeats. The signature case uses the normal tool set in both
modes because it has no matching semantic tool.

The Rust Docker worker reuses the production registry, schemas, guidance and
system prompt. With --lsp, the benchmark uses the scenario's declared operation
to select one semantic tool for rename, inline, or supported function extraction.
The first model request for these scenarios offers that tool and read_file.
Rename also offers explore_context until the first successful lookup, and a second
turn spent locating a declaration leaves the following turn scoped to code_rename.
Text mode returns ranked file cards: the defining file first, a few preview
lines, and the counts for what it did not show, instead of every matching line.
Other operations narrow to the semantic tool after a first turn without an edit.
After the tool applies edits, the runner executes the exact Cargo check
explicitly requested by the scenario when it matches the fixture command.
The Unicode range rename defers this check to the agent so it can update the
Rust references, documentation, and doctests before running Cargo.
The check is logged as a tool call and does not spend a model turn. A successful
Cargo test returns the test summaries. The probe uses the recorded edit and
check to guide the next model reply and restores the normal tools for any
remaining work. It rejects calls outside the offered set during focused turns.
Scenarios with an explicit turn limit reserve their last request for the final
text reply.
After a successful automatic check, their final request summarizes the edit and
check results from an execution record without replaying the tool-call protocol.
Scenarios with no matching semantic
operation or extra work such as protocol strings use the normal tools throughout.
This measures operation-based routing with an intent supplied by the scenario.
The desktop agent chooses from its regular tools and verifies changes using the
affected projects' checks.
The worker runs offline with only that scenario's
copy of the project mounted. The host checkout, scoring files, and model
configuration are outside the worker. The worker tells the model when the
fixture has no Git metadata. After the worker is removed, the runner
copies the candidate's Rust edits into a clean fixture, adds any hidden tests,
and runs Cargo in a separate offline container. This container uses its own build
output. A container lifecycle failure is reported as an infrastructure error.

The bundled cases are public regression fixtures. For a blind comparison, use
`--suite /path/to/private-suite` with unpublished tasks and tests. The directory
must provide a trusted `scenarios.py` with the same `FIXTURES`, `SCENARIOS`,
`fixture_of` and `by_id` interface as the bundled suite. Hidden test paths are
relative to that directory. Keep the suite and fixtures outside the Docker image.
The standard image provides the dependencies locked by `hard-lab`; private cases
with additional dependencies need a benchmark image with those dependencies cached.

## Output

`.data/bench/<timestamp>/` contains:

- `summary.md` / `summary.json` — fixture and run settings, per-attempt results,
  and per-scenario and mode aggregates with patch and task pass counts, agent
  time ranges, and medians;
- `results/<id>.json` — the raw agent trace with per-request elapsed time,
  offered tool count, reported token usage, and transport errors in
  `modelRequests`, and individual tool timings in `steps`. A transport error
  preserves the recorded requests and tool calls from that attempt;
- `specs/<id>.json` — the prompt, model settings, and worker container ID;
- `work/<id>/` — the validated candidate edits when using `--keep`.

Repeated and paired runs put these traces, specs, and kept workspaces under
`runs/<id>/<attempt>/<mode>/`. Infrastructure errors have their own count and
are excluded from the pass-rate denominators. Paired timing medians use
attempts where both modes have timing data and neither had an infrastructure
error. Token medians also require usage from both modes. Reports list incomplete
pairs and the sample counts for each median.

The semantic edit column records whether the scoped tool applied an edit,
was never dispatched, made no edit, or was followed by a fallback that passed
grading. Model and tool times come from the probe trace. LSP startup, including
the initial indexing wait, is part of tool time. Independent grading time covers
candidate validation, staging, Cargo tests and structural checks.

A patch passes when Cargo tests and the scenario's structural checks pass. A
task pass also requires a completed agent run within the turn budget. Candidate
changes are limited to Rust source in the fixture's crates. The real scenarios
declare the source files involved in each refactor.
The behavior tests use only stable wrappers and constructors, so the agent can
change internals without touching the frozen contract. The agent can append to a
behavior test or add a Rust integration test at a crate's tests directory for
local verification. The grading copy uses the original tests and any hidden
tests supplied by the suite.

## Adding a regression scenario

1. Add the symbol and trap to `fixtures/refactor-lab/src/`.
2. Keep `tests/behavior.rs` stable: call a constructor or wrapper whose name
   does not change during the refactor.
3. Add a prompt and a check function to `scenarios.py`.
4. Run `--self-check`; a check that passes on the unedited fixture is too weak.

## Limits

- The probe bypasses the Tauri run loop, compaction, approvals, MCP servers,
  and Skills. It measures the built-in toolset, not a full product session.
- One model is used per run. Repeat samples before drawing a performance
  conclusion. Provider load and prompt cache state can vary across requests.
  The report summarizes observations and leaves significance testing to the
  comparison analysis.
- The checks are structural and specific to this fixture. They are not a
  general refactoring oracle; `cargo test` is the behavioral oracle.
