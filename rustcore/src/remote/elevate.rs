use std::{os::fd::{BorrowedFd, OwnedFd}, process::{ChildStdin, ChildStdout}, sync::mpsc};

use async_io::{Async, Timer};
use futures_lite::{future, AsyncReadExt, AsyncWriteExt};

use zbus::{blocking::Connection, connection::{AuthMechanism, Builder, socket::{BoxedSplit, ReadHalf, Split, WriteHalf}}, export::async_trait::async_trait};

use super::{io, thread, Duration, Instant, Command, Stdio, Process, Read, Write,
    AtomicBool, Ordering, SshSession, Zeroizing};

const START_TIMEOUT: Duration = Duration::from_secs(12);
const AUTH_TIMEOUT: Duration = Duration::from_secs(180);

pub struct SudoAnswer(Zeroizing<String>);

impl SudoAnswer {
    pub fn new(answer: String) -> Self { Self(Zeroizing::new(answer)) }
}

pub struct ElevatedConnection {
    pub(crate) connection: Connection,
    _process: Process,
}

impl ElevatedConnection {
    pub fn open(
        session: &SshSession,
        mut answer: impl FnMut(bool) -> Option<SudoAnswer>,
        cancelled: &AtomicBool,
    ) -> Result<Self, String> {
        let token = tempfile::Builder::new().prefix("SONDE_").tempdir_in(session.runtime.path())
            .map_err(|e| e.to_string())?;
        let token = token.path().file_name().and_then(|name| name.to_str()).expect("ASCII tempfile name");
        let prompt = format!("{token}_AUTH> ");
        let ready = format!("{token}_READY\n");
        let bridge = format!("printf '%s\\n' '{token}_READY' >&2; exec /usr/bin/systemd-stdio-bridge --system");
        let command = format!("LC_ALL=C exec /usr/bin/sudo -u root -k -S -p {} -- /bin/sh -c {}",
            super::quote(&prompt), super::quote(&bridge));
        let mut process = Process(Command::new("ssh").args(session.channel_args()?).arg(command)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
            .map_err(|e| format!("无法启动远端授权：{e}"))?);
        let mut input = process.0.stdin.take().unwrap();
        let output = process.0.stdout.take().unwrap();
        let mut stderr = process.0.stderr.take().unwrap();
        let (events, rx) = mpsc::sync_channel(8);
        thread::spawn(move || {
            let mut buffer = [0; 1024];
            while let Ok(n) = stderr.read(&mut buffer) {
                if n == 0 { return; }
                if events.send(buffer[..n].to_vec()).is_err() { break; }
            }
            let _ = io::copy(&mut stderr, &mut io::sink());
        });

        // Do not write D-Bus bytes until sudo has finished reading credentials.
        let mut diagnostic = Vec::new();
        let mut answered = false;
        let mut until = Instant::now() + START_TIMEOUT;
        loop {
            if cancelled.load(Ordering::Relaxed) { return Err("已取消远端授权".into()); }
            if !session.is_connected() { return Err("SSH 连接已断开".into()); }
            if Instant::now() >= until {
                return Err("远端未完成 sudo 认证；如果主机要求终端或多因素认证，请在 SSH 终端中操作".into());
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => diagnostic.extend(chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(sudo_error(&diagnostic)),
            }
            if let Some(end) = find(&diagnostic, prompt.as_bytes()) {
                if answered && !contains(&diagnostic[..end], b"Sorry, try again.") {
                    return Err("远端要求额外认证；请在 SSH 终端中操作".into());
                }
                diagnostic.drain(..end + prompt.len());
                let Some(secret) = answer(answered) else {
                    return Err(if cancelled.load(Ordering::Relaxed) { "已取消远端授权" }
                        else if !session.is_connected() { "SSH 连接已断开" }
                        else { "等待输入远端 sudo 密码超时" }.into());
                };
                if cancelled.load(Ordering::Relaxed) || !session.is_connected() {
                    return Err("远端授权已取消或 SSH 已断开".into());
                }
                if secret.0.is_empty() || secret.0.len() > 1024 || secret.0.contains(['\r', '\n', '\0']) {
                    return Err("sudo 密码无效：不能为空、超长或包含换行".into());
                }
                let mut line = Zeroizing::new(Vec::with_capacity(secret.0.len() + 1));
                line.extend_from_slice(secret.0.as_bytes());
                line.push(b'\n');
                input.write_all(&line).map_err(|_| "认证通道已关闭，请重新授权")?;
                answered = true;
                until = Instant::now() + START_TIMEOUT;
            }
            if contains(&diagnostic, ready.as_bytes()) { break; }
            if diagnostic.len() > 8192 { return Err("远端 sudo 返回了无法识别的认证提示".into()); }
        }
        drop(rx);
        if cancelled.load(Ordering::Relaxed) { return Err("已取消远端授权".into()); }
        let read = PipeRead(Async::new(output).map_err(|e| e.to_string())?);
        let write = PipeWrite(Some(Async::new(input).map_err(|e| e.to_string())?));
        let socket: BoxedSplit = Split::new(Box::new(read), Box::new(write));
        let connect = async {
            let connection = Builder::socket(socket).auth_mechanism(AuthMechanism::Anonymous)
                .method_timeout(Duration::from_secs(300)).build().await
                .map_err(|e| format!("远端授权桥接未连接：{e}"))?;
            let name = connection.unique_name().ok_or("远端 D-Bus 未分配连接名称")?;
            let proxy = zbus::fdo::DBusProxy::new(&connection).await.map_err(|e| e.to_string())?;
            let uid = proxy.get_connection_unix_user(name.as_ref().into()).await
                .map_err(|e| format!("无法核对远端系统总线身份：{e}"))?;
            if uid != 0 { return Err("远端系统总线未将授权连接识别为 root".into()); }
            Ok::<_, String>(connection)
        };
        let connection = async_io::block_on(future::or(connect, async {
            let deadline = Instant::now() + START_TIMEOUT;
            loop {
                if cancelled.load(Ordering::Relaxed) { return Err("已取消远端授权".into()); }
                if Instant::now() >= deadline { return Err("远端 D-Bus 桥接握手超时".into()); }
                Timer::after(Duration::from_millis(50)).await;
            }
        }))?;
        let bridge = Self { connection: connection.into(), _process: process };
        Ok(bridge)
    }
}

#[derive(Debug)]
struct PipeRead(Async<ChildStdout>);

#[async_trait]
impl ReadHalf for PipeRead {
    async fn recvmsg(&mut self, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
        self.0.read(buf).await.map(|n| (n, Vec::new()))
    }
}

#[derive(Debug)]
struct PipeWrite(Option<Async<ChildStdin>>);

#[async_trait]
impl WriteHalf for PipeWrite {
    async fn sendmsg(&mut self, buf: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
        if !fds.is_empty() { return Err(io::ErrorKind::Unsupported.into()); }
        self.0.as_mut().ok_or(io::ErrorKind::BrokenPipe)?.write(buf).await
    }

    async fn close(&mut self) -> io::Result<()> {
        self.0.take();
        Ok(())
    }
}

fn find(data: &[u8], marker: &[u8]) -> Option<usize> { data.windows(marker.len()).position(|part| part == marker) }
fn contains(data: &[u8], marker: &[u8]) -> bool { find(data, marker).is_some() }

fn sudo_error(diagnostic: &[u8]) -> String {
    if contains(diagnostic, b"incorrect password attempt") { "远端 sudo 认证失败：密码错误".into() }
    else if contains(diagnostic, b"not in the sudoers") || contains(diagnostic, b"not allowed to execute") {
        "远端 sudo 拒绝了此操作，请联系远端管理员".into()
    } else if contains(diagnostic, b"terminal") || contains(diagnostic, b"a password is required") {
        "远端 sudo 需要终端或其他认证方式，请在 SSH 终端中操作".into()
    } else { "远端授权未完成：请检查 sudo 权限、桥接程序和 SSH 连接".into() }
}

pub fn answer_timeout() -> Duration { AUTH_TIMEOUT }
