//! The dialog for accounts and API keys. They count for all of omo on this computer.

use gpui_kit::component::WindowExt as _;

use super::*;
use crate::accounts::{Account, Provider};

/// The regions that the engine offers for keys of Kimi Code.
const KIMI: &str = "kimi-coding";
const REGIONS: [(&str, &str); 2] = [("global", "Global"), ("mainland-cn", "Mainland China")];

pub(super) struct SignIns {
    view: Entity<ThreadView>,
    /// The provider that you add a key for.
    adding: Option<Provider>,
    region: &'static str,
    key: Entity<InputState>,
    /// The provider couldn't say whether the key works.
    unchecked: bool,
    /// The provider and account that you are asked about before omo forgets them.
    confirming: Option<(String, Option<String>)>,
    /// The engine works on your last change.
    busy: bool,
    notice: Option<(SharedString, bool)>,
    _events: [Subscription; 2],
}

/// Opens the dialog, and asks the engine for what it shows.
pub(super) fn open(view: Entity<ThreadView>, window: &mut Window, cx: &mut App) {
    view.update(cx, |view, _| view.session.request_providers());
    let content = cx.new(|cx| SignIns::new(view, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Accounts and API keys")
            .w(px(560.))
            .child(content.clone())
    });
}

impl SignIns {
    fn new(view: Entity<ThreadView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("API key")
        });
        let typed = cx.subscribe_in(&key, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => this.add_key(window, cx),
            InputEvent::Change => {
                this.unchecked = false;
                cx.notify();
            }
            _ => {}
        });
        let changed = cx.observe(&view, |_, _, cx| cx.notify());
        Self {
            view,
            adding: None,
            region: REGIONS[0].0,
            key,
            unchecked: false,
            confirming: None,
            busy: false,
            notice: None,
            _events: [typed, changed],
        }
    }

    /// Sends a command, and then says how it went.
    fn change(&mut self, command: Value, done: String, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.notice = None;
        self.confirming = None;
        let answer = self.view.update(cx, |view, _| view.session.ask(command));
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.recv().await.unwrap_or_default();
            // Fails only if the dialog closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.notice = Some(outcome(&answer, done));
                this.view
                    .update(cx, |view, _| view.session.reload_accounts());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Saves the key once its provider accepts it, or if you insist.
    fn add_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.key.read(cx).value().trim().to_string();
        let Some(provider) = self
            .adding
            .clone()
            .filter(|_| !key.is_empty() && !self.busy)
        else {
            return;
        };
        let mut save = json!({"type": "login_api_key", "provider": provider.id, "key": key});
        if provider.id == KIMI {
            save["region"] = json!(self.region);
        }
        let mut check = save.clone();
        check["type"] = json!("verify_api_key");
        let checked = !self.unchecked;
        self.busy = true;
        self.notice = None;
        let view = self.view.clone();
        cx.spawn_in(window, async move |this, cx| {
            let ask = |command, cx: &mut gpui_kit::AsyncWindowContext| {
                view.update(cx, |view, _| view.session.ask(command))
            };
            if checked {
                let answer = ask(check, cx).recv().await.unwrap_or_default();
                let problem = refusal(&answer, &provider.name);
                if let Some((text, insist)) = problem {
                    // Fails only if the dialog closed meanwhile, here and below.
                    let _ = this.update(cx, |this, cx| {
                        this.busy = false;
                        this.unchecked = insist;
                        this.notice = Some((text.into(), true));
                        cx.notify();
                    });
                    return;
                }
            }
            let answer = ask(save, cx).recv().await.unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                let done = format!("Saved the API key for {}.", provider.name);
                let (text, error) = outcome(&answer, done);
                if !error {
                    this.adding = None;
                    this.unchecked = false;
                    this.key.update(cx, |key, cx| key.set_value("", window, cx));
                }
                this.notice = Some((text, error));
                this.view
                    .update(cx, |view, _| view.session.reload_accounts());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Asks first, because omo can't undo this.
    fn forget(
        &self,
        id: (&'static str, usize),
        label: &'static str,
        provider: &Provider,
        account: Option<&Account>,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = account.map(|account| account.name.clone());
        let asked = (provider.id.clone(), name.clone());
        let button = Button::new(id).small().disabled(self.busy);
        if self.confirming.as_ref() != Some(&asked) {
            return div().child(button.ghost().label(label).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.confirming = Some(asked.clone());
                    cx.notify();
                },
            )));
        }
        let mut command = json!({"type": "logout", "provider": provider.id});
        match account {
            // Its sign-in is gone, and only its name is left.
            Some(account) if account.signed_out => {
                command["type"] = json!("account_remove");
                command["name"] = json!(account.name);
            }
            Some(account) => command["slotId"] = json!(account.name),
            None => {}
        }
        if command["type"] == "logout"
            && let Some(login) = &provider.login
        {
            command["expectedLoginId"] = json!(login);
        }
        let who = account.map_or(&provider.name, |account| &account.label);
        let done = format!("omo no longer uses {who}.");
        let cancel = Button::new("keep-account").ghost().small().label("Cancel");
        h_flex()
            .gap_1()
            .child(button.danger().label(label).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.change(command.clone(), done.clone(), window, cx);
                },
            )))
            .child(cancel.on_click(cx.listener(|this, _, _, cx| {
                this.confirming = None;
                cx.notify();
            })))
    }

    fn render_accounts(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let session = &self.view.read(cx).session;
        let known = session.providers.iter().filter(|p| p.subscription);
        let groups: Vec<_> = known
            .filter_map(|provider| {
                let accounts = session.accounts.get(&provider.id)?;
                (!accounts.is_empty()).then(|| (provider.clone(), accounts.clone()))
            })
            .collect();
        let muted = cx.theme().muted_foreground;
        let mut row = 0;
        let mut rows = Vec::new();
        for (provider, accounts) in groups {
            rows.push(div().font_medium().child(provider.name.clone()));
            for (ix, account) in accounts.iter().enumerate() {
                row += 1;
                let status = match &account.trouble {
                    Some(trouble) => sentence(trouble),
                    None if account.pinned => "Always used first".into(),
                    None if account.active => "In use".into(),
                    None => "Ready".into(),
                };
                let id = provider.id.clone();
                let up =
                    (ix > 0 && !account.signed_out && !accounts[ix - 1].signed_out).then(|| {
                        let names = accounts::moved_up(&accounts, &account.name);
                        let command =
                            json!({"type": "account_order", "provider": id, "names": names});
                        let done = format!("omo tries {} earlier.", account.label);
                        Button::new(("account-up", row))
                            .ghost()
                            .small()
                            .icon(IconName::ArrowUp)
                            .accessibility_label("Use earlier")
                            .tooltip("Use earlier")
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(command.clone(), done.clone(), window, cx);
                            }))
                    });
                let unpin = account.pinned.then(|| {
                    let command = json!({"type": "account_pin", "provider": id, "name": null});
                    Button::new(("account-unpin", row))
                        .ghost()
                        .small()
                        .label("Unpin")
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let done = "omo uses the accounts in order again.".to_string();
                            this.change(command.clone(), done, window, cx);
                        }))
                });
                let label = if account.signed_out {
                    "Remove"
                } else {
                    "Sign out"
                };
                let forget = self.forget(("sign-out", row), label, &provider, Some(account), cx);
                let text = v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(div().truncate().child(account.label.clone()))
                    .child(div().text_xs().text_color(muted).child(status));
                rows.push(
                    h_flex()
                        .gap_1()
                        .child(text)
                        .children(up)
                        .children(unpin)
                        .child(forget),
                );
            }
        }
        rows
    }

    fn render_keys(&self, cx: &mut Context<Self>) -> Vec<Div> {
        let providers = &self.view.read(cx).session.providers;
        let signed_in = |id: &str| {
            let mut all = providers.iter();
            all.any(|p| p.id == id && p.subscription && p.configured)
        };
        let keys = providers.iter();
        let keys: Vec<_> = keys
            .filter(|p| !p.subscription && p.configured && !signed_in(&p.id))
            .cloned()
            .collect();
        let muted = cx.theme().muted_foreground;
        let rows = keys.iter().enumerate().map(|(ix, provider)| {
            let stored = provider.source.as_deref() == Some("stored");
            let details = match (&provider.hint, stored) {
                (Some(hint), _) => format!("Ends in {hint}"),
                (None, true) => "Saved in omo".into(),
                (None, false) => "Set outside omo's sign-in, for example in models.json".into(),
            };
            let text = v_flex()
                .min_w_0()
                .flex_1()
                .child(div().truncate().child(provider.name.clone()))
                .child(div().text_xs().text_color(muted).child(details));
            let forget =
                stored.then(|| self.forget(("remove-key", ix), "Remove", provider, None, cx));
            h_flex().gap_1().child(text).children(forget)
        });
        rows.collect()
    }

    fn render_adding(&self, cx: &mut Context<Self>) -> Div {
        let providers = self.view.read(cx).session.providers.iter();
        let choices: Vec<_> = providers
            .filter(|p| !p.subscription && !accounts::PROVIDERS.contains(&&*p.id))
            .cloned()
            .collect();
        let dialog = cx.entity();
        let label = match &self.adding {
            Some(provider) => provider.name.clone(),
            None => "Add an API key…".into(),
        };
        let choose = Button::new("key-provider")
            .outline()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(self.busy || choices.is_empty())
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(320.));
                choices.iter().fold(menu, |menu, provider| {
                    let (dialog, provider) = (dialog.clone(), provider.clone());
                    let item = PopupMenuItem::new(provider.name.clone());
                    menu.item(item.on_click(move |_, window, cx| {
                        dialog.update(cx, |this, cx| {
                            this.adding = Some(provider.clone());
                            this.unchecked = false;
                            this.notice = None;
                            this.key.update(cx, |key, cx| key.focus(window, cx));
                            cx.notify();
                        });
                    }))
                })
            });
        let Some(provider) = &self.adding else {
            return h_flex().child(choose);
        };
        let regions = (provider.id == KIMI).then(|| {
            h_flex()
                .gap_1()
                .children(REGIONS.iter().map(|(region, label)| {
                    Button::new(*region)
                        .small()
                        .map(|button| {
                            if self.region == *region {
                                button.primary()
                            } else {
                                button.outline()
                            }
                        })
                        .label(*label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.region = region;
                            cx.notify();
                        }))
                }))
        });
        let save = Button::new("save-key")
            .primary()
            .small()
            .label(if self.unchecked {
                "Save anyway"
            } else {
                "Save"
            })
            .loading(self.busy)
            .disabled(self.busy || self.key.read(cx).value().trim().is_empty())
            .on_click(cx.listener(|this, _, window, cx| this.add_key(window, cx)));
        let cancel = Button::new("cancel-key")
            .ghost()
            .small()
            .label("Cancel")
            .on_click(cx.listener(|this, _, window, cx| {
                this.adding = None;
                this.notice = None;
                this.key.update(cx, |key, cx| key.set_value("", window, cx));
                cx.notify();
            }));
        v_flex()
            .gap_2()
            .child(h_flex().child(choose))
            .children(regions)
            .child(Input::new(&self.key))
            .child(h_flex().gap_1().child(save).child(cancel))
    }

    fn render_sign_in(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = &self.view.read(cx).session;
        let choices = session.providers.iter().filter(|p| p.subscription);
        let choices: Vec<_> = choices.cloned().collect();
        let waiting = session.signing_in.is_some();
        let view = self.view.clone();
        Button::new("add-account")
            .outline()
            .small()
            .label("Sign in…")
            .dropdown_caret(true)
            .disabled(self.busy || waiting || choices.is_empty())
            .dropdown_menu(move |menu, _, _| {
                choices.iter().fold(menu, |menu, provider| {
                    let (view, id) = (view.clone(), provider.id.clone());
                    let item = PopupMenuItem::new(provider.name.clone());
                    menu.item(item.on_click(move |_, window, cx| {
                        // The thread shows what the sign-in asks.
                        window.close_dialog(cx);
                        view.update(cx, |view, cx| view.sign_in(&id, cx));
                    }))
                })
            })
    }
}

impl Render for SignIns {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let heading = |text: &'static str| div().text_sm().text_color(muted).child(text);
        let color = |error| if error { cx.theme().danger } else { muted };
        let notice = self.notice.as_ref().map(|(text, error)| {
            div()
                .text_sm()
                .text_color(color(*error))
                .child(text.clone())
        });
        let accounts = self.render_accounts(cx);
        let keys = self.render_keys(cx);
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("These count for all of omo on this computer, also in the terminal."),
            )
            .child(
                v_flex()
                    .id("sign-ins")
                    .max_h(window.viewport_size().height * 0.6)
                    .overflow_y_scroll()
                    .gap_2()
                    .child(heading("Accounts"))
                    .children(accounts)
                    .child(h_flex().child(self.render_sign_in(cx)))
                    .child(heading("API keys"))
                    .children(keys)
                    .child(self.render_adding(cx)),
            )
            .children(notice)
    }
}

fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(|letter| letter.to_uppercase());
    first.into_iter().flatten().chain(letters).collect()
}

/// What to tell you about the engine's answer, and whether it is an error.
fn outcome(answer: &Value, done: String) -> (SharedString, bool) {
    if answer["success"] != true {
        let reason = answer["error"].as_str();
        let reason = reason.unwrap_or("The engine isn't connected.");
        return (reason.to_string().into(), true);
    }
    let data = &answer["data"];
    if data["status"] == "remote_revocation_unconfirmed" {
        let text = "Signed out here, but ChatGPT didn't confirm it. Disconnect the app in ChatGPT Settings.";
        return (text.into(), true);
    }
    let notices = data["notices"].as_array().into_iter().flatten();
    let notices = notices.chain(data.get("notice")).filter_map(Value::as_str);
    let mut text = done;
    for notice in notices {
        text = format!("{text} {notice}");
    }
    if let Some(backup) = data["backupPath"].as_str() {
        text = format!("{text} It replaced a sign-in. A backup is in {backup}.");
    }
    (text.into(), false)
}

/// Why not to save a key, and whether you may insist. None if it is fine, or if its
/// provider has no way to check it.
fn refusal(answer: &Value, provider: &str) -> Option<(String, bool)> {
    if answer["success"] != true {
        return Some((outcome(answer, String::new()).0.into(), false));
    }
    let data = &answer["data"];
    match data["reason"].as_str() {
        _ if data["ok"] == true => None,
        Some("unsupported") => None,
        Some("rejected") => Some((format!("{provider} rejected this key."), false)),
        _ => Some((
            format!("Could not reach {provider} to check this key."),
            true,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root};

    #[gpui_kit::test]
    fn asks_before_signing_out_and_checks_a_key_before_saving_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let next = || -> Value { serde_json::from_str(&sent.try_recv().unwrap()).unwrap() };
        let answer = |request: &Value, data: Value, cx: &mut TestAppContext| {
            let answer =
                json!({"type": "response", "id": request["id"], "success": true, "data": data});
            view.update(cx, |view, cx| {
                view.receive(vec![EngineEvent::Record(answer)], cx);
            });
            cx.run_until_parked();
        };
        let mut content = None;
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |view, _| view.session.engine = Some(engine));
            content = Some(cx.new(|cx| SignIns::new(view.clone(), window, cx)));
            view.update(cx, |view, _| view.session.request_providers());
        })
        .unwrap();
        let content = content.unwrap();
        let providers = json!({"providers": [
            {"id": "chatgpt-subscription", "name": "ChatGPT", "authType": "oauth",
                "status": {"configured": true}, "loginId": "l1"},
            {"id": "deepseek", "name": "DeepSeek", "authType": "api_key",
                "status": {"configured": false}}]});
        answer(&next(), providers, cx);

        let provider = |ix: usize, cx: &TestAppContext| {
            view.read_with(cx, |view, _| view.session.providers[ix].clone())
        };
        let (chatgpt, deepseek) = (provider(0, cx), provider(1, cx));
        let account = accounts::accounts(&json!({"accounts": [{"name": "a"}]})).remove(0);
        cx.update_window(window.into(), |_, window, cx| {
            content.update(cx, |this, cx| {
                this.forget(("x", 0), "Sign out", &chatgpt, Some(&account), cx);
                assert!(sent.try_recv().is_err());
                this.adding = Some(deepseek);
                this.key
                    .update(cx, |key, cx| key.set_value("wrong", window, cx));
                this.add_key(window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        let check = next();
        assert_eq!(check["type"], "verify_api_key");
        answer(&check, json!({"ok": false, "reason": "rejected"}), cx);
        assert!(sent.try_recv().is_err());
        content.update(cx, |this, _| {
            assert_eq!(
                this.notice.as_ref().unwrap().0,
                "DeepSeek rejected this key."
            );
        });

        let add = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                content.update(cx, |this, cx| this.add_key(window, cx));
            })
            .unwrap();
            cx.run_until_parked();
        };
        add(cx);
        answer(&next(), json!({"ok": false, "reason": "unreachable"}), cx);
        content.update(cx, |this, _| assert!(this.unchecked));
        add(cx);
        let save = next();
        assert_eq!(
            (&save["type"], &save["key"]),
            (&json!("login_api_key"), &json!("wrong"))
        );
        answer(&save, Value::Null, cx);
        content.update(cx, |this, cx| {
            assert!(this.adding.is_none() && this.key.read(cx).value().is_empty());
        });
    }
}
