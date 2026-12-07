use std::{io::ErrorKind, process::Command};

use gpui_kit::{*, assets::IconName, component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _}, dialog::DialogEntrance,
}};

use crate::view::Palette;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = "https://github.com/mhduiy/sonde";
const LATEST_RELEASE: &str = "https://github.com/mhduiy/sonde/releases/latest";
const RELEASE_TAG: &str = "https://github.com/mhduiy/sonde/releases/tag/v";

#[derive(Default)]
enum Release {
    #[default]
    Unchecked,
    Current,
    Available(SharedString),
}

#[derive(Default)]
pub(crate) struct About {
    release: Release,
    error: Option<&'static str>,
    check: Option<Task<()>>,
}

impl About {
    pub(crate) fn has_update(&self) -> bool {
        matches!(self.release, Release::Available(_))
    }

    pub(crate) fn open(about: Entity<Self>, window: &mut Window, cx: &mut App) {
        window.open_dialog(cx, move |dialog, _, cx| {
            let palette = Palette::new(cx.theme().is_dark());
            dialog.title("关于 Sonde").centered().w(px(450.)).px_6().entrance(DialogEntrance::Fade)
                .on_ok(|_, _, _| false)
                .child(div().flex().items_center().gap_3().py_1()
                    .child(div().size(px(52.)).flex_shrink_0().rounded_lg().bg(rgb(palette.panel))
                        .flex().items_center().justify_center()
                        .child(img(crate::app_icon(cx).clone()).size(px(46.))))
                    .child(div().text_sm().text_color(rgb(palette.muted))
                        .child("浏览本机和远程 D-Bus 服务、调用方法并监听消息。")))
                .footer(about.clone())
        });
    }

    fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.check.is_some() { return; }
        self.error = None;
        self.check = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async { fetch_update() }).await;
            let _ = this.update(cx, |about, cx| {
                about.check = None;
                match result {
                    Ok(release) => about.release = release,
                    Err(error) => about.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for About {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx.theme().is_dark());
        let checking = self.check.is_some();
        let status = div().id("update-status").role(Role::Status).h(px(25.))
            .flex().items_center().gap_1().text_xs().text_color(rgb(palette.muted));
        let status = if checking {
            status.child("正在向 GitHub 查询…")
        } else if let Some(error) = self.error {
            status.child(Icon::new(IconName::CircleAlert).small().text_color(cx.theme().danger)).child(error)
        } else {
            match &self.release {
                Release::Unchecked => status.child("尚未检查更新"),
                Release::Current => status.child(Icon::new(IconName::CircleCheck).small().text_color(rgb(palette.live)))
                    .child("暂无可用更新"),
                Release::Available(version) => {
                    let version = version.clone();
                    status.child(Button::new("about-release").link().small().compact().icon(IconName::ExternalLink)
                        .label(format!("发现新版本 v{version}")).tooltip("查看发布页")
                        .on_click(move |_, _, cx| cx.open_url(&format!("{RELEASE_TAG}{version}"))))
                }
            }
        };
        div().flex().flex_col().gap_2().text_color(rgb(palette.ink))
            .child(div().border_t_1().border_color(rgb(palette.line)).pt_3()
                .child(div().flex().items_center().justify_between()
                    .child(div().flex().flex_col()
                        .child(div().text_xs().text_color(rgb(palette.muted)).child("当前版本"))
                        .child(div().text_size(px(19.)).font_semibold().child(concat!("v", env!("CARGO_PKG_VERSION")))))
                    .child(Button::new("check-updates").outline().small().w(px(106.)).icon(IconName::RefreshCw)
                        .label(if checking { "检查中…" } else { "检查更新" }).loading(checking)
                        .on_click(cx.listener(|about, _, _, cx| about.check_for_updates(cx)))))
                .child(status))
            .child(div().border_t_1().border_color(rgb(palette.line)).pt_2()
                .child(Button::new("about-github").ghost().small().icon(IconName::Github).label("mhduiy/sonde")
                    .tooltip(REPOSITORY).accessibility_label("在 GitHub 打开 mhduiy/sonde")
                    .on_click(|_, _, cx| cx.open_url(REPOSITORY))))
    }
}

fn fetch_update() -> Result<Release, &'static str> {
    // Read the redirect only: no release-page download or shared REST API quota.
    let output = Command::new("curl").args([
        "--disable", "--proto", "=https", "--fail", "--silent",
        "--head", "--output", "/dev/null", "--write-out", "%{redirect_url}",
        "--connect-timeout", "5", "--max-time", "12",
        "--user-agent", concat!("Sonde/", env!("CARGO_PKG_VERSION")), LATEST_RELEASE,
    ]).output().map_err(|error| match error.kind() {
        ErrorKind::NotFound => "未安装 curl，无法检查更新",
        _ => "无法启动更新检查，请重试",
    })?;
    if !output.status.success() { return Err("检查更新失败，请检查网络后重试"); }
    let redirect = std::str::from_utf8(&output.stdout).map_err(|_| "无法识别 GitHub 返回的版本")?;
    release_from_redirect(redirect, VERSION)
}

fn version(text: &str) -> Option<(u64, u64, u64)> {
    let (major, rest) = text.split_once('.')?;
    let (minor, patch) = rest.split_once('.')?;
    let number = |part: &str| {
        if part.starts_with('+') || (part.len() > 1 && part.starts_with('0')) { return None; }
        part.parse().ok()
    };
    Some((number(major)?, number(minor)?, number(patch)?))
}

fn release_from_redirect(redirect: &str, current: &str) -> Result<Release, &'static str> {
    let invalid = "无法识别 GitHub 返回的版本";
    let tag = redirect.strip_prefix(RELEASE_TAG).ok_or(invalid)?;
    let latest = version(tag).ok_or(invalid)?;
    let current = version(current).ok_or("无法识别当前版本")?;
    if latest <= current { return Ok(Release::Current); }
    Ok(Release::Available(tag.into()))
}

#[cfg(test)]
mod tests {
    use super::{RELEASE_TAG, Release, release_from_redirect};

    #[test]
    fn stable_release_versions_are_compared_numerically() {
        let redirect = format!("{RELEASE_TAG}0.2.10");
        assert!(matches!(release_from_redirect(&redirect, "0.2.9"), Ok(Release::Available(version)) if version.as_str() == "0.2.10"));
        for installed in ["0.2.10", "0.2.11"] {
            assert!(matches!(release_from_redirect(&redirect, installed), Ok(Release::Current)));
        }
        assert!(release_from_redirect(&format!("{RELEASE_TAG}0.3.0-rc.1"), "0.2.10").is_err());
        assert!(release_from_redirect("https://github.com/example/other/releases/tag/v9.0.0", "0.2.10").is_err());
    }
}
