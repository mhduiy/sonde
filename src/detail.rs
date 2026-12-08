#[path = "value.rs"]
mod value;

use std::{cell::Cell, collections::HashMap, time::{Duration, Instant}};

use gpui_kit::{*, prelude::FluentBuilder as _, component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, button::{Button, ButtonVariants as _}, input::{Input, InputState}, menu::{DropdownMenu, PopupMenuItem}}};
use serde_json::{Value, json};
use sondecore::native::{Inspector, type_tree};
use sondecore::remote::Endpoint;

use crate::{bus::Node, view::{Palette, access_badge, tag}};

type Path = Vec<String>;
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

pub struct Detail {
    endpoint: Endpoint,
    dest: String,
    node: Option<Node>,
    form: Value,
    fields: HashMap<Path, Entity<InputState>>,
    form_error: String,
    error: String,
    denied_call: Option<FailedCall>,
    remote_auth: Option<crate::remote_authorization::Authorization>,
    status: String,
    result: Option<value::Output>,
    tab: value::Tab,
    forced: Option<value::Tab>,
    expanded: bool,
    pending: Option<Task<()>>,
    poll: Option<Task<()>>,
    interval: u64,
    generation: u64,
    result_sequence: u64,
}

impl Detail {
    pub fn new(_: &mut Window, _: &mut Context<Self>) -> Self {
        Self {
            endpoint: Endpoint::local("session"), dest: String::new(), node: None, form: Value::Null,
            fields: HashMap::new(), form_error: String::new(), error: String::new(), status: String::new(),
            result: None, tab: value::Tab::Raw, forced: None, expanded: false, pending: None, poll: None, interval: 0,
            generation: 0, result_sequence: 0, denied_call: None, remote_auth: None,
        }
    }

    pub fn output_options(&mut self, tab: Option<String>, expanded: bool) {
        self.forced = tab.as_deref().and_then(value::Tab::parse);
        self.expanded = expanded;
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        self.remote_auth = None;
        self.pending = None;
        self.poll = None;
        self.interval = 0;
        self.node = None;
        self.dest.clear();
        self.result = None;
        self.error.clear();
        self.denied_call = None;
        self.status.clear();
        self.form_error.clear();
        self.fields.clear();
        self.form = Value::Null;
        cx.notify();
    }
    pub fn select(&mut self, endpoint: &Endpoint, dest: &str, node: Option<Node>, window: &mut Window, cx: &mut Context<Self>) {
        if &self.endpoint == endpoint && self.dest == dest && self.node == node { return; }
        self.clear(cx);
        self.endpoint = endpoint.clone(); self.dest = dest.into(); self.node = node;
        let signature = match &self.node {
            Some(n) if n.kind == "method" => input_sig(n),
            Some(n) if n.writable() => n.signature.clone(),
            _ => String::new(),
        };
        self.form = type_tree(&signature).unwrap_or_else(|error| { self.form_error = error; json!([]) });
        self.sync_fields(window, cx);
        cx.notify();
    }

    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut leaves = Vec::new();
        for (index, node) in self.form.as_array().into_iter().flatten().enumerate() {
            collect_fields(node, vec![index.to_string()], &mut leaves);
        }
        for (path, text) in leaves {
            self.fields.entry(path).or_insert_with(|| cx.new(|cx| InputState::new(window, cx).default_value(text)));
        }
    }

    fn commit_fields(&mut self, cx: &App) {
        for (path, field) in &self.fields {
            if let Some(node) = at_mut(&mut self.form, path) && node["kind"] != "variant" {
                node["text"] = json!(field.read(cx).value().as_str());
            }
        }
    }

    pub fn arguments_for(&mut self, node: &Node, cx: &App) -> Result<Option<Value>, String> {
        if self.node.as_ref() != Some(node) { return Ok(None); }
        self.validate_variants(cx)?;
        self.commit_fields(cx);
        Ok(Some(self.form.clone()))
    }

    fn validate_variants(&self, cx: &App) -> Result<(), String> {
        if self.fields.iter().any(|(path, field)| {
            at(&self.form, path).is_some_and(|node| node["kind"] == "variant"
                && node["text"].as_str() != Some(field.read(cx).value().trim()))
        }) { Err("请先应用新的变体类型".into()) } else { Ok(()) }
    }

    fn mutate_form(&mut self, path: &Path, remove: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_fields(cx);
        let new_signature = self.fields.get(path).map(|field| field.read(cx).value());
        let Some(node) = at_mut(&mut self.form, path) else { return };
        let kind = node["kind"].as_str().unwrap_or("");
        if let Some(index) = remove {
            if let Some(items) = node["items"].as_array_mut() && index < items.len() { items.remove(index); }
            self.fields.retain(|p, _| !p.starts_with(path));
        } else if kind == "variant" {
            let signature = new_signature.as_deref().unwrap_or("").trim().to_owned();
            match type_tree(&signature) {
                Ok(mut result) if result.as_array().is_some_and(|nodes| nodes.len() == 1) => {
                    node["text"] = json!(signature);
                    node["items"] = json!([{"node":result[0].take()}]);
                    self.fields.retain(|p, _| p == path || !p.starts_with(path));
                }
                _ => { self.form_error = "变体需要恰好一个合法的 D-Bus 类型".into(); cx.notify(); return; }
            }
        } else {
            let entry = if kind == "dict" { json!({"key":node["keyTemplate"],"val":node["valTemplate"]}) }
            else { json!({"node":node["elemTemplate"]}) };
            if let Some(items) = node["items"].as_array_mut() { items.push(entry); }
        }
        self.form_error.clear();
        self.sync_fields(window, cx);
        cx.notify();
    }

    pub fn read(&mut self, cx: &mut Context<Self>) { self.request(Operation::Read, cx); }

    pub fn demo(&mut self, seed: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.node.as_ref().is_some_and(|node| node.kind == "property") { self.read(cx); return; }
        if let Some(field) = self.fields.iter().filter(|(path, _)| at(&self.form, path).is_some_and(|n| n["sig"] == "s"))
            .min_by_key(|(path, _)| *path).map(|(_, field)| field.clone()) {
            field.update(cx, |field, cx| field.set_value(seed.to_owned(), window, cx));
        } else if let Some(args) = self.form.as_array() {
            if let Some(index) = args.iter().position(|n| n["kind"] == "dict" || n["kind"] == "array") {
                self.mutate_form(&vec![index.to_string()], None, window, cx);
                let mut strings = self.fields.iter().filter(|(path, _)| at(&self.form, path).is_some_and(|n| n["sig"] == "s"))
                    .collect::<Vec<_>>();
                strings.sort_by(|(a, _), (b, _)| a.cmp(b));
                for ((_, field), text) in strings.into_iter().zip(["demo", seed]) {
                    field.update(cx, |field, cx| field.set_value(text.to_owned(), window, cx));
                }
            }
        }
        self.request(Operation::Call, cx);
    }

    fn set_poll(&mut self, seconds: u64, cx: &mut Context<Self>) {
        self.poll = None; self.interval = seconds;
        if seconds > 0 {
            self.send_request(Operation::Read, None, None, false, cx);
            self.poll = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(seconds)).await;
                if this.update(cx, |view, cx| view.send_request(Operation::Read, None, None, false, cx)).is_err() { break; }
            }));
        }
        cx.notify();
    }

    fn request(&mut self, operation: Operation, cx: &mut Context<Self>) {
        self.send_request(operation, None, None, true, cx);
    }

    fn retry_authorized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.remote_auth.is_some() { return; }
        let Some(failed) = self.denied_call.as_ref() else { return };
        let Some(session) = self.endpoint.remote.clone() else {
            let failed = self.denied_call.take().unwrap();
            self.send_request(failed.operation, Some(failed.form), None, true, cx);
            return;
        };
        if self.endpoint.bus != "system" { return; }
        let Some(node) = &self.node else { return; };
        let operation = match failed.operation { Operation::Call => "调用", Operation::Read => "读取", Operation::Write => "写入" };
        let description = format!("仅本次以 root {operation}\n{}\n{}  {}.{}", self.dest, node.path, node.interface, node.name);
        let args = (!matches!(failed.operation, Operation::Read)).then(|| serde_json::to_string_pretty(&failed.form).unwrap_or_default());
        let generation = self.generation;
        let this = cx.weak_entity();
        self.remote_auth = Some(crate::remote_authorization::open(session, description, args, move |result, _, cx| {
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation { return; }
                view.remote_auth = None;
                match result {
                    Some(Ok(bridge)) => {
                        if let Some(failed) = view.denied_call.take() {
                            view.send_request(failed.operation, Some(failed.form), Some(bridge), true, cx);
                        }
                    }
                    Some(Err(error)) => view.error = error,
                    None => {}
                }
                cx.notify();
            });
        }, window, cx));
        cx.notify();
    }

    fn send_request(&mut self, operation: Operation, authorized_form: Option<Value>, bridge: Option<sondecore::remote::ElevatedConnection>, user_requested: bool, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.remote_auth.is_some() { return; }
        let Some(node) = self.node.clone() else { return };
        let readable = node.readable();
        if matches!(operation, Operation::Read) && !readable { return; }
        if matches!(operation, Operation::Write) && !node.writable() { return; }
        let authorized = authorized_form.is_some();
        let form = if let Some(form) = authorized_form { form } else {
            self.denied_call = None;
            if matches!(operation, Operation::Call | Operation::Write) && let Err(error) = self.validate_variants(cx) {
                self.error = error;
                cx.notify();
                return;
            }
            self.commit_fields(cx);
            self.form.clone()
        };
        let mut retry_form = Some(form.clone());
        let endpoint = self.endpoint.clone(); let dest = self.dest.clone();
        let remote = endpoint.remote.is_some();
        let generation = self.generation;
        // Local authorized calls wait on the Polkit prompt, so their time is not the D-Bus round trip.
        let timed = !authorized || bridge.is_some();
        self.error.clear();
        if authorized { self.status = if bridge.is_some() { "正在执行远端授权操作…" } else { "等待系统授权…" }.into(); }
        else if !matches!(operation, Operation::Read) || self.result.is_none() { self.status = "等待返回…".into(); }
        self.pending = Some(cx.spawn(async move |this, cx| {
            let reply = cx.background_spawn(async move {
                let inspector = if authorized { None }
                    else if user_requested { Some(Inspector::connect_for_user_call(&endpoint)?) }
                    else { Some(Inspector::connect(&endpoint)?) };
                let elapsed = Cell::new(Duration::ZERO);
                let call = |iface: &str, member: &str, sig: &str, args: &Value| {
                    let started = Instant::now();
                    let reply = match &inspector {
                        Some(inspector) => inspector.call(&dest, &node.path, iface, member, sig, args),
                        None if let Some(bridge) = &bridge => bridge.call(&dest, &node.path, iface, member, sig, args),
                        None => crate::authorization::call(&dest, &node.path, iface, member, sig, args),
                    };
                    elapsed.set(started.elapsed());
                    reply
                };
                let read = || -> Result<Vec<Value>, String> {
                    let mut reply = call(PROPERTIES, "Get", "ss", &json!([{"text":node.interface}, {"text":node.name}]))?;
                    reply.pointer_mut("/args/0/items/0/node").map(Value::take).filter(|value| !value.is_null())
                        .map(|value| vec![value]).ok_or_else(|| "返回体不含属性值".into())
                };
                let outcome = match operation {
                    Operation::Read => read().map(|args| (Some(args), "读取成功", String::new())),
                    Operation::Write => {
                        call(PROPERTIES, "Set", "ssv", &json!([
                            {"text":node.interface}, {"text":node.name},
                            {"kind":"variant", "text":node.signature,"items":[{"node":form[0]}]}
                        ]))?;
                        drop(bridge);
                        if readable {
                            let readback = match &inspector {
                                Some(inspector) => inspector.read_property(&dest, &node.path, &node.interface, &node.name),
                                None => Inspector::connect(&endpoint).and_then(|inspector| inspector.read_property(&dest, &node.path, &node.interface, &node.name)),
                            };
                            match readback {
                                Ok(value) => Ok((Some(vec![value]), "写入成功 · 已回读", String::new())),
                                Err(error) => Ok((None, "已写入，但回读失败", error)),
                            }
                        } else { Ok((None, "写入成功", String::new())) }
                    }
                    Operation::Call => {
                        let mut reply = call(&node.interface, &node.name, &input_sig(&node), &form)?;
                        let args = reply["args"].as_array_mut().map(std::mem::take).unwrap_or_default();
                        Ok((Some(args), "调用成功", reply["note"].as_str().unwrap_or("").into()))
                    }
                };
                outcome.map(|(args, status, note)| {
                    let status = if timed { format!("{status} · {:.1} ms", elapsed.get().as_secs_f64() * 1e3) } else { status.into() };
                    (args, status, note)
                })
            }).await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation { return; }
                view.pending = None;
                match reply {
                    Ok((args, status, note)) => {
                        view.status = status.into(); view.error = note;
                        if let Some(args) = args {
                            let result = value::Output::new(args, !remote);
                            if view.result.is_none() || !result.available(view.tab) {
                                view.tab = view.forced.filter(|tab| result.available(*tab)).unwrap_or_else(|| result.preferred(view.expanded));
                            }
                            view.result_sequence = view.result_sequence.wrapping_add(1);
                            view.result = Some(result);
                        }
                    }
                    Err(error) => {
                        view.status.clear();
                        if (!authorized && view.endpoint.bus == "system" && crate::authorization::denied(&error))
                            || (authorized && !remote) {
                            view.poll = None;
                            view.interval = 0;
                            view.denied_call = retry_form.take().map(|form| FailedCall { operation, form });
                        }
                        view.error = error;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn form_field(&self, value: &Value, path: Path, label: String, cx: &mut Context<Self>) -> AnyElement {
        let kind = value["kind"].as_str().unwrap_or("");
        let sig = value["sig"].as_str().unwrap_or("");
        let palette = Palette::new(cx.theme().is_dark());
        let title = format!("{label} · {sig}");
        let id = path.join("/");
        let mut result = div().flex().flex_col().gap_1().min_w_0();
        if !label.is_empty() { result = result.child(div().text_xs().text_color(rgb(palette.muted)).child(title.clone())); }
        if let Some(field) = self.fields.get(&path) {
            result = result.child(Input::new(field).small().aria_label(title).id(SharedString::from(id.clone())));
        }
        let dictionary = kind == "dict";
        let dynamic = matches!(kind, "dict" | "array");
        let items = value["items"].as_array();
        let scalar = |node: &Value| !matches!(node["kind"].as_str().unwrap_or(""), "array" | "dict" | "struct" | "variant");
        let record = dictionary && scalar(&value["keyTemplate"]) && scalar(&value["valTemplate"])
            || kind == "array" && value["elemTemplate"]["kind"] == "struct"
                && value["elemTemplate"]["items"].as_array().is_some_and(|items| items.iter().all(|i| scalar(&i["node"])));
        if record {
            let headers = if dictionary { vec!["键".to_owned(), "值".to_owned()] } else {
                (0..value["elemTemplate"]["items"].as_array().map_or(0, Vec::len)).map(|i| format!("字段 {}", i + 1)).collect()
            };
            result = result.child(div().flex().gap_2().px_2().children(headers.into_iter().map(|label| {
                div().flex_1().text_xs().text_color(rgb(palette.muted)).child(label)
            })).child(div().w(px(27.))));
        }
        if let Some(items) = items {
            for (i, item) in items.iter().enumerate() {
                let row_path = extend(&path, ["items".into(), i.to_string()]);
                let mut row = div().flex().gap_2().min_w_0();
                if dictionary {
                    for (key, caption) in [("key", "键"), ("val", "值")] {
                        row = row.child(div().flex_1().min_w_0().child(self.form_field(&item[key], extend(&row_path, [key.into()]), if record { String::new() } else { caption.into() }, cx)));
                    }
                } else if record {
                    if let Some(cells) = item["node"]["items"].as_array() {
                        for (j, cell) in cells.iter().enumerate() {
                            row = row.child(div().flex_1().min_w_0().child(self.form_field(&cell["node"], extend(&row_path, ["node".into(), "items".into(), j.to_string(), "node".into()]), String::new(), cx)));
                        }
                    }
                } else {
                    row = row.child(div().flex_1().min_w_0().child(self.form_field(&item["node"], extend(&row_path, ["node".into()]), format!("{}", i + 1), cx)));
                }
                if dynamic {
                    let path = path.clone();
                    row = row.child(Button::new(SharedString::from(format!("{id}-remove-{i}"))).ghost().small().label("−")
                        .on_click(cx.listener(move |view, _, window, cx| view.mutate_form(&path, Some(i), window, cx))));
                }
                result = result.child(row.p_1().bg(rgb(palette.canvas)).rounded_md());
            }
        }
        if dynamic || kind == "variant" {
            result = result.child(Button::new(SharedString::from(format!("{id}-add"))).small()
                .label(if dynamic { "＋ 添加" } else { "应用变体类型" })
                .on_click(cx.listener(move |view, _, window, cx| view.mutate_form(&path, None, window, cx))));
        }
        result.into_any_element()
    }
}

impl Render for Detail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx.theme().is_dark());
        let mut body = div().id("detail-body").flex_1().min_h_0().overflow_y_scroll().p_3().flex().flex_col().gap_2();
        let Some(node) = &self.node else { return body };
        let node = node.clone();
        body = body.child(div().flex().items_center().gap_2().child(tag(&node.kind, palette))
            .child(div().font_semibold().text_size(px(16.)).child(node.name.clone()))
            .when(node.kind == "property", |row| row.child(access_badge(node.access_label(), palette))))
            .child(div().text_xs().line_height(px(16.)).text_color(rgb(palette.muted)).child(node.path.clone())
                .when(!node.interface.is_empty(), |meta| meta.child(div().child(node.interface.clone())))
                .when(!node.signature_label().is_empty(), |meta| meta.child(div().text_color(rgb(palette.accent)).child(node.signature_label()))))
            .children(node.annotations.iter().map(|(k,v)| div().text_xs().child(format!("{k} = {v}"))));
        let pending = self.pending.is_some() || self.remote_auth.is_some();
        if node.readable() {
            let weak = cx.weak_entity();
            let poll = if self.interval == 0 { "定时读取".to_owned() } else { format!("每 {} 秒读取", self.interval) };
            body = body.child(div().flex().flex_wrap().gap_2()
                .child(Button::new("read-property").primary().small().label("读取当前值").disabled(pending)
                    .on_click(cx.listener(|view, _, _, cx| view.read(cx))))
                .child(Button::new("poll-property").small().label(poll).dropdown_menu(move |menu, _, _| {
                    [("关闭",0),("1 秒",1),("2 秒",2),("5 秒",5)].into_iter().fold(menu, |menu, (label, seconds)| {
                        let weak = weak.clone();
                        menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| { let _ = weak.update(cx, |view, cx| view.set_poll(seconds, cx)); }))
                    })
                })));
        }
        let method = node.kind == "method";
        let mut input = None;
        if method || node.writable() {
            input = Some(div().flex().flex_col().gap_2().p_2().rounded_md().border_1().border_color(rgb(palette.line))
                .child(div().text_sm().font_semibold().child(if method { "调用参数" } else { "写入新值" }))
                .children(self.form.as_array().into_iter().flatten().enumerate().map(|(index,arg)| {
                    let label = if !method { "新值".into() } else { node.input.get(index).map(|(name,_)| name).filter(|name| !name.is_empty()).cloned().unwrap_or_else(|| format!("参数 {}", index + 1)) };
                    self.form_field(arg, vec![index.to_string()], label, cx)
                }))
                .child(div().flex().gap_2()
                    .child(Button::new("invoke").primary().small().label(if method { "发送调用" } else { "写入" })
                        .disabled(pending || !self.form_error.is_empty())
                        .on_click(cx.listener(move |view, _, _, cx| view.request(if method { Operation::Call } else { Operation::Write }, cx))))
                    .child(Button::new("copy-args").ghost().small().label("复制参数")
                        .on_click(cx.listener(|view, _, window, cx| { view.commit_fields(cx); crate::feedback::copy(view.form.to_string(), window, cx); })))));
        }
        if method || node.writable() { body = body.children(input.take()); }
        if !self.form_error.is_empty() { body = body.child(div().text_xs().text_color(cx.theme().danger).child(self.form_error.clone())); }
        if !self.status.is_empty() { body = body.child(div().text_xs().text_color(rgb(palette.muted)).child(self.status.clone())); }
        if !self.error.is_empty() { body = body.child(div().text_xs().text_color(cx.theme().danger).child(self.error.clone())); }
        if let Some(failed) = &self.denied_call {
            let label = if self.endpoint.remote.is_some() { "以远端管理员身份重试" } else {
                match failed.operation {
                    Operation::Call => "以本机管理员身份重试调用",
                    Operation::Read => "以本机管理员身份重试读取",
                    Operation::Write => "以本机管理员身份重试写入",
                }
            };
            body = body.child(Button::new("authorize-call").small().label(label).disabled(pending)
                .tooltip("只对刚才失败的操作授权，使用当时的参数")
                .on_click(cx.listener(|view, _, window, cx| view.retry_authorized(window, cx))));
        }
        if method || node.readable() {
            body = body.child(div().h(px(240.)).flex_shrink_0().flex().flex_col().gap_2()
                .when_some(self.result.as_ref(), |slot, output| {
                    let mut tabs = div().flex().flex_wrap().gap_1();
                    for tab in value::Tab::ALL {
                        tabs = tabs.child(Button::new(tab.label()).small().label(tab.label()).disabled(!output.available(tab))
                            .map(|button| if self.tab == tab { button.primary() } else { button.ghost() })
                            .on_click(cx.listener(move |view, _, _, cx| { view.tab = tab; cx.notify(); })));
                    }
                    slot.child(tabs).child(div().with_animation(("result-content", self.result_sequence), Animation::new(Duration::from_millis(120)),
                        |content, progress| content.opacity(progress)).child(output.render(self.tab, window, cx)))
                })
                .when(self.result.is_none(), |slot| slot.child(div().flex_1().flex().items_center().justify_center()
                    .text_sm().text_color(rgb(palette.muted)).child("结果将在这里显示"))));
        }
        body
    }
}

#[derive(Clone, Copy)]
enum Operation { Call, Read, Write }

struct FailedCall { operation: Operation, form: Value }

fn input_sig(node: &Node) -> String { node.input.iter().map(|(_, sig)| sig.as_str()).collect() }

fn extend<const N: usize>(path: &Path, suffix: [String; N]) -> Path { path.iter().cloned().chain(suffix).collect() }

fn at<'a>(mut node: &'a Value, path: &[String]) -> Option<&'a Value> {
    for key in path { node = if let Ok(index) = key.parse::<usize>() { node.get(index)? } else { node.get(key)? }; }
    Some(node)
}

fn at_mut<'a>(mut node: &'a mut Value, path: &[String]) -> Option<&'a mut Value> {
    for key in path { node = if let Ok(index) = key.parse::<usize>() { node.get_mut(index)? } else { node.get_mut(key)? }; }
    Some(node)
}

fn collect_fields(node: &Value, path: Path, fields: &mut Vec<(Path, String)>) {
    let kind = node["kind"].as_str().unwrap_or("");
    if !matches!(kind, "dict" | "array" | "struct") { fields.push((path.clone(), node["text"].as_str().unwrap_or("").into())); }
    if let Some(items) = node["items"].as_array() {
        for (index,item) in items.iter().enumerate() {
            for key in ["node", "key", "val"] {
                if let Some(child) = item.get(key) { collect_fields(child, extend(&path, ["items".into(), index.to_string(), key.into()]), fields); }
            }
        }
    }
}
