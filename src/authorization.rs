use std::{io::{Read, Write}, process::{Command, Stdio}};

use serde_json::{Value, json};
use sondecore::{native::Inspector, remote::Endpoint};

pub const COMMAND: &str = "--authorized-call";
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

pub fn call(dest: &str, path: &str, iface: &str, member: &str, sig: &str, args: &Value) -> Result<Value, String> {
    if ![PKEXEC, EXECUTABLE, POLICY].iter().all(|path| std::path::Path::new(path).is_file()) {
        return Err("未安装 Sonde 的系统授权组件。请安装带授权策略的 Sonde Debian 包和 pkexec。".into());
    }
    let request = serde_json::to_vec(&(dest, path, iface, member, sig, args)).map_err(|e| e.to_string())?;
    if request.len() as u64 > MAX_REQUEST { return Err("授权操作参数超过 1 MiB".into()); }
    let mut child = Command::new(PKEXEC).args(["--disable-internal-agent", EXECUTABLE, COMMAND])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().map_err(|e| format!("无法打开系统授权：{e}"))?;
    // Authorization or early exit can happen before the helper starts reading.
    let input = child.stdin.take().expect("piped stdin");
    let writer = std::thread::spawn(move || { let mut input = input; input.write_all(&request) });
    let output = child.wait_with_output().map_err(|e| e.to_string());
    let sent = writer.join().map_err(|_| "无法发送授权请求")?;
    let output = output?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(match output.status.code() {
            Some(126) => "已取消系统授权".into(),
            Some(127) => format!("系统未授予权限：{}", detail.trim()),
            _ => format!("授权进程退出：{} {}", output.status, detail.trim()),
        });
    }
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
