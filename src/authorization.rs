use std::{io::{self, BufRead, BufReader, Read, Write}, process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}}, thread};

use serde_json::{Value, json};
use sondecore::{native::Inspector, remote::Endpoint};

pub const COMMAND: &str = "--authorized-call";
pub const MONITOR_COMMAND: &str = "--authorized-monitor";
const MONITOR_ACTION: &str = "org.github.mhduiy.sonde.monitor-system-bus";
const EXECUTABLE: &str = "/usr/bin/sonde";
const PKEXEC: &str = "/usr/bin/pkexec";
const POLICY: &str = "/usr/share/polkit-1/actions/org.github.mhduiy.sonde.policy";
const MAX_REQUEST: u64 = 1024 * 1024;

pub fn denied(error: &str) -> bool {
    matches!(error.split_once(':').map_or(error, |(name, _)| name),
        "org.freedesktop.DBus.Error.AccessDenied"
        | "org.freedesktop.DBus.Error.AuthFailed"
        | "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
        | "org.freedesktop.PolicyKit1.Error.NotAuthorized"
        | "org.freedesktop.login1.AccessDenied"
        | "org.freedesktop.NetworkManager.PermissionDenied"
        | "org.freedesktop.UDisks2.Error.NotAuthorized"
        | "org.freedesktop.UDisks2.Error.NotAuthorizedCanObtain")
}

pub fn applicable(endpoint: &Endpoint, error: &str) -> bool {
    endpoint.remote.is_none() && endpoint.bus == "system" && denied(error)
}

fn pkexec(helper: &str) -> Result<Command, String> {
    if ![PKEXEC, EXECUTABLE, POLICY].iter().all(|path| std::path::Path::new(path).is_file()) {
        return Err("未安装 Sonde 的系统授权组件。请通过系统软件包安装 Sonde 的授权策略和 pkexec。".into());
    }
    let mut command = Command::new(PKEXEC);
    command.args(["--disable-internal-agent", EXECUTABLE, helper])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    Ok(command)
}

fn failure(status: std::process::ExitStatus, stderr: &[u8]) -> String {
    let detail = String::from_utf8_lossy(stderr);
    match status.code() {
        Some(126) => "已取消系统授权".into(),
        Some(127) => format!("系统未授予权限：{}", detail.trim()),
        _ => format!("授权进程退出：{status} {}", detail.trim()),
    }
}

pub struct LocalMonitor {
    stdin: Option<ChildStdin>,
    child: Arc<Mutex<Child>>,
}

impl Drop for LocalMonitor {
    fn drop(&mut self) {
        self.stdin.take();
        let mut child = self.child.lock().unwrap();
        if matches!(child.try_wait(), Ok(None)) { let _ = child.kill(); }
    }
}

pub fn start_monitor(mut receive: impl FnMut(&[Value]) -> bool + Send + 'static) -> Result<LocalMonitor, String> {
    let mut command = pkexec(MONITOR_COMMAND)?;
    // An older installed policy would otherwise fall back to pkexec's generic action.
    let supported = Command::new("/usr/bin/pkaction").args(["--action-id", MONITOR_ACTION])
        .output().is_ok_and(|output| output.status.success());
    if !supported { return Err("已安装的 Sonde 不支持本机授权监听，请更新 Sonde 的系统安装包。".into()); }
    let mut child = command.spawn().map_err(|e| format!("无法打开系统授权：{e}"))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let handle = LocalMonitor { stdin, child: Arc::new(Mutex::new(child)) };
    let child = handle.child.clone();
    thread::spawn(move || {
        let diagnostic = thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = (&mut stderr).take(8192).read_to_end(&mut bytes);
            let _ = io::copy(&mut stderr, &mut io::sink());
            bytes
        });
        let mut lines = BufReader::new(stdout);
        let mut line = Vec::new();
        let mut problem = None;
        loop {
            line.clear();
            match lines.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => match serde_json::from_slice::<Vec<Value>>(&line) {
                    Ok(batch) if !receive(&batch) => break,
                    Ok(_) => {}
                    Err(_) => { problem = Some("本机授权监听返回了无效数据，请更新安装包".into()); break; }
                },
                Err(error) => { problem = Some(format!("读取本机授权监听失败：{error}")); break; }
            }
        }
        drop(lines);
        // Do not hold the child lock while waiting: Stop must be able to cancel pkexec.
        let status = loop {
            match child.lock().unwrap().try_wait() {
                Ok(Some(status)) => break Ok(status),
                Err(error) => break Err(error),
                Ok(None) => {}
            }
            thread::sleep(std::time::Duration::from_millis(25));
        };
        let diagnostic = diagnostic.join().unwrap_or_default();
        let error = problem.or_else(|| match status {
            Ok(status) if status.success() => None,
            Ok(status) => Some(failure(status, &diagnostic)),
            Err(error) => Some(error.to_string()),
        });
        if let Some(error) = error { receive(&[json!({"type":"notice", "level":"error", "member":error})]); }
    });
    Ok(handle)
}

pub fn monitor_helper() -> Result<(), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let eof = stop.clone();
    thread::spawn(move || {
        let _ = io::stdin().read(&mut [0]);
        eof.store(true, Ordering::Relaxed);
    });
    let mut output = io::BufWriter::new(io::stdout().lock());
    sondecore::native::monitor_local_system(|batch| {
        if serde_json::to_writer(&mut output, batch).is_err()
            || output.write_all(b"\n").and_then(|()| output.flush()).is_err() {
            stop.store(true, Ordering::Relaxed);
        }
    }, stop.clone());
    Ok(())
}

pub fn call(dest: &str, path: &str, iface: &str, member: &str, sig: &str, args: &Value) -> Result<Value, String> {
    let mut command = pkexec(COMMAND)?;
    let request = serde_json::to_vec(&(dest, path, iface, member, sig, args)).map_err(|e| e.to_string())?;
    if request.len() as u64 > MAX_REQUEST { return Err("授权操作参数超过 1 MiB".into()); }
    let mut child = command.spawn().map_err(|e| format!("无法打开系统授权：{e}"))?;
    // Authorization or early exit can happen before the helper starts reading.
    let input = child.stdin.take().expect("piped stdin");
    let writer = std::thread::spawn(move || { let mut input = input; input.write_all(&request) });
    let output = child.wait_with_output().map_err(|e| e.to_string());
    let sent = writer.join().map_err(|_| "无法发送授权请求")?;
    let output = output?;
    if !output.status.success() { return Err(failure(output.status, &output.stderr)); }
    sent.map_err(|e| e.to_string())?;
    let mut reply: Value = serde_json::from_slice(&output.stdout).map_err(|_| "已安装的 Sonde 不支持此授权操作，请更新安装包")?;
    if let Some(error) = reply["error"].as_str() { Err(error.to_owned()) }
    else if let Some(result) = reply.get_mut("result") { Ok(result.take()) }
    else { Err("授权进程返回了无效结果".into()) }
}

pub fn introspect(dest: &str, path: &str) -> Result<String, String> {
    let reply = call(dest, path, "org.freedesktop.DBus.Introspectable", "Introspect", "", &json!([]))?;
    reply["args"][0]["text"].as_str().map(str::to_owned).ok_or("未收到授权后的内省 XML".into())
}

pub fn helper() -> Result<(), String> {
    let result = (|| {
        let mut request = Vec::new();
        std::io::stdin().take(MAX_REQUEST + 1).read_to_end(&mut request).map_err(|e| e.to_string())?;
        if request.len() as u64 > MAX_REQUEST { return Err("授权请求超过 1 MiB".into()); }
        let (dest, path, iface, member, sig, args): (&str, &str, &str, &str, &str, Value) =
            serde_json::from_slice(&request).map_err(|e| format!("授权请求格式无效：{e}"))?;
        if sig.len() > 255 || !args.is_array() { return Err("授权请求的签名或参数无效".into()); }
        Inspector::call_system_once(dest, path, iface, member, sig, &args)
    })();
    let reply = match result { Ok(result) => json!({"result": result}), Err(error) => json!({"error": error}) };
    serde_json::to_writer(std::io::stdout().lock(), &reply).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_system_permission_errors_offer_authorization() {
        let denied = "org.freedesktop.DBus.Error.AccessDenied: blocked by bus policy";
        assert!(applicable(&Endpoint::local("system"), denied));
        assert!(!applicable(&Endpoint::local("session"), denied));
        for error in ["org.freedesktop.DBus.Error.UnknownMethod: no such member",
            "org.freedesktop.DBus.Error.Failed: org.freedesktop.DBus.Error.AccessDenied",
            "org.freedesktop.UDisks2.Error.NotAuthorizedDismissed: cancelled"] {
            assert!(!applicable(&Endpoint::local("system"), error));
        }
    }
}
