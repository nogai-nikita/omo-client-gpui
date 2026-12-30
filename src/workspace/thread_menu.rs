use std::cell::Cell;

use gpui_kit::component::{WindowExt as _, menu::PopupMenu};

use super::*;

/// Both triggers operate on the row's session, never the current selection.
pub(super) fn builder(
    thread: &ThreadInfo,
    cx: &Context<Workspace>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + Clone + use<> {
    let workspace = cx.entity();
    let id = thread.session_id.clone();
    let thread = thread.clone();
    let (pinned, renamed) = (thread.pinned, thread.original.is_some());
    let (done, archived) = (thread.done, thread.archived);
    move |menu, _, _| {
        let pin = {
            let (workspace, id) = (workspace.clone(), id.clone());
            PopupMenuItem::new(if pinned { "Unpin" } else { "Pin" }).on_click(move |_, _, cx| {
                workspace.update(cx, |this, cx| {
                    this.saved_note(threads::set_pinned(&id, !pinned), cx);
                });
            })
        };
        let rename = {
            let (workspace, thread) = (workspace.clone(), thread.clone());
            PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
                let (workspace, thread) = (workspace.clone(), thread.clone());
                window.defer(cx, move |window, cx| {
                    rename_dialog(workspace, thread, window, cx);
                });
            })
        };
        let menu = menu.item(pin).item(rename).when(renamed, |menu| {
            let (workspace, thread) = (workspace.clone(), thread.clone());
            menu.item(PopupMenuItem::new("Reset title").on_click(move |_, _, cx| {
                workspace.update(cx, |this, cx| {
                    let saved = threads::reset_title(&thread);
                    this.saved_title(saved, &thread, thread.original_title(), cx);
                });
            }))
        });
        let archive = {
            let (workspace, thread) = (workspace.clone(), thread.clone());
            let label = if archived { "Unarchive" } else { "Archive" };
            PopupMenuItem::new(label).on_click(move |_, _, cx| {
                workspace.update(cx, |this, cx| this.set_archived(&thread, !archived, cx));
            })
        };
        let fork = {
            let (workspace, thread) = (workspace.clone(), thread.clone());
            PopupMenuItem::new("Fork").on_click(move |_, window, cx| {
                workspace.update(cx, |this, cx| {
                    this.fork(config_of(&thread), None, window, cx);
                });
            })
        };
        let export = |label: &'static str, format: Format| {
            let (workspace, thread) = (workspace.clone(), thread.clone());
            PopupMenuItem::new(label).on_click(move |_, _, cx| {
                workspace.update(cx, |this, cx| this.export(&thread, format, cx));
            })
        };
        let (page, data) = (
            export("Export as web page…", Format::Page),
            export("Export as JSONL…", Format::Data),
        );
        let (workspace, thread) = (workspace.clone(), thread.clone());
        menu.item(fork)
            .item(page)
            .item(data)
            .separator()
            .item(
                PopupMenuItem::new(if done { "Reopen" } else { "Done" }).on_click(
                    move |_, _, cx| {
                        workspace.update(cx, |this, cx| this.set_done(&thread, !done, cx));
                    },
                ),
            )
            .item(archive)
    }
}

/// What omo can turn a thread into.
#[derive(Clone, Copy)]
enum Format {
    Page,
    Data,
}

fn rename_dialog(
    workspace: Entity<Workspace>,
    thread: ThreadInfo,
    window: &mut Window,
    cx: &mut App,
) {
    let input = cx.new(|cx| {
        let mut input = InputState::new(window, cx);
        input.set_value(thread.title.clone(), window, cx);
        input
    });
    let first = Cell::new(true);
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        let (workspace, thread, input) = (workspace.clone(), thread.clone(), input.clone());
        dialog
            .confirm()
            .title("Rename thread")
            .description("The terminal version of omo shows this title, too.")
            .child(Input::new(&input))
            .ok_text("Rename")
            .on_ok(move |_, _, cx| {
                let title = input.read(cx).value();
                let title = title.trim();
                if title.is_empty() {
                    return false;
                }
                workspace.update(cx, |this, cx| {
                    this.saved_title(threads::set_title(&thread, title), &thread, title, cx);
                });
                true
            })
    });
}

impl Workspace {
    /// Asks for a place, saves the thread there, and shows the file.
    fn export(&mut self, thread: &ThreadInfo, format: Format, cx: &mut Context<Self>) {
        let (command, ending) = match format {
            Format::Page => ("export_html", "html"),
            Format::Data => ("export_jsonl", "jsonl"),
        };
        let name = file_name(&thread.title);
        let folder = std::env::home_dir().unwrap_or_default();
        let chosen = cx.prompt_for_new_path(&folder, Some(&format!("{name}.{ending}")));
        let config = config_of(thread);
        cx.spawn(async move |this, cx| {
            let exported = match chosen.await {
                Ok(Ok(Some(path))) => {
                    let command = json!({"type": command, "outputPath": path});
                    let export = cx
                        .background_spawn(async move { host::change(&config, command) })
                        .await;
                    export.map(|()| path)
                }
                Ok(Err(error)) => Err(error),
                // You closed the dialog.
                Ok(Ok(None)) | Err(_) => return,
            };
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| match exported {
                Ok(path) => cx.reveal_path(&path),
                Err(error) => {
                    let text = format!("Could not export the thread: {error:#}");
                    this.notice = Some((text.into(), true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn saved_title(
        &mut self,
        result: anyhow::Result<()>,
        thread: &ThreadInfo,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        if result.is_ok() {
            self.store(
                thread,
                json!({"type": "set_session_name", "name": title}),
                cx,
            );
        }
        self.saved_note(result, cx);
    }

    fn saved_note(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Err(error) = result {
            self.notice = Some((
                format!("Could not save thread preferences: {error:#}").into(),
                true,
            ));
            cx.notify();
        } else {
            self.refresh(cx);
        }
    }
}

/// A title without what file systems don't allow in names.
fn file_name(title: &str) -> String {
    let allowed = |c: char| !c.is_control() && !r#"/\:*?"<>|"#.contains(c);
    let name = title.chars().map(|c| if allowed(c) { c } else { '-' });
    let name: String = name.take(80).collect();
    let name = name.trim_matches(['.', ' ']);
    if name.is_empty() { "Thread" } else { name }.into()
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn a_title_becomes_a_file_name() {
        assert_eq!(file_name("Fix src/main.rs: why?"), "Fix src-main.rs- why-");
        assert_eq!(file_name(" .. "), "Thread");
    }
}
