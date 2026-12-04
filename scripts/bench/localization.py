#!/usr/bin/env python3
"""Measure one-call text, symbol, and behavior localization on the pinned Rust fixture."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from probe import FRAME
from real_suite import PACKAGE, SHA256, prepare_fixture

ROOT = Path(__file__).resolve().parents[2]
WORKER_TEST = ["agent::bench::refactor_worker", "--exact", "--ignored", "--nocapture"]
DEFINITIONS = {
    "src/ast/print.rs": (62, {("src/ast/mod.rs", 616), ("src/ast/print.rs", 423)}),
    "src/hir/print.rs": (72, {("src/hir/mod.rs", 786), ("src/hir/print.rs", 362)}),
}
QUESTION = "Which functions reference the HIR and AST Printer::print methods? Show the source."
BEHAVIORS = {
    "pattern-output": (
        "Where is each representation of a regular expression converted back into a pattern string and sent to a writer?",
        {(path, line) for path, (line, _) in DEFINITIONS.items()},
    ),
    "property-matching": (
        "Where are case, spaces, underscores, and hyphens ignored when comparing Unicode property names?",
        {("src/unicode.rs", 902)},
    ),
    "literal-text": (
        "Where are backslashes added before special characters so supplied text can be matched literally?",
        {("src/lib.rs", 213)},
    ),
    "missing-repetition-operand": (
        "Where does the parser reject a repetition operator when there is no expression to repeat?",
        {("src/ast/parse.rs", 1048), ("src/ast/parse.rs", 1103)},
    ),
}
BEHAVIOR_LIMIT = 8


def run_tool(worker: Path, workspace: Path, args: dict, *, semantic: bool) -> tuple[list[dict], int]:
    env = os.environ.copy()
    env.pop("OAKLET_BENCH_LSP", None)
    env["CARGO_NET_OFFLINE"] = "true"
    if semantic:
        env["OAKLET_BENCH_LSP"] = "1"
    requests = [
        {"name": "explore_context", "id": f"localization-{attempt}", "args": args}
        for attempt in range(2 if semantic else 1)
    ]
    request_body = "\n".join(json.dumps(item) for item in [*requests, {"stop": True}]) + "\n"
    started = time.monotonic()
    result = subprocess.run(
        [str(worker), *WORKER_TEST],
        input=request_body.encode(),
        cwd=workspace, env=env, capture_output=True, check=True, timeout=150,
    )
    frames = [json.loads(line[len(FRAME):]) for line in result.stdout.split(b"\n") if line.startswith(FRAME)]
    if not frames or frames[0].get("lspEnabled") is not semantic:
        raise ValueError("worker LSP mode does not match the run; rebuild the worker and check rust-analyzer")
    if len(frames) != len(requests) + 1 or any(
        not frame["ok"] or frame["changed"] for frame in frames[1:]
    ):
        raise ValueError(f"worker failed to produce read-only results: {frames[1:]}")
    return frames[1:], round((time.monotonic() - started) * 1000)


def score(output: str) -> dict:
    declarations: set[tuple[str, int]] = set()
    groups: dict[tuple[str, int], set[tuple[str, int]]] = {}
    with_function: set[tuple[str, int]] = set()
    definition = None
    text_path = None
    for line in output.splitlines():
        match = re.match(r"Definition (src/[^:]+):(\d+):\d+ — ", line)
        if match:
            definition = (match[1], int(match[2]))
            declarations.add(definition)
            groups[definition] = set()
        elif (match := re.match(r"  Reference (src/[^:]+):(\d+):\d+( in fn \S+)?", line)) and definition:
            reference = (match[1], int(match[2]))
            groups[definition].add(reference)
            if match[3]:
                with_function.add(reference)
        elif match := re.match(r"(src/\S+\.rs) — \d+", line):
            text_path = match[1]
        elif text_path and (match := re.match(r"  L(\d+):\s+pub fn print\b", line)):
            declarations.add((text_path, int(match[1])))
    expected = {(path, line): refs for path, (line, refs) in DEFINITIONS.items()}
    return {
        "definitionsFound": len(expected.keys() & declarations),
        "definitionsExpected": len(expected),
        "boundReferencesFound": sum(len(refs & groups.get(key, set())) for key, refs in expected.items()),
        "boundReferencesExpected": sum(map(len, expected.values())),
        "referencesWithFunctionContext": len(with_function & set().union(*expected.values())),
        "unexpectedBindings": sorted(
            (f"{path}:{line}", f"{ref_path}:{ref_line}")
            for (path, line), refs in groups.items()
            for ref_path, ref_line in refs - expected.get((path, line), set())
        ),
    }


def score_candidates(output: str, expected: set[tuple[str, int]]) -> dict:
    returned = [
        (path, int(line))
        for path, line in re.findall(r"^Candidate (.+):(\d+):\d+ — ", output, re.MULTILINE)
    ]
    ranks = {
        f"{path}:{line}": returned.index((path, line)) + 1 if (path, line) in returned else None
        for path, line in sorted(expected)
    }
    return {
        "ranks": ranks,
        "expected": len(expected),
        "foundAt5": sum(rank is not None and rank <= 5 for rank in ranks.values()),
        "foundAtLimit": sum(rank is not None for rank in ranks.values()),
        "returned": len(returned),
    }


def query_metrics(result: dict) -> dict:
    return {
        "toolMs": result["toolMs"], "lspStartupMs": result["lspStartupDeltaMs"],
        "lspQueries": result["lspQueries"],
        "outputChars": len(result["output"]), "output": result["output"],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", required=True, type=Path, help="Oaklet library test executable from cargo test --lib --no-run")
    parser.add_argument("--behavior-only", action="store_true", help="Skip symbol checks and run without rust-analyzer")
    args = parser.parse_args()
    reports = {}
    symbol_queries = {
        "text": {"query": r"\bprint\b", "mode": "content", "include": "*.rs"},
        "oaklet": {"query": QUESTION, "intent": "references"},
    }
    with tempfile.TemporaryDirectory(prefix="oaklet-localization-") as temporary:
        for mode, tool_args in ({} if args.behavior_only else symbol_queries).items():
            workspace = Path(temporary) / mode
            prepare_fixture(workspace, ROOT / ".data" / "bench" / "fixtures")
            results, elapsed_ms = run_tool(args.worker.resolve(), workspace, tool_args, semantic=mode == "oaklet")
            reports[mode] = {
                "workerElapsedMs": elapsed_ms,
                "queries": [
                    {**score(result["output"]), **query_metrics(result)}
                    for result in results
                ],
            }
        workspace = Path(temporary) / "behavior"
        prepare_fixture(workspace, ROOT / ".data" / "bench" / "fixtures")
        reports["behavior"] = {}
        for name, (question, expected) in BEHAVIORS.items():
            tool_args = {"query": question, "limit": BEHAVIOR_LIMIT}
            [result], elapsed_ms = run_tool(args.worker.resolve(), workspace, tool_args, semantic=False)
            reports["behavior"][name] = {
                "query": question, "workerElapsedMs": elapsed_ms,
                **score_candidates(result["output"], expected), **query_metrics(result),
            }
    print(json.dumps({"fixture": PACKAGE, "fixtureSha256": SHA256, "results": reports}, indent=2))
    grouped_failed = any(
        query["definitionsFound"] != query["definitionsExpected"]
        or query["boundReferencesFound"] != query["boundReferencesExpected"]
        or query["referencesWithFunctionContext"] != query["boundReferencesExpected"]
        or query["unexpectedBindings"]
        for query in reports.get("oaklet", {}).get("queries", [])
    )
    behavior_failed = any(
        case["foundAtLimit"] != case["expected"] or case["returned"] > BEHAVIOR_LIMIT
        for case in reports["behavior"].values()
    )
    return int(grouped_failed or behavior_failed)


if __name__ == "__main__":
    raise SystemExit(main())
