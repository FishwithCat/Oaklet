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


def execute(worker, name, call_id, args, *, timings):
    request = {"name": name, "id": call_id, "args": args}
    send(worker, request)
    answer = receive(worker)
    ok, output = answer["ok"], answer["output"]
    if not isinstance(ok, bool) or not isinstance(output, str):
        raise ValueError("invalid benchmark worker tool result")
    for key in ("lspStartupMs", "lspQueries"):
        if key in answer:
            timings[key] = answer[key]
    return ok, output, answer.get("changed") is True


def model_turn(spec, api_key, messages, tools):
    body = {"model": spec["model"], "messages": messages, "temperature": 0, "tools": tools}
    return post_turn(spec, api_key, body)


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
    if ready.get("lspEnabled") is not spec["lsp"]:
        raise ValueError("worker LSP mode does not match the run; rebuild the image and check rust-analyzer")
    available_tools = [tool["function"]["name"] for tool in tools]
    messages = [{"role": "system", "content": system}, {"role": "user", "content": spec["prompt"]}]
    started = time.monotonic()
    steps = []
    model_requests = []
    prompt_tokens = completion_tokens = 0
    final = ""
    finished = False
    invalid_final = False
    error = None
    turns = 0
    max_steps = spec["maxSteps"]
    for turns in range(1, max_steps + 1):
        request = {"turn": turns, "toolCount": len(tools)}
        request_started = time.monotonic()
        try:
            response = model_turn(spec, api_key, messages, tools)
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
            try:
                args = json.loads(raw) if raw.strip() else {}
            except json.JSONDecodeError as failure:
                ok, output = False, f"Invalid tool arguments: {failure}"
            else:
                dispatched = True
                ok, output, changed = execute(worker, name, call_id, args, timings=timings)
            steps.append({"step": turns - 1, "tool": name, "args": raw, "ok": ok,
                          "dispatched": dispatched, "changed": changed,
                          "ms": int((time.monotonic() - call_started) * 1000),
                          "outputChars": len(output), "outputHead": output[:600], **timings})
            messages.append({"role": "tool", "tool_call_id": call_id, "content": output})

    return {
        "workspace": "/workspace",
        "model": spec["model"],
        "durationMs": int((time.monotonic() - started) * 1000),
        "modelTurns": turns,
        "availableTools": available_tools,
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
