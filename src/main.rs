mod accounts;
mod attachments;
mod background;
mod bundle;
mod engine;
mod goal;
mod host;
mod notify;
mod picker;
mod reveal;
mod subagents;
mod thread_view;
mod threads;
mod transcript;
mod usage;
mod workspace;

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use engine::{EngineConfig, Source};
use gpui_kit::{
    AppContext as _, KeyBinding, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions,
    actions, px, size,
};
use workspace::{Search, Workspace};

actions!(omo_client, [Quit]);

const USAGE: &str = "Usage: omo-client-gpui [--fork <session path or id>] [folder]";

fn main() -> Result<()> {
    let config = parse_args(std::env::args().skip(1))?;

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-f", Search, None),
            ]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1120.), px(900.)), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("omo".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut workspace = Workspace::new(config, window, cx);
                    workspace.update_omo(cx);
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
    let cwd = folder
        .canonicalize()
        .with_context(|| format!("cannot open folder {}", folder.display()))?;
    Ok(Some(EngineConfig {
        program: engine::default_program(),
        cwd,
        source: fork.map_or(Source::New, Source::Fork),
        permission: None,
    }))
}
