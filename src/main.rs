mod about;
mod authorization;
mod bus;
mod busctl;
mod detail;
mod remote;
mod remote_authorization;
mod feedback;
mod view;
mod watch;

use gpui_kit::{component::{Theme, ThemeMode, TitleBar}, *};
use serde_json::{Value, json};
use sondecore::native::{Inspector, type_tree};
use sondecore::remote::Endpoint;
use std::sync::{Arc, OnceLock};

fn app_icon(cx: &App) -> &'static Arc<RenderImage> {
    static ICON: OnceLock<Arc<RenderImage>> = OnceLock::new();
    ICON.get_or_init(|| {
        let renderer = cx.svg_renderer();
        let svg = renderer.parse_svg(include_bytes!("../data/sonde.svg")).expect("invalid Sonde icon");
        renderer.render_parsed(&svg, SvgSize::ExactSize(size(DevicePixels(128), DevicePixels(128))))
            .expect("cannot rasterize Sonde icon")
    })
}

#[cfg(target_os = "linux")]
fn x11_icon(cx: &App) -> Arc<image::RgbaImage> {
    let icon = app_icon(cx);
    let dimensions = icon.size(0);
    let mut rgba = icon.as_bytes(0).expect("missing Sonde icon frame").to_vec();
    // GPUI stores straight-alpha BGRA; WindowOptions::icon expects RGBA.
    for pixel in rgba.chunks_exact_mut(4) { pixel.swap(0, 2); }
    Arc::new(image::RgbaImage::from_raw(dimensions.width.0 as u32, dimensions.height.0 as u32, rgba)
        .expect("invalid Sonde icon dimensions"))
}

struct Options {
    bus: String,
    service: Option<String>,
    theme: Option<ThemeMode>,
    demo: bool,
    demo_method: String,
    demo_seed: String,
    filter: Option<String>,
    force_tab: Option<String>,
    expand_json: bool,
    size: (f32, f32),
    screenshot: Option<String>,
    screenshot_delay: u64,
    dump_tree: bool,
    call: Option<String>,
    call_dest: String,
    call_path: String,
    call_sig: String,
    call_args: String,
    gpu_info: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            bus: "session".into(), service: None, theme: None, demo: false,
            demo_method: String::new(), demo_seed: bus::DAEMON.into(), filter: None,
            force_tab: None, expand_json: false, size: (1180., 780.), dump_tree: false,
            screenshot: None, screenshot_delay: 1800,
            call: None, call_dest: String::new(), call_path: String::new(),
            call_sig: String::new(), call_args: "[]".into(), gpu_info: false,
        }
    }
}

fn parse() -> Result<Option<Options>, String> {
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let (key, inline) = arg.split_once('=').map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        let mut value = || inline.map(str::to_owned).or_else(|| args.next()).ok_or_else(|| format!("{key} 缺少参数"));
        match key {
            "--help" | "-h" => {
                println!("Sonde — D-Bus 观察台\n  --bus session|system --service NAME --light|--dark --size WxH\n  --filter QUERY --demo --demo-method NAME --demo-seed VALUE\n  --force-tab image|table|json|text --expand-json --dump-tree --gpu-info\n  --screenshot PNG --screenshot-delay MS\n  --call IFACE.MEMBER --call-dest NAME --call-path PATH --call-sig SIG --call-args JSON");
                return Ok(None);
            }
            "--version" | "-v" => { println!("Sonde {}", env!("CARGO_PKG_VERSION")); return Ok(None); }
            "--bus" => { options.bus = value()?; if !matches!(options.bus.as_str(), "session" | "system") { return Err("总线必须为 session 或 system".into()); } }
            "--service" => options.service = Some(value()?),
            "--light" => options.theme = Some(ThemeMode::Light),
            "--dark" => options.theme = Some(ThemeMode::Dark),
            "--demo" => options.demo = true,
            "--demo-method" => options.demo_method = value()?,
            "--demo-seed" => options.demo_seed = value()?,
            "--filter" => options.filter = Some(value()?),
            "--force-tab" => options.force_tab = Some(value()?),
            "--expand-json" => options.expand_json = true,
            "--size" => {
                let size = value()?;
                options.size = size.split_once('x').and_then(|(w,h)| Some((w.parse::<u16>().ok()? as f32, h.parse::<u16>().ok()? as f32)))
                    .filter(|(w,h)| *w >= 620. && *h >= 400.).ok_or("窗口尺寸须为 WxH 且至少 620x400")?;
            }
            "--dump-tree" => options.dump_tree = true,
            "--screenshot" => options.screenshot = Some(value()?),
            "--screenshot-delay" => options.screenshot_delay = value()?.parse().map_err(|_| "截图延时须为毫秒整数")?,
            "--call" => options.call = Some(value()?),
            "--call-dest" => options.call_dest = value()?,
            "--call-path" => options.call_path = value()?,
            "--call-sig" => options.call_sig = value()?,
            "--call-args" => options.call_args = value()?,
            "--gpu-info" => options.gpu_info = true,
            _ => return Err(format!("未知选项 {key}")),
        }
    }
    Ok(Some(options))
}

fn cli_call(options: &Options, method: &str) -> Result<Value, String> {
    let (iface, member) = method.rsplit_once('.').ok_or("--call 需要 接口.成员")?;
    if options.call_dest.is_empty() || options.call_path.is_empty() { return Err("--call 需要 --call-dest 和 --call-path".into()); }
    let plain: Vec<Value> = serde_json::from_str(&options.call_args).map_err(|e| e.to_string())?;
    let mut args = type_tree(&options.call_sig)?;
    let nodes = args.as_array_mut().expect("type_tree returns an array");
    if nodes.len() != plain.len() { return Err(format!("签名需要 {} 个参数，输入了 {} 个", nodes.len(), plain.len())); }
    for (node, value) in nodes.iter_mut().zip(plain) {
        if value.get("kind").is_some() { *node = value; }
        else { node["text"] = json!(value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string())); }
    }
    Inspector::connect_for_user_call(&Endpoint::local(&options.bus))?.call(&options.call_dest, &options.call_path, iface, member, &options.call_sig, &args)
}

fn open_sonde(cx: &mut App, options: Options, window_options: WindowOptions)
    -> Result<(AnyWindowHandle, Entity<view::Sonde>), String>
{
    // Open the native surface while fonts load, then initialize Kit before constructing its Root.
    let mut content = None;
    let window = cx.open_window(window_options, |window, cx| {
        init(cx);
        feedback::init(cx);
        if let Some(theme) = options.theme { Theme::change(theme, Some(window), cx); }
        if options.gpu_info {
            match window.gpu_specs() {
                Some(gpu) => eprintln!("GPU: {}; driver: {}; software: {}", gpu.device_name, gpu.driver_name, gpu.is_software_emulated),
                None => eprintln!("GPU: renderer did not report an adapter"),
            }
        }
        let view = cx.new(|cx| view::Sonde::new(window, cx, options));
        content = Some(view.clone());
        cx.new(|cx| base::Root::new(view, window, cx))
    }).map_err(|error| error.to_string())?;
    Ok((window.into(), content.expect("window builder did not run")))
}

fn screenshot(options: Options, path: &str) -> Result<(), String> {
    use gpui_kit::test::TestWindowExt;
    use std::{sync::Arc, time::{Duration, Instant}};

    let mut app = HeadlessAppContext::with_platform(
        platform::current_platform(true).text_system(), Arc::new(assets::Assets), platform::current_headless_renderer,
    );
    let delay = Duration::from_millis(options.screenshot_delay);
    let bounds = Bounds { origin: Default::default(), size: size(px(options.size.0), px(options.size.1)) };
    let window = app.update(|cx| open_sonde(cx, options, WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        focus: false, show: false, ..TitleBar::window_options()
    }))?.0;
    let start = Instant::now();
    let mut elapsed = Duration::ZERO;
    loop {
        app.run_until_parked();
        app.update_window(window, |_, window, cx| window.render_frame(cx)).map_err(|e| e.to_string())?;
        let now = start.elapsed();
        if now >= delay { break; }
        app.advance_clock(now - elapsed);
        elapsed = now;
        std::thread::sleep(Duration::from_millis(15).min(delay - now));
    }
    app.capture_screenshot(window).map_err(|e| e.to_string())?.save(path).map_err(|e| e.to_string())?;
    eprintln!("截图已保存: {path}");
    Ok(())
}

fn run() -> Result<(), String> {
    match std::env::args().nth(1).as_deref() {
        Some(authorization::COMMAND) => return authorization::helper(),
        Some(authorization::MONITOR_COMMAND) => return authorization::monitor_helper(),
        _ => {}
    }
    if sondecore::remote::is_askpass() {
        return sondecore::remote::askpass();
    }
    let Some(options) = parse()? else { return Ok(()) };
    if let Some(method) = &options.call {
        let result = cli_call(&options, method).unwrap_or_else(|error| json!({"ok": false, "error": error}));
        println!("{}", serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
        return Ok(());
    }
    if options.dump_tree {
        let service = options.service.as_deref().unwrap_or(bus::DAEMON);
        let (info, root) = bus::discover(&Endpoint::local(&options.bus), service)?;
        let root = root.ok_or_else(|| info["error"].as_str().unwrap_or("此服务没有可展示的对象").to_owned())?;
        println!("focusId = {}", root.default_id(service).as_deref().unwrap_or(""));
        root.dump(0);
        return Ok(());
    }
    if let Some(path) = options.screenshot.clone() { return screenshot(options, &path); }
    application().with_assets(assets::Assets).run(move |cx| {
        cx.set_app_identity("sonde", "Sonde");
        let bounds = Bounds::centered(None, size(px(options.size.0), px(options.size.1)), cx);
        open_sonde(cx, options,
            WindowOptions {
                titlebar: Some(TitlebarOptions { title: Some("Sonde".into()), ..TitleBar::title_bar_options() }),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(620.), px(400.))),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("sonde".into()),
                #[cfg(target_os = "linux")]
                icon: (cx.compositor_name() == "X11").then(|| x11_icon(cx)),
                ..TitleBar::window_options()
            },
        ).expect("无法打开 Sonde 窗口");
    });
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => { eprintln!("{error}"); std::process::ExitCode::FAILURE }
    }
}
