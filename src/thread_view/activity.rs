use super::*;

pub(super) fn disclosure(row: Stateful<Div>, open: bool, cx: &App) -> Stateful<Div> {
    let (hover, pressed, ring) = (cx.theme().muted, cx.theme().secondary, cx.theme().ring);
    row.tab_index(0)
        .role(Role::Button)
        .aria_expanded(open)
        .cursor_pointer()
        .hover(move |row| row.bg(hover))
        .active(move |row| row.bg(pressed))
        .focus_visible(move |row| row.bg(hover).text_color(ring))
}

/// Both kinds use transcript indices, not positions in the scrolling list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Row {
    Group(usize),
    Item(usize),
}

impl Row {
    fn shifted(self, by: usize) -> Self {
        match self {
            Self::Group(i) => Self::Group(i + by),
            Self::Item(i) => Self::Item(i + by),
        }
    }
}

fn step_item(item: &Item) -> bool {
    matches!(item, Item::Tool { .. } | Item::Thinking(_))
}

fn successful_images(item: &Item) -> bool {
    matches!(item, Item::Tool { status: ToolStatus::Done, images, .. } if !images.is_empty())
}

fn grouped(steps: &[Item]) -> bool {
    !steps.iter().all(pinned)
        || steps
            .iter()
            .filter(|item| successful_images(item))
            .nth(1)
            .is_some()
}

pub(super) fn group_start(items: &[Item], ix: usize) -> usize {
    items[..ix]
        .iter()
        .rposition(|item| !step_item(item))
        .map_or(0, |i| i + 1)
}

pub(super) fn gallery(items: &[Item], ix: usize, open: &HashSet<usize>) -> Option<Vec<Arc<Image>>> {
    if !successful_images(&items[ix]) {
        return None;
    }
    let start = group_start(items, ix);
    if open.contains(&start) {
        return None;
    }
    let end = ix
        + items[ix..]
            .iter()
            .take_while(|item| step_item(item))
            .count();
    let steps = &items[start..end];
    if !grouped(steps) {
        return None;
    }
    Some(
        steps
            .iter()
            .filter_map(|item| match item {
                Item::Tool {
                    images,
                    status: ToolStatus::Done,
                    ..
                } => Some(images.iter().cloned()),
                _ => None,
            })
            .flatten()
            .collect(),
    )
}

pub(super) fn pinned(item: &Item) -> bool {
    matches!(item, Item::Tool { status, images, .. }
        if *status == ToolStatus::Failed || !images.is_empty())
}

pub(super) fn rows(items: &[Item], open: &HashSet<usize>) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut start = 0;
    while start < items.len() {
        if !step_item(&items[start]) {
            rows.push(Row::Item(start));
            start += 1;
            continue;
        }
        let end = start
            + items[start..]
                .iter()
                .take_while(|item| step_item(item))
                .count();
        let steps = &items[start..end];
        let grouped = grouped(steps);
        if grouped {
            rows.push(Row::Group(start));
        }
        let expanded = !grouped || open.contains(&start);
        let mut shown_images = false;
        rows.extend(
            (start..end)
                .filter(|&ix| {
                    if !expanded && successful_images(&items[ix]) {
                        return !std::mem::replace(&mut shown_images, true);
                    }
                    expanded || pinned(&items[ix])
                })
                .map(Row::Item),
        );
        start = end;
    }
    rows
}

pub(super) fn position(rows: &[Row], ix: usize) -> Option<usize> {
    let pos = rows.partition_point(|row| match row {
        Row::Group(i) => *i <= ix,
        Row::Item(i) => *i < ix,
    });
    (rows.get(pos) == Some(&Row::Item(ix))).then_some(pos)
}

fn summary(steps: &[Item], live: bool, streaming: bool) -> (String, usize, bool) {
    let mut failed = 0;
    let mut running = None;
    let mut labels: Vec<(SharedString, usize)> = Vec::new();
    for item in steps {
        let label = match item {
            Item::Thinking(_) => "Thinking".into(),
            Item::Tool {
                name,
                summary,
                status,
                ..
            } => {
                let label = tools::look(name).1;
                match status {
                    ToolStatus::Failed => failed += 1,
                    ToolStatus::Running if live => {
                        running = Some(if summary.is_empty() {
                            format!("{label}…")
                        } else {
                            format!("{label} · {summary}")
                        });
                    }
                    _ => {}
                }
                label
            }
            _ => continue,
        };
        if let Some((_, n)) = labels.iter_mut().find(|(key, _)| key == &label) {
            *n += 1;
        } else {
            labels.push((label, 1));
        }
    }
    if live && streaming {
        running = Some("Thinking…".into());
    }
    let active = running.is_some();
    let text = running.unwrap_or_else(|| {
        labels
            .iter()
            .map(|(label, n)| {
                if *n == 1 {
                    label.to_string()
                } else {
                    format!("{label} ×{n}")
                }
            })
            .collect::<Vec<_>>()
            .join(" · ")
    });
    (text, failed, active)
}

impl ThreadView {
    /// Splice only the changed rows. On prepend the old loading sentinel disappears,
    /// and the first visible activity may join a group from the previous page.
    pub(super) fn sync_rows(&mut self, prepended: Option<usize>, cx: &mut Context<Self>) {
        let items = self.session.transcript.items();
        if let Some(count) = prepended
            && self.open_groups.remove(&count)
        {
            let first = items[..count]
                .iter()
                .rposition(|item| !step_item(item))
                .map_or(0, |ix| ix + 1);
            self.open_groups.insert(first);
        }
        let next = rows(items, &self.open_groups);
        let old = &self.rows;
        let prefix = if prepended.is_none() {
            old.iter().zip(&next).take_while(|(a, b)| a == b).count()
        } else {
            0
        };
        let shift = prepended.map_or(0, |count| count - 1);
        let suffix = old[prepended.map_or(prefix, |_| 1)..]
            .iter()
            .rev()
            .zip(next[prefix..].iter().rev())
            .take_while(|(a, b)| a.shifted(shift) == **b)
            .count();
        let end = old.len() - suffix;
        let count = next.len() - prefix - suffix;
        if prefix != end || count != 0 {
            self.scroller.update(cx, |scroller, cx| {
                if prepended.is_some() {
                    scroller.prepend(count, cx);
                    scroller.splice(count..count + end, 0, cx);
                } else {
                    scroller.splice(prefix..end, count, cx);
                }
            });
        }
        self.rows = next;
    }

    pub(super) fn render_group(&self, start: usize, cx: &mut Context<Self>) -> AnyElement {
        let items = self.session.transcript.items();
        let count = items[start..]
            .iter()
            .take_while(|item| step_item(item))
            .count();
        let steps = &items[start..start + count];
        let streaming = matches!(steps.last(), Some(Item::Thinking(_)))
            && self
                .session
                .transcript
                .streaming()
                .contains(&(start + count - 1));
        let (text, failed, active) = summary(steps, self.session.busy, streaming);
        let open = self.open_groups.contains(&start);
        let arrow = if open { "▾" } else { "▸" };
        let unit = if count == 1 { "step" } else { "steps" };
        let elapsed: u64 = (start..start + count)
            .filter_map(|ix| self.session.transcript.details(ix)?.elapsed)
            .sum();
        let theme = cx.theme();
        let (muted, link, danger) = (theme.muted_foreground, theme.link, theme.danger);
        let row = h_flex()
            .id(("activity", start))
            .map(|row| disclosure(row, open, cx))
            .w_full()
            .gap_2()
            .px_1()
            .py_2()
            .border_t_1()
            .border_b_1()
            .border_color(theme.border)
            .when(failed > 0 || active, |row| {
                row.relative().pl_2().child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(px(2.))
                        .bg(if failed > 0 { danger } else { link }),
                )
            })
            .text_xs()
            .text_color(muted)
            .child(
                div()
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .font_medium()
                    .child(format!("{arrow}  {count} {unit}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if active { link } else { muted })
                    .child(text),
            )
            .children((failed > 0).then(|| {
                div()
                    .flex_none()
                    .text_color(danger)
                    .child(format!("{failed} failed"))
            }))
            .children(
                (elapsed > 0
                    && !active
                    && !self.composer_layout.is_some_and(|layout| layout.tight))
                .then(|| {
                    div()
                        .flex_none()
                        .font_family(theme.mono_font_family.clone())
                        .child(format!("{:.1}s total", elapsed as f64 / 1000.))
                }),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                if !view.open_groups.remove(&start) {
                    view.scroller.update(cx, |scroller, cx| {
                        scroller.scroll_to_offset(scroller.logical_scroll_top(), cx);
                    });
                    view.open_groups.insert(start);
                }
                view.sync_rows(None, cx);
                let row = view.rows.partition_point(|r| match r {
                    Row::Group(i) | Row::Item(i) => *i < start,
                });
                view.scroller.update(cx, |scroller, cx| {
                    scroller.remeasure_items(row..(row + count + 1).min(view.rows.len()), cx);
                });
                cx.notify();
            }));
        div().px_5().child(row.test_support()).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root, test::TestWindowExt as _};

    fn tool(status: ToolStatus) -> Item {
        Item::Tool {
            name: "eval".into(),
            summary: "Checking files".into(),
            output: String::new(),
            patch: None,
            images: Vec::new(),
            status,
        }
    }

    #[test]
    fn collapsed_screenshots_share_one_gallery() {
        let mut image = tool(ToolStatus::Done);
        if let Item::Tool { images, .. } = &mut image {
            images.push(Arc::new(Image::from_bytes(
                gpui_kit::ImageFormat::Png,
                include_bytes!("../../assets/logo.png").to_vec(),
            )));
        }
        let items = [image.clone(), image, tool(ToolStatus::Failed)];
        assert_eq!(
            rows(&items, &HashSet::new()),
            [Row::Group(0), Row::Item(0), Row::Item(2)]
        );
        assert_eq!(gallery(&items, 0, &HashSet::new()).unwrap().len(), 2);
        assert_eq!(rows(&items, &HashSet::from([0])).len(), 4);
    }

    #[test]
    fn keeps_failures_and_images_visible_without_duplicate_rows() {
        let mut image = tool(ToolStatus::Done);
        if let Item::Tool { images, .. } = &mut image {
            images.push(std::sync::Arc::new(Image::from_bytes(
                gpui_kit::ImageFormat::Png,
                include_bytes!("../../assets/logo.png").to_vec(),
            )));
        }
        let steps = [
            Item::Thinking("note".into()),
            tool(ToolStatus::Failed),
            image,
            Item::Assistant("reply".into()),
            tool(ToolStatus::Done),
        ];
        let closed = rows(&steps, &HashSet::new());
        assert_eq!(
            closed,
            [
                Row::Group(0),
                Row::Item(1),
                Row::Item(2),
                Row::Item(3),
                Row::Group(4)
            ]
        );
        assert_eq!(position(&closed, 0), None);
        assert_eq!(position(&closed, 3), Some(3));
        assert_eq!(
            rows(&steps[1..3], &HashSet::new()),
            [Row::Item(0), Row::Item(1)]
        );
        let open = rows(&steps, &HashSet::from([0]));
        assert_eq!(open.len(), closed.len() + 1);
        assert_eq!(position(&open, 0), Some(1));
        assert_eq!(position(&open, 3), Some(4));
    }

    #[test]
    fn summarizes_live_and_finished_steps() {
        let steps = [tool(ToolStatus::Failed), tool(ToolStatus::Running)];
        assert_eq!(
            summary(&steps, true, false),
            ("Code · Checking files".into(), 1, true)
        );
        assert_eq!(summary(&steps, false, false), ("Code ×2".into(), 1, false));
        assert_eq!(
            summary(&[Item::Thinking("note".into())], true, true),
            ("Thinking…".into(), 0, true)
        );
    }

    #[gpui_kit::test]
    fn keeps_expansion_across_history_and_live_changes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, cx| {
            let entries = [json!({"id":"a","parentId":"old","type":"message",
                "message":{"role":"assistant","content":[{"type":"thinking","thinking":"note"}]}})];
            view.show_history(&json!({"entries":entries,"leafId":"a"}), cx);
        });
        let mut click = |id| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click(id, cx);
            })
            .unwrap();
        };
        click(("activity", 1_usize));
        click(("thinking-text", 1_usize));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let header = window.find(("activity", 1_usize));
            assert_eq!(header.role(), Some(Role::Button));
            assert_eq!(header.expanded(), Some(true));
            window.press("space", cx);
            assert!(!view.read(cx).expanded.contains(&1));
            window.render_frame(cx);
            assert_eq!(
                window.find(("thinking-text", 1_usize)).expanded(),
                Some(false)
            );
            window.press("enter", cx);
            assert!(view.read(cx).expanded.contains(&1));
        })
        .unwrap();
        view.update(cx, |view, cx| {
            view.show_older(
                "old",
                Ok(vec![Item::user("hello"), tool(ToolStatus::Done)]),
                cx,
            );
            assert!(view.open_groups.contains(&1));
            assert!(view.expanded.contains(&2));
            view.receive(
                vec![EngineEvent::Record(json!({"type":"tool_execution_start",
                "toolCallId":"call","toolName":"read","args":{}}))],
                cx,
            );
            assert_eq!(position(&view.rows, 3), Some(4));
            view.receive(
                vec![EngineEvent::Record(json!({"type":"tool_execution_end",
                "toolCallId":"call","result":{},"isError":true}))],
                cx,
            );
            assert_eq!(view.rows.len(), 5);
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(("activity", 1_usize), cx);
            window.render_frame(cx);
            assert!(window.try_find(("tool", 3_usize)).is_some());
            assert!(window.try_find(("thinking-text", 2_usize)).is_none());
        })
        .unwrap();
    }
}
