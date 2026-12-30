//! The dialog for the branches of a thread. A changed message starts a new one, and omo
//! keeps the old one in the thread's file.

use gpui_kit::component::WindowExt as _;

use super::*;
use crate::transcript::{stored_at, text_of};

#[derive(Debug, PartialEq)]
struct Branch {
    /// The id of its last message.
    tip: String,
    /// The first message that no other branch has.
    title: String,
    /// The last reply.
    reply: String,
    /// When its last message was stored.
    at: i64,
    current: bool,
}

/// Lists the branches of a thread, latest first. `leaf` is where the thread goes on.
fn branches(entries: &[Value], leaf: Option<&str>) -> Vec<Branch> {
    let id = |entry: &Value| entry["id"].as_str().map(str::to_string);
    let parent = |entry: &Value| entry["parentId"].as_str().map(str::to_string);
    let is_message = |entry: &Value| entry["type"] == "message";
    let by_id: HashMap<_, _> = entries
        .iter()
        .filter_map(|entry| Some((id(entry)?, entry)))
        .collect();
    // An entry always comes after its parent. This counts the ways that go on from each.
    let mut ways: HashMap<Option<String>, usize> = HashMap::new();
    let mut tips = Vec::new();
    for entry in entries.iter().rev() {
        let goes_on = ways.contains_key(&id(entry));
        if is_message(entry) && !goes_on {
            tips.push(entry);
        }
        if is_message(entry) || goes_on {
            *ways.entry(parent(entry)).or_default() += 1;
        }
    }
    // The leaf can be a note of the engine behind the message.
    let mut current = leaf.and_then(|leaf| by_id.get(leaf));
    for _ in 0..entries.len() {
        current = match current {
            Some(entry) if !is_message(entry) => parent(entry).and_then(|id| by_id.get(&id)),
            _ => break,
        };
    }
    let current = current.and_then(|entry| id(entry));
    let line = |entry: &Value| {
        let text = text_of(&entry["message"]);
        let line = text.lines().find(|line| !line.trim().is_empty());
        line.map(|line| line.trim().chars().take(200).collect::<String>())
    };
    let branch = |tip: &&Value| {
        let (mut title, mut reply) = (None, None);
        let mut next = Some(*tip);
        // A damaged file can have a loop.
        for _ in 0..entries.len() {
            let Some(entry) = next else { break };
            match entry["message"]["role"].as_str() {
                Some("user") => title = line(entry).or(title),
                Some("assistant") => {
                    reply = reply.or_else(|| line(entry));
                    title = title.or_else(|| line(entry));
                }
                _ => {}
            }
            let before = parent(entry);
            if ways.get(&before).is_some_and(|ways| *ways > 1) {
                break;
            }
            next = before.and_then(|id| by_id.get(&id)).copied();
        }
        let tip_id = id(tip)?;
        Some(Branch {
            current: current.as_ref() == Some(&tip_id),
            tip: tip_id,
            title: title.unwrap_or_else(|| "Message without text".into()),
            reply: reply.unwrap_or_default(),
            at: stored_at(tip),
        })
    };
    tips.iter().filter_map(branch).collect()
}

struct Branches {
    view: Entity<ThreadView>,
    /// None until they were read.
    found: Option<Result<Vec<Branch>>>,
    _reading: Task<()>,
    _changed: Subscription,
}

pub(super) fn open(view: Entity<ThreadView>, window: &mut Window, cx: &mut App) {
    let content = cx.new(|cx| Branches::new(view, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title("Branches of this thread")
            .w(px(560.))
            .child(content.clone())
    });
}

impl Branches {
    fn new(view: Entity<ThreadView>, cx: &mut Context<Self>) -> Self {
        let (leaf, file) = view.update(cx, |view, _| {
            let read = json!({"type": "get_entries", "tail": 1});
            (view.session.ask(read), view.session.file.clone())
        });
        let reading = cx.spawn(async move |this, cx| {
            let answer = leaf.recv().await.unwrap_or_default();
            let found = cx.background_spawn(async move {
                let leaf = answer["data"]["leafId"].as_str();
                match file.filter(|file| file.exists()) {
                    Some(file) => anyhow::Ok(branches(&threads::entries(&file)?, leaf)),
                    None => Ok(Vec::new()),
                }
            });
            let found = found.await;
            // Fails only if the dialog closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.found = Some(found);
                cx.notify();
            });
        });
        Self {
            _changed: cx.observe(&view, |_, _, cx| cx.notify()),
            view,
            found: None,
            _reading: reading,
        }
    }
}

impl Render for Branches {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let ready = self.view.read(cx).can_switch();
        let (found, note) = match &self.found {
            None => (&[][..], "Loading…".to_string()),
            Some(Err(error)) => (&[][..], format!("Could not read the thread: {error:#}")),
            Some(Ok(found)) if found.len() < 2 => (
                &[][..],
                "This thread has only one branch. If you change a message, a new branch starts, and the old one stays here.".into(),
            ),
            Some(Ok(found)) => (
                &found[..],
                "If you open a branch, the thread goes on from its end. Files that the agent changed stay as they are.".into(),
            ),
        };
        let rows = found.iter().enumerate().map(|(ix, branch)| {
            let details = [
                turns::timestamp(Some(branch.at)),
                Some(branch.reply.clone()),
            ];
            let details = details
                .into_iter()
                .flatten()
                .filter(|text| !text.is_empty());
            let details = details.collect::<Vec<_>>().join(" · ");
            let text = v_flex()
                .min_w_0()
                .flex_1()
                .child(div().truncate().child(branch.title.clone()))
                .child(div().text_xs().text_color(muted).truncate().child(details));
            let row = h_flex().gap_2().child(text);
            if branch.current {
                return row.child(div().px_2().text_color(muted).child("Current"));
            }
            let tip = branch.tip.clone();
            row.child(
                Button::new(("open-branch", ix))
                    .outline()
                    .small()
                    .label("Open")
                    .disabled(!ready)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let tip = tip.clone();
                        this.view.update(cx, |view, cx| view.open_branch(tip, cx));
                        window.close_dialog(cx);
                    })),
            )
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .gap_3()
            .text_sm()
            .child(div().text_color(muted).child(note))
            .child(
                v_flex()
                    .id("branches")
                    .max_h(window.viewport_size().height * 0.6)
                    .overflow_y_scroll()
                    .gap_2()
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_what_each_branch_has_for_itself() {
        let note = |id: &str, parent: &str| json!({"type": "custom", "id": id, "parentId": parent});
        let message = |id: &str, parent: Value, role: &str| {
            json!({"type": "message", "id": id, "parentId": parent,
                "message": {"role": role, "content": format!("text {id}")}})
        };
        let entries = [
            message("a", Value::Null, "user"),
            message("b", json!("a"), "assistant"),
            note("n", "b"),
            message("c", json!("n"), "user"),
            message("d", json!("c"), "assistant"),
            message("e", json!("n"), "user"),
            message("f", json!("e"), "assistant"),
            message("g", json!("f"), "user"),
            message("h", json!("g"), "assistant"),
            note("m", "h"),
        ];
        let found = branches(&entries, Some("m"));
        let found: Vec<_> = found
            .iter()
            .map(|branch| (&*branch.tip, &*branch.title, &*branch.reply, branch.current))
            .collect();
        assert_eq!(
            found,
            [
                ("h", "text e", "text h", true),
                ("d", "text c", "text d", false)
            ]
        );
        assert_eq!(branches(&entries[..2], Some("b")).len(), 1);
        assert!(branches(&[], None).is_empty());
    }
}
