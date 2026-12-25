use std::collections::{BTreeMap, HashSet};

use gpui_kit::{SharedString, component::tree::TreeItem};
use roxmltree::{Document, ParsingOptions};
use serde_json::{Value, json};
use sondecore::native::Inspector;
use sondecore::remote::Endpoint;

pub const DAEMON: &str = "org.freedesktop.DBus";
pub const DAEMON_PATH: &str = "/org/freedesktop/DBus";

pub fn services(endpoint: &Endpoint) -> Result<Vec<(SharedString, bool)>, String> {
    let mut services = Inspector::connect(endpoint)?.services()?.into_iter()
        .map(|(name, running)| (SharedString::from(name), running))
        .collect::<Vec<_>>();
    services.sort_by_key(|(name, _)| name.starts_with(':'));
    Ok(services)
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Node {
    pub path: String,
    pub interface: String,
    pub kind: String,
    pub name: String,
    pub input: Vec<(String, String)>,
    pub output: Vec<(String, String)>,
    pub signature: String,
    pub access: String,
    pub annotations: BTreeMap<String, String>,
    pub introspection_error: Option<String>,
}

impl Node {
    pub fn readable(&self) -> bool {
        self.kind == "property" && matches!(self.access.as_str(), "" | "read" | "readwrite")
    }

    pub fn writable(&self) -> bool {
        self.kind == "property" && matches!(self.access.as_str(), "write" | "readwrite")
    }

    pub fn access_label(&self) -> &'static str {
        match (self.readable(), self.writable()) {
            (true, true) => "rw",
            (true, false) => "ro",
            (false, true) => "wo",
            _ => "—",
        }
    }

    pub fn filter(&self) -> String {
        match self.kind.as_str() {
            "path" => format!("path:{}", self.path),
            "interface" => format!("iface:{}", self.interface),
            "method" | "signal" => format!("iface:{} member:{}", self.interface, self.name),
            "property" => format!("type:signal prop:{}", self.name),
            _ => String::new(),
        }
    }

    pub fn signature_label(&self) -> String {
        let args = |args: &[(String, String)]| {
            args.iter().map(|(name, sig)| if name.is_empty() { sig.clone() } else { format!("{name}: {sig}") })
                .collect::<Vec<_>>().join(", ")
        };
        match self.kind.as_str() {
            "method" => format!("({}) → ({})", args(&self.input), args(&self.output)),
            "signal" => format!("({})", args(&self.output)),
            _ => self.signature.clone(),
        }
    }
}

pub struct Object {
    pub id: SharedString,
    pub node: Node,
    pub children: Vec<Object>,
}

fn path_node(path: &str) -> Object {
    Object {
        id: path.to_owned().into(),
        node: Node { path: path.into(), kind: "path".into(), name: path.into(), ..Node::default() },
        children: Vec::new(),
    }
}

fn insert_path(parent: &mut Object, mut child: Object) {
    let relative = child.node.path.strip_prefix(&parent.node.path).unwrap_or(&child.node.path).trim_start_matches('/');
    if let Some((first, _)) = relative.split_once('/') {
        let path = format!("{}/{first}", parent.node.path.trim_end_matches('/'));
        let index = parent.children.iter().position(|item| item.id.as_str() == path).unwrap_or_else(|| {
            parent.children.push(path_node(&path));
            parent.children.len() - 1
        });
        insert_path(&mut parent.children[index], child);
    } else if let Some(existing) = parent.children.iter_mut().find(|item| item.id == child.id) {
        for nested in std::mem::take(&mut existing.children) {
            if nested.node.kind == "path" { insert_path(&mut child, nested); }
            else if !child.children.iter().any(|item| item.id == nested.id) { child.children.push(nested); }
        }
        *existing = child;
    } else {
        parent.children.push(child);
    }
}

fn sort_tree(root: &mut Object) {
    let order = |node: &Node| match node.kind.as_str() {
        "path" => 0, "interface" => 1, "method" => 2, "signal" => 3, "property" => 4, _ => 5,
    };
    root.children.sort_by(|a, b| (order(&a.node), &a.node.name).cmp(&(order(&b.node), &b.node.name)));
    for child in &mut root.children { sort_tree(child); }
}

impl Object {
    pub fn find(&self, id: &str) -> Option<&Node> {
        if self.id.as_str() == id { Some(&self.node) }
        else { self.children.iter().find_map(|child| child.find(id)) }
    }

    pub fn replace_path(&mut self, path: &str, replacement: Object) {
        if self.node.path == path { *self = replacement; }
        else { insert_path(self, replacement); }
    }

    pub fn matching_id(&self, name: &str) -> Option<SharedString> {
        if self.node.name == name && matches!(self.node.kind.as_str(), "method" | "property") {
            Some(self.id.clone())
        } else {
            self.children.iter().find_map(|child| child.matching_id(name))
        }
    }

    pub fn default_id(&self, dest: &str) -> Option<SharedString> {
        let path = format!("/{}", dest.replace('.', "/"));
        self.find(&path).map(|_| SharedString::from(path))
    }

    pub fn trees(&self, query: &str, compact: bool, expanded: Option<bool>) -> Vec<TreeItem> {
        let mut items = Vec::new();
        let terms: Vec<_> = query.split_whitespace().collect();
        self.collect_paths(&terms, compact, expanded, &mut String::new(), &mut items);
        items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        items
    }

    fn collect_paths(&self, terms: &[&str], compact: bool, expanded: Option<bool>, context: &mut String, items: &mut Vec<TreeItem>) {
        if let Some(item) = self.tree_item(terms, compact, expanded, context) {
            items.push(item);
        }
        for path in self.children.iter().filter(|child| child.node.kind == "path") {
            path.collect_paths(terms, compact, expanded, context, items);
        }
    }

    fn tree_item(&self, terms: &[&str], compact: bool, expanded: Option<bool>, context: &mut String) -> Option<TreeItem> {
        if compact && self.node.interface.starts_with("org.freedesktop.DBus.") {
            return None;
        }
        let prefix = context.len();
        if !terms.is_empty() {
            context.push(' ');
            context.push_str(&self.node.name);
            context.push(' ');
            context.push_str(&self.node.signature);
            context[prefix..].make_ascii_lowercase();
        }
        // Once a path or interface matches, retain the entire subtree without searching it again.
        let matches = terms.iter().all(|term| context.contains(*term));
        let child_terms = if matches { &[][..] } else { terms };
        let children: Vec<_> = self.children.iter().filter(|child| child.node.kind != "path")
            .filter_map(|child| child.tree_item(child_terms, compact, expanded, context)).collect();
        context.truncate(prefix);
        if !matches && children.is_empty() {
            return None;
        }
        let open = expanded.unwrap_or(!terms.is_empty());
        let sig = self.node.signature_label();
        let sig = if self.node.kind == "property" {
            format!("{sig} [{}]", self.node.access_label())
        } else { sig };
        let label = if sig.is_empty() { self.node.name.clone() } else { format!("{}  {sig}", self.node.name) };
        Some(TreeItem::new(self.id.clone(), label).expanded(open).children(children))
    }

    pub fn dump(&self, depth: usize) {
        println!("{}{} {} | {}", "  ".repeat(depth), self.node.kind, self.id, self.node.name);
        for child in &self.children { child.dump(depth + 1); }
    }
}

pub fn discover(endpoint: &Endpoint, dest: &str) -> Result<(Value, Option<Object>), String> {
    let conn = Inspector::connect(endpoint)?;
    let info = conn.service_info(dest)?;
    let Some(owner) = info["owner"].as_str() else { return Ok((info, None)) };
    let mut seen = HashSet::new();
    let mut root = object(&|path| conn.introspect(owner, path), "/", &mut seen, 0)?;
    sort_tree(&mut root);
    Ok((info, Some(root)))
}

pub fn start_service(endpoint: &Endpoint, dest: &str) -> Result<Value, String> {
    Inspector::connect_for_user_call(endpoint)?.call(DAEMON, DAEMON_PATH, DAEMON, "StartServiceByName", "su", &json!([
        {"text": dest}, {"text": "0"}
    ]))
}

pub fn discover_authorized_path(endpoint: &Endpoint, dest: &str, path: &str) -> Result<Object, String> {
    let conn = Inspector::connect(endpoint)?;
    let owner = conn.owner(dest)?;
    let xml = crate::authorization::introspect(&owner, path)?;
    let mut root = object(&|current| {
        if current == path { Ok(xml.clone()) } else { conn.introspect(&owner, current) }
    }, path, &mut HashSet::new(), 0)?;
    sort_tree(&mut root);
    Ok(root)
}

fn object(introspect: &impl Fn(&str) -> Result<String, String>, path: &str, seen: &mut HashSet<String>, depth: usize) -> Result<Object, String> {
    if seen.len() == 4000 || depth == 128 {
        return Err("对象发现已达到上限".into());
    }
    seen.insert(path.to_owned());
    let xml = introspect(path)?;
    let doc = Document::parse_with_options(&xml, ParsingOptions {
        allow_dtd: true, nodes_limit: 50_000, ..Default::default()
    }).map_err(|error| error.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name("node") { return Err("内省 XML 缺少根对象".into()); }
    parse_object(introspect, path, root, seen, depth)
}

fn parse_object(introspect: &impl Fn(&str) -> Result<String, String>, path: &str, root: roxmltree::Node<'_, '_>, seen: &mut HashSet<String>, depth: usize) -> Result<Object, String> {
    let mut result = path_node(path);
    let base = format!("{}/", path.trim_end_matches('/'));
    for child in root.children().filter(roxmltree::Node::is_element) {
        let Some(name) = child.attribute("name") else { continue };
        if child.has_tag_name("node") {
            let child_path = if name.starts_with('/') { name.to_owned() } else { format!("{base}{name}") };
            if !child_path.starts_with(&base) || child_path.len() == base.len()
                || child_path[1..].split('/').any(|part| part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
                || child_path.bytes().filter(|c| *c == b'/').count() > 128 || seen.contains(&child_path) {
                continue;
            }
            if seen.len() >= 4000 || depth >= 127 { return Err("对象发现已达到上限".into()); }
            let found = if child.children().any(|item| item.is_element()) {
                seen.insert(child_path.clone());
                parse_object(introspect, &child_path, child, seen, depth + 1)
            } else { object(introspect, &child_path, seen, depth + 1) };
            let child = found.unwrap_or_else(|error| {
                let mut child = path_node(&child_path);
                child.node.name = format!("{child_path} — {error}");
                child.node.introspection_error = Some(error);
                child
            });
            insert_path(&mut result, child);
        } else if child.has_tag_name("interface") {
            let id = format!("{path}|{name}");
            let members = child.children().filter_map(|member| {
                let kind = member.tag_name().name();
                if !matches!(kind, "method" | "signal" | "property") { return None; }
                let name_of_member = member.attribute("name")?;
                let mut node = Node {
                    path: path.into(), interface: name.into(), kind: kind.into(), name: name_of_member.into(),
                    signature: member.attribute("type").unwrap_or("").into(),
                    access: member.attribute("access").unwrap_or("").into(), annotations: annotations(member),
                    ..Node::default()
                };
                for arg in member.children().filter(|arg| arg.has_tag_name("arg")) {
                    let Some(sig) = arg.attribute("type") else { continue };
                    let arg_name = arg.attribute("name").unwrap_or("");
                    let output = kind == "signal" || arg.attribute("direction") == Some("out");
                    if output { node.output.push((arg_name.into(), sig.into())); }
                    else { node.input.push((arg_name.into(), sig.into())); }
                }
                Some(Object { id: format!("{id}|{kind}|{name_of_member}").into(), node, children: Vec::new() })
            }).collect();
            result.children.push(Object {
                id: id.into(), node: Node { path: path.into(), interface: name.into(), kind: "interface".into(), name: name.into(), annotations: annotations(child), ..Node::default() },
                children: members,
            });
        }
    }
    Ok(result)
}

fn annotations(node: roxmltree::Node<'_, '_>) -> BTreeMap<String, String> {
    node.children().filter(|child| child.has_tag_name("annotation"))
        .filter_map(|child| Some((child.attribute("name")?.into(), child.attribute("value")?.into())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Node, Object, insert_path, path_node, sort_tree};

    #[test]
    fn groups_members_and_only_expands_filtered_branches() {
        let leaf = |kind: &str, name: &str| Object {
            id: format!("/|org.example.Mixed|{kind}|{name}").into(),
            node: Node { kind: kind.into(), name: name.into(), interface: "org.example.Mixed".into(), ..Node::default() },
            children: Vec::new(),
        };
        let mut root = path_node("/");
        root.children = vec![
            Object {
                id: "/|org.example.Mixed".into(),
                node: Node { kind: "interface".into(), name: "org.example.Mixed".into(), interface: "org.example.Mixed".into(), ..Node::default() },
                children: vec![leaf("property", "Alpha"), leaf("method", "Zulu"), leaf("signal", "Beta"), leaf("method", "Echo")],
            },
            Object {
                id: "/|org.freedesktop.DBus.Peer".into(),
                node: Node { kind: "interface".into(), name: "org.freedesktop.DBus.Peer".into(), interface: "org.freedesktop.DBus.Peer".into(), ..Node::default() },
                children: Vec::new(),
            },
        ];
        sort_tree(&mut root);
        let trees = root.trees("", true, None);
        let tree = &trees[0];
        assert!(!tree.is_expanded());
        assert_eq!(tree.children.len(), 1);
        let interface = &tree.children[0];
        assert!(!interface.is_expanded());
        assert_eq!(interface.children.iter().map(|item| root.find(item.id.as_str()).unwrap().name.as_str()).collect::<Vec<_>>(), ["Echo", "Zulu", "Beta", "Alpha"]);
        let filtered = root.trees("zulu", true, None);
        assert!(filtered[0].is_expanded());
        assert!(filtered[0].children[0].is_expanded());
        assert_eq!(filtered[0].children[0].children[0].id.as_str(), "/|org.example.Mixed|method|Zulu");
        let expanded = root.trees("", true, Some(true));
        assert!(expanded[0].is_expanded() && expanded[0].children[0].is_expanded());
        let by_property = root.trees("alpha", true, None);
        let interface = &by_property[0].children[0];
        assert_eq!(interface.children.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            ["/|org.example.Mixed|property|Alpha"], "searching a property keeps only that property");
    }

    #[test]
    fn deep_objects_are_directly_visible_and_keep_member_identity() {
        let mut root = path_node("/");
        for path in ["/vendor/feature", "/different/instance"] {
            let mut object = path_node(path);
            let interface = "org.example.Actions";
            object.children.push(Object {
                id: format!("{path}|{interface}").into(),
                node: Node { path: path.into(), kind: "interface".into(), name: interface.into(), interface: interface.into(), ..Node::default() },
                children: vec![Object {
                    id: format!("{path}|{interface}|method|Apply").into(),
                    node: Node { path: path.into(), kind: "method".into(), name: "Apply".into(), interface: interface.into(), ..Node::default() },
                    children: Vec::new(),
                }],
            });
            insert_path(&mut root, object);
        }
        sort_tree(&mut root);
        let trees = root.trees("", true, None);
        assert_eq!(trees.iter().map(|tree| tree.id.as_str()).collect::<Vec<_>>(),
            ["/", "/different", "/different/instance", "/vendor", "/vendor/feature"]);
        assert!(trees.iter().all(|tree| !tree.is_expanded()));
        assert!(trees.iter().all(|tree| tree.children.iter().all(|child| !trees.iter().any(|root| root.id == child.id))));

        let filtered = root.trees("apply", true, None);
        assert_eq!(filtered.iter().map(|tree| tree.id.as_str()).collect::<Vec<_>>(),
            ["/different/instance", "/vendor/feature"]);
        for tree in filtered {
            assert!(tree.is_expanded() && tree.children[0].is_expanded());
            let member = &tree.children[0].children[0];
            assert_eq!(root.find(member.id.as_str()).unwrap().path, tree.id.as_str());
        }

        let by_path = root.trees("/vendor/feature", true, None);
        assert_eq!(by_path[0].id.as_str(), "/vendor/feature");
        assert!(by_path[0].is_expanded(), "a matching path opens to show its subtree");
        let interface = &by_path[0].children[0];
        assert_eq!(interface.id.as_str(), "/vendor/feature|org.example.Actions");
        assert!(!interface.is_expanded(), "unmatched descendants stay collapsed but expandable");
        assert_eq!(interface.children[0].id.as_str(), "/vendor/feature|org.example.Actions|method|Apply");
        let by_interface = root.trees("org.example.actions", true, None);
        assert_eq!(by_interface.len(), 2, "each matching interface keeps its members");
        assert!(by_interface.iter().all(|tree| tree.children[0].children.len() == 1));
        assert!(root.trees("not-present", true, None).is_empty());
    }

    #[test]
    fn combined_terms_pick_a_member_under_one_path() {
        let app = |path: &str| {
            let interface = "org.example.App";
            let mut object = path_node(path);
            object.children.push(Object {
                id: format!("{path}|{interface}").into(),
                node: Node { path: path.into(), kind: "interface".into(), name: interface.into(), interface: interface.into(), ..Node::default() },
                children: vec![
                    Object {
                        id: format!("{path}|{interface}|property|Execs").into(),
                        node: Node { path: path.into(), kind: "property".into(), name: "Execs".into(), interface: interface.into(), ..Node::default() },
                        children: Vec::new(),
                    },
                    Object {
                        id: format!("{path}|{interface}|property|Name").into(),
                        node: Node { path: path.into(), kind: "property".into(), name: "Name".into(), interface: interface.into(), ..Node::default() },
                        children: Vec::new(),
                    },
                ],
            });
            object
        };
        let mut root = path_node("/");
        for path in ["/apps/editor", "/apps/player"] {
            insert_path(&mut root, app(path));
        }
        sort_tree(&mut root);

        let everywhere = root.trees("exec", true, None);
        assert_eq!(everywhere.iter().map(|tree| tree.id.as_str()).collect::<Vec<_>>(), ["/apps/editor", "/apps/player"]);

        let scoped = root.trees("editor exec", true, None);
        assert_eq!(scoped.iter().map(|tree| tree.id.as_str()).collect::<Vec<_>>(), ["/apps/editor"]);
        let interface = &scoped[0].children[0];
        assert_eq!(interface.children.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            ["/apps/editor|org.example.App|property|Execs"]);
        assert!(scoped[0].is_expanded() && interface.is_expanded());
        assert!(root.trees("exec name", true, None).is_empty(), "sibling properties cannot satisfy each other's terms");
        assert!(root.trees("editor player", true, None).is_empty(), "paths must not share search context");
    }
}
