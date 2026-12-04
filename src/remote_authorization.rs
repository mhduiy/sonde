use std::{sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc}, time::{Duration, Instant}};

use gpui_kit::{*, prelude::FluentBuilder as _, component::{ActiveTheme as _, StyledExt as _, WindowExt as _, button::{Button, ButtonVariants as _}, input::{Input, InputContentType, InputEvent, InputState}}};
use sondecore::remote::{ElevatedConnection, SshSession, SudoAnswer, answer_timeout};

pub type AuthResult = Option<Result<ElevatedConnection, String>>;
type Complete = Box<dyn FnOnce(AuthResult, &mut Window, &mut App)>;

pub struct Authorization(Arc<AtomicBool>);

impl Drop for Authorization {
    fn drop(&mut self) { self.0.store(true, Ordering::Relaxed); }
}

struct Prompt { retry: bool, reply: mpsc::SyncSender<SudoAnswer> }

struct Dialog {
    session: Arc<SshSession>,
    operation: String,
    parameters: Option<String>,
    input: Entity<InputState>,
    cancelled: Arc<AtomicBool>,
    complete: Option<Complete>,
    prompts: Option<Task<()>>,
    work: Option<Task<()>>,
    prompt: Option<Prompt>,
    _enter: Subscription,
}

pub fn open(
    session: Arc<SshSession>, operation: String, parameters: Option<String>,
    complete: impl FnOnce(AuthResult, &mut Window, &mut App) + 'static,
    window: &mut Window, cx: &mut App,
) -> Authorization {
    let cancelled = Arc::new(AtomicBool::new(false));
    let view = cx.new(|cx: &mut Context<Dialog>| {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("输入远端 sudo 密码"));
        let enter = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) { view.submit(window, cx); }
        });
        Dialog { session, operation, parameters, input, cancelled: cancelled.clone(), complete: Some(Box::new(complete)),
            prompts: None, work: None, prompt: None, _enter: enter }
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let closing = view.clone();
        let submitting = view.clone();
        dialog.title("远端管理员授权").centered().w(px(500.)).overlay_closable(false).child(view.clone())
            .on_ok(move |_, window, cx| {
                submitting.update(cx, |view, cx| view.submit(window, cx));
                false
            })
            .on_close(move |_, window, cx| closing.update(cx, |view, cx| view.finish(None, false, window, cx)))
    });
    Authorization(cancelled)
}

impl Drop for Dialog {
    fn drop(&mut self) { self.cancelled.store(true, Ordering::Relaxed); }
}

impl Dialog {
    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.work.is_some() || self.complete.is_none() { return; }
        if self.cancelled.load(Ordering::Relaxed) {
            self.finish(None, true, window, cx);
            return;
        }
        let (tx, rx) = async_channel::bounded::<Prompt>(1);
        self.prompts = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(prompt) = rx.recv().await {
                if cx.update(|window, cx| this.update(cx, |view, cx| {
                    view.prompt = Some(prompt);
                    view.input.read(cx).focus_handle(cx).focus(window, cx);
                    cx.notify();
                })).is_err() { break; }
            }
        }));
        let session = self.session.clone();
        let cancelled = self.cancelled.clone();
        let worker = cx.background_spawn(async move {
            let active = session.clone();
            let waiting = cancelled.clone();
            ElevatedConnection::open(&session, move |retry| {
                let (reply, receive) = mpsc::sync_channel(1);
                tx.try_send(Prompt { retry, reply }).ok()?;
                let until = Instant::now() + answer_timeout();
                while !waiting.load(Ordering::Relaxed) && active.is_connected() && Instant::now() < until {
                    match receive.recv_timeout(Duration::from_millis(50)) {
                        Ok(answer) => return Some(answer),
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                None
            }, &cancelled)
        });
        self.work = Some(cx.spawn_in(window, async move |this, cx| {
            let result = worker.await;
            let _ = cx.update(|window, cx| this.update(cx, |view, cx| view.finish(Some(result), true, window, cx)));
        }));
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompt.as_ref() else { return; };
        let answer = self.input.read(cx).value();
        if answer.is_empty() { return; }
        let _ = prompt.reply.try_send(SudoAnswer::new(answer.to_string()));
        self.prompt = None;
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn finish(&mut self, result: AuthResult, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(complete) = self.complete.take() else { return; };
        if result.is_none() { self.cancelled.store(true, Ordering::Relaxed); }
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        self.prompt = None;
        self.prompts = None;
        if close { window.close_dialog(cx); }
        complete(result, window, cx);
        cx.notify();
    }
}

impl Render for Dialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let confirm = self.work.is_none() && self.complete.is_some();
        let prompted = self.prompt.is_some();
        div().flex().flex_col().gap_3()
            .child(div().font_semibold().child(self.session.label()))
            .child(div().text_sm().child(self.operation.clone()))
            .when_some(self.parameters.as_ref(), |content, parameters| content.child(
                div().id("sudo-operation-arguments").max_h(px(140.)).overflow_y_scroll().rounded_md().border_1()
                    .border_color(cx.theme().border).p_2().font_family(cx.theme().mono_font_family.clone()).text_xs().child(parameters.clone()),
            ))
            .when(prompted, |content| content
                .child(div().text_sm().child(if self.prompt.as_ref().is_some_and(|prompt| prompt.retry) {
                    "密码未通过，请重试。" } else { "远端 sudo 要求验证身份。密码不会保存。" }))
                .child(Input::new(&self.input).id("remote-sudo-secret").aria_label("远端 sudo 密码").content_type(InputContentType::Password)))
            .when(!confirm && !prompted, |content| content.child(div().text_sm().child("等待远端 sudo…")))
            .child(div().flex().justify_end().gap_2()
                .child(Button::new("remote-sudo-cancel").label("取消").on_click(cx.listener(|view, _, window, cx| view.finish(None, true, window, cx))))
                .when(confirm, |row| row.child(Button::new("remote-sudo-confirm").primary().label("继续授权")
                    .on_click(cx.listener(|view, _, window, cx| view.begin(window, cx)))))
                .when(prompted, |row| row.child(Button::new("remote-sudo-submit").primary().label("验证密码")
                    .on_click(cx.listener(|view, _, window, cx| view.submit(window, cx))))))
    }
}
