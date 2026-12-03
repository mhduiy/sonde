use serde_json::Value;
use sondecore::{native::type_tree, remote::Endpoint};

use crate::bus::Node;

pub fn property_read(endpoint: &Endpoint, dest: &str, node: &Node) -> Result<String, String> {
    if !node.readable() { return Err("该属性不可读取".into()); }
    endpoint.wrap_command(&command(&endpoint.bus, "get-property", dest, node)?)
}

pub fn property_write(endpoint: &Endpoint, dest: &str, node: &Node, value: &Value) -> Result<String, String> {
    if !node.writable() { return Err("该属性不可写入".into()); }
    let types = type_tree(&node.signature)?;
    let template = single_type(&types)?;
    let mut command = command(&endpoint.bus, "set-property", dest, node)?;
    argument(&mut command, &node.signature)?;
    encode(template, value, false, &mut command)?;
    endpoint.wrap_command(&command)
}

pub fn method_call(endpoint: &Endpoint, dest: &str, node: &Node, args: Option<&Value>) -> Result<String, String> {
    if node.kind != "method" { return Err("该节点不是方法".into()); }
    let signature = node.input.iter().map(|(_, sig)| sig.as_str()).collect::<String>();
    let types = type_tree(&signature)?;
    let templates = types.as_array().ok_or("类型树不是参数数组")?;
    let values = match args { Some(args) => args.as_array().ok_or("参数必须是数组")?, None => templates };
    if values.len() != templates.len() { return Err("参数个数与签名不一致".into()); }
    let mut command = command(&endpoint.bus, "call", dest, node)?;
    if !signature.is_empty() { argument(&mut command, &signature)?; }
    for (template, value) in templates.iter().zip(values) { encode(template, value, true, &mut command)?; }
    endpoint.wrap_command(&command)
}

pub fn signal_monitor(endpoint: &Endpoint, dest: &str, node: &Node) -> Result<String, String> {
    if node.kind != "signal" { return Err("该节点不是信号".into()); }
    validate(dest, node)?;
    if [dest, &node.path, &node.interface, &node.name].iter().any(|value| value.contains(['\'', '\\'])) {
        return Err("D-Bus 匹配条件包含非法字符".into());
    }
    let rule = format!("type='signal',sender='{dest}',path='{}',interface='{}',member='{}'", node.path, node.interface, node.name);
    let mut command = prefix(&endpoint.bus)?;
    argument(&mut command, &format!("--match={rule}"))?;
    command.push_str(" monitor");
    endpoint.wrap_command(&command)
}

fn prefix(bus: &str) -> Result<String, String> {
    match bus { "session" => Ok("busctl --user".into()), "system" => Ok("busctl --system".into()), _ => Err("未知总线".into()) }
}

fn validate(dest: &str, node: &Node) -> Result<(), String> {
    if dest.is_empty() || !node.path.starts_with('/') || node.interface.is_empty() || node.name.is_empty() {
        return Err("节点缺少服务、对象路径、接口或成员".into());
    }
    Ok(())
}

fn command(bus: &str, verb: &str, dest: &str, node: &Node) -> Result<String, String> {
    validate(dest, node)?;
    let mut command = prefix(bus)?;
    command.push(' '); command.push_str(verb);
    for value in [dest, &node.path, &node.interface, &node.name] { argument(&mut command, value)?; }
    Ok(command)
}

fn argument(command: &mut String, value: &str) -> Result<(), String> {
    if value.contains('\0') { return Err("命令参数包含 NUL 字符".into()); }
    command.push_str(" '");
    for character in value.chars() {
        if character == '\'' { command.push_str("'\\''"); } else { command.push(character); }
    }
    command.push('\'');
    Ok(())
}

fn single_type(types: &Value) -> Result<&Value, String> {
    let types = types.as_array().ok_or("类型树不是数组")?;
    if types.len() != 1 { return Err("需要恰好一个 D-Bus 类型".into()); }
    Ok(&types[0])
}

fn encode(template: &Value, value: &Value, defaults: bool, command: &mut String) -> Result<(), String> {
    let kind = template["kind"].as_str().ok_or("类型树缺少类型")?;
    if value.is_null() { return Err("缺少参数值".into()); }
    match kind {
        "array" | "dict" => {
            let empty = Vec::new();
            let items = match value.get("items") { Some(items) => items.as_array().ok_or("容器项必须是数组")?, None => &empty };
            argument(command, &items.len().to_string())?;
            for item in items {
                if kind == "array" { encode(&template["elemTemplate"], &item["node"], defaults, command)?; }
                else {
                    encode(&template["keyTemplate"], &item["key"], defaults, command)?;
                    encode(&template["valTemplate"], &item["val"], defaults, command)?;
                }
            }
        }
        "struct" => {
            let fields = template["items"].as_array().ok_or("结构体缺少字段")?;
            let values = value["items"].as_array().ok_or("结构体缺少字段值")?;
            if fields.len() != values.len() { return Err("结构体字段个数不一致".into()); }
            for (field, value) in fields.iter().zip(values) { encode(&field["node"], &value["node"], defaults, command)?; }
        }
        "variant" => {
            let inner = value.pointer("/items/0/node").ok_or("变体缺少内层值")?;
            let signature = value["text"].as_str().filter(|sig| !sig.is_empty())
                .or_else(|| inner["sig"].as_str()).ok_or("变体缺少内层签名")?;
            let types = type_tree(signature)?;
            argument(command, signature)?;
            encode(single_type(&types)?, inner, defaults, command)?;
        }
        "fd" => return Err("busctl 命令无法复用进程中的文件描述符".into()),
        _ => {
            let mut text = value["text"].as_str().ok_or("参数缺少文本值")?;
            if defaults && text.is_empty() {
                text = match kind { "str" => "", "bool" => "false", "path" => "/", "sig" => "s", _ => "0" };
            }
            let valid = match kind {
                "str" => true,
                "bool" => matches!(text, "true" | "false" | "yes" | "no" | "on" | "off" | "1" | "0"),
                "u8" => text.parse::<u8>().is_ok(), "i16" => text.parse::<i16>().is_ok(),
                "u16" => text.parse::<u16>().is_ok(), "i32" => text.parse::<i32>().is_ok(),
                "u32" => text.parse::<u32>().is_ok(), "i64" => text.parse::<i64>().is_ok(),
                "u64" => text.parse::<u64>().is_ok(), "f64" => text.parse::<f64>().is_ok(),
                "path" => text == "/" || text.starts_with('/') && text[1..].split('/').all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')),
                "sig" => type_tree(text).is_ok(),
                _ => false,
            };
            if !valid { return Err(format!("不是合法的 {kind} 值：{text}")); }
            argument(command, text)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{method_call, property_read, property_write, signal_monitor};
    use crate::bus::Node;
    use serde_json::json;
    use sondecore::remote::Endpoint;

    fn property(access: &str, signature: &str) -> Node {
        Node { kind: "property".into(), path: "/example".into(), interface: "org.example.Test".into(), name: "Value".into(), access: access.into(), signature: signature.into(), ..Node::default() }
    }

    #[test]
    fn property_commands_enforce_access_and_quote_current_values() {
        let read_only = property("read", "s");
        let write_only = property("write", "s");
        assert!(property_read(&Endpoint::local("session"), "org.example.Test", &read_only).is_ok());
        assert!(property_write(&Endpoint::local("session"), "org.example.Test", &read_only, &json!({"text":"value"})).is_err());
        assert!(property_read(&Endpoint::local("session"), "org.example.Test", &write_only).is_err());
        let command = property_write(&Endpoint::local("system"), "org.example.Test", &write_only, &json!({"text":"a b'$(command)"})).unwrap();
        assert_eq!(command, "busctl --system set-property 'org.example.Test' '/example' 'org.example.Test' 'Value' 's' 'a b'\\''$(command)'");
    }

    #[test]
    fn dictionaries_and_variants_use_busctl_argument_counts() {
        let node = property("readwrite", "a{sv}");
        let value = json!({"items":[{"key":{"text":"Count"},"val":{"text":"", "items":[{"node":{"sig":"u","text":"7"}}]}}]});
        let command = property_write(&Endpoint::local("session"), "org.example.Test", &node, &value).unwrap();
        assert!(command.ends_with("'a{sv}' '1' 'Count' 'u' '7'"));
    }

    #[test]
    fn methods_use_calls_and_signals_use_filtered_monitors() {
        let mut node = property("", "");
        node.kind = "method".into(); node.input = vec![("count".into(), "u".into())];
        let command = method_call(&Endpoint::local("session"), "org.example.Test", &node, None).unwrap();
        assert!(command.ends_with("'Value' 'u' '0'"));
        node.kind = "signal".into();
        let command = signal_monitor(&Endpoint::local("session"), "org.example.Test", &node).unwrap();
        assert!(command.starts_with("busctl --user '--match="));
        assert!(command.ends_with(" monitor"));
        assert!(command.contains("type='\\''signal'\\''"));
    }
}
