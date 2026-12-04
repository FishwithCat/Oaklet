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
    def test_scopes_the_initial_read_and_edit_of_supported_tasks(self):
        schemas = [{"function": {"name": name}} for name in ("read_file", "grep", "code_rename")]
        for focus, expected in (("code_rename", ["read_file", "code_rename"]), (None, ["read_file", "grep", "code_rename"])):
            worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
                probe.FRAME + json.dumps({"system": "", "tools": schemas, "semanticTool": focus}).encode() + b"\n"
                + probe.FRAME + b'{"ok":true,"output":"location"}\n'
                + probe.FRAME + b'{"ok":true,"output":"renamed"}\n'
            ))
            call = {"id": "1", "function": {"name": "read_file", "arguments": '{"path":"src/lib.rs"}'}}
            rename = {"id": "2", "function": {"name": "code_rename", "arguments": "{}"}}
            responses = [
                {"choices": [{"message": {"tool_calls": [call]}}]},
                {"choices": [{"message": {"tool_calls": [rename]}}]},
                {"choices": [{"message": {"content": "Done"}}]},
            ]
            with patch.object(probe, "model_turn", side_effect=responses) as model:
                probe.converse({"model": "scripted", "prompt": "", "maxSteps": 4, "semanticTool": focus}, "", worker)
            first, second, third = (call.args[3] for call in model.call_args_list)
            self.assertEqual([item["function"]["name"] for item in first], expected)
            self.assertEqual([item["function"]["name"] for item in second], [focus] if focus else expected)
            self.assertEqual(third, schemas)

    def test_forced_rename_retries_without_choice_on_rejection(self):
        bodies = []

        def post(spec, key, body):
            bodies.append(dict(body))
            if len(bodies) == 1:
                raise probe.HTTPError("", 422, "unsupported tool choice", {}, io.BytesIO())
            return {"choices": []}

        tools = [{"function": {"name": "code_rename"}}]
        with patch.object(probe, "post_turn", side_effect=post):
            trace = {}
            probe.model_turn({"model": "scripted"}, "", [], tools, trace)
        self.assertEqual(trace, {"forcedTool": "code_rename", "forcedToolFallbackStatus": 422})
        self.assertEqual(bodies[0].pop("tool_choice"), {"type": "function", "function": {"name": "code_rename"}})
        self.assertEqual(bodies[0], bodies[1])

    def test_scoped_run_rejects_an_old_worker_image(self):
        ready = {"system": "", "tools": [{"function": {"name": "code_rename"}}]}
        worker = SimpleNamespace(stdout=io.BytesIO(probe.FRAME + json.dumps(ready).encode() + b"\n"))
        with self.assertRaisesRegex(ValueError, "rebuild without --image"):
            probe.converse({"semanticTool": "code_rename"}, "", worker)

    def test_symbol_lookup_keeps_the_next_turn_focused_on_rename(self):
        names = ("read_file", "code_rename", "explore_context", "run_command")
        ready = {"system": "", "semanticTool": "code_rename",
                 "tools": [{"function": {"name": name}} for name in names]}
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
            + probe.FRAME + b'{"ok":true,"output":"source"}\n'
            + probe.FRAME + b'{"ok":true,"output":"Node [struct] src/lib.rs:2:12"}\n'
            + probe.FRAME + b'{"ok":true,"output":"renamed","changed":true}\n'
            + probe.FRAME + b'{"ok":true,"output":"tests passed"}\n'
        ))
        responses = [{"choices": [{"message": {"tool_calls": [
            {"id": name, "function": {"name": name, "arguments": "{}"}}
        ]}}]} for name in ("read_file", "explore_context", "code_rename")]
        responses.append({"choices": [{"message": {"content": "Done"}}]})
        spec = {"model": "scripted", "prompt": "", "maxSteps": 5, "semanticTool": "code_rename",
                "verificationArgs": ["test"]}
        with patch.object(probe, "model_turn", side_effect=responses) as model:
            result = probe.converse(spec, "", worker)
        offered = [{tool["function"]["name"] for tool in call.args[3]} for call in model.call_args_list]
        self.assertEqual(offered, [set(names) - {"run_command"}, {"code_rename", "explore_context"},
                                   {"code_rename"}, set(names)])
        self.assertEqual([step["tool"] for step in result["steps"]],
                         ["read_file", "explore_context", "code_rename", "run_command"])
        self.assertEqual(result["steps"][-1]["source"], "verification")
        self.assertTrue(all(step["ok"] for step in result["steps"]))

    def test_located_rename_gets_only_one_retry_after_unavailable_calls(self):
        names = ("explore_context", "read_file", "code_rename", "glob")
        ready = {"system": "", "semanticTool": "code_rename",
                 "tools": [{"function": {"name": name}} for name in names]}
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
            + probe.FRAME + b'{"ok":true,"output":"Node src/lib.rs:2:12"}\n'
        ))
        responses = [{"choices": [{"message": {"tool_calls": [
            {"id": name, "function": {"name": name, "arguments": "{}"}} for name in batch
        ]}}]} for batch in (["explore_context"], ["list_dir", "glob"], ["read_file"])]
        responses.append({"choices": [{"message": {"content": "Done"}}]})
        with patch.object(probe, "model_turn", side_effect=responses) as model:
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 4, "semanticTool": "code_rename"}, "", worker)
        offered = [{tool["function"]["name"] for tool in call.args[3]} for call in model.call_args_list]
        self.assertEqual(offered[1:], [{"code_rename"}, {"code_rename"}, set(names)])
        self.assertEqual([step["ok"] for step in result["steps"]], [True, False, False, False])

    def test_focused_turn_rejects_unadvertised_calls_without_dispatching_them(self):
        names = ("read_file", "code_rename", "run_command", "grep")
        ready = {
            "system": "General workspace guidance",
            "tools": [{"function": {"name": name}} for name in names],
            "semanticTool": "code_rename",
        }
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
            + probe.FRAME + b'{"ok":true,"output":"read"}\n'
            + probe.FRAME + b'{"ok":true,"output":"renamed","changed":true}\n'
            + probe.FRAME + b'{"ok":true,"output":"tests passed"}\n'
        ))
        batches = iter(enumerate([["run_command", "read_file", "grep"], ["code_rename"], ["run_command"], []]))

        def turn(spec, key, messages, tools, request):
            index, batch = next(batches)
            if batch == ["code_rename"]:
                self.assertIn("Use code_rename for the requested edit", messages[0]["content"])
                self.assertEqual({item["function"]["name"] for item in tools}, {"code_rename"})
                self.assertIn("unavailable this turn", messages[-1]["content"])
            if batch == ["run_command"]:
                self.assertEqual({item["function"]["name"] for item in tools}, {"run_command"})
                self.assertIn("Run the requested test in the foreground", messages[0]["content"])
            if not batch:
                self.assertEqual(tools, [])
                self.assertIn("reserved final turn", messages[0]["content"])
                self.assertEqual(messages[-1]["content"], "tests passed")
            return {"choices": [{"message": {"content": "Done", "tool_calls": [
                {"id": f"{index}-{name}", "function": {"name": name, "arguments": "{}"}} for name in batch
            ]}}]}

        with patch.object(probe, "model_turn", side_effect=turn):
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 4,
                "semanticTool": "code_rename", "reserveFinalTurn": True}, "", worker)
        dispatched = [json.loads(line) for line in worker.stdin.getvalue().splitlines()]
        self.assertEqual([call["name"] for call in dispatched], ["read_file", "code_rename", "run_command"])
        self.assertTrue(all("verification" not in call for call in dispatched))
        self.assertEqual([step["ok"] for step in result["steps"]], [False, True, False, True, True])
        self.assertFalse(result["stepLimitReached"])

    def test_reserved_final_turn_does_not_dispatch_tool_calls(self):
        ready = {"system": "", "tools": [{"function": {"name": "run_command"}}]}
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
        ))
        reply = {"choices": [{"message": {"tool_calls": [
            {"id": "1", "function": {"name": "run_command", "arguments": "{}"}}
        ]}}]}
        with patch.object(probe, "model_turn", return_value=reply) as model:
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 1, "reserveFinalTurn": True}, "", worker)
        self.assertEqual(model.call_args.args[3], [])
        self.assertEqual(worker.stdin.getvalue(), b"")
        self.assertTrue(result["stepLimitReached"])

    def test_bench_runs_the_explicit_check_without_model_turn_and_retries_raw_final_markup(self):
        names = ("read_file", "code_rename", "run_command")
        ready = {"system": "", "semanticTool": "code_rename",
                 "tools": [{"function": {"name": name}} for name in names]}
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
            + probe.FRAME + b'{"ok":true,"output":"' + b"x" * 700 + b' last_file.rs","changed":true}\n'
            + probe.FRAME + b'{"ok":true,"output":"' + b"x" * 700 + b' tests passed"}\n'
        ))
        rename = {"id": "1", "function": {"name": "code_rename", "arguments": "{}"}}
        responses = [
            {"choices": [{"message": {"tool_calls": [rename], "reasoning_content": "reasoning to replay"}}],
             "usage": {"prompt_tokens": 7, "completion_tokens": 2}},
            {"choices": [{"message": {"content": "<｜｜DSML｜｜ calls>"}}]},
            {"choices": [{"message": {"content": "Renamed and tested."}}],
             "usage": {"prompt_tokens": 4, "completion_tokens": 1}},
        ]
        spec = {"model": "scripted", "prompt": "", "maxSteps": 3, "semanticTool": "code_rename",
                "reserveFinalTurn": True, "verificationArgs": ["test", "--workspace"]}
        with patch.object(probe, "model_turn", side_effect=responses) as model:
            result = probe.converse(spec, "", worker)
        self.assertEqual([entry.args[3] for entry in model.call_args_list][1:], [[], []])
        for request in model.call_args_list[1:]:
            messages = request.args[2]
            self.assertEqual([message["role"] for message in messages], ["system", "user"])
            self.assertIn("run_command", messages[1]["content"])
            self.assertIn("tests passed", messages[1]["content"])
            self.assertIn("last_file.rs", messages[1]["content"])
            self.assertNotIn("reasoning to replay", json.dumps(messages))
        self.assertEqual(result["final"], "Renamed and tested.")
        self.assertNotIn("reasoning to replay", json.dumps(result))
        self.assertFalse(result["invalidFinalReply"])
        self.assertFalse(result["stepLimitReached"])
        requests = result["modelRequests"]
        self.assertEqual([request["turn"] for request in requests], [1, 2, 3])
        self.assertEqual([request["toolCount"] for request in requests], [2, 0, 0])
        self.assertEqual([request["promptTokens"] for request in requests], [7, 0, 4])
        self.assertEqual([request["usageReported"] for request in requests], [True, False, True])
        self.assertEqual([request["completionTokens"] for request in requests], [2, 0, 1])
        self.assertEqual(result["usage"]["total"], 14)
        check = result["steps"][1]
        self.assertEqual((check["source"], check["step"]), ("verification", 0))
        self.assertEqual(json.loads(check["args"]), {"command": "cargo", "arguments": ["test", "--workspace"]})
        self.assertTrue(json.loads(worker.stdin.getvalue().splitlines()[1])["verification"])

    def test_model_request_timing_excludes_worker_calls(self):
        ready = probe.FRAME + b'{"system":"","tools":[{"function":{"name":"read_file"}}]}\n'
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
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 2}, "", worker)
        self.assertEqual([request["ms"] for request in result["modelRequests"]], [1000, 2000])
        self.assertEqual(result["steps"][0]["ms"], 3000)
        self.assertEqual(result["durationMs"], 6000)

    def test_tool_enabled_followup_replays_reasoning_after_automatic_verification(self):
        names = ("code_rename", "run_command")
        ready = {"system": "", "semanticTool": "code_rename",
                 "tools": [{"function": {"name": name}} for name in names]}
        worker = SimpleNamespace(stdin=io.BytesIO(), stdout=io.BytesIO(
            probe.FRAME + json.dumps(ready).encode() + b"\n"
            + probe.FRAME + b'{"ok":true,"output":"renamed","changed":true}\n'
            + probe.FRAME + b'{"ok":true,"output":"tests passed"}\n'
        ))
        rename = {"id": "1", "function": {"name": "code_rename", "arguments": "{}"}}
        responses = [
            {"choices": [{"message": {"tool_calls": [rename], "reasoning_content": "reasoning to replay"}}]},
            {"choices": [{"message": {"content": "Renamed and tested."}}]},
        ]
        spec = {"model": "scripted", "prompt": "", "maxSteps": 3, "semanticTool": "code_rename",
                "verificationArgs": ["test"]}
        with patch.object(probe, "model_turn", side_effect=responses) as model:
            result = probe.converse(spec, "", worker)
        messages, tools = model.call_args.args[2:4]
        self.assertEqual(len(tools), 2)
        self.assertIn("The semantic edit and the requested Cargo check succeeded", messages[0]["content"])
        assistant = [m for m in messages if m["role"] == "assistant"]
        self.assertEqual([m["reasoning_content"] for m in assistant], ["reasoning to replay", ""])
        self.assertNotIn("reasoning to replay", json.dumps(result))

    def test_raw_markup_on_the_last_turn_is_not_a_final_reply(self):
        ready = {"system": "", "tools": []}
        worker = SimpleNamespace(stdout=io.BytesIO(probe.FRAME + json.dumps(ready).encode() + b"\n"))
        reply = {"choices": [{"message": {"content": "<｜｜DSML｜｜ calls>"}}]}
        with patch.object(probe, "model_turn", return_value=reply):
            result = probe.converse({"model": "scripted", "prompt": "", "maxSteps": 1,
                                     "reserveFinalTurn": True}, "", worker)
        self.assertEqual(result["final"], "")
        self.assertTrue(result["invalidFinalReply"])


class CandidateTests(unittest.TestCase):
    def test_rename_preserves_partial_trace_and_leaves_documentation_work_before_cargo(self):
        suite = real_suite.suite_at(scenarios.FIXTURES["lab"]["path"])
        scenario = suite.by_id("regex-rename-unicode-range")
        names = ("code_rename", "read_file", "apply_patch", "run_command")
        ready = {"system": "", "semanticTool": "code_rename",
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
            self.assertIsNone(spec["verificationArgs"])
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
        self.assertEqual(result["semanticOutcome"], "applied")
        self.assertEqual(result["modelMs"], sum(request["ms"] for request in trace["modelRequests"]))
        self.assertEqual(len(trace["steps"]), 1)
        self.assertEqual(trace["modelRequests"][1]["transportError"], result["transportError"])
        self.assertEqual([tool["function"]["name"] for tool in post.call_args.args[2]["tools"]], list(names))
        self.assertEqual([json.loads(line)["name"] for line in worker.stdin.getvalue().splitlines()], ["code_rename"])

    def test_semantic_outcome_distinguishes_dispatch_from_an_applied_edit(self):
        tool = "code_extract_function"
        rejected = {"tool": tool, "dispatched": False, "ok": False, "changed": False}
        failed = {**rejected, "dispatched": True}
        unchanged = {**failed, "ok": True}
        applied = {**unchanged, "changed": True}
        self.assertIsNone(run.semantic_edit_outcome(None, [], True))
        self.assertEqual(run.semantic_edit_outcome(tool, [rejected], True), "not called")
        self.assertEqual(run.semantic_edit_outcome(tool, [failed], True), "fallback")
        self.assertEqual(run.semantic_edit_outcome(tool, [unchanged], False), "no edit")
        self.assertEqual(run.semantic_edit_outcome(tool, [failed, applied], False), "applied")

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
                    "semanticOutcome": "applied" if lsp else None, "transportError": None,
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

            def next_call(body):
                available = {tool["function"]["name"] for tool in body["tools"]}
                replies = [message["content"] for message in body["messages"] if message["role"] == "tool"]
                self.assertFalse(any(marker in reply for reply in replies))
                if not replies:
                    self.assertEqual(available, {"code_rename", "explore_context", "read_file"})
                    return "code_rename", {"path": "core/src/ticket.rs", "symbol": "Ticket", "new_name": "Case"}
                if seen[-1] == "code_rename":
                    self.assertIn("run_command", available)
                    self.assertIn("edit(s)", replies[-2])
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
            self.assertTrue(any(step.get("source") == "verification" and step["ok"] for step in result["steps"]))


if __name__ == "__main__":
    unittest.main()
