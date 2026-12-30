// Without this, Windows opens a console window next to the app.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod app_menu;
mod attachments;
mod background;
mod bundle;
mod engine;
mod folder;
mod goal;
mod host;
mod layout;
mod limits;
mod menu;
mod notify;
mod oneoff;
mod outbox;
mod picker;
mod picture;
#[cfg(windows)]
mod pipe;
mod prompts;
mod reveal;
mod subagents;
mod theme;
mod thread_view;
mod threads;
mod tools;
mod transcript;
mod usage;
mod widgets;
mod workspace;

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use engine::{EngineConfig, Source};
use gpui_kit::{
    AppContext as _, KeyBinding, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions,
    actions, component::TitleBar, point, px, size,
};
use workspace::Workspace;

actions!(vellkite, [Quit]);

const USAGE: &str = "Usage: vellkite [--fork <session path or id>] [folder]";

fn main() -> Result<()> {
    // Shows usage errors in the terminal that started this, if one did.
    // SAFETY: this takes no pointers, and it only fails if there is no terminal.
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    let config = parse_args(std::env::args().skip(1))?;

    gpui_kit::application()
        .with_assets(tools::Icons)
        .run(move |cx| {
            // Windows shows notifications only for programs with a name.
            cx.set_app_identity("vellkite", "Vellkite");
            gpui_kit::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([KeyBinding::new(bundle::shortcut!("q"), Quit, None)]);
            workspace::bind_keys(cx);
            if cfg!(target_os = "macos") {
                app_menu::show(cx);
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1360.), px(900.)), cx)),
                window_min_size: Some(size(px(720.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Vellkite".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.), px(15.))),
                }),
                // The top of the thread list and of the panel moves the window.
                ..TitleBar::window_options()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut workspace = Workspace::new(config, window, cx);
                    workspace.offer_update(cx);
                    workspace.follow_threads(cx);
                    workspace
                })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<EngineConfig>> {
    let mut folder = None;
    let mut fork = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fork" => fork = Some(args.next().context(USAGE)?),
            flag if flag.starts_with('-') => bail!("Unknown option {flag}\n{USAGE}"),
            _ if folder.is_some() => bail!("{USAGE}"),
            _ => folder = Some(PathBuf::from(arg)),
        }
    }
    if folder.is_none() && fork.is_none() {
        return Ok(None);
    }
    let folder = match folder {
        Some(folder) => folder,
        None => std::env::current_dir()?,
    };
    // On Windows, the standard library returns `\\?\` paths, which many tools can't use.
    let cwd = dunce::canonicalize(&folder)
        .with_context(|| format!("cannot open folder {}", folder.display()))?;
    Ok(Some(EngineConfig {
        program: engine::default_program(),
        cwd,
        source: fork.map_or(Source::New, |from| Source::Fork { from, before: None }),
        permission: None,
    }))
}
