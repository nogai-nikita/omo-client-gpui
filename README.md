# omo-client-gpui

A small native client for the [omo](https://github.com/code-yeongyu/oh-my-openagent) coding agent, built with [GPUI](https://github.com/zed-industries/gpui). It lists your omo threads, including the ones from the terminal and the OmO app, and lets you continue them.

## Requirements

- macOS on Apple silicon.
- Rust, installed with `rustup`. If you installed `rustup` with Homebrew, add `/opt/homebrew/opt/rustup/bin` to your `PATH`.
- The OmO app in `/Applications`, or `omo` on your `PATH`. To install `omo`, run `bun add -g --trust omo-ai`.

If you've used the OmO app, the client takes thread titles, approval modes, and archived threads from its data in `~/.omo/desktop`.

## Run

```sh
cargo run --release
```

The client uses the engine inside the OmO app if the app is installed, because that engine can offer newer models. Otherwise, it uses the `omo` on your `PATH`. To use that one while the app is installed, set `OMO_BIN` to `omo`:

```sh
OMO_BIN=omo cargo run --release
```

If the client uses the `omo` on your `PATH`, it updates `omo` when it starts. This also updates the `omo` you use in the terminal. If the client's engine still has a running turn, a background command, or an open question, that engine stays in use. The client switches to the new version when you open a thread after that work has ended.

To use another engine, set `OMO_BIN` to its path. The client doesn't update that engine or the one inside the OmO app.

If the engine doesn't offer the model that a thread last used, it opens the thread with another model, and the client tells you.

Select a thread to continue it. You can keep the OmO app open:

- If OmO has the thread open, the client joins OmO's engine, and both apps show new messages.
- Otherwise, the client runs the thread in an engine of its own. While that engine has the thread, OmO can't open it.

When you select another thread or quit the client, running turns, background commands, and open questions continue in the engine. If a thread has none of these, the engine closes it when you select another thread. A thread that's idle for 30 minutes closes by itself.

To see how full the context is, look next to the model name. Select it to compact the thread, to turn automatic compaction on or off for that thread, and to see statistics and subscription limits. After a compaction, the client warns you if the summary failed.

To change how much the model thinks, select **Thinking** next to the model name. This changes only the current thread.

While the agent has open to-dos, its progress appears above the message box. Select it to see the whole list.

If a thread finishes or needs an answer while you're in another thread or app, the client shows a notification, and the thread's title turns bold. After you quit the client, you don't get notifications. The first time, macOS might ask you to allow notifications from **Script Editor**, because the client uses its `osascript` tool to show them.

To mark a thread as done, hold the pointer over it in the list, and then select **Done**. Done threads move to the end of the list. To bring one back, send it a message or select **Reopen**. Threads that you marked as done in the OmO app, or that it marked after a few days without activity, are done here too. The OmO app doesn't see what you mark here.

To search, press Command+F. The search covers titles, projects, and messages, including those of done threads, but not tool output.

To start a new thread, select **New thread**, and then select a project or folder. The thread joins the list when you send its first message.

To attach images, paste them, drop them on the window, or select **Attach**. A message can hold up to 11 MB of PNG, JPEG, GIF, and WebP images.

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
