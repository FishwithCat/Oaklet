import http.server
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import uuid
from pathlib import Path

import run
import scenarios


class CandidateTests(unittest.TestCase):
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
            changes = run.candidate_changes(before, run.snapshot(work), work, fixture)

            run.prepare_grading(scenario, scenarios, fixture, work, grading, changes)
            self.assertFalse((work / "wire/tests/hidden_compat.rs").exists())
            self.assertTrue((grading / "wire/tests/hidden_compat.rs").is_file())
            self.assertEqual((grading / public).read_text(), original)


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
                self.assertIn("code_rename", available)
                replies = [message["content"] for message in body["messages"] if message["role"] == "tool"]
                self.assertFalse(any(marker in reply for reply in replies))
                if not replies:
                    return "run_command", {"command": "sh", "arguments": [
                        "-c", 'test -z "$OAKLET_BENCH_API_KEY" && test ! -e "$1" && printf isolated',
                        "check", str(secret),
                    ]}
                self.assertIn("isolated", replies[0])
                position = {"path": "core/src/ticket.rs", "line": 2, "column": 12}
                if len(replies) == 1:
                    return "code_references", position
                if seen[-1] == "code_references":
                    if "api/" in replies[-1] and "cli/" in replies[-1]:
                        return "code_rename", {**position, "new_name": "Case"}
                    time.sleep(0.3)
                    return "code_references", position
                if seen[-1] == "code_rename":
                    self.assertIn("edit(s)", replies[-1])
                    return "run_command", {"command": "cargo", "arguments": ["test", "--workspace", "--offline", "--quiet"]}
                self.assertIn("test result: ok", replies[-1])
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
                        payload = json.dumps({"choices": [{"message": message}]}).encode()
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
                    config = root / "config.json"
                    config.write_text(json.dumps({"baseUrl": f"http://127.0.0.1:{server.server_port}",
                                                  "apiKey": "test-key", "model": "scripted"}))
                    env = {key: value for key, value in os.environ.items() if not key.startswith("OAKLET_BENCH_")}
                    image = os.environ.get("OAKLET_BENCH_TEST_IMAGE")
                    out = root / "out"
                    result = subprocess.run(
                        [sys.executable, str(run.BENCH / "run.py"), "--lsp", "--scenario", "wide-rename",
                         "--config", str(config), "--out", str(out), "--max-steps", "30",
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
            self.assertNotIn(marker, (out / "results/wide-rename.json").read_text())


if __name__ == "__main__":
    unittest.main()
