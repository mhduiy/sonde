use super::Sonde;
use crate::Options;
use gpui_kit::{AppContext, Bounds, TestAppContext, WindowBounds, WindowOptions, init, open_window, px, size};
use gpui_kit::test::TestWindowExt;
use gpui_kit::component::WindowExt as _;
use sondecore::remote::Endpoint;

#[gpui_kit::test]
fn changing_target_clears_service_results_and_stops_old_operations(cx: &mut TestAppContext) {
    cx.update(init);
    let (window, view) = cx.update(|cx| {
        crate::feedback::init(cx);
        open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Default::default(), size: size(px(1180.), px(780.)) })),
            ..Default::default()
        }, cx, |window, cx| cx.new(|cx| Sonde::new(window, cx, Options::default())))
    }).unwrap();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.services_task = None;
            view.services = vec![("org.example.PreviousHost".into(), true)];
            view.service = Some("org.example.PreviousHost".into());
            view.service_info = serde_json::json!({"pid": 123, "process": "previous-host"});
            let epoch = view.connection_generation;
            view.change_endpoint(Endpoint::local("system"), cx);
            view.services_task = None;
            assert_ne!(view.connection_generation, epoch);
            assert!(view.services.is_empty());
            assert!(view.filtered_services.is_empty());
            assert!(view.service.is_none());
            assert!(view.service_info.is_null());
            assert!(view.object.is_none());
            assert!(view.rendered_tree.is_empty());
            assert!(view.action_task.is_none());
            assert!(view.load_tree.is_none());
        });
        window.render_frame(cx);
        assert!(window.try_find("org.example.PreviousHost").is_none_or(|row| !row.visible()));
        view.update(cx, |view, cx| view.update_services(vec![("org.example.CurrentHost".into(), true)], cx));
        window.render_frame(cx);
        let service_bounds = window.find("org.example.CurrentHost").bounds();
        window.click("remote-connect", cx);
        window.render_frame(cx);
        assert!(view.read(cx).remote_form.read(cx).visible());
        assert!(window.has_active_dialog(cx));
        assert_eq!(window.find("org.example.CurrentHost").bounds(), service_bounds);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert!(!view.read(cx).remote_form.read(cx).visible());
        window.click("remote-connect", cx);
        window.render_frame(cx);
        window.click("remote-cancel", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).remote_form.read(cx).visible());
        assert!(!window.has_active_dialog(cx));
        assert_eq!(window.find("org.example.CurrentHost").bounds(), service_bounds);
    }).unwrap();
}
