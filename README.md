# omo-client-gpui

A small native client for the [omo](https://github.com/code-yeongyu/oh-my-openagent) coding agent, built with [GPUI](https://github.com/zed-industries/gpui). It lists the threads of the OmO app and lets you continue them.

## Requirements

- macOS on Apple silicon.
- Rust, installed with `rustup`. If you installed `rustup` with Homebrew, add `/opt/homebrew/opt/rustup/bin` to your `PATH`.
- The OmO app in `/Applications`, or `omo` on your `PATH`. To use a different engine, set `OMO_BIN`.

## Run

```sh
cargo run --release
```

Select a thread to continue it. You can keep the OmO app open:

- If OmO has the thread open, the client joins the same engine, and both apps show new messages.
- Otherwise, the client starts an engine for the thread. It stops that engine when you select another thread and the current turn is finished. Until then, OmO can't open the thread.

To start a new thread, select **New thread**, and then select a project or folder. The thread joins the list when you send its first message.

To attach images, paste them, drop them on the window, or select **Attach**. A message can hold up to 11 MB of PNG, JPEG, GIF, and WebP images.

To see what an edit changed, select it in the thread. To load older messages, scroll up.

You can also start a new thread from the command line by passing a folder. To work on a copy of a session, also pass its path or ID.

```sh
cargo run --release -- ~/projects/my-project
cargo run --release -- --fork <session> ~/projects/my-project
```

Existing threads keep the approval mode you chose in OmO. New threads use your omo settings. If the mode is `full-access`, the agent runs commands without asking.

## Test

```sh
cargo test
```
