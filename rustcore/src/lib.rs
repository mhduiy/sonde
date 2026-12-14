//! Sonde 的 D-Bus 引擎。监控和方法调用使用独立连接。

pub mod native;
pub mod remote;
mod sig;

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_io::Timer;
use futures_lite::{future, StreamExt};
use serde_json::{json, Value as J};
use zbus::blocking::{Connection, MessageIterator};
use zbus::blocking::{fdo::DBusProxy, Proxy};
use zbus::names::BusName;

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}
// One monitor message can carry megabytes; flush on bytes so a slow UI cannot build a huge queue.
const MAX_BATCH_BYTES: usize = 256 * 1024;

fn encode_message(m: &zbus::message::Message) -> J {
    let h = m.header();
    let ty = match h.message_type() {
        zbus::message::Type::MethodCall => "method_call",
        zbus::message::Type::MethodReturn => "method_return",
        zbus::message::Type::Error => "error",
        zbus::message::Type::Signal => "signal",
    };
    let args: Vec<J> = {
        let body = m.body();
        match body.deserialize::<zvariant::Structure>() {
            Ok(st) => st.fields().iter().map(sig::encode).collect(),
            Err(_) => Vec::new(),
        }
    };
    json!({
        "type": ty,
        "serial": h.primary().serial_num().get(),
        "sender": h.sender().map(|s| s.to_string()),
        "destination": h.destination().map(|d| d.to_string()),
        "path": h.path().map(|p| p.to_string()),
        "interface": h.interface().map(|i| i.to_string()),
        "member": h.member().map(|m| m.to_string()),
        "error": h.error_name().map(|e| e.to_string()),
        "signature": h.signature().to_string(),
        "timestamp_us": now_us(),
        "args": args,
    })
}

fn notice(level: &str, text: &str) -> J {
    json!({
        "type": "notice",
        "level": level,
        "serial": 0,
        "member": text,
        "signature": "",
        "args": [],
    })
}

/// Approximate memory an encoded message takes: payload bytes plus per-node overhead.
fn encoded_size(value: &J) -> usize {
    match value {
        J::Null | J::Bool(_) | J::Number(_) => 16,
        J::String(text) => text.len() + 32,
        J::Array(items) => 32 + items.iter().map(encoded_size).sum::<usize>(),
        J::Object(map) => 48 + map.iter().map(|(key, item)| key.len() + encoded_size(item)).sum::<usize>(),
    }
}

fn list_services(c: &Connection) -> Result<BTreeMap<String, bool>, String> {
    let proxy = DBusProxy::new(c).map_err(|e| e.to_string())?;
    let activatable = proxy.list_activatable_names().unwrap_or_default();
    let running = proxy.list_names().map_err(|e| e.to_string())?;
    let mut services = BTreeMap::new();
    services.extend(activatable.into_iter().map(|name| (name.to_string(), false)));
    services.extend(running.into_iter().map(|name| (name.to_string(), true)));
    Ok(services)
}
const BUS_NAME: &str = "org.freedesktop.DBus";

fn service_info(c: &Connection, endpoint: &remote::Endpoint, dest: &str) -> Result<String, String> {
    let proxy = DBusProxy::new(c).map_err(|e| e.to_string())?;
    let name = BusName::try_from(dest).map_err(|e| e.to_string())?;
    let activatable = proxy.list_activatable_names().ok().map(|names| {
        names.iter().any(|name| name.as_str() == dest)
    });
    let mut info = json!({
        "address": endpoint.display_address(),
        "activatable": activatable,
    });
    let owner = match proxy.get_name_owner(name) {
        Ok(owner) => owner,
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => {
            info["error"] = json!("该服务当前没有运行");
            return Ok(info.to_string());
        }
        Err(e) => return Err(e.to_string()),
    };
    let owner = owner.as_str();
    info["owner"] = json!(owner);
    let name = BusName::try_from(owner).map_err(|e| e.to_string())?;
    let credentials = proxy.get_connection_credentials(name.clone()).ok();
    let pid = credentials
        .as_ref()
        .and_then(|c| c.process_id())
        .or_else(|| proxy.get_connection_unix_process_id(name.clone()).ok());
    let uid = credentials
        .as_ref()
        .and_then(|c| c.unix_user_id())
        .or_else(|| proxy.get_connection_unix_user(name).ok());
    info["pid"] = json!(pid);
    info["uid"] = json!(uid);

    if let Some(pid) = pid.filter(|pid| *pid > 0) {
        if let Some(session) = &endpoint.remote {
            if let Ok([exe, comm, command]) = session.process_info(pid) {
                let process = std::path::Path::new(&exe).file_name().and_then(|name| name.to_str()).unwrap_or(&comm);
                for (key, value) in [("process", process), ("executable", &exe), ("command", &command)] {
                    if !value.is_empty() { info[key] = json!(value); }
                }
            }
        } else {
            let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
            let exe = std::fs::read_link(proc.join("exe")).ok();
            let process = exe
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .or_else(|| std::fs::read_to_string(proc.join("comm")).ok())
                .map(|name| name.trim_end().to_owned());
            let command = std::fs::read(proc.join("cmdline")).ok().map(|mut args| {
                if args.last() == Some(&0) {
                    args.pop();
                }
                for byte in &mut args {
                    if *byte == 0 {
                        *byte = b' ';
                    }
                }
                String::from_utf8_lossy(&args).into_owned()
            });
            info["process"] = json!(process);
            info["executable"] = json!(exe.as_ref().map(|path| path.to_string_lossy()));
            info["command"] = json!(command);
        }
    }

    let stats = Proxy::new(
        c, BUS_NAME, "/org/freedesktop/DBus", "org.freedesktop.DBus.Debug.Stats",
    ).map_err(|e| e.to_string())?;
    let counters: zbus::Result<HashMap<String, zvariant::OwnedValue>> = if dest == BUS_NAME {
        stats.call("GetStats", &())
    } else {
        stats.call("GetConnectionStats", &(owner,))
    };
    if let Ok(counters) = counters {
        info["statistics"] = json!(counters.into_iter()
            .map(|(key, value)| (key, value.to_string()))
            .collect::<HashMap<_, _>>());
    }
    if let Ok(mut by_owner) =
        stats.call::<_, _, HashMap<String, Vec<String>>>("GetAllMatchRules", &())
    {
        let mut rules = by_owner.remove(owner).unwrap_or_default();
        rules.sort_unstable();
        info["matchRules"] = json!(rules);
    }
    Ok(info.to_string())
}

fn introspect(c: &Connection, dest: &str, path: &str) -> Result<String, String> {
    let m = c
        .call_method(
            Some(dest),
            path,
            Some("org.freedesktop.DBus.Introspectable"),
            "Introspect",
            &(),
        )
        .map_err(|e| e.to_string())?;
    let body = m.body();
    let st: zvariant::Structure = body.deserialize().map_err(|e| e.to_string())?;
    match st.fields().first() {
        Some(zvariant::Value::Str(s)) => Ok(s.to_string()),
        _ => Err("对象没有返回可用的内省 XML".into()),
    }
}

fn do_call(
    c: &Connection,
    dest: &str,
    path: &str,
    iface: &str,
    member: &str,
    args_sig: &str,
    args: &J,
    interactive_timeout: Option<Duration>,
) -> Result<J, String> {
    let values = sig::from_json_args(args_sig, args)?;

    let reply = if values.is_empty() {
        invoke(c, dest, path, iface, member, &(), interactive_timeout)
    } else {
        let mut b = zvariant::StructureBuilder::new();
        for v in values {
            b = b.append_field(v);
        }
        match b.build() {
            Ok(st) => invoke(c, dest, path, iface, member, &st, interactive_timeout),
            Err(e) => return Err(e.to_string()),
        }
    };

    let m = reply.map_err(|e| e.to_string())?;
    let body = m.body();
    let sig_str = body.signature().to_string();
    if sig_str.is_empty() {
        return Ok(json!({ "ok": true, "signature": sig_str, "args": [] }));
    }
    Ok(match body.deserialize::<zvariant::Structure>() {
        Ok(st) => json!({
            "ok": true,
            "signature": sig_str,
            "args": st.fields().iter().map(sig::encode).collect::<Vec<J>>(),
        }),
        Err(e) => json!({
            "ok": true,
            "signature": sig_str,
            "args": [],
            "note": format!("返回体无法解码: {e}"),
        }),
    })
}

fn invoke(
    c: &Connection, dest: &str, path: &str, iface: &str, member: &str,
    body: &(impl serde::Serialize + zvariant::DynamicType), interactive_timeout: Option<Duration>,
) -> zbus::Result<zbus::Message> {
    use zbus::{Message, MessageStream, message::{Flags, Type}};
    let Some(timeout) = interactive_timeout else {
        return c.call_method(Some(dest), path, Some(iface), member, body);
    };
    let method = Message::method_call(path, member)?.destination(dest)?.interface(iface)?
        .with_flags(Flags::AllowInteractiveAuth)?.build(body)?;
    let serial = method.primary_header().serial_num();
    async_io::block_on(future::or(async {
        let mut replies = MessageStream::from(c.inner());
        c.inner().send(&method).await?;
        while let Some(reply) = replies.next().await {
            let reply = reply?;
            if reply.header().reply_serial() != Some(serial) { continue; }
            match reply.message_type() {
                Type::Error => return Err(reply.into()),
                Type::MethodReturn => return Ok(reply),
                _ => {}
            }
        }
        Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into())
    }, async {
        Timer::after(timeout).await;
        Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into())
    }))
}

fn monitor_loop(conn: Result<Connection, String>, administrator: Option<&str>, mut emit: impl FnMut(&[J]), stop: Arc<AtomicBool>) {
    let conn = match conn {
        Ok(conn) => conn,
        Err(e) => { emit(&[notice("error", &format!("连接总线失败: {e}"))]); return; }
    };

    let become_monitor = async_io::block_on(async {
        let request = conn.inner().call_method(
            Some("org.freedesktop.DBus"), "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus.Monitoring"), "BecomeMonitor", &(&[] as &[&str], 0u32),
        );
        future::or(async { Some(request.await.map_err(|error| error.to_string())) }, async {
            let mut tick = Timer::interval(Duration::from_millis(80));
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if stop.load(Ordering::Relaxed) { return None; }
                if std::time::Instant::now() >= deadline { return Some(Err("注册监听超时".into())); }
                tick.next().await;
            }
        }).await
    });
    let Some(become_monitor) = become_monitor else { return };
    if stop.load(Ordering::Relaxed) { return; }

    let iter = if let Err(error) = become_monitor {
        if let Some(role) = administrator {
            emit(&[notice("error", &format!("{role}无法全量监听：{error}"))]);
            return;
        }
        // 降级：只能收到广播信号。系统总线上非特权用户走的就是这条路。
        emit(&[notice("warn", &format!("仅监听广播信号 · 无法全量监听：{error}"))]);
        match MessageIterator::for_match_rule(
            zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .build(),
            &conn,
            None,
        ) {
            Ok(i) => i,
            Err(e) => {
                emit(&[notice("error", &format!("降级监听失败: {e}"))]);
                return;
            }
        }
    } else {
        emit(&[notice("ready", &administrator.map_or_else(|| "全量监听".into(), |role| format!("全量监听 · {role}")))]);
        MessageIterator::from(conn)
    };

    let mut buf: Vec<J> = Vec::with_capacity(256);
    let mut buf_bytes = 0usize;
    let mut stream = iter.into_inner();
    async_io::block_on(async {
        let mut tick = Timer::interval(Duration::from_millis(80));
        while !stop.load(Ordering::Relaxed) {
            let received = future::or(async { tick.next().await; None }, async {
                Some(stream.next().await)
            }).await;
            match received {
                Some(Some(Ok(message))) => {
                    let encoded = encode_message(&message);
                    buf_bytes += encoded_size(&encoded);
                    buf.push(encoded);
                    if buf.len() < 256 && buf_bytes < MAX_BATCH_BYTES {
                        continue;
                    }
                }
                Some(Some(Err(error))) => {
                    emit(&[notice("error", &format!("监听连接已关闭: {error}"))]);
                    break;
                }
                Some(None) => break,
                None if buf.is_empty() => continue,
                None => {}
            }
            emit(&buf);
            buf.clear();
            buf_bytes = 0;
        }
    });
    if !buf.is_empty() {
        emit(&buf);
    }
}
