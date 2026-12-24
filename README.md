# Vellkite

<img src="assets/icon.svg" width="128" alt="The Vellkite logo: a folded paper kite in the shape of a V">

A small native client for the [omo](https://github.com/code-yeongyu/oh-my-openagent) coding agent, built with [GPUI](https://github.com/zed-industries/gpui). It lists your omo threads, including the ones from the terminal and the OmO app, and lets you continue them.

Vellkite is an independent project. It isn't made or endorsed by the makers of omo.

## Requirements

- macOS on Apple silicon, or Windows on x64.
- Rust, installed with `rustup`. If you installed `rustup` with Homebrew, add `/opt/homebrew/opt/rustup/bin` to your `PATH`.
- On Windows, the [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with **Desktop development with C++**.
- The OmO app, installed in its usual place, or `omo` on your `PATH`. To install `omo`, run `bun add -g --trust omo-ai`.

If you've used the OmO app, the client takes thread titles, approval modes, and archived threads from its data in `~/.omo/desktop`.

## Install

### Windows

In the project's folder, run this command in PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

The script builds the client, puts it in `%LOCALAPPDATA%\Programs\vellkite`, adds **Vellkite** to the Start menu, and opens it. To update the client, run `git pull`, and then run the script again. The client restarts, but your threads keep working in the engine. A message that you typed but didn't send is lost.

### macOS

To install the client as a Mac app, run this command:

```sh
./install.sh
```

The script builds the client, puts **Vellkite** in `/Applications`, and opens it. To update the app, run `git pull && ./install.sh`. The app restarts, but your threads keep working in the engine. A message that you typed but didn't send is lost.

The first time, the script creates a certificate that signs the app on this Mac only. The certificate stays the same, so macOS keeps the app's permissions after an update. It's in a keychain of its own, in `~/Library/Application Support/omo-client-gpui/signing`.

### Update from omo client

Vellkite was called **omo client** before. The install scripts replace the app under its old name. Your settings stay in the `omo-client-gpui` folder, so nothing is lost.

## Run without installing

```sh
cargo run --release
```

The client uses the engine inside the OmO app if the app is installed, because that engine can offer newer models. Otherwise, it uses the `omo` on your `PATH`. To use that one while the app is installed, set `OMO_BIN` to `omo`:

```sh
OMO_BIN=omo cargo run --release
```

In PowerShell, run `$env:OMO_BIN = 'omo'` first, and then `cargo run --release`.

If the client uses the `omo` on your `PATH`, it updates `omo` when it starts. This also updates the `omo` you use in the terminal. If the client's engine still has a running turn, a background command, or an open question, that engine stays in use. The client switches to the new version when you open a thread after that work has ended.

To use another engine, set `OMO_BIN` to its path. The client doesn't update that engine or the one inside the OmO app.

If the engine doesn't offer the model that a thread last used, it opens the thread with another model, and the client tells you.

Select a thread to continue it. You can keep the OmO app open:

- If OmO has the thread open, the client joins OmO's engine, and both apps show new messages.
- Otherwise, the client runs the thread in an engine of its own. While that engine has the thread, OmO can't open it.

When you select another thread or quit the client, running turns, background commands, and open questions continue in the engine. If a thread has none of these, the engine closes it when you select another thread. A thread that's idle for 30 minutes closes by itself.

The panel on the right shows the state of the thread and of omo:

- The folder that the thread works in, its git branch, and how many files changed since the last commit.
- **Context**: how full the context is, and what the thread used so far. You can compact the thread, say what the summary should keep, and turn automatic compaction on or off for that thread. After a compaction, the client warns you if the summary failed.
- **Goal**: what the agent works toward on its own. You can pause, resume, or clear it. To set a goal, send `/goal` and the goal.
- **To-do**: the agent's open tasks.
- **Subagents**: the running agents that this agent started. You can stop each one.
- **In the background**: commands, code, and watches that go on after the agent's turn. Until they end, the list shows the thread as **Waiting**. **Stop** ends only that one. If the engine can't do that, you see **Ask to stop**, which sends the agent a message.
- **Limits used**: what you used of your subscriptions, in all threads. To sign in to an account, select **Sign in**.

The keys below are the ones for macOS. On Windows, press Ctrl instead of Command.

Drag either sidebar's inner edge to resize it. Double-click the edge to reset its width. Vellkite remembers the widths, text size and sidebar choices. In a narrow window, the thread list collapses to a strip. Select **›** to show it or **‹** beside Search to hide it.

To hide the right panel, press Command+I or select **Hide**. To show it again, select the context size beside the model or press Command+I. If there's too little room, the panel opens over the thread. In the compact toolbar, the thinking level appears without its label and the context button shows the percentage used.

Select **Focus** beside Search to temporarily hide both sidebars. **Exit focus** restores the previous layout. Search and New thread also bring back the thread list.

To change how much the model thinks, select **Thinking** next to the model name. This changes only the current thread.

If a thread finishes or needs an answer while you're in another thread or app, the client shows a notification, and the thread's title turns bold. After you quit the client, you don't get notifications. To open the thread, select its notification. The first time, macOS asks you to allow notifications from **Vellkite**.

If you run the client with `cargo run` on macOS, selecting a notification doesn't open the thread, and macOS might list the notifications under **Script Editor**.

To mark a thread as done, hold the pointer over it in the list, and then select **Done**. Done threads move to the end of the list. To bring one back, send it a message or select **Reopen**. Threads that you marked as done in the OmO app, or that it marked after a few days without activity, are done here too. The OmO app doesn't see what you mark here.

To search, press Command+F. The search covers titles, projects, and messages, including those of done threads, but not tool output. Use Up and Down to move through results and Enter to open the highlighted thread. Escape clears the search; with an empty search, it returns to the message box.

The window has no title bar. To move it, drag the empty space next to **New thread** or the top of the panel on the right. On Windows, you can also drag the top of the thread while the panel is hidden.

To start a new thread, select **New thread**, and then select a project or folder. The thread joins the list when you send its first message.

Select a step count to see the activity between messages. The summary shows the current operation while it runs. Failed steps and image previews stay visible even when the group is closed. Select a step to read its details or enlarge its images. With a step or group focused, press Enter or Space to expand or collapse it.

To use a skill, type `$`. To use a command, type `/` at the start of a message. Then select one from the list, or press Tab or Enter. These commands do the same as the buttons in the window:

- `/compact`: compacts the thread. To say what the summary should keep, add it after the command, for example `/compact keep the API decisions`.
- `/model`: opens the list of models.
- `/thinking`: opens the list of thinking levels.

To use the same text in many messages, type it, select **Prompts**, and then select **Save this message as a prompt**. To add a saved prompt at the cursor, select it under **Prompts**.

To copy a reply or a code block, hold the pointer over the reply, and then select the copy icon. If a reply fails, select **Retry** to continue without sending your message again.

These keys work in the whole window:

| Key | What it does |
| --- | --- |
| Command+N | Opens the **New thread** menu |
| Command+F | Searches the threads |
| Command+B | Shows or hides the thread list |
| Command+I | Shows or hides the panel |
| Command+Shift+J | Enters or leaves focus mode |
| Command+= / Command+− | Increases or decreases text size (14–24 px) |
| Command+0 | Resets text size to 18 px |
| Shift+Enter | Inserts a new line in the message box |
| Escape | Closes an open list or menu. If none is open, stops the agent |

In an empty message box, press the Up arrow key to get your last message back.

To attach images, paste them, drop them on the window, or select **Attach**. A message can hold up to 11 MB of PNG, JPEG, GIF, and WebP images. For other files and folders, the client adds the path to your message, and the agent reads them from there.

You can keep typing while files load. **Send** becomes available when loading finishes. **Cancel** stops pending reads and keeps anything already attached.

If an account reaches its limit or its sign-in is rejected, the client tells you above the message box. If you reset the limit, select **Unblock**, and then send your message again. To renew the sign-in, select **Sign in**, and then continue in your browser. To sign in at any other time, select **Sign in** in the panel.

To see what an edit changed, select it in the thread. To load older messages, scroll up.

You can also start a new thread from the command line by passing a folder. To work on a copy of a session, also pass its path or ID.

```sh
cargo run --release -- ~/projects/my-project
cargo run --release -- --fork <session> ~/projects/my-project
```

Threads from the OmO app keep the approval mode you chose there. Other threads use your omo settings. If the mode is `full-access`, the agent runs commands without asking.

## Test

```sh
cargo test
```
