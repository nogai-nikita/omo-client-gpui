//! The dialog for the extensions and MCP servers that omo loaded for a thread.

use gpui_kit::component::WindowExt as _;

use super::*;

/// What gives the agent more tools.
#[derive(Default)]
pub(super) struct Surfaces {
    pub(super) servers: Vec<Server>,
    /// The name and file of each extension that doesn't come with omo.
    extensions: Vec<(String, String)>,
    /// How many extensions come with omo.
    included: usize,
}

pub(super) struct Server {
    pub(super) name: String,
    /// What it does, or why it doesn't work.
    pub(super) state: String,
    pub(super) failed: bool,
}

impl Surfaces {
    pub(super) fn new(data: &Value) -> Self {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let servers = data["mcpServers"].as_array().into_iter().flatten();
        let mut surfaces = Self {
            servers: servers.map(Server::new).collect(),
            ..Self::default()
        };
        for extension in data["extensions"].as_array().into_iter().flatten() {
            let source = &extension["sourceInfo"];
            let own = source["source"] == "builtin" || source["scope"] == "system";
            if own || source["scope"] == "temporary" {
                surfaces.included += 1;
            } else {
                let extension = (text(&extension["name"]), text(&extension["path"]));
                surfaces.extensions.push(extension);
            }
        }
        surfaces
    }
}

impl Server {
    fn new(server: &Value) -> Self {
        let status = server["status"].as_str().unwrap_or_default();
        let error = server["lastError"].as_str();
        let sign_in = status == "needs_auth" || server["authStatus"] == "notLoggedIn";
        let tools = match server["toolCount"].as_u64().unwrap_or_default() {
            1 => "1 tool".into(),
            count => format!("{count} tools"),
        };
        let (state, failed) = match (status, error) {
            _ if sign_in => ("Needs a sign-in".into(), true),
            ("disabled", _) => ("Turned off".into(), false),
            (_, Some(error)) => (reason(error), true),
            ("degraded", None) => ("Doesn't work".into(), true),
            ("connected", None) => (format!("Connected · {tools}"), false),
            ("idle" | "enabled", None) => {
                (format!("Starts when the agent needs it · {tools}"), false)
            }
            _ => ("Not connected".into(), false),
        };
        Self {
            name: server["name"].as_str().unwrap_or_default().into(),
            state,
            failed,
        }
    }
}

/// The first line of an error, without the parts that only repeat its context.
fn reason(error: &str) -> String {
    let line = error.lines().next().unwrap_or_default();
    let line = line.rsplit(" failed during connect: ").next();
    line.unwrap_or_default().to_string()
}

struct Overview {
    view: Entity<ThreadView>,
    _changed: Subscription,
}

pub(super) fn open(view: Entity<ThreadView>, window: &mut Window, cx: &mut App) {
    view.update(cx, |view, _| view.session.request_surfaces());
    let content = cx.new(|cx| Overview {
        _changed: cx.observe(&view, |_, _, cx| cx.notify()),
        view,
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Extensions and MCP servers")
            .w(px(560.))
            .child(content.clone())
    });
}

impl Render for Overview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (muted, danger) = (cx.theme().muted_foreground, cx.theme().danger);
        let surfaces = &self.view.read(cx).session.surfaces;
        let heading = |text: &'static str| div().text_sm().text_color(muted).child(text);
        let row = |name: &str, details: &str, color| {
            v_flex()
                .min_w_0()
                .child(div().truncate().child(name.to_string()))
                .child(div().text_xs().text_color(color).child(details.to_string()))
        };
        let servers = surfaces.servers.iter().map(|server| {
            let color = if server.failed { danger } else { muted };
            row(&server.name, &server.state, color)
        });
        let extensions = surfaces.extensions.iter();
        let extensions = extensions.map(|(name, path)| row(name, path, muted));
        let none = surfaces.servers.is_empty().then(|| div().child("None"));
        let included = format!("{} come with omo", surfaces.included);
        v_flex()
            .id("surfaces")
            .max_h(window.viewport_size().height * 0.6)
            .overflow_y_scroll()
            .gap_2()
            .text_sm()
            .child(heading("MCP servers"))
            .children(none)
            .children(servers)
            .child(heading("Extensions"))
            .children(extensions)
            .child(div().child(included))
            .child(heading(
                "To connect a server again, send /mcp reconnect and its name. To add or change servers, use /mcp in the terminal version of omo.",
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_is_wrong_with_a_server() {
        let state = |server: Value| {
            let server = Server::new(&server);
            (server.state, server.failed)
        };
        let error = "MCP server a failed during connect: MCP server a failed during connect: ENOENT: no such file\nPATH: /usr/bin";
        let broken = json!({"status": "degraded", "authStatus": "unsupported", "lastError": error});
        assert_eq!(state(broken), ("ENOENT: no such file".into(), true));
        let idle = json!({"status": "idle", "authStatus": "unsupported", "toolCount": 1});
        assert_eq!(
            state(idle),
            ("Starts when the agent needs it · 1 tool".into(), false)
        );
        let locked = json!({"status": "needs_auth", "lastError": "401"});
        assert_eq!(state(locked), ("Needs a sign-in".into(), true));
    }

    #[test]
    fn counts_the_extensions_of_omo() {
        let extension = |name: &str, source: &str, scope: &str| json!({"name": name, "path": "/x", "sourceInfo": {"source": source, "scope": scope}});
        let surfaces = Surfaces::new(&json!({"extensions": [
            extension("guard", "builtin", "system"),
            extension("omo", "cli", "system"),
            extension("mine", "auto", "user")]}));
        assert_eq!(surfaces.included, 1 + 1);
        assert_eq!(surfaces.extensions, [("mine".into(), "/x".into())]);
    }
}
