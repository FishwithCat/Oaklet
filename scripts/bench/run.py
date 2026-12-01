#!/usr/bin/env python3
"""Run the refactor baseline against one Oaklet build.

Each scenario copies the hermetic fixture, runs one real agent turn through
`agent::bench::refactor_baseline`, then checks the edited workspace. This is a
pass/fail regression suite, not an A/B experiment: run it on each version and
compare the reports yourself.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from scenarios import FIXTURES, SCENARIOS, by_id, fixture_of

BENCH = Path(__file__).resolve().parent
ROOT = BENCH.parents[1]
CORE = ROOT / "packages" / "core"


def platform_config() -> Path:
    if sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    elif os.name == "nt":
        base = Path(os.environ.get("APPDATA", Path.home()))
    else:
        base = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config"))
    return base / "com.oaklet.desktop" / "config.json"


def load_config(path: Path) -> dict:
    if not path.is_file():
        raise SystemExit(f"No config at {path}; pass --config or set the environment.")
    config = json.loads(path.read_text())
    base_url = os.environ.get("OAKLET_BENCH_BASE_URL") or config.get("baseUrl")
    api_key = os.environ.get("OAKLET_BENCH_API_KEY") or config.get("apiKey")
    model = os.environ.get("OAKLET_BENCH_MODEL") or config.get("model")
    if not base_url or not api_key or not model:
        raise SystemExit("config needs baseUrl, apiKey and model (or the OAKLET_BENCH_* variables)")
    return {
        "base_url": base_url.rstrip("/"),
        "api_key": api_key,
        "model": model,
        "context_window": config.get("contextWindow", 262144),
    }


def git(*args: str) -> str:
    try:
        return subprocess.run(
            ["git", *args], cwd=ROOT, capture_output=True, text=True, check=True
        ).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return ""


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def snapshot(root: Path) -> dict[str, str]:
    files: dict[str, str] = {}
    for path in root.rglob("*"):
        if not path.is_file():
            continue
        relative = path.relative_to(root)
        if relative.parts[0] == "target" or relative.name == "Cargo.lock":
            continue
        files[str(relative)] = sha(path)
    return files


def changed(before: dict[str, str], after: dict[str, str]) -> list[str]:
    names = set(before) | set(after)
    return sorted(name for name in names if before.get(name) != after.get(name))


def copy_fixture(source: Path, destination: Path) -> None:
    if destination.exists():
        shutil.rmtree(destination)
    shutil.copytree(
        source,
        destination,
        ignore=shutil.ignore_patterns("target"),
    )


def run_cargo(arguments: list[str], cwd: Path, env: dict, timeout: int) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["cargo", *arguments],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def run_scenario(scenario: dict, config: dict, out: Path, args) -> dict:
    scenario_id = scenario["id"]
    fixture = fixture_of(scenario)
    work = out / "work" / scenario_id
    copy_fixture(fixture["path"], work)
    before = snapshot(work)

    spec = {
        "workspace": str(work.resolve()),
        "prompt": scenario["prompt"],
        "out": str((out / "results" / f"{scenario_id}.json").resolve()),
        "baseUrl": config["base_url"],
        "model": config["model"],
        "contextWindow": config["context_window"],
        "maxSteps": scenario.get("maxSteps", args.max_steps),
    }
    (out / "results").mkdir(parents=True, exist_ok=True)
    (out / "specs").mkdir(parents=True, exist_ok=True)
    spec_path = out / "specs" / f"{scenario_id}.json"
    spec_path.write_text(json.dumps(spec, indent=2))

    env = os.environ.copy()
    env["OAKLET_BENCH"] = str(spec_path)
    env["OAKLET_BENCH_API_KEY"] = config["api_key"]
    if args.lsp:
        env["OAKLET_BENCH_LSP"] = "1"
    command = [
        "test",
        "--lib",
        *([] if args.no_offline else ["--offline"]),
        "agent::bench::refactor_baseline",
        "--",
        "--ignored",
        "--nocapture",
    ]

    result_path = out / "results" / f"{scenario_id}.json"
    result_path.unlink(missing_ok=True)
    started = time.monotonic()
    agent_error = None
    try:
        agent_run = run_cargo(command, CORE, env, args.timeout)
        if agent_run.returncode != 0:
            agent_error = (agent_run.stderr or agent_run.stdout)[-2000:]
    except subprocess.TimeoutExpired:
        agent_error = f"agent run exceeded {args.timeout}s"
    seconds = round(time.monotonic() - started, 1)
    result = json.loads(result_path.read_text()) if result_path.is_file() else {}
    if result.get("error"):
        agent_error = result["error"]

    for relative, source in scenario.get("hiddenTests", {}).items():
        target = work / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(BENCH / source, target)

    check_env = os.environ.copy()
    check_env["CARGO_TARGET_DIR"] = str(work / "target")
    try:
        cargo = run_cargo(
            [*fixture["cargo"], *([] if args.no_offline else ["--offline"]), "--quiet"],
            work,
            check_env,
            min(args.timeout, 240),
        )
        cargo_ok = cargo.returncode == 0
        cargo_tail = (cargo.stdout + cargo.stderr)[-1500:]
    except subprocess.TimeoutExpired:
        cargo_ok = False
        cargo_tail = "cargo test timed out"

    failures: list[str] = []
    for relative in fixture["behaviors"]:
        behavior = work / relative
        original = (fixture["path"] / relative).read_text()
        if not behavior.is_file() or original not in behavior.read_text():
            failures.append(f"{relative} was modified or removed")
    try:
        failures.extend(scenario["check"](work, result.get("final", "")))
    except (OSError, ValueError, KeyError) as error:
        failures.append(f"check could not read the result: {error}")

    steps = result.get("steps", [])
    report = {
        "id": scenario_id,
        "op": scenario["op"],
        "trap": scenario["trap"],
        "pass": bool(
            cargo_ok
            and not failures
            and not agent_error
            and steps
            and not result.get("stepLimitReached")
        ),
        "maxSteps": scenario.get("maxSteps", args.max_steps),
        "checkFailures": failures,
        "cargoOk": cargo_ok,
        "cargoTail": cargo_tail if not cargo_ok else "",
        "agentError": agent_error,
        "stepLimitReached": result.get("stepLimitReached", False),
        "seconds": seconds,
        "durationMs": result.get("durationMs", 0),
        "tokens": result.get("usage", {}).get("total", 0),
        "toolCalls": len(steps),
        "failedToolCalls": sum(1 for step in steps if not step.get("ok", True)),
        "changed": changed(before, snapshot(work)),
        "final": result.get("final", "")[-1200:],
    }
    if not args.keep:
        shutil.rmtree(work, ignore_errors=True)
    return report


def self_check(offline: bool) -> int:
    print(f"fixtures: {', '.join(FIXTURES)}")
    for name, fixture in FIXTURES.items():
        with tempfile.TemporaryDirectory(prefix=f"oaklet-bench-{name}-") as temp:
            work = Path(temp) / "baseline"
            copy_fixture(fixture["path"], work)
            env = os.environ.copy()
            env["CARGO_TARGET_DIR"] = str(work / "target")
            cargo = run_cargo(
                [*fixture["cargo"], *(["--offline"] if offline else []), "--quiet"],
                work,
                env,
                240,
            )
            if cargo.returncode != 0:
                print(f"fixture {name} does not pass cargo test")
                print((cargo.stdout + cargo.stderr)[-2000:])
                return 1
        print(f"fixture {name}: baseline ok")
    vacuous = []
    for scenario in SCENARIOS:
        fixture = fixture_of(scenario)
        failures = scenario["check"](fixture["path"], "")
        if not failures:
            vacuous.append(scenario["id"])
    if vacuous:
        print("checks that pass without any edit:", ", ".join(vacuous))
        return 1
    print("every check rejects the unedited fixture")
    return 0


def write_report(out: Path, meta: dict, reports: list[dict]) -> None:
    out.mkdir(parents=True, exist_ok=True)
    passed = sum(1 for report in reports if report["pass"])
    lines = [
        "# Refactor baseline",
        "",
        f"- version: {meta['version']} ({meta['commit']}{', dirty' if meta['dirty'] else ''})",
        f"- model: {meta['model']}",
        f"- started: {meta['started']}",
        f"- scenarios: {len(reports)}",
        f"- passed: {passed}/{len(reports)}",
        "",
        "| scenario | op | result | agent s | tokens | calls | changed |",
        "| --- | --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for report in reports:
        lines.append(
            f"| {report['id']} | {report['op']} | {'pass' if report['pass'] else 'FAIL'} "
            f"| {report['seconds']} | {report['tokens']} | {report['toolCalls']} "
            f"| {len(report['changed'])} |"
        )
    for report in reports:
        if report["pass"]:
            continue
        lines += ["", f"## {report['id']}", "", f"Trap: {report['trap']}", ""]
        if report["agentError"]:
            lines.append(f"- agent: {report['agentError'].splitlines()[-1]}")
        for failure in report["checkFailures"]:
            lines.append(f"- check: {failure}")
        if not report["cargoOk"]:
            lines += ["- cargo test failed", "", "```", report["cargoTail"].strip(), "```"]
        if report["changed"]:
            lines.append(f"- changed: {', '.join(report['changed'])}")
        if report["final"]:
            lines += ["", "Final reply:", "", "```", report["final"].strip(), "```"]
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    (out / "summary.json").write_text(
        json.dumps({"meta": meta, "scenarios": reports}, indent=2) + "\n"
    )
    print(f"{passed}/{len(reports)} passed")
    print(f"report: {out / 'summary.md'}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scenario", action="append", default=[], help="scenario id; repeatable")
    parser.add_argument("--all", action="store_true", help="run every scenario (default)")
    parser.add_argument("--config", type=Path, default=platform_config())
    parser.add_argument("--out", type=Path)
    parser.add_argument("--max-steps", type=int, default=40)
    parser.add_argument("--timeout", type=int, default=900, help="seconds per agent run")
    parser.add_argument("--no-offline", action="store_true", help="allow cargo network access")
    parser.add_argument("--keep", action="store_true", help="keep each scenario workspace")
    parser.add_argument(
        "--lsp",
        action="store_true",
        help="also expose the language-server code tools (requires rust-analyzer)",
    )
    parser.add_argument("--list", action="store_true")
    parser.add_argument("--self-check", action="store_true", help="verify fixture and checks only")
    args = parser.parse_args()

    if args.list:
        for scenario in SCENARIOS:
            print(f"{scenario['id']:24} {scenario['op']:16} {scenario['trap']}")
        return 0
    if args.self_check:
        return self_check(not args.no_offline)

    selected = [by_id(name) for name in args.scenario] if args.scenario else SCENARIOS
    config = load_config(args.config)
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out = (args.out or (ROOT / ".data" / "bench" / stamp)).resolve()
    out.mkdir(parents=True, exist_ok=True)

    meta = {
        "version": re.search(
            r'^version = "([^"]+)"', (CORE / "Cargo.toml").read_text(), re.M
        ).group(1),
        "commit": git("rev-parse", "--short", "HEAD"),
        "dirty": bool(git("status", "--porcelain")),
        "model": config["model"],
        "started": stamp,
    }
    reports = []
    for index, scenario in enumerate(selected, 1):
        print(f"[{index}/{len(selected)}] {scenario['id']} ...", flush=True)
        report = run_scenario(scenario, config, out, args)
        print(
            f"    {'pass' if report['pass'] else 'FAIL'} "
            f"{report['seconds']}s {report['tokens']} tokens {report['toolCalls']} calls",
            flush=True,
        )
        reports.append(report)
    write_report(out, meta, reports)
    return 0 if all(report["pass"] for report in reports) else 1


if __name__ == "__main__":
    raise SystemExit(main())
