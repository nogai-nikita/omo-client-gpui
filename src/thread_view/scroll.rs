//! Where the transcript is scrolled to. It follows live work until there is something
//! to read, and then stays until you move it.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    AvailableSpace, Bounds, Element, EntityId, GlobalElementId, InspectorElementId, LayoutId,
    ListAlignment, ListOffset, ListState, Point, Size, Style,
    base::{ScrollBounce, ScrollbarHandle, TextSelection},
    component::scroll::ScrollableElement as _,
    list, point, size,
};

use super::{activity::Row, *};

const OVERDRAW: Pixels = px(400.);

/// A place in a reply, and how far below the top of the view it should be. Without a
/// distance it only has to be in view.
#[derive(Clone)]
struct Goal {
    state: Entity<TextViewState>,
    offset: usize,
    top: Option<Pixels>,
    /// How high it was painted. Around inline code that is more than the line.
    height: Option<Pixels>,
    /// Where its row was painted, from the top of the view, and how high.
    row: Option<(Pixels, Pixels)>,
    /// Where the list was, in case the place is not found.
    from: ListOffset,
}

impl Goal {
    fn moved(mut self, distance: Pixels) -> Self {
        self.top = self.top.map(|top| top + distance);
        self.row = self.row.map(|(top, height)| (top + distance, height));
        self
    }
}

/// Replies that are parsed before they are shown.
pub(super) struct Parsed {
    states: HashMap<usize, Entity<TextViewState>>,
    wait: async_channel::Receiver<EntityId>,
}

impl Parsed {
    pub async fn finish(self) -> HashMap<usize, Entity<TextViewState>> {
        let mut parsing: HashSet<_> = self.states.values().map(Entity::entity_id).collect();
        while !parsing.is_empty()
            && let Ok(id) = self.wait.recv().await
        {
            parsing.remove(&id);
        }
        self.states
    }
}

/// The line you were reading when a thread was unloaded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    text: String,
    offset: usize,
    top: Pixels,
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Up,
    Down,
}

/// What you scrolled since the last frame.
#[derive(Default)]
struct Moves {
    way: Cell<Option<Way>>,
    distance: Cell<Pixels>,
}

/// Tells your scrolling from the app's: only yours goes through this handle.
#[derive(Clone)]
struct Handle {
    list: ListState,
    moves: Rc<Moves>,
}

impl ScrollbarHandle for Handle {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        ScrollbarHandle::offset(&self.list)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let before = self.offset().y;
        ScrollbarHandle::set_offset(&self.list, offset);
        let distance = self.offset().y - before;
        self.moves
            .distance
            .set(self.moves.distance.get() + distance);
        let way = if distance > px(0.) {
            Way::Up
        } else {
            Way::Down
        };
        self.moves.way.set(Some(way));
    }

    fn content_size(&self) -> Size<Pixels> {
        ScrollbarHandle::content_size(&self.list)
    }

    fn start_drag(&self) {
        ScrollbarHandle::start_drag(&self.list);
    }

    fn end_drag(&self) {
        ScrollbarHandle::end_drag(&self.list);
    }
}

/// What the button below the messages offers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Below {
    #[default]
    Nothing,
    More,
    Reply,
    Problem,
}

/// Replies are known by the transcript index of their first block.
pub(super) struct Scroll {
    list: ListState,
    moves: Rc<Moves>,
    following: bool,
    /// You went past this reply to its end, so it doesn't stop the view again.
    passed: Option<usize>,
    /// The latest reply, until all of its text was laid out once.
    fresh: Option<usize>,
    unread: Option<usize>,
    goal: Option<Goal>,
    /// The first line in view, as last painted.
    line: Option<Goal>,
    /// Text may have moved within its row since the last frame.
    reflow: bool,
    /// So may the size of the text.
    restyled: bool,
    width: Pixels,
    /// Text is selected, as of the last frame.
    selected: bool,
    pub(super) below: Below,
    /// You scrolled since the last search.
    pub(super) strayed: bool,
    pub(super) resume: Option<Place>,
}

impl Scroll {
    pub fn new(cx: &mut Context<ThreadView>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, OVERDRAW);
        let view = cx.weak_entity();
        list.set_item_measurement_readiness(move |row, cx| {
            view.upgrade()
                .is_none_or(|view| view.read(cx).is_row_ready(row, cx))
        });
        Self {
            list,
            moves: Rc::default(),
            following: true,
            passed: None,
            fresh: None,
            unread: None,
            goal: None,
            line: None,
            reflow: false,
            restyled: false,
            width: px(0.),
            selected: false,
            below: Below::Nothing,
            strayed: false,
            resume: None,
        }
    }

    pub fn follow(&mut self) {
        self.following = true;
        self.passed = None;
        self.fresh = None;
        self.goal = None;
    }

    pub fn hold(&mut self) {
        self.following = false;
    }

    /// Lets what you clicked stay where it is, instead of the first line.
    pub fn pin_click(&mut self) {
        self.hold();
        self.line = None;
    }

    pub fn splice(&self, rows: std::ops::Range<usize>, count: usize) {
        self.list.splice(rows, count);
    }

    pub fn remeasure(&self, rows: std::ops::Range<usize>) {
        self.list.remeasure_items(rows);
    }

    pub fn remeasure_all(&mut self) {
        self.list.remeasure();
        self.restyled = true;
    }

    /// Older items took the place of the first one.
    pub fn shift(&mut self, by: usize) {
        for ix in [&mut self.passed, &mut self.fresh, &mut self.unread]
            .into_iter()
            .flatten()
        {
            *ix += by;
        }
        self.reflow = true;
    }

    fn reset(&mut self, rows: usize) {
        self.list.reset(rows);
        self.follow();
        (self.unread, self.line) = (None, None);
    }
}

/// The blocks of the message that `ix` is in, as far as they are text.
fn reply_around(transcript: &Transcript, ix: usize) -> std::ops::Range<usize> {
    let items = transcript.items();
    let at = |ix| transcript.details(ix).and_then(|info| info.at);
    let same = |other: &usize| matches!(items[*other], Item::Assistant(_)) && at(*other) == at(ix);
    let before = (0..ix).rev().take_while(same).count();
    let after = (ix..items.len()).take_while(same).count();
    ix - before..ix + after
}

/// The reply that the thread ends with.
fn last_reply(transcript: &Transcript) -> Option<usize> {
    let items = transcript.items();
    let ix = items
        .iter()
        .rposition(|item| !matches!(item, Item::Stats(_)))?;
    matches!(items[ix], Item::Assistant(_)).then(|| reply_around(transcript, ix).start)
}

impl ThreadView {
    fn is_row_ready(&self, row: usize, cx: &App) -> bool {
        let Some(Row::Item(ix)) = self.rows.get(row) else {
            return true;
        };
        self.markdown
            .get(ix)
            .is_none_or(|state| !state.read(cx).is_parsing())
    }

    pub(super) fn markdown_state(
        &mut self,
        ix: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextViewState> {
        if let Some(state) = self.markdown.get(&ix) {
            return state.clone();
        }
        let state = cx.new(|cx| TextViewState::markdown(text, cx).hit_testable(true));
        if state.read(cx).is_parsing() {
            let mut parsing = true;
            cx.observe(&state, move |_, state, cx| {
                if parsing && !state.read(cx).is_parsing() {
                    parsing = false;
                    cx.notify();
                }
            })
            .detach();
        }
        self.markdown.insert(ix, state.clone());
        state
    }

    /// Parses the replies that come right above the view. Without their height, there
    /// would be nothing to fill the space above what you read.
    pub(super) fn parse_ends(&self, items: &[Item], cx: &mut Context<Self>) -> Option<Parsed> {
        let first = items.len().saturating_sub(4);
        let states: HashMap<_, _> = (first..items.len())
            .filter_map(|ix| match &items[ix] {
                Item::Assistant(text) => {
                    let state = cx.new(|cx| TextViewState::markdown(text, cx).hit_testable(true));
                    state.read(cx).is_parsing().then_some((ix, state))
                }
                _ => None,
            })
            .collect();
        if states.is_empty() {
            return None;
        }
        let (done, wait) = async_channel::bounded(states.len());
        for state in states.values() {
            let done = done.clone();
            cx.observe(state, move |_, state, cx| {
                if !state.read(cx).is_parsing() {
                    // Full only if this state has reported already.
                    let _ = done.try_send(state.entity_id());
                }
            })
            .detach();
        }
        Some(Parsed { states, wait })
    }

    /// Shows a thread from its start: where you left it, or where reading starts.
    pub(super) fn open_scroll(&mut self, cx: &mut Context<Self>) {
        self.scroll.reset(self.rows.len());
        let items = self.session.transcript.items();
        if self.session.busy && self.session.transcript.streaming().is_empty() {
            self.scroll.passed = last_reply(&self.session.transcript);
        }
        let Some(place) = self.scroll.resume.take() else {
            return;
        };
        let same = |item: &Item| matches!(item, Item::Assistant(text) if *text == place.text);
        if let Some(ix) = items.iter().rposition(same) {
            let state = self.markdown_state(ix, &place.text, cx);
            if let Some(row) = activity::position(&self.rows, ix) {
                self.scroll.list.scroll_to(start_of(row));
            }
            self.scroll.hold();
            self.scroll.goal = Some(Goal {
                state,
                offset: place.offset,
                top: Some(place.top),
                height: None,
                row: None,
                from: ListOffset::default(),
            });
        }
    }

    /// The line you are reading, unless you follow the live work.
    pub fn place(&self) -> Option<Place> {
        // The thread was left again before its messages came.
        if let Some(place) = &self.scroll.resume {
            return Some(place.clone());
        }
        let line = self
            .scroll
            .line
            .as_ref()
            .filter(|_| !self.scroll.following)?;
        let ix = self.item_of(&line.state)?;
        let Item::Assistant(text) = &self.session.transcript.items()[ix] else {
            return None;
        };
        Some(Place {
            text: text.clone(),
            offset: line.offset,
            top: line.top?,
        })
    }

    pub fn resume(&mut self, place: Place) {
        self.scroll.resume = Some(place);
    }

    /// Takes note of items that changed or came. New ones start at `known`.
    pub(super) fn arrived(&mut self, known: usize, changed: &HashSet<usize>) {
        let items = self.session.transcript.items();
        let is_reply = |ix: &usize| matches!(items[*ix], Item::Assistant(_));
        let Some(latest) = changed.iter().copied().filter(is_reply).max() else {
            return;
        };
        let start = reply_around(&self.session.transcript, latest).start;
        self.scroll.fresh = Some(start);
        if start >= known && !self.scroll.following {
            self.scroll.unread = Some(start);
        }
        let top = self.scroll.list.logical_scroll_top().item_ix;
        let streaming = self.session.transcript.streaming();
        self.scroll.restyled |= changed
            .iter()
            .any(|ix| !streaming.contains(ix) && activity::position(&self.rows, *ix) == Some(top));
    }

    /// Scrolls to a passage of a message, unless it is in view already.
    pub(super) fn show_passage(&mut self, ix: usize, offset: usize, cx: &mut Context<Self>) {
        self.scroll.hold();
        self.scroll.strayed = false;
        if let Item::Assistant(text) = &self.session.transcript.items()[ix] {
            let text = text.clone();
            let state = self.markdown_state(ix, &text, cx);
            self.scroll.goal = Some(Goal {
                state,
                offset,
                top: None,
                height: None,
                row: None,
                from: ListOffset::default(),
            });
        } else if let Some(row) = activity::position(&self.rows, ix) {
            self.scroll.goal = None;
            let view = self.scroll.list.viewport_bounds();
            let shown = self.scroll.list.bounds_for_item(row);
            if !shown.is_some_and(|row| row.top() >= view.top() && row.bottom() <= view.bottom()) {
                self.scroll.line = None;
                self.scroll.list.scroll_to(start_of(row));
            }
        }
        cx.notify();
    }

    fn jump(&mut self, cx: &mut Context<Self>) {
        let last = last_reply(&self.session.transcript);
        let unread = self
            .unread_answer()
            .filter(|_| self.scroll.below == Below::Reply);
        let row = unread.and_then(|ix| activity::position(&self.rows, ix));
        self.scroll.follow();
        match row {
            Some(row) if unread != last => {
                self.scroll.hold();
                self.scroll.line = None;
                self.scroll.list.scroll_to(start_of(row));
            }
            Some(_) => {}
            None => self.scroll.passed = last,
        }
        self.scroll.unread = None;
        cx.notify();
    }

    /// Notes between steps don't count.
    fn unread_answer(&self) -> Option<usize> {
        self.scroll.unread.filter(|&ix| {
            let info = self.session.transcript.details(ix);
            !info.is_some_and(|info| info.progress)
        })
    }

    fn item_of(&self, state: &Entity<TextViewState>) -> Option<usize> {
        let (ix, _) = self.markdown.iter().find(|(_, other)| *other == state)?;
        Some(*ix)
    }

    /// The reply whose start must not leave the view while you follow.
    fn reply_to_keep(&self) -> Option<usize> {
        last_reply(&self.session.transcript)
            .or(self.scroll.fresh)
            .filter(|ix| Some(*ix) != self.scroll.passed)
    }

    /// Scrolls the list before it is laid out. If this returns a goal, the list has to
    /// be laid out once to find it.
    fn before_layout(
        &mut self,
        bounds: Bounds<Pixels>,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Option<Goal> {
        let way = self.scroll.moves.way.get();
        let distance = self.scroll.moves.distance.take();
        self.scroll.line = self.scroll.line.take().map(|line| line.moved(distance));
        if way.is_some() {
            self.scroll.goal = None;
            self.scroll.strayed = true;
        }
        if way == Some(Way::Up) || (selected && !self.scroll.selected) {
            self.scroll.hold();
        }
        self.scroll.selected = selected;
        let resized = self.scroll.width > px(0.) && self.scroll.width != bounds.size.width;
        let restyled = std::mem::take(&mut self.scroll.restyled);
        let reflow = std::mem::take(&mut self.scroll.reflow) || restyled || resized;
        if self.scroll.following {
            let row = self.reply_to_keep();
            match row.and_then(|ix| activity::position(&self.rows, ix)) {
                Some(row) => self.scroll.list.scroll_to(start_of(row)),
                None => self.scroll.list.scroll_to_end(),
            }
            return None;
        }
        if reflow
            && self.scroll.goal.is_none()
            && let Some(mut line) = self.scroll.line.clone()
        {
            line.height = line.height.filter(|_| !restyled);
            self.scroll.goal = Some(line);
        }
        // A reply that is not parsed yet would grow down from the top of the view.
        let top = self.scroll.list.logical_scroll_top().item_ix;
        let ready = (top..self.rows.len()).find(|row| self.is_row_ready(*row, cx));
        if way == Some(Way::Up)
            && let Some(row) = ready.filter(|row| *row > top)
        {
            let list = &self.scroll.list;
            let from = list.scroll_px_offset_for_scrollbar().y;
            list.scroll_to(start_of(row));
            let distance = list.scroll_px_offset_for_scrollbar().y - from;
            self.scroll.line = self.scroll.line.take().map(|line| line.moved(distance));
        }
        self.aim(bounds, cx)
    }

    /// Prepares the layout that finds the goal, if there is one.
    fn aim(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) -> Option<Goal> {
        if self.scroll.goal.as_ref()?.state.read(cx).is_parsing() {
            return None;
        }
        let mut goal = self.scroll.goal.take()?;
        let row = activity::position(&self.rows, self.item_of(&goal.state)?)?;
        if goal.top.is_none() {
            let place = goal
                .state
                .read(cx)
                .bounds_for_source_offset(goal.offset, CaretAffinity::Downstream);
            if place.is_some_and(|p| p.top() >= bounds.top() && p.bottom() <= bounds.bottom()) {
                return None;
            }
            goal.top = Some(bounds.size.height / 3.);
        }
        let revealed = goal.state.update(cx, |state, cx| {
            let text = state.rendered_text();
            let end = text.source().len();
            // What renders nothing, like the marks of a heading, stands for what follows.
            let range = (goal.offset + 1..=end)
                .filter(|&to| text.source().is_char_boundary(to))
                .find_map(|to| text.range_for_source(goal.offset..to))?;
            state.reveal_range(range.start..range.start, cx).ok()
        });
        revealed?;
        goal.from = self.scroll.list.logical_scroll_top();
        self.scroll.list.scroll_to(start_of(row));
        Some(goal)
    }

    /// Whether the layout put the line you read elsewhere, as when an image loaded above
    /// it. If so, this scrolls by the difference or sets a goal.
    fn has_drifted(&mut self, bounds: Bounds<Pixels>) -> bool {
        if self.scroll.following || self.scroll.goal.is_some() {
            return false;
        }
        let Some(line) = &self.scroll.line else {
            return false;
        };
        let row = self
            .item_of(&line.state)
            .and_then(|ix| activity::position(&self.rows, ix))
            .and_then(|row| self.scroll.list.bounds_for_item(row));
        let (Some(row), Some((top, height))) = (row, line.row) else {
            return false;
        };
        if (row.size.height - height).abs() > px(0.5) && top < px(0.) {
            self.scroll.goal = Some(line.clone());
            return true;
        }
        let drift = row.top() - bounds.top() - top;
        if drift.abs() > px(0.5) {
            self.scroll.list.scroll_by(drift);
        }
        drift.abs() > px(0.5)
    }

    /// Decides after the layout whether to go on following, and what is out of view.
    fn after_layout(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let list = self.scroll.list.clone();
        let items = self.session.transcript.items();
        self.scroll.width = bounds.size.width;
        let shown = |row: usize| list.bounds_for_item(row);
        let ends =
            |row: usize| shown(row).is_some_and(|row| row.bottom() <= bounds.bottom() + px(1.));
        let at_end = self.rows.len().checked_sub(1).is_none_or(ends);
        if self.scroll.moves.way.take() == Some(Way::Down) && at_end {
            self.scroll.follow();
            self.scroll.passed = last_reply(&self.session.transcript);
        }

        if self.scroll.following
            && let Some(start) = self.reply_to_keep()
            && let Some(row) = activity::position(&self.rows, start)
        {
            let end = reply_around(&self.session.transcript, start).end - 1;
            let top = list.logical_scroll_top();
            let at_top = top.item_ix == row && top.offset_in_item == px(0.);
            let fits = activity::position(&self.rows, end).is_none_or(ends);
            let ready = self.is_row_ready(row, cx);
            if at_top && !fits && ready {
                self.scroll.hold();
            }
            let revealed = |ix: &usize| match (&items[*ix], self.reveals.get(ix)) {
                (Item::Assistant(text), Some(reveal)) => reveal.shown().len() == text.len(),
                _ => true,
            };
            if ready && (start..=end).all(|ix| revealed(&ix)) {
                self.scroll.fresh = None;
            }
        }

        let in_view = |ix: usize| {
            activity::position(&self.rows, ix)
                .and_then(shown)
                .is_some_and(|row| {
                    row.top() >= bounds.top() - px(1.) && row.top() < bounds.bottom()
                })
        };
        if self.scroll.unread.is_some_and(in_view) {
            self.scroll.unread = None;
        }
        let failed = items
            .iter()
            .rposition(|item| !matches!(item, Item::Stats(_)))
            .filter(|&ix| matches!(items[ix], Item::Notice { error: true, .. }));
        let below = if at_end {
            Below::Nothing
        } else if failed.is_some_and(|ix| !in_view(ix)) {
            Below::Problem
        } else if self.unread_answer().is_some() {
            Below::Reply
        } else {
            Below::More
        };
        if self.scroll.below != below {
            self.scroll.below = below;
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                // Fails only if the thread closed meanwhile.
                let _ = view.update(cx, |_, cx| cx.notify());
            });
        }
    }

    fn first_line(&self, bounds: Bounds<Pixels>, cx: &App) -> Option<Goal> {
        let first = self.scroll.list.logical_scroll_top().item_ix;
        for row in first..self.rows.len() {
            let shown = self.scroll.list.bounds_for_item(row)?;
            if shown.top() >= bounds.bottom() {
                return None;
            }
            let Row::Item(ix) = self.rows[row] else {
                continue;
            };
            let Some(entity) = self.markdown.get(&ix) else {
                continue;
            };
            let state = entity.read(cx);
            let text = state.bounds();
            let mut y = text.top().max(bounds.top()) + px(1.);
            while y < shown.bottom().min(bounds.bottom()) {
                let place = state
                    .source_offset_for_point(point(text.left() + px(1.), y))
                    .and_then(|hit| {
                        let place = state.bounds_for_source_offset(hit.offset(), hit.affinity())?;
                        Some((hit.offset(), place.top(), place.size.height))
                    });
                if let Some((offset, top, height)) = place
                    && top >= bounds.top()
                {
                    return Some(Goal {
                        state: entity.clone(),
                        offset,
                        top: Some(top - bounds.top()),
                        height: Some(height),
                        row: Some((shown.top() - bounds.top(), shown.size.height)),
                        from: ListOffset::default(),
                    });
                }
                y += px(8.);
            }
        }
        None
    }

    pub(super) fn render_transcript(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let handle = Handle {
            list: self.scroll.list.clone(),
            moves: self.scroll.moves.clone(),
        };
        let button = match self.scroll.below {
            Below::Nothing => None,
            Below::More => Some("Jump to latest"),
            Below::Reply => Some("New reply"),
            Below::Problem => Some("See the problem"),
        };
        let transcript = TranscriptElement {
            view: cx.entity(),
            probe: Rc::default(),
            list: None,
        };
        div()
            .id("thread")
            .role(Role::Log)
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(ScrollBounce::new("bounce", &handle, transcript))
            .vertical_scrollbar(&handle)
            .children(button.map(|label| {
                let button = Button::new("jump")
                    .secondary()
                    .small()
                    .icon(IconName::ArrowDown)
                    .label(label)
                    .rounded(cx.theme().radius_full())
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .on_click(cx.listener(|view, _, _, cx| view.jump(cx)));
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(rems(1.))
                    .flex()
                    .justify_center()
                    .child(button)
            }))
    }
}

fn start_of(row: usize) -> ListOffset {
    ListOffset {
        item_ix: row,
        offset_in_item: px(0.),
    }
}

/// Where a line is in its row. Text only tells while it is laid out.
#[derive(Default)]
struct Probe {
    armed: Cell<bool>,
    found: Cell<Option<Bounds<Pixels>>>,
}

/// The rows of the thread. Their text has the size you chose, and the rest of the window
/// is smaller.
struct TranscriptElement {
    view: Entity<ThreadView>,
    probe: Rc<Probe>,
    list: Option<AnyElement>,
}

impl TranscriptElement {
    fn lay_out(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> AnyElement {
        let (view, probe) = (self.view.clone(), self.probe.clone());
        let state = view.read(cx).scroll.list.clone();
        let mut list = list(state, move |row, window, cx| {
            let item = view.update(cx, |view, cx| {
                let keyboard = window.last_input_was_keyboard()
                    && !view.input.focus_handle(cx).is_focused(window);
                let body = view.render_turn_row(row, keyboard, cx);
                view.highlight_match(row, body, cx)
            });
            // A row of the list has no parent that could center it.
            let width = Layout::get(cx).reading_width();
            let item = div().w_full().max_w(width).child(item);
            let item = div().w_full().flex().justify_center().child(item);
            RowElement {
                child: item.into_any_element(),
                probe: probe.clone(),
            }
            .into_any_element()
        })
        .size_full()
        .into_any_element();
        let space = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::Definite(bounds.size.height),
        );
        list.prepaint_as_root(bounds.origin, space, window, cx);
        list
    }
}

impl TranscriptElement {
    /// Lays out the rows so that the line you read keeps its place.
    fn place(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let view = self.view.clone();
        let selected = TextSelection::has_selection(window, cx);
        let mut goal = view.update(cx, |view, cx| view.before_layout(bounds, selected, cx));
        // At the ends of the thread, the line may have no way back to its place.
        let mut tries = 2;
        self.list = loop {
            if let Some(goal) = goal {
                self.reach(goal, bounds, window, cx);
            }
            let list = window.transact(|window| {
                let list = self.lay_out(bounds, window, cx);
                let drifted = tries > 0 && view.update(cx, |view, _| view.has_drifted(bounds));
                if drifted { Err(()) } else { Ok(list) }
            });
            if let Ok(list) = list {
                break Some(list);
            }
            tries -= 1;
            goal = view.update(cx, |view, cx| view.aim(bounds, cx));
        };
        view.update(cx, |view, cx| view.after_layout(bounds, cx));
    }

    /// Finds a goal in a layout that is not drawn, and scrolls to it.
    fn reach(&self, goal: Goal, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let list = self.view.read(cx).scroll.list.clone();
        let row = list.logical_scroll_top();
        self.probe.armed.set(true);
        let _: Result<(), ()> = window.transact(|window| {
            self.lay_out(bounds, window, cx);
            Err(())
        });
        self.probe.armed.set(false);
        if let (Some(line), Some(top)) = (self.probe.found.take(), goal.top) {
            let extra = goal
                .height
                .map_or(px(0.), |height| height - line.size.height);
            let mut within = line.top() - extra / 2.;
            let height = list.bounds_for_item(row.item_ix).map(|row| row.size.height);
            // Around inline code, that is only about right. If only something above or
            // below the text changed, its old place tells the new one exactly.
            if let (Some((old_top, old_height)), Some(height)) = (goal.row, height) {
                let below = top - old_top;
                let places = [below, below + height - old_height];
                let mut close = places.into_iter();
                let exact = close.find(|place| (*place - within).abs() <= extra.abs());
                within = exact.unwrap_or(within);
            }
            list.scroll_to(row);
            list.scroll_by(within - top);
            self.view.update(cx, |view, _| {
                view.scroll.line = Some(Goal {
                    row: height.map(|height| (top - within, height)),
                    ..goal
                });
            });
        } else {
            list.scroll_to(goal.from);
        }
    }
}

impl Element for TranscriptElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let size = px(f32::from(Layout::get(cx).size));
        window.with_rem_size(Some(size), |window| self.place(bounds, window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(list) = &mut self.list {
            let size = px(f32::from(Layout::get(cx).size));
            window.with_rem_size(Some(size), |window| list.paint(window, cx));
        }
        self.view.update(cx, |view, cx| {
            view.scroll.line = view.first_line(bounds, cx);
        });
    }
}

struct RowElement {
    child: AnyElement,
    probe: Rc<Probe>,
}

impl Element for RowElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
        if self.probe.armed.get()
            && let Some(line) = window.take_autoscroll()
        {
            let origin = point(line.left(), line.top() - bounds.top());
            self.probe.found.set(Some(Bounds::new(origin, line.size)));
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
