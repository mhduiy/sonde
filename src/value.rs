use std::{cell::{Cell, RefCell}, collections::BTreeSet, hash::{DefaultHasher, Hash, Hasher}, path::PathBuf, rc::Rc};

use gpui_kit::{*, prelude::FluentBuilder as _, component::{ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _, button::{Button, ButtonVariants as _}, input::{Editor, EditorState, Textarea, TextareaState}, menu::{ContextMenuExt, PopupMenuItem}}};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab { Image, Table, Json, Raw }

impl Tab {
    pub const ALL: [Self; 4] = [Self::Image, Self::Table, Self::Json, Self::Raw];
    pub fn parse(name: &str) -> Option<Self> {
        match name { "image" => Some(Self::Image), "table" => Some(Self::Table), "json" => Some(Self::Json), "text" => Some(Self::Raw), _ => None }
    }
    pub const fn label(self) -> &'static str {
        match self { Self::Image => "图片", Self::Table => "表格", Self::Json => "JSON", Self::Raw => "原始值" }
    }
}

#[derive(Clone)]
pub struct Output {
    raw: SharedString,
    json: Option<SharedString>,
    image: Option<PathBuf>,
    table: Option<Rc<Table>>,
}

struct Table {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    widths: Rc<RefCell<Vec<f32>>>,
}

#[derive(Clone)]
struct ResizeColumn { index: usize, start_x: Rc<Cell<f32>>, start_width: f32 }
struct ResizePreview;

impl Render for ResizePreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement { Empty }
}

impl Output {
    pub fn new(mut args: Vec<Value>, local_files: bool) -> Self {
        let data = if args.len() == 1 { plain(&args.pop().unwrap()) } else { Value::Array(args.iter().map(plain).collect()) };
        let plain_raw = match &data { Value::String(s) => s.clone(), _ => serde_json::to_string_pretty(&data).unwrap_or_default() };
        let image = if local_files { data.as_str().and_then(image_path) } else { None };
        let structure = if let Some(s) = data.as_str() { serde_json::from_str::<Value>(s).ok().filter(|v| v.is_object() || v.is_array()) }
            else if data.is_object() || data.is_array() { Some(data) } else { None };
        let json = structure.as_ref().and_then(|v| serde_json::to_string_pretty(v).ok()).map(SharedString::from);
        let table = structure.as_ref().and_then(Table::new).map(Rc::new);
        Self { raw: plain_raw.into(), json, image, table }
    }

    pub fn available(&self, tab: Tab) -> bool {
        match tab { Tab::Image => self.image.is_some(), Tab::Table => self.table.is_some(), Tab::Json => self.json.is_some(), Tab::Raw => true }
    }

    pub fn preferred(&self, json_first: bool) -> Tab {
        if json_first && self.available(Tab::Json) { Tab::Json }
        else { Tab::ALL.into_iter().find(|tab| self.available(*tab)).unwrap_or(Tab::Raw) }
    }

    pub fn render(&self, tab: Tab, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let output = self.clone();
        let text = self.copy_text(tab);
        div().min_w_0().flex().flex_col().gap_2()
            .child(div().flex().items_center().justify_end().gap_1()
                .child(copy_button("copy-result", "复制", text))
                .child(Button::new("expand-result").ghost().small().label("放大").on_click(move |_, window, cx| {
                    let output = output.clone();
                    window.open_dialog(cx, move |dialog, window, cx| {
                        let width = (window.bounds().size.width - px(48.)).min(px(1320.));
                        let height = (window.bounds().size.height - px(130.)).max(px(180.));
                        dialog.title(tab.label()).centered().w(width).child(output.content(tab, height, "large-output", window, cx))
                    });
                })))
            .child(div().min_w_0().h(px(185.)).p_2().child(self.content(tab, px(169.), "output", window, cx)))
    }

    fn copy_text(&self, tab: Tab) -> SharedString {
        match tab {
            Tab::Json => self.json.clone().unwrap_or_else(|| self.raw.clone()),
            Tab::Table => self.table.as_ref().map(|table| table.tsv().into()).unwrap_or_else(|| self.raw.clone()),
            _ => self.raw.clone(),
        }
    }

    fn content(&self, tab: Tab, height: Pixels, key: &'static str, window: &mut Window, cx: &mut App) -> AnyElement {
        if tab == Tab::Image && let Some(path) = &self.image {
            let size = image::image_dimensions(path).ok().map(|(w,h)| format!("{w} × {h} px"));
            return div().min_w_0().child(img(path.as_path()).w_full().h(height - px(22.)).object_fit(ObjectFit::Contain))
                .when_some(size, |view, size| view.child(div().text_xs().text_color(cx.theme().muted_foreground).child(size)))
                .into_any_element();
        }
        if tab == Tab::Table && let Some(table) = &self.table {
            return table.render(key, height, cx).into_any_element();
        }
        let text = self.copy_text(tab);
        let mut hash = DefaultHasher::new();
        text.hash(&mut hash);
        let id = SharedString::from(format!("{key}/{tab:?}/{:x}", hash.finish()));
        if tab == Tab::Raw {
            let state = window.use_keyed_state(id, cx, |window, cx| {
                TextareaState::new(window, cx).default_value(text)
            });
            return Textarea::new(&state).readonly(true).h(height).aria_label(tab.label()).into_any_element();
        }
        let editor = window.use_keyed_state(id, cx, |window, cx| {
            EditorState::new(window, cx).language("json").line_number(true).default_value(text)
        });
        Editor::new(&editor).readonly(true).h(height).aria_label(tab.label()).into_any_element()
    }
}

impl Table {
    fn new(value: &Value) -> Option<Self> {
        let text = |item: &Value| item.as_str().map(str::to_owned).unwrap_or_else(|| item.to_string());
        if let Some(object) = value.as_object() && !object.is_empty() && object.values().all(|value| !value.is_object() && !value.is_array()) {
            let columns = vec!["键".into(), "值".into()];
            let rows: Vec<_> = object.iter().map(|(k, v)| vec![k.clone(), text(v)]).collect();
            return Some(Self::with_widths(columns, rows));
        }
        let rows = value.as_array()?;
        if rows.is_empty() || rows.iter().any(|row| !row.is_object()) { return None; }
        let columns: Vec<_> = rows.iter().flat_map(|row| row.as_object().unwrap().keys()).cloned().collect::<BTreeSet<_>>().into_iter().collect();
        if columns.is_empty() { return None; }
        let rows = rows.iter().map(|row| columns.iter().map(|col| row.get(col).map(&text).unwrap_or_default()).collect()).collect();
        Some(Self::with_widths(columns, rows))
    }

    fn with_widths(columns: Vec<String>, rows: Vec<Vec<String>>) -> Self {
        let widths = columns.iter().enumerate().map(|(index, name)| {
            let content = rows.iter().filter_map(|row| row.get(index)).map(String::len).max().unwrap_or(0);
            (name.len().max(content) as f32 * 7.5 + 32.).clamp(88., 320.)
        }).collect();
        Self { columns, rows, widths: Rc::new(RefCell::new(widths)) }
    }

    fn tsv(&self) -> String {
        std::iter::once(self.columns.join("\t")).chain(self.rows.iter().map(|row| row.join("\t"))).collect::<Vec<_>>().join("\n")
    }

    fn render(&self, key: &'static str, height: Pixels, cx: &App) -> impl IntoElement {
        let border = cx.theme().border;
        let row_back = cx.theme().secondary;
        let widths = self.widths.borrow().clone();
        let width = widths.iter().sum::<f32>();
        let mut head = div().flex().bg(row_back).font_semibold();
        for (index, name) in self.columns.iter().enumerate() {
            let width = widths[index];
            let drag = ResizeColumn { index, start_x: Rc::new(Cell::new(0.)), start_width: width };
            let cell = div().relative().flex_1().min_w(px(width)).h(px(27.))
                .child(table_cell(border).w_full().child(name.clone()))
                .child(gpui_kit::component::resizable::resize_handle(("table-column", index), Axis::Horizontal)
                    .inside(gpui_kit::component::resizable::HandleEdge::Trailing)
                    .on_drag(drag, |drag, _, window, cx| {
                        drag.start_x.set(window.mouse_position().x.as_f32());
                        cx.new(|_| ResizePreview)
                    }));
            head = head.child(cell);
        }
        let tsv = SharedString::from(self.tsv());
        let resize_widths = self.widths.clone();
        div().id(key).h(height).min_w_0().overflow_scroll().text_xs().border_1().border_color(border).rounded_md()
            .on_drag_move(move |event: &DragMoveEvent<ResizeColumn>, window, cx| {
                let drag = event.drag(cx).clone();
                if let Some(width) = resize_widths.borrow_mut().get_mut(drag.index) {
                    *width = (drag.start_width + event.event.position.x.as_f32() - drag.start_x.get()).max(48.);
                    window.refresh();
                }
            })
            .child(div().w_full().min_w(px(width)).child(head).children(self.rows.iter().enumerate().map(|(index, row)| {
                let row_copy = SharedString::from(row.join("\t"));
                div().id(("value-row", index)).flex().when(index % 2 == 1, |row| row.bg(row_back))
                    .children(row.iter().enumerate().map(|(column, text)| {
                        let cell = SharedString::from(text.clone());
                        let copy_row = row_copy.clone();
                        let all = tsv.clone();
                        let width = widths[column];
                        table_cell(border).flex_1().min_w(px(width)).id(("value-column", column)).context_menu(move |menu, _, _| {
                            menu.item(copy_item("复制单元格", cell.clone())).item(copy_item("复制行", copy_row.clone())).item(copy_item("复制整表", all.clone()))
                        }).when_some(image_path(text), |cell, path| cell.child(img(path).w(px(28.)).h(px(18.)).object_fit(ObjectFit::Contain)))
                            .child(gpui_kit::component::text::TextView::html("cell-text", escape_html(text)).selectable(true).text_xs())
                    }))
            })))
    }
}

fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            ch => escaped.push(ch),
        }
    }
    escaped
}

fn table_cell(border: Hsla) -> Div {
    div().flex().items_center().gap_1().w(px(155.)).h(px(27.)).px_2().min_w_0().overflow_hidden().border_r_1().border_b_1().border_color(border)
}

fn copy_button(id: &'static str, label: &'static str, text: SharedString) -> Button {
    Button::new(id).ghost().small().label(label).on_click(move |_, window, cx| crate::feedback::copy(text.to_string(), window, cx))
}

fn copy_item(label: &'static str, text: SharedString) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(move |_, window, cx| crate::feedback::copy(text.to_string(), window, cx))
}

fn image_path(value: &str) -> Option<PathBuf> {
    let raw = value.strip_prefix("file://").unwrap_or(value);
    if !raw.starts_with('/') { return None; }
    let path = if value.starts_with("file://") {
        let mut decoded = Vec::new();
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                decoded.push(u8::from_str_radix(std::str::from_utf8(bytes.get(i+1..i+3)?).ok()?, 16).ok()?);
                i += 3;
            } else { decoded.push(bytes[i]); i += 1; }
        }
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(decoded))
    } else { PathBuf::from(raw) };
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    (matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "svg" | "ico" | "tiff" | "tif") && path.is_file()).then_some(path)
}

pub fn plain(node: &Value) -> Value {
    let children = node["items"].as_array();
    let text = node["text"].as_str().unwrap_or("");
    match node["kind"].as_str().unwrap_or("") {
        "variant" => children.and_then(|items| items.first()).map(|item| plain(&item["node"])).unwrap_or(Value::Null),
        "array" | "struct" => Value::Array(children.into_iter().flatten().map(|item| plain(&item["node"])).collect()),
        "dict" => Value::Object(children.into_iter().flatten().map(|item| {
            let key = plain(&item["key"]);
            (key.as_str().map(str::to_owned).unwrap_or_else(|| key.to_string()), plain(&item["val"]))
        }).collect()),
        "bool" => Value::Bool(text == "true"),
        "u8" | "u16" | "u32" | "u64" | "i16" | "i32" | "i64" | "f64" => serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.into())),
        _ => Value::String(text.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Output, Tab};

    #[test]
    fn remote_image_paths_never_preview_local_files() {
        let path = std::env::temp_dir().join(format!("sonde-output-{}.png", std::process::id()));
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        let args = vec![serde_json::json!({"kind": "str", "text": path.to_str().unwrap()})];
        let local = Output::new(args.clone(), true);
        let remote = Output::new(args, false);
        drop(file);
        std::fs::remove_file(path).unwrap();
        assert!(local.available(Tab::Image));
        assert!(!remote.available(Tab::Image));
        assert!(remote.available(Tab::Raw));
    }
}
