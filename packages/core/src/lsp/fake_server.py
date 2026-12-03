#!/usr/bin/env python3
"""Minimal language server used by the LSP tool tests.

Speaks just enough of the protocol to exercise document sync, symbol and
reference queries, rename, code actions and server-initiated edits.
"""
import json
import re
import sys
from pathlib import Path

ROOT = None
DOCUMENTS = {}
LAST_URI = None


def read():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line == b"\r\n":
            break
        name, value = line.decode().split(": ", 1)
        if name.lower() == "content-length":
            length = int(value)
    return json.loads(sys.stdin.buffer.read(length))


def send(message):
    body = json.dumps({"jsonrpc": "2.0", **message}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


def reply(request, result):
    send({"id": request["id"], "result": result})


def documents():
    if ROOT is None:
        return
    for path in Path(ROOT).rglob("*.rs"):
        uri = path.as_uri()
        if uri not in DOCUMENTS:
            DOCUMENTS[uri] = path.read_text()


def uri_path(uri):
    return Path(uri.replace("file://", ""))


def line_at(uri, line):
    text = DOCUMENTS.get(uri, "")
    lines = text.split("\n")
    return lines[line] if line < len(lines) else ""


def word_at(uri, line, character):
    text = line_at(uri, line)
    if character >= len(text):
        return None, 0, 0
    start = character
    while start > 0 and (text[start - 1].isalnum() or text[start - 1] == "_"):
        start -= 1
    end = character
    while end < len(text) and (text[end].isalnum() or text[end] == "_"):
        end += 1
    return text[start:end], start, end


def occurrences(word):
    for uri, text in DOCUMENTS.items():
        for number, line in enumerate(text.split("\n")):
            for match in re.finditer(rf"\b{re.escape(word)}\b", line):
                yield uri, number, match.start(), match.end()


def symbols(uri):
    found = []
    for number, line in enumerate(DOCUMENTS.get(uri, "").split("\n")):
        match = re.search(r"\b(fn|struct|enum|trait)\s+(\w+)", line)
        if match:
            kind = {"fn": 12, "struct": 23, "enum": 10, "trait": 11}[match.group(1)]
            start = match.start(2)
            found.append(
                {
                    "name": match.group(2),
                    "kind": kind,
                    "range": {
                        "start": {"line": number, "character": 0},
                        "end": {"line": number, "character": len(line)},
                    },
                    "selectionRange": {
                        "start": {"line": number, "character": start},
                        "end": {"line": number, "character": start + len(match.group(2))},
                    },
                    "children": [],
                }
            )
    return found


def main():
    global ROOT
    first_references = True
    while (message := read()) is not None:
        method = message.get("method")
        params = message.get("params", {})
        if method == "initialize":
            ROOT = uri_path(params["rootUri"])
            documents()
            reply(
                message,
                {
                    "capabilities": {
                        "positionEncoding": "utf-16",
                        "textDocumentSync": {"openClose": True, "change": 2, "save": True},
                        "documentSymbolProvider": True,
                        "definitionProvider": True,
                        "referencesProvider": True,
                        "renameProvider": True,
                        "codeActionProvider": True,
                        "executeCommandProvider": {"commands": ["fake.apply"]},
                    }
                },
            )
        elif method == "initialized":
            pass
        elif method == "textDocument/didOpen":
            item = params["textDocument"]
            DOCUMENTS[item["uri"]] = item["text"]
        elif method == "textDocument/didChange":
            uri = params["textDocument"]["uri"]
            DOCUMENTS[uri] = params["contentChanges"][-1]["text"]
        elif method == "textDocument/didClose":
            DOCUMENTS.pop(params["textDocument"]["uri"], None)
        elif method == "textDocument/documentSymbol":
            reply(message, symbols(params["textDocument"]["uri"]))
        elif method == "textDocument/definition":
            uri = params["textDocument"]["uri"]
            word, _, _ = word_at(uri, params["position"]["line"], params["position"]["character"])
            for target, number, start, end in occurrences(word or ""):
                if not (target == uri and number == params["position"]["line"]):
                    reply(
                        message,
                        [
                            {
                                "uri": target,
                                "range": {
                                    "start": {"line": number, "character": start},
                                    "end": {"line": number, "character": end},
                                },
                            }
                        ],
                    )
                    break
            else:
                reply(message, [])
        elif method == "textDocument/references":
            if first_references:
                first_references = False
                send({"id": message["id"], "error": {"code": -32801, "message": "content modified"}})
                continue
            uri = params["textDocument"]["uri"]
            position = params["position"]
            word, _, _ = word_at(uri, position["line"], position["character"])
            found = []
            for target, number, start, end in occurrences(word or ""):
                if target == uri and number == position["line"] and start == position["character"]:
                    continue
                found.append(
                    {
                        "uri": target,
                        "range": {
                            "start": {"line": number, "character": start},
                            "end": {"line": number, "character": end},
                        },
                    }
                )
            reply(message, found)
        elif method == "textDocument/rename":
            uri = params["textDocument"]["uri"]
            position = params["position"]
            word, _, _ = word_at(uri, position["line"], position["character"])
            new_name = params["newName"]
            changes = {}
            for target, number, start, end in occurrences(word or ""):
                changes.setdefault(target, []).append(
                    {
                        "range": {
                            "start": {"line": number, "character": start},
                            "end": {"line": number, "character": end},
                        },
                        "newText": new_name,
                    }
                )
            reply(message, {"changes": changes})
        elif method == "textDocument/codeAction":
            global LAST_URI
            uri = params["textDocument"]["uri"]
            if uri.endswith(".go") and params["context"].get("only") != ["refactor.rewrite"]:
                reply(message, [])
                continue
            LAST_URI = uri
            zero = {"line": 0, "character": 0}
            reply(
                message,
                [
                    {
                        "title": "Insert marker",
                        "kind": "refactor.rewrite",
                        "edit": {
                            "changes": {
                                uri: [
                                    {
                                        "range": {"start": zero, "end": zero},
                                        "newText": "// marker\n",
                                    }
                                ]
                            }
                        },
                    },
                    {
                        "title": "Run fake command",
                        "kind": "refactor.rewrite",
                        "command": {"title": "Run fake command", "command": "fake.apply", "arguments": []},
                    },
                ],
            )
        elif method == "workspace/executeCommand":
            uri = LAST_URI
            if uri is None:
                documents()
                uri = next(iter(DOCUMENTS))
            zero = {"line": 0, "character": 0}
            send(
                {
                    "id": "edit-1",
                    "method": "workspace/applyEdit",
                    "params": {
                        "edit": {
                            "changes": {
                                uri: [
                                    {
                                        "range": {"start": zero, "end": zero},
                                        "newText": "// from command\n",
                                    }
                                ]
                            }
                        }
                    },
                }
            )
            while (response := read()) is not None:
                if response.get("id") == "edit-1":
                    break
            reply(message, None)
        elif method == "shutdown":
            reply(message, None)
        elif method == "exit":
            break
        elif "id" in message:
            send(
                {
                    "id": message["id"],
                    "error": {"code": -32601, "message": f"unsupported: {method}"},
                }
            )


if __name__ == "__main__":
    main()
