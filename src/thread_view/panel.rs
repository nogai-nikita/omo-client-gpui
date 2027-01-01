//! The panel beside the thread: where it works, what it does, and what omo has left.

use gpui_kit::{
    Hsla,
    component::{TitleBar, progress::Progress, tooltip::Tooltip},
};

use super::{inspector::Inspector, *};
use crate::layout::{self, Side};

/// Reserve space for window controls when no sidebar holds them.
///
/// Buttons in a title bar have to occlude it. Otherwise, Windows takes a press on them
/// for the start of a window move, and they never get the click.
pub fn window_bar(window: &Window, cx: &App) -> Option<impl IntoElement + use<>> {
    let layout = Layout::get(cx);
    let focus = layout.focus;
    (cfg!(windows) || !layout.list_open(layout.width(window))).then(|| {
        div().id("window-bar").w_full().flex_none().child(
            TitleBar::new()
                .border_0()
                .bg(cx.theme().background)
                .children(focus.then(|| {
                    div().occlude().child(
                        Button::new("exit-focus")
                            .ghost()
                            .small()
                            .label("Exit focus")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::workspace::FocusMode), cx)
                            }),
                    )
                })),
        )
    })
}

fn section(title: &'static str, aside: Option<AnyElement>, cx: &App) -> Div {
    v_flex().flex_none().gap_2().child(
        h_flex()
            .justify_between()
            .gap_2()
            .text_color(cx.theme().foreground)
            .text_xs()
            .child(div().font_semibold().child(title))
            .children(aside),
    )
}

fn meter(progress: Progress, cx: &App) -> Div {
    let background = cx.theme().sidebar;
    div()
        .relative()
        .w_full()
        .child(progress.small().rounded_none())
        .children((1..40).map(|tick| {
            div()
                .absolute()
                .top_0()
                .left(relative(tick as f32 / 40.))
                .h_full()
                .w(px(2.))
                .bg(background)
        }))
}

fn metric(label: &'static str, value: String, cx: &App) -> Div {
    h_flex()
        .justify_between()
        .gap_2()
        .text_xs()
        .child(div().text_color(cx.theme().muted_foreground).child(label))
        .child(
            div()
                .flex_none()
                .font_family(cx.theme().mono_font_family.clone())
                .child(value),
        )
}

/// The color of a meter, and of its text if that needs attention.
fn colors(level: Level, cx: &App) -> (Hsla, Hsla) {
    let theme = cx.theme();
    match level {
        Level::Normal => (theme.progress_bar, theme.muted_foreground),
        Level::High => (theme.warning, theme.warning),
        Level::Critical => (theme.danger, theme.danger),
    }
}

impl ThreadView {
    pub(super) fn panel_open(&mut self, window: &Window, cx: &App) -> bool {
        let layout = Layout::get(cx);
        if !layout.fits(layout.width(window)) {
            return self.peeking;
        }
        self.peeking = false;
        layout.shown
    }

    pub fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.panel_open(window, cx);
        let mut layout = Layout::get(cx);
        if !layout.fits(layout.width(window)) {
            self.peeking = !open;
        } else {
            layout.shown = !open;
            if let Err(error) = layout.apply(cx) {
                self.notice(format!("Could not save the panel: {error:#}"), true, cx);
            }
        }
        cx.notify();
    }

    /// Asks git about the thread's folder, which the agent may have changed.
    pub(super) fn read_git(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self
            .session
            .config
            .as_ref()
            .map(|config| config.cwd.clone())
        else {
            return;
        };
        let reading = cx.background_spawn(async move { folder::git(&folder) });
        self._git = cx.spawn(async move |this, cx| {
            let git = reading.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.git = git;
                cx.notify();
            });
        });
    }

    /// Opens everything that changed since the last commit, whoever changed it.
    pub(super) fn show_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = &self.session.config else {
            return;
        };
        let folder = config.cwd.clone();
        let reading = cx.background_spawn(async move {
            let (text, left_out) = folder::changes(&folder)?;
            let files = DiffFile::parse(&text).unwrap_or_default();
            anyhow::Ok((files, Arc::<str>::from(text), left_out))
        });
        self.read_git(cx);
        self._changes = cx.spawn_in(window, async move |this, cx| {
            let read = reading.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| {
                this.inspector = Some(match read {
                    Ok((files, text, left_out)) if !files.is_empty() => {
                        Inspector::changes(files, text, left_out, window, cx)
                    }
                    // Without files, git's own text says the most.
                    read => {
                        let text = match read {
                            Ok((_, text, _)) if text.is_empty() => {
                                "Nothing changed since the last commit.".into()
                            }
                            Ok((_, text, _)) => text.to_string(),
                            Err(error) => format!("Vellkite can't show the changes. {error:#}"),
                        };
                        Inspector::output("Changes since the last commit".into(), text, window, cx)
                    }
                });
                cx.notify();
            });
        });
    }

    pub(super) fn render_panel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (background, border) = (theme.sidebar, theme.border);
        let part = || v_flex().px_4().py_3();
        v_flex()
            .w(rems(Layout::get(cx).panel))
            .max_w_full()
            .relative()
            .h_full()
            .flex_none()
            .bg(background)
            .when(self.peeking, |panel| {
                panel.absolute().top_0().right_0().occlude().shadow_lg()
            })
            .child(self.render_folder(cx))
            .child(
                part()
                    .id("panel")
                    .pt_2()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_5()
                    .child(self.render_usage(cx))
                    .children(self.render_goal(cx))
                    .children(self.render_todos(cx))
                    .children(self.render_subagents(cx))
                    .children(self.render_jobs(cx))
                    .children(self.render_servers(cx)),
            )
            .child(
                part()
                    .id("account-limits")
                    .flex_none()
                    .max_h(relative(0.45))
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(border)
                    .child(self.render_limits(cx)),
            )
            .child(layout::divider(Side::Panel))
    }

    fn render_folder(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name = self.session.config.as_ref().and_then(|config| {
            let name = config.cwd.file_name()?;
            Some(name.to_string_lossy().into_owned())
        });
        let git = self.git.as_ref().map(|git| {
            let line = h_flex()
                .px_4()
                .pb_2()
                .gap_1()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .text_color(cx.theme().muted_foreground)
                .child(div().min_w_0().truncate().child(git.branch.clone()))
                .child("·");
            if git.changed == 0 {
                return line.child("clean");
            }
            let (link, hover) = (cx.theme().link, cx.theme().link_hover);
            line.child(
                div()
                    .id("show-changes")
                    .flex_none()
                    .tab_index(0)
                    .role(Role::Button)
                    .aria_label(format!("Show {} changed files", git.changed))
                    .cursor_pointer()
                    .underline()
                    .text_color(link)
                    .hover(move |text| text.text_color(hover))
                    .focus_visible(|text| text.bg(cx.theme().muted))
                    .child(format!("{} changed", git.changed))
                    .on_click(cx.listener(|this, _, window, cx| this.show_changes(window, cx))),
            )
        });
        // On Windows, the window buttons take the end of this row.
        let (name_width, end) = if cfg!(windows) {
            (
                Layout::get(cx).panel - 3. - 130. / Layout::get(cx).rem(),
                0.,
            )
        } else {
            (Layout::get(cx).panel - 6., 0.5)
        };
        let title = TitleBar::new()
            .h(TITLE_HEIGHT)
            .pl_4()
            .pr(rems(end))
            .border_0()
            .bg(cx.theme().sidebar)
            .child(
                div()
                    .w(rems(name_width))
                    .text_size(rems(1.))
                    .font_semibold()
                    .truncate()
                    .child(name.unwrap_or("Thread".into())),
            )
            .child(
                div().occlude().child(
                    Button::new("hide-panel")
                        .ghost()
                        .small()
                        .icon(IconName::PanelRightClose)
                        .tooltip("Hide panel")
                        .accessibility_label("Hide panel")
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_panel(window, cx))),
                ),
            );
        v_flex().flex_none().child(title).children(git)
    }

    /// Stands for the panel while it's hidden, and opens it.
    pub(super) fn render_context(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (_, color) = colors(self.session.usage.level(), cx);
        let context = if compact {
            self.session
                .usage
                .percent()
                .map_or_else(|| "Context".into(), usage::percentage)
        } else {
            self.session.usage.context()
        };
        let todos = self.todo_count().filter(|_| !compact).map(|(done, total)| {
            div()
                .text_color(cx.theme().muted_foreground)
                .child(format!("To-do {done}/{total}"))
        });
        Button::new("context")
            .ghost()
            .when(compact, |button| {
                button.small().tooltip("Show context and activity")
            })
            .child(
                h_flex()
                    .gap_3()
                    .child(div().text_color(color).child(context))
                    .children(todos),
            )
            .on_click(cx.listener(|this, _, window, cx| this.toggle_panel(window, cx)))
    }

    fn render_usage(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (bar, color) = colors(self.session.usage.level(), cx);
        let percent = self.session.usage.percent();
        let size = percent.map(|value| {
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_color(color)
                .child(usage::percentage(value))
                .into_any_element()
        });
        let failed = self.session.usage.failed_requests();
        section("Context", size, cx)
            .children(percent.map(|value| {
                meter(
                    Progress::new("context-bar")
                        .small()
                        .accessibility_label("Context used")
                        .value(value as f32)
                        .color(bar),
                    cx,
                )
            }))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        self.session
                            .usage
                            .context_tokens()
                            .unwrap_or_else(|| "Usage unavailable".into()),
                    ),
            )
            .children(self.session.usage.totals().map(|tokens| {
                let input = match tokens.cached {
                    Some(cached) => format!("{} · {cached}", tokens.input),
                    None => tokens.input,
                };
                v_flex()
                    .gap_1()
                    .child(metric("Total input", input, cx))
                    .child(metric("Total output", tokens.output, cx))
            }))
            .children(self.session.usage.api_estimate().map(|estimate| {
                v_flex()
                    .child(metric("Est. API equivalent", estimate, cx))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("At API rates, not a bill"),
                    )
            }))
            .children((failed > 0).then(|| {
                metric("Failed requests", failed.to_string(), cx).text_color(cx.theme().warning)
            }))
            .child(
                h_flex().child(
                    Button::new("toggle-compaction")
                        .small()
                        .map(|button| match self.session.usage.level() {
                            Level::Normal => button.ghost().px_0(),
                            Level::High | Level::Critical => button.outline(),
                        })
                        .icon(if self.session.usage.show_compaction {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label(if self.session.compacting {
                            "Compacting…"
                        } else {
                            "Compact context"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.session.usage.show_compaction =
                                !this.session.usage.show_compaction;
                            cx.notify();
                        })),
                ),
            )
            .children(
                self.session
                    .usage
                    .show_compaction
                    .then(|| self.render_compaction(cx)),
            )
    }

    fn render_compaction(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ready = self.session.phase == Phase::Ready;
        v_flex()
            .gap_2()
            .child(
                Switch::new("auto-compaction")
                    .small()
                    .checked(self.session.auto_compaction)
                    .label("Automatic compaction")
                    .on_click(
                        cx.listener(|this, on: &bool, _, cx| this.set_auto_compaction(*on, cx)),
                    ),
            )
            .child(Textarea::new(&self.compact_input))
            .child(
                Button::new("compact")
                    .small()
                    .outline()
                    .label("Compact now")
                    .disabled(!ready || self.session.busy || self.session.compacting)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let keep = this.compact_input.read(cx).value().to_string();
                        this.compact(keep.trim(), cx);
                        this.compact_input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    })),
            )
    }

    fn render_goal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let goal = self.session.goal.as_ref()?;
        let (label, command) = if goal.active && !self.session.goal_waits {
            ("Pause", "/goal pause")
        } else {
            ("Resume", "/goal resume")
        };
        let ready = self.session.phase == Phase::Ready;
        let button = |id, label, command: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .small()
                .outline()
                .label(label)
                .disabled(!ready)
                .on_click(cx.listener(move |this, _, _, cx| this.run_command(command, cx)))
        };
        let status = div()
            .text_color(cx.theme().muted_foreground)
            .child(goal.status.clone());
        let text = div()
            .id("goal")
            .tab_index(0)
            .role(Role::Button)
            .aria_expanded(self.show_goal)
            .focus_visible(|style| style.bg(cx.theme().muted))
            .cursor_pointer()
            .when(!self.show_goal, |text| text.line_clamp(3))
            .child(goal.objective.clone())
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_goal = !this.show_goal;
                cx.notify();
            }));
        Some(
            section("Goal", Some(status.into_any_element()), cx)
                .child(text)
                .child(
                    h_flex()
                        .pt_1()
                        .gap_2()
                        .child(button("goal-switch", label, command, cx))
                        .child(button("goal-clear", "Clear", "/goal clear", cx))
                        .children(
                            (goal.objective.chars().count() > 70
                                || goal.objective.lines().count() > 3)
                                .then(|| {
                                    Button::new("goal-details")
                                        .ghost()
                                        .small()
                                        .label(if self.show_goal { "Less" } else { "More" })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_goal = !this.show_goal;
                                            cx.notify();
                                        }))
                                }),
                        ),
                ),
        )
    }

    /// How many tasks are done, and how many there are. None if no task is open.
    fn todo_count(&self) -> Option<(usize, usize)> {
        let tasks = || {
            self.session
                .transcript
                .todos()
                .iter()
                .flat_map(|phase| &phase.tasks)
        };
        let count = |status| tasks().filter(|task| task.status == status).count();
        let open = count(TaskStatus::Current) + count(TaskStatus::Pending);
        let done = count(TaskStatus::Done);
        (open > 0).then_some((done, done + open))
    }

    /// The agent's to-do list, while something on it is open.
    fn render_todos(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (done, total) = self.todo_count()?;
        let theme = cx.theme();
        let (muted, foreground, current) = (theme.muted_foreground, theme.foreground, theme.link);
        let row = |task: &Todo| {
            let (mark, mark_color, color) = match task.status {
                TaskStatus::Done => (IconName::CircleCheck, muted, muted),
                TaskStatus::Current => (IconName::ArrowRight, current, foreground),
                TaskStatus::Pending => (IconName::Square, muted, foreground),
                TaskStatus::Dropped => (IconName::Minus, muted, muted),
            };
            h_flex()
                .items_start()
                .gap_2()
                .child(
                    Icon::new(mark)
                        .size(rems(0.875))
                        .mt(rems(0.125))
                        .flex_none()
                        .text_color(mark_color),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_color(color)
                        .when(task.status == TaskStatus::Current, |text| {
                            text.font_medium()
                        })
                        .child(task.text.clone()),
                )
        };
        let open = |task: &&Todo| matches!(task.status, TaskStatus::Current | TaskStatus::Pending);
        let phases = self.session.transcript.todos().iter().filter_map(|phase| {
            let tasks = phase.tasks.iter();
            let rows: Vec<_> = tasks
                .filter(|task| self.show_todos || open(task))
                .map(row)
                .collect();
            let name = div().text_xs().text_color(muted).child(phase.name.clone());
            (!rows.is_empty()).then(|| v_flex().gap_1().child(name).children(rows))
        });
        let list = v_flex().gap_2().children(phases);
        let count = div()
            .text_xs()
            .font_family(theme.mono_font_family.clone())
            .text_color(muted)
            .child(format!("{done} / {total}"));
        let section = section("To-do", Some(count.into_any_element()), cx)
            .child(
                Progress::new("todo-progress")
                    .small()
                    .accessibility_label("Tasks completed")
                    .value(100. * done as f32 / total as f32),
            )
            .child(list);
        let toggle = (done > 0).then(|| {
            let label = if self.show_todos {
                "Hide done tasks"
            } else {
                "Show done tasks"
            };
            self.more("todos", label.into(), cx, |this| {
                this.show_todos = !this.show_todos;
            })
        });
        Some(section.children(toggle))
    }

    /// Shows or hides the part of a section that rarely matters.
    fn more(
        &self,
        id: &'static str,
        label: SharedString,
        cx: &Context<Self>,
        toggle: fn(&mut Self),
    ) -> impl IntoElement + use<> {
        div()
            .id(id)
            .cursor_pointer()
            .text_xs()
            .py_1()
            .text_color(cx.theme().link)
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                toggle(this);
                cx.notify();
            }))
    }

    /// The running agents, and the finished ones if you want to see them.
    fn render_subagents(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.session.subagents.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let ready = self.session.phase == Phase::Ready;
        let running = self
            .session
            .subagents
            .iter()
            .filter(|agent| agent.running)
            .count();
        let finished = self.session.subagents.len() - running;
        let agents = self.session.subagents.iter().enumerate();
        let rows = agents
            .filter(|(_, agent)| agent.running || self.show_subagents)
            .map(|(ix, agent)| {
                let id = agent.id.clone();
                let read = json!({"type": "extension_request", "name": "omo.task.output",
                    "data": {"task_id": agent.id, "mode": "full"}});
                let output = self.output_button(("subagent-output", ix), &agent.title, read, cx);
                let details = div()
                    .text_xs()
                    .text_color(if agent.failed { danger } else { muted })
                    .child(agent.details.clone())
                    .children(self.render_widget(&agent.id, cx));
                let stop = agent.running.then(|| {
                    Button::new(("stop-subagent", ix))
                        .small()
                        .outline()
                        .label("Stop")
                        .disabled(!ready || self.session.stopping.contains(&agent.id))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stop_subagent(id.clone(), cx);
                        }))
                });
                entry(agent.title.clone(), details)
                    .child(output)
                    .children(stop)
            });
        let rows = v_flex().gap_2().children(rows);
        let count = div()
            .text_color(muted)
            .child(match running {
                0 => "none running".into(),
                _ => format!("{running} running"),
            })
            .into_any_element();
        let toggle = (finished > 0).then(|| {
            let verb = if self.show_subagents { "Hide" } else { "Show" };
            let label = format!("{verb} {finished} finished");
            self.more("subagents", label.into(), cx, |this| {
                this.show_subagents = !this.show_subagents;
            })
        });
        Some(
            section("Subagents", Some(count), cx)
                .child(rows)
                .children(toggle),
        )
    }

    fn render_jobs(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.session.jobs.is_empty() {
            return None;
        }
        let muted = cx.theme().muted_foreground;
        let ready = self.session.phase == Phase::Ready;
        let rows = self.session.jobs.iter().enumerate().map(|(ix, job)| {
            let alone = self.session.stops_alone(job);
            let stopped = job.clone();
            let details = div().text_xs().text_color(muted).child(job.details());
            let output = (job.kind == Kind::Cell).then(|| {
                let read = json!({"type": "eval_cells.peek", "cellId": job.id, "tailBytes": 65536});
                self.output_button(("job-output", ix), &job.title, read, cx)
            });
            let details = details.children(self.render_widget(&job.id, cx));
            entry(job.title.clone(), details).children(output).child(
                Button::new(("stop-job", ix))
                    .small()
                    .outline()
                    .label(if alone { "Stop" } else { "Ask to stop" })
                    .disabled(!ready)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.stop_job(&stopped, cx);
                    })),
            )
        });
        let rows = v_flex().gap_2().children(rows);
        let all = self.session.stops_together().then(|| {
            Button::new("stop-jobs")
                .ghost()
                .small()
                .label("Stop all")
                .disabled(!ready)
                .on_click(cx.listener(|this, _, _, cx| this.stop_jobs(cx)))
                .into_any_element()
        });
        Some(section("In the background", all, cx).child(rows))
    }

    /// How a job or subagent is doing, as omo reads it from the output.
    fn render_widget(&self, id: &str, cx: &App) -> Option<Div> {
        let widget = self.session.widgets.iter().find(|widget| widget.id == id)?;
        let theme = cx.theme();
        let bar = |size: f32| {
            let full = div().h(px(4.)).w_full().bg(theme.muted);
            full.child(div().h_full().w(relative(size)).bg(theme.link))
        };
        let pair = |label: &str, value: &str| {
            h_flex()
                .justify_between()
                .gap_2()
                .child(div().min_w_0().truncate().child(label.to_string()))
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.foreground)
                        .child(value.to_string()),
                )
        };
        let named = |label: &str| (!label.is_empty()).then(|| div().child(label.to_string()));
        let line = |text: &str, color| {
            let line = div().truncate().text_color(color).child(text.to_string());
            (!text.is_empty()).then_some(line)
        };
        let blocks = widget.blocks.iter().map(|block| match block {
            Block::Spark(label, values, last) => {
                let bars = values.iter().map(|value| {
                    // The smallest value stays visible.
                    let height = relative(0.08 + value * 0.92);
                    div().flex_1().h(height).bg(theme.link)
                });
                let chart = h_flex().h(px(24.)).items_end().gap(px(1.)).children(bars);
                v_flex().gap_1().child(pair(label, last)).child(chart)
            }
            Block::Bars(label, bars) => {
                let bars = bars.iter().map(|(name, size, value)| {
                    v_flex().gap_1().child(pair(name, value)).child(bar(*size))
                });
                v_flex().gap_1().children(named(label)).children(bars)
            }
            Block::Stats(stats) => {
                v_flex().children(stats.iter().map(|(label, value)| pair(label, value)))
            }
            Block::Grid(label, cells) => {
                let cells = cells.iter().map(|(name, tone)| {
                    let color = match tone {
                        Tone::Good => theme.success,
                        Tone::Bad => theme.danger,
                        Tone::Warning => theme.warning,
                        Tone::Neutral => theme.muted_foreground,
                    };
                    let dot = div().flex_none().size(px(6.)).rounded_full().bg(color);
                    h_flex().gap_1().child(dot).child(name.clone())
                });
                let cells = h_flex().flex_wrap().gap_x_2().children(cells);
                v_flex().gap_1().children(named(label)).child(cells)
            }
            Block::Text(text) => div().line_clamp(2).child(text.clone()),
        });
        Some(
            v_flex()
                .pt_1()
                .gap_1()
                .text_color(theme.muted_foreground)
                .children(line(&widget.headline, theme.foreground))
                .children(line(&widget.stage, theme.muted_foreground))
                .children(blocks),
        )
    }

    /// The MCP servers that need your attention.
    fn render_servers(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let servers = self.session.surfaces.servers.iter();
        let failed: Vec<_> = servers.filter(|server| server.failed).collect();
        if failed.is_empty() {
            return None;
        }
        let danger = cx.theme().danger;
        let rows = failed.into_iter().map(|server| {
            let details = div()
                .text_xs()
                .text_color(danger)
                .line_clamp(3)
                .text_ellipsis();
            entry(server.name.clone(), details.child(server.state.clone()))
        });
        let rows = v_flex().gap_2().children(rows);
        let all = Button::new("show-servers")
            .ghost()
            .small()
            .label("Show all")
            .on_click(cx.listener(|_, _, window, cx| {
                let view = cx.entity();
                window.defer(cx, move |window, cx| surfaces::open(view, window, cx));
            }))
            .into_any_element();
        Some(section("MCP servers", Some(all), cx).child(rows))
    }

    fn output_button(
        &self,
        id: (&'static str, usize),
        title: &str,
        command: Value,
        cx: &Context<Self>,
    ) -> Button {
        let title = title.to_string();
        Button::new(id)
            .small()
            .ghost()
            .label("Output")
            .disabled(self.session.phase != Phase::Ready)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show_output(title.clone(), command.clone(), window, cx);
            }))
    }

    /// What is used of the subscriptions. It counts for all threads.
    fn render_limits(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let view = cx.entity();
        let sign_in = Button::new("sign-in")
            .ghost()
            .xsmall()
            .px_0()
            .label("Accounts")
            .disabled(self.session.phase != Phase::Ready || self.session.signing_in.is_some())
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                let menu = accounts::PROVIDERS.iter().fold(menu, |menu, provider| {
                    let view = view.clone();
                    let name = usage::provider_name(provider);
                    let item = PopupMenuItem::new(format!("Sign in to {name}"));
                    menu.item(item.on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.sign_in(provider, cx));
                    }))
                });
                let view = view.clone();
                let manage = PopupMenuItem::new("Accounts and API keys…");
                menu.separator().item(manage.on_click(move |_, window, cx| {
                    let view = view.clone();
                    window.defer(cx, move |window, cx| sign_ins::open(view, window, cx));
                }))
            });
        let mut rows = Vec::new();
        // The model's provider matters most now.
        let mut providers = accounts::PROVIDERS;
        providers.sort_by_key(|provider| *provider != self.session.provider);
        for provider in providers {
            let accounts = limits::accounts(&self.session.usage.accounts, provider);
            if accounts.is_empty() && !self.session.signed_in.contains(provider) {
                continue;
            }
            let several = accounts.len() > 1;
            let mut row = v_flex()
                .gap_1()
                .text_xs()
                .child(div().font_medium().child(usage::provider_name(provider)));
            if accounts.iter().all(|account| account.limits.is_empty()) {
                row = row.child(div().text_color(muted).child("Limits unavailable"));
            }
            for (ix, account) in accounts.into_iter().enumerate() {
                let name = several.then(|| account.name.clone());
                row = row
                    .children(name.map(|name| div().text_color(muted).truncate().child(name)))
                    .children(account.limits.iter().enumerate().map(|(limit_ix, limit)| {
                        limit_row((provider, ix * 100 + limit_ix), limit, cx)
                    }))
                    .children(account.error.map(|error| {
                        div()
                            .text_color(muted)
                            .child(format!("The last update failed: {error}"))
                    }));
            }
            rows.push(row);
        }
        section("Limits used", Some(sign_in.into_any_element()), cx)
            .children(rows.is_empty().then(|| {
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Limits unavailable")
            }))
            .children(rows)
    }
}

/// How much of a limit is used, and when it starts again. All rows have the same columns.
fn limit_row(id: (&'static str, usize), limit: &limits::Limit, cx: &App) -> impl IntoElement {
    let now = chrono::Local::now();
    let muted = cx.theme().muted_foreground;
    let sentence: SharedString = limit.sentence(now).into();
    let row = h_flex().id(id).gap_2().child(
        div()
            .w(rems(4.75))
            .flex_none()
            .truncate()
            .child(limit.name()),
    );
    if limit.is_over(now) {
        return row.child(
            div()
                .text_color(muted)
                .child("Reset, waiting for new numbers"),
        );
    }
    let (bar, color) = colors(limit.level(now), cx);
    let progress = Progress::new("used")
        .small()
        .accessibility_label(sentence.clone())
        .value(limit.percent as f32)
        .color(bar);
    row.tooltip(move |window, cx| Tooltip::new(sentence.clone()).build(window, cx))
        .child(div().flex_1().min_w_0().child(progress))
        .child(
            div()
                .w(rems(2.25))
                .flex_none()
                .text_right()
                .text_color(color)
                .child(usage::percentage(limit.percent)),
        )
        .child(
            div()
                .w(rems(5.25))
                .flex_none()
                .text_right()
                .text_color(muted)
                .children(limit.resets(now)),
        )
}

/// A subagent or a job: what it does, and details below.
fn entry(title: String, details: Div) -> Div {
    h_flex().items_start().gap_2().child(
        v_flex()
            .min_w_0()
            .flex_1()
            .child(div().line_clamp(2).child(title))
            .child(details),
    )
}
