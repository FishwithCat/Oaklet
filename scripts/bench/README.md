# Refactor baseline

A fixed suite of refactoring tasks for one Oaklet build. Run it on each version
and compare `summary.json` yourself; the suite does not run A/B arms and does
not compute significance.

The design follows the Rider evaluation's useful part: every task has a defined
target, a defined result, and a trap that plain text search gets wrong. The
fixture is hermetic, so a run costs one model conversation and a `cargo test`.

## Scenarios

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
running Linux containers:

```sh
python3 scripts/bench/run.py --all
```

Docker builds and loads the benchmark image from this checkout and reuses its
build cache. The first build downloads the Rust toolchain and dependencies.
The host runs Python. Docker provides Cargo, rust-analyzer, and the native build
dependencies. `--image TAG` optionally reuses an existing trusted image.

The runner reads the Oaklet desktop configuration when available. On another
machine, pass `--config /path/to/config.json` or set `OAKLET_BENCH_BASE_URL`,
`OAKLET_BENCH_API_KEY`, and `OAKLET_BENCH_MODEL` in the environment. The JSON file
uses `baseUrl`, `apiKey`, and `model`. The host Python probe owns the API key,
model connection, and transcript.

```sh
# list scenarios, then run a named case with the image's rust-analyzer
python3 scripts/bench/run.py --list
python3 scripts/bench/run.py --scenario hard-rename-node --lsp

# check fixtures and grading rules with host Cargo
python3 scripts/bench/run.py --self-check

# run the Docker integration test with a scripted model and no real API key
OAKLET_BENCH_TEST_DOCKER=1 python3 scripts/bench/test_isolation.py
```

`--no-offline` only applies to the host `--self-check`.

The Rust Docker worker reuses the production registry, schemas, guidance and
system prompt. With --lsp, the benchmark uses the scenario's declared operation
to select one semantic tool for rename, inline, or supported function extraction.
The first model request for these scenarios offers that tool and read_file.
Rename also offers explore_context until the first successful lookup, and a second
turn spent locating a declaration leaves the following turn scoped to code_rename.
Text mode returns ranked file cards: the defining file first, a few preview
lines, and the counts for what it did not show, instead of every matching line.
Other operations narrow to the semantic tool after a first turn without an edit.
After the tool applies edits, the runner executes the exact Cargo
check explicitly requested by the scenario when it matches the fixture command.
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

- `summary.md` / `summary.json` — suite, image, LSP mode, per-scenario result,
  check failures, tokens, model turns, tool calls, changed files, and the final reply;
- `results/<id>.json` — the raw agent trace with per-request elapsed time,
  offered tool count, and token usage in `modelRequests`, and individual tool
  timings in `steps`;
- `specs/<id>.json` — the prompt, model settings, and worker container ID;
- `work/<id>/` — the validated candidate edits when using `--keep`.

A scenario passes when the agent ran, Cargo tests pass, and the scenario check
finds the expected semantic result. Candidate changes are limited to Rust source
in the fixture's crates, with Cargo manifests and build configuration fixed.
The behavior tests use only stable wrappers and constructors, so the agent can
change internals without touching the frozen contract. The agent can append to a
behavior test or add a Rust integration test at a crate's tests directory for
local verification. The grading copy uses the original tests and any hidden
tests supplied by the suite.

## Adding a scenario

1. Add the symbol and trap to `fixtures/refactor-lab/src/`.
2. Keep `tests/behavior.rs` stable: call a constructor or wrapper whose name
   does not change during the refactor.
3. Add a prompt and a check function to `scenarios.py`.
4. Run `--self-check`; a check that passes on the unedited fixture is too weak.

## Limits

- The probe bypasses the Tauri run loop, compaction, approvals, MCP servers,
  and Skills. It measures the built-in toolset, not a full product session.
- One model, one sample per scenario. This is a regression baseline; use several
  runs or more scenarios before drawing a performance conclusion.
- The three wide scenarios are still small enough for a careful reader. They
  raise the cost of reading every site; they are not a substitute for a
  multi-hundred-reference real repository.
- The checks are structural and specific to this fixture. They are not a
  general refactoring oracle; `cargo test` is the behavioral oracle.
