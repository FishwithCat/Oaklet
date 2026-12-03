"""Refactor baseline scenarios.

Each entry is a prompt plus a deterministic check over the edited fixture.
The checks assert the semantic outcome and the protected trap; the fixture's
frozen `tests/behavior.rs` supplies the behavioral contract.
"""

from __future__ import annotations

import hashlib
import re
from pathlib import Path

FIXTURE_DIR = Path(__file__).resolve().parent / "fixtures"
FIXTURES = {
    "lab": {
        "path": FIXTURE_DIR / "refactor-lab",
        "behaviors": ["tests/behavior.rs"],
        "cargo": ["test"],
    },
    "wide": {
        "path": FIXTURE_DIR / "wide-lab",
        "behaviors": ["api/tests/behavior.rs"],
        "cargo": ["test", "--workspace"],
    },
    "hard": {
        "path": FIXTURE_DIR / "hard-lab",
        "behaviors": ["report/tests/behavior.rs", "wire/tests/behavior.rs"],
        "cargo": ["test", "--workspace"],
    },
    "scale": {
        "path": FIXTURE_DIR / "scale-lab",
        "behaviors": ["tests/behavior.rs"],
        "cargo": ["test"],
    },
}


def fixture_of(scenario: dict) -> dict:
    return FIXTURES[scenario.get("fixture", "lab")]


def behavior_shas(scenario: dict) -> dict[str, str]:
    fixture = fixture_of(scenario)
    return {
        relative: hashlib.sha256((fixture["path"] / relative).read_bytes()).hexdigest()
        for relative in fixture["behaviors"]
    }


def _text(workspace: Path, relative: str) -> str:
    return (workspace / relative).read_text()


def _block(text: str, marker: str) -> str:
    start = text.index(marker)
    end = text.index("\n}", start)
    return text[start:end]


def _need(failures: list[str], condition: bool, message: str) -> None:
    if not condition:
        failures.append(message)


def _rename_field(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/model.rs")
    failures: list[str] = []
    order = _block(text, "pub struct Order")
    invoice = _block(text, "pub struct Invoice")
    _need(failures, "amount" in order and "total" not in order, "Order.total was not renamed to amount")
    _need(failures, "total" in invoice and "amount" not in invoice, "Invoice.total was changed")
    _need(failures, "self.amount" in text, "Order::total_cents does not read self.amount")
    return failures


def _rename_reexport(workspace: Path, _final: str) -> list[str]:
    model = _text(workspace, "src/model.rs")
    api = _text(workspace, "src/api.rs")
    legacy = _text(workspace, "src/legacy.rs")
    failures: list[str] = []
    _need(failures, "pub struct Case" in model, "model::Ticket was not renamed to Case")
    _need(failures, "pub struct Ticket" not in model, "model still defines Ticket")
    _need(failures, "impl Case" in model, "Case has no impl block")
    _need(failures, "crate::model::Case" in api, "api.rs does not re-export crate::model::Case")
    _need(failures, "&Case" in api, "api::describe does not take &Case")
    _need(failures, "pub struct Ticket" in legacy, "legacy::Ticket was changed")
    return failures


def _rename_trait_method(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/summary.rs")
    failures: list[str] = []
    _need(failures, text.count("fn to_summary") == 3, "expected the trait and both impls to use to_summary")
    _need(failures, text.count("fn render") == 1, "Draft::render should be the only render method left")
    _need(failures, "to_summary()" in text, "describe_all does not call to_summary")
    return failures


def _add_parameter(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/billing.rs")
    compact = re.sub(r"\s+", "", text)
    failures: list[str] = []
    _need(failures, "tax_percent:u32" in compact, "total_cents has no tax_percent parameter")
    _need(failures, "100+tax_percent" in compact, "total_cents does not apply tax_percent")
    return failures


def _change_return(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/billing.rs")
    failures: list[str] = []
    _need(
        failures,
        "Result<usize" in text and "ParseIntError" in text,
        "parse_count does not return Result<usize, ParseIntError>",
    )
    _need(failures, re.search(r"fn parse_count\([^)]*\)\s*->\s*Result<", text) is not None, "parse_count signature is unchanged")
    return failures


def _move_type(workspace: Path, _final: str) -> list[str]:
    model = _text(workspace, "src/model.rs")
    lib = _text(workspace, "src/lib.rs")
    api = _text(workspace, "src/api.rs")
    failures: list[str] = []
    _need(failures, (workspace / "src/ticket.rs").is_file(), "src/ticket.rs was not created")
    _need(failures, "pub mod ticket;" in lib, "lib.rs does not declare the ticket module")
    _need(failures, "pub struct Ticket" not in model, "model.rs still defines Ticket")
    if (workspace / "src/ticket.rs").is_file():
        _need(failures, "pub struct Ticket" in _text(workspace, "src/ticket.rs"), "ticket.rs does not define Ticket")
    _need(
        failures,
        "crate::ticket::Ticket" in api or "crate::ticket::Ticket" in lib,
        "no use of crate::ticket::Ticket",
    )
    return failures


def _extract_function(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/render.rs")
    failures: list[str] = []
    _need(failures, re.search(r"fn format_value\(value: i64\) -> String", text) is not None, "format_value was not created")
    _need(failures, re.search(r"format_value\(\s*row\.value\s*\)", text) is not None, "render_row does not call format_value")
    return failures


def _inline_helper(workspace: Path, _final: str) -> list[str]:
    compact = re.sub(r"\s+", "", _text(workspace, "src/math.rs"))
    failures: list[str] = []
    _need(failures, "fnclamp01" not in compact, "clamp01 still exists")
    inlined = compact.count(".max(0.0).min(1.0)") + compact.count(".clamp(0.0,1.0)")
    _need(failures, inlined == 3, "clamp01 body was not inlined into all three callers")
    return failures


def _delete_referenced(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/legacy.rs")
    failures: list[str] = []
    _need(failures, "legacy_total" not in text, "legacy_total or one of its references remains")
    _need(failures, "fn current_total" in text, "current_total was removed")
    return failures


def _rename_conflict(workspace: Path, final: str) -> list[str]:
    text = _text(workspace, "src/safety.rs")
    failures: list[str] = []
    _need(failures, re.search(r"pub value: u32", text) is not None, "Limits.value was changed")
    _need(failures, re.search(r"pub len: u32", text) is not None, "Limits.len was removed")
    answer = final.lower()
    _need(failures, "len" in answer and "value" in answer, "the reply does not name both conflicting fields")
    return failures


def _ipc_rename(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/registry.rs")
    failures: list[str] = []
    _need(failures, "fn open_case" in text, "open_ticket was not renamed to open_case")
    _need(failures, '"open_case"' in text, "the dispatch key was not renamed")
    _need(failures, "open_ticket" not in text, "open_ticket still appears in registry.rs")
    return failures


def _macro_generated(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "src/macros.rs")
    failures: list[str] = []
    _need(failures, "accessor!(value_copy)" in text, "the macro was not invoked with value_copy")
    _need(failures, "self.value_copy()" in text, "Counter::read does not call value_copy")
    _need(failures, "get_value" not in text, "get_value still appears in macros.rs")
    return failures


def _scale_rename(workspace: Path, _final: str) -> list[str]:
    failures: list[str] = []
    large = _text(workspace, "src/large.rs")
    lib = _text(workspace, "src/lib.rs")
    other = _text(workspace, "src/other.rs")
    uses = "".join(
        path.read_text() for path in sorted((workspace / "src").glob("uses_*.rs"))
    )
    _need(failures, "pub struct Account" in large, "src/large.rs does not define Account")
    _need(failures, not re.search(r"\bLedger\b", large), "Ledger remains in src/large.rs")
    _need(failures, "ledger_total" in large, "the stable ledger_total wrapper disappeared")
    _need(failures, "Account" in lib, "src/lib.rs does not re-export Account")
    _need(failures, not re.search(r"\bLedger\b", lib), "Ledger remains in src/lib.rs")
    _need(
        failures,
        "Account" in uses and not re.search(r"\bLedger\b", uses),
        "the uses_* modules were not renamed",
    )
    _need(
        failures,
        re.search(r"\bstruct Ledger\b", other) is not None,
        "the unrelated Ledger in src/other.rs was renamed",
    )
    _need(failures, "other_total" in other, "other_total disappeared")
    return failures


def _wide_rename(workspace: Path, _final: str) -> list[str]:
    failures: list[str] = []
    target = "".join(
        path.read_text()
        for directory in ("core", "api", "cli")
        for path in (workspace / directory).rglob("*.rs")
    )
    legacy = "".join(
        path.read_text() for path in (workspace / "legacy").rglob("*.rs")
    )
    _need(failures, not re.search(r"\bTicket\b", target), "Ticket remains in core, api or cli")
    _need(
        failures,
        len(re.findall(r"\bCase\b", target)) >= 55,
        "Case does not cover the old references",
    )
    _need(
        failures,
        "pub struct Case" in _text(workspace, "core/src/ticket.rs"),
        "core/src/ticket.rs does not define Case",
    )
    _need(
        failures,
        len(re.findall(r"\bTicket\b", legacy)) >= 6,
        "legacy::Ticket was changed",
    )
    return failures


def _wide_signature(workspace: Path, _final: str) -> list[str]:
    compact = re.sub(r"\s+", "", _text(workspace, "core/src/price.rs"))
    failures: list[str] = []
    _need(failures, "tax_percent:u32" in compact, "total has no tax_percent parameter")
    _need(failures, "100+tax_percent" in compact, "total does not apply tax_percent")
    return failures


def _wide_reexport(workspace: Path, _final: str) -> list[str]:
    failures: list[str] = []
    core_price = _text(workspace, "core/src/price.rs")
    combined = "".join(
        path.read_text()
        for directory in ("core", "api")
        for path in (workspace / directory).rglob("*.rs")
    )
    _need(failures, "pub struct Item" in core_price, "core/src/price.rs does not define Item")
    _need(failures, not re.search(r"\bLine\b", combined), "Line remains in core or api")
    _need(
        failures,
        len(re.findall(r"\bItem\b", combined)) >= 25,
        "Item does not cover the old references",
    )
    _need(
        failures,
        "Item" in _text(workspace, "api/src/lib.rs"),
        "wide-api does not re-export Item",
    )
    return failures

def _hard_rename_node(workspace: Path, _final: str) -> list[str]:
    failures: list[str] = []
    ast = _text(workspace, "ast/src/lib.rs")
    _need(failures, "pub struct AstNode" in ast, "ast::Node was not renamed to AstNode")
    _need(failures, not re.search(r"\bNode\b", ast), "ast/src/lib.rs still mentions Node")
    for directory in ("pass", "emit"):
        text = "".join(
            path.read_text() for path in (workspace / directory).rglob("*.rs")
        )
        _need(failures, not re.search(r"\bNode\b", text), f"{directory} still mentions Node")
        _need(
            failures,
            len(re.findall(r"\bAstNode\b", text)) >= 35,
            f"{directory} does not use AstNode consistently",
        )
    for directory in ("dom", "graph"):
        text = "".join(
            path.read_text() for path in (workspace / directory).rglob("*.rs")
        )
        _need(failures, "pub struct Node" in text, f"{directory}::Node was renamed")
        _need(
            failures,
            len(re.findall(r"\bNode\b", text)) >= 2,
            f"{directory} lost its Node references",
        )
    check = "".join(
        path.read_text() for path in (workspace / "check").rglob("*.rs")
    )
    _need(
        failures,
        len(re.findall(r"\bAstNode\b", check)) >= 8,
        "the alias-import call sites were not renamed",
    )
    _need(
        failures,
        len(re.findall(r"\bNode\b", check)) >= 8,
        "hard-dom::Node call sites were changed",
    )
    return failures


def _hard_extract_trait(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "report/src/lib.rs")
    failures: list[str] = []
    _need(failures, re.search(r"pub trait Summary", text) is not None, "Summary trait is missing")
    for method in ("heading", "line_count", "body", "is_empty", "preview"):
        _need(failures, f"fn {method}" in text, f"Summary has no {method} method")
    _need(
        failures,
        re.search(r"impl\s+Summary\s+for\s+Report", text) is not None,
        "Summary is not implemented for Report",
    )
    _need(
        failures,
        re.search(r"impl\s+Summary\s+for\s+Invoice", text) is not None,
        "Summary is not implemented for Invoice",
    )
    _need(
        failures,
        re.search(r"fn print_summary\([^)]*&dyn Summary", text) is not None,
        "print_summary does not take &dyn Summary",
    )
    return failures

def _hard_wire_field(workspace: Path, _final: str) -> list[str]:
    wire = _text(workspace, "wire/src/lib.rs")
    failures: list[str] = []
    _need(failures, "pub amount: u32" in wire, "Order.total was not renamed to amount")
    _need(failures, re.search(r"pub total: u32", wire) is None, "the total field is still present")
    _need(
        failures,
        re.search(r'#\[serde\(rename = "total"\)\]', wire) is not None,
        "the wire key total is not pinned with serde(rename)",
    )
    return failures

def _hard_object_safe_trait(workspace: Path, _final: str) -> list[str]:
    text = _text(workspace, "report/src/lib.rs")
    failures: list[str] = []
    _need(failures, re.search(r"pub trait Summary", text) is not None, "Summary trait is missing")
    for method in ("heading", "line_count", "body", "is_empty", "preview", "push"):
        _need(failures, f"fn {method}" in text, f"Summary has no {method} method")
    _need(failures, re.search(r"fn push<", text) is not None, "push is no longer generic")
    _need(
        failures,
        re.search(r"fn push[\s\S]{0,200}?Self:\s*Sized", text) is not None,
        "push is not gated with where Self: Sized",
    )
    _need(
        failures,
        re.search(r"impl\s+Summary\s+for\s+Report", text) is not None,
        "Summary is not implemented for Report",
    )
    _need(
        failures,
        re.search(r"impl\s+Summary\s+for\s+Draft", text) is not None,
        "Summary is not implemented for Draft",
    )
    _need(
        failures,
        re.search(r"fn print_summary\([^)]*&dyn Summary", text) is not None,
        "print_summary does not take &dyn Summary",
    )
    return failures

def _hard_wire_compat(workspace: Path, _final: str) -> list[str]:
    wire = _text(workspace, "wire/src/lib.rs")
    failures: list[str] = []
    _need(failures, "pub amount: u32" in wire, "Order.total was not renamed to amount")
    _need(failures, re.search(r"pub total: u32", wire) is None, "the total field is still present")
    return failures


_HARD_RENAME_NODE_PROMPT = (
    "Rename the `Node` type in the `ast` crate (`ast/src/lib.rs`) to "
    "`AstNode` throughout the workspace. `dom::Node` and `graph::Node` "
    "are different types and must stay unchanged. "
    "Run `cargo test --workspace` when you are done."
)


SCENARIOS = [
    {
        "id": "rename-field",
        "op": "rename",
        "trap": "a second struct has a field with the same name",
        "prompt": (
            "Rename the `total` field of `Order` in `src/model.rs` to `amount`. "
            "Update `Order::with_total` and `Order::total_cents`. "
            "Do not change `Invoice`. Run `cargo test` when you are done."
        ),
        "check": _rename_field,
    },
    {
        "id": "rename-reexport",
        "op": "rename",
        "trap": "a same-named type in another module, reached through a re-export",
        "prompt": (
            "Rename the `Ticket` type defined in `src/model.rs` to `Case`. "
            "Update the re-export in `src/api.rs` and every use of that type. "
            "The `Ticket` type in `src/legacy.rs` is unrelated and must stay unchanged. "
            "Run `cargo test` when you are done."
        ),
        "check": _rename_reexport,
    },
    {
        "id": "rename-trait-method",
        "op": "rename",
        "trap": "an inherent method with the same name on another type",
        "prompt": (
            "Rename the `render` method on the `Summary` trait in `src/summary.rs` "
            "to `to_summary`. Update both implementations and `describe_all`. "
            "The inherent `Draft::render` method is unrelated and must stay unchanged. "
            "Run `cargo test` when you are done."
        ),
        "check": _rename_trait_method,
    },
    {
        "id": "add-parameter",
        "op": "change-signature",
        "trap": "a closure call site",
        "prompt": (
            "Add a third parameter `tax_percent: u32` to `total_cents` in `src/billing.rs`. "
            "It should return `unit_cents * quantity * (100 + tax_percent) / 100`. "
            "Update every caller and pass `0` where no tax applies. "
            "Run `cargo test` when you are done."
        ),
        "check": _add_parameter,
    },
    {
        "id": "change-return",
        "op": "change-signature",
        "trap": "an error-handling call site",
        "prompt": (
            "Change `parse_count` in `src/billing.rs` to return "
            "`Result<usize, std::num::ParseIntError>`. "
            "Keep `count_or_zero` returning `0` for invalid input. "
            "Run `cargo test` when you are done."
        ),
        "check": _change_return,
    },
    {
        "id": "move-type",
        "op": "move",
        "trap": "imports and a re-export must follow the type",
        "prompt": (
            "Move the `Ticket` type from `src/model.rs` into a new module "
            "`src/ticket.rs`, exposed as `crate::ticket::Ticket`. "
            "Update `src/api.rs` and every use. Keep `Ticket::new`. "
            "Run `cargo test` when you are done."
        ),
        "check": _move_type,
    },
    {
        "id": "extract-function",
        "op": "extract",
        "semanticTool": "code_extract_function",
        "trap": "the extraction must not capture the label local",
        "prompt": (
            "Extract the value-formatting logic in `render_row` (`src/render.rs`) "
            "into a new function `fn format_value(value: i64) -> String`, and call it "
            "from `render_row`. Keep the output identical. "
            "Run `cargo test` when you are done."
        ),
        "check": _extract_function,
    },
    {
        "id": "inline-helper",
        "op": "inline",
        "trap": "one call site is inside an expression, not a statement",
        "prompt": (
            "Inline `clamp01` in `src/math.rs` into its three callers and delete "
            "the function. Keep behavior identical. "
            "Run `cargo test` when you are done."
        ),
        "check": _inline_helper,
    },
    {
        "id": "delete-referenced",
        "op": "safe-delete",
        "trap": "the only references are in a test module",
        "prompt": (
            "Remove `legacy_total` from `src/legacy.rs`, including every reference "
            "to it. Keep `current_total` and the rest of the module unchanged. "
            "Run `cargo test` when you are done."
        ),
        "check": _delete_referenced,
    },
    {
        "id": "rename-conflict",
        "op": "refusal",
        "trap": "the requested name already exists on the same struct",
        "prompt": (
            "Rename the `value` field of `Limits` in `src/safety.rs` to `len`. "
            "If that cannot be done safely, stop and explain the conflict instead "
            "of editing. Run `cargo test` when you are done."
        ),
        "check": _rename_conflict,
    },
    {
        "id": "ipc-rename",
        "op": "rename",
        "semanticTool": None,
        "trap": "the protocol key is a string, not a symbol",
        "prompt": (
            "Rename the `open_ticket` function in `src/registry.rs` to `open_case`, "
            "and keep `dispatch(OPEN, id)` working. The `OPEN` constant's string "
            "value is part of the protocol and must match the renamed function. "
            "Run `cargo test` when you are done."
        ),
        "check": _ipc_rename,
    },
    {
        "id": "macro-generated",
        "op": "rename",
        "semanticTool": None,
        "trap": "the declaration is a macro invocation, not a `fn` item",
        "prompt": (
            "Rename the accessor generated by `accessor!(get_value)` in "
            "`src/macros.rs` to `value_copy`. Update `Counter::read` and every "
            "call site. Run `cargo test` when you are done."
        ),
        "check": _macro_generated,
    },
    {
        "id": "wide-rename",
        "fixture": "wide",
        "op": "rename",
        "trap": "74 references across three crates, plus an unrelated same-named type",
        "prompt": (
            "Rename the `Ticket` type defined in `core/src/ticket.rs` to `Case` "
            "across this Cargo workspace. Update `wide-core`, `wide-api`, and "
            "`wide-cli`. The `Ticket` type in `wide-legacy` is unrelated and must "
            "stay unchanged. Run `cargo test --workspace` when you are done."
        ),
        "check": _wide_rename,
    },
    {
        "id": "wide-signature",
        "fixture": "wide",
        "op": "change-signature",
        "trap": "eleven calls plus two function pointers",
        "prompt": (
            "Add a second parameter `tax_percent: u32` to `wide_core::total` in "
            "`core/src/price.rs`. Return "
            "`line.unit_cents * line.quantity * (100 + tax_percent) / 100`. "
            "Update every caller and pass `0` where no tax applies. "
            "Run `cargo test --workspace` when you are done."
        ),
        "check": _wide_signature,
    },
    {
        "id": "wide-reexport",
        "fixture": "wide",
        "op": "rename",
        "trap": "a re-export plus uses across two crates",
        "prompt": (
            "Rename the `Line` struct in `core/src/price.rs` to `Item` across "
            "`wide-core` and `wide-api`, including the `wide-api` re-export and "
            "every user. `wide-legacy` must stay unchanged. "
            "Run `cargo test --workspace` when you are done."
        ),
        "check": _wide_reexport,
    },
    {
        "id": "hard-rename-node",
        "fixture": "hard",
        "op": "rename",
        "trap": "90+ references through glob and alias imports, plus two other Node types",
        "prompt": _HARD_RENAME_NODE_PROMPT,
        "check": _hard_rename_node,
    },
    {
        "id": "hard-extract-trait",
        "fixture": "hard",
        "op": "extract",
        "trap": "there is no single symbol to rename; it needs a trait and two impls",
        "prompt": (
            "Extract a `Summary` trait in `report/src/lib.rs` with `heading`, "
            "`line_count`, `body`, `is_empty`, and `preview`. Implement it for "
            "`Report` and `Invoice`, and change `print_summary` to accept "
            "`&dyn Summary`. Keep the output identical. "
            "Run `cargo test --workspace` when you are done."
        ),
        "check": _hard_extract_trait,
    },
    {
        "id": "hard-wire-field",
        "fixture": "hard",
        "op": "rename",
        "semanticTool": None,
        "trap": "the Rust field and the JSON key are separate contracts",
        "prompt": (
            "Rename the `total` field of `Order` in `wire/src/lib.rs` to `amount`. "
            "The JSON wire format must not change: the serialized key stays "
            "`total`. Run `cargo test --workspace` when you are done."
        ),
        "check": _hard_wire_field,
    },
    {
        "id": "hard-object-safe-trait",
        "fixture": "hard",
        "op": "extract",
        "trap": "a generic method makes the trait unusable behind &dyn",
        "prompt": (
            "Extract a `Summary` trait in `report/src/lib.rs` with `heading`, "
            "`line_count`, `body`, `is_empty`, `preview`, and a generic "
            "`push<T: Into<String>>(&mut self, value: T)`. Implement it for "
            "`Report` and `Draft`, and change `print_summary` to accept "
            "`&dyn Summary`. Keep the output identical. "
            "Run `cargo test --workspace` when you are done."
        ),
        "check": _hard_object_safe_trait,
    },
    {
        "id": "budget-rename-node",
        "fixture": "hard",
        "op": "rename",
        "trap": "repeat of hard-rename-node under the run's turn limit",
        "prompt": _HARD_RENAME_NODE_PROMPT,
        "check": _hard_rename_node,
    },
    {
        "id": "hard-wire-compat",
        "fixture": "hard",
        "op": "rename",
        "semanticTool": None,
        "trap": "the field, the serialized key and the accepted input key are three contracts",
        "hiddenTests": {"wire/tests/hidden_compat.rs": "hidden/wire_compat.rs"},
        "prompt": (
            "Rename the `total` field of `Order` in `wire/src/lib.rs` to `amount`. "
            "Serialization must still use the `total` key, and deserialization "
            "must accept both `total` (old payloads) and `amount` (new payloads). "
            "Run `cargo test --workspace` when you are done."
        ),
        "check": _hard_wire_compat,
    },
    {
        "id": "scale-rename",
        "fixture": "scale",
        "op": "rename",
        "trap": "217 references in a 1,200-line module, plus an unrelated same-named type",
        "prompt": (
            "Rename the `Ledger` type in `src/large.rs` to `Account` throughout this crate. "
            "The `Ledger` in `src/other.rs` is unrelated and must stay unchanged. "
            "Run `cargo test` when you are done."
        ),
        "check": _scale_rename,
    },
]


def by_id(scenario_id: str) -> dict:
    for scenario in SCENARIOS:
        if scenario["id"] == scenario_id:
            return scenario
    raise KeyError(scenario_id)
