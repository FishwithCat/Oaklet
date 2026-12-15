<p align="center">
  <img src="packages/desktop/src/assets/oaklet-icon.png" width="170" alt="Oaklet logo">
</p>

# Oaklet

Oaklet is a desktop AI assistant for coding. Open a project folder and ask Oaklet
to explain code, fix a bug, or run tests. You can review its changes and return
to past conversations from the same app.

<p align="center">
  <img src="docs/screenshot.png" width="900" alt="Oaklet showing a chat, the files it read, and the message box">
</p>

## Install

Download the installer for your computer from [GitHub Releases](https://github.com/FishwithCat/Oaklet/releases/latest).

| System                                  | What to do                                                                                                                                    |
| --------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| macOS                                   | Open `_aarch64.dmg` for Apple Silicon (M-series) or `_x64.dmg` for Intel. Drag Oaklet into Applications.                                      |
| Windows 11 (64-bit, Intel or AMD)       | Run the `_x64-setup.exe` installer, then open Oaklet from the Start menu.                                                                     |
| Ubuntu 24.04 LTS (64-bit, Intel or AMD) | Download the `_amd64.deb` package. In the download folder, run `sudo apt install ./*_amd64.deb`, then open Oaklet from the applications menu. |

If macOS or Windows blocks the installer or first launch, see
[installer troubleshooting](CONTRIBUTING.md#installer-troubleshooting).

### Open a workspace from the terminal

- **macOS** — In **Settings → Commands**, click **Install oak commands**.
  `oak` and `oak-tui` are installed in `~/.local/bin`. If that directory is
  missing from your `PATH`, add `export PATH="$HOME/.local/bin:$PATH"` to your
  shell's startup file (`~/.zshrc` for zsh), then open a new terminal. If you
  move Oaklet.app, remove the old links in `~/.local/bin` and install the
  commands again.
- **Windows** — Add the folder containing `oak.exe` and `oak-tui.exe` to your
  user `Path` in **Edit environment variables for your account**, then open a
  new terminal.
- **Ubuntu** — The `.deb` package puts `oak` and `oak-tui` on your `PATH`.

Run `oak .` in your project, or run `oak "/path/to/My Project"` to open
another folder in the desktop app. Oaklet focuses the workspace window if it's
already open.

Run `oak-tui .` to work with the same agent, sessions, and settings in a
terminal instead: a full-screen transcript, a composer, and tool approvals.
It starts a new chat by default; use `/sessions` or `/resume <id>` to reopen a
stored one, and `/help` for the keys and commands. The terminal UI is
chat-only — use the desktop app for Files, Source Control, Terminal, and Queue.

## Start your first chat

1. On first launch, enter the API key from your model provider in
   **Settings → Model**. DeepSeek is selected by default. If you use another
   OpenAI-compatible provider, enter its **Base URL** and **Model**. Click
   **Test**, then **Save**.
2. Click the folder icon in the sidebar and choose your project folder. Oaklet
   opens it as a workspace in its own window.
3. Go to **Chat** and send a request such as “Explain what this project does
   and show me where to start.” When Oaklet edits files, expand the change
   cards in chat or open **Project → Changes** to review the edits.

Oaklet can run commands automatically by default. To review commands before
they run, turn off **Run commands without approval** in **Settings → Commands**.

## Work in a project

- **Chat** — Type `@` to choose a file, paste a screenshot, or type `/` to see
  available commands. Click **Stop** to cancel the current reply. To send a
  follow-up after it finishes, start the message with `/queue`. To turn the
  conversation into a multi-step queue task, see below.
- **History** — Press **⌘R** on Mac or **Ctrl+R** on Windows and Linux to reopen
  a saved chat. Your conversations stay available after you close the app.
- **Project** — Browse and edit files in **Files**, review uncommitted edits in
  **Changes**, and browse history in **Commits**. Select text and choose **Quote
  in Chat** to include it in your message. Use the sidebar branch menu to
  switch branches.
- **Terminal** — Run commands in your project. Use **Send to Terminal** on
  selected chat text to run it in the active terminal.
- **Architecture** — View project diagrams. To create one, click **Generate
  architecture**, then send the suggested message in **Chat**.

### Queue a multi-step task

When a discussion has produced a plan or a clear change list, turn it into a
queue task instead of implementing it in the same chat:

1. In **Chat**, start a message with `/task`. You can add a note to guide
   the breakdown, for example `/task start with the backend`.
2. With no note or follow-up message, Oaklet can queue a valid pending
   structured plan directly. Otherwise it asks the model to break down the
   discussion in the background, with up to three attempts for recoverable
   errors. You can keep chatting or click **Cancel** to stop task creation.
   The task appears in **Queue Task** in the sidebar. Review the objective,
   steps, files, verification, risks, and open questions before running it.
3. Select the task and click **Execute**. Oaklet creates a separate Git
   worktree and a new execution chat, then works through the steps in order.
4. Each completed step is committed automatically on the task branch. The
   board moves the step card to **Done** and shows the short commit SHA.
5. **Stop** pauses the task; **Continue** resumes it in the same worktree and
   chat. If Oaklet closes before a task finishes, the next launch marks it
   paused instead of leaving it running.

Queue tasks are listed newest first by creation time. Only one task runs at a
time in each project workspace.
An existing Plan in the chat is used as the basis for the breakdown. When a task
is done, click **Merge** in its header, choose a local target branch, and
confirm. The repository's default branch is preselected when available. A
branch checked out in another worktree is unavailable. The merge is local.
**Remove** deletes the task, its worktree, and its local branch.

`/task` is only available at the start of a message, outside a worktree chat,
and after the current reply has finished.

## Update Oaklet

Open **Settings → Updates** and click **Check for updates**. If a new version
is available, review the release notes and choose **Download and install**.
Reopen Oaklet once the update is installed. On Windows, close Oaklet first to
let the installer finish.

## Contribute

See the [contributor guide](CONTRIBUTING.md) for development setup, tests,
packaging, and technical reference. Oaklet is licensed under the
[Apache License 2.0](LICENSE).
