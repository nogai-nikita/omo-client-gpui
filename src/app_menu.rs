//! The menu bar on macOS.

use gpui_kit::{
    App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType, actions,
    component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo},
};

use crate::{Quit, workspace};

actions!(
    app_menu,
    [
        About, Hide, HideOthers, ShowAll, Close, Minimize, Zoom, FullScreen, Guide
    ]
);

const GUIDE: &str = "https://github.com/nogai-nikita/omo-client-gpui#readme";

/// Shows the menus. The shortcuts in them are the ones bound before this.
pub fn show(cx: &mut App) {
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Guide, cx| cx.open_url(GUIDE));
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("ctrl-cmd-f", FullScreen, None),
    ]);
    cx.set_menus(menus());
}

fn menus() -> [Menu; 6] {
    [
        Menu::new("Vellkite").items([
            MenuItem::action("About Vellkite", About),
            MenuItem::action("Check for omo Updates", workspace::CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Settings…", workspace::OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Vellkite", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit Vellkite", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Thread", workspace::NewThread),
            MenuItem::separator(),
            MenuItem::action("Close Window", Close),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Search Threads", workspace::Search),
            MenuItem::action("Find in Messages", workspace::FindInThread),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Thread List", workspace::ToggleList),
            MenuItem::action("Toggle Right Panel", workspace::TogglePanel),
            MenuItem::action("Toggle Focus Mode", workspace::FocusMode),
            MenuItem::separator(),
            MenuItem::action("Larger Text", workspace::ZoomIn),
            MenuItem::action("Smaller Text", workspace::ZoomOut),
            MenuItem::action("Reset Text Size", workspace::ZoomReset),
            MenuItem::separator(),
            MenuItem::action("Toggle Full Screen", FullScreen),
        ]),
        // macOS adds the open windows to the menu with this name.
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([MenuItem::action("Vellkite Guide", Guide)]),
    ]
}
