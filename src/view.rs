use std::time::Duration;

use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, ThemeMode, TitleBar,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    list::ListItem,
    menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
    resizable::{h_resizable, resizable_panel, v_resizable},
    tree::{TreeState, tree},
};
use gpui_kit::{prelude::FluentBuilder, *};
use serde_json::Value;
use sondecore::remote::Endpoint;

use crate::{Options, about::About, bus, busctl, feedback, remote::{RemoteForm, RemoteEvent}, detail::Detail, watch::{Watch, WatchEvent}};

const SERVICE_ROW_HEIGHT: Pixels = px(25.);
const UPDATE_RED: u32 = 0xe1495d;

pub struct Sonde {
    endpoint: Endpoint,
    remote_form: Entity<RemoteForm>,
    about: Entity<About>,
    connection_generation: u64,
    selection_generation: u64,
    theme: Option<gpui_kit::component::ThemeMode>,
    service_info: Value,
    object: Option<bus::Object>,
    rendered_tree: Vec<gpui_kit::component::tree::TreeItem>,
    tree_filter: Entity<InputState>,
    compact: bool,
    detail: Entity<Detail>,
    watch: Entity<Watch>,
    services_task: Option<Task<()>>,
    action_task: Option<Task<()>>,
    command_task: Option<Task<()>>,
    demo: Option<(String, String)>,
    services: Vec<(SharedString, bool)>,
    filtered_services: Vec<usize>,
    service: Option<SharedString>,
    service_status: String,
    service_filter: Entity<InputState>,
    service_scroll: UniformListScrollHandle,
    reveal_service: bool,
    tree: Entity<TreeState>,
    tree_status: String,
    denied_root: bool,
    tree_auth_error: String,
    load_tree: Option<Task<()>>,
    main_layout: Entity<gpui_kit::component::resizable::ResizableState>,
    watch_resize: Option<Task<()>>,
    watch_resize_generation: u64,
    _subscriptions: Vec<Subscription>,
}

impl Sonde {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, options: Options) -> Self {
        feedback::style(cx);
        let service_filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤服务"));
        let tree_filter = cx.new(|cx| InputState::new(window, cx).placeholder("过滤：空格组合多词"));
        let tree = cx.new(|cx| TreeState::new(cx));
        let main_layout = cx.new(|_| gpui_kit::component::resizable::ResizableState::default());
        let watch_resize = None;
        let detail = cx.new(|cx| Detail::new(window, cx));
        let remote_form = cx.new(|cx| RemoteForm::new(window, cx));
        let about = cx.new(|_| About::default());
        detail.update(cx, |detail, _| detail.output_options(options.force_tab.clone(), options.expand_json));
        let watch = cx.new(|cx| Watch::new(window, cx));
        watch.update(cx, |watch, cx| {
            watch.set_endpoint(&Endpoint::local(&options.bus), cx);
            if let Some(filter) = &options.filter {
                watch.set_filter(filter, window, cx);
                watch.start(cx);
            } else if options.demo {
                watch.set_filter("svc:org.freedesktop.DBus", window, cx);
                watch.start(cx);
            }
        });
        let subscriptions = vec![
            cx.observe(&about, |_, _, cx| cx.notify()),
            cx.observe_window_appearance(window, |view, window, cx| {
                if view.theme.is_none() {
                    gpui_kit::component::Theme::sync_system_appearance(Some(window), cx);
                    feedback::style(cx);
                }
            }),
            cx.subscribe_in(&service_filter, window, |view, input, event, _, cx| match event {
                InputEvent::Change => {
                    view.filter_services(cx);
                    view.reveal_service = true;
                    view.service_scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
                InputEvent::PressEnter { .. } => {
                    let query = input.read(cx).value();
                    if let Some((name, _)) = view.services.iter().find(|(name, _)| name.as_str().eq_ignore_ascii_case(query.as_str())) {
                        view.select_service(name.clone(), cx);
                    }
                }
                _ => {}
            }),
            cx.observe_in(&tree, window, |view, _, window, cx| view.sync_detail(window, cx)),
            cx.subscribe_in(&tree_filter, window, |view, _, event, _, cx| {
                if matches!(event, InputEvent::Change) { view.rebuild_tree(None, cx); }
            }),
            cx.subscribe_in(&watch, window, |view, _, event, window, cx| match event {
                WatchEvent::Jump(name) => view.select_service(name.clone(), cx),
                WatchEvent::Layout => {
                    let generation = view.watch_resize_generation.wrapping_add(1);
                    view.watch_resize_generation = generation;
                    view.watch_resize = None;
                    let target = if view.watch.read(cx).expanded() { px(278.) } else { px(44.) };
                    let start = view.main_layout.read(cx).sizes().get(1).copied().unwrap_or(target);
                    let executor = cx.background_executor().clone();
                    view.watch_resize = Some(cx.spawn_in(window, async move |this, cx| {
                        for step in 1..=12 {
                            executor.timer(Duration::from_millis(15)).await;
                            let height = start + (target - start) * (step as f32 / 12.);
                            let _ = cx.update(|window, cx| {
                                let _ = this.update(cx, |view, cx| {
                                    if view.watch_resize_generation != generation { return; }
                                    view.main_layout.update(cx, |layout, cx| layout.resize_panel(1, height, window, cx));
                                    cx.notify();
                                });
                            });
                        }
                    }));
                    cx.notify();
                }
            }),
            cx.subscribe(&remote_form, |view, _, event, cx| {
                let endpoint = match event {
                    RemoteEvent::Connected(session) => Endpoint { bus: view.endpoint.bus.clone(), remote: Some(session.clone()) },
                    RemoteEvent::Disconnected => Endpoint::local(&view.endpoint.bus),
                };
                if let Some(session) = &view.endpoint.remote { session.disconnect(); }
                view.change_endpoint(endpoint, cx);
            }),
        ];
        let initial = options.service.or_else(|| options.demo.then(|| bus::DAEMON.into()));
        let mut view = Self {
            endpoint: Endpoint::local(&options.bus),
            remote_form,
            about,
            connection_generation: 0,
            selection_generation: 0,
            theme: options.theme,
            service_info: Value::Null,
            watch_resize,
            watch_resize_generation: 0,
            object: None,
            rendered_tree: Vec::new(),
            tree_filter,
            compact: true,
            detail,
            main_layout,
            watch,
            services_task: None,
            action_task: None,
            command_task: None,
            demo: options.demo.then_some((options.demo_method, options.demo_seed)),
            services: Vec::new(),
            filtered_services: Vec::new(),
            service: None,
            service_status: "正在加载服务…".into(),
            service_filter,
            service_scroll: UniformListScrollHandle::new(),
            reveal_service: false,
            tree,
            tree_status: "从左侧选择服务".into(),
            denied_root: false,
            tree_auth_error: String::new(),
            load_tree: None,
            _subscriptions: subscriptions,
        };
        view.refresh_services(cx);
        if let Some(initial) = initial { view.select_service(initial.into(), cx); }
        view
    }

    fn refresh_services(&mut self, cx: &mut Context<Self>) {
        let endpoint = self.endpoint.clone();
        let generation = self.connection_generation;
        self.services_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let target = endpoint.clone();
                let result = cx.background_spawn(async move { bus::services(&target) }).await;
                let disconnected = this.update(cx, |view, cx| {
                    if view.connection_generation != generation { return true; }
                    let disconnected = view.endpoint.remote.as_ref().is_some_and(|session| !session.is_connected());
                    if disconnected {
                        view.clear_browser(cx);
                        view.watch.update(cx, |watch, cx| { watch.stop(cx); watch.clear(cx); });
                        view.tree_status = "远程连接已断开".into();
                        view.service_status = result.err().unwrap_or_else(|| "远程连接已断开，请重新连接".into());
                        cx.notify();
                    } else {
                        match result {
                            Ok(services) => view.update_services(services, cx),
                            Err(error) => { view.service_status = error; cx.notify(); }
                        }
                    }
                    disconnected
                }).unwrap_or(true);
                if disconnected { break; }
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
            }
        }));
    }

    fn update_services(&mut self, services: Vec<(SharedString, bool)>, cx: &mut Context<Self>) {
        if self.services == services && self.service_status.is_empty() { return; }
        self.reveal_service |= self.services.is_empty();
        let scroll = self.service_scroll.0.borrow().base_handle.clone();
        let offset = scroll.offset();
        let top = (-offset.y / SERVICE_ROW_HEIGHT) as usize;
        let anchor = if self.reveal_service || offset.y >= px(0.) {
            None
        } else {
            self.filtered_services.get(top).map(|&index| self.services[index].0.clone())
        };
        self.services = services;
        self.service_status.clear();
        self.filter_services(cx);
        if let Some(anchor) = anchor {
            // Match bus::services order so a vanished anchor falls back to its next neighbor.
            let row = self.filtered_services.partition_point(|&index| {
                let name = &self.services[index].0;
                (name.starts_with(':'), name.as_str()) < (anchor.starts_with(':'), anchor.as_str())
            });
            let row = row.min(self.filtered_services.len().saturating_sub(1));
            let inset = offset.y + SERVICE_ROW_HEIGHT * top;
            scroll.set_offset(point(offset.x, inset - SERVICE_ROW_HEIGHT * row));
        }
    }

    fn switch_bus(&mut self, bus: &str, cx: &mut Context<Self>) {
        if self.endpoint.bus == bus { return; }
        self.change_endpoint(self.endpoint.with_bus(bus), cx);
    }

    fn change_endpoint(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        self.connection_generation = self.connection_generation.wrapping_add(1);
        self.services_task = None;
        self.endpoint = endpoint;
        self.watch.update(cx, |watch, cx| watch.set_endpoint(&self.endpoint, cx));
        self.clear_browser(cx);
        self.service_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.service_status = "正在加载服务…".into();
        self.tree_status = "从左侧选择服务".into();
        self.refresh_services(cx);
        cx.notify();
    }

    fn clear_browser(&mut self, cx: &mut Context<Self>) {
        self.selection_generation = self.selection_generation.wrapping_add(1);
        self.load_tree = None;
        self.action_task = None;
        self.command_task = None;
        self.service = None;
        self.service_info = Value::Null;
        self.object = None;
        self.rendered_tree.clear();
        self.denied_root = false;
        self.tree_auth_error.clear();
        self.services.clear();
        self.filtered_services.clear();
        self.reveal_service = false;
        self.demo = None;
        self.tree.update(cx, |tree, cx| { tree.set_items(Vec::new(), cx); tree.set_selected_index(None, cx); });
        self.detail.update(cx, |detail, cx| detail.clear(cx));
    }

    fn select_service(&mut self, service: SharedString, cx: &mut Context<Self>) {
        self.action_task = None;
        self.command_task = None;
        self.selection_generation = self.selection_generation.wrapping_add(1);
        let generation = self.selection_generation;
        self.service = Some(service.clone());
        self.reveal_service = true;
        self.service_info = Value::Null;
        self.object = None;
        self.rendered_tree.clear();
        self.denied_root = false;
        self.tree_auth_error.clear();
        self.tree_status = "正在发现对象路径…".into();
        self.tree.update(cx, |state, cx| state.set_items(Vec::new(), cx));
        let endpoint = self.endpoint.clone();
        self.load_tree = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { bus::discover(&endpoint, &service) }).await;
            let _ = this.update(cx, |view, cx| {
                if view.selection_generation != generation { return; }
                match result {
                    Ok((info, root)) => {
                        view.tree_status = if root.is_none() {
                            info["error"].as_str().unwrap_or("此服务没有可展示的对象").into()
                        } else { String::new() };
                        view.service_info = info;
                        view.object = root;
                        view.rebuild_tree(None, cx);
                        if let Some((method, _)) = &view.demo {
                            let name = if method.is_empty() { "NameHasOwner" } else { method.as_str() };
                            if let Some(id) = view.object.as_ref().and_then(|root| root.matching_id(name)) {
                                view.reveal(&id, true, cx);
                            }
                        }
                    }
                    Err(error) => {
                        view.denied_root = crate::authorization::applicable(&view.endpoint, &error);
                        view.tree_status = error;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn authorize_path(&mut self, path: String, cx: &mut Context<Self>) {
        if self.action_task.is_some() { return; }
        let denied = if path == "/" && self.object.is_none() { self.denied_root }
            else { self.object.as_ref().and_then(|root| root.find(&path))
                .and_then(|node| node.introspection_error.as_deref())
                .is_some_and(|error| crate::authorization::applicable(&self.endpoint, error)) };
        if !denied || self.endpoint.remote.is_some() || self.endpoint.bus != "system" { return; }
        let Some(service) = self.service.clone() else { return };
        let endpoint = self.endpoint.clone();
        let generation = self.selection_generation;
        self.tree_auth_error.clear();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let requested = path.clone();
            let result = cx.background_spawn(async move { bus::discover_authorized_path(&endpoint, &service, &requested) }).await;
            let _ = this.update(cx, |view, cx| {
                if view.selection_generation != generation { return; }
                view.action_task = None;
                match result {
                    Ok(root) => {
                        if let Some(tree) = &mut view.object { tree.replace_path(&path, root); }
                        else { view.object = Some(root); }
                        view.denied_root = false;
                        view.tree_status.clear();
                        view.rebuild_tree(None, cx);
                        view.reveal(&path.into(), false, cx);
                    }
                    Err(error) => view.tree_auth_error = error,
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn start_service(&mut self, cx: &mut Context<Self>) {
        if self.action_task.is_some() { return; }
        let Some(dest) = self.service.clone() else { return };
        self.start_service_request(dest, false, cx);
    }

    fn start_service_request(&mut self, dest: SharedString, authorized: bool, cx: &mut Context<Self>) {
        if self.action_task.is_some() { return; }
        if authorized && !crate::authorization::applicable(&self.endpoint, &self.tree_status) { return; }
        let endpoint = self.endpoint.clone();
        let generation = self.selection_generation;
        if !authorized { self.tree_status = "正在启动服务…".into(); }
        self.tree_auth_error.clear();
        self.action_task = Some(cx.spawn(async move |this, cx| {
            let name = dest.clone();
            let result = cx.background_spawn(async move {
                if authorized {
                    crate::authorization::call(bus::DAEMON, bus::DAEMON_PATH, bus::DAEMON, "StartServiceByName", "su",
                        &serde_json::json!([{"text": name.as_str()}, {"text": "0"}]))
                } else { bus::start_service(&endpoint, &name) }
            }).await;
            let _ = this.update(cx, |view, cx| {
                if view.selection_generation != generation { return; }
                match result {
                    Ok(_) => { view.select_service(dest, cx); view.refresh_services(cx); }
                    Err(error) => {
                        if authorized { view.tree_auth_error = error; } else { view.tree_status = error; }
                        view.action_task = None;
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    fn rebuild_tree(&mut self, expanded: Option<bool>, cx: &mut Context<Self>) {
        let selection = self.tree.read(cx).selected_entry().map(|entry| entry.item().id.clone());
        let query = self.tree_filter.read(cx).value().to_ascii_lowercase();
        let items = self.object.as_ref().map(|root| root.trees(query.trim(), self.compact, expanded))
            .unwrap_or_default();
        self.rendered_tree = items;
        self.tree.update(cx, |tree, cx| {
            tree.set_items(self.rendered_tree.clone(), cx);
            if let Some(id) = selection { tree.set_selected_index(tree.index_of(&id), cx); }
        });
        cx.notify();
    }

    fn reveal(&mut self, id: &SharedString, selected: bool, cx: &mut Context<Self>) {
        self.tree.update(cx, |tree, cx| {
            tree.reveal_item(id, ScrollStrategy::Top, cx);
            if selected { tree.set_selected_index(tree.index_of(id), cx); }
        });
    }

    fn toggle_tree_entry(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        self.tree.update(cx, |tree, cx| {
            let Some(item) = tree.index_of(id).and_then(|index| tree.entry(index)).map(|entry| entry.item()) else { return };
            if item.children.is_empty() { return; }
            let _item = item.clone().expanded(!item.is_expanded());
            tree.set_items(self.rendered_tree.clone(), cx);
            tree.set_selected_index(tree.index_of(id), cx);
        });
    }

    fn locate(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.object.as_ref().and_then(|root| root.default_id(self.service.as_deref().unwrap_or(""))) {
            self.reveal(&id, false, cx);
        }
    }

    fn selected_node(&self, cx: &App) -> Option<bus::Node> {
        let id = &self.tree.read(cx).selected_entry()?.item().id;
        self.object.as_ref()?.find(id.as_str()).cloned()
    }

    fn sync_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let node = self.selected_node(cx);
        let dest = self.service.as_deref().unwrap_or("");
        let run_demo = if node.as_ref().is_some_and(|node| matches!(node.kind.as_str(), "method" | "property")) {
            self.demo.take().map(|(_, seed)| seed)
        } else { None };
        self.detail.update(cx, |detail, cx| {
            detail.select(&self.endpoint, dest, node, window, cx);
            if let Some(seed) = run_demo { detail.demo(&seed, window, cx); }
        });
        cx.notify();
    }

    fn node_filter(&self, node: &bus::Node, window: &mut Window, cx: &mut Context<Self>) {
        let query = node.filter();
        self.watch.update(cx, |watch, cx| watch.append_filter(&query, window, cx));
    }

    fn filter_services(&mut self, cx: &mut Context<Self>) {
        let query = self.service_filter.read(cx).value().to_ascii_lowercase();
        self.filtered_services.clear();
        self.filtered_services.extend(self.services.iter().enumerate().filter(|(_, (name, _))| {
            query.is_empty() || name.to_ascii_lowercase().contains(&query)
        }).map(|(index, _)| index));
        cx.notify();
    }

    fn service_pane(&self, palette: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.filtered_services.len();
        div().size_full().flex().flex_col().bg(rgb(palette.panel))
            .child(pane_header("服务", palette).child(count_label(count, palette)).child(div().flex_1())
                .child(Button::new("refresh-services").ghost().small().label("刷新")
                    .on_click(cx.listener(|view, _, _, cx| view.refresh_services(cx)))))
            .child(div().px_3().py_2().child(
                Input::new(&self.service_filter).id("service-filter").small().cleanable(true).aria_label("过滤服务")
                    .prefix(Icon::new(IconName::Search).small()),
            ))
            .when(!self.service_status.is_empty(), |pane| {
                pane.child(empty_message(self.service_status.clone(), palette))
            })
            .child(div().flex_1().min_h_0().overflow_hidden().px_2().child(if count == 0 {
                empty_message("没有匹配的服务", palette).into_any_element()
            } else {
                uniform_list("service-list", count, cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                    range.map(|row| view.service_row(view.filtered_services[row], palette, cx)).collect()
                })).track_scroll(&self.service_scroll).size_full().into_any_element()
            }))
    }

    fn service_row(&self, index: usize, palette: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (name, running) = &self.services[index];
        let selected = self.service.as_ref() == Some(name);
        let name = name.clone();
        div().id(ElementId::Name(name.clone())).test_support().role(Role::ListItem).aria_label(name.clone())
            .w_full().rounded_md().h(SERVICE_ROW_HEIGHT).px_2().flex().items_center().gap_2().cursor_pointer()
            .when(selected, |row| row.bg(rgb(palette.selection)))
            .hover(|row| row.bg(rgb(palette.hover)))
            .child(dot(if selected { palette.accent } else if *running { palette.live } else { palette.line }))
            .child(div().flex_1().min_w_0().truncate().text_size(px(11.)).font_family(cx.theme().mono_font_family.clone())
                .text_color(rgb(if selected { palette.accent } else if *running { palette.ink } else { palette.muted }))
                .child(name.clone()))
            .on_click(cx.listener({ let name = name.clone(); move |view, _, _, cx| view.select_service(name.clone(), cx) }))
            .context_menu({
                let view = cx.weak_entity();
                move |menu, _, _| {
                    let open = name.clone();
                    let filter = format!("svc:{name}");
                    let copy = name.clone();
                    let select = view.clone();
                    let watch = view.clone();
                    menu.item(PopupMenuItem::new("打开服务").on_click(move |_, _, cx| {
                        let _ = select.update(cx, |view, cx| view.select_service(open.clone(), cx));
                    })).item(PopupMenuItem::new("加入过滤条件").on_click(move |_, window, cx| {
                        let _ = watch.update(cx, |view, cx| view.watch.update(cx, |watch, cx| watch.append_filter(&filter, window, cx)));
                    })).item(copy_menu("复制服务名", copy))
                }
            })
    }

    fn copy_busctl(&mut self, node: bus::Node, action: BusctlAction, window: &mut Window, cx: &mut Context<Self>) {
        self.command_task = None;
        let Some(dest) = self.service.clone() else { return };
        if matches!(action, BusctlAction::Write) && node.readable() {
            if !node.writable() { return; }
            let endpoint = self.endpoint.clone();
            let generation = self.selection_generation;
            let handle = window.window_handle();
            feedback::notice("正在读取属性当前值…", window, cx);
            self.command_task = Some(cx.spawn(async move |this, cx| {
                let result = cx.background_spawn(async move {
                    let value = sondecore::native::Inspector::connect(&endpoint)?
                        .read_property(&dest, &node.path, &node.interface, &node.name)?;
                    busctl::property_write(&endpoint, &dest, &node, &value)
                }).await;
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if view.selection_generation != generation { return; }
                        view.command_task = None;
                        match result {
                            Ok(command) => feedback::copy(command, window, cx),
                            Err(error) => feedback::notice(format!("未复制写入命令：{error}"), window, cx),
                        }
                    });
                });
            }));
            return;
        }

        let result = match action {
            BusctlAction::Read => busctl::property_read(&self.endpoint, &dest, &node),
            BusctlAction::Monitor => busctl::signal_monitor(&self.endpoint, &dest, &node),
            BusctlAction::Call | BusctlAction::Write => {
                self.detail.update(cx, |detail, cx| detail.arguments_for(&node, cx)).and_then(|args| {
                    if matches!(action, BusctlAction::Call) {
                        busctl::method_call(&self.endpoint, &dest, &node, args.as_ref())
                    } else {
                        let args = args.ok_or("仅写属性无法读取当前值，请先选中并填写新值")?;
                        busctl::property_write(&self.endpoint, &dest, &node, args.get(0).ok_or("缺少新值")?)
                    }
                })
            }
        };
        match result {
            Ok(command) => {
                feedback::copy(command, window, cx);
                if matches!(action, BusctlAction::Write) { feedback::notice("已复制写入命令：使用当前编辑值", window, cx); }
            }
            Err(error) => feedback::notice(error, window, cx),
        }
    }

    fn browse_panes(&self, palette: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let view = cx.weak_entity();
        let read = view.clone();
        let menu = view.clone();
        let can_start = self.service_info["activatable"].as_bool() == Some(true)
            && self.service_info["owner"].is_null();
        let can_authorize_start = can_start && crate::authorization::applicable(&self.endpoint, &self.tree_status);
        h_resizable("browse")
            .child(resizable_panel().size(px(284.)).size_range(px(170.)..Pixels::MAX).fixed()
                .child(self.service_pane(palette, cx)))
            .child(resizable_panel().size_range(px(190.)..Pixels::MAX).child(
                div().size_full().flex().flex_col().bg(rgb(palette.canvas))
                    .child(pane_header("对象树", palette)
                        .child(div().flex_1().min_w_0().when_some(self.service.clone(), |bar, service| {
                            bar.truncate().text_size(px(11.)).font_family(mono.clone())
                                .text_color(rgb(palette.muted)).child(service)
                        }))
                        .child(div().w(px(130.)).child(Input::new(&self.tree_filter).small().aria_label("过滤对象树")))
                        .child(Button::new("compact").ghost().small().label(if self.compact { "取消精简" } else { "精简" })
                            .on_click(cx.listener(|view, _, _, cx| { view.compact = !view.compact; view.rebuild_tree(None, cx); })))
                        .child(Button::new("tree-menu").ghost().small().label("⋯")
                            .dropdown_menu(move |popup, _, _| {
                                let action = |label, f: fn(&mut Sonde, &mut Context<Sonde>)| {
                                    let view = menu.clone();
                                    PopupMenuItem::new(label).on_click(move |_, _, cx| { let _ = view.update(cx, f); })
                                };
                                popup.item(action("查看服务详情", |view, cx| view.tree.update(cx, |tree, cx| tree.set_selected_index(None,cx))))
                                    .item(action("定位到本服务的对象", Sonde::locate))
                                    .item(action("全部展开", |view, cx| view.rebuild_tree(Some(true), cx)))
                                    .item(action("全部折叠", |view, cx| view.rebuild_tree(Some(false), cx)))
                                    .item(action("重新内省", |view, cx| { if let Some(name) = view.service.clone() { view.select_service(name, cx); } }))
                            })))
                    .when(!self.tree_auth_error.is_empty(), |pane| pane.child(empty_message(self.tree_auth_error.clone(), palette)))
                    .child(div().flex_1().min_h_0().overflow_hidden().px_2().pt_1().child(
                        if self.tree_status.is_empty() && self.rendered_tree.is_empty() {
                            empty_message("没有匹配的对象或接口", palette).into_any_element()
                        } else if self.tree_status.is_empty() {
                            tree(&self.tree, move |index, entry, selected, _, _| {
                                let item = entry.item();
                                let (_, kind) = node_parts(&item.id);
                                let (name, signature) = item.label.split_once("  ").unwrap_or((&item.label, ""));
                                let (signature, access) = if kind == "property" {
                                    signature.strip_suffix(']').and_then(|sig| sig.rsplit_once(" ["))
                                        .map_or((signature, None), |(sig, access)| (sig, Some(access)))
                                } else { (signature, None) };
                                ListItem::new(index).accessibility_label(item.label.clone())
                                    .rounded_md().h(px(25.)).py_0().pl(px(7. + 15. * entry.depth() as f32))
                                    .child(div().flex().items_center().min_w_0().gap_2()
                                        .child(div().id(("disclosure", index)).w(px(13.)).flex_shrink_0().text_color(rgb(palette.muted))
                                            .when(entry.is_folder(), |slot| {
                                                let view = read.clone();
                                                let id = item.id.clone();
                                                slot.child(Icon::new(if entry.is_expanded() { IconName::ChevronDown }
                                                    else { IconName::ChevronRight }).small())
                                                    .on_click(move |_, window, cx| {
                                                        cx.stop_propagation();
                                                        let _ = view.update(cx, |view, cx| {
                                                            view.tree.update(cx, |tree, cx| tree.focus(window, cx));
                                                            view.toggle_tree_entry(&id, cx);
                                                        });
                                                    })
                                            }))
                                        .child(tag(kind, palette))
                                        .child(div().truncate().font_family(mono.clone()).text_size(px(12.))
                                            .text_color(rgb(if selected { palette.accent } else { palette.ink }))
                                            .child(name.to_owned()))
                                        .when(!signature.is_empty(), |row| row.child(
                                            div().truncate().text_size(px(11.)).font_family(mono.clone())
                                                .text_color(rgb(palette.muted)).child(signature.to_owned())
                                        ))
                                        .when_some(access, |row, access| row.child(access_badge(access, palette))))
                                    .on_click({
                                        let view = read.clone();
                                        let id = item.id.clone();
                                        let property = kind == "property";
                                        move |event, window, cx| {
                                            cx.stop_propagation();
                                            let _ = view.update(cx, |view, cx| {
                                                view.tree.update(cx, |tree, cx| {
                                                    tree.focus(window, cx);
                                                    tree.set_selected_index(tree.index_of(&id), cx);
                                                });
                                                if event.click_count() == 2 {
                                                    if property { view.read_property(&id, window, cx); }
                                                    else { view.toggle_tree_entry(&id, cx); }
                                                }
                                            });
                                        }
                                    })
                            }).context_menu(move |_, entry, menu, _, cx| {
                                let id = entry.item().id.clone();
                                let node = view.upgrade().and_then(|view| view.read(cx).object.as_ref()?.find(id.as_str()).cloned());
                                let Some(node) = node else { return menu };
                                let menu = if node.introspection_error.as_deref().is_some_and(|error|
                                    view.upgrade().is_some_and(|view| crate::authorization::applicable(&view.read(cx).endpoint, error))) {
                                    let view = view.clone();
                                    let path = node.path.clone();
                                    menu.item(PopupMenuItem::new("授权后查看此对象").on_click(move |_, _, cx| {
                                        let _ = view.update(cx, |view, cx| view.authorize_path(path.clone(), cx));
                                    }))
                                } else { menu };
                                let menu = menu.item(copy_menu("复制名称", node.name.clone()))
                                    .item(copy_menu("复制路径", node.path.clone()));
                                let menu = if !node.signature_label().is_empty() {
                                    menu.item(copy_menu("复制签名", node.signature_label()))
                                } else { menu };
                                let menu = if !node.interface.is_empty() && node.name != node.interface {
                                    menu.item(copy_menu("复制「接口.成员」", format!("{}.{}", node.interface, node.name)))
                                } else { menu };
                                let menu = if entry.is_folder() {
                                    let view = view.clone();
                                    let id = id.clone();
                                    menu.item(PopupMenuItem::new(if entry.is_expanded() { "折叠" } else { "展开" }).on_click(move |_, _, cx| {
                                        let _ = view.update(cx, |view, cx| view.toggle_tree_entry(&id, cx));
                                    }))
                                } else { menu };
                                let menu = if node.kind == "property" {
                                    let view = view.clone();
                                    menu.item(PopupMenuItem::new("读取该属性").disabled(!node.readable()).on_click(move |_, window, cx| {
                                        let _ = view.update(cx, |view, cx| view.read_property(&id, window, cx));
                                    }))
                                } else { menu };
                                let menu = match node.kind.as_str() {
                                    "property" => menu.separator()
                                        .item(busctl_menu("复制 busctl 读取命令", &node, BusctlAction::Read, view.clone()).disabled(!node.readable()))
                                        .item(busctl_menu(if node.readable() { "复制 busctl 写入命令（当前值）" } else { "复制 busctl 写入命令（编辑值）" },
                                            &node, BusctlAction::Write, view.clone()).disabled(!node.writable())),
                                    "method" => menu.separator().item(busctl_menu("复制 busctl 调用命令", &node, BusctlAction::Call, view.clone())),
                                    "signal" => menu.separator().item(busctl_menu("复制 busctl 监听命令", &node, BusctlAction::Monitor, view.clone())),
                                    _ => menu,
                                };
                                if node.filter().is_empty() { return menu; }
                                let view = view.clone();
                                menu.item(PopupMenuItem::new("加入过滤条件").on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |view, cx| view.node_filter(&node, window, cx));
                                }))
                            }).into_any_element()
                        } else {
                            div().child(empty_message(self.tree_status.clone(), palette))
                                .when(self.denied_root, |pane| pane.child(div().px_4().child(
                                    Button::new("authorize-introspection").small().label("授权后查看对象")
                                        .disabled(self.action_task.is_some())
                                        .on_click(cx.listener(|view, _, _, cx| view.authorize_path("/".into(), cx))),
                                )))
                                .when(can_authorize_start, |pane| pane.child(div().px_4().child(
                                    Button::new("authorize-start").small().label("授权后启动服务")
                                        .disabled(self.action_task.is_some())
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Some(dest) = view.service.clone() { view.start_service_request(dest, true, cx); }
                                        })),
                                )))
                                .when(!can_authorize_start && can_start, |pane| pane.child(div().px_4().child(
                                    Button::new("start-service").primary().small().label("启动服务")
                                        .disabled(self.action_task.is_some())
                                        .on_click(cx.listener(|view, _, _, cx| view.start_service(cx))),
                                ))).into_any_element()
                        },
                    )),
            ))
            .child(resizable_panel().size(px(312.)).size_range(px(190.)..Pixels::MAX).fixed()
                .child(self.detail_pane(palette, cx)))
    }

    fn read_property(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal(id, true, cx);
        self.sync_detail(window, cx);
        self.detail.update(cx, |detail, cx| detail.read(cx));
    }

    fn detail_pane(&self, palette: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected_node(cx);
        div().size_full().flex().flex_col().bg(rgb(palette.panel))
            .child(pane_header(if selected.is_some() { "节点详情" } else { "服务详情" }, palette)
                .child(div().flex_1())
                .when_some(selected.filter(|node| node.kind != "arg"), |bar, node| {
                    bar.child(Button::new("filter-node").ghost().small().label("＋ 过滤")
                        .on_click(cx.listener(move |view, _, window, cx| view.node_filter(&node, window, cx))))
                }))
            .child(if self.tree.read(cx).selected_entry().is_some() {
                self.detail.clone().into_any_element()
            } else if let Some(service) = &self.service {
                let fields = [
                    ("唯一名称", "owner"), ("总线地址", "address"), ("可按需启动", "activatable"),
                    ("进程名", "process"), ("PID", "pid"), ("UID", "uid"),
                    ("可执行文件", "executable"), ("命令行", "command"),
                ];
                div().id("service-info").min_h_0().flex_1().overflow_y_scroll().p_4().flex().flex_col().gap_3()
                    .child(div().font_semibold().child(service.clone()))
                    .children(fields.into_iter().filter_map(|(label, key)| {
                        let value = &self.service_info[key];
                        if value.is_null() { return None; }
                        let value = value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string());
                        Some(info_field(label, value, palette))
                    }))
                    .children([("连接统计", "statistics"), ("匹配规则", "matchRules")].into_iter().filter_map(|(label, key)| {
                        let value = &self.service_info[key];
                        (!value.is_null()).then(|| info_field(label, serde_json::to_string_pretty(value).unwrap_or_default(), palette))
                    })).into_any_element()
            } else {
                empty_message("选择左侧服务查看连接信息，或选择对象树中的节点。", palette).into_any_element()
            })
    }

    fn set_theme(&mut self, mode: Option<gpui_kit::component::ThemeMode>, window: &mut Window, cx: &mut Context<Self>) {
        self.theme = mode;
        gpui_kit::component::Theme::change(mode.unwrap_or_else(|| window.appearance().into()), Some(window), cx);
        feedback::style(cx);
        cx.notify();
    }

    fn title_bar(&self, palette: Palette, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bus_offset = transition("bus-highlight", if self.endpoint.bus == "system" { px(76.) } else { px(0.) },
            Transition::new(Duration::from_millis(150)), window, cx);
        let theme_width = px(34.);
        let theme_offset = transition("theme-highlight", match self.theme {
            Some(ThemeMode::Light) => px(0.), Some(ThemeMode::Dark) => theme_width, None => theme_width * 2.,
        }, Transition::new(Duration::from_millis(150)), window, cx);
        let about = self.about.clone();
        let update_available = about.read(cx).has_update();
        TitleBar::new().h(px(49.)).pl_4().bg(rgb(palette.canvas)).border_color(rgb(palette.line))
            .child(div().flex().flex_1().min_w_0().h_full().items_center().gap_3().pr_2()
                .child(img(crate::app_icon(cx).clone()).size(px(27.)).flex_shrink_0())
                .child(div().font_semibold().text_size(px(19.)).text_color(rgb(palette.ink)).child("Sonde"))
                .child(div().flex_1())
                .child(Button::new("remote-connect").small().label(self.endpoint.label())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.remote_form.update(cx, |form, cx| form.open(view.endpoint.remote.clone(), window, cx));
                    })))
                .when_some(self.endpoint.remote.clone(), |bar, session| {
                    bar.child(div().text_xs().text_color(rgb(if session.is_connected() { palette.live } else { palette.muted }))
                        .child(if session.is_connected() { "已连接" } else { "已断开" }))
                        .child(Button::new("remote-disconnect").ghost().small().label("断开")
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(session) = &view.endpoint.remote { session.disconnect(); }
                                view.remote_form.update(cx, |form, cx| form.close(window, cx));
                                view.change_endpoint(Endpoint::local(&view.endpoint.bus), cx);
                            })))
                })
                .child(toolbar_switch(palette, px(76.), bus_offset).children(
                    [("bus-session", "session", "会话总线"), ("bus-system", "system", "系统总线")].into_iter().map(|(id, bus, label)| {
                        switch_button(id, self.endpoint.bus == bus, px(76.), palette, cx).label(label)
                            .on_click(cx.listener(move |view, _, _, cx| view.switch_bus(bus, cx)))
                    }),
                ))
                .child(toolbar_switch(palette, theme_width, theme_offset).children(
                    [
                        ("theme-light", Some(ThemeMode::Light), "浅色", gpui_kit::assets::IconName::Sun),
                        ("theme-dark", Some(ThemeMode::Dark), "深色", gpui_kit::assets::IconName::Moon),
                        ("theme-system", None, "跟随系统", gpui_kit::assets::IconName::Palette),
                    ].into_iter().map(|(id, mode, label, icon)| {
                        let color = rgb(if self.theme == mode { palette.accent } else { palette.ink });
                        switch_button(id, self.theme == mode, theme_width, palette, cx)
                            .icon(Icon::new(icon).text_color(color)).accessibility_label(label).tooltip(label)
                            .on_click(cx.listener(move |view, _, window, cx| view.set_theme(mode, window, cx)))
                    }),
                ))
                .child(div().ml_3().pl_3().flex_shrink_0().border_l_1().border_color(rgb(palette.line)).child(
                    div().relative().child(Button::new("app-menu").ghost().small().icon(gpui_kit::assets::IconName::Settings)
                        .accessibility_label(if update_available { "设置，有新版本" } else { "设置" })
                        .tooltip(if update_available { "设置 · 有新版本" } else { "设置、帮助与关于" })
                        .dropdown_menu(move |menu, _, cx| {
                            use gpui_kit::component::WindowExt as _;

                            let about_item = if about.read(cx).has_update() {
                                PopupMenuItem::element(|_, _| div().flex().items_center().gap_2()
                                    .child("关于 Sonde").child(dot(UPDATE_RED)))
                                    .accessibility_label("关于 Sonde，有新版本")
                            } else {
                                PopupMenuItem::new("关于 Sonde")
                            };
                            let about = about.clone();
                            menu.item(PopupMenuItem::new("帮助").on_click(|_, window, cx| window.open_dialog(cx, |dialog, _, _| {
                                dialog.title("Sonde 帮助").child("选择服务，展开对象和接口。可以在右侧发送方法调用或读写属性；底部消息过滤支持 type、iface、member、path、sig、sender、dest、svc、prop 字段。")
                            })))
                            .separator()
                            .item(about_item.on_click(move |_, window, cx| About::open(about.clone(), window, cx)))
                            .item(PopupMenuItem::new("退出").on_click(|_, window, _| window.remove_window()))
                        }))
                        .when(update_available, |trigger| trigger.child(dot(UPDATE_RED).absolute().top(px(2.)).right(px(3.)))),
                )))
    }
}

fn toolbar_switch(palette: Palette, width: Pixels, offset: Pixels) -> Div {
    let inset = px(2.);
    div().relative().flex_shrink_0().rounded_lg().border_1().border_color(rgb(palette.line)).bg(rgb(palette.panel)).p(inset)
        .child(div().absolute().left(offset + inset).top(inset).w(width).h(px(24.)).rounded_md()
            .bg(rgb(palette.hover)))
        .flex().items_center()
}
fn switch_button(id: &'static str, selected: bool, width: Pixels, palette: Palette, cx: &App) -> Button {
    let foreground = rgb(if selected { palette.accent } else { palette.ink });
    Button::new(id).custom(ButtonCustomVariant::new(cx).foreground(foreground.into()).active(cx.theme().button_active))
        .small().w(width).h(px(24.))
}

impl Render for Sonde {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.reveal_service) && let Some(selected) = &self.service
            && let Some(index) = self.filtered_services.iter().position(|index| &self.services[*index].0 == selected) {
            self.service_scroll.scroll_to_item(index, ScrollStrategy::Top);
        }
        let palette = Palette::new(cx.theme().is_dark());
        let radii = gpui_kit::component::window_corner_radii(window, cx);
        div().relative().size_full().flex().flex_col().bg(rgb(palette.canvas)).text_color(rgb(palette.ink))
            .rounded_tl(radii.top_left).rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left).rounded_br(radii.bottom_right)
            .child(self.title_bar(palette, window, cx))
            .child(div().flex_1().min_h_0().overflow_hidden().child(
                v_resizable("main").with_state(&self.main_layout)
                    .child(resizable_panel().size_range(px(150.)..Pixels::MAX).child(self.browse_panes(palette, cx)))
                    .child(resizable_panel().size(if self.watch.read(cx).expanded() { px(278.) } else { px(44.) }).size_range(px(44.)..Pixels::MAX).fixed()
                        .child(self.watch.clone())),
            ))
    }
}

impl Drop for Sonde {
    fn drop(&mut self) {
        if let Some(session) = &self.endpoint.remote { session.disconnect(); }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub(crate) canvas: u32,
    pub(crate) panel: u32,
    pub(crate) ink: u32,
    pub(crate) muted: u32,
    pub(crate) line: u32,
    pub(crate) accent: u32,
    pub(crate) selection: u32,
    pub(crate) hover: u32,
    pub(crate) live: u32,
    pub(crate) dark: bool,
}

impl Palette {
    pub(crate) fn new(dark: bool) -> Self {
        if dark {
            Self { canvas: 0x202632, panel: 0x181e29, ink: 0xe3e9f3, muted: 0xaab7cc,
                line: 0x364156, accent: 0xb5cefb, selection: 0x2c3e5d, hover: 0x3c5071, live: 0x70c7a9, dark }
        } else {
            Self { canvas: 0xffffff, panel: 0xf4f7fb, ink: 0x162438, muted: 0x51647c,
                line: 0xdbe4ef, accent: 0x214f9a, selection: 0xdceaff, hover: 0xc8daf4, live: 0x20755d, dark }
        }
    }
}

pub(crate) fn pane_header(label: &'static str, palette: Palette) -> Div {
    div().flex().items_center().gap_3().px_3().h(px(39.)).flex_shrink_0()
        .bg(rgb(palette.panel)).border_b_1().border_color(rgb(palette.line))
        .child(div().flex_shrink_0().font_semibold().text_size(px(13.)).child(label))
}

pub(crate) fn empty_message(label: impl Into<SharedString>, palette: Palette) -> Div {
    div().p_4().text_size(px(12.)).text_color(rgb(palette.muted)).child(label.into())
}

fn count_label(count: usize, palette: Palette) -> Div {
    div().rounded_md().px_2().bg(rgb(palette.selection)).text_color(rgb(palette.accent))
        .text_size(px(10.)).line_height(px(18.)).child(count.to_string())
}

pub(crate) fn dot(color: u32) -> Div {
    div().size(px(6.)).rounded_full().flex_shrink_0().bg(rgb(color))
}

fn node_parts(id: &str) -> ([&str; 4], &str) {
    let mut segments = id.split('|');
    let parts = std::array::from_fn(|_| segments.next().unwrap_or(""));
    let kind = match parts {
        [_, "", _, _] => "path",
        [_, _, "", _] => "interface",
        [_, _, kind, _] => kind,
    };
    (parts, kind)
}

pub(crate) fn tag(kind: &str, palette: Palette) -> Div {
    let (label, foreground, background) = match kind {
        "method" | "method_call" => (if kind == "method" { "METHOD" } else { "CALL" }, 0x2456a0, 0xe6efff),
        "signal" => ("SIGNAL", 0x0c6c62, 0xdef3ed),
        "method_return" => ("RETURN", 0x654397, 0xefe7fb),
        "interface" => ("IFACE", 0x654397, 0xefe7fb),
        "property" => ("PROP", 0x805317, 0xfaeed9),
        "error" => ("ERROR", 0x922a43, 0xfce7ed),
        "path" => ("PATH", 0x40597b, 0xe9eef5),
        "arg" => ("ARG", 0x40597b, 0xe9eef5),
        _ => ("—", 0x40597b, 0xe9eef5),
    };
    let (foreground, background) = if palette.dark { (background, foreground) } else { (foreground, background) };
    div().w(px(56.)).rounded(px(3.)).text_center().flex_shrink_0()
        .text_size(px(9.)).font_semibold().line_height(px(16.))
        .text_color(rgb(foreground)).bg(rgb(background)).child(label)
}

pub(crate) fn access_badge(access: &str, palette: Palette) -> Div {
    let (ink, fill) = match access {
        "rw" => (0x0c6c62, 0xdef3ed),
        "wo" => (0x805317, 0xfaeed9),
        _ => (0x40597b, 0xe9eef5),
    };
    let (ink, fill) = if palette.dark { (fill, ink) } else { (ink, fill) };
    div().flex_shrink_0().px_1p5().rounded(px(4.)).font_semibold().text_size(px(10.))
        .line_height(px(16.)).text_color(rgb(ink)).bg(rgb(fill)).child(access.to_owned())
}

fn info_field(label: &'static str, value: String, palette: Palette) -> Div {
    let copy = value.clone();
    div().p_2().rounded_md().bg(rgb(palette.canvas)).border_1().border_color(rgb(palette.line))
        .child(div().flex().items_center().justify_between().text_xs().text_color(rgb(palette.muted)).child(label)
            .child(Button::new(label).ghost().small().label("复制").on_click(move |_, window, cx| {
                feedback::copy(copy.clone(), window, cx);
            })))
        .child(div().text_sm().child(value))
}

fn copy_menu(label: &'static str, value: impl Into<SharedString>) -> PopupMenuItem {
    let value = value.into();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        feedback::copy(value.to_string(), window, cx);
    })
}

#[derive(Clone, Copy)]
enum BusctlAction { Read, Write, Call, Monitor }

fn busctl_menu(label: &'static str, node: &bus::Node, action: BusctlAction, view: WeakEntity<Sonde>) -> PopupMenuItem {
    let node = node.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = view.update(cx, |view, cx| view.copy_busctl(node.clone(), action, window, cx));
    })
}

#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "remote_tests.rs"]
mod remote_tests;
