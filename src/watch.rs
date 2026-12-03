use std::{collections::VecDeque, sync::Arc, time::Duration};

use gpui_kit::{*, prelude::FluentBuilder as _, component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, button::{Button, ButtonVariants as _}, input::{Editor, EditorState, Input, InputEvent, InputState}}};
use serde_json::Value;
use sondecore::native::{Inspector, Monitor};
use sondecore::remote::Endpoint;

use crate::view::{Palette, dot, empty_message, pane_header, tag};

const LIMIT: usize = 5000;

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
    monitor: Option<Monitor>,
    receive: Option<Task<()>>,
    rows: VecDeque<Arc<Row>>,
    visible: VecDeque<u64>,
    first: u64,
    total: u64,
    scroll: UniformListScrollHandle,
    status: SharedString,
    _filter: Subscription,
    generation: u64,
}

impl Watch {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤消息，例如 type:signal svc:org.freedesktop.DBus"));
        let subscription = cx.subscribe_in(&filter, window, |view, filter, event, _, cx| {
            if matches!(event, InputEvent::Change) { view.apply_filter(filter.read(cx).value().as_str(), cx); }
        });
        Self { endpoint: Endpoint::local("session"), filter, terms: Vec::new(), query: String::new(), resolve: None,
            expanded: false, paused: false, monitor: None, receive: None, rows: VecDeque::new(),
            pending: VecDeque::new(),
            visible: VecDeque::new(), first: 0, total: 0, scroll: UniformListScrollHandle::new(),
            status: "未监听".into(), generation: 0, _filter: subscription }
    }

    pub fn expanded(&self) -> bool { self.expanded }

    pub fn set_endpoint(&mut self, endpoint: &Endpoint, cx: &mut Context<Self>) {
        if &self.endpoint == endpoint { return; }
        let restart = self.monitor.is_some();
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
        self.filter.update(cx, |state, cx| state.set_value(query.to_owned(), window, cx));
        self.apply_filter(query, cx);
    }

    pub fn append_filter(&mut self, term: &str, window: &mut Window, cx: &mut Context<Self>) {
        let term = term.trim();
        if term.is_empty() || self.query.to_ascii_lowercase().contains(&term.to_ascii_lowercase()) { return; }
        let query = if self.query.trim().is_empty() { term.to_owned() } else { format!("{}  {term}", self.query.trim()) };
        self.set_filter(&query, window, cx);
        self.expand(true, cx);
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
            let generation = self.generation;
            self.resolve = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let owners = cx.background_spawn(async move {
                    let Ok(bus) = Inspector::connect(&endpoint) else { return Vec::new() };
                    names.into_iter().filter_map(|(i, name)| Some((i, bus.owner(&name).ok()?.to_lowercase()))).collect::<Vec<_>>()
                }).await;
                let _ = this.update(cx, |view, cx| {
                    if view.generation != generation { return; }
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
            cx.emit(WatchEvent::Layout);
            cx.notify();
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.monitor.is_some() { return; }
        self.expand(true, cx);
        self.paused = false;
        let (sender, receiver) = async_channel::bounded(8);
        let generation = self.generation;
        match Monitor::start(self.endpoint.clone(), move |batch| {
            let rows = batch.iter().map(|value| if value["type"] == "notice" {
                Err(SharedString::from(field(value, "member").to_owned()))
            } else { Ok(Arc::new(Row::new(value))) }).collect::<Vec<_>>();
            sender.send_blocking(rows).is_ok()
        }) {
            Ok(monitor) => {
                self.monitor = Some(monitor);
                self.status = "监听中".into();
                self.receive = Some(cx.spawn(async move |this, cx| {
                    while let Ok(batch) = receiver.recv().await {
                        if this.update(cx, |view, cx| {
                            if view.generation == generation { view.push(batch, cx); }
                        }).is_err() { return; }
                    }
                    let _ = this.update(cx, |view, cx| {
                        if view.generation != generation { return; }
                        view.monitor = None;
                        if view.status == "监听中" { view.status = "监听连接已关闭".into(); }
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
        self.resume();
        self.status = "已停止".into();
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.rows.clear(); self.visible.clear(); self.pending.clear(); self.first = 0; self.total = 0;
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
                        if self.pending.len() == 20_000 { self.pending.pop_front(); }
                        self.pending.push_back(row);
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
        if follow && !self.visible.is_empty() { self.scroll.scroll_to_bottom(); }
    }

    fn insert(&mut self, row: Arc<Row>) {
        if self.rows.len() == LIMIT {
            self.rows.pop_front();
            if self.visible.front() == Some(&self.first) { self.visible.pop_front(); }
            self.first += 1;
        }
        if matches_terms(&row, &self.terms) { self.visible.push_back(self.first + self.rows.len() as u64); }
        self.rows.push_back(row);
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
                .child(div().flex_1().min_w_0().child(Input::new(&self.filter).small().cleanable(true).aria_label("过滤消息")))
                .child(Button::new("pause-watch").ghost().small().disabled(!watching).label(if self.paused { "继续" } else { "暂停" })
                    .on_click(cx.listener(|view, _, _, cx| {
                        if view.paused { view.resume(); } else { view.paused = true; }
                        cx.notify();
                    })))
                .child(Button::new("clear-watch").ghost().small().label("清空").on_click(cx.listener(|view, _, _, cx| view.clear(cx))))
                .child(div().flex_shrink_0().flex().items_center().gap_2().text_xs().text_color(rgb(palette.muted))
                    .child(dot(if watching && !self.paused { palette.live } else { palette.muted }))
                    .child(format!("显示 {} / 收到 {}", self.visible.len(), self.total))))
            .when(expanded, |pane| pane
                .child(div().text_xs().px_3().py_1().text_color(rgb(palette.muted)).child(if self.paused { format!("已暂停 · 缓冲 {} 条", self.pending.len()).into() } else { self.status.clone() }))
                .child(traffic().h(px(27.)).flex_shrink_0().bg(rgb(palette.panel)).text_xs().font_semibold().text_color(rgb(palette.muted))
                    .children(["时间 (UTC)", "类型", "发送方", "接收方", "消息", "对象路径"].into_iter().enumerate().map(|(i, label)| cell(i).child(label))))
                .child(div().min_h_0().flex_1().overflow_hidden().child(if self.visible.is_empty() {
                    empty_message(if !watching { "点击「开始监听」查看实时消息。" } else if self.query.is_empty() { "等待会话总线上的消息…" } else { "没有符合过滤条件的消息。" }, palette).into_any_element()
                } else {
                    uniform_list("messages", self.visible.len(), move |range, _, cx| {
                        let Some(entity) = view.upgrade() else { return Vec::new() };
                        let monitor = entity.read(cx);
                        range.filter_map(|index| {
                            let id = *monitor.visible.get(index)?;
                            let row = monitor.rows.get((id - monitor.first) as usize)?;
                            let selected = row.clone();
                            let view_for_click = view.clone();
                            Some(traffic().id(id as usize).h(px(24.)).font_family(mono.clone()).text_size(px(11.))
                                .when(index % 2 == 1, |row| row.bg(rgb(palette.panel)))
                                .hover(|row| row.bg(rgb(palette.selection))).cursor_pointer()
                                .on_click(move |_, window, cx| {
                                    Watch::show_message(selected.clone(), view_for_click.clone(), window, cx);
                                })
                                .child(cell(0).text_color(rgb(palette.muted)).child(row.time.clone()))
                                .child(cell(1).child(tag(row.kind.as_str(), palette)))
                                .child(cell(2).child(endpoint(id, "sender", &row.sender, &view, palette)))
                                .child(cell(3).child(endpoint(id, "dest", &row.destination, &view, palette)))
                                .child(cell(4).child(row.member.clone()))
                                .child(cell(5).text_color(rgb(palette.muted)).child(row.path.clone())))
                        }).collect()
                    }).track_scroll(&self.scroll).size_full().into_any_element()
                })))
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
}

impl Row {
    fn new(raw: &Value) -> Self {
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
            path: raw["path"].as_str().unwrap_or("—").to_owned().into(), summary: summary.to_lowercase(), haystack }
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
}
