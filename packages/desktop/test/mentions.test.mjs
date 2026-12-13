import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  MENTION_COMMANDS,
  activeMention,
  fileMentionOptions,
  insertMention,
  mentionOptions,
  taskCommand,
} from "../src/features/chat/mentions.ts";

test("opening slash commands at the start or after whitespace", () => {
  assert.deepEqual(activeMention("/", 1), { trigger: "/", start: 0, end: 1, query: "" });
  assert.deepEqual(activeMention("please /ar", 10), {
    trigger: "/",
    start: 7,
    end: 10,
    query: "ar",
  });
  assert.equal(activeMention("plain text", 10), null);
});

test("paths do not open slash commands", () => {
  assert.equal(activeMention("/arch/model.c4", 5), null);
  assert.equal(activeMention("/arch.c4", 5), null);
  assert.equal(activeMention("/arch_backup", 5), null);
  assert.equal(activeMention("https://example.com/arch", 24), null);
});

test("file references match at a token boundary and preserve the text after the token", () => {
  assert.deepEqual(activeMention("@", 1), { trigger: "@", start: 0, end: 1, query: "" });
  assert.equal(activeMention("dev@example.org", 15), null);

  const text = "review @src/main.rs please";
  const mention = activeMention(text, "review @src/".length);
  assert.deepEqual(mention, { trigger: "@", start: 7, end: 19, query: "src/" });
  assert.deepEqual(insertMention(text, mention, "src/入口.rs"), {
    value: "review @src/入口.rs please",
    caret: "review @src/入口.rs ".length,
  });
});

test("quoted searches and references preserve spaces and special characters in paths", () => {
  const text = 'see @"my old file.md" today';
  const mention = activeMention(text, 'see @"my old'.length);
  assert.equal(mention.query, "my old");
  assert.equal(activeMention(text, 'see @"my old file.md"'.length), null);
  assert.deepEqual(insertMention(text, mention, "docs/my notes.md"), {
    value: 'see @"docs/my notes.md" today',
    caret: 'see @"docs/my notes.md" '.length,
  });

  const path = 'odd /queue/check "me".md';
  const { value } = insertMention("@", activeMention("@", 1), path);
  assert.equal(JSON.parse(value.trim().slice(1)), path);
  assert.ok(!/\s\/queue\b/.test(value));
});

test("file search favors unstaged then untracked matches and skips absent files", () => {
  const files = ["app.ts", "docs/app-new.md", "src/changed-app.ts", "src/staged-app.ts"];
  const changes = [
    { path: "docs/app-new.md", status: "untracked", unstaged: false },
    { path: "src/changed-app.ts", status: "modified", unstaged: true },
    { path: "src/staged-app.ts", status: "modified", unstaged: false },
    { path: "gone-app.ts", status: "deleted", unstaged: true },
  ];
  assert.deepEqual(fileMentionOptions(files, changes, ""), [
    "src/changed-app.ts",
    "docs/app-new.md",
    "app.ts",
    "src/staged-app.ts",
  ]);
  assert.deepEqual(fileMentionOptions(files, changes, "APP"), [
    "src/changed-app.ts",
    "docs/app-new.md",
    "app.ts",
    "src/staged-app.ts",
  ]);
  assert.deepEqual(fileMentionOptions(files, changes, "src/stg"), ["src/staged-app.ts"]);
  assert.deepEqual(fileMentionOptions(files, changes, "missing"), []);
  assert.deepEqual(fileMentionOptions(files, [], "app.ts"), [
    "app.ts",
    "src/staged-app.ts",
    "src/changed-app.ts",
  ]);
});

test("completion filters by prefix and matches every command at /", () => {
  assert.deepEqual(
    mentionOptions("").map((command) => command.name),
    MENTION_COMMANDS.map((command) => command.name),
  );
  assert.deepEqual(
    mentionOptions("AR").map((command) => command.name),
    ["arch"],
  );
  assert.deepEqual(
    mentionOptions("Queue").map((command) => command.name),
    ["queue"],
  );
  assert.deepEqual(mentionOptions("nope"), []);
});

test("commit completion is available at the start or after send modifiers", () => {
  assert.deepEqual(
    mentionOptions("co").map(({ name }) => name),
    ["commit"],
  );
  assert.deepEqual(
    mentionOptions("CO", "/QUEUE /worktree ").map(({ name }) => name),
    ["commit"],
  );
  assert.deepEqual(mentionOptions("co", "explain "), []);
  assert.deepEqual(mentionOptions("co", "> "), []);
});

test("task completion is available only at the start of a project chat", () => {
  assert.deepEqual(
    mentionOptions("ta").map(({ name }) => name),
    ["task"],
  );
  assert.deepEqual(
    mentionOptions("ta", "").map(({ name }) => name),
    ["task"],
  );
  assert.deepEqual(mentionOptions("ta", "please "), []);
  assert.deepEqual(mentionOptions("ta", "/queue "), []);
  assert.deepEqual(mentionOptions("ta", "", false), []);
  assert.deepEqual(mentionOptions("pu"), []);
  assert.deepEqual(
    mentionOptions("", "", false).map(({ name }) => name),
    MENTION_COMMANDS.map(({ name }) => name).filter((name) => name !== "task"),
  );
});

test("taskCommand extracts a note only after a leading command token", () => {
  assert.deepEqual(taskCommand("/task"), { note: "" });
  assert.deepEqual(taskCommand("/TASK focus on the board"), {
    note: "focus on the board",
  });
  assert.deepEqual(taskCommand("/task\nfocus on the board"), {
    note: "focus on the board",
  });
  assert.deepEqual(taskCommand("  /task  focus  "), { note: "focus" });
  assert.equal(taskCommand("/tasking"), null);
  assert.equal(taskCommand("/task,"), null);
  assert.equal(taskCommand("please /task this"), null);
  assert.equal(taskCommand("explain /task"), null);
  assert.equal(taskCommand("/push"), null);
  assert.equal(taskCommand("/queue"), null);
});

test("inserting a command replaces the typed token and leaves a space", () => {
  const mention = activeMention("plan /ar a worker", 8);
  assert.ok(mention);
  assert.deepEqual(insertMention("plan /ar a worker", mention, "arch"), {
    value: "plan /arch a worker",
    caret: 11,
  });
  // Text right of the caret belongs to the token and is replaced too.
  const inside = activeMention("/arch worker", 4);
  assert.ok(inside);
  assert.deepEqual(insertMention("/arch worker", inside, "arch"), {
    value: "/arch worker",
    caret: 6,
  });
});

test("the desktop catalog matches the backend registry", () => {
  const rust = readFileSync(new URL("../../core/src/chat/mentions.rs", import.meta.url), "utf8");
  const names = [...rust.matchAll(/name: "([a-z0-9-]+)"/g)].map((match) => match[1]);
  assert.deepEqual(MENTION_COMMANDS.map((command) => command.name).sort(), names.sort());
});
