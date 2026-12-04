use std::{cell::Cell, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc}, time::Duration};

use gpui_kit::{*, component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _}, checkbox::Checkbox,
    dialog::DialogEntrance,
    input::{Input, InputContentType, InputState},
    menu::{DropdownMenu, PopupMenuItem},
}, prelude::FluentBuilder as _};
use sondecore::remote::{self, Profile, Prompt, PromptReply, SshSession};

use crate::{feedback, view::Palette};

pub enum RemoteEvent { Connected(Arc<SshSession>), Disconnected }
impl EventEmitter<RemoteEvent> for RemoteForm {}

struct Question {
    prompt: Prompt,
    reply: mpsc::SyncSender<PromptReply>,
}

pub struct RemoteForm {
    host: Entity<InputState>,
    user: Entity<InputState>,
    port: Entity<InputState>,
    uid: Entity<InputState>,
    password: Entity<InputState>,
    answer: Entity<InputState>,
    visible: bool,
    current: Option<Arc<SshSession>>,
    profiles: Vec<Profile>,
    aliases: Vec<String>,
    remember: bool,
    error: String,
    status: String,
    generation: u64,
    cancelled: Option<Arc<AtomicBool>>,
    question: Option<Question>,
    task: Option<Task<()>>,
    prompts: Option<Task<()>>,
    _fields: Vec<Subscription>,
}

impl RemoteForm {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let host = cx.new(|cx| InputState::new(window, cx).placeholder("SSH 别名或 IP 地址"));
        let user = cx.new(|cx| InputState::new(window, cx).placeholder("沿用 SSH 配置"));
        let port = cx.new(|cx| InputState::new(window, cx).placeholder("沿用 SSH 配置"));
        let uid = cx.new(|cx| InputState::new(window, cx).placeholder("默认使用登录用户"));
        let fields = [&host, &user, &port, &uid].into_iter().map(|field| cx.observe(field, |_, _, cx| cx.notify())).collect();
        Self {
            host, user, port, uid,
            password: cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("选填；也可连接时输入")),
            answer: cx.new(|cx| InputState::new(window, cx).masked(true)),
            visible: false, current: None, profiles: Vec::new(), aliases: Vec::new(),
            remember: false, error: String::new(), status: String::new(), generation: 0,
            cancelled: None, question: None, task: None, prompts: None,
            _fields: fields,
        }
    }

    #[cfg(test)]
    pub fn visible(&self) -> bool { self.visible }

    pub fn open(&mut self, current: Option<Arc<SshSession>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible { return; }
        self.error.clear();
        self.status.clear();
        self.remember = false;
        self.current = current;
        self.visible = true;
        self.reload();
        if let Some(profile) = self.current.as_ref().map(|session| session.profile().clone()) {
            self.fill(&profile, window, cx);
        }
        let form = cx.entity();
        let host = self.host.clone();
        let initial_focus = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) { host.read(cx).focus_handle(cx).focus(window, cx); }
            let close = form.clone();
            let cancel = form.clone();
            dialog.title("远程连接").centered().w(px(520.)).entrance(DialogEntrance::Fade).overlay_closable(false)
                .on_ok(|_, _, _| false)
                .on_close(move |_, window, cx| close.update(cx, |form, cx| form.cancel(window, cx)))
                .child(form.clone())
                .footer(div().flex().justify_end().child(Button::new("remote-cancel").small().label("取消")
                    .on_click(move |_, window, cx| cancel.update(cx, |form, cx| form.close(window, cx)))))
        });
        cx.notify();
    }

    fn reload(&mut self) {
        match remote::profiles() {
            Ok(profiles) => self.profiles = profiles,
            Err(error) => self.error = error,
        }
        match remote::aliases() {
            Ok(aliases) => self.aliases = aliases,
            Err(error) => self.error = format!("无法读取 SSH 主机别名：{error}"),
        }
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible { return; }
        self.cancel(window, cx);
        window.close_dialog(cx);
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible { return; }
        self.clear_inputs(window, cx);
        if let Some(cancelled) = self.cancelled.take() { cancelled.store(true, Ordering::Relaxed); }
        self.generation = self.generation.wrapping_add(1);
        self.task = None;
        self.prompts = None;
        self.question = None;
        self.current = None;
        self.visible = false;
        cx.notify();
    }

    fn clear_inputs(&self, window: &mut Window, cx: &mut App) {
        for field in [&self.password, &self.answer] {
            field.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn fill(&mut self, profile: &Profile, window: &mut Window, cx: &mut Context<Self>) {
        for (field, value) in [
            (&self.host, profile.host.clone()), (&self.user, profile.user.clone()),
            (&self.port, profile.port.map(|v| v.to_string()).unwrap_or_default()),
            (&self.uid, profile.session_uid.map(|v| v.to_string()).unwrap_or_default()),
        ] { field.update(cx, |input, cx| input.set_value(value, window, cx)); }
        self.clear_inputs(window, cx);
        self.error.clear();
        self.status.clear();
        cx.notify();
    }

    fn profile(&self, cx: &App) -> Result<Profile, String> {
        let host = self.host.read(cx).value().trim().to_owned();
        if host.is_empty() { return Err("请输入 SSH 主机名、别名或 IP 地址".into()); }
        let user = self.user.read(cx).value().trim().to_owned();
        let port = self.port.read(cx).value();
        let port = if port.trim().is_empty() { None } else {
            Some(port.trim().parse::<u16>().ok().filter(|port| *port != 0).ok_or("端口必须在 1 到 65535 之间")?)
        };
        let uid = self.uid.read(cx).value();
        let session_uid = if uid.trim().is_empty() { None } else {
            Some(uid.trim().parse::<u32>().map_err(|_| "会话 UID 必须为非负整数")?)
        };
        Ok(Profile { host, user, port, session_uid })
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.task.is_some() { return; }
        let profile = match self.profile(cx) {
            Ok(profile) => profile,
            Err(error) => { self.error = error; cx.notify(); return; }
        };
        let password = self.password.read(cx).value();
        let password = (!password.is_empty()).then(|| password.to_string());
        self.clear_inputs(window, cx);
        self.error.clear();
        self.status = "正在连接 SSH…".into();
        let remember = self.remember;
        let cancelled = Arc::new(AtomicBool::new(false));
        self.cancelled = Some(cancelled.clone());
        let generation = self.generation;
        let (prompt_send, prompt_receive) = async_channel::bounded::<Question>(1);
        self.prompts = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(question) = prompt_receive.recv().await {
                let shown = cx.update(|window, cx| this.update(cx, |view, cx| {
                    if !view.visible || view.generation != generation { return; }
                    view.question = Some(question);
                    view.clear_inputs(window, cx);
                    if view.question.as_ref().is_some_and(|question| !question.prompt.confirmation) {
                        view.answer.read(cx).focus_handle(cx).focus(window, cx);
                    }
                    cx.notify();
                }));
                if shown.is_err() { break; }
            }
        }));
        let check = cancelled.clone();
        let worker = cx.background_spawn(async move {
            let session = remote::connect(profile, password, remember, move |prompt| {
                let (reply, receive) = mpsc::sync_channel(1);
                if prompt_send.send_blocking(Question { prompt, reply }).is_err() { return None; }
                while !check.load(Ordering::Relaxed) {
                    match receive.recv_timeout(Duration::from_millis(50)) {
                        Ok(reply) => return Some(reply),
                        Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                None
            }, cancelled.clone())?;
            let warning = if cancelled.load(Ordering::Relaxed) { None }
                else { remote::save_profile(session.profile()).err() };
            Ok::<_, String>((session, warning))
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = cx.update(|window, cx| this.update(cx, |view, cx| {
                if !view.visible || view.generation != generation { return; }
                view.clear_inputs(window, cx);
                view.task = None;
                view.prompts = None;
                view.cancelled = None;
                view.question = None;
                match result {
                    Ok((session, warning)) => {
                        if let Some(error) = session.warning().or(warning.as_deref()) {
                            feedback::notice(format!("SSH 已连接，未能保存或读取凭据：{error}"), window, cx);
                        }
                        view.close(window, cx);
                        cx.emit(RemoteEvent::Connected(session));
                    }
                    Err(error) => { view.error = error; view.status.clear(); cx.notify(); }
                }
            }));
        }));
        cx.notify();
    }

    fn respond(&mut self, confirmation: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(question) = self.question.take() {
            let answer = if confirmation { "yes".to_owned() } else { self.answer.read(cx).value().to_string() };
            self.clear_inputs(window, cx);
            let _ = question.reply.try_send(PromptReply { answer, remember: self.remember });
        }
        cx.notify();
    }

    fn forget(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        let profile = match self.profile(cx) {
            Ok(profile) => profile,
            Err(error) => { self.error = error; cx.notify(); return; }
        };
        self.clear_inputs(window, cx);
        self.error.clear();
        self.status = "正在更新系统钥匙串…".into();
        let generation = self.generation;
        let work = cx.background_spawn(async move {
            if remove { remote::remove_profile(&profile) } else { remote::forget_password(&profile) }
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation { return; }
                view.task = None;
                match result {
                    Ok(()) => {
                        view.status = if remove { "已删除连接和密码" } else { "已忘记密码" }.into();
                        view.reload();
                    }
                    Err(error) => { view.error = error; view.status.clear(); }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Drop for RemoteForm {
    fn drop(&mut self) {
        if let Some(cancelled) = &self.cancelled { cancelled.store(true, Ordering::Relaxed); }
    }
}

impl Render for RemoteForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx.theme().is_dark());
        let busy = self.task.is_some();
        let remembered = self.profile(cx).is_ok_and(|profile| self.profiles.contains(&profile));
        let profile_menu = self.profiles.clone();
        let aliases = self.aliases.clone();
        let view = cx.weak_entity();
        let mut panel = div().id("remote-form").w_full().flex().flex_col().gap_3()
            .child(div().text_sm().text_color(rgb(palette.muted)).child("通过 SSH 查看远端 D-Bus。无需在远端安装 Sonde。"));
        if let Some(session) = &self.current {
            panel = panel.child(div().flex().items_center().justify_between().gap_2()
                .child(div().min_w_0().truncate().text_sm().child(format!("{}  ·  {}", session.label(), if session.is_connected() { "已连接" } else { "已断开" })))
                .child(Button::new("remote-end-session").small().label("断开").on_click(cx.listener(move |view, _, window, cx| {
                    view.close(window, cx);
                    cx.emit(RemoteEvent::Disconnected);
                }))));
        }
        if let Some(question) = &self.question {
            let confirmation = question.prompt.confirmation;
            let caption = if confirmation { "核对 SSH 主机指纹" } else { "SSH 身份验证" };
            panel = panel.child(div().font_semibold().child(caption))
                .child(div().text_sm().text_color(rgb(palette.ink)).child(question.prompt.message.clone()))
                .when(!confirmation, |panel| panel.child(Input::new(&self.answer).id("remote-answer").aria_label("SSH 认证输入").content_type(InputContentType::Password)))
                .when(question.prompt.rememberable, |panel| panel.child(
                    Checkbox::new("remote-remember-answer").label("在系统钥匙串中记住密码").checked(self.remember)
                        .on_change(cx.listener(|view, checked, _, cx| { view.remember = *checked; cx.notify(); })),
                ))
                .child(Button::new("remote-answer-submit").primary().label(if confirmation { "确认并连接" } else { "提交" })
                    .on_click(cx.listener(move |view, _, window, cx| view.respond(confirmation, window, cx))));
        } else {
            panel = panel.child(Button::new("remote-profiles").small().label("已保存主机 / SSH 别名")
                .disabled(busy || profile_menu.is_empty() && aliases.is_empty()).dropdown_menu(move |mut menu, _, _| {
                    for (label, profile) in profile_menu.iter().map(|profile| (
                        if profile.user.is_empty() { profile.host.clone() } else { format!("{}@{}", profile.user, profile.host) }, profile.clone(),
                    )).chain(aliases.iter().map(|host| (format!("{host}（SSH 配置）"), Profile { host: host.clone(), ..Profile::default() }))) {
                        let view = view.clone();
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            let _ = view.update(cx, |view, cx| view.fill(&profile, window, cx));
                        }));
                    }
                    menu
                }))
                .child(field("主机", "remote-host", &self.host, busy))
                .child(div().flex().gap_2()
                    .child(div().flex_1().min_w_0().child(field("用户名", "remote-user", &self.user, busy)))
                    .child(div().w(px(125.)).child(field("SSH 端口", "remote-port", &self.port, busy))))
                .child(field("会话总线 UID（选填）", "remote-uid", &self.uid, busy))
                .child(div().flex().flex_col().gap_1().child(div().text_sm().child("密码"))
                    .child(Input::new(&self.password).id("remote-password").small().disabled(busy).aria_label("SSH 密码").content_type(InputContentType::Password)))
                .child(Checkbox::new("remote-remember").label("在系统钥匙串中记住密码").checked(self.remember).disabled(busy)
                    .on_change(cx.listener(|view, checked, _, cx| { view.remember = *checked; cx.notify(); })))
                .child(div().flex().flex_wrap().gap_2().items_center()
                    .child(Button::new("remote-submit").primary().label("连接").disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| view.connect(window, cx))))
                    .child(Button::new("remote-forget-password").small().ghost().label("忘记密码").disabled(busy)
                        .on_click(cx.listener(|view, _, window, cx| view.forget(false, window, cx))))
                    .child(Button::new("remote-remove-host").small().ghost().label("删除连接").disabled(busy || !remembered)
                        .on_click(cx.listener(|view, _, window, cx| view.forget(true, window, cx)))));
        }
        panel
            .when(!self.status.is_empty(), |panel| panel.child(div().text_sm().text_color(rgb(palette.muted)).child(self.status.clone())))
            .when(!self.error.is_empty(), |panel| panel.child(div().id("remote-error").role(Role::Alert).text_sm().text_color(cx.theme().danger).child(self.error.clone())))
    }
}

fn field(label: &'static str, id: &'static str, field: &Entity<InputState>, busy: bool) -> Div {
    div().flex().flex_col().gap_1().child(div().text_sm().child(label))
        .child(Input::new(field).id(id).small().aria_label(label).disabled(busy))
}
