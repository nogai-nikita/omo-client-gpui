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
        let (workspace, thread) = (workspace.clone(), thread.clone());
        menu.item(fork)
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
