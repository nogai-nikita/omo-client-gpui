//! The settings, and the way to what is otherwise behind a command.

use gpui_kit::component::WindowExt as _;

use super::*;

/// What a command opens for the thread in view, and why you would.
const COMMANDS: [(&str, &str, &str, &str); 4] = [
    (
        "Project trust",
        "Choose whether omo loads the skills and settings of this project.",
        "Choose…",
        "/trust",
    ),
    (
        "Extensions and MCP servers",
        "See what omo loaded for this thread, and what doesn't work.",
        "Show…",
        "/mcp",
    ),
    (
        "Earlier branches",
        "Go back to messages that you replaced in this thread.",
        "Show…",
        "/tree",
    ),
    (
        "Accounts and API keys",
        "Sign in, or manage keys. This applies to all of omo on this computer.",
        "Manage…",
        "/login",
    ),
];

struct Settings {
    workspace: Entity<Workspace>,
    _changed: Subscription,
}

pub(super) fn open(workspace: Entity<Workspace>, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let content = cx.new(|cx| Settings {
        _changed: cx.observe(&workspace, |_, _, cx| cx.notify()),
        workspace,
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title("Settings").w(px(600.)).child(content.clone())
    });
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let workspace = self.workspace.read(cx);
        let row = |title: &'static str, about: SharedString| {
            h_flex().gap_3().child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(div().font_medium().child(title))
                    .child(div().text_xs().text_color(muted).child(about)),
            )
        };
        let zoom = |id: &'static str, label: &'static str, by: i8| {
            Button::new(id)
                .small()
                .outline()
                .label(label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.workspace
                        .update(cx, |workspace, cx| workspace.zoom(by, window, cx));
                }))
        };
        let size = Layout::get(cx).size;
        let text = row("Text size", format!("{size} px").into())
            .child(zoom("smaller-text", "Smaller", -1))
            .child(zoom("larger-text", "Larger", 1))
            .child(zoom("reset-text", "Reset", 0));
        let ready = workspace
            .current
            .as_ref()
            .is_some_and(|thread| thread.read(cx).is_connected());
        let commands = COMMANDS.iter().enumerate();
        let commands = commands.map(|(ix, (title, about, label, command))| {
            let open = Button::new(("setting", ix))
                .small()
                .outline()
                .label(*label)
                .disabled(!ready)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let Some(thread) = this.workspace.read(cx).current.clone() else {
                        return;
                    };
                    window.close_dialog(cx);
                    // What the command opens would close together with this dialog.
                    window.defer(cx, move |window, cx| {
                        thread.update(cx, |thread, cx| {
                            thread.run_own_command(command, window, cx);
                        });
                    });
                }));
            row(title, (*about).into()).child(open)
        });
        let hint = (!ready).then(|| {
            div()
                .text_xs()
                .text_color(muted)
                .child("Open a thread to use these.")
        });
        let updates = workspace.update_label().map(|(label, about)| {
            let news = workspace.update_news.clone();
            row("Updates of omo", news.unwrap_or(about.into())).child(
                Button::new("update-omo")
                    .small()
                    .outline()
                    .label(label)
                    .disabled(workspace.checking_updates)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.workspace
                            .update(cx, |workspace, cx| workspace.update_omo(cx));
                    })),
            )
        });
        v_flex()
            .id("settings-list")
            .max_h(window.viewport_size().height * 0.6)
            .overflow_y_scroll()
            .gap_4()
            .text_sm()
            .child(text)
            .children(updates)
            .children(commands)
            .children(hint)
    }
}
