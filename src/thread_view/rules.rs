//! The dialog for what you always allowed in a project.

use gpui_kit::component::WindowExt as _;

use super::*;

pub(super) struct Rules {
    view: Entity<ThreadView>,
    project: String,
    /// Each permission and what it covers. None until the engine answered.
    rules: Option<Vec<(String, String)>>,
    /// You are asked before all of them go away.
    confirming: bool,
    problem: Option<SharedString>,
    _asking: Task<()>,
}

pub(super) fn open(view: Entity<ThreadView>, window: &mut Window, cx: &mut App) {
    let Some(config) = view.read(cx).resume_config() else {
        return;
    };
    let project = config.cwd.display().to_string();
    let content = cx.new(|cx| Rules::new(view, project, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Always allowed in this project")
            .w(px(560.))
            .child(content.clone())
    });
}

impl Rules {
    fn new(view: Entity<ThreadView>, project: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            view,
            project,
            rules: None,
            confirming: false,
            problem: None,
            _asking: Task::ready(()),
        };
        this.change(None, cx);
        this
    }

    /// Sends a change, if there is one, and then reads what is left.
    fn change(&mut self, command: Option<Value>, cx: &mut Context<Self>) {
        self.confirming = false;
        self.problem = None;
        let (view, project) = (self.view.clone(), self.project.clone());
        self._asking = cx.spawn(async move |this, cx| {
            let list = json!({"type": "list_remembered_permissions", "cwd": project});
            let mut problem = None;
            for command in command.into_iter().chain([list]) {
                let answer = view.update(cx, |view, _| view.session.ask(command));
                let answer = answer.recv().await.unwrap_or_default();
                if answer["success"] != true {
                    let reason = answer["error"].as_str();
                    let reason = reason.unwrap_or("The engine isn't connected.");
                    problem.get_or_insert(reason.to_string());
                }
                let Some(rules) = answer["data"]["rules"].as_array() else {
                    continue;
                };
                let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
                let rules = rules
                    .iter()
                    .map(|rule| (text(&rule["permission"]), text(&rule["pattern"])));
                let rules = rules.collect();
                // Fails only if the dialog closed meanwhile, here and below.
                let _ = this.update(cx, |this, _| this.rules = Some(rules));
            }
            let _ = this.update(cx, |this, cx| {
                this.problem = problem.map(Into::into);
                cx.notify();
            });
        });
        cx.notify();
    }

    fn remove(&mut self, rule: Option<&(String, String)>, cx: &mut Context<Self>) {
        let mut command = json!({"type": "remove_remembered_permission", "cwd": self.project});
        match rule {
            Some((permission, pattern)) => {
                command["permission"] = json!(permission);
                command["pattern"] = json!(pattern);
            }
            None => command["all"] = json!(true),
        }
        self.change(Some(command), cx);
    }
}

impl Render for Rules {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let busy = !self._asking.is_ready();
        let rules = self.rules.as_deref().unwrap_or_default();
        let rows = rules.iter().enumerate().map(|(ix, rule)| {
            let removed = rule.clone();
            let text = v_flex()
                .min_w_0()
                .flex_1()
                .child(div().text_sm().map(|text| {
                    match &*rule.1 {
                        "*" => text.child("Everything"),
                        pattern => text
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(pattern.to_string()),
                    }
                }))
                .child(div().text_xs().text_color(muted).child(kind(&rule.0)));
            let remove = Button::new(("remove-rule", ix))
                .ghost()
                .small()
                .label("Remove")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| this.remove(Some(&removed), cx)));
            h_flex().gap_2().child(text).child(remove)
        });
        let rows: Vec<_> = rows.collect();
        let empty = match &self.rules {
            Some(rules) if rules.is_empty() => {
                Some("Nothing yet. If you answer a question with Allow always, it appears here.")
            }
            None if self.problem.is_none() => Some("Loading…"),
            _ => None,
        };
        let all = (rows.len() > 1).then(|| {
            let button = Button::new("remove-rules").small().disabled(busy);
            if !self.confirming {
                return h_flex().child(button.ghost().label("Remove all").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.confirming = true;
                        cx.notify();
                    },
                )));
            }
            let cancel = Button::new("keep-rules").ghost().small().label("Cancel");
            h_flex()
                .gap_1()
                .child(
                    button
                        .danger()
                        .label("Remove all")
                        .on_click(cx.listener(|this, _, _, cx| this.remove(None, cx))),
                )
                .child(cancel.on_click(cx.listener(|this, _, _, cx| {
                    this.confirming = false;
                    cx.notify();
                })))
        });
        v_flex()
            .gap_3()
            .child(div().text_sm().text_color(muted).child(
                "The agent does this without asking, in every thread of this project. If you remove something, the approval mode decides again.",
            ))
            .children(empty.map(|text| div().text_sm().child(text)))
            .child(
                v_flex()
                    .id("rules")
                    .max_h(window.viewport_size().height * 0.6)
                    .overflow_y_scroll()
                    .gap_2()
                    .children(rows),
            )
            .children(all)
            .children(self.problem.clone().map(|text| {
                div().text_sm().text_color(cx.theme().danger).child(text)
            }))
    }
}

/// What a permission of the engine lets the agent do.
fn kind(permission: &str) -> String {
    match permission {
        "bash" => "Run commands".into(),
        "edit" => "Change files".into(),
        "read" => "Read files".into(),
        "external_directory" => "Use files outside the project".into(),
        "eval" => "Run code".into(),
        "grep" => "Search in files".into(),
        "list" => "List files".into(),
        other => format!("Permission: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root};

    #[gpui_kit::test]
    fn removes_a_rule_and_reads_the_rest(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, _| view.session.engine = Some(engine));
        let rules = cx.update(|cx| cx.new(|cx| Rules::new(view.clone(), "/p".into(), cx)));
        cx.run_until_parked();
        let next = || -> Value { serde_json::from_str(&sent.try_recv().unwrap()).unwrap() };
        let answer = |request: &Value, mut answer: Value, cx: &mut TestAppContext| {
            answer["type"] = json!("response");
            answer["id"] = request["id"].clone();
            view.update(cx, |view, cx| {
                view.receive(vec![EngineEvent::Record(answer)], cx);
            });
            cx.run_until_parked();
        };
        let git = json!({"permission": "bash", "pattern": "git *"});
        let edit = json!({"permission": "edit", "pattern": "*"});
        let list = json!({"success": true, "data": {"rules": [git, edit]}});
        answer(&next(), list, cx);

        rules.update(cx, |this, cx| {
            let rule = this.rules.as_ref().unwrap()[0].clone();
            this.remove(Some(&rule), cx);
        });
        cx.run_until_parked();
        let remove = next();
        assert_eq!(
            (&remove["type"], &remove["cwd"], &remove["pattern"]),
            (
                &json!("remove_remembered_permission"),
                &json!("/p"),
                &json!("git *")
            )
        );
        assert_eq!(remove.get("all"), None);
        answer(&remove, json!({"success": false, "error": "locked"}), cx);
        let left = json!({"success": true, "data": {"rules": [edit]}});
        answer(&next(), left, cx);
        rules.update(cx, |this, _| {
            assert_eq!(this.problem.as_deref(), Some("locked"));
            assert_eq!(this.rules, Some(vec![("edit".into(), "*".into())]));
        });
    }
}
