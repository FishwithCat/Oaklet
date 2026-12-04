#!/usr/bin/env python3
"""Run Oaklet refactor benchmarks in offline containers."""

from __future__ import annotations

import argparse
import datetime
import hashlib
import importlib.util
import json
import os
import re
import shutil
import stat
import statistics
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

import real_suite
import scenarios as regression_suite

BENCH = Path(__file__).resolve().parent
ROOT = BENCH.parents[1]
CORE = ROOT / "packages" / "core"
WORKER = ["oaklet-bench-worker", "agent::bench::refactor_worker", "--exact", "--ignored", "--nocapture"]
PROXY_ENV = ("http_proxy", "https_proxy", "ftp_proxy", "all_proxy", "no_proxy")


class InfrastructureError(RuntimeError):
    pass


def load_suite(path):
    spec = importlib.util.spec_from_file_location("oaklet_bench_suite", path / "scenarios.py")
    suite = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(suite)
    return suite


def platform_config() -> Path:
    if sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    elif os.name == "nt":
        base = Path(os.environ.get("APPDATA", Path.home()))
    else:
        base = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config"))
    return base / "com.oaklet.desktop" / "config.json"


def load_config(path: Path) -> dict:
    config = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else {}
    base_url = os.environ.get("OAKLET_BENCH_BASE_URL") or config.get("baseUrl")
    api_key = os.environ.get("OAKLET_BENCH_API_KEY") or config.get("apiKey")
    model = os.environ.get("OAKLET_BENCH_MODEL") or config.get("model")
    if not base_url or not api_key or not model:
        raise SystemExit(f"Set baseUrl, apiKey and model in {path}, or set OAKLET_BENCH_BASE_URL, "
                         "OAKLET_BENCH_API_KEY and OAKLET_BENCH_MODEL.")
    return {
        "base_url": base_url.rstrip("/"),
        "api_key": api_key,
        "model": model,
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
    total_bytes = 0
    pending = [root]
    entries = 0
    while pending:
        for path in pending.pop().iterdir():
            entries += 1
            info = path.lstat()
            relative = path.relative_to(root).as_posix()
            if stat.S_ISDIR(info.st_mode):
                if relative != "target":
                    pending.append(path)
            elif stat.S_ISREG(info.st_mode) and info.st_nlink == 1:
                total_bytes += info.st_size
                if total_bytes > 16 * 1024 * 1024:
                    raise ValueError("workspace files exceeded 16 MiB")
                files[relative] = sha(path)
            else:
                raise ValueError(f"unsupported workspace entry: {relative}")
            if entries > 4096:
                raise ValueError("workspace exceeded 4096 entries")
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


def docker(*args, timeout=60) -> str:
    try:
        result = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise InfrastructureError(f"docker {args[0]}: {error}") from error
    if result.returncode != 0:
        raise InfrastructureError(f"docker {args[0]}: {(result.stderr or result.stdout).strip()}")
    return result.stdout.strip()


def build_image(image: str | None) -> str:
    docker("info", "--format", "{{.ServerVersion}}")
    if image:
        if "/" not in image and not re.fullmatch(r"(?:sha256:)?[0-9a-f]{12,64}", image):
            image = f"docker.io/library/{image}"
        try:
            return docker("image", "inspect", "--format", "{{.Id}}", image)
        except InfrastructureError as error:
            raise InfrastructureError(f"{error}\nOmit --image to build from this checkout.") from error
    with tempfile.TemporaryDirectory(prefix="oaklet-bench-build-") as directory:
        image_id = Path(directory) / "image-id"
        # Docker Desktop injects its saved proxy into every build, so a stopped local
        # proxy makes apt fail; only keep one when the caller's environment sets it.
        inherited = any(os.environ.get(name) for var in PROXY_ENV for name in (var, var.upper()))
        no_proxy = [] if inherited else [f"--build-arg={name}=" for var in PROXY_ENV for name in (var, var.upper())]
        try:
            subprocess.run(
                ["docker", "build", *no_proxy, "--load", "--iidfile", str(image_id), "-f", str(BENCH / "Dockerfile"), str(ROOT)],
                check=True,
            )
            return image_id.read_text().strip()
        except (OSError, subprocess.CalledProcessError) as error:
            raise InfrastructureError(f"could not build the benchmark image: {error}") from error


@contextmanager
def container(image: str, work: Path, command: list[str], *, writable=False, semantic_tool=None):
    host_uid = getattr(os, "getuid", lambda: 1000)()
    uid = host_uid or 65534
    gid = getattr(os, "getgid", lambda: 1000)() or 65534
    if writable and host_uid == 0:
        for path in [work, *work.rglob("*")]:
            os.chown(path, uid, gid)
    mount = f"type=bind,source={work.resolve()},target=/workspace"
    if not writable:
        mount += ",readonly"
    proxy_args = [f"--env={name}=" for var in PROXY_ENV for name in (var, var.upper())]
    container_id = docker(
        "create", "--network=none", "--read-only", "--cap-drop=ALL",
        "--security-opt=no-new-privileges", "--init", "--log-driver=none",
        "--pids-limit=256", "--memory=3g", "--memory-swap=3g", "--cpus=2",
        "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777,size=1g",
        "--user", f"{uid}:{gid}", "--workdir", "/workspace",
        "--mount", mount, *proxy_args,
        *(["--interactive"] if writable else []),
        *(["--env", f"OAKLET_BENCH_LSP={semantic_tool}"] if semantic_tool else []),
        image, *command,
    )
    try:
        yield container_id
    finally:
        docker("rm", "--force", container_id)


def candidate_changes(
    before: dict, after: dict, work: Path, fixture: dict, source_paths: list[str] | None = None
) -> list[str]:
    crate_roots = {Path(name).parent for name in before if Path(name).name == "Cargo.toml"}
    test_dirs = {root / "tests" for root in crate_roots}
    paths = []
    for name in changed(before, after):
        path = Path(name)
        if name == "Cargo.lock" and name not in before:
            continue
        if name in fixture["behaviors"]:
            original = (fixture["path"] / name).read_bytes()
            if name not in after or not (work / name).read_bytes().startswith(original):
                raise ValueError(f"{name} was modified or removed")
        elif name not in before and path.suffix == ".rs" and path.parent in test_dirs:
            continue
        elif path.suffix != ".rs" or not any((crate / "src") in path.parents for crate in crate_roots):
            raise ValueError(f"change outside fixture Rust source: {name}")
        elif source_paths is not None and name not in source_paths:
            raise ValueError(f"change outside scenario source paths: {name}")
        paths.append(name)
    return paths


def apply_changes(work: Path, destination: Path, changes: list[str]) -> None:
    for name in changes:
        target = destination / name
        if target.is_file() and not (work / name).is_file():
            target.unlink()
    for name in changes:
        target = destination / name
        if (work / name).is_file():
            if target.is_dir():
                shutil.rmtree(target)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(work / name, target)


def prepare_grading(scenario, suite, fixture, work, grading, changes):
    copy_fixture(fixture["path"], grading)
    apply_changes(work, grading, [name for name in changes if name not in fixture["behaviors"]])
    for relative, source in scenario.get("hiddenTests", {}).items():
        target = grading / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(Path(suite.__file__).parent / source, target)


def grade(fixture, grading, image, timeout):
    # Some fixtures generate Cargo.lock on first use; keep that write inside the container.
    command = ["sh", "-c", 'cp -R /workspace /tmp/grade && cd /tmp/grade && exec cargo "$@"',
               "oaklet-bench-grade", *fixture["cargo"], "--offline", "--quiet"]
    with container(image, grading, command) as grader:
        try:
            cargo = subprocess.run(["docker", "start", "--attach", grader], capture_output=True, text=True,
                                   timeout=min(timeout, 240))
        except subprocess.TimeoutExpired:
            return False, "cargo test timed out"
        except OSError as error:
            raise InfrastructureError(f"could not attach to grading container: {error}") from error
        state = json.loads(docker("inspect", "--format", "{{json .State}}", grader))
        if state["Status"] != "exited" or state["Error"] or state["OOMKilled"]:
            raise InfrastructureError(f"grading container failed: {state['Error'] or state['Status']}")
    return cargo.returncode == 0 and state["ExitCode"] == 0, (cargo.stdout + cargo.stderr)[-1500:]


def run_scenario(scenario: dict, suite, config: dict, out: Path, args, image: str, stage: Path, *, lsp: bool) -> dict:
    scenario_id = scenario["id"]
    fixture = suite.fixture_of(scenario)
    work = stage / "answer"
    copy_fixture(fixture["path"], work)
    before = snapshot(work)

    prompt = scenario["prompt"]
    if fixture["behaviors"]:
        behavior_files = ", ".join(f"`{name}`" for name in fixture["behaviors"])
        prompt += f"\n\nRun the existing behavior tests as written. Preserve {behavior_files}."
    semantic_tool = None
    if lsp:
        defaults = {"rename": "code_rename", "inline": "code_action"}
        semantic_tool = scenario.get("semanticTool", defaults.get(scenario["op"]))
    verify_after_edit = scenario.get("verifyAfterEdit", True)
    verification_args = fixture["cargo"]
    if (
        not semantic_tool
        or not verify_after_edit
        or verification_args not in (
            ["test"], ["test", "--workspace"], ["test", "--locked"], ["check"], ["check", "--workspace"]
        )
        or not re.search(
            rf"(?:^|[.\n])\s*Run `cargo {re.escape(' '.join(verification_args))}`(?: when you are done)?(?:[.\n]|$)",
            scenario["prompt"],
            re.IGNORECASE,
        )
    ):
        verification_args = None
    spec = {
        "prompt": prompt,
        "semanticTool": semantic_tool,
        "verifyAfterEdit": verify_after_edit,
        "verificationArgs": verification_args,
        "out": str((out / "results" / f"{scenario_id}.json").resolve()),
        "baseUrl": config["base_url"],
        "model": config["model"],
        "maxSteps": scenario.get("maxSteps", args.max_steps),
        "reserveFinalTurn": "maxSteps" in scenario,
    }
    (out / "results").mkdir(parents=True, exist_ok=True)
    (out / "specs").mkdir(parents=True, exist_ok=True)
    spec_path = out / "specs" / f"{scenario_id}.json"
    env = os.environ.copy()
    env["OAKLET_BENCH_API_KEY"] = config["api_key"]
    command = [sys.executable, str(BENCH / "probe.py"), str(spec_path)]

    result_path = out / "results" / f"{scenario_id}.json"
    result_path.unlink(missing_ok=True)
    started = time.monotonic()
    infrastructure_error = None
    result = {}
    try:
        with container(image, work, WORKER, writable=True, semantic_tool=semantic_tool) as worker:
            spec_path.write_text(json.dumps({**spec, "container": worker}, indent=2), encoding="utf-8")
            agent_run = subprocess.run(command, env=env, capture_output=True, text=True, timeout=args.timeout)
            if agent_run.returncode != 0 or not result_path.is_file():
                raise InfrastructureError((agent_run.stderr or agent_run.stdout)[-2000:])
            result = json.loads(result_path.read_text(encoding="utf-8"))
            if "final" not in result:
                message = result.get("error") or "agent trace is incomplete"
                raise InfrastructureError(f"{message}\n{agent_run.stderr[-1200:]}".strip())
    except subprocess.TimeoutExpired:
        infrastructure_error = f"agent run exceeded {args.timeout}s"
    except (InfrastructureError, OSError, ValueError) as error:
        infrastructure_error = str(error)
    seconds = round(time.monotonic() - started, 1)
    agent_error = result.get("error")
    requests = result.get("modelRequests", [])
    transport_error = next(
        (request["transportError"] for request in requests if "transportError" in request), None
    )
    if transport_error:
        infrastructure_error = agent_error or transport_error["message"] or transport_error["type"]
        agent_error = None
    if result.get("workerError") and not infrastructure_error:
        infrastructure_error = result["workerError"]
    if any(
        status in (401, 403, 408, 429) or status >= 500
        for request in requests if (status := request.get("httpStatus")) is not None
    ):
        infrastructure_error = infrastructure_error or agent_error or "model provider request failed"
    cargo_ok = False
    cargo_tail = ""
    failures: list[str] = []
    changes = []
    grading_ms = None
    if infrastructure_error is None and not agent_error:
        grading_started = time.monotonic()
        try:
            changes = candidate_changes(before, snapshot(work), work, fixture, scenario.get("sourcePaths"))
            grading = stage / "grade"
            prepare_grading(scenario, suite, fixture, work, grading, changes)
            cargo_ok, cargo_tail = grade(fixture, grading, image, args.timeout)
            failures.extend(scenario["check"](grading, result["final"]))
            if args.keep:
                kept = out / "work" / scenario_id
                copy_fixture(fixture["path"], kept)
                apply_changes(work, kept, changes)
        except InfrastructureError as error:
            infrastructure_error = str(error)
        except (OSError, ValueError, KeyError) as error:
            failures.append(f"could not grade candidate: {error}")
        finally:
            grading_ms = round((time.monotonic() - grading_started) * 1000)

    steps = result.get("steps", [])
    startup = [step["lspStartupMs"] for step in steps if "lspStartupMs" in step]
    grading_pass = cargo_ok and not failures and infrastructure_error is None
    semantic_outcome = semantic_edit_outcome(semantic_tool, steps, grading_pass and bool(changes))
    responses = [request for request in requests if "httpStatus" not in request and "transportError" not in request]
    tokens = result.get("usage", {}).get("total")
    if not responses or not all(request.get("usageReported") for request in responses):
        tokens = None
    report = {
        "id": scenario_id,
        "op": scenario["op"],
        "semanticTool": semantic_tool,
        "semanticOutcome": semantic_outcome,
        "trap": scenario["trap"],
        "pass": bool(
            grading_pass
            and not agent_error
            and steps
            and not result.get("stepLimitReached")
            and not result.get("invalidFinalReply")
        ),
        "gradingPass": grading_pass,
        "maxSteps": scenario.get("maxSteps", args.max_steps),
        "checkFailures": failures,
        "cargoOk": cargo_ok,
        "cargoTail": cargo_tail if not cargo_ok else "",
        "agentError": agent_error,
        "infrastructureError": infrastructure_error,
        "transportError": transport_error,
        "stepLimitReached": result.get("stepLimitReached", False),
        "invalidFinalReply": result.get("invalidFinalReply", False),
        "seconds": seconds,
        "durationMs": result.get("durationMs", 0),
        "modelMs": sum(request["ms"] for request in requests) if "modelRequests" in result else None,
        "toolMs": sum(step["ms"] for step in steps) if "steps" in result else None,
        "lspStartupMs": max(startup, default=None),
        "gradingMs": grading_ms,
        "modelTurns": result.get("modelTurns"),
        "tokens": tokens,
        "toolCalls": len(steps),
        "failedToolCalls": sum(1 for step in steps if not step.get("ok", True)),
        "changed": changes,
        "final": result.get("final", "")[-1200:],
    }
    return report


def semantic_edit_outcome(tool: str | None, steps: list[dict], graded_edit: bool) -> str | None:
    if tool is None:
        return None
    calls = [step for step in steps if step["tool"] == tool and step.get("dispatched")]
    if any(step["ok"] and step.get("changed") for step in calls):
        return "applied"
    if not calls:
        return "not called"
    return "fallback" if graded_edit else "no edit"


def self_check(suite, offline: bool) -> int:
    print(f"fixtures: {', '.join(suite.FIXTURES)}")
    for name, fixture in suite.FIXTURES.items():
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
    for scenario in suite.SCENARIOS:
        fixture = suite.fixture_of(scenario)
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
    pairs = comparison_pairs(reports) if meta["lsp"] is None else None
    aggregates = aggregate_results(reports, pairs)
    lines = [
        "# Refactor baseline",
        "",
        f"- version: {meta['version']} ({meta['commit']}{', dirty' if meta['dirty'] else ''})",
        f"- model: {meta['model']}",
        f"- suite: {meta['suite']}",
        f"- image: {meta['image']}",
        f"- LSP: {meta.get('lspPolicy', 'on' if meta['lsp'] else 'off')}",
        f"- started: {meta['started']}",
        f"- attempts: {len(reports)}",
        f"- passed: {passed}/{len(reports)}",
        "",
        "| scenario | mode | patch pass | task pass | infra errors | timed samples | median agent s (range) | token samples | median tokens |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for item in aggregates:
        elapsed = item["median"]["seconds"]
        if elapsed is None:
            time_range = "—"
        else:
            low, high = item["secondsRange"]
            time_range = f"{elapsed:g} ({low:g}–{high:g})"
        tokens = item["median"]["tokens"]
        lines.append(
            f"| {item['id']} | {item['mode']} | {item['patchPasses']}/{item['scored']} "
            f"| {item['taskPasses']}/{item['scored']} | {item['infrastructureErrors']} "
            f"| {item['timedSamples']} | {time_range} | {item['tokenSamples']} "
            f"| {tokens if tokens is not None else '—'} |"
        )
    if pairs is not None:
        complete = sum(pair["complete"] for pair in pairs)
        lines += ["", f"Complete pairs for timing and phase metrics: {complete}/{len(pairs)}."]
        incomplete = [pair for pair in pairs if not pair["complete"]]
        if incomplete:
            lines += ["", "### Incomplete pairs", "", "| scenario | attempt | text | lsp |",
                      "| --- | ---: | --- | --- |"]
            for pair in incomplete:
                modes = pair["modes"]
                lines.append(f"| {pair['id']} | {pair['attempt']} | {modes['text']} | {modes['lsp']} |")
    lines += [
        "",
        "| scenario | mode | attempt | result | patch | semantic edit | agent s | model ms | tools ms | LSP startup ms | grading ms | tokens | turns | calls | changed |",
        "| --- | --- | ---: | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for report in reports:
        status = "infra error" if report["infrastructureError"] else "pass" if report["pass"] else "FAIL"
        patch_status = "—" if report["infrastructureError"] else "pass" if report["gradingPass"] else "FAIL"
        details = " | ".join(
            str(report[key]) if report[key] is not None else "—"
            for key in (
                "semanticOutcome", "seconds", "modelMs", "toolMs", "lspStartupMs", "gradingMs", "tokens", "modelTurns"
            )
        )
        lines.append(
            f"| {report['id']} | {report['mode']} | {report['attempt']} | {status} | {patch_status} "
            f"| {details} | {report['toolCalls']} | {len(report['changed'])} |"
        )
    for report in reports:
        if report["pass"]:
            continue
        lines += ["", f"## {report['id']} ({report['mode']}, attempt {report['attempt']})",
                  "", f"Trap: {report['trap']}", ""]
        if report["infrastructureError"]:
            lines.append(f"- infrastructure: {report['infrastructureError']}")
        if report["transportError"]:
            lines.append(f"- model request transport error: {report['transportError']['type']}")
        if report["agentError"]:
            lines.append(f"- agent: {report['agentError'].splitlines()[-1]}")
        if report.get("invalidFinalReply"):
            lines.append("- final reply: empty response or unexecuted tool-call markup")
        if report["stepLimitReached"]:
            lines.append(f"- step limit: used all {report['maxSteps']} model turns before a final reply")
            if report["cargoOk"] and not report["checkFailures"]:
                lines.append("- candidate: passed the structural checks and Cargo tests")
        for failure in report["checkFailures"]:
            lines.append(f"- check: {failure}")
        if report["cargoTail"]:
            lines += ["- cargo test failed", "", "```", report["cargoTail"].strip(), "```"]
        if report["changed"]:
            lines.append(f"- changed: {', '.join(report['changed'])}")
        if report["final"]:
            lines += ["", "Final reply:", "", "```", report["final"].strip(), "```"]
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    (out / "summary.json").write_text(
        json.dumps({"meta": meta, "aggregates": aggregates, "pairs": pairs, "scenarios": reports}, indent=2) + "\n"
    )
    print(f"{passed}/{len(reports)} passed")
    print(f"report: {out / 'summary.md'}")


def comparison_pairs(reports: list[dict]) -> list[dict]:
    groups: dict[tuple[str, int], dict[str, dict]] = {}
    for report in reports:
        groups.setdefault((report["id"], report["attempt"]), {})[report["mode"]] = report
    pairs = []
    for (scenario_id, attempt), reports_by_mode in groups.items():
        modes = {}
        for mode in ("text", "lsp"):
            report = reports_by_mode.get(mode)
            if report is None:
                modes[mode] = "missing run"
            elif report["infrastructureError"]:
                modes[mode] = "infrastructure error"
            elif report["modelMs"] is None:
                modes[mode] = "missing timing"
            else:
                modes[mode] = "scored"
        complete = all(status == "scored" for status in modes.values())
        pairs.append({
            "id": scenario_id,
            "attempt": attempt,
            "modes": modes,
            "complete": complete,
            "tokensComparable": complete and all(report["tokens"] is not None for report in reports_by_mode.values()),
        })
    return pairs


def aggregate_results(reports: list[dict], pairs: list[dict] | None) -> list[dict]:
    complete = {(pair["id"], pair["attempt"]) for pair in pairs or [] if pair["complete"]}
    token_pairs = {(pair["id"], pair["attempt"]) for pair in pairs or [] if pair["tokensComparable"]}
    groups: dict[tuple[str, str], list[dict]] = {}
    for report in reports:
        groups.setdefault((report["id"], report["mode"]), []).append(report)
    aggregates = []
    for (scenario_id, mode), attempts in groups.items():
        scored = [report for report in attempts if not report["infrastructureError"]]
        timed = [
            report for report in scored
            if report["modelMs"] is not None and (pairs is None or (scenario_id, report["attempt"]) in complete)
        ]
        tokens = [
            report["tokens"] for report in timed
            if report["tokens"] is not None and (pairs is None or (scenario_id, report["attempt"]) in token_pairs)
        ]
        metrics = {}
        for key in ("seconds", "modelMs", "toolMs", "lspStartupMs", "gradingMs"):
            values = [report[key] for report in timed if report[key] is not None]
            metrics[key] = statistics.median(values) if values else None
        elapsed = [report["seconds"] for report in timed]
        aggregates.append({
            "id": scenario_id,
            "mode": mode,
            "attempts": len(attempts),
            "scored": len(scored),
            "patchPasses": sum(report["gradingPass"] for report in scored),
            "taskPasses": sum(report["pass"] for report in scored),
            "infrastructureErrors": len(attempts) - len(scored),
            "timedSamples": len(timed),
            "tokenSamples": len(tokens),
            "median": {**metrics, "tokens": statistics.median(tokens) if tokens else None},
            "secondsRange": [min(elapsed), max(elapsed)] if elapsed else None,
        })
    return aggregates


def schedule(selected: list[dict], args):
    for attempt in range(1, args.repeat + 1):
        for index, scenario in enumerate(selected):
            if args.compare_lsp:
                start_with_lsp = (attempt + index) % 2 == 0
                yield scenario, attempt, start_with_lsp
                yield scenario, attempt, not start_with_lsp
            else:
                yield scenario, attempt, args.lsp


def run_benchmark(suite, selected, label, args) -> int:
    config = load_config(args.config)
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S-%f")
    out = (args.out or (ROOT / ".data" / "bench" / stamp)).resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any((out / name).exists() for name in ("summary.json", "specs", "runs")):
        raise ValueError(f"benchmark output already exists: {out}")
    image = build_image(args.image)

    meta = {
        "version": re.search(
            r'^version = "([^"]+)"', (CORE / "Cargo.toml").read_text(), re.M
        ).group(1),
        "commit": git("rev-parse", "--short", "HEAD"),
        "dirty": bool(git("status", "--porcelain")),
        "model": config["model"],
        "suite": label,
        "image": image,
        "lsp": None if args.compare_lsp else args.lsp,
        "lspPolicy": "paired text and operation-scoped" if args.compare_lsp else "operation-scoped" if args.lsp else "off",
        "repeat": args.repeat,
        "maxSteps": args.max_steps,
        "timeout": args.timeout,
        "started": stamp,
    }
    if label == real_suite.PACKAGE:
        meta["fixtureSha256"] = real_suite.SHA256
    reports = []
    attempts = list(schedule(selected, args))
    for index, (scenario, attempt, lsp) in enumerate(attempts, 1):
        mode = "lsp" if lsp else "text"
        run_out = out
        if args.repeat > 1 or args.compare_lsp:
            run_out = out / "runs" / scenario["id"] / str(attempt) / mode
        print(f"[{index}/{len(attempts)}] {scenario['id']} {mode} #{attempt} ...", flush=True)
        with tempfile.TemporaryDirectory(prefix="oaklet-bench-") as directory:
            report = run_scenario(scenario, suite, config, run_out, args, image, Path(directory), lsp=lsp)
        report.update(attempt=attempt, mode=mode, runDir=run_out.relative_to(out).as_posix())
        status = "infra error" if report["infrastructureError"] else "pass" if report["pass"] else "FAIL"
        tokens = f"{report['tokens']} tokens" if report["tokens"] is not None else "tokens unavailable"
        print(f"    {status} {report['seconds']}s {tokens} {report['toolCalls']} calls", flush=True)
        reports.append(report)
    write_report(out, meta, reports)
    if any(report["infrastructureError"] for report in reports):
        return 2
    return 0 if all(report["pass"] for report in reports) else 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scenario", action="append", default=[], help="scenario id; repeatable")
    parser.add_argument("--all", action="store_true", help="run every scenario (default)")
    parser.add_argument("--config", type=Path, default=platform_config())
    parser.add_argument("--out", type=Path)
    parser.add_argument("--max-steps", type=int, default=40)
    parser.add_argument("--timeout", type=int, default=900, help="seconds per agent run")
    parser.add_argument("--no-offline", action="store_true", help="allow Cargo network access during --self-check")
    suites = parser.add_mutually_exclusive_group()
    suites.add_argument("--suite", type=Path, help="trusted private suite directory containing scenarios.py")
    suites.add_argument("--regression", action="store_true", help="use the bundled small fixtures")
    parser.add_argument("--image", help="reuse a local benchmark image built for this checkout")
    parser.add_argument("--keep", action="store_true", help="keep each scenario workspace")
    parser.add_argument("--repeat", type=int, default=1, help="number of fresh runs per scenario and mode")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--lsp", action="store_true", help="give supported tasks an operation-specific semantic tool")
    modes.add_argument("--compare-lsp", action="store_true", help="run paired text and LSP attempts in alternating order")
    parser.add_argument("--list", action="store_true")
    parser.add_argument("--self-check", action="store_true", help="verify fixture and checks only")
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("--repeat must be at least 1")
    if args.no_offline and not args.self_check:
        parser.error("--no-offline requires --self-check; benchmark containers run offline")

    try:
        with tempfile.TemporaryDirectory(prefix="oaklet-bench-suite-") as directory:
            real_path = Path(directory) / real_suite.PACKAGE
            legacy_ids = {scenario["id"] for scenario in regression_suite.SCENARIOS}
            if args.suite:
                suite, label = load_suite(args.suite), "private"
            elif args.regression or (args.scenario and legacy_ids.issuperset(args.scenario)):
                suite, label = regression_suite, "regression"
            else:
                suite, label = real_suite.suite_at(real_path), real_suite.PACKAGE
            if args.list:
                for scenario in suite.SCENARIOS:
                    print(f"{scenario['id']:29} {scenario['op']:16} {scenario['trap']}")
                return 0

            selected = suite.SCENARIOS
            if args.scenario:
                try:
                    selected = [suite.by_id(name) for name in dict.fromkeys(args.scenario)]
                except KeyError as error:
                    parser.error(f"unknown scenario for {label}: {error.args[0]}")
            if label == real_suite.PACKAGE:
                real_suite.prepare_fixture(real_path, ROOT / ".data" / "bench" / "fixtures")
                snapshot(real_path)
            if args.self_check:
                return self_check(suite, not args.no_offline)
            return run_benchmark(suite, selected, label, args)
    except (InfrastructureError, OSError, ValueError, subprocess.TimeoutExpired) as error:
        print(f"benchmark infrastructure: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
