"""Pinned regex-syntax scenarios and fixture preparation."""

from __future__ import annotations

import hashlib
import io
import os
import re
import sys
import tarfile
import tempfile
from pathlib import Path, PurePosixPath
from types import SimpleNamespace
from urllib.request import urlopen

PACKAGE = "regex-syntax-0.8.11"
ARCHIVE = f"{PACKAGE}.crate"
URL = f"https://static.crates.io/crates/regex-syntax/{ARCHIVE}"
SHA256 = "d6f6ff9a378485b298a5286656da665ba74413d36db0979633275d2e708145d4"
HIR = "src/hir/mod.rs"
PRINT = "src/hir/print.rs"
TRANSLATE = "src/hir/translate.rs"
UNICODE = "src/unicode.rs"
RENAME_PATHS = [HIR, TRANSLATE, UNICODE, "src/utf8.rs"]


def fixture_bytes(cache: Path) -> bytes:
    archive = cache / ARCHIVE
    if archive.is_file():
        data = archive.read_bytes()
    else:
        cargo_home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
        cargo_archive = next((cargo_home / "registry" / "cache").glob(f"*/{ARCHIVE}"), None)
        if cargo_archive:
            data = cargo_archive.read_bytes()
        else:
            with urlopen(URL, timeout=60) as response:
                data = response.read(2 * 1024 * 1024)
    if hashlib.sha256(data).hexdigest() != SHA256:
        raise ValueError(f"unexpected SHA-256 for {ARCHIVE}")
    if not archive.is_file():
        cache.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=cache, delete=False) as pending:
            pending_path = Path(pending.name)
            try:
                pending.write(data)
                pending.close()
                pending_path.replace(archive)
            finally:
                pending_path.unlink(missing_ok=True)
    return data


def prepare_fixture(destination: Path, cache: Path) -> None:
    with tarfile.open(fileobj=io.BytesIO(fixture_bytes(cache))) as archive:
        for member in archive.getmembers():
            path = PurePosixPath(member.name)
            if not path.parts or path.parts[0] != PACKAGE or ".." in path.parts:
                raise ValueError(f"unexpected fixture path: {path}")
            target = destination.joinpath(*path.parts[1:])
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
            elif member.isfile() and len(path.parts) > 1:
                target.parent.mkdir(parents=True, exist_ok=True)
                with archive.extractfile(member) as source:
                    target.write_bytes(source.read())
            else:
                raise ValueError(f"unsupported fixture entry: {path}")
    # The published Cargo manifest disables automatic test discovery. Enable
    # it in the fixture so the grader can supply scenario-specific tests.
    manifest = destination / "Cargo.toml"
    text = manifest.read_text(encoding="utf-8")
    if text.count("autotests = false") != 1:
        raise ValueError(f"unexpected Cargo manifest in {PACKAGE}")
    manifest.write_text(text.replace("autotests = false", "autotests = true"), encoding="utf-8")


def renamed(workspace: Path, _final: str) -> list[str]:
    failures = []
    for relative in RENAME_PATHS:
        text = (workspace / relative).read_text(encoding="utf-8")
        code = re.sub(r'\bdebug_struct\s*\(\s*"ClassUnicodeRange"\s*\)', "", text)
        if "UnicodeClassRange" not in code or re.search(r"\bClassUnicodeRange\b", code):
            failures.append(f"{relative} still uses the old name")
    hir = (workspace / HIR).read_text(encoding="utf-8")
    if "pub struct UnicodeClassRange" not in hir or "pub struct ClassBytesRange" not in hir:
        failures.append("expected renamed Unicode range and unchanged byte range declarations")
    return failures


def reordered(workspace: Path, _final: str) -> list[str]:
    printer = (workspace / PRINT).read_text(encoding="utf-8")
    order = r"\bfn\s+print\s*<[^>]+>\s*\(\s*&mut\s+self\s*,\s*\w+\s*:\s*\w+\s*,\s*\w+\s*:\s*&Hir"
    if re.search(order, printer):
        return []
    return ["HIR Printer::print must take the writer before the HIR"]


def extracted(workspace: Path, _final: str) -> list[str]:
    text = (workspace / UNICODE).read_text(encoding="utf-8")
    _, _, caller = text.partition("fn symbolic_name_normalize(")
    caller = caller.split("\n}", 1)[0]
    if not re.search(r"\bnormalized_symbolic_bytes\s*\(", caller) or "String::from_utf8" not in caller:
        return ["symbolic_name_normalize must call the helper and retain checked UTF-8 conversion"]
    signature = r"(?m)^fn\s+normalized_symbolic_bytes\s*\([^)]*\)\s*->\s*Vec\s*<\s*u8\s*>\s*\{"
    helper = re.search(signature, text)
    if not helper:
        return ["normalized_symbolic_bytes must be a private module-level helper returning Vec<u8>"]
    body = text[helper.end():].split("\n}", 1)[0]
    if not re.search(r"\bsymbolic_name_normalize_bytes\s*\(", body) or not re.search(r"\.truncate\s*\(", body):
        return ["the helper must normalize and truncate the byte buffer"]
    return []


SCENARIOS = [
    {
        "id": "regex-rename-unicode-range",
        "op": "rename",
        "verifyAfterEdit": False,
        "trap": "a debug label and a separate byte range type must survive",
        "prompt": (
            "Rename regex_syntax::hir::ClassUnicodeRange to UnicodeClassRange. Update all "
            "references including documentation and doctests. Preserve the Debug label "
            "\"ClassUnicodeRange\" and the separate ClassBytesRange type. "
            "Run `cargo test --locked` after updating the Rust code, documentation, and doctests."
        ),
        "sourcePaths": RENAME_PATHS,
        "check": renamed,
        "hiddenTests": {"tests/benchmark_contract.rs": "hidden/regex_rename.rs"},
    },
    {
        "id": "regex-reorder-printer-args",
        "op": "change-signature",
        "trap": "the AST printer has the same method name and keeps its argument order",
        "prompt": (
            "Change regex_syntax::hir::print::Printer::print so the writer comes before the HIR "
            "after self. Update its callers, including HIR Display. Preserve the behavior of both "
            "printers and leave regex_syntax::ast::print::Printer's signature unchanged. "
            "Run `cargo test --locked`."
        ),
        "sourcePaths": [HIR, PRINT],
        "check": reordered,
        "hiddenTests": {"tests/benchmark_contract.rs": "hidden/regex_signature.rs"},
    },
    {
        "id": "regex-extract-unicode-bytes",
        "op": "extract",
        "semanticTool": "code_extract_function",
        "trap": "the caller retains checked UTF-8 conversion and Unicode property aliases keep working",
        "prompt": (
            "In src/unicode.rs, extract the buffer allocation, in-place normalization, and truncation "
            "from symbolic_name_normalize into a private sibling function "
            "normalized_symbolic_bytes(x: &str) -> Vec<u8>. Keep checked UTF-8 conversion in "
            "symbolic_name_normalize and preserve Unicode property lookup behavior. Run `cargo test --locked`."
        ),
        "sourcePaths": [UNICODE],
        "check": extracted,
        "hiddenTests": {"tests/benchmark_contract.rs": "hidden/regex_extract.rs"},
    },
]


def suite_at(path: Path):
    fixture = {"path": path, "behaviors": [], "cargo": ["test", "--locked"]}
    return SimpleNamespace(
        __file__=__file__,
        FIXTURES={PACKAGE: fixture},
        SCENARIOS=SCENARIOS,
        by_id={scenario["id"]: scenario for scenario in SCENARIOS}.__getitem__,
        fixture_of=lambda _scenario: fixture,
    )


if __name__ == "__main__":
    prepare_fixture(Path(sys.argv[1]), Path(sys.argv[2]))
