"""Exchange model messages on the host and tool calls with the offline worker."""

import json
import os
import subprocess
import sys
import time
from http.client import HTTPException
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

FRAME = b"OAKLET_BENCH "
MAX_FRAME = 8 * 1024 * 1024


def receive(worker):
    # libtest can write a banner before the first frame.
    for _ in range(16):
        line = worker.stdout.readline(MAX_FRAME + 1)
        if not line:
            raise ValueError("benchmark worker closed its output")
        if len(line) > MAX_FRAME or not line.endswith(b"\n"):
            raise ValueError("incomplete or oversized benchmark worker frame")
        if line.startswith(FRAME):
            return json.loads(line[len(FRAME):])
    raise ValueError("benchmark worker did not send a protocol frame")


def send(worker, request):
    worker.stdin.write((json.dumps(request) + "\n").encode("utf-8"))
    worker.stdin.flush()


def execute(worker, name, call_id, args, *, verification=False, timings=None):
    request = {"name": name, "id": call_id, "args": args}
    if verification:
        request["verification"] = True
    send(worker, request)
    answer = receive(worker)
    ok, output = answer["ok"], answer["output"]
    if not isinstance(ok, bool) or not isinstance(output, str):
        raise ValueError("invalid benchmark worker tool result")
    if timings is not None and "lspStartupMs" in answer:
        timings["lspStartupMs"] = answer["lspStartupMs"]
    return ok, output, answer.get("changed") is True


def model_turn(spec, api_key, messages, tools, request):
    body = {"model": spec["model"], "messages": messages, "temperature": 0}
    if tools:
        body["tools"] = tools
    if [tool["function"]["name"] for tool in tools] == ["code_rename"]:
        request["forcedTool"] = "code_rename"
        body["tool_choice"] = {"type": "function", "function": {"name": "code_rename"}}
    while True:
        try:
            response = post_turn(spec, api_key, body)
            if "tool_choice" in body:
                request["forcedToolAccepted"] = True
            return response
        except HTTPError as failure:
            if failure.code not in (400, 422) or not body.pop("tool_choice", None):
                raise
            request["forcedToolFallbackStatus"] = failure.code
            failure.close()


def post_turn(spec, api_key, body):
    request = Request(f"{spec['baseUrl']}/chat/completions", json.dumps(body).encode("utf-8"),
                      {"Content-Type": "application/json"})
    request.add_unredirected_header("Authorization", f"Bearer {api_key}")
    with urlopen(request, timeout=300) as response:
        return json.load(response)


def run(spec, api_key):
    env = {key: value for key, value in os.environ.items() if key != "OAKLET_BENCH_API_KEY"}
    command = ["docker", "start", "--attach", "--interactive", spec["container"]]
    with subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as worker:
        try:
            result = converse(spec, api_key, worker)
            try:
                send(worker, {"stop": True})
                worker.stdin.close()
                while worker.stdout.read(65536):
                    pass
                if status := worker.wait():
                    result["workerError"] = f"benchmark worker exited with status {status}"
            except OSError as error:
                result["workerError"] = str(error)
            return result
        finally:
            if worker.poll() is None:
                worker.kill()


def converse(spec, api_key, worker):
    ready = receive(worker)
    system, tools = ready["system"], ready["tools"]
    if not isinstance(system, str) or not isinstance(tools, list):
        raise ValueError("invalid benchmark worker initialization")
    semantic_tool = spec.get("semanticTool")
    first_tools = edit_tools = symbol_tools = verify_tools = []
    if semantic_tool:
        if ready.get("semanticTool") != semantic_tool:
            raise ValueError("benchmark image does not support scoped semantic tools; rebuild without --image")
        names = {tool["function"]["name"] for tool in tools}
        if semantic_tool not in names:
            raise ValueError(f"benchmark worker did not register {semantic_tool}")
        if semantic_tool == "code_rename":
            symbol_tools = [tool for tool in tools if tool["function"]["name"] == "explore_context"]
        first_tools = [tool for tool in tools if tool["function"]["name"] in (semantic_tool, "read_file")] + symbol_tools
        edit_tools = [tool for tool in first_tools if tool["function"]["name"] == semantic_tool]
        verify_tools = [tool for tool in tools if tool["function"]["name"] == "run_command"]
    messages = [{"role": "system", "content": system}, {"role": "user", "content": spec["prompt"]}]
    started = time.monotonic()
    steps = []
    evidence = []
    model_requests = []
    prompt_tokens = completion_tokens = 0
    final = ""
    finished = False
    invalid_final = False
    error = None
    turns = 0
    verify_next = False
    summarize_next = False
    verification_succeeded = False
    verification_args = spec.get("verificationArgs")
    verify_after_edit = spec.get("verifyAfterEdit", True)
    attempted_edit = False
    lookup_turn = 0
    rename_retry_turn = 0
    max_steps = spec["maxSteps"]
    for turns in range(1, max_steps + 1):
        next_tools = tools
        instruction = ""
        final_turn = summarize_next or (spec.get("reserveFinalTurn") and turns == max_steps)
        if final_turn:
            next_tools = []
            instruction = "This is the reserved final turn. Reply in plain text with the result and the checks actually run."
        elif verify_next and verify_tools:
            next_tools = verify_tools
            instruction = "The semantic edit was applied. Run the requested test in the foreground with run_command."
        elif verification_succeeded:
            instruction = (
                "The semantic edit and the requested Cargo check succeeded. "
                "Use the recorded changed files and check result to finish. "
                "Call a tool only for a specific requirement they leave unresolved."
            )
        elif semantic_tool and turns == 1:
            next_tools = first_tools
            names = ", ".join(tool["function"]["name"] for tool in next_tools)
            instruction = f"Tools available for this turn: {names}."
        elif semantic_tool and not attempted_edit and (turns == 2 or (turns == 3 and lookup_turn == 2) or turns == rename_retry_turn):
            location_tools = symbol_tools if not lookup_turn else []
            next_tools = edit_tools + location_tools
            instruction = f"Use {semantic_tool} for the requested edit on this turn."
            if turns == rename_retry_turn:
                instruction += " The declaration was already located. The previous turn requested unavailable tools."
            if location_tools:
                instruction += " If you need the exact declaration position, call explore_context on its file."
        verify_next = False
        verification_succeeded = False
        turn_messages = messages
        if summarize_next:
            turn_messages = [
                {"role": "system", "content": "Write a plain-text final reply from the recorded edit and check results. Report only actions and outcomes supported by the execution record."},
                {"role": "user", "content": f"Original request:\n{spec['prompt']}\n\nExecution record:\n{json.dumps(evidence)}"},
            ]
        elif instruction:
            turn_messages = [{"role": "system", "content": f"{system}\n\n{instruction}"}, *messages[1:]]
        offered = {tool["function"]["name"] for tool in next_tools}
        request = {"turn": turns, "toolCount": len(next_tools)}
        request_started = time.monotonic()
        try:
            response = model_turn(spec, api_key, turn_messages, next_tools, request)
        except HTTPError as failure:
            request["httpStatus"] = failure.code
            with failure:
                try:
                    detail = failure.read(2000).decode("utf-8", errors="replace")
                except (OSError, HTTPException) as read_error:
                    detail = str(read_error)
            error = f"HTTP {failure.code}: {detail}"
            break
        except (OSError, HTTPException) as failure:
            reason = failure.reason if isinstance(failure, URLError) else failure
            error = str(failure) or type(reason).__name__
            request["transportError"] = {"type": type(reason).__name__, "message": str(reason)}
            break
        finally:
            request["ms"] = int((time.monotonic() - request_started) * 1000)
            model_requests.append(request)
        usage = response.get("usage") or {}
        request["usageReported"] = usage.get("prompt_tokens") is not None and usage.get("completion_tokens") is not None
        request["promptTokens"] = usage.get("prompt_tokens") or 0
        request["completionTokens"] = usage.get("completion_tokens") or 0
        prompt_tokens += request["promptTokens"]
        completion_tokens += request["completionTokens"]
        choices = response.get("choices")
        if not choices:
            error = f"no choices: {json.dumps(response)[:2000]}"
            break
        message = choices[0]["message"]
        content = message.get("content") or ""
        calls = message.get("tool_calls") or []
        if not calls:
            if not content.strip() or "<｜｜DSML｜｜" in content:
                if final_turn and turns < max_steps:
                    continue
                invalid_final = True
                break
            final = content
            finished = True
            break
        messages.append({"role": "assistant", "content": content,
                         "reasoning_content": message.get("reasoning_content") or "", "tool_calls": calls})
        for call in calls:
            call_id = call.get("id") or ""
            function = call.get("function") or {}
            name = function.get("name") or ""
            raw = function.get("arguments") or ""
            call_started = time.monotonic()
            timings = {}
            changed = False
            dispatched = False
            if instruction and name not in offered:
                choices = ", ".join(sorted(offered))
                next_step = f"Choose from {choices}." if choices else "Reply with the result."
                ok, output = False, f"Tool {name!r} is unavailable this turn. {next_step}"
            else:
                try:
                    args = json.loads(raw) if raw.strip() else {}
                except json.JSONDecodeError as failure:
                    ok, output = False, f"Invalid tool arguments: {failure}"
                else:
                    dispatched = True
                    ok, output, changed = execute(worker, name, call_id, args, timings=timings)
            if name == semantic_tool:
                evidence.append({"tool": name, "arguments": raw, "ok": ok, "output": output})
            if name == semantic_tool and (not ok or changed):
                attempted_edit = True
                verify_next = verify_next or (ok and changed and verify_after_edit)
            if name == "explore_context" and ok:
                lookup_turn = turns
            steps.append({"step": turns - 1, "tool": name, "args": raw, "ok": ok,
                          "dispatched": dispatched, "changed": changed,
                          "ms": int((time.monotonic() - call_started) * 1000),
                          "outputChars": len(output), "outputHead": output[:600], **timings})
            messages.append({"role": "tool", "tool_call_id": call_id, "content": output})

        if (lookup_turn and not rename_retry_turn and offered == {"code_rename"}
                and all(call.get("function", {}).get("name") not in offered for call in calls)):
            rename_retry_turn = turns + 1

        if verify_next and verification_args:
            call_id = f"oaklet-verification-{turns}"
            args = {"command": "cargo", "arguments": verification_args}
            raw = json.dumps(args)
            messages.append({"role": "assistant", "content": "", "reasoning_content": "", "tool_calls": [
                {"id": call_id, "type": "function", "function": {"name": "run_command", "arguments": raw}}
            ]})
            call_started = time.monotonic()
            timings = {}
            ok, output, _ = execute(worker, "run_command", call_id, args, verification=True, timings=timings)
            steps.append({"step": turns - 1, "tool": "run_command", "args": raw, "ok": ok,
                          "ms": int((time.monotonic() - call_started) * 1000),
                          "outputChars": len(output), "outputHead": output[:600], "source": "verification", **timings})
            messages.append({"role": "tool", "tool_call_id": call_id, "content": output})
            verify_next = False
            evidence.append({"tool": "run_command", "arguments": raw, "ok": ok, "output": output})
            verification_succeeded = ok
            summarize_next = ok and bool(spec.get("reserveFinalTurn"))

    return {
        "workspace": "/workspace",
        "model": spec["model"],
        "durationMs": int((time.monotonic() - started) * 1000),
        "modelTurns": turns,
        "modelRequests": model_requests,
        "steps": steps,
        "final": final,
        "usage": {"prompt": prompt_tokens, "completion": completion_tokens,
                  "total": prompt_tokens + completion_tokens},
        "error": error,
        "stepLimitReached": not finished and error is None and turns == max_steps,
        "invalidFinalReply": invalid_final,
    }


if __name__ == "__main__":
    spec = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    try:
        result = run(spec, os.environ["OAKLET_BENCH_API_KEY"])
    except (OSError, ValueError, KeyError, TypeError) as error:
        result = {"error": str(error)}
    Path(spec["out"]).write_text(json.dumps(result, indent=2), encoding="utf-8")
