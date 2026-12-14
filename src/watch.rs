use std::{collections::VecDeque, sync::Arc, time::Duration};

use gpui_kit::{*, prelude::FluentBuilder as _, component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, button::{Button, ButtonVariants as _}, input::{Editor, EditorState, InlineToken, InlineTokenSpan, Input, InputContent, InputEvent, InputState}}};
use serde_json::Value;
use sondecore::native::{Inspector, Monitor};
use sondecore::remote::Endpoint;

use crate::view::{Palette, dot, empty_message, pane_header, tag};

const LIMIT: usize = 5000;
// A single message can carry megabytes, so the count cap alone cannot bound memory.
const BUDGET: usize = 32 << 20;
const PENDING_LIMIT: usize = 20_000;

pub enum WatchEvent { Jump(SharedString), Layout }
impl EventEmitter<WatchEvent> for Watch {}

pub struct Watch {
    endpoint: Endpoint,
    filter: Entity<InputState>,
    terms: Vec<Term>,
    query: String,
    resolve: Option<Task<()>>,
    expanded: bool,
    paused: bool,
    pending: VecDeque<Arc<Row>>,
    pending_bytes: usize,
    monitor: Option<RunningMonitor>,
    elevated: bool,
    remote_auth: Option<crate::remote_authorization::Authorization>,
    receive: Option<Task<()>>,
    rows: VecDeque<Arc<Row>>,
    buffered: usize,
    visible: VecDeque<u64>,
    first: u64,
    total: u64,
    scroll: UniformListScrollHandle,
    status: SharedString,
    _filter: Subscription,
    generation: u64,
    layout_sequence: u64,
}

enum RunningMonitor {
    Native { _monitor: Monitor },
    Local { _monitor: crate::authorization::LocalMonitor },
}

enum MonitorSource {
    Ordinary,
    Local,
    Remote(sondecore::remote::ElevatedConnection),
}

impl Watch {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("输入过滤条件后按 Enter，例如 type:signal"));
        let subscription = cx.subscribe_in(&filter, window, |view, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => view.commit_filter(window, cx),
            InputEvent::Change => view.sync_filter(cx),
            _ => {}
        });
        Self { endpoint: Endpoint::local("session"), filter, terms: Vec::new(), query: String::new(), resolve: None,
            expanded: false, paused: false, pending: VecDeque::new(), pending_bytes: 0, monitor: None, receive: None, rows: VecDeque::new(),
            buffered: 0, visible: VecDeque::new(), first: 0, total: 0, scroll: UniformListScrollHandle::new(),
            elevated: false, remote_auth: None,
            status: "未监听".into(), generation: 0, layout_sequence: 0, _filter: subscription }
    }

    pub fn expanded(&self) -> bool { self.expanded }

    pub fn set_endpoint(&mut self, endpoint: &Endpoint, cx: &mut Context<Self>) {
        if &self.endpoint == endpoint { return; }
        let restart = self.monitor.is_some() && !self.elevated;
        self.stop(cx);
        self.endpoint = endpoint.clone();
        self.generation = self.generation.wrapping_add(1);
        self.resolve = None;
        self.clear(cx);
        let query = std::mem::take(&mut self.query);
        self.apply_filter(&query, cx);
        if restart { self.start(cx); }
    }

    pub fn set_filter(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_filter(query.split_whitespace(), window, cx);
    }

    pub fn append_filter(&mut self, term: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.filter.read(cx).content();
        let mut text = current.text().to_string();
        let mut added: Vec<(_, &str)> = Vec::new();
        for word in term.split_whitespace().filter(|word| valid_filter_word(word)) {
            if current.tokens().iter().any(|span| span.token().text().eq_ignore_ascii_case(word))
                || added.iter().any(|(_, existing)| existing.eq_ignore_ascii_case(word)) { continue; }
            if !text.is_empty() && !text.ends_with(char::is_whitespace) { text.push(' '); }
            let start = text.len();
            text.push_str(word);
            added.push((start..text.len(), word));
            text.push(' ');
        }
        if added.is_empty() { return; }
        let mut content = InputContent::new(text);
        for span in current.tokens() {
            let Ok(next) = content.with_token(span.range(), span.token().clone()) else { return };
            content = next;
        }
        for (range, word) in added {
            let Ok(next) = content.with_token(range, InlineToken::new(word.to_owned(), word.to_owned())) else { return };
            content = next;
        }
        self.install_filter(content, window, cx);
        self.expand(true, cx);
    }

    fn commit_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.filter.read(cx).content();
        let mut words = Vec::new();
        let mut start = 0;
        for span in content.tokens() {
            let range = span.range();
            words.extend(content.text()[start..range.start].split_whitespace());
            words.push(span.token().text().as_str());
            start = range.end;
        }
        words.extend(content.text()[start..].split_whitespace());
        self.replace_filter(words, window, cx);
    }

    fn replace_filter<'a>(&mut self, words: impl IntoIterator<Item = &'a str>, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = String::new();
        let mut spans = Vec::new();
        for word in words.into_iter().filter(|word| valid_filter_word(word)) {
            let start = text.len();
            text.push_str(word);
            spans.push((start..text.len(), InlineToken::new(word.to_owned(), word.to_owned())));
            text.push(' ');
        }
        let Ok(content) = spans.into_iter().try_fold(InputContent::new(text), |content, (range, token)| {
            content.with_token(range, token)
        }) else { return };
        self.install_filter(content, window, cx);
    }

    fn install_filter(&mut self, content: InputContent, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |state, cx| state.set_value(content, window, cx));
        self.sync_filter(cx);
    }

    fn sync_filter(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).tokens().iter().map(|span| span.token().text().as_str()).collect::<Vec<_>>().join(" ");
        self.apply_filter(&query, cx);
    }

    fn change_token(&mut self, span: InlineTokenSpan, edit: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |state, cx| {
            if !state.tokens().contains(&span) { return; }
            let mut range = span.range();
            if edit {
                let mut content = InputContent::new(state.value());
                for other in state.tokens().iter().filter(|other| **other != span) {
                    let Ok(next) = content.with_token(other.range(), other.token().clone()) else { return };
                    content = next;
                }
                if state.set_tokens(content, cx).is_err() { return; }
                state.focus(window, cx);
                state.set_selected_range(range, cx);
            } else {
                if state.value().as_bytes().get(range.end) == Some(&b' ') { range.end += 1; }
                state.set_selected_range(range, cx);
                state.replace_text_in_range(None, "", window, cx);
            }
        });
        self.sync_filter(cx);
    }

    fn apply_filter(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query == query { return; }
        self.query = query.into();
        self.resolve = None;
        let mut names = Vec::new();
        self.terms = query.split_whitespace().enumerate().map(|(index, word)| {
            let (field, value) = word.split_once(':').filter(|(field, _)| !field.is_empty()).unwrap_or(("", word));
            let field = field.to_ascii_lowercase();
            if matches!(field.as_str(), "svc" | "sender" | "dest") && value.contains('.') && !value.starts_with(':') {
                names.push((index, value.to_owned()));
            }
            Term { field, value: value.to_lowercase(), owner: None }
        }).collect();
        self.refilter(cx);
        if !names.is_empty() {
            let endpoint = self.endpoint.clone();
            let query = self.query.clone();
            let generation = self.generation;
            self.resolve = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let owners = cx.background_spawn(async move {
                    let Ok(bus) = Inspector::connect(&endpoint) else { return Vec::new() };
                    names.into_iter().filter_map(|(i, name)| Some((i, bus.owner(&name).ok()?.to_lowercase()))).collect::<Vec<_>>()
                }).await;
                let _ = this.update(cx, |view, cx| {
                    if view.generation != generation || view.query != query { return; }
                    for (i, owner) in owners { view.terms[i].owner = Some(owner); }
                    view.refilter(cx);
                });
            }));
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        self.visible = self.rows.iter().enumerate().filter(|(_, row)| matches_terms(row, &self.terms)).map(|(i, _)| self.first + i as u64).collect();
        if !self.visible.is_empty() { self.scroll.scroll_to_bottom(); }
        cx.notify();
    }

    fn expand(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.expanded != expanded {
            self.expanded = expanded;
            if expanded { self.layout_sequence = self.layout_sequence.wrapping_add(1); }
            cx.emit(WatchEvent::Layout);
            cx.notify();
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.start_on(MonitorSource::Ordinary, cx);
    }

    fn authorize_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.endpoint.bus != "system" || self.elevated || self.remote_auth.is_some() { return; }
        let Some(session) = self.endpoint.remote.clone() else {
            self.stop(cx);
            self.start_on(MonitorSource::Local, cx);
            return;
        };
        let this = cx.weak_entity();
        let generation = self.generation;
        self.remote_auth = Some(crate::remote_authorization::open(session,
            "以 root 监听远端系统总线。可看到方法调用、返回值和信号，直到停止监听。".into(), None,
            move |result, window, cx| {
                let _ = this.update(cx, |view, cx| {
                    if view.generation != generation { return; }
                    view.remote_auth = None;
                    match result {
                        Some(Ok(bridge)) => { view.stop(cx); view.start_on(MonitorSource::Remote(bridge), cx); }
                        Some(Err(error)) => crate::feedback::notice(error, window, cx),
                        None => {}
                    }
                    cx.notify();
                });
            }, window, cx));
        cx.notify();
    }

    fn start_on(&mut self, source: MonitorSource, cx: &mut Context<Self>) {
        if self.monitor.is_some() { return; }
        self.expand(true, cx);
        self.paused = false;
        let (sender, receiver) = async_channel::bounded(2);
        let generation = self.generation;
        let elevated = !matches!(source, MonitorSource::Ordinary);
        let receive = move |batch: &[Value]| {
            let rows = batch.iter().map(|value| if value["type"] == "notice" {
                Err(SharedString::from(field(value, "member").to_owned()))
            } else { Ok(Arc::new(Row::new(value))) }).collect::<Vec<_>>();
            sender.send_blocking(rows).is_ok()
        };
        let monitor = match source {
            MonitorSource::Ordinary => Monitor::start(self.endpoint.clone(), receive)
                .map(|monitor| RunningMonitor::Native { _monitor: monitor }).map_err(|e| e.to_string()),
            MonitorSource::Local => crate::authorization::start_monitor(receive)
                .map(|monitor| RunningMonitor::Local { _monitor: monitor }),
            MonitorSource::Remote(bridge) => Monitor::start_elevated(bridge, receive)
                .map(|monitor| RunningMonitor::Native { _monitor: monitor }).map_err(|e| e.to_string()),
        };
        match monitor {
            Ok(monitor) => {
                self.monitor = Some(monitor);
                self.elevated = elevated;
                self.status = if matches!(&self.monitor, Some(RunningMonitor::Local { .. })) {
                    "等待本机系统授权…"
                } else { "正在连接监听…" }.into();
                self.receive = Some(cx.spawn(async move |this, cx| {
                    while let Ok(batch) = receiver.recv().await {
                        if this.update(cx, |view, cx| {
                            if view.generation == generation { view.push(batch, cx); }
                        }).is_err() { return; }
                    }
                    let _ = this.update(cx, |view, cx| {
                        if view.generation != generation { return; }
                        view.monitor = None;
                        view.elevated = false;
                        if matches!(view.status.as_ref(), "等待本机系统授权…" | "正在连接监听…") || view.status.starts_with("全量监听") {
                            view.status = "监听连接已关闭".into();
                        }
                        cx.notify();
                    });
                }));
            }
            Err(error) => self.status = format!("无法开始监听：{error}").into(),
        }
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.monitor = None;
        self.receive = None;
        self.remote_auth = None;
        self.elevated = false;
        self.resume();
        self.status = "已停止".into();
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.rows.clear(); self.visible.clear(); self.pending.clear();
        self.rows.shrink_to_fit(); self.visible.shrink_to_fit(); self.pending.shrink_to_fit();
        self.pending_bytes = 0; self.buffered = 0; self.first = 0; self.total = 0;
        release_free_memory();
        cx.notify();
    }

    fn push(&mut self, batch: Vec<Result<Arc<Row>, SharedString>>, cx: &mut Context<Self>) {
        let follow = self.scroll.is_scrolled_to_end() != Some(false);
        for entry in batch {
            match entry {
                Err(notice) => self.status = notice,
                Ok(row) => {
                    self.total += 1;
                    if self.paused {
                        self.pending_bytes += row.bytes;
                        self.pending.push_back(row);
                        while self.pending.len() > 1 && (self.pending.len() > PENDING_LIMIT || self.pending_bytes > BUDGET) {
                            let Some(old) = self.pending.pop_front() else { break };
                            self.pending_bytes -= old.bytes;
                        }
                    } else { self.insert(row); }
                }
            }
        }
        if follow && !self.visible.is_empty() { self.scroll.scroll_to_bottom(); }
        cx.notify();
    }

    fn resume(&mut self) {
        self.paused = false;
        let follow = self.scroll.is_scrolled_to_end() != Some(false);
        while let Some(row) = self.pending.pop_front() { self.insert(row); }
        self.pending_bytes = 0;
        self.pending.shrink_to_fit();
        if follow && !self.visible.is_empty() { self.scroll.scroll_to_bottom(); }
    }

    fn insert(&mut self, row: Arc<Row>) {
        self.buffered += row.bytes;
        if matches_terms(&row, &self.terms) { self.visible.push_back(self.first + self.rows.len() as u64); }
        self.rows.push_back(row);
        // Always keep the newest message, even when it alone is over budget.
        while self.rows.len() > 1 && (self.rows.len() > LIMIT || self.buffered > BUDGET) {
            let Some(old) = self.rows.pop_front() else { break };
            self.buffered -= old.bytes;
            if self.visible.front() == Some(&self.first) { self.visible.pop_front(); }
            self.first += 1;
        }
    }

    fn show_message(row: Arc<Row>, view: WeakEntity<Watch>, window: &mut Window, cx: &mut App) {
        let value = serde_json::to_string_pretty(&row.raw).unwrap_or_default();
        let editor = cx.new(|cx| EditorState::new(window, cx).language("json").line_number(true).default_value(value.clone()));
        let mut terms = [("iface", "interface"), ("member", "member"), ("path", "path")]
            .into_iter().filter_map(|(key, field_name)| {
                let value = field(&row.raw, field_name);
                (!value.is_empty()).then(|| format!("{key}:{value}"))
            }).collect::<Vec<_>>();
        if terms.is_empty() && row.sender != "—" { terms.push(format!("svc:{}", row.sender)); }
        let terms = SharedString::from(terms.join("  "));
        window.open_dialog(cx, move |dialog, window, cx| {
            let size = window.bounds().size;
            let copy = value.clone();
            let filter = terms.clone();
            let watcher = view.clone();
            dialog.title(format!("消息详情 · {}", row.kind)).centered().w((size.width - px(45.)).min(px(1000.)))
                .child(div().flex().flex_col().gap_3()
                    .child(div().flex().gap_2().items_center().text_sm()
                        .child(endpoint(0, "sender", &row.sender, &view, Palette::new(cx.theme().is_dark())))
                        .child("→")
                        .child(endpoint(0, "dest", &row.destination, &view, Palette::new(cx.theme().is_dark()))))
                    .child(div().text_xs().child(row.member.clone()))
                    .child(Editor::new(&editor).readonly(true).h((size.height - px(245.)).max(px(120.))))
                    .child(div().flex().items_center().justify_end().gap_2()
                        .child(Button::new("copy-message").small().label("复制消息").on_click(move |_, window, cx| crate::feedback::copy(copy.clone(), window, cx)))
                        .child(Button::new("filter-message").small().primary().label("加入过滤条件").disabled(filter.is_empty())
                            .on_click(move |_, window, cx| {
                                if watcher.update(cx, |watch, cx| watch.append_filter(&filter, window, cx)).is_ok() { window.close_dialog(cx); }
                            }))))
        });
    }

    fn filter_input(&self, palette: Palette, cx: &Context<Self>) -> Input {
        let view = cx.weak_entity();
        let mono = cx.theme().mono_font_family.clone();
        Input::new(&self.filter).id("watch-filter").small().cleanable(true).aria_label("过滤消息")
            .token(move |token, _, _| {
                let word = token.token().text().clone();
                let range = token.range();
                let start = range.start;
                let (ink, fill) = filter_colors(&word, palette);
                let action = |edit| {
                    let view = view.clone();
                    let word = word.clone();
                    let range = range.clone();
                    move |window: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |watch, cx| {
                            let span = watch.filter.read(cx).tokens().iter()
                                .find(|span| span.range() == range && span.token().text() == &word).cloned();
                            if let Some(span) = span { watch.change_token(span, edit, window, cx); }
                        });
                    }
                };
                let edit = action(true);
                let remove = action(false);
                div().id(("filter-token", start)).test_support().max_w(token.available_width())
                    .h(token.line_height()).flex().items_center().gap_1().pl_2().pr_0p5()
                    .rounded_md().bg(rgb(fill)).text_color(rgb(ink))
                    .when(token.is_selected(), |chip| chip.border_1().border_color(rgb(ink)))
                    .child(div().min_w_0().truncate().text_xs().font_family(mono.clone()).child(word.clone()))
                    .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                        if event.click_count == 2 { window.defer(cx, edit.clone()); }
                    })
                    .child(Button::new(("remove-filter", start)).ghost().xsmall().label("×")
                        .accessibility_label(format!("移除过滤条件 {word}"))
                        .tooltip(format!("{word} · 双击编辑，回车确认"))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            window.defer(cx, remove.clone());
                        }))
            })
    }
}

impl Render for Watch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx.theme().is_dark());
        let radii = gpui_kit::component::window_corner_radii(window, cx);
        let watching = self.monitor.is_some();
        let expanded = self.expanded;
        let mono = cx.theme().mono_font_family.clone();
        let view = cx.weak_entity();
        div().size_full().flex().flex_col().bg(rgb(palette.canvas))
            .rounded_bl(radii.bottom_left).rounded_br(radii.bottom_right)
            .child(pane_header("消息监听", palette)
                .when(!expanded, |bar| bar.rounded_bl(radii.bottom_left).rounded_br(radii.bottom_right))
                .child(Button::new("expand-watch").ghost().small().label(if expanded { "▾" } else { "▴" })
                    .on_click(cx.listener(|view, _, _, cx| view.expand(!view.expanded, cx))))
                .child(Button::new("watch").small().label(if watching { "停止监听" } else { "开始监听" })
                    .map(|button| if watching { button } else { button.primary() })
                    .on_click(cx.listener(|view, _, _, cx| if view.monitor.is_some() { view.stop(cx) } else { view.start(cx) })))
                .when(self.endpoint.bus == "system" && !self.elevated, |bar| bar.child(
                    Button::new("authorize-monitor").small().label("授权全量监听").disabled(self.remote_auth.is_some())
                        .on_click(cx.listener(|view, _, window, cx| view.authorize_monitor(window, cx)))))
                .child(div().flex_1().min_w_0().child(self.filter_input(palette, cx)))
                .child(Button::new("pause-watch").ghost().small().disabled(!watching).label(if self.paused { "继续" } else { "暂停" })
                    .on_click(cx.listener(|view, _, _, cx| {
                        if view.paused { view.resume(); } else { view.paused = true; }
                        cx.notify();
                    })))
                .child(Button::new("clear-watch").ghost().small().label("清空").on_click(cx.listener(|view, _, _, cx| view.clear(cx))))
                .child(div().flex_shrink_0().flex().items_center().gap_2().text_xs().text_color(rgb(palette.muted))
                    .child(dot(if watching && !self.paused { palette.live } else { palette.muted }))
                    .child(format!("显示 {} / 收到 {}", self.visible.len(), self.total))))
            .when(expanded, |pane| pane.child(
                div().flex_1().min_h_0().flex().flex_col().with_animation(("watch-content", self.layout_sequence), Animation::new(Duration::from_millis(180)),
                    |content, progress| content.opacity(progress))
                    .child(div().text_xs().px_3().py_1().text_color(rgb(palette.muted))
                        .child(if self.paused { format!("{} · 已暂停 · 缓冲 {} 条", self.status, self.pending.len()).into() } else { self.status.clone() }))
                    .child(traffic().h(px(27.)).flex_shrink_0().bg(rgb(palette.panel)).text_xs().font_semibold().text_color(rgb(palette.muted))
                        .children(["时间 (UTC)", "类型", "发送方", "接收方", "消息", "对象路径"].into_iter().enumerate().map(|(i, label)| cell(i).child(label))))
                    .child(div().min_h_0().flex_1().overflow_hidden().child(if self.visible.is_empty() {
                        empty_message(if !watching { "点击「开始监听」查看实时消息。" } else if self.query.is_empty() { "等待当前总线上的消息…" } else { "没有符合过滤条件的消息。" }, palette).into_any_element()
                    } else {
                        uniform_list("messages", self.visible.len(), move |range, _, cx| {
                            let Some(entity) = view.upgrade() else { return Vec::new() };
                            let monitor = entity.read(cx);
                            range.filter_map(|index| {
                                let id = *monitor.visible.get(index)?;
                                let row = monitor.rows.get((id - monitor.first) as usize)?;
                                let selected = row.clone();
                                let view_for_click = view.clone();
                                Some(traffic().id(id as usize).test_support().h(px(24.)).font_family(mono.clone()).text_size(px(11.))
                                    .when(index % 2 == 1, |row| row.bg(rgb(palette.panel)))
                                    .hover(|row| row.bg(rgb(palette.selection))).cursor_pointer()
                                    .on_click(move |_, window, cx| Watch::show_message(selected.clone(), view_for_click.clone(), window, cx))
                                    .child(cell(0).text_color(rgb(palette.muted)).child(row.time.clone()))
                                    .child(cell(1).child(tag(row.kind.as_str(), palette)))
                                    .child(cell(2).child(endpoint(id, "sender", &row.sender, &view, palette)))
                                    .child(cell(3).child(endpoint(id, "dest", &row.destination, &view, palette)))
                                    .child(cell(4).child(row.member.clone()))
                                    .child(cell(5).text_color(rgb(palette.muted)).child(row.path.clone())))
                            }).collect()
                        }).track_scroll(&self.scroll).size_full().into_any_element()
                    }))
            ))
    }
}

fn endpoint(id: u64, kind: &'static str, name: &SharedString, view: &WeakEntity<Watch>, palette: Palette) -> AnyElement {
    if name == "广播" || name == "—" { return div().text_color(rgb(palette.muted)).child(name.clone()).into_any_element(); }
    let view = view.clone(); let name = name.clone();
    div().id(SharedString::from(format!("{id}-{kind}"))).cursor_pointer().truncate().text_color(rgb(palette.accent))
        .child(name.clone()).on_click(move |_, _, cx| { cx.stop_propagation(); let _ = view.update(cx, |_, cx| cx.emit(WatchEvent::Jump(name.clone()))); }).into_any_element()
}

struct Row {
    raw: Value,
    time: SharedString,
    kind: SharedString,
    sender: SharedString,
    destination: SharedString,
    member: SharedString,
    summary: String,
    path: SharedString,
    haystack: String,
    bytes: usize,
}

impl Row {
    fn new(raw: &Value) -> Self {
        let bytes = value_size(raw);
        let secs = raw["timestamp_us"].as_u64().unwrap_or_default() / 1_000_000;
        let mut summary = String::new();
        if field(raw, "member") == "PropertiesChanged" {
            if let Some(items) = raw["args"][1]["items"].as_array() {
                for item in items {
                    let key = field(&item["key"], "text");
                    let value = display_node(&item["val"]);
                    if !summary.is_empty() { summary.push_str("; "); }
                    summary.push_str(&format!("{key} = {value}"));
                }
            }
            if let Some(items) = raw["args"][2]["items"].as_array() {
                for item in items {
                    if !summary.is_empty() { summary.push_str("; "); }
                    summary.push_str(field(&item["node"], "text"));
                    summary.push_str("（失效）");
                }
            }
        } else if let Some(args) = raw["args"].as_array() {
            if field(raw, "member").ends_with("Changed") && args.len() >= 2 && args[0]["kind"] == "str" {
                summary = format!("{} = {}", field(&args[0], "text"), display_node(&args[1]));
            } else {
                for arg in args.iter().take(3) {
                    if !summary.is_empty() { summary.push_str(" · "); }
                    summary.push_str(&display_node(arg));
                }
                if args.len() > 3 { summary.push_str(" …"); }
            }
        }
        let first = ["member", "error", "signature"].into_iter().map(|key| field(raw, key)).find(|text| !text.is_empty()).unwrap_or("—");
        let member = if summary.is_empty() { first.to_owned() } else { format!("{first}  {summary}") };
        let haystack = ["type", "sender", "destination", "interface", "member", "path", "signature", "error"].into_iter()
            .map(|key| field(raw, key)).chain([summary.as_str()]).collect::<Vec<_>>().join(" ").to_lowercase();
        Self { raw: raw.clone(), time: format!("{:02}:{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60, secs % 60).into(),
            kind: field(raw, "type").to_owned().into(), sender: raw["sender"].as_str().unwrap_or("—").to_owned().into(),
            destination: raw["destination"].as_str().unwrap_or("广播").to_owned().into(), member: member.into(),
            path: raw["path"].as_str().unwrap_or("—").to_owned().into(), summary: summary.to_lowercase(), haystack, bytes }
    }
}

/// A cheap estimate of what `raw` costs once stored: payload bytes plus per-node overhead.
fn value_size(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 16,
        Value::String(text) => text.len() + 32,
        Value::Array(items) => 32 + items.iter().map(value_size).sum::<usize>(),
        Value::Object(map) => 48 + map.iter().map(|(key, item)| key.len() + value_size(item)).sum::<usize>(),
    }
}

fn display_node(node: &Value) -> String {
    match field(node, "kind") {
        "variant" => display_node(&node["items"][0]["node"]),
        "array" | "dict" | "struct" => format!("{} 项", node["items"].as_array().map_or(0, Vec::len)),
        _ => field(node, "text").chars().take(120).collect(),
    }
}

struct Term { field: String, value: String, owner: Option<String> }

fn valid_filter_word(word: &str) -> bool { !word.chars().any(char::is_control) }

fn filter_colors(word: &str, palette: Palette) -> (u32, u32) {
    let (ink, fill) = match word.split_once(':').map(|(key, _)| key.to_ascii_lowercase()).as_deref() {
        Some("svc" | "sender" | "dest") => (0x2456a0, 0xe6efff),
        Some("type") => (0x0c6c62, 0xdef3ed),
        Some("iface" | "member") => (0x654397, 0xefe7fb),
        Some("prop" | "sig") => (0x805317, 0xfaeed9),
        _ => (0x40597b, 0xe9eef5),
    };
    if palette.dark { (fill, ink) } else { (ink, fill) }
}

fn matches_terms(row: &Row, terms: &[Term]) -> bool {
    terms.iter().all(|term| {
        let test = |s: &str| { let s = s.to_lowercase(); s.contains(&term.value) || term.owner.as_ref().is_some_and(|name| s.contains(name)) };
        match term.field.as_str() {
            "" => row.haystack.contains(&term.value),
            "svc" => test(&row.sender) || test(&row.destination),
            "prop" => row.summary.contains(&term.value),
            key => test(field(&row.raw, match key { "dest" => "destination", "iface" => "interface", "sig" => "signature", "type" | "sender" | "member" | "path" => key, _ => return false })),
        }
    })
}

fn field<'a>(row: &'a Value, name: &str) -> &'a str { row[name].as_str().unwrap_or("") }
/// glibc keeps freed heap mapped; hand the idle pages back after a buffer is emptied.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn release_free_memory() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    // SAFETY: malloc_trim only releases pages that are already free.
    unsafe { malloc_trim(0); }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn release_free_memory() {}

fn traffic() -> Div { div().w_full().flex().items_center().gap_2().px_3() }
fn cell(i: usize) -> Div {
    let cell = div().min_w_0().truncate();
    match i { 0 => cell.w(px(84.)).flex_shrink_0(), 1 => cell.w(px(64.)).flex_shrink_0(), 2 | 3 => cell.w(relative(0.16)), 5 => cell.w(relative(0.22)), _ => cell.flex_1() }
}

#[cfg(test)]
mod tests {
    use super::{Row, Term, matches_terms};
    use serde_json::json;

    #[test]
    fn property_filter_matches_resolved_owner_and_changed_key() {
        let row = Row::new(&json!({"type":"signal", "sender":":1.72", "member":"PropertiesChanged", "args":[
            {"kind":"str","text":"org.example.Interface"},
            {"kind":"dict","items":[{"key":{"text":"Title"},"val":{"kind":"variant","items":[{"node":{"kind":"str","text":"Updated"}}]}}]}
        ]}));
        let mut terms = [
            Term { field: "svc".into(), value: "org.example.service".into(), owner: Some(":1.72".into()) },
            Term { field: "prop".into(), value: "title".into(), owner: None },
        ];
        assert!(matches_terms(&row, &terms));
        terms[0].owner = Some(":1.99".into());
        assert!(!matches_terms(&row, &terms));
    }

    #[gpui_kit::test]
    fn inline_filters_commit_edit_and_remove_independently(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext, WindowOptions, open_window};
        use gpui_kit::test::TestWindowExt;

        cx.update(gpui_kit::init);
        let (window, watch) = cx.update(|cx| open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| super::Watch::new(window, cx))
        })).unwrap();
        cx.update_window(window, |_, window, cx| {
            watch.update(cx, |watch, cx| {
                watch.insert(super::Arc::new(Row::new(&json!({"type":"signal", "member":"First"}))));
                watch.insert(super::Arc::new(Row::new(&json!({"type":"signal", "member":"Second"}))));
                watch.insert(super::Arc::new(Row::new(&json!({"type":"method_call", "member":"Second"}))));
                watch.append_filter("type:signal", window, cx);
            });
            window.render_frame(cx);
            window.click("watch-filter", cx);
            window.press("end", cx);
            window.input("member:Second", cx);
        }).unwrap();
        cx.update(|cx| {
            assert_eq!(watch.read(cx).visible.iter().copied().collect::<Vec<_>>(), [0, 1]);
            assert_eq!(watch.read(cx).filter.read(cx).value().as_str(), "type:signal member:Second");
        });
        cx.update_window(window, |_, window, cx| {
            window.press("enter", cx);
        }).unwrap();
        cx.update(|cx| assert_eq!(watch.read(cx).visible.iter().copied().collect::<Vec<_>>(), [1]));
        let start = "type:signal ".len();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let row = window.find(1usize);
            assert!(row.visible() && row.bounds().size.height > gpui_kit::px(0.));
            window.double_click(("filter-token", start), cx);
        }).unwrap();
        cx.update_window(window, |_, window, cx| {
            window.input("member:First", cx);
            window.press("enter", cx);
        }).unwrap();
        cx.update(|cx| assert_eq!(watch.read(cx).visible.iter().copied().collect::<Vec<_>>(), [0]));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click(("remove-filter", start), cx);
        }).unwrap();
        cx.update(|cx| assert_eq!(watch.read(cx).visible.iter().copied().collect::<Vec<_>>(), [0, 1]));
    }

    #[gpui_kit::test]
    fn large_messages_are_evicted_to_keep_memory_bounded(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext, WindowOptions, open_window};

        cx.update(gpui_kit::init);
        let (_, watch) = cx.update(|cx| open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| super::Watch::new(window, cx))
        })).unwrap();
        let payload = "x".repeat(200_000);
        cx.update(|cx| watch.update(cx, |watch, _| {
            for index in 0..200 {
                let message = json!({"type":"signal", "sender":":1.1", "member":format!("Message{index}"),
                    "args":[{"kind":"str","text":payload.clone()}]});
                watch.insert(super::Arc::new(Row::new(&message)));
            }
        }));
        cx.update(|cx| {
            let watch = watch.read(cx);
            assert!(watch.rows.len() < 200, "kept {} rows", watch.rows.len());
            assert!(watch.buffered <= super::BUDGET + 200_000, "kept {} bytes", watch.buffered);
            assert_eq!(watch.visible.len(), watch.rows.len());
            assert_eq!(watch.visible.front().copied(), Some(watch.first));
            assert_eq!(watch.visible.back().copied(), Some(watch.first + watch.rows.len() as u64 - 1));
        });
        cx.update(|cx| watch.update(cx, |watch, cx| watch.clear(cx)));
        cx.update(|cx| {
            let watch = watch.read(cx);
            assert!(watch.rows.is_empty() && watch.visible.is_empty() && watch.pending.is_empty());
            assert_eq!(watch.buffered, 0);
            assert_eq!(watch.pending_bytes, 0);
            assert_eq!(watch.rows.capacity(), 0, "cleared buffers must not keep their storage");
            assert_eq!(watch.visible.capacity(), 0, "cleared buffers must not keep their storage");
        });
    }
}
