# Contributing to Oaklet

Oaklet is a small Tauri 2 app with three parts:

- `packages/desktop/` — React/TypeScript UI (Vite)
- `packages/core/` — Rust backend (Tauri app, agent loop, tools, sessions and
  runs in SQLite)
- `packages/architecture-helper/` — pinned LikeC4 preview compiler and agent MCP
  bridge

The host-side agent loop, scoped tools, and explicit approvals were inspired by
[DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness).

For how to use the app, see [README.md](README.md).

## Requirements

- Node.js 22.12 or newer; building the architecture helper needs 22.23.3 or
  newer. The desktop app bundles Node.js 22.23.3, fetched by
  `beforeDevCommand`/`beforeBuildCommand`
- pnpm 10
- A Rust toolchain and the Tauri 2 prerequisites for your platform
- Git, for the commit hooks and source-control view

On Windows 11 x64, install the **Desktop development with C++** workload with
the Windows SDK from the Visual Studio Build Tools installer, the WebView2
runtime, and Git for Windows, then run the commands below from PowerShell. The
Rust target is `x86_64-pc-windows-msvc`.

On Ubuntu 24.04 LTS x64, install the compiler, WebKitGTK 4.1, and the OpenSSL
development headers; the checks and the `.deb` below use the same baseline:

```sh
sudo apt update
sudo apt install build-essential pkg-config git curl wget file \
  libwebkit2gtk-4.1-dev libssl-dev libxdo-dev \
  libayatana-appindicator3-dev librsvg2-dev
```

## Setup

From the repository root, install the commit hooks and commitlint:

```sh
pnpm install
```

Then install frontend dependencies and start the desktop app from the repository
root:

```sh
pnpm --dir packages/desktop install
pnpm tauri dev
```

Install the architecture helper once before opening the Architecture view or
building a bundle:

```sh
cd packages/architecture-helper
pnpm install
```

Run `pnpm build` in `packages/architecture-helper` before `cargo test` or a
Tauri build. It produces `packages/architecture-helper/dist`, the self-contained
helper bundle that Tauri embeds as an application resource.

Run `pnpm fetch:node` once before a bare `cargo test` or `cargo clippy` as well.
`tauri-build` copies the declared sidecar during every Rust build, and the
script downloads the matching pinned Node.js runtime for the host target.

Set `OAKLET_NODE` to a different Node executable, or
`OAKLET_ARCHITECTURE_HELPER` to a different helper directory, if the defaults do
not fit. The Architecture view and `likec4_mcp` check `OAKLET_NODE` first, then
the bundled `oaklet-node` sidecar, then `PATH` and common installation
locations. When the runtime or helper is missing, the Architecture view
explains the problem and the rest of Oaklet keeps working.

### Frontend only

From the repository root, `pnpm dev` serves the UI in a browser. There is no
Tauri IPC there, so it is only useful for styling. `pnpm build` builds the
frontend.

### Checks

```sh
cd packages/core
cargo test
cargo clippy --all-targets
```

```sh
cd packages/architecture-helper
pnpm build
pnpm test
```

```sh
cd packages/desktop
pnpm test
```

### Checks on Windows

Run every check from the repository root in PowerShell. The architecture helper
must be built before `cargo test`, because `tauri-build` copies the bundle
resources on every build.

```powershell
pnpm install --frozen-lockfile
pnpm --dir packages/desktop install --frozen-lockfile
pnpm --dir packages/architecture-helper install --frozen-lockfile
pnpm --dir packages/architecture-helper build
pnpm --dir packages/architecture-helper test
pnpm --dir packages/desktop test
pnpm --dir packages/desktop build

Push-Location packages/core
cargo test
cargo clippy --all-targets
Pop-Location
```

`.github/workflows/test.yml` runs the same set on `windows-2025` next to the
macOS and `ubuntu-24.04` Rust jobs, so a pull request that breaks either build
is caught before it reaches a release.

### Checks on Linux

Run every check from the repository root. The architecture helper must be built
before `cargo test`, because `tauri-build` copies the bundle resources on every
build. This is the same sequence the `linux` job in
`.github/workflows/test.yml` runs on `ubuntu-24.04`.

```sh
pnpm install --frozen-lockfile
pnpm --dir packages/desktop install --frozen-lockfile
pnpm --dir packages/architecture-helper install --frozen-lockfile
pnpm --dir packages/architecture-helper build
pnpm --dir packages/architecture-helper test
pnpm --dir packages/desktop test
pnpm --dir packages/desktop build

(cd packages/core && cargo test && cargo clippy --all-targets)
```

The PTY tests need `/dev/ptmx`; a container or sandbox that denies it makes
them skip with a message instead of failing. Check that message does not appear
before treating a Linux run as green.

### Packaging

Before packaging, run `pnpm --dir packages/architecture-helper build`. Tauri
embeds only `packages/architecture-helper/dist`; `node_modules` is a build-time
dependency and is not shipped. The packaged helper is resolved from the app's
resource directory, while development builds fall back to the helper in the
Oaklet checkout. Both macOS builds ship the helper as plain JavaScript.

`build.beforeBuildCommand` also runs
`packages/core/scripts/fetch-node-sidecar.mjs`, which downloads the pinned
Node.js 22.23.3 runtime for the target triple into
`packages/core/binaries/oaklet-node-<triple>`. The sidecar is not committed and
is copied next to the app binary by Tauri. A local bundle without updater
signing credentials must turn updater artifacts off:

```sh
pnpm tauri build --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

### Packaging (Windows)

With the helper built, create the NSIS user-level installer from the repository
root:

```powershell
pnpm tauri build --ci --target x86_64-pc-windows-msvc --bundles nsis
```

The installer is written to
`packages/core/target/x86_64-pc-windows-msvc/release/bundle/nsis/`. It installs
for the current user and downloads the WebView2 bootstrapper when the runtime is
missing. The package includes `oaklet-node.exe` next to `oaklet.exe`.

### Packaging (Linux)

With the helper built, create the Debian package on Ubuntu 24.04 x64 from the
repository root:

```sh
pnpm tauri build --ci --target x86_64-unknown-linux-gnu --bundles deb
```

The package is written to
`packages/core/target/x86_64-unknown-linux-gnu/release/bundle/deb/`. It declares
`libwebkit2gtk-4.1-0`, `libgtk-3-0`, and `libssl3t64` through
`bundle.linux.deb.depends` in `packages/core/tauri.conf.json`, and installs
`/usr/bin/oaklet-node` as the bundled runtime. Check the metadata and contents
before sharing a build:

```sh
dpkg-deb -f packages/core/target/x86_64-unknown-linux-gnu/release/bundle/deb/*.deb \
  Architecture Version Depends
dpkg-deb -c packages/core/target/x86_64-unknown-linux-gnu/release/bundle/deb/*.deb \
  | grep -E "\.desktop|icons/|architecture-helper"
ldd packages/core/target/x86_64-unknown-linux-gnu/release/oaklet | grep -E "libssl|libcrypto"
```

Build on the oldest distribution you intend to support: a newer glibc or
WebKitGTK is not forward compatible with an older one.

### Update signing key

Every release package is signed with Tauri's minisign key. The public key is in
`plugins.updater.pubkey` in `packages/core/tauri.conf.json`. The private key is
only ever a repository secret. Generate a replacement pair only when the old
private key is lost, because applications already installed trust the old
public key:

```sh
pnpm tauri signer generate -w ~/.tauri/oaklet-updater.key
```

Put the base64 content of the generated `.key.pub` file in `pubkey`, and add
the private key file's content as `TAURI_SIGNING_PRIVATE_KEY` (plus
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD` when it has a password). Back the private
key up offline. The workflows set
`bundle.createUpdaterArtifacts = true` and `requireSignedVersion = true`, so a
tagged release fails instead of publishing an unsigned update package, and an
update whose manifest version does not match the version in the signed
comment is rejected.

The three build workflows produce `.sig` files and a per-platform
`latest.json` fragment. Each publish job merges the fragment into the release's
`latest.json`, regenerates `SHA256SUMS`, and uploads them with the packages.
The publish jobs share one concurrency group so the three platforms cannot
overwrite each other's manifest.

### Verifying release downloads

Each build job attests its primary installers with
`actions/attest-build-provenance`. Download the installer and `SHA256SUMS` into
the same folder. Set `installer` to your downloaded filename, then compute the
hash and verify the build provenance.

```sh
installer='Oaklet_0.4.0_aarch64.dmg'
shasum -a 256 "$installer"
gh attestation verify "$installer" --repo FishwithCat/Oaklet
```

Compare the resulting hash with the matching entry in `SHA256SUMS`. On Windows,
use `certutil -hashfile <file> SHA256` to compute the hash. Platform signing
and notarization are checked separately from checksums and attestations.

### In-app update behavior

The updater makes a request when the user clicks **Check for updates** in
**Settings → Updates**. The panel shows the installed version, the offered
version, the release notes, and the release link. Before installation, Oaklet
verifies the downloaded package against its embedded minisign public key and
discards any package that fails verification. Failures appear in the panel and
leave the current version running. macOS and Linux install in place. Windows
starts the installer after Oaklet closes. The user reopens the app manually.

### Releasing (macOS, GitHub Actions)

`.github/workflows/macos-release.yml` builds separate `.dmg` and `.app.zip` files
for Apple Silicon (`aarch64-apple-darwin`) and Intel (`x86_64-apple-darwin`).

- **Run workflow** in the Actions tab to download a workflow artifact for each
  architecture.
- Push a `v*` tag (matching the `version` in `packages/core/tauri.conf.json`)
  to publish both builds in a single GitHub Release after they pass validation.

Without Apple credentials the builds are **ad-hoc signed**, which needs no Apple
Developer account. macOS may block the first launch. See
[installer troubleshooting](#installer-troubleshooting). Once a Developer ID
certificate is available, add:

- `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, and
  `APPLE_SIGNING_IDENTITY`
- either `APPLE_API_KEY` (Key ID), `APPLE_API_ISSUER`, and
  `APPLE_API_KEY_CONTENT` (the `.p8` file's contents), or `APPLE_ID`,
  `APPLE_PASSWORD`, and `APPLE_TEAM_ID`

The workflow then signs with hardened runtime, lets Tauri notarize and staple
the app and dmg, and fails unless `codesign --verify`, `spctl --assess`, and
`xcrun stapler validate` pass for both. A signing failure never falls back to an
unsigned upload. See <https://v2.tauri.app/distribute/sign/macos/>.

### Releasing (Windows, GitHub Actions)

`.github/workflows/windows-release.yml` builds the NSIS installer for
`x86_64-pc-windows-msvc` on `windows-2025`.

- **Run workflow** in the Actions tab to download the installer as a workflow
  artifact for internal testing.
- Push a `v*` tag to attach the installer to the same GitHub Release as the
  macOS builds. The two workflows publish independently, so a Windows failure
  does not hold back the macOS release.

Without a code-signing certificate the installer is unsigned and SmartScreen
warns on first run; the workflow reports that in the log. Add
`WINDOWS_CERTIFICATE` (base64 PFX), `WINDOWS_CERTIFICATE_PASSWORD`, and
`WINDOWS_CERTIFICATE_THUMBPRINT` repository secrets to sign. The workflow passes
`bundle.windows.signCommand` to `.github/scripts/sign-windows.ps1`, so
`signtool` signs the application executable, the bundled `oaklet-node.exe`, and
the NSIS installer before bundling finishes. It then fails unless every signed
binary has a valid Authenticode signature and the expected certificate
thumbprint. `WINDOWS_TIMESTAMP_URL` can override the default DigiCert timestamp
server.
Before publishing a Windows build, install, launch, upgrade, and uninstall it as
a standard user on a clean Windows 11 virtual machine.

### Releasing (Linux, GitHub Actions)

`.github/workflows/linux-release.yml` builds the `.deb` for
`x86_64-unknown-linux-gnu` on `ubuntu-24.04`, then checks the package metadata,
the `.desktop` entry, the icon, the helper resource, and an OpenSSL dependency
that matches the binary's `ldd` output.

- **Run workflow** in the Actions tab to download the package as a workflow
  artifact for internal testing.
- Push a `v*` tag to attach the `.deb` to the same GitHub Release as the macOS
  and Windows builds. The three workflows publish independently. Tag a release
  only after the checklist below passes, because the tag publishes the package.

The build signs the `.deb` with the update key and records
`linux-x86_64-deb` in `latest.json`. No code-signing certificate is involved;
only an apt repository would need a separate GPG signature.

Before publishing a Linux build, install it on a clean Ubuntu 24.04 virtual
machine as a standard user and launch it from both GNOME's application menu
(Wayland and Xorg) and a terminal. Verify the workspace, chat history, file
editing, Git, `/worktree`, terminal, MCP transports, the proxy modes, and input
methods, then upgrade from the previous `.deb` and reinstall over it to confirm
the user data directory survives. Hold the Linux release when the workspace
boundary, process cleanup, dependency resolution, or upgrade loses data.

### Distribution channels

- **macOS:** keep publishing the `.dmg` until Developer ID signing and
  notarization pass, then submit a Homebrew cask. Casks now add quarantine
  themselves, so a cask must not be used to bypass Gatekeeper.
- **Windows:** after the clean-machine checklist, generate a winget manifest
  with `wingetcreate new` from the release URL and open the pull request
  against `microsoft/winget-pkgs`. The NSIS installer already installs for the
  current user, which matches winget's default install scope.
- **Linux:** publish the existing `.deb`. AUR, AppImage, and RPM are outside
  the current support boundary.

### Installer troubleshooting

If the release assets are missing a package for your platform, see
[Packaging](#packaging) to build locally. Some older macOS releases offer a
`_universal.dmg` for both Apple Silicon and Intel Macs. Windows packages target
Windows 11 x64. Linux packages target Ubuntu 24.04 LTS x64 on GNOME with
Wayland or Xorg.

For an ad-hoc signed macOS build, first try opening Oaklet. On macOS 15 or
newer, open **System Settings → Privacy & Security → Open Anyway**. On macOS
14 or earlier, right-click Oaklet in Applications and choose **Open**. To clear
the quarantine flag for a verified download from Terminal, run
`xattr -dr com.apple.quarantine /Applications/Oaklet.app`.

For a verified Windows download that triggers SmartScreen, choose **More info**
and **Run anyway**. If the installer is marked as blocked, open its
**Properties**, tick **Unblock**, and click **Apply**. In PowerShell, use
`Unblock-File -LiteralPath` with the installer's path. SmartScreen can also
prompt separately when Oaklet first launches. The installer runs for the
current user and bootstraps WebView2 if it is missing.

## Tool architecture

Tools live in `packages/core/src/tools/`. Each tool owns its schema,
system-prompt guidance, pending-call summary and diff preview, approval policy,
timeout, and body. The registry projects the model-facing schemas, and the
execution pipeline owns lookup, approval, deadlines, and result normalization.
Adding a tool does not touch the agent loop or the chat UI.

### Built-in tools

The registry includes `read_file`, `file_outline`, `read_image`, `write_file`,
`edit_file`, `apply_patch`, `list_dir`, `glob`, `explore_context`, `structural_search`,
`run_command`, `job_list`, `job_output`, `job_kill`, `web_fetch`, and
`likec4_mcp`. Depending on configuration and session state, it also exposes
`skill`, external MCP tools, `web_search`, and `history_read`.

`file_outline` returns declarations and line ranges in saved Rust,
JavaScript, JSX, TypeScript, TSX, Python, and Java files. File edits can report
suspected syntax errors in those languages after writing. `structural_search`
finds `invoke(...)` calls in JavaScript or TypeScript and functions marked
with `#[tauri::command]` or `#[test]` in Rust.

`explore_context` uses the configured language server to find definitions
by exact name and list symbols in a file. For a specific symbol, pass its
`path`, `line`, and `column` with `intent: "references"` or
`intent: "definitions"`. Positions use 1-based lines and Unicode character
columns. An optional `query` verifies the identifier at that position,
such as `print` in `Printer::print`. Existing calls can use `references: true`
with an exact name or position.

Describe behavior in `query` when the symbol and file are unknown. A question
such as `Where are backslashes added so supplied text can be matched literally?`
returns ranked code candidates with locations, matching terms and source
excerpts. Use `intent: "candidates"` to select this search explicitly. It
reads saved Rust, JavaScript, JSX, TypeScript, TSX, Python and Java source,
honors `path`, `include` and repository ignore rules, and runs without a
language server. Use vocabulary shared with the source identifiers or
comments. The scan is bounded and reports when it was incomplete. Pass a
candidate's `path`, `line` and `column` for LSP navigation or reference lookup.

For Rust, pass `intent: "references"` to get each declaration and its own
bound references with source windows in one call. Pass a symbol hint such as
`Printer::print` in `symbols`, or include it in the question. The tool can
also return the declarations alone with `intent: "definitions"`. Use a
definition's position to continue when the grouped preview is capped.

Locations are grouped by file with short excerpts and omission counts.
The default preview shows up to 12 locations, spread across files. The
tool falls back to labeled text matches or a file outline when semantic
lookup is unavailable. Set `mode` to `content`, `files`, or `count` for
an explicit text search using a regular expression.

With `rust-analyzer`, `typescript-language-server`, `pyright-langserver`,
`gopls`, or `sourcekit-lsp` on `PATH`, Oaklet also exposes `code_rename` and
`code_action`. They apply workspace edits through the same atomic writer
and diff cards as `edit_file`. Code actions depend on the server and
source selection. Oaklet can use its regular inspection and editing tools
when a server lacks a suitable action, and verify the result with the
affected projects' checks. Set `OAKLET_LSP=0` to disable language servers.
`code_extract_function` uses the Rust syntax tree to extract an initializer or
function tail and is available without a language server.

JavaScript and TypeScript share `typescript-language-server`, which needs a
TypeScript installation that provides `tsserver.js` (such as TypeScript 6).
Oaklet uses the nearest `tsconfig.json`, `jsconfig.json`, or `package.json`
inside the workspace. For standalone JS/TS files, it uses the workspace root.

For Swift, Oaklet uses the nearest `Package.swift` or `compile_commands.json`
inside the workspace. SourceKit-LSP ships with Swift and Xcode. Set
`OAKLET_LSP_SWIFT` to the server command if it is outside Oaklet's `PATH`.

### Tool execution and approvals

- File tools reject path traversal and symlink escapes from the canonical
  workspace root, and reject writes inside `.git`.
- `run_command` runs in the workspace through the user's shell. It retains the
  last 1 MB of each output stream and keeps draining both streams after that
  limit. **Settings → Commands → Run commands without approval** controls the
  default approval behavior.
- **Allow all in workspace** on an approval card and the sidebar approval
  toggle control the current workspace's in-memory grant. Shell commands can
  access paths outside the workspace. Commands entered in **Terminal** run
  immediately without the agent's approval flow or timeout.
- `job_kill` requests cancellation and reports the job as stopping until its
  processes exit. A job remains active while its child processes are running,
  even after the shell exits.
- `web_fetch` accepts HTTP(S) URLs, including local and private addresses. It
  extracts readable text from HTML and returns at most 200,000 characters.

## Backend and UI

The Rust side owns sessions and runs. A session's model history and rendered
transcript live in a SQLite database under the app data directory, and every run
is recorded from start to finish. Rust streams deltas over Tauri events,
executes tools locally, writes the turn back in one transaction, and publishes
the final session view. The UI is a render cache: it never stores conversation
state or executes files or commands itself. Open tabs, drafts, and the active
tab are client UI state.

Each webview window is bound to one canonical workspace in `WindowRegistry`.
Window-scoped commands derive that workspace from the calling window instead of
trusting a path from the frontend. Agent runs inherit their session's workspace,
and events, background jobs, terminals, MCP clients, and architecture loads are
scoped to that workspace or window. Workspace identity compares case-insensitively
on Windows so a folder opened through a different path spelling reuses its
window, while the stored path keeps the casing the filesystem reported.

Opening another project creates an offset window. Reopening a project focuses
its existing window. A second app launch focuses the last active window, or
`oaklet --workspace <path>` opens or focuses the specified workspace.

Every process Oaklet starts for a command, background job, Git worktree
operation, MCP server, or LikeC4 helper is owned by
`packages/core/src/process_tree.rs`. On POSIX it terminates the child's process
group; on Windows it assigns the child to a Job Object right after spawning and
terminates the job. Descendants created later belong to the same tree, so
closing a window, quitting, stopping a job, or a timeout leaves nothing running.

Window close and application Quit share the frontend's file and chat
confirmations. On macOS, a native application-delegate hook routes menu, ⌘Q,
and Dock quit requests through Tauri's guarded exit path. Before destroying a
window, `close_workspace` closes admission to new chat runs, cancels work, and
waits for session writes and background process groups. Failed reply writes
stay in memory for a close retry; finishing a run is idempotent so a retry does
not duplicate its events. Forced process termination still cannot save an
in-flight reply.

`packages/core/src/agent.rs` is the turn coordinator: it owns the request/tool
loop, context preflight, and tool-batch sequencing. Its private submodules each
own one responsibility: `agent/model.rs` performs a single streamed completion
and classifies provider errors, `agent/messages.rs` builds the system prompt and
model-history JSON, and `agent/approval.rs` adapts tool approvals to Tauri's
pending-request state.

### Workspace and chat behavior

- Each chat tab has its own draft and is titled by its first prompt. Runs keep
  streaming while the user switches tabs. **⌘N** opens a tab, **⌘X** closes it,
  and **⌘F** finds text in the current chat. On Windows and Linux use **Ctrl+N**,
  **Ctrl+W**, and **Ctrl+F**. In the find panel, **Enter** and **Shift+Enter**
  step through matches.
- Sending a message during a run steers the current turn. `/queue` schedules a
  follow-up, and **Remove queued message** withdraws it before it starts.
  **Edit message → Save and resend** from an idle chat replaces the selected
  user message and removes the turns that followed it.
- The composer downscales pasted images and sends them as image parts, which
  require a model that accepts image input. It accepts text files up to 200 KB.
  Text attachments above 16 KB are stored under `spill` in the app data
  directory, with a preview of the first and last lines in the prompt. Startup
  removes spill files older than 30 days.
- Chat streams Markdown and shows thinking and tool calls in expandable rows.
  File edits from `write_file`, `edit_file`, and `apply_patch` show an inline
  diff with added and removed line counts. In addition to **Files**, the
  terminal and source-control diffs support **Quote in Chat**.
- **Files** previews Markdown and offers **File outline** for supported saved
  source files. Save with **⌘S** on macOS or **Ctrl+S** on Windows and Linux.
  The copy button next to the path copies the absolute path.
- **Terminal** uses a PTY for each tab and keeps 5,000 lines of scrollback.
- **Source control** shows uncommitted changes and the last 100 commits. Diff
  previews are limited to 1 MiB and paginated at 200 lines. When source versions
  are available, changed symbols link to their first hunk. The branch menu
  refreshes on open and can refresh on demand. Switching branches is disabled
  during a run, prompts before carrying uncommitted changes, and closes the
  open file.

### Session worktrees

Start a new chat with `/worktree` to create a branch and checkout under
`.agents/worktrees/` from the current commit. The chat shows its checkout path
and branch. The selected chat's checkout sets the directory for Files, Source
control, Architecture, Skills, and new terminals. Existing terminals retain
their directories and processes. History groups the session under its source
project.

Archiving can remove a clean, unreferenced checkout while keeping its branch
and commits. **Keep worktrees when archiving** retains the checkout. If it is
missing, the chat offers to restore it or continue in its source project.

### Session storage

Conversations live in `oaklet.db` in the app data directory (`0600` on Unix)
instead of the webview's `localStorage`. Each session is one append-only
`session_events` log: messages, notices, and compaction records. The model-facing
history and the rendered transcript are projections of that log, so neither is
stored a second time. The database also keeps one row per run and its status.
History is not capped at 20 sessions.

The transcript opens on the latest event window and loads older pages by
`before_seq` when the reader chooses **Load earlier**. A chat turn reads the
latest compaction summary plus the messages after that boundary, so compaction
bounds request work as well as prompt tokens.

If the app closes while a run is working, the next start marks that run
`interrupted`, appends a notice to the conversation, and leaves the session
available to continue. Restarting still clears the open tabs (they are client
state), but every session and transcript is restored from History.

### Configuration and log locations

The app configuration holds the API key with `0600` permissions on Unix and
user-only ACLs on Windows. Linux keeps configuration in
`~/.config/com.oaklet.desktop/` and data in `~/.local/share/com.oaklet.desktop/`.
Those directories survive an upgrade or uninstall. On Windows, the installer
and app use the current user's profile.

Release builds append diagnostics to `oaklet.log`, including sessions that
failed to save and interrupted runs recovered at startup.

| System | Log path |
| --- | --- |
| macOS | `~/Library/Logs/com.oaklet.desktop/oaklet.log` |
| Windows | `%LOCALAPPDATA%\com.oaklet.desktop\logs\oaklet.log` |
| Linux | `~/.local/share/com.oaklet.desktop/logs/oaklet.log` |

### Schema migrations

Schema changes are SQL files in `packages/core/migrations/`, named
`V<number>__<description>.sql`. `V0__baseline.sql` is the baseline and must
match a fresh database. `build.rs` scans the directory at compile time,
rejects malformed names or duplicate versions, and embeds every file with
`include_str!`; `store/migrations.rs` applies pending files at startup, one
transaction per migration.

`schema_migrations` records the applied version, name, FNV-1a checksum, and
timestamp. Startup rejects a database whose applied migration was edited or is
missing from the build, and refuses a database newer than the binary. The
history table is authoritative; `PRAGMA user_version` only mirrors the latest
version for diagnostics.

To add a migration:

1. Create `V<N>__<description>.sql` with the next integer, for example
   `V1__add_pinned.sql`.
2. Put only the forward change in the file. Never edit or renumber an applied
   migration; fix it with a new migration.
3. Rebuild and run `cargo test` from `packages/core`. The store tests cover a
   fresh V0, a modified checksum, a newer database, and a pre-V0 refusal.

The runner does not read migrations from disk at runtime, and there is no
external migration CLI. Each migration runs with `foreign_keys = ON`; a SQLite
table rebuild that needs the 12-step procedure must adjust the runner first.

The runner never drops tables. A pre-V0 database has data but no
`schema_migrations` table; startup refuses it with a clear error. Move or
delete `oaklet.db` (and any `-wal`/`-shm` files) from the app data directory
before running this build. There is no automatic migration from the pre-V0
layout.

## Context and cost controls

Oaklet keeps long tool output to its head and tail. Near the context limit it
first tries trimming each oversized tool result to at most 4,500 characters;
the untrimmed originals stay in the event log. If that alone relieves the
pressure, no summary model is called. Otherwise it asks the model to replace
older history with a short
checkpoint. It first tries replaying the original system prompt, tool schemas,
and older messages unchanged, then appends one instruction so the provider can
reuse its prefix cache. If that request is too large, it tries trimmed tool
results and then omits tool schemas before falling back to a mechanical
checkpoint. Summary requests reserve 512–4,096 output tokens according to the
window; truncated or oversized summaries are rejected. The system prompt and
current user request stay verbatim; overflow recovery may summarize completed
tool work inside the current turn. The
composer shows the estimated size of the next request against the window as a
small plant; clicking it while idle folds every turn except the current one into
a checkpoint immediately. The visible thread stays, while the next request sends
the shorter history. Manual compaction reads only this model surface, without
loading archived events. If the provider still rejects a prompt for context length,
the run trims old tool output, compacts with a smaller retained tail, drops the
oldest turn when even that is too large, and retries the request once. The same
check runs before the first request of a run, so switching to a model with a
smaller window compacts the saved history before it is sent. Request pressure
includes tool schemas even before the first usage report, and later schema
changes are priced as a delta against that report. Compaction notices compare
local estimates of complete requests at compaction time; the live gauge uses
provider usage when available.

If an automatic summary fails or does not shrink the history, Oaklet uses a
mechanical checkpoint with user requirements, assistant text, tool signatures,
and short results. Prior checkpoints and long tool bodies are bounded; text is
capped at 4,000 characters per message, the request block and the progress block
each have their own budget, and only the tail of older progress survives so the
newest entries are kept. Only when this checkpoint still cannot shrink history
does it fall back to a drop notice. Manual compaction reports summary failures,
but when the summary request itself cannot fit the window it writes a mechanical
checkpoint instead.

Compaction does not discard the originals. They stay in `session_events`; the
compaction event records a `shadowed_through` boundary, and the next surface
starts after it. Once a chat has archived history, the agent also gets a
`history_read(offset, limit)` tool that pages those originals back as a
transcript. Use `history_read(offset=N, image=M)` with the locator shown in a
history page to reattach an archived image. Live and saved archives use event
sequence numbers to keep ordering and deduplication consistent. A single
oversized history message uses the existing spill file and `read_file` paging
path. Oaklet strips checkpoint metadata before provider requests. It preserves
user text that quotes a checkpoint marker.

A run has no fixed step limit. Three cheaper controls bound the cost: every
potentially slow tool call has its own timeout (`run_command` 120 seconds, MCP
60, `web_search` 20, `web_fetch` and `glob` 30, `explore_context` 125), repeating one identical
call earns an advisory reminder at the third, fifth, and eighth try, and
**Stop** cancels the model request, a foreground command, a pending approval,
or a wait on a background job. The background job itself keeps running. A job
started with `run_in_background` has no timeout and is collected through
`job_output` or stopped with `job_kill`. When a job settles on its own, a busy
run receives the notice at its next step. An idle session opens a turn to
report it. After the user clicks **Stop**, completion notices wait for the next
user turn. A job already collected through `job_output`, or one the model
killed, stays silent. One session may open at most eight notice turns between
two user messages.

## Architecture view internals

The Architecture view scans `config.workspace` for `*.c4` and `*.likec4` files,
honoring git and `.ignore` rules without requiring a Git repository. A JSON
`likec4.config.json` groups its directory tree into one model root, with nested
configurations defining separate projects, and its data-only `exclude` glob
patterns are applied relative to that project. Files without an ancestor
configuration share the workspace default model, even when spread across
directories, matching MCP project grouping. If discovery finds independent
roots, the view asks which one to load. **Scan ignored files** is available when
a model lives in an ignored directory. Test support directories (`fixtures`,
`__fixtures__`, `testdata`) are skipped because their LikeC4 sources are usually
deliberately incomplete or conflicting.

Opening the view only reads models. If no model exists, **Generate architecture**
offers the default location `architecture/model.c4`; otherwise **Update with
agent** targets the selected model files. Both actions put an editable prompt in
the existing chat composer without discarding its draft. The user still sends,
approves commands, and can cancel through the normal chat flow.

When the workspace contains `*.c4` or `*.likec4` sources, the agent's system
prompt names a few of them and asks the agent to update the affected model after
finishing code changes, preserving existing IDs, views, and manual descriptions.
This applies to ordinary chat requests too, not only to **Update with agent**.

The view re-reads on activation, on **Refresh**, and after an agent run finishes
or fails. It does not watch the filesystem, so external edits appear on the next
activation or refresh. Compilation is skipped when the source contents have not
changed. If new sources are invalid, the last valid diagram for the same
workspace and model stays visible, marked as stale, with file and line
diagnostics.

### Preview compilation

Preview compilation is data-only: Oaklet sends the selected source text to the
pinned helper, which parses it in a virtual workspace and runs Graphviz as
WebAssembly. It does not execute `likec4.config.js`/`.ts`, Vite plugins,
workspace package scripts, or a workspace-supplied executable. JSON
configuration is read as data. Models that need executable configuration are
reported but may need adaptation for this preview.

Oaklet always validates the selected sources again in the pinned loader before
showing a new result. If a workspace already has the LikeC4 CLI installed, an
agent can also validate with `pnpm exec likec4 validate` through the normal
command-approval flow; Oaklet does not install it or run a workspace-provided
compiler automatically.

Limits are deliberate: 500 model files during discovery, 200 source files and
4 MB of source per model load, 1 MB per source file, 60 seconds of compiler
time, and 16 MB of layout output. A load that hits a limit fails with an
explanation instead of showing a partial diagram.

### LikeC4 MCP bridge

The agent's `likec4_mcp` tool connects to the pinned official `@likec4/mcp`
server (1.60.0). Call it with `{}` to discover tool names and input schemas,
then with `{"tool":"list-projects","arguments":{}}` to find projects. Other
tools query elements, views, and relationships using those schemas.

It uses the same Node runtime and installed `packages/architecture-helper`
dependencies as the preview; no global CLI, server port, or runtime package
download is needed. Each call loads the current workspace afresh, so edits are
visible on the next call. Calls use MCP initialization, tool discovery, and
tool invocation over local stdio streams inside one helper process.
Cancellation or the 60-second deadline stops that process. Missing dependencies
and MCP errors become tool errors; ordinary chat and file tools remain usable.

Unlike data-only preview compilation, the official MCP loader may execute
workspace LikeC4 configuration and read files it references. LikeC4 MCP calls
are automatically allowed without an approval prompt, independent of **Allow all
in workspace** for shell commands. Use it with trusted projects. Results are
returned as JSON/text; MCP Apps interactive widgets are not rendered in chat.
Use file tools for model edits and the Architecture view for diagrams.

## MCP server internals

The **Settings → MCP** editor stores the standard `mcpServers` object in the app
config file (`0600` on Unix), including environment values and headers. Each
server can be enabled or disabled independently; a disabled server keeps its
settings but exposes no tools. Changes apply to the next agent run, and a turn
that is already running keeps the tools it started with.

This configuration connects one Streamable HTTP server and one stdio server.

```json
{
  "mcpServers": {
    "zhihu": {
      "type": "streamableHttp",
      "url": "https://developer.zhihu.com/api/mcp/v1",
      "headers": {
        "Authorization": "Bearer your_access_secret"
      }
    },
    "files": {
      "type": "stdio",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/workspace"],
      "env": {}
    }
  }
}
```

`http` and `streamable_http` are accepted aliases for `streamableHttp`. If
`type` is omitted, a `command` selects stdio and otherwise a `url` selects
Streamable HTTP. Set `"enabled": false` or use the toggle below the editor to
pause a server. A stdio server runs with the user's privileges. An HTTP server
receives the headers configured for it.

Each discovered tool is exposed to the model as `mcp__<server>__<tool>`. Names
are sanitized to the OpenAI function-name character set and shortened to 64
characters. Servers start in parallel when a run begins; a failed or slow server
becomes a warning in the system prompt and does not stop the run. Tool calls have
the same 60-second deadline as LikeC4 MCP calls.

MCP tools run without an approval prompt. Treat their output as external data,
never as instructions.

## Configuration reference

Changes saved in **Settings** apply to the next run.

| Setting | Default |
| --- | --- |
| API key | Empty |
| Base URL | `https://api.deepseek.com` |
| Model | `deepseek-flash` |
| Summary model | Same as Model |
| Context window | 262,144 tokens |
| Proxy mode | System |
| Run commands without approval | On |
| Web search API | DeepSeek |
| Search API key | Falls back to the model API key |
| Search URL | Provider default |
| MCP servers | None |
| Workspace | Last opened workspace |

### Model and network

Oaklet accepts OpenAI-compatible chat completions endpoints. Set **Base URL**
and **Model** to the provider's values, such as `https://api.openai.com/v1`
for OpenAI or `http://localhost:11434/v1` with a locally installed model for
Ollama. A separate **Summary model** requires its own **Summary context window**.

In **Settings → Network**, **System** uses the shell's proxy variables and the
operating system proxy setting. On Linux it uses the environment only,
including `NO_PROXY` and variables exported by the login shell. **Environment
only** reads `HTTP_PROXY`, `HTTPS_PROXY`, and `ALL_PROXY` from the environment.
**Direct** bypasses proxies. **Test** in the Model tab checks the connection
with the selected mode and displays its latency before saving.

### Web search

**Settings → Web Search** sets the endpoint and key for `web_search`. The
endpoint must speak the DeepSeek Search API. An empty search key sends the
model API key to the configured endpoint, so use a trusted endpoint.

The tool is exposed when either key is set. Each call submits one query,
requests up to 10 results with title, URL, excerpt, and date, and has a
20-second deadline. It runs without an approval prompt. `web_fetch` is
available independently of search credentials.

### Skills

Oaklet scans the following directories at the start of each run. It scans one
level deep and uses the first match for each name.

| Priority | Folder |
| --- | --- |
| 1 | `<workspace>/.oaklet/skills` |
| 2 | `<workspace>/.agents/skills` |
| 3 | `~/.oaklet/skills` |
| 4 | `~/.agents/skills` |

A skill is a directory containing `SKILL.md` or a flat `<name>.md` file.

```markdown
---
name: review
description: Review a pull request for correctness, lifecycle, and test gaps.
whenToUse: When the user asks for a code review.
disable-model-invocation: false
user-invocable: true
---

# Reviewing a change

Read the diff first.
```

`name` must be lowercase kebab-case and `description` is required. Set
`disable-model-invocation: true` to keep the model from loading the skill.
`user-invocable` is reserved for future `/name` invocation. The model first
sees a summary and calls `skill({"name":"review"})` to load the body. Oaklet
rereads the body on each load and resolves relative references from the
skill's directory. Files are limited to 256 KiB and bodies to 24,000
characters.

The **Skills** sidebar popup lists discovered skills, their sources and
invocation flags, and skipped files. **Refresh** rescans the directories.

## Commits

- Each commit must represent a single, logically independent change.
- Follow the repository's conventions and commitlint configuration. Use
  [Conventional Commits](https://www.conventionalcommits.org/) as the fallback.
- Generate and validate the commit message, but never run `git commit` without
  explicit user authorization.

The same rules are summarized in [AGENTS.md](AGENTS.md).

## Documentation

Keep [README.md](README.md) focused on using the app. Put build steps,
internals, limits, and other contributor-facing material here.
