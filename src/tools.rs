//! How the agent's tools look in a thread.

use std::borrow::Cow;

use anyhow::Result;
use gpui_kit::{
    AssetSource, SharedString,
    assets::{Assets, IconName, icon_assets},
};

pub const THINKING: IconName = IconName::Brain;

// The library builds only the icons of its own components into the app.
icon_assets!(
    ToolIcons,
    [
        Bookmark,
        Bot,
        Brain,
        CirclePause,
        Clock,
        CodeXml,
        FilePlus,
        FileText,
        Globe,
        ListTodo,
        LoaderCircle,
        MessageCircleQuestionMark,
        Paperclip,
        Pencil,
        Search,
        Settings,
        Target,
        Terminal,
        Wrench,
        Zap
    ]
);

/// The icons of the library and of the tools.
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ToolIcons.load(path)? {
            Some(icon) => Ok(Some(icon)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut icons = ToolIcons.list(path)?;
        icons.extend(Assets.list(path)?);
        Ok(icons)
    }
}

/// A tool's icon and name. The names suit a running tool as well as a finished one.
pub fn look(tool: &str) -> (IconName, SharedString) {
    let (icon, name) = match tool {
        "eval" => (IconName::CodeXml, "Code"),
        "bash" => (IconName::Terminal, "Command"),
        "bash_output" => (IconName::Terminal, "Command output"),
        "kill_bash" => (IconName::Terminal, "Stop command"),
        "read" => (IconName::FileText, "Read"),
        "write" => (IconName::FilePlus, "Write"),
        "edit" | "apply_patch" => (IconName::Pencil, "Edit"),
        "todo" => (IconName::ListTodo, "To-do"),
        "memory" => (IconName::Bookmark, "Memory"),
        "ask_user_question" => (IconName::MessageCircleQuestionMark, "Question"),
        "web_search" => (IconName::Globe, "Web search"),
        "show_html_page" => (IconName::Globe, "Page"),
        "webfetch" => (IconName::Globe, "Web page"),
        "grep" | "glob" => (IconName::Search, "Search"),
        "tool_search" => (IconName::Search, "Tool search"),
        "create_goal" | "update_goal" => (IconName::Target, "Goal"),
        "task" => (IconName::Bot, "Subagent"),
        "task_output" => (IconName::Bot, "Subagent output"),
        "task_send" => (IconName::Bot, "Message to subagent"),
        other => return (IconName::Wrench, other.replace('_', " ").into()),
    };
    (icon, name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_part_of_the_app() {
        let tools = [
            "eval",
            "bash",
            "read",
            "write",
            "edit",
            "todo",
            "memory",
            "ask_user_question",
            "webfetch",
            "grep",
            "update_goal",
            "task",
            "mcp_other_tool",
        ];
        for icon in tools.map(|tool| look(tool).0).into_iter().chain([
            THINKING,
            IconName::Bookmark,
            IconName::Paperclip,
            IconName::ArrowUp,
            IconName::ChevronLeft,
            IconName::ChevronRight,
            IconName::ChevronDown,
            IconName::ChevronUp,
            IconName::Minus,
            IconName::Plus,
            IconName::Maximize,
            IconName::Copy,
            IconName::Close,
            IconName::Check,
            IconName::PanelRightClose,
            IconName::CircleCheck,
            IconName::ArrowRight,
            IconName::Square,
            IconName::Ellipsis,
            IconName::PanelLeftOpen,
            IconName::PanelLeftClose,
            IconName::Calendar,
            IconName::Folder,
            IconName::Settings,
            IconName::CirclePause,
            IconName::Clock,
            IconName::LoaderCircle,
        ]) {
            assert!(Icons.load(&icon.path()).unwrap().is_some(), "{icon:?}");
        }
        assert_eq!(look("mcp_other_tool").1, "mcp other tool");
    }
}
