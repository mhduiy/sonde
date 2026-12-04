use std::{
    collections::HashMap,
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{fs::{PermissionsExt, symlink}, net::{UnixListener, UnixStream}},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    thread,
    time::{Duration, Instant},
};

use secret_service::{EncryptionType, blocking::SecretService};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use zeroize::Zeroizing;
use zbus::{Address, address::transport::{Transport, Unixexec}};

mod elevate;
pub use elevate::{ElevatedConnection, SudoAnswer, answer_timeout};

const ASKPASS_SOCKET: &str = "SONDE_ASKPASS_SOCKET";
const ASKPASS_NAME: &str = "sonde-ssh-askpass";
const SERVICE: &str = "org.github.mhduiy.sonde.ssh";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub host: String,
    pub user: String,
    pub port: Option<u16>,
    pub session_uid: Option<u32>,
}

impl Profile {
    fn args(&self) -> Result<Vec<String>, String> {
        if self.host.is_empty() || self.host.len() > 253 || self.host.starts_with('-')
            || !self.host.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_:[]%".contains(&c)) {
            return Err("请输入 SSH 主机名、别名或 IP 地址".into());
        }
        if !self.user.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c))
            || self.user.starts_with('-') || self.user.len() > 128 || self.port == Some(0) {
            return Err("SSH 用户名或端口无效".into());
        }
        let mut args = Vec::new();
        if !self.user.is_empty() { args.extend(["-l".into(), self.user.clone()]); }
        if let Some(port) = self.port { args.extend(["-p".into(), port.to_string()]); }
        args.extend(["--".into(), self.host.clone()]);
        Ok(args)
    }
}

struct Identity { host: String, user: String, port: String }

impl Identity {
    fn resolve(profile: &Profile) -> Result<Self, String> {
        let output = Command::new("ssh").args(["-G", "-T"]).args(profile.args()?)
            .stdin(Stdio::null()).output().map_err(|e| format!("无法运行 OpenSSH：{e}"))?;
        let text = stdout(output)?;
        let field = |key: &str| text.lines().find_map(|line| line.split_once(' ').filter(|(k, _)| *k == key).map(|(_, v)| v.to_owned()))
            .ok_or_else(|| format!("SSH 配置缺少 {key}"));
        Ok(Self { host: field("hostname")?, user: field("user")?, port: field("port")? })
    }

    fn attributes(&self) -> HashMap<&str, &str> {
        HashMap::from([("application", SERVICE), ("host", self.host.as_str()), ("user", self.user.as_str()), ("port", self.port.as_str())])
    }

    fn target(&self) -> String { format!("{}@{}", self.user, self.host) }

    fn target_password(&self, message: &str) -> bool {
        message.trim() == format!("{}'s password:", self.target())
    }

    fn password(&self) -> Result<Option<Zeroizing<String>>, String> {
        let service = keyring()?;
        let found = service.search_items(self.attributes()).map_err(keyring_error)?;
        let Some(item) = found.unlocked.first().or_else(|| found.locked.first()) else { return Ok(None) };
        if found.unlocked.is_empty() { item.unlock().map_err(keyring_error)?; }
        let bytes = item.get_secret().map_err(keyring_error)?;
        String::from_utf8(bytes).map(|text| Some(Zeroizing::new(text))).map_err(|_| "钥匙串中的密码不是 UTF-8".into())
    }

    fn remember(&self, password: &str) -> Result<(), String> {
        let service = keyring()?;
        let collection = service.get_default_collection().map_err(keyring_error)?;
        if collection.is_locked().map_err(keyring_error)? { collection.unlock().map_err(keyring_error)?; }
        collection.create_item(&format!("Sonde SSH: {}:{}", self.target(), self.port), self.attributes(), password.as_bytes(), true, "text/plain")
            .map(|_| ()).map_err(keyring_error)
    }
}

fn keyring() -> Result<SecretService<'static>, String> {
    SecretService::connect(EncryptionType::Dh).map_err(keyring_error)
}
fn keyring_error(error: secret_service::Error) -> String { format!("系统钥匙串：{error}") }

pub fn forget_password(profile: &Profile) -> Result<(), String> {
    let id = Identity::resolve(profile)?;
    let service = keyring()?;
    let found = service.search_items(id.attributes()).map_err(keyring_error)?;
    for item in found.locked { item.unlock().map_err(keyring_error)?; item.delete().map_err(keyring_error)?; }
    for item in found.unlocked { item.delete().map_err(keyring_error)?; }
    Ok(())
}

fn profiles_path() -> Result<PathBuf, String> {
    let base = env::var_os("XDG_CONFIG_HOME").filter(|path| !path.is_empty()).map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or("无法定位用户配置目录")?;
    Ok(base.join("sonde/ssh-hosts.json"))
}

static PROFILE_WRITE: Mutex<()> = Mutex::new(());

pub fn profiles() -> Result<Vec<Profile>, String> {
    match fs::read(profiles_path()?) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("读取主机配置失败：{e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("读取主机配置失败：{e}")),
    }
}

fn write_profiles(profiles: &[Profile]) -> Result<(), String> {
    let path = profiles_path()?;
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(&mut file, profiles).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn save_profile(profile: &Profile) -> Result<(), String> {
    profile.args()?;
    let _lock = PROFILE_WRITE.lock().unwrap();
    let mut existing = profiles()?;
    if !existing.contains(profile) { existing.push(profile.clone()); write_profiles(&existing)?; }
    Ok(())
}

pub fn remove_profile(profile: &Profile) -> Result<(), String> {
    forget_password(profile)?;
    let _lock = PROFILE_WRITE.lock().unwrap();
    let mut existing = profiles()?;
    existing.retain(|item| item != profile);
    write_profiles(&existing)
}

pub fn aliases() -> Result<Vec<String>, String> {
    let Some(home) = env::var_os("HOME") else { return Ok(Vec::new()) };
    let text = match fs::read_to_string(PathBuf::from(home).join(".ssh/config")) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut hosts: Vec<_> = text.lines().filter_map(|line| {
        let (key, value) = line.trim().split_once(|c: char| c.is_ascii_whitespace() || c == '=')?;
        key.eq_ignore_ascii_case("Host").then_some(value.trim_start_matches([' ', '\t', '=']))
    }).flat_map(|line| line.split('#').next().unwrap_or("").split_ascii_whitespace()).map(|host| host.trim_matches('"'))
        .filter(|host| !host.contains(['*', '?', '!']) && Profile { host: (*host).into(), ..Profile::default() }.args().is_ok())
        .map(str::to_owned).collect();
    hosts.sort_unstable(); hosts.dedup();
    Ok(hosts)
}

pub struct Prompt { pub message: String, pub confirmation: bool, pub rememberable: bool }
pub struct PromptReply { pub answer: String, pub remember: bool }

pub fn is_askpass() -> bool {
    env::args_os().next().is_some_and(|path| std::path::Path::new(&path).file_name().is_some_and(|name| name == ASKPASS_NAME))
}

pub fn askpass() -> Result<(), String> {
    let hint = env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    if hint == "none" { return Ok(()); }
    let path = env::var_os(ASKPASS_SOCKET).ok_or("SSH 密码交互已关闭")?;
    let mut socket = UnixStream::connect(path).map_err(|e| e.to_string())?;
    let message = env::args().nth(1).unwrap_or_default();
    let status = fs::read_to_string("/proc/self/status").map_err(|e| e.to_string())?;
    let parent = status.lines().find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<u32>().ok())
        .ok_or("无法确认 SSH 认证请求来源")?;
    serde_json::to_writer(&mut socket, &(parent, hint == "confirm", message)).map_err(|e| e.to_string())?;
    socket.write_all(b"\n").map_err(|e| e.to_string())?;
    let mut answer = Zeroizing::new(Vec::new());
    socket.take(1024).read_to_end(&mut answer).map_err(|e| e.to_string())?;
    if answer.is_empty() { return Err("SSH 认证已取消".into()); }
    io::stdout().write_all(&answer).map_err(|e| e.to_string())
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
}

pub struct SshSession {
    profile: Profile,
    identity: Identity,
    uid: u32,
    master: Mutex<Option<Process>>,
    warning: Option<String>,
    runtime: TempDir,
}

impl SshSession {
    pub fn profile(&self) -> &Profile { &self.profile }
    pub fn label(&self) -> String { self.identity.target() }
    pub fn uid(&self) -> u32 { self.profile.session_uid.unwrap_or(self.uid) }
    pub fn warning(&self) -> Option<&str> { self.warning.as_deref() }
    pub fn is_connected(&self) -> bool {
        let mut master = self.master.lock().unwrap();
        if master.as_mut().is_some_and(|p| matches!(p.0.try_wait(), Ok(None))) { true }
        else { *master = None; false }
    }
    pub fn disconnect(&self) { self.master.lock().unwrap().take(); }

    fn channel_args(&self) -> Result<Vec<String>, String> {
        if !self.is_connected() { return Err("SSH 连接已断开，请重新连接".into()); }
        // SSH falls back to a fresh connection when the control socket disappears.
        let mut args = vec!["-T".into(), "-S".into(), self.runtime.path().join("mux").to_string_lossy().into_owned()];
        args.extend(["-oBatchMode=yes", "-oControlMaster=no", "-oProxyCommand=/bin/false", "-oProxyJump=none",
                     "-oClearAllForwardings=yes", "-oForwardAgent=no", "-oForwardX11=no", "-oRemoteCommand=none"]
                    .map(str::to_owned));
        args.extend(self.profile.args()?);
        Ok(args)
    }

    fn run(&self, command: &str) -> Result<String, String> {
        let child = Command::new("ssh").args(self.channel_args()?).arg(command)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        let mut child = Process(child);
        let out = drain(child.0.stdout.take().unwrap());
        let err = drain(child.0.stderr.take().unwrap());
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = child.0.try_wait().map_err(|e| e.to_string())? {
                return stdout(Output { status, stdout: joined(out), stderr: joined(err) });
            }
            if Instant::now() >= until { return Err("远端命令超时".into()); }
            thread::sleep(Duration::from_millis(25));
        }
    }

    pub(crate) fn process_info(&self, pid: u32) -> Result<[String; 3], String> {
        let command = format!("readlink /proc/{pid}/exe 2>/dev/null; printf '\\000'; cat /proc/{pid}/comm 2>/dev/null; printf '\\000'; tr '\\000' ' ' </proc/{pid}/cmdline 2>/dev/null; exit 0");
        let text = self.run(&command)?;
        let mut fields = text.splitn(3, '\0');
        Ok(std::array::from_fn(|_| fields.next().unwrap_or("").trim_end().to_owned()))
    }
}

fn drain(stream: impl Read + Send + 'static) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut stream = stream.take(64 * 1024);
        let _ = stream.read_to_end(&mut bytes);
        let _ = io::copy(&mut stream.into_inner(), &mut io::sink());
        bytes
    })
}
fn joined(thread: thread::JoinHandle<Vec<u8>>) -> Vec<u8> { thread.join().unwrap_or_default() }

fn stdout(output: Output) -> Result<String, String> {
    if output.status.success() { Ok(String::from_utf8_lossy(&output.stdout).into_owned()) }
    else {
        let error = String::from_utf8_lossy(&output.stderr);
        Err(if error.trim().is_empty() { format!("SSH 命令退出：{}", output.status) } else { error.trim().to_owned() })
    }
}

pub fn connect(
    profile: Profile, password: Option<String>, remember: bool,
    mut prompt: impl FnMut(Prompt) -> Option<PromptReply> + Send,
    cancelled: Arc<AtomicBool>,
) -> Result<Arc<SshSession>, String> {
    let identity = Identity::resolve(&profile)?;
    let runtime = tempfile::Builder::new().prefix("sonde-ssh-").tempdir_in("/tmp").map_err(|e| e.to_string())?;
    fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    let askpass_path = runtime.path().join(ASKPASS_NAME);
    symlink(env::current_exe().map_err(|e| e.to_string())?, &askpass_path).map_err(|e| e.to_string())?;
    let askpass_socket = runtime.path().join("askpass");
    let listener = UnixListener::bind(&askpass_socket).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let mut warning = None;
    let mut password = password.filter(|p| !p.is_empty()).map(|p| (Zeroizing::new(p), remember));
    let child = Command::new("ssh").args(["-M", "-N", "-T", "-S"]).arg(runtime.path().join("mux"))
        .args(["-oControlPersist=no", "-oForkAfterAuthentication=no", "-oBatchMode=no", "-oStrictHostKeyChecking=ask", "-oNumberOfPasswordPrompts=3",
               "-oClearAllForwardings=yes", "-oForwardAgent=no", "-oForwardX11=no", "-oRemoteCommand=none",
               "-oConnectTimeout=8", "-oServerAliveInterval=15", "-oServerAliveCountMax=2"])
        .args(profile.args()?).env("LC_ALL", "C").env("SSH_ASKPASS_REQUIRE", "force")
        .env("SSH_ASKPASS", &askpass_path).env(ASKPASS_SOCKET, &askpass_socket)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()
        .map_err(|e| format!("无法启动 OpenSSH：{e}"))?;
    let mut master = Process(child);
    let stderr = drain(master.0.stderr.take().unwrap());
    let started = Instant::now();
    let mut lookup = true;
    let mut saved = None;
    loop {
        if cancelled.load(Ordering::Relaxed) { return Err("已取消 SSH 连接".into()); }
        if let Some(status) = master.0.try_wait().map_err(|e| e.to_string())? {
            return stdout(Output { status, stdout: Vec::new(), stderr: joined(stderr) }).and(Err("SSH 提前退出".into()));
        }
        if runtime.path().join("mux").exists() { break; }
        if started.elapsed() > Duration::from_secs(180) { return Err("SSH 认证超时".into()); }
        let socket = match listener.accept() {
            Ok((socket, _)) => socket,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => { thread::sleep(Duration::from_millis(25)); continue; }
            Err(e) => return Err(e.to_string()),
        };
        socket.set_read_timeout(Some(Duration::from_secs(1))).map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.by_ref().take(8192).read_line(&mut line).map_err(|e| e.to_string())?;
        let (parent, confirmation, message): (u32, bool, String) = serde_json::from_str(&line).map_err(|_| "SSH 认证请求无效")?;
        let target = parent == master.0.id() && !confirmation && identity.target_password(&message);
        saved = if target { None } else { saved };
        let mut answer = if target { password.take() } else { None };
        if target && answer.is_none() && lookup {
            match identity.password() {
                Ok(value) => answer = value.map(|value| (value, false)),
                Err(error) => warning = Some(error),
            }
        }
        if target { lookup = false; }
        let (answer, remember) = match answer {
            Some(answer) => answer,
            None => {
                let reply = prompt(Prompt { confirmation, message, rememberable: target }).ok_or("已取消 SSH 认证")?;
                (Zeroizing::new(reply.answer), reply.remember)
            }
        };
        if cancelled.load(Ordering::Relaxed) { return Err("已取消 SSH 连接".into()); }
        if answer.len() > 1022 || answer.contains(['\0', '\r', '\n']) { return Err("SSH 认证输入过长或包含换行符".into()); }
        let socket = reader.get_mut();
        socket.write_all(answer.as_bytes()).and_then(|()| socket.write_all(b"\n")).map_err(|e| e.to_string())?;
        if target && remember { saved = Some(answer); }
    }
    drop(listener);
    let _ = fs::remove_file(askpass_socket);
    let _ = fs::remove_file(askpass_path);
    let mut session = SshSession { profile, identity, uid: 0, master: Mutex::new(Some(master)), warning, runtime };
    let probe = session.run("command -v systemd-stdio-bridge >/dev/null || { echo 'Remote host lacks systemd-stdio-bridge' >&2; exit 127; }; id -u")?;
    session.uid = probe.trim().parse().map_err(|_| "无法确定远端 SSH 用户的 UID")?;
    if cancelled.load(Ordering::Relaxed) { return Err("已取消 SSH 连接".into()); }
    if let Some(password) = saved { session.warning = session.identity.remember(&password).err(); }
    Ok(Arc::new(session))
}

#[derive(Clone)]
pub struct Endpoint { pub bus: String, pub remote: Option<Arc<SshSession>> }

impl PartialEq for Endpoint {
    fn eq(&self, other: &Self) -> bool {
        self.bus == other.bus && match (&self.remote, &other.remote) {
            (None, None) => true, (Some(a), Some(b)) => Arc::ptr_eq(a, b), _ => false,
        }
    }
}
impl Eq for Endpoint {}

impl Endpoint {
    pub fn local(bus: &str) -> Self { Self { bus: bus.into(), remote: None } }
    pub fn with_bus(&self, bus: &str) -> Self { Self { bus: bus.into(), remote: self.remote.clone() } }
    pub fn label(&self) -> String { self.remote.as_ref().map_or_else(|| "远程连接…".into(), |session| session.label()) }

    fn remote_address(&self, session: &SshSession) -> Result<String, String> {
        match self.bus.as_str() {
            "system" => Ok("unix:path=/run/dbus/system_bus_socket".into()),
            "session" => Ok(format!("unix:path=/run/user/{}/bus", session.uid())),
            _ => Err("未知总线".into()),
        }
    }

    pub(crate) fn address(&self) -> Result<Address, String> {
        let Some(session) = &self.remote else {
            return match self.bus.as_str() {
                "system" => Address::system().map_err(|e| e.to_string()),
                "session" => Address::session().map_err(|e| e.to_string()),
                _ => Err("未知总线".into()),
            };
        };
        let mut args = session.channel_args()?;
        args.push(format!("exec systemd-stdio-bridge --bus-path={}", self.remote_address(session)?));
        Ok(Address::new(Transport::Unixexec(Unixexec::new("ssh".into(), None, args.into_iter().map(Into::into).collect()))))
    }

    pub(crate) fn display_address(&self) -> Option<String> {
        if let Some(session) = &self.remote { self.remote_address(session).ok() }
        else { self.address().ok().map(|a| a.to_string()) }
    }

    pub fn wrap_command(&self, command: &str) -> Result<String, String> {
        let Some(session) = &self.remote else { return Ok(command.into()) };
        let suffix = command.strip_prefix(if self.bus == "system" { "busctl --system" } else { "busctl --user" })
            .ok_or("复制命令的总线与当前连接不符")?;
        let remote = format!("busctl --address={}{}", quote(&self.remote_address(session)?), suffix);
        let args = session.profile.args()?;
        Ok(format!("ssh -T -oStrictHostKeyChecking=ask -oClearAllForwardings=yes -oForwardAgent=no -oForwardX11=no -oRemoteCommand=none {} {}",
                   args.iter().map(|arg| quote(arg)).collect::<Vec<_>>().join(" "), quote(&remote)))
    }
}

fn quote(value: &str) -> String { format!("'{}'", value.replace('\'', "'\\''")) }
