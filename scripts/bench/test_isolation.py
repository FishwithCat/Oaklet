import http.server
import io
import json
import os
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest
import uuid
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
from urllib.error import URLError

import probe
import real_suite
import run
import scenarios


class ProbeTests(unittest.TestCase):
    def test_every_model_turn_uses_the_worker_tools_without_forcing_edits(self):
        common = ["read_file", "explore_context", "code_extract_function", "apply_patch", "run_command"]
        for lsp in (False, True):
            with self.subTest(lsp=lsp):
                names = common + (["code_rename", "code_action"] if lsp else [])
                schemas = [{"function": {"name": name}} for name in names]
                ready = {"system": "Production guidance", "tools": schemas, "lspEnabled": lsp}
                edit = "code_rename" if lsp else "apply_patch"
                calls = ["explore_context", "read_file", edit, "read_file"]
                tool_replies = [
                    {"ok": True, "output": name, "changed": name == edit,
                     "lspQueries": int(lsp and name == "explore_context")}
                    for name in calls
                ]
                worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(b"".join(
                    probe.FRAME + json.dumps(frame).encode() + b"\n" for frame in [ready, *tool_replies]
                )))

                def reply(spec, key, body):
                    self.assertEqual(body["tools"], schemas)
                    self.assertNotIn("tool_choice", body)
                    self.assertEqual(body["messages"][0]["content"], ready["system"])
                    replies = [message for message in body["messages"] if message["role"] == "tool"]
                    index = len(replies)
                    self.assertEqual([message["content"] for message in replies], calls[:index])
                    reasoning = [message["reasoning_content"] for message in body["messages"]
                                 if message["role"] == "assistant"]
                    self.assertEqual(reasoning, ["replay this reasoning"] * index)
                    if index == len(calls):
                        return {"choices": [{"message": {"content": "Done."}}]}
                    name = calls[index]
                    return {"choices": [{"message": {"tool_calls": [
                        {"id": str(index), "function": {"name": name, "arguments": "{}"}}
                    ], "reasoning_content": "replay this reasoning"}}]}

                with patch.object(probe, "post_turn", side_effect=reply):
                    result = probe.converse(
                        {"model": "scripted", "prompt": "", "maxSteps": 5, "lsp": lsp}, "", worker
                    )
                requests = [json.loads(line) for line in worker.stdin.getvalue().splitlines()]
                self.assertEqual([request["name"] for request in requests], calls)
                self.assertEqual(result["availableTools"], names)
                self.assertEqual(result["steps"][0]["lspQueries"], int(lsp))
                self.assertEqual(result["final"], "Done.")
                self.assertNotIn("replay this reasoning", json.dumps(result))

    def test_rejects_an_old_worker_image_or_disabled_lsp(self):
        for ready in ({"system": "", "tools": []}, {"system": "", "tools": [], "lspEnabled": False}):
            with self.subTest(ready=ready):
                worker = SimpleNamespace(stdout=io.BytesIO(probe.FRAME + json.dumps(ready).encode() + b"\n"))
                with self.assertRaisesRegex(ValueError, "rebuild the image"):
                    probe.converse({"lsp": True}, "", worker)

    def test_last_budgeted_turn_still_dispatches_tools(self):
        ready = {"system": "", "tools": [{"function": {"name": "read_file"}}], "lspEnabled": False}
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
            + probe.FRAME + b'{"ok":true,"output":"source","changed":false}\n'
        ))
        reply = {"choices": [{"message": {"tool_calls": [
            {"id": "1", "function": {"name": "read_file", "arguments": "{}"}}
        ]}}]}
        with patch.object(probe, "model_turn", return_value=reply) as model:
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 1, "lsp": False}, "", worker)
        self.assertEqual(model.call_args.args[3], ready["tools"])
        self.assertTrue(result["steps"][0]["dispatched"])
        self.assertTrue(result["stepLimitReached"])

    def test_model_request_timing_excludes_worker_calls(self):
        ready = probe.FRAME + b'{"system":"","tools":[{"function":{"name":"read_file"}}],"lspEnabled":false}\n'
        worker = SimpleNamespace(stdout=io.BytesIO(ready))
        clock = iter([0, 0, 1, 1, 4, 4, 6, 6])
        responses = [
            {"choices": [{"message": {"tool_calls": [
                {"id": "read", "function": {"name": "read_file", "arguments": "{}"}}
            ]}}]},
            {"choices": [{"message": {"content": "Read."}}]},
        ]
        with (
            patch.object(probe.time, "monotonic", side_effect=clock),
            patch.object(probe, "model_turn", side_effect=responses),
            patch.object(probe, "execute", return_value=(True, "source", False)),
        ):
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 2, "lsp": False}, "", worker)
        self.assertEqual([request["ms"] for request in result["modelRequests"]], [1000, 2000])
        self.assertEqual(result["steps"][0]["ms"], 3000)
        self.assertEqual(result["durationMs"], 6000)

    def test_raw_markup_on_the_last_turn_is_not_a_final_reply(self):
        ready = {"system": "", "tools": [], "lspEnabled": False}
        worker = SimpleNamespace(stdout=io.BytesIO(probe.FRAME + json.dumps(ready).encode() + b"\n"))
        reply = {"choices": [{"message": {"content": "<｜｜DSML｜｜ calls>"}}]}
        with patch.object(probe, "model_turn", return_value=reply):
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 1,
                                     "lsp": False}, "", worker)
        self.assertEqual(result["final"], "")
        self.assertTrue(result["invalidFinalReply"])


class CandidateTests(unittest.TestCase):
    def test_rename_preserves_partial_trace_and_leaves_documentation_work_before_cargo(self):
        suite = real_suite.suite_at(scenarios.FIXTURES["lab"]["path"])
        scenario = suite.by_id("regex-rename-unicode-range")
        names = ("code_rename", "read_file", "apply_patch", "run_command")
        ready = {"system": "", "lspEnabled": True,
                 "tools": [{"function": {"name": name}} for name in names]}
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
            + probe.FRAME + b'{"ok":true,"output":"renamed","changed":true}\n'
        ))
        responses = [
            {"choices": [{"message": {"tool_calls": [
                {"id": "rename", "function": {"name": "code_rename", "arguments": "{}"}},
            ]}}], "usage": {"prompt_tokens": 10, "completion_tokens": 5}},
            URLError(ssl.SSLEOFError(8, "unexpected EOF")),
        ]

        def run_probe(command, **_kwargs):
            spec = json.loads(Path(command[-1]).read_text())
            self.assertTrue(spec["lsp"])
            self.assertNotIn("verificationArgs", spec)
            result = probe.converse(spec, "", worker)
            Path(spec["out"]).write_text(json.dumps(result))
            return SimpleNamespace(returncode=0, stdout="", stderr="")

        with (
            tempfile.TemporaryDirectory() as directory,
            patch.object(run, "container", return_value=nullcontext("worker")),
            patch.object(run.subprocess, "run", side_effect=run_probe),
            patch.object(probe, "post_turn", side_effect=responses) as post,
            patch.object(run, "grade") as grade,
        ):
            out = Path(directory) / "out"
            result = run.run_scenario(
                scenario, suite, {"api_key": "", "base_url": "", "model": "scripted"}, out,
                SimpleNamespace(max_steps=5, timeout=900), "test-image", Path(directory) / "work", lsp=True,
            )
            trace_path = out / "results" / f"{scenario['id']}.json"
            trace = json.loads(trace_path.read_text())
        grade.assert_not_called()
        self.assertIn("unexpected EOF", result["infrastructureError"])
        self.assertIsNone(result["agentError"])
        self.assertEqual(result["transportError"]["type"], "SSLEOFError")
        self.assertEqual(result["modelTurns"], 2)
        self.assertEqual(result["tokens"], 15)
        self.assertEqual(result["toolUsage"]["code_rename"], {"calls": 1, "dispatched": 1, "ok": 1, "edits": 1})
        self.assertEqual(result["modelMs"], sum(request["ms"] for request in trace["modelRequests"]))
        self.assertEqual(len(trace["steps"]), 1)
        self.assertEqual(trace["modelRequests"][1]["transportError"], result["transportError"])
        self.assertEqual([tool["function"]["name"] for tool in post.call_args.args[2]["tools"]], list(names))
        self.assertEqual([json.loads(line)["name"] for line in worker.stdin.getvalue().splitlines()], ["code_rename"])

    def test_tool_usage_distinguishes_dispatch_from_an_applied_edit(self):
        tool = "code_extract_function"
        rejected = {"tool": tool, "dispatched": False, "ok": False, "changed": False}
        failed = {**rejected, "dispatched": True}
        unchanged = {**failed, "ok": True}
        applied = {**unchanged, "changed": True}
        self.assertEqual(run.tool_usage([]), {})
        self.assertEqual(run.tool_usage([rejected, failed, unchanged, applied]), {
            tool: {"calls": 4, "dispatched": 3, "ok": 2, "edits": 1},
        })

    def test_copies_source_edits_and_rejects_build_changes_and_links(self):
        fixture = scenarios.FIXTURES["lab"]
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory) / "candidate"
            run.copy_fixture(fixture["path"], work)
            before = run.snapshot(work)

            (work / "src/ticket.rs").write_text("pub struct Ticket;\n")
            (work / "Cargo.lock").write_text("# Generated locally\n")
            changes = run.candidate_changes(before, run.snapshot(work), work, fixture)
            self.assertEqual(changes, ["src/ticket.rs"])
            grading = Path(directory) / "grading"
            run.copy_fixture(fixture["path"], grading)
            run.apply_changes(work, grading, changes)
            self.assertEqual((grading / "src/ticket.rs").read_text(), "pub struct Ticket;\n")

            manifest = work / "Cargo.toml"
            manifest.write_text(manifest.read_text() + "\nautotests = false\n")
            with self.assertRaisesRegex(ValueError, "outside fixture Rust source"):
                run.candidate_changes(before, run.snapshot(work), work, fixture)
            link = work / "src/linked.rs"
            link.symlink_to(fixture["path"] / "Cargo.toml")
            with self.assertRaisesRegex(ValueError, "unsupported workspace entry"):
                run.snapshot(work)

    def test_real_scenario_rejects_changes_outside_its_source_paths(self):
        fixture = scenarios.FIXTURES["lab"]
        before = {"Cargo.toml": "manifest", "src/lib.rs": "original"}
        after = {**before, "src/lib.rs": "changed"}
        with self.assertRaisesRegex(ValueError, "change outside scenario source paths"):
            run.candidate_changes(before, after, fixture["path"], fixture, ["src/api.rs"])

    def test_hidden_tests_are_added_only_to_the_grading_copy(self):
        scenario = scenarios.by_id("hard-wire-compat")
        fixture = scenarios.fixture_of(scenario)
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory) / "answer"
            grading = Path(directory) / "grade"
            run.copy_fixture(fixture["path"], work)
            before = run.snapshot(work)
            public = "wire/tests/behavior.rs"
            original = (work / public).read_text()
            (work / public).write_text(original + "\n#[test]\nfn candidate_test() {}\n")
            local = "wire/tests/compat.rs"
            (work / local).write_text("#[test]\nfn temporary_compatibility_test() {}\n")
            changes = run.candidate_changes(before, run.snapshot(work), work, fixture)
            self.assertEqual(changes, [public])

            run.prepare_grading(scenario, scenarios, fixture, work, grading, changes)
            self.assertFalse((work / "wire/tests/hidden_compat.rs").exists())
            self.assertTrue((grading / "wire/tests/hidden_compat.rs").is_file())
            self.assertFalse((grading / local).exists())
            self.assertEqual((grading / public).read_text(), original)


class RepeatTests(unittest.TestCase):
    def test_paired_runs_preserve_artifacts_and_separate_patch_and_task_passes(self):
        scenario = scenarios.by_id("wide-rename")
        with tempfile.TemporaryDirectory() as directory:
            args = SimpleNamespace(
                config=None, image="test-image", out=Path(directory), lsp=False,
                compare_lsp=True, repeat=3, max_steps=40, timeout=900,
            )
            modes = []

            def run_attempt(scenario, suite, config, out, args, image, stage, *, lsp):
                modes.append(lsp)
                out.mkdir(parents=True)
                (out / "trace.json").write_text("{}")
                infrastructure_error = "TLS EOF" if len(modes) == 1 else None
                tokens = None if len(modes) in (1, 3) else len(modes)
                return {
                    "id": scenario["id"], "trap": scenario["trap"], "gradingPass": infrastructure_error is None,
                    "pass": lsp, "cargoOk": True, "stepLimitReached": not lsp, "maxSteps": 40,
                    "infrastructureError": infrastructure_error, "agentError": None, "checkFailures": [],
                    "toolUsage": {}, "lspQueries": 0, "transportError": None,
                    "cargoTail": "", "changed": ["core/src/ticket.rs"], "final": "",
                    "seconds": float(len(modes)), "tokens": tokens, "toolCalls": 1,
                    "modelTurns": 1, "modelMs": 1, "toolMs": 2, "lspStartupMs": 0, "gradingMs": 3,
                }

            with (
                patch.object(run, "load_config", return_value={"model": "scripted"}),
                patch.object(run, "build_image", return_value="test-image"),
                patch.object(run, "run_scenario", side_effect=run_attempt),
                patch("sys.stdout", new_callable=io.StringIO),
            ):
                self.assertEqual(run.run_benchmark(scenarios, [scenario], "regression", args), 2)
            self.assertEqual(modes, [False, True, True, False, False, True])
            report = json.loads((args.out / "summary.json").read_text())
            paths = {item["runDir"] for item in report["scenarios"]}
            self.assertEqual(len(paths), 6)
            self.assertTrue(all((args.out / path / "trace.json").is_file() for path in paths))
            self.assertEqual([pair["complete"] for pair in report["pairs"]], [False, True, True])
            self.assertEqual([pair["tokensComparable"] for pair in report["pairs"]], [False, False, True])
            text, lsp = report["aggregates"]
            self.assertEqual((text["patchPasses"], text["taskPasses"]), (2, 0))
            self.assertEqual((lsp["patchPasses"], lsp["taskPasses"]), (3, 3))
            self.assertEqual(text["secondsRange"], [4.0, 5.0])
            self.assertEqual(lsp["secondsRange"], [3.0, 6.0])
            self.assertEqual(text["median"]["seconds"], 4.5)
            self.assertEqual((text["median"]["tokens"], lsp["median"]["tokens"]), (5, 6))
            markdown = (args.out / "summary.md").read_text()
            self.assertIn("Complete pairs for timing and phase metrics: 2/3", markdown)
            self.assertIn("| wide-rename | 1 | infrastructure error | scored |", markdown)


@unittest.skipUnless(os.environ.get("OAKLET_BENCH_TEST_DOCKER"), "requires a local Docker daemon")
class IsolationTest(unittest.TestCase):
    def test_shell_cannot_read_host_file_and_lsp_can_rename_across_crates(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            secret = root / "grader-only.txt"
            marker = uuid.uuid4().hex
            secret.write_text(marker)
            seen = []
            errors = []
            initial_tools = set()

            def next_call(body):
                available = {tool["function"]["name"] for tool in body["tools"]}
                replies = [message["content"] for message in body["messages"] if message["role"] == "tool"]
                self.assertFalse(any(marker in reply for reply in replies))
                self.assertNotIn("tool_choice", body)
                if not replies:
                    self.assertTrue({"code_rename", "code_action", "code_extract_function", "read_file",
                                     "explore_context", "apply_patch", "run_command"} <= available)
                    initial_tools.update(available)
                    return "code_rename", {"path": "core/src/ticket.rs", "symbol": "Ticket", "new_name": "Case"}
                self.assertEqual(available, initial_tools)
                if len(replies) == 1:
                    self.assertIn("edit(s)", replies[-1])
                    return "run_command", {"command": "cargo", "arguments": ["test", "--workspace"]}
                if len(replies) == 2:
                    self.assertIn("test result: ok", replies[-1])
                    return "run_command", {"command": "sh", "arguments": [
                        "-c", 'test -z "$OAKLET_BENCH_API_KEY" && test ! -e "$1" && printf isolated',
                        "check", str(secret),
                    ]}
                self.assertIn("isolated", replies[-1])
                return None

            class Model(http.server.BaseHTTPRequestHandler):
                def do_POST(self):
                    try:
                        if self.headers.get("Authorization") != "Bearer test-key":
                            raise AssertionError("host did not attach the test API key")
                        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                        call = next_call(body)
                        message = {"content": "Renamed and verified."}
                        if call:
                            name, args = call
                            seen.append(name)
                            message["tool_calls"] = [{"id": str(len(seen)), "type": "function",
                                                      "function": {"name": name, "arguments": json.dumps(args)}}]
                        payload = json.dumps({"choices": [{"message": message}],
                                              "usage": {"prompt_tokens": 3, "completion_tokens": 1}}).encode()
                        self.send_response(200)
                        self.send_header("Content-Type", "application/json")
                        self.send_header("Content-Length", str(len(payload)))
                        self.end_headers()
                        self.wfile.write(payload)
                    except (AssertionError, KeyError, ValueError) as error:
                        errors.append(str(error))
                        self.send_error(400)

                def log_message(self, *_):
                    pass

            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
                thread = threading.Thread(target=server.serve_forever, daemon=True)
                thread.start()
                try:
                    env = {**os.environ, "OAKLET_BENCH_BASE_URL": f"http://127.0.0.1:{server.server_port}",
                           "OAKLET_BENCH_API_KEY": "test-key", "OAKLET_BENCH_MODEL": "scripted"}
                    image = os.environ.get("OAKLET_BENCH_TEST_IMAGE")
                    out = root / "out"
                    result = subprocess.run(
                        [sys.executable, str(run.BENCH / "run.py"), "--lsp", "--scenario", "wide-rename",
                         "--config", str(root / "missing-config.json"), "--out", str(out), "--max-steps", "30",
                         *(["--image", image] if image else [])],
                        capture_output=True, text=True, env=env, timeout=1800,
                    )
                finally:
                    server.shutdown()
                    thread.join()

            summary = out / "summary.md"
            details = summary.read_text() if summary.exists() else ""
            self.assertEqual(result.returncode, 0, f"{errors}\n{result.stdout}\n{result.stderr}\n{details}")
            self.assertIn("code_rename", seen)
            trace = (out / "results/wide-rename.json").read_text()
            self.assertNotIn(marker, trace)
            self.assertNotIn("test-key", trace)
            result = json.loads(trace)
            self.assertEqual(result["modelTurns"], len(seen) + 1)
            self.assertEqual(result["usage"]["total"], 4 * result["modelTurns"])
            self.assertEqual([step["tool"] for step in result["steps"]], seen)
            self.assertTrue(all(step["ok"] for step in result["steps"]))


if __name__ == "__main__":
    unittest.main()
