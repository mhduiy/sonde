use super::Sonde;
use crate::Options;
use gpui_kit::{AppContext, Bounds, TestAppContext, WindowBounds, WindowOptions, init, open_window, px, size, ScrollStrategy};
use gpui_kit::test::TestWindowExt;

#[gpui_kit::test]
fn filters_and_selects_services_after_virtual_scrolling(cx: &mut TestAppContext) {
    cx.update(init);
    let (window, view) = cx.update(|cx| {
        open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Default::default(), size: size(px(1180.), px(780.)) })),
            ..Default::default()
        }, cx, |window, cx| cx.new(|cx| Sonde::new(window, cx, Options::default())))
    }).unwrap();
    cx.update(|cx| view.update(cx, |view, cx| {
        view.services_task = None;
        assert!(view.compact, "the browser starts with standard interfaces hidden");
        view.services = (0..512).map(|index| (format!("org.example.Service{index:04}").into(), true)).collect();
        view.service_status.clear();
        view.filter_services(cx);
    }));
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("org.example.Service0000").visible());
        assert!(window.try_find("org.example.Service0511").is_none_or(|row| !row.visible()));
        view.update(cx, |view, _| view.service_scroll.scroll_to_item(511, ScrollStrategy::Bottom));
        window.render_frame(cx);
        assert!(window.find("org.example.Service0511").visible());
        window.click("org.example.Service0511", cx);
        view.update(cx, |view, _| {
            view.load_tree = None;
            assert_eq!(view.service.as_deref(), Some("org.example.Service0511"));
        });
        window.click("service-filter", cx);
        window.input("SERVICE0007", cx);
    }).unwrap();
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("org.example.Service0007").visible());
        assert!(window.try_find("org.example.Service0511").is_none_or(|row| !row.visible()));
        window.click("org.example.Service0007", cx);
        view.update(cx, |view, _| {
            view.load_tree = None;
            assert_eq!(view.service.as_deref(), Some("org.example.Service0007"));
        });
    }).unwrap();
}
