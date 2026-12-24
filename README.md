# omo-client-gpui

A small native client for the [omo](https://github.com/code-yeongyu/oh-my-openagent) coding agent, built with [GPUI](https://github.com/zed-industries/gpui). It shows one thread and talks to the engine over `omo --mode rpc`.

## Requirements

- macOS on Apple silicon.
- Rust, installed with `rustup`. If you installed `rustup` with Homebrew, add `/opt/homebrew/opt/rustup/bin` to your `PATH`.
- The OmO app in `/Applications`, or `omo` on your `PATH`. To use a different engine, set `OMO_BIN`.

## Run

```sh
cargo run --release -- ~/projects/my-project
```

To continue from a copy of an existing session, pass its path or ID. The original session isn't changed.

```sh
cargo run --release -- --fork <session> ~/projects/my-project
```

The engine uses your omo settings, including the approval mode. If that mode is `full-access`, the agent runs commands without asking.

## Test

```sh
cargo test
```
