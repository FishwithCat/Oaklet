const LINK_SCHEME = /^[a-z][a-z0-9+.-]*:/i;
const LINE_SUFFIX = /^(.*):(\d+)(?:-(\d+))?$/;
// A bare name is usually a doc or config; source files normally come with a
// path. Keeping `Node.js` out matters more than linking a bare `App.tsx`.
const BARE_FILE =
  /\.(?:md|mdx|markdown|txt|json|jsonc|ya?ml|toml|lock|csv|pdf|html?|css|scss|sass|less|xml|svg|png|jpe?g|gif|webp|ini|conf|cfg|env|sql|sh|bash|zsh|ps1)$/i;
const PATH_FILE =
  /\.(?:md|mdx|markdown|txt|json|jsonc|ya?ml|toml|lock|csv|pdf|html?|css|scss|sass|less|xml|svg|png|jpe?g|gif|webp|ini|conf|cfg|env|sql|sh|bash|zsh|ps1|ts|tsx|js|jsx|mjs|cjs|rs|py|go|java|kt|swift|cs|rb|php)$/i;

/** A workspace-relative file, optionally pinned to a line or line range. */
export type FileTarget = {
  path: string;
  line?: number;
  endLine?: number;
};

/**
 * Turn a markdown link into a workspace-relative file target, or null when the
 * link is not a plain relative path (external URL, anchor, absolute path, or
 * one that climbs out of the workspace). A `:line` or `:line-end` suffix is
 * split off so `Sources/App.swift:117-121` opens the file, not a missing name.
 * The Rust file command repeats the workspace check; this one keeps dead ends
 * out of the UI.
 */
export function workspaceFileTarget(href: string): FileTarget | null {
  const value = href.trim();
  if (
    !value ||
    value.startsWith("#") ||
    value.startsWith("/") ||
    value.startsWith("\\") ||
    LINK_SCHEME.test(value)
  ) {
    return null;
  }

  const withoutFragment = value.split(/[?#]/, 1)[0] ?? "";
  let decoded: string;
  try {
    decoded = decodeURIComponent(withoutFragment);
  } catch {
    return null;
  }

  const match = LINE_SUFFIX.exec(decoded);
  const rawPath = match ? (match[1] ?? "") : decoded;
  let line: number | undefined;
  let endLine: number | undefined;
  if (match) {
    line = Number(match[2]);
    if (line < 1) return null;
    endLine = Math.max(line, Number(match[3] ?? line));
  }

  if (rawPath.endsWith("/") || rawPath.endsWith("\\")) return null;
  const parts = rawPath.split(/[/\\]/).filter((part) => part && part !== ".");
  if (parts.length === 0 || parts.includes("..")) return null;
  const path = parts.join("/");
  return line === undefined ? { path } : { path, line, endLine };
}

/**
 * A path written as inline code, such as `TECH_STACK.md`, `src/main.ts`, or
 * `Sources/App.swift:117-121`. Agents name files in code spans far more often
 * than they write markdown links. The extension allowlist keeps
 * `React.Component` and `v1.2.3` plain.
 */
export function inlineCodeFile(text: string): FileTarget | null {
  if (/\s/.test(text)) return null;
  const target = workspaceFileTarget(text);
  if (!target) return null;
  const file = target.path.includes("/") ? PATH_FILE : BARE_FILE;
  return file.test(target.path) ? target : null;
}
