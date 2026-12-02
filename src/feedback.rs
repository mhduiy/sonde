use std::time::Duration;

use gpui_kit::{*, base::{Root, RootPlugin}, component::{ActiveTheme as _, Icon, IconName, Sizable as _, Theme}};

const FADE: Duration = Duration::from_millis(150);

#[derive(Default)]
struct CopyNotice {
    message: Option<SharedString>,
    sequence: usize,
    closing: bool,
    expiry: Option<Task<()>>,
}

impl RootPlugin for CopyNotice {
    fn has_open_layers(&self, _: &App) -> bool { self.message.is_some() }
}

impl Render for CopyNotice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(message) = self.message.clone() else { return div().into_any_element() };
        let closing = self.closing;
        div().id("copy-notice").role(Role::Alert).absolute().right_4().bottom(px(60.))
            .max_w(px(280.)).flex().items_center().gap_2().rounded_lg().border_1()
            .border_color(cx.theme().border).bg(cx.theme().tokens.popover)
            .text_color(cx.theme().foreground).shadow_sm().px_4().py_3().text_sm()
            .child(Icon::new(IconName::Info).small().text_color(cx.theme().primary))
            .child(div().min_w_0().child(message))
            .with_animation(("copy-notice-opacity", self.sequence.wrapping_mul(2) + usize::from(closing)),
                Animation::new(FADE), move |toast, progress| {
                    toast.opacity(if closing { 1. - progress } else { progress })
                }).into_any_element()
    }
}

pub fn init(cx: &mut App) {
    Root::register_plugin(cx, |_, _| CopyNotice::default());
}

pub fn style(cx: &mut App) {
    Theme::update(cx, |theme| theme.window_radius = px(8.));
}

pub fn notice(message: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let overlay = Root::read(window, cx).plugin::<CopyNotice>().expect("copy notice plugin not registered");
    overlay.update(cx, |toast, cx| {
        toast.message = Some(message.into());
        toast.sequence = toast.sequence.wrapping_add(1);
        toast.closing = false;
        let executor = cx.background_executor().clone();
        toast.expiry = Some(cx.spawn_in(window, async move |toast, cx| {
            executor.timer(Duration::from_secs(3)).await;
            if cx.update(|_, cx| toast.update(cx, |toast, cx| {
                toast.closing = true;
                cx.notify();
            })).is_err() { return; }
            executor.timer(FADE).await;
            let _ = cx.update(|_, cx| toast.update(cx, |toast, cx| {
                toast.message = None;
                cx.notify();
            }));
        }));
        cx.notify();
    });
}

pub fn copy(text: String, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    notice("已复制", window, cx);
}
