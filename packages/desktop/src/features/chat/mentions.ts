import { matchFiles } from "../files/quick-open.ts";
import type { ChangeInfo } from "../source-control/git-model.ts";

/**
 * Slash commands offered by the composer.
 *
 * The backend recognizes the same names in `packages/core/src/chat/mentions.rs`
 * and decides what a command means; this list only drives completion and the
 * menu copy. `test/mentions.test.mjs` reads the Rust list and fails when the two
 * drift, so add a command to both places.
 */
export type MentionCommand = {
  name: string;
  description: string;
};

export const MENTION_COMMANDS: MentionCommand[] = [
  {
    name: "arch",
    description: "Plan an architecture change with a LikeC4 model diff",
  },
  {
    name: "worktree",
    description: "Start this chat in a new Git worktree",
  },
  {
    name: "queue",
    description: "Send after the current turn finishes",
  },
  {
    name: "commit",
    description: "Ask the agent to create a Git commit",
  },
  {
    name: "task",
    description: "Create a task from this chat",
  },
];

export type ActiveMention = {
  trigger: "/" | "@";
  /** Index of the character that opened the menu. */
  start: number;
  /** Index just past the token being replaced. */
  end: number;
  /** Text typed after the trigger. */
  query: string;
};

const TOKEN_CHAR = /[A-Za-z0-9-]/;
const FILE_TOKEN = /^@(?:"(?:\\[^\r\n]|[^"\\\r\n])*"?|[^\s"]*)/;

/**
 * The command or file reference the caret is inside, at the start of a
 * message or after whitespace.
 */
export function activeMention(text: string, caret: number): ActiveMention | null {
  if (caret < 0 || caret > text.length) return null;
  const before = text.slice(0, caret);
  const file = /(^|\s)@(?:"((?:\\[^\r\n]|[^"\\\r\n])*)|([^\s"]*))$/.exec(before);
  if (file) {
    const start = file.index + file[1].length;
    const token = FILE_TOKEN.exec(text.slice(start))![0];
    return { trigger: "@", start, end: start + token.length, query: file[2] ?? file[3] };
  }
  const match = /(^|\s)\/([A-Za-z0-9-]*)$/.exec(before);
  if (!match) return null;
  const start = caret - match[2].length - 1;
  let end = caret;
  while (end < text.length && TOKEN_CHAR.test(text[end]!)) end += 1;
  if (/^[./\\_]/.test(text.slice(end))) return null;
  return { trigger: "/", start, end, query: match[2] };
}

/**
 * Commands matching the typed prefix; an empty query lists everything.
 *
 * `/task` is only offered at the start of a message and never in a worktree
 * chat, where the queue is owned by the project checkout.
 */
export function mentionOptions(query: string, before = "", canPush = true): MentionCommand[] {
  const prefix = query.toLowerCase();
  const canCommit = before
    .trim()
    .split(/\s+/)
    .every((word) => !word || /^\/(?:queue|worktree)$/i.test(word));
  return MENTION_COMMANDS.filter((command) => {
    if (!command.name.startsWith(prefix)) return false;
    if (command.name === "task") return canPush && before.trim() === "";
    return command.name !== "commit" || canCommit;
  });
}

/**
 * The note after a leading `/task`, or null when the text is an ordinary
 * message. Mirrors `task_command_note` in `packages/core/src/tasks/push.rs`: `/tasking`,
 * `/task,`, and `please /task` are not commands.
 */
export function taskCommand(text: string): { note: string } | null {
  const command = "/task";
  const trimmed = text.trimStart();
  if (trimmed.slice(0, command.length).toLowerCase() !== command) return null;
  const rest = trimmed.slice(command.length);
  if (rest.length > 0 && !/^\s/.test(rest)) return null;
  return { note: rest.trim() };
}

export function fileMentionOptions(
  files: readonly string[],
  changes: readonly ChangeInfo[],
  query: string,
): string[] {
  const limit = 30;
  const unstaged = new Set(changes.filter(({ unstaged }) => unstaged).map(({ path }) => path));
  const untracked = new Set(
    changes.filter(({ status }) => status === "untracked").map(({ path }) => path),
  );
  const unstagedMatches = matchFiles(
    files.filter((path) => unstaged.has(path)),
    query,
    limit,
  );
  const untrackedMatches = matchFiles(
    files.filter((path) => untracked.has(path)),
    query,
    limit - unstagedMatches.length,
  );
  const others = matchFiles(
    files.filter((path) => !unstaged.has(path) && !untracked.has(path)),
    query,
    limit - unstagedMatches.length - untrackedMatches.length,
  );
  return [...unstagedMatches, ...untrackedMatches, ...others];
}

/** Replace the active token and leave the caret after its trailing space. */
export function insertMention(
  text: string,
  mention: ActiveMention,
  name: string,
): { value: string; caret: number } {
  const before = text.slice(0, mention.start);
  const suffix = text.slice(mention.end);
  const path =
    mention.trigger === "@" && /[\s\p{White_Space}"\\\p{Cc}]/u.test(name)
      ? // A directory name ending in whitespace can leave a slash at a command boundary.
        JSON.stringify(name).replace(/(?<=[\s\p{White_Space}])\//gu, "\\u002f")
      : name;
  const token = `${before}${mention.trigger}${path}`;
  // Keep the space the user already typed instead of doubling it.
  return {
    value: `${token}${/^\s/.test(suffix) ? "" : " "}${suffix}`,
    caret: token.length + 1,
  };
}
