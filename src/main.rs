mod engine;
mod thread_view;
mod transcript;

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use engine::EngineConfig;
use gpui_kit::{
    AppContext as _, KeyBinding, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions,
    actions, px, size,
};
use thread_view::ThreadView;

actions!(omo_client, [Quit]);

const USAGE: &str = "Usage: omo-client-gpui [--fork <session path or id>] [folder]";

fn main() -> Result<()> {
    let config = parse_args(std::env::args().skip(1))?;
    let title = format!("omo: {}", config.cwd.display());

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(860.), px(900.)), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut thread = ThreadView::new(window, cx);
                    thread.start(&config, cx);
                    thread
                })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    Ok(())
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<EngineConfig> {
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
    let folder = match folder {
        Some(folder) => folder,
        None => std::env::current_dir()?,
    };
    let cwd = folder
        .canonicalize()
        .with_context(|| format!("cannot open folder {}", folder.display()))?;
    Ok(EngineConfig {
        program: engine::default_program(),
        cwd,
        fork,
    })
}
