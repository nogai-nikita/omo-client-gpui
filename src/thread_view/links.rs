//! Opens the files that a reply names.

use std::{fs, path::Path};

use gpui_kit::component::input::Position;

use super::*;

/// Longer files open too slowly here.
const MAX_FILE: u64 = 4 * 1024 * 1024;

enum Content {
    Text(String),
    Image(Arc<Image>),
    /// Something to look at in the file manager.
    Other,
}

impl Content {
    /// This blocks.
    fn read(path: &Path) -> Self {
        if let Attachment::Image(image) = attachments::read(path) {
            return Self::Image(image);
        }
        let short = fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_FILE);
        let bytes = short.then(|| fs::read(path).ok()).flatten();
        match bytes.map(String::from_utf8) {
            Some(Ok(text)) if !text.contains('\0') => Self::Text(text),
            _ => Self::Other,
        }
    }
}

/// The path and line that a link names. None if it leads to the web.
fn target(link: &str) -> Option<(String, Option<u32>)> {
    let path = link.strip_prefix("file://").unwrap_or(link);
    if path.contains("://") || path.starts_with("mailto:") || path.starts_with('#') {
        return None;
    }
    let path = decode(path);
    let (path, mut line) = match path.split_once("#L") {
        Some((path, line)) => (path.to_string(), number(line)),
        None => (path, None),
    };
    // Such as `main.rs:12`, `main.rs:12:5`, and `main.rs:12-20`.
    let mut path = path.as_str();
    while let Some((before, after)) = path.rsplit_once(':')
        && let Some(found) = number(after)
    {
        (path, line) = (before, Some(found));
    }
    Some((path.into(), line))
}

fn number(text: &str) -> Option<u32> {
    let digits = text.split('-').next()?;
    digits.parse().ok().filter(|line| *line > 0)
}

/// Replaces codes like `%20`. What is no code stays.
fn decode(path: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = path.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after.get(..2).filter(|_| *first == b'%');
        let byte = code.and_then(|code| hex::decode(code).ok());
        bytes.push(byte.as_ref().map_or(*first, |byte| byte[0]));
        rest = if byte.is_some() { &after[2..] } else { after };
    }
    String::from_utf8(bytes).unwrap_or_else(|_| path.into())
}

/// The path around this place of a reply. None if there is none, or if it is a link,
/// which opens by itself.
fn named(source: &str, offset: usize) -> Option<&str> {
    let ends = |c: char| c.is_whitespace() || "\"'`()[]<>*,;|".contains(c);
    let (before, after) = source.split_at_checked(offset)?;
    let start = before.rfind(ends).map_or(0, |at| {
        at + before[at..].chars().next().map_or(0, char::len_utf8)
    });
    let end = offset + after.find(ends).unwrap_or(after.len());
    let linked = source[..start].ends_with('[') || source[..start].ends_with("](");
    let word = source[start..end].trim_end_matches(['.', ':']);
    let path = word.contains(['/', '\\', '.']) && !word.contains("://");
    (path && !linked).then_some(word)
}

impl ThreadView {
    pub(super) fn open_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        match target(link) {
            Some((path, line)) => self.open_path(path, line, window, cx),
            None => cx.open_url(link),
        }
    }

    /// Opens the path that you clicked in the text of a reply.
    pub(super) fn open_named(
        &mut self,
        ix: usize,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.markdown.get(&ix).map(|state| state.read(cx)) else {
            return;
        };
        let Some(hit) = state.source_offset_for_point(event.position) else {
            return;
        };
        if let Item::Assistant(text) = &self.session.transcript.items()[ix]
            && let Some((path, line)) = named(text, hit.offset()).and_then(target)
        {
            self.open_path(path, line, window, cx);
        }
    }

    /// Shows a file here. The agent chose the path, so nothing is ever run: other files
    /// and folders only appear in the file manager.
    fn open_path(
        &mut self,
        path: String,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self
            .session
            .ask(json!({"type": "resolve_path", "path": path}));
        cx.spawn_in(window, async move |this, cx| {
            let answer = found.recv().await.unwrap_or_default();
            let Some(file) = answer["data"]["realpath"].as_str().map(PathBuf::from) else {
                let text = match answer["error"].as_str() {
                    Some(error) => format!("Could not open {path}: {error}"),
                    None if answer.is_null() => {
                        format!("Could not open {path}, because the thread isn't connected.")
                    }
                    None => format!("There is no {path} in this project."),
                };
                // Fails only if the window closed meanwhile, here and below.
                let _ = this.update(cx, |this, cx| this.notice(text, false, cx));
                return;
            };
            let read = file.clone();
            let reading = cx.background_spawn(async move { Content::read(&read) });
            let content = reading.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let inspector = match content {
                    Content::Other => return cx.reveal_path(&file),
                    Content::Image(image) => {
                        inspector::Inspector::images(vec![image], 0, window, cx)
                    }
                    Content::Text(text) => {
                        let title = file.display().to_string();
                        let start = Position::new(line.unwrap_or(1) - 1, 0);
                        inspector::Inspector::output(title, text, window, cx)
                            .scrolled_to(start, window, cx)
                    }
                };
                this.inspector = Some(inspector.of_file(file));
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        Modifiers, TestAppContext, VisualTestContext, component::Root, point,
        test::TestWindowExt as _,
    };

    #[gpui_kit::test]
    fn shows_a_text_file_at_its_line(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.executor().allow_parking();
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let open = |link: &str, data: Value, cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.session.phase = Phase::Ready;
                    this.open_link(link, window, cx);
                });
            })
            .unwrap();
            let asked: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
            assert_eq!(asked["type"], "resolve_path");
            let answer =
                json!({"type": "response", "id": asked["id"], "success": true, "data": data});
            view.update(cx, |this, cx| {
                this.receive(vec![EngineEvent::Record(answer)], cx);
            });
            cx.run_until_parked();
            asked["path"].clone()
        };
        view.update(cx, |this, _| this.session.engine = Some(engine));
        let missing = json!({"status": "not_found", "tried": []});
        assert_eq!(open("gone.rs:3", missing, cx), "gone.rs");
        view.update(cx, |this, _| {
            assert!(this.inspector.is_none());
            let last = this.session.transcript.items().last();
            assert!(matches!(last, Some(Item::Notice { text, .. }) if text.contains("gone.rs")));
        });
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let found = json!({"status": "found", "realpath": file, "kind": "file"});
        assert_eq!(open("Cargo.toml:2", found, cx), "Cargo.toml");
        view.update(cx, |this, _| assert!(this.inspector.is_some()));
    }

    #[gpui_kit::test]
    fn a_click_opens_links_and_with_a_key_also_paths(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let text = "Changed `src/a.rs:4` and [the docs](docs/b.md) today.";
        view.update(cx, |this, cx| {
            this.session.phase = Phase::Ready;
            this.session.engine = Some(engine);
            let reply = json!({"type": "message", "id": "a", "parentId": null,
                "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}});
            this.show(Transcript::from_entries(&[reply], None), cx);
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let key = cx.update(|_, cx| Modifiers::secondary_key(cx));
        let mut click = |word: &str, keys: Modifiers| {
            for _ in 0..3 {
                cx.update(|window, cx| window.render_frame(cx));
                cx.run_until_parked();
            }
            let offset = text.find(word).unwrap() + 1;
            let place = view.read_with(&cx, |this, cx| {
                let state = this.markdown.values().next().unwrap().read(cx);
                state.bounds_for_source_offset(offset, CaretAffinity::Downstream)
            });
            let place = place.unwrap();
            cx.simulate_click(place.center() + point(px(2.), px(0.)), keys);
            let asked = sent.try_recv().ok();
            assert!(sent.try_recv().is_err());
            asked.map(|asked| {
                let asked: Value = serde_json::from_str(&asked).unwrap();
                asked["path"].as_str().unwrap().to_string()
            })
        };
        assert_eq!(click("src/a.rs", Modifiers::none()), None);
        assert_eq!(click("src/a.rs", key).as_deref(), Some("src/a.rs"));
        assert_eq!(click("the docs", key).as_deref(), Some("docs/b.md"));
        assert_eq!(click("today", key), None);
        let link = click("the docs", Modifiers::none());
        assert_eq!(link.as_deref(), Some("docs/b.md"));
    }

    #[test]
    fn knows_what_a_link_names() {
        let file = |path: &str, line| Some((path.to_string(), line));
        assert_eq!(target("src/main.rs"), file("src/main.rs", None));
        assert_eq!(target("src/main.rs:12:5"), file("src/main.rs", Some(12)));
        assert_eq!(target("main.rs:12-20"), file("main.rs", Some(12)));
        assert_eq!(target("main.rs#L7-L9"), file("main.rs", Some(7)));
        assert_eq!(target("file:///tmp/a%20b.md"), file("/tmp/a b.md", None));
        assert_eq!(target(r"C:\code\a.rs:3"), file(r"C:\code\a.rs", Some(3)));
        assert_eq!(target("100%.txt"), file("100%.txt", None));
        for web in ["https://omo.dev/a", "mailto:a@b.c", "#top"] {
            assert_eq!(target(web), None);
        }
    }

    #[test]
    fn finds_the_path_around_a_click() {
        let text = "See `src/a.rs:3`, then [docs](docs/b.md) or héé/ü.txt. Done";
        let at = |word: &str| named(text, text.find(word).unwrap() + 1);
        assert_eq!(at("src/a.rs"), Some("src/a.rs:3"));
        assert_eq!(named(text, text.find("/ü").unwrap()), Some("héé/ü.txt"));
        assert_eq!(at("docs]"), None);
        assert_eq!(at("then"), None);
    }
}
