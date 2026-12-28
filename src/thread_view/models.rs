//! A searchable model list, alive only while its menu is open.

use gpui_kit::{
    ScrollStrategy, UniformListScrollHandle, WeakEntity,
    component::input::{Input, InputState},
    uniform_list,
};

use super::*;

pub(super) fn thinking_label(level: &str) -> String {
    match level {
        "xhigh" => "Extra high".into(),
        "max" => "Maximum".into(),
        "off" | "none" => "Off".into(),
        "" => "Default".into(),
        _ => capitalize(level),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| format!("{}{}", first.to_uppercase(), chars.as_str()))
        .unwrap_or_default()
}

fn provider_label(provider: &str) -> String {
    match usage::provider_name(provider) {
        "openai" => "OpenAI".into(),
        "openai-codex" => "OpenAI Codex".into(),
        "github-copilot" => "GitHub Copilot".into(),
        "openrouter" => "OpenRouter".into(),
        other => other
            .split(['-', '_'])
            .map(capitalize)
            .collect::<Vec<_>>()
            .join(" "),
    }
}

// Names are not unique, even within the same provider.
type Key = (String, String);

impl Model {
    fn key(&self) -> Key {
        (self.provider.clone(), self.id.clone())
    }
}

#[derive(Default)]
struct Choices {
    favorites: Vec<Key>,
    recent: Vec<Key>,
}

impl Choices {
    fn load(path: &std::path::Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let mut data: Value = serde_json::from_slice(&std::fs::read(path)?)?;
        Ok(Self {
            favorites: serde_json::from_value(data["favorites"].take())?,
            recent: serde_json::from_value(data["recent"].take())?,
        })
    }

    fn save(&self, path: &std::path::Path) -> Result<()> {
        threads::write_json(
            path,
            &json!({"favorites": self.favorites, "recent": self.recent}),
        )
    }

    fn choose(&mut self, key: Key) {
        self.recent.retain(|old| *old != key);
        self.recent.insert(0, key);
        self.recent.truncate(4);
    }

    fn toggle(&mut self, key: Key) {
        if let Some(index) = self.favorites.iter().position(|old| *old == key) {
            self.favorites.remove(index);
        } else {
            self.favorites.push(key);
        }
    }

    fn rows(&self, models: &[Model], query: &str) -> Vec<Row> {
        let query = query.to_lowercase();
        let mut rows = Vec::new();
        for (index, model) in models.iter().enumerate() {
            let provider = provider_label(&model.provider);
            let text =
                format!("{} {} {} {provider}", model.name, model.id, model.provider).to_lowercase();
            if !query.split_whitespace().all(|word| text.contains(word)) {
                continue;
            }
            let key = model.key();
            let favorite = self.favorites.contains(&key);
            let recent = self.recent.iter().position(|old| *old == key);
            let (group, order) = if favorite {
                ("Favorites".to_string(), 0)
            } else if let Some(rank) = recent {
                ("Recent".to_string(), rank + 1)
            } else {
                (provider.clone(), usize::MAX)
            };
            rows.push(Row {
                index,
                group,
                order,
                favorite,
                provider,
            });
        }
        rows.sort_by_key(|row| (row.order, row.group.clone(), models[row.index].name.clone()));
        rows
    }
}

struct Row {
    index: usize,
    group: String,
    order: usize,
    favorite: bool,
    provider: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Heading(usize),
    Choice(usize),
}

const LINE_HEIGHT: f32 = 1.875;

pub(super) struct ModelPicker {
    thread: WeakEntity<ThreadView>,
    models: Vec<Model>,
    current: Option<usize>,
    choices: Choices,
    file: Option<PathBuf>,
    pub(super) search: Entity<InputState>,
    _events: Subscription,
    rows: Vec<Row>,
    picked: usize,
    lines: Vec<Line>,
    scroll: UniformListScrollHandle,
}

impl ModelPicker {
    pub(super) fn new(
        thread: &ThreadView,
        view: WeakEntity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search models or providers"));
        let events = cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            InputEvent::Change => this.filter(None, cx),
            InputEvent::PressEnter { shift: false, .. } => this.choose(this.picked, window, cx),
            _ => {}
        });
        let mut file = cx
            .try_global::<crate::layout::SettingsFile>()
            .map(|settings| settings.0.with_file_name("models.json"));
        let choices = file
            .as_deref()
            .map(Choices::load)
            .transpose()
            .unwrap_or_else(|error| {
                eprintln!("Could not load model choices: {error:#}");
                file = None;
                None
            })
            .unwrap_or_default();
        let current = thread.session.models.iter().position(|model| {
            model.provider == thread.session.provider
                && Some(&model.id) == thread.session.model_id.as_ref()
        });
        let mut picker = Self {
            thread: view,
            models: thread.session.models.clone(),
            current,
            choices,
            file,
            search,
            _events: events,
            rows: Vec::new(),
            picked: 0,
            lines: Vec::new(),
            scroll: UniformListScrollHandle::new(),
        };
        picker.filter(current, cx);
        if current.is_none() {
            picker.picked = picker.rows.len();
        }
        picker
    }

    fn save(&self) {
        if let Some(path) = &self.file
            && let Err(error) = self.choices.save(path)
        {
            eprintln!("Could not save model choices: {error:#}");
        }
    }

    fn filter(&mut self, selected: Option<usize>, cx: &mut Context<Self>) {
        self.rows = self
            .choices
            .rows(&self.models, &self.search.read(cx).value());
        self.lines.clear();
        for (ix, row) in self.rows.iter().enumerate() {
            if ix == 0 || row.group != self.rows[ix - 1].group {
                self.lines.push(Line::Heading(ix));
            }
            self.lines.push(Line::Choice(ix));
        }
        self.picked = self
            .rows
            .iter()
            .position(|row| Some(row.index) == selected)
            .unwrap_or(0);
        if self.picked == 0 {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        } else {
            self.reveal_choice();
        }
        cx.notify();
    }

    fn reveal_choice(&self) {
        if let Some(line) = self
            .lines
            .iter()
            .position(|line| *line == Line::Choice(self.picked))
        {
            self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
        }
    }

    fn navigate(&mut self, down: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let count = self.rows.len();
        if count > 0 {
            self.picked = if self.picked >= count {
                if down { 0 } else { count - 1 }
            } else {
                (self.picked + if down { 1 } else { count - 1 }) % count
            };
            self.reveal_choice();
            cx.notify();
        }
    }

    fn choose(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix) else { return };
        let model = &self.models[row.index];
        self.choices.choose(model.key());
        self.save();
        self.dismiss(Some(model), window, cx);
    }

    fn dismiss(&self, model: Option<&Model>, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.thread.update(cx, |view, cx| {
            view.model_picker = None;
            if let Some(model) = model {
                view.set_model(model, cx);
            }
            view.input.focus_handle(cx).focus(window, cx);
            cx.notify();
        });
    }

    fn render_line(&self, line: Line, keyboard: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, accent) = (theme.muted_foreground, theme.accent);
        match line {
            Line::Heading(ix) => h_flex()
                .w_full()
                .h(rems(LINE_HEIGHT))
                .px_1()
                .text_xs()
                .text_color(muted)
                .child(self.rows[ix].group.clone())
                .into_any_element(),
            Line::Choice(ix) => {
                let row = &self.rows[ix];
                let index = row.index;
                let model = &self.models[index];
                let selected = Some(index) == self.current;
                let star = Button::new(("model-star", index))
                    .ghost()
                    .xsmall()
                    .label(if row.favorite { "★" } else { "☆" })
                    .tooltip(if row.favorite {
                        "Remove from favorites"
                    } else {
                        "Add to favorites"
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.choices.toggle(this.models[index].key());
                        this.save();
                        this.filter(Some(index), cx);
                        this.search.focus_handle(cx).focus(window, cx);
                    }));
                let choice = h_flex()
                    .id(("model-choice", index))
                    .test_support()
                    .min_w_0()
                    .flex_1()
                    .gap_2()
                    .px_1()
                    .h_full()
                    .cursor_pointer()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(model.name.clone()),
                    )
                    .when(row.group != row.provider, |item| {
                        item.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .truncate()
                                .child(row.provider.clone()),
                        )
                    })
                    .when(selected, |item| {
                        item.child(Icon::new(IconName::Check).xsmall())
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(ix, window, cx)));
                h_flex()
                    .id(("model-row", index))
                    .w_full()
                    .h(rems(LINE_HEIGHT))
                    .rounded_md()
                    .when(keyboard && self.picked == ix, |item| item.bg(accent))
                    .when(!keyboard, |item| item.hover(|style| style.bg(accent)))
                    .child(choice)
                    .child(star)
                    .into_any_element()
            }
        }
    }
}

impl Render for ModelPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, foreground) = (theme.muted_foreground, theme.foreground);
        let height = (window.rem_size() * LINE_HEIGHT * self.lines.len() as f32)
            .min(window.viewport_size().height * 0.45);
        v_flex()
            .flex_1()
            .min_w_0()
            .py_1()
            .text_color(foreground)
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.navigate(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.navigate(false, cx)))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.dismiss(None, window, cx);
            }))
            .child(
                Input::new(&self.search)
                    .small()
                    .prefix(Icon::new(IconName::Search).xsmall())
                    .cleanable(true),
            )
            .when(self.lines.is_empty(), |list| {
                list.child(div().p_2().text_color(muted).child("No matching models"))
            })
            .when(!self.lines.is_empty(), |list| {
                list.child(
                    uniform_list(
                        "model-results",
                        self.lines.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                            let keyboard = window.last_input_was_keyboard();
                            range
                                .map(|i| this.render_line(this.lines[i], keyboard, cx))
                                .collect()
                        }),
                    )
                    .h(height)
                    .w_full()
                    .track_scroll(&self.scroll),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, base::Root, test::TestWindowExt as _};

    use super::*;

    fn model(provider: &str, id: &str) -> Model {
        Model {
            provider: provider.into(),
            id: id.into(),
            name: "Shared name".into(),
        }
    }

    #[gpui_kit::test]
    fn hover_long_model_list(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.models = (0..200)
                .map(|i| {
                    let id = format!("Model {i:03}");
                    Model {
                        provider: "openai".into(),
                        id: id.clone(),
                        name: id.into(),
                    }
                })
                .collect();
            view.session.models[3].name = "Model 003 with a longer name".into();
            cx.notify();
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.click("model", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.hover(("model-choice", 0_usize), cx);
            let mut samples = Vec::new();
            for i in 1..=40_usize {
                let start = std::time::Instant::now();
                window.hover(("model-choice", i % 4), cx);
                samples.push(start.elapsed());
            }
            samples.sort();
            eprintln!(
                "200-model hover + test redraw: median {:?}, p95 {:?}",
                samples[19], samples[37]
            );
            assert!(window.try_find(("model-choice", 3_usize)).is_some());
            let short = window.find(("model-choice", 0_usize)).bounds();
            let long = window.find(("model-choice", 3_usize)).bounds();
            assert!(short.size.width > window.rem_size() * 14.);
            assert_eq!(short.size.width, long.size.width);
            assert_eq!(
                window.find(("model-star", 0_usize)).bounds().origin.x,
                window.find(("model-star", 3_usize)).bounds().origin.x
            );
            assert!(window.try_find(("model-choice", 199_usize)).is_none());
            assert!(view.read(cx).model_picker.is_some());
            window.press("up", cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(("model-choice", 199_usize)).is_some());
            assert!(window.try_find(("model-choice", 0_usize)).is_none());
            window.hover(("model-choice", 198_usize), cx);
            window.click(("model-star", 198_usize), cx);
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(("model-choice", 198_usize)).is_some());
            let picker = view.read(cx).model_picker.as_ref().unwrap().read(cx);
            assert_eq!(picker.rows[0].index, 198);
            assert!(picker.rows[0].favorite);
            assert!(picker.search.focus_handle(cx).is_focused(window));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn search_keeps_focus_after_favoriting_and_returns_it_on_dismiss(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, cx| {
            view.session.engine = Some(engine);
            view.session.phase = Phase::Ready;
            view.session.models = vec![
                model("openai", "large"),
                model("anthropic", "small"),
                model("openai", "small"),
            ];
            view.session
                .show_model(&json!({"provider":"openai", "id":"small", "name":"Shared name"}));
            cx.notify();
        });
        let mut act = |action: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
            })
            .unwrap();
        };
        act(&|window, cx| window.click("model", cx));
        act(&|window, cx| window.click(("model-star", 0_usize), cx));
        act(&|window, cx| window.input("small", cx));
        act(&|window, cx| {
            assert!(window.try_find(("model-choice", 0_usize)).is_none());
            assert!(window.try_find(("model-choice", 1_usize)).is_some());
            window.press("down", cx);
        });
        act(&|window, cx| window.press("enter", cx));
        let command: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
        assert_eq!(command["provider"], "openai");
        assert_eq!(command["modelId"], "small");
        assert_eq!(command["scope"], "session");
        act(&|window, cx| {
            assert!(view.read(cx).input.focus_handle(cx).is_focused(window));
            view.update(cx, |view, cx| view.open_models(window, cx));
        });
        act(&|window, cx| window.press("escape", cx));
        act(&|window, cx| {
            assert!(view.read(cx).input.focus_handle(cx).is_focused(window));
            assert!(window.try_find(("model-choice", 1_usize)).is_none());
        });
    }

    #[test]
    fn search_and_saved_choices_distinguish_shared_names() {
        let models = [
            model("openai", "large"),
            model("anthropic-subscription", "small"),
            model("openai", "small"),
        ];
        let mut choices = Choices::default();
        assert_eq!(choices.rows(&models, "claude SMALL")[0].index, 1);
        assert!(choices.rows(&models, "missing").is_empty());
        choices.choose(models[0].key());
        choices.choose(models[2].key());
        choices.choose(models[0].key());
        choices.toggle(models[2].key());
        let path =
            std::env::temp_dir().join(format!("vellkite-choices-{}.json", std::process::id()));
        choices.save(&path).unwrap();
        let mut restored = Choices::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let groups = |choices: &Choices| {
            choices
                .rows(&models, "")
                .into_iter()
                .map(|row| (row.index, row.group))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            groups(&restored),
            [
                (2, "Favorites".into()),
                (0, "Recent".into()),
                (1, "Claude".into())
            ]
        );
        restored.toggle(models[2].key());
        assert_eq!(groups(&restored)[1], (2, "Recent".into()));
        assert_eq!(thinking_label("xhigh"), "Extra high");
    }
}
