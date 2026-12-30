<img align="right" src="assets/icon.svg" width="96" alt="Vellkite paper kite">

# Vellkite

A native desktop client for the [omo coding agent](https://github.com/code-yeongyu/oh-my-openagent) on **Windows and macOS**. Pick up a thread you started in the terminal, review the agent’s edits, and continue in the same project.

Vellkite is built with Rust and [GPUI](https://github.com/zed-industries/gpui). It runs on the `omo` you use in the terminal and is an independent project, not made or endorsed by the makers of omo.

[What you can do](#what-you-can-do) · [Quick start](#quick-start) · [Install](#install-and-update) · [Workspace](#workspace) · [Approvals](#control-what-the-agent-may-do) · [Shortcuts](#keyboard-shortcuts) · [Engine](#engine-and-sessions) · [Features and roadmap](FEATURES.md) · [Releases](https://github.com/nogai-nikita/omo-client-gpui/releases)

## What you can do

- **Continue any thread.** See which threads are working, waiting, or need an answer, also if they run in a terminal or in the OmO app.
- **Decide what the agent may do.** Choose an [approval mode](#control-what-the-agent-may-do) for each thread, and review what you always allowed.
- **Steer the work.** Send a follow-up during a turn, or a message for when the agent is done.
- **Try another way.** [Edit a message, fork the thread, or go back to an earlier branch](#review-the-agents-work).
- **Follow what happens.** Review edits, subagents, background jobs, and usage in one window.

## Quick start

You need Rust and `omo`, the terminal version of the agent. Vellkite uses it as its engine. If you don’t have `omo` yet, use its installer:

**PowerShell**

```powershell
irm https://get.omo.dev/install.ps1 | iex
```

**macOS**

```sh
curl -fsSL https://get.omo.dev/install.sh | bash
```

Vellkite 2.0.0 was tested with omo 5.1.203. If your version is older, run `omo update`.

You don’t need the OmO desktop app. If `omo` is missing but the app is installed, Vellkite uses the engine inside the app.

| Platform | Build requirements |
| --- | --- |
| Windows x64 | Rust via `rustup` and [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with **Desktop development with C++** |
| macOS on Apple silicon or Intel | Rust via `rustup`. If you installed `rustup` with Homebrew, add `/opt/homebrew/opt/rustup/bin` (Apple silicon) or `/usr/local/opt/rustup/bin` (Intel) to your `PATH`. |

> **Updating omo:** Open **Settings** with the gear button, and select **Check now**. On macOS, **Check for omo Updates** in the app menu does the same. This runs `omo update`, so it also updates the `omo` you use in the terminal. Vellkite never updates omo by itself. If you installed the `omo-ai` package from npm or Bun, it can be older than the version from the installer. In that case, Vellkite tells you to install omo from `get.omo.dev`.

To try Vellkite without installing it, run these commands in PowerShell or a macOS terminal:

```sh
git clone https://github.com/nogai-nikita/omo-client-gpui.git
cd omo-client-gpui
cargo run --release --locked
```

Select an existing thread, or choose a recent project on the start screen. **New thread** lists all projects, and you can also pick a folder. A new thread appears in the list after you send the first message.

> **Check your approval mode before you start.** It appears below the message box. In **Full access** and **Workspace**, the agent runs commands without asking. Unless your omo settings say otherwise, new threads start in **Full access**. For details, see [Control what the agent may do](#control-what-the-agent-may-do).

## Install and update

Run the installer from the repository root. Both scripts build a release version and open the installed app.

**Save any unsent drafts first.** The installer restarts Vellkite. Running tasks continue in the engine, but unsent messages are lost.

### Windows

```powershell
powershell -ExecutionPolicy Bypass -File .\install.ps1
```

The installer puts Vellkite in `%LOCALAPPDATA%\Programs\vellkite` and adds a Start menu shortcut.

### macOS

```sh
./install.sh
```

The default destination is `/Applications/Vellkite.app`. To install for your user only, run `./install.sh "$HOME/Applications"`.

On the first install, the script creates a local signing certificate so macOS can retain permissions across updates. Its keychain lives in `~/Library/Application Support/omo-client-gpui/signing`.

### Updating an existing installation

Run `git pull`, then rerun the same installer. If you used **omo client**, the previous name for Vellkite, the installer replaces the old app. Your settings stay in the `omo-client-gpui` directory.

## Workspace

The Graphite interface keeps the conversation in the center, threads on the left, and project status on the right. It follows your system’s light or dark appearance. Color has a meaning: it marks code, changed lines, and the status of a thread.

### Find and organize threads

- **Search** matches titles, projects, and messages, including those in done threads. It skips tool output. Use ↑ and ↓ to highlight a result and Enter to open it. Escape clears the query; press it again to return to the composer.
- **Find in messages** (the magnifying glass in the conversation header) searches this thread’s messages rather than the thread list. Use ↑ and ↓ to move between matches. Escape returns to the composer.
- **Drafts** keeps new threads that you leave before sending the first message. Drafts are lost when you quit Vellkite.
- **Group by project** with the folder button beside Search. The calendar button switches back to date groups. Pinned threads stay at the top.
- Right-click a thread, or point to it and select **…**, to **Pin**, **Rename**, or **Archive** it, or mark it **Done**. **Reset title** restores the original title. Pins are local to Vellkite.
- **Automatic titles** replace the first message as the title after your third message, or as soon as the thread has a goal. A new goal brings a new title. Titles that you choose stay, here or in the terminal, and after **Reset title** the thread keeps its original title.
- To bring a thread back, select **Reopen** or **Unarchive**, or send it a message. Done and archived threads are at the end of the list.
- **Titles, Done, and archived threads are shared with omo.** Vellkite saves them in omo’s own files, and shows changes that you make in the terminal. If omo can’t save a title or **Done**, Vellkite tells you and keeps it for itself. Titles that you chose before Vellkite shared them stay local until you rename the thread again.
- **Status** shows which threads are working, waiting, paused, or need an answer, also if they run in a terminal or in another app. Each status has its own icon and color. Threads that need an answer are at the top, under **Needs you**. A new engine can take a few seconds to appear.
- **Notifications** tell you when a thread that you aren’t looking at finishes or needs an answer, also if another app runs it. For threads in a terminal, look there. Select a notification to open the thread, or look for a bold title in the list. Notifications stop when you quit Vellkite.

On macOS, allow notifications when prompted. When running from Cargo rather than the installed app, notifications may appear under **Script Editor** and won’t open the thread when clicked.

### Write a message

Open the model picker to search by model or provider. Star a model to keep it in **Favorites**. Vellkite remembers the last four selections and lists favorites only once. Use the thinking menu to adjust the level for this thread. It has a brain icon, which is all that you see in very narrow layouts.

For models of a ChatGPT subscription, the lightning button turns fast mode on or off. omo remembers your choice for the model, in all threads.

| Control | What it does |
| --- | --- |
| Bookmark · **Prompts** | Save the current message as a reusable prompt, or insert a saved prompt at the cursor. |
| Paperclip · **Attach files** | Choose files. You can also paste images or drop files onto the window. |
| Up arrow · **Send** | Send a message. During a running turn, **Steer** queues your follow-up for the working agent. |
| **Later** | Send a message that the agent gets only when it’s done. Press ⌘Enter on macOS or Ctrl+Enter on Windows. |
| **Stop** | Interrupt the current turn and pause the thread. The button stays in the corner of the message box while the agent works. Closing a preview or search with Escape does not interrupt the agent. |
| **Resume** | Continue a paused thread without a new message. |

Images can total up to **11 MiB per message** across PNG, JPEG, GIF, and WebP files. For other files and folders, Vellkite inserts a local path for the agent to read. You can keep typing while files load. **Cancel** stops pending reads and keeps completed attachments.

The agent gets a follow-up after its current step. Until then, the message waits above the message box, where you can edit or remove it. You also see the images that you sent with it from this window. It joins the conversation once the agent has it. If you select **Stop**, queued messages wait until you continue the thread.

While a thread is paused, background commands and goals can’t start the agent. Their updates wait, and the agent gets them when you send a message or select **Resume**.

Type `$` to choose a skill or `/` at the start of a message to choose a command. The commands that Vellkite has its own view for come first. Press Tab or Enter to accept a suggestion.

When the agent finishes, the empty message box proposes what you may want to say next. Press Tab to use the proposal, or type your own message.

> **Usage:** Each proposal and automatic title is a short extra request to the thread’s model, with up to 6,000 characters from the end of the conversation. These requests count toward your usage.

| Example | Action |
| --- | --- |
| `/model` | Choose a model. |
| `/thinking` | Choose a thinking level. |
| `/tree` | Go back to an earlier branch of the thread, from before you changed a message. |
| `/trust` | Choose whether omo loads the skills and settings of this project. |
| `/login` | Manage accounts and API keys. |
| `/mcp` | Show the extensions and MCP servers that omo loaded. |
| `/compact keep the API decisions` | Summarize the thread and specify what to preserve. |
| `/goal get the test suite passing` | Give the agent a goal to work toward. |

### Control what the agent may do

To change the approval mode for a thread, select the mode below the message box:

| Mode | Without asking | Asks before |
| --- | --- | --- |
| **Full access** | Everything | Nothing |
| **Workspace** | Reads and edits files, and runs commands | It uses files outside the project |
| **Auto** | Reads and edits project files, and runs a few commands that only read | Most commands, and anything outside the project |
| **Accept edits** | Reads and edits project files | It runs commands or uses files outside the project |
| **Read only** | Reads project files | It edits files, runs commands, or uses files outside the project |
| **Ask** | Nothing, unless your omo settings allow it | Each action |

Permission rules in your omo settings can allow or refuse more than the mode does. The modes decide when the agent asks. They aren’t a sandbox.

Threads from the OmO app start with the mode you chose there. Other threads use your omo settings. Vellkite remembers the mode you select until you change the thread’s mode in the OmO app. A new mode doesn’t answer a question that’s already open.

When the agent asks, Vellkite shows the command or code, or the file and the lines that would change, and what **Allow always** covers. If omo doesn’t say what would change in a file, the question tells you. To answer from the keyboard, press ⌘⇧A or Ctrl+Shift+A for **Allow once**, or ⌘⇧D or Ctrl+Shift+D for **Deny**. The keys work once the question has been in view for half a second. Escape doesn’t stop the agent while it asks something. For code, that can be all code in the project. To see or remove what you always allowed, open the approval mode menu and select **Always allowed in this project…**. **Deny** can also refuse other requests that are waiting. The question says so if it does. If omo waits only for a limited time, the question says until when. Vellkite hides passwords and keys that a tool asks for while you type them.

If a project brings its own skills, settings, or extensions, Vellkite asks whether you trust it. **Trust only projects you know**, because these files can run commands on your computer. Until you trust the project, omo skips or limits them. Your answer also applies to omo in the terminal. To change it, use `/trust`.

### Review the agent’s work

Each assistant turn starts with the kite logo. Progress updates use quieter text than final answers. Expand the timing line below a reply to see token usage, caching, and speed when available. The view follows live work until a reply outgrows it, then stops with the start of the reply at the top. After that, it moves only when you do. **Jump to latest** returns to live output. If a new reply came in the meantime, the button reads **New reply** and goes to its start.

Select a **step count** to expand the activity between replies. Failed steps, HTML pages, and a compact image gallery stay visible when the group is closed. Select a step for its command, output, or diff. **Open** shows the available text in a full-window viewer. Code in a reply gets its colors when the reply is complete.

Select a thumbnail to inspect an image. Use ← and → to browse, scroll to zoom, drag to pan, and press `0` to fit. The viewer also has **Copy** and **Save as…** controls. Press Escape to close it.

Hover over a reply or code block to copy it. Hover over your message to copy it, or to do one of the following:

- **Edit** (the pencil) replaces the message and everything after it, and the agent answers the new text. Files that the agent changed stay as they are. omo keeps the replaced messages in the thread’s file. To go back to them, use `/tree`.
- **Resend** sends the message again at the end of the thread.
- **Fork** opens a copy of the thread that ends before the message, with its text in the message box. The original thread doesn’t change. To copy a whole thread, select **Fork** in the thread’s menu.

To change what the agent said, hover over the line below its reply and select **Edit reply**. The agent continues from your text when you send the next message. Finish or clear your draft before you edit.

To open a file that a reply names, select its link. If the path isn’t a link, hold ⌘ on macOS or Ctrl on Windows, and click it. Vellkite shows text files and images. Other files and folders appear in Finder or File Explorer. If the agent made an HTML page for you, **Open in browser** shows it.

To save a thread as a file, open its menu and select **Export as web page…** or **Export as JSONL…**.

### Recover from problems

- **The provider doesn’t respond:** after 15 seconds of silence, the message box shows since when. You can wait or select **Stop**.
- **A model request fails:** omo may repeat it or switch to a fallback model. The thread shows when the next try starts and which model answers. To stop waiting, select **Cancel**. If the reply still fails, **Retry** asks for it again without repeating your message in the thread.
- **The connection ends:** the message box says why. Select **Details** for what omo reported, or **Reconnect** to try again. If the engine didn’t confirm your last message, Vellkite asks whether the engine has it and sends it again only if it’s missing. If the engine can’t tell, Vellkite warns you, and you decide.
- **Vellkite closes before the engine confirms a message:** open the thread again. If the engine didn’t get the message, it’s back in the message box, and Vellkite doesn’t send it by itself.
- **omo can’t save messages:** the thread warns you, for example if the disk is full.

### Monitor a project

The right panel shows the working folder, Git branch, and changed file count. Select the count to see all changes since the last commit in one diff, including new files, whoever made them. The sections below it reflect what’s happening in the thread:

| Section | What you can do |
| --- | --- |
| **Context** | Compare the current context with cumulative token totals. The API equivalent is an estimate, not a bill. Expand **Compact context** to specify what to keep or change automatic compaction. From 65%, the meter changes color and the button gets a border. |
| **Goal** | Pause, resume, or clear the current goal. |
| **To-do** | Follow open tasks and reveal completed ones. |
| **Subagents** | Stop individual agents started by the main agent, or select **Output** to read what they wrote. |
| **In the background** | Track commands and watches that keep a thread in **Waiting**. **Stop** ends one job. omo can’t end one of several commands alone, so **Ask to stop** sends the agent a request instead. **Stop all** ends all commands and running code. For running code, **Output** shows what it printed. If a command keeps printing numbers, omo draws charts of its progress. |
| **MCP servers** | See which servers don’t work, and why. To see all of them, select **Show all**. |
| **Limits used** | Check subscription usage across threads, with the provider of the thread’s model first. Point to a limit to read it as a sentence. Select **Accounts** to sign in and manage accounts and API keys. |

A limit turns yellow from 90%. It also turns yellow from 50% if you use it faster than its time passes, because it would then run out before it resets. If that happens to the provider you use, a warning also appears above the message box. With several accounts, it appears only when none of them has room. If you close the warning, it stays away until the limit resets, is used up, or you restart Vellkite.

After a limit resets, it can take a few minutes until omo has new numbers. **Limits unavailable** means the engine hasn’t supplied usage figures. It doesn’t mean your quota is exhausted. If a sign-in is rejected, select **Sign in** and continue in your browser. After a blocked account’s limit resets, select **Unblock** and resend your message.

### Manage accounts and API keys

In the right panel, select **Accounts** > **Accounts and API keys…**, or use `/login`. Your changes apply to all of omo on this computer, also in the terminal.

- **Sign in…** connects a subscription. The thread shows what the sign-in asks.
- The arrow moves an account up, so omo tries it earlier.
- **Sign out** disconnects an account. Vellkite asks first.
- **Add an API key…** saves a key in omo. If the provider rejects the key, Vellkite doesn’t save it. You can remove keys that omo saved, but not keys from `models.json` or environment variables.

### Change settings

The gear button above the thread list opens **Settings**, where you change the text size and look for updates of omo. For the open thread, you also find project trust, extensions and MCP servers, earlier branches, and accounts there. The commands `/trust`, `/mcp`, `/tree`, and `/login` open the same views.

### Adjust the layout

Drag either sidebar’s inner edge to resize it, or double-click to reset its width. Vellkite remembers sidebar widths, visibility, and text size. To change the text size, use the shortcuts below or **Settings**. The size is that of the conversation. The sidebars and controls are a little smaller and change with it. **Focus** hides both sidebars temporarily; **Exit focus** restores the previous layout.

In small windows, the thread list collapses to a strip. Select the sidebar icon to expand it. Select the context percentage in the composer to open the right panel over the conversation.

To move the window, drag the conversation header or an empty area at the top of either sidebar.

## Keyboard shortcuts

| Action | Windows | macOS |
| --- | --- | --- |
| New thread | `Ctrl+N` | `⌘N` |
| Search threads | `Ctrl+F` | `⌘F` |
| Find in the current conversation | `Ctrl+Shift+F` | `⌘⇧F` |
| Toggle thread list | `Ctrl+B` | `⌘B` |
| Toggle right panel | `Ctrl+I` | `⌘I` |
| Toggle focus mode | `Ctrl+Shift+J` | `⌘⇧J` |
| Increase / decrease text size (14–24 px) | `Ctrl+=` / `Ctrl+-` | `⌘=` / `⌘-` |
| Reset text size to 18 px | `Ctrl+0` | `⌘0` |
| Open settings | `Ctrl+,` | `⌘,` |
| Quit | `Ctrl+Q` | `⌘Q` |

On macOS, the menu bar lists these actions too.

These shortcuts work in a thread:

| Action | Windows | macOS |
| --- | --- | --- |
| Send a message for when the agent is done | `Ctrl+Enter` | `⌘Enter` |
| Open a path in a reply | `Ctrl`-click | `⌘`-click |
| Allow once, when the agent asks | `Ctrl+Shift+A` | `⌘⇧A` |
| Deny, when the agent asks | `Ctrl+Shift+D` | `⌘⇧D` |

In the composer, **Enter** sends, **Shift+Enter** inserts a line break, and **↑** recalls your last message when the box is empty. **Escape** dismisses an open menu or suggestion list; in the composer it can also stop the current turn, unless the agent asks something. On a focused activity group or step, **Space** or **Enter** toggles details.

## Engine and sessions

### Choose an engine

Vellkite uses the `omo` on your `PATH`, the same one that your terminal runs. Two cases differ:

- If you set `OMO_BIN`, Vellkite uses that executable instead.
- If there’s no `omo` on your `PATH`, Vellkite uses the engine inside the OmO desktop app. On macOS, **Check now** in **Settings** then looks for a new version of the app, and **Open OmO to update** opens the app so it can install the version.

To use a specific build, set `OMO_BIN` to its absolute path:

**PowerShell**

```powershell
$env:OMO_BIN = 'C:\path\to\omo.exe'
cargo run --release --locked
```

**macOS**

```sh
OMO_BIN=/path/to/omo cargo run --release --locked
```

Vellkite doesn’t offer updates for that build, or for the engine bundled with OmO on Windows. If omo is updated while work is running, Vellkite keeps the active engine until that work ends. If the selected engine lacks a thread’s previous model, Vellkite tells you when it switches models.

### Share threads with the OmO app

If you also use the OmO desktop app, Vellkite reads thread titles, approval modes, and archive information from `~/.omo/desktop` when available.

- If OmO already has the thread open, Vellkite joins that engine. Both apps show new messages.
- Otherwise, Vellkite opens the thread in its own engine. OmO can’t open that thread while Vellkite’s engine holds it.

Switching threads or quitting Vellkite leaves running turns, background commands, and open questions in the engine. Switching away from an idle thread releases it. Threads also close after 30 minutes of inactivity.

### Open a folder or fork a session

From the repository root, pass a project folder after `--`. Add `--fork` with a session ID or path to work on a copy of an existing conversation, like **Fork** in a thread’s menu. The folder defaults to the current directory when you fork without specifying one.

```sh
cargo run --release --locked -- ../my-project
cargo run --release --locked -- --fork SESSION_ID ../my-project
```

## Development

[Features and roadmap](FEATURES.md) lists what omo offers, how much of it Vellkite supports, and what’s planned. Update it when support changes.

Before you push, run the same checks as CI, which tests Windows and macOS on Apple silicon and Intel:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

## License

Vellkite is available under the [MIT License](LICENSE).
