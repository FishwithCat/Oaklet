#!/usr/bin/env python3
"""Compare one-call text and semantic localization on the pinned Rust fixture."""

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


def run_tool(worker: Path, workspace: Path, args: dict, *, semantic: bool) -> tuple[list[dict], int]:
    env = os.environ.copy()
    env.pop("OAKLET_BENCH_LSP", None)
    env["CARGO_NET_OFFLINE"] = "true"
    if semantic:
        env["OAKLET_BENCH_LSP"] = "explore_context"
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


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", required=True, type=Path, help="Oaklet library test executable from cargo test --lib --no-run")
    args = parser.parse_args()
    reports = {}
    with tempfile.TemporaryDirectory(prefix="oaklet-localization-") as temporary:
        for mode, tool_args in {
            "text": {"query": r"\bprint\b", "mode": "content", "include": "*.rs"},
            "oaklet": {"query": QUESTION, "intent": "references"},
        }.items():
            workspace = Path(temporary) / mode
            prepare_fixture(workspace, ROOT / ".data" / "bench" / "fixtures")
            results, elapsed_ms = run_tool(args.worker.resolve(), workspace, tool_args, semantic=mode == "oaklet")
            reports[mode] = {
                "workerElapsedMs": elapsed_ms,
                "queries": [
                    {
                        **score(result["output"]), "toolMs": result["toolMs"],
                        "lspStartupMs": result["lspStartupDeltaMs"],
                        "outputChars": len(result["output"]), "output": result["output"],
                    }
                    for result in results
                ],
            }
    print(json.dumps({"fixture": PACKAGE, "fixtureSha256": SHA256, "results": reports}, indent=2))
    return int(any(
        query["definitionsFound"] != query["definitionsExpected"]
        or query["boundReferencesFound"] != query["boundReferencesExpected"]
        or query["referencesWithFunctionContext"] != query["boundReferencesExpected"]
        or query["unexpectedBindings"]
        for query in reports["oaklet"]["queries"]
    ))


if __name__ == "__main__":
    raise SystemExit(main())
