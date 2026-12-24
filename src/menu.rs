//! A button's menu that a shortcut or a command can open too.

use gpui_kit::{
    Anchor, App, Context, DismissEvent, Entity, FocusHandle, Focusable as _, ParentElement as _,
    Subscription, Window,
    component::{button::Button, menu::PopupMenu, popover::Popover},
    div,
    prelude::FluentBuilder as _,
};

#[derive(Default)]
pub struct Menu(Option<(Entity<PopupMenu>, Subscription)>);

impl Menu {
    /// Opens the menu that `menu` finds in the view. The focus goes to `back` afterward.
    pub fn open<V: 'static>(
        view: &mut V,
        menu: fn(&mut V) -> &mut Menu,
        back: Option<FocusHandle>,
        build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let popup = PopupMenu::build(window, cx, |menu, window, cx| {
            let menu = build(menu, window, cx);
            match back {
                Some(back) => menu.action_context(back),
                None => menu,
            }
        });
        let closing = cx.subscribe(&popup, move |view, _, _: &DismissEvent, cx| {
            menu(view).0 = None;
            cx.notify();
        });
        // A click on the button moves the focus once more after this.
        let focus = popup.focus_handle(cx);
        window.defer(cx, move |window, cx| focus.focus(window, cx));
        menu(view).0 = Some((popup, closing));
        cx.notify();
    }

    pub fn close(&mut self) {
        self.0 = None;
    }

    /// The button with its menu. `toggle` gets whether to open it.
    pub fn render(
        &self,
        id: &'static str,
        anchor: Anchor,
        button: Button,
        toggle: impl Fn(&bool, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> Popover {
        let popup = self.0.as_ref().map(|(popup, _)| popup.clone());
        Popover::new(id)
            .appearance(false)
            .overlay_closable(false)
            .anchor(anchor)
            .trigger(button)
            .open(popup.is_some())
            .on_open_change(toggle)
            // Otherwise, the popover keeps the keyboard from the menu.
            .when_some(popup.clone(), |popover, popup| {
                popover.track_focus(&popup.focus_handle(cx))
            })
            .content(move |_, _, _| div().children(popup.clone()))
    }
}
