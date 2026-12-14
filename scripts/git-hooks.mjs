// Point git at the tracked hooks directory. Git has no hook for `clone`, so the
// install lifecycle script is the only moment a fresh checkout can be wired up;
// every package that can be installed on its own runs this from `prepare`.
// node_modules may also be installed outside a checkout (CI cache, tarball), so
// a missing .git is not an error.
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
if (!existsSync(resolve(root, ".git"))) process.exit(0);

const config = [
  ["core.hooksPath", ".githooks"],
  ["commit.template", ".gitmessage"],
];

for (const [key, value] of config) {
  try {
    execFileSync("git", ["-C", root, "config", key, value], { stdio: "ignore" });
  } catch {
    console.warn(`note: could not set ${key}; commit hooks stay disabled`);
    process.exit(0);
  }
}
