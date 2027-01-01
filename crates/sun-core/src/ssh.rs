//! SSH 会话：连接、主机密钥校验、认证、PTY 与交互式 shell。
//!
//! 基于纯 Rust 的 `russh`（异步）。每个会话是一个 tokio 任务：
//! - 从 `commands` 通道接收键盘输入 / 窗口尺寸变化 / 断开指令
//! - 向 `events` 通道发送数据、状态与主机密钥询问事件
//! - 连接成功后把 `Arc<Handle<ClientHandler>>` 发给界面，供 SFTP 复用同一连接

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use russh::client::{self, Handle};
use russh::keys::known_hosts::learn_known_hosts_path;
use russh::keys::{
    check_known_hosts_path, load_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKey,
    PublicKeyOrCertificate,
};
use russh::{ChannelMsg, Disconnect};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

/// TCP 建连超时与 SSH 握手的活动时间上限。等待用户确认主机密钥时暂停握手计时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 认证超时。
const AUTH_TIMEOUT: Duration = Duration::from_secs(20);

/// 主机密钥校验结果需要询问用户时，界面通过这个 sender 回复是否接受。
pub type HostKeyReply = oneshot::Sender<bool>;

/// 会话参数（由界面从 Profile 转换而来）。
#[derive(Clone, Debug)]
pub struct SessionParams {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub use_agent: bool,
    pub forward_agent: bool,
    pub forward_x11: bool,
    pub jump: Option<Box<SessionParams>>,
    pub password: Option<String>,
    pub key_path: Option<String>,
    pub passphrase: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// known_hosts 文件路径，默认 `~/.ssh/known_hosts`。
    pub known_hosts: PathBuf,
}

/// 界面发给会话任务的指令。
#[derive(Debug)]
pub enum SessionCommand {
    Input(Vec<u8>),
    Resize { rows: u16, cols: u16 },
    Disconnect,
}

/// 会话任务发给界面的事件。
pub enum SessionEvent {
    LocalReady,
    /// 首次连接该主机，需要用户确认指纹。
    HostKeyUnknown {
        host: String,
        port: u16,
        fingerprint: String,
        reply: HostKeyReply,
    },
    /// 主机密钥与 known_hosts 中记录的不一致，连接已被拒绝。
    HostKeyMismatch {
        host: String,
        port: u16,
        fingerprint: String,
    },
    /// 用户信任了主机密钥，但写入 known_hosts 失败（连接继续但指纹未持久化）。
    HostKeyPersistError {
        message: String,
    },
    /// 认证通过，PTY 与 shell 已就绪。
    Connected {
        handle: Arc<Handle<ClientHandler>>,
        routes: forward::Routes,
    },
    /// 终端输出（stdout + stderr 合并）。
    Data(Vec<u8>),
    /// 会话结束。
    Closed {
        reason: String,
    },
    /// TCP 连接失败、握手网络超时或交互期间底层连接丢失。
    NetworkError(String),
    /// 连接 / 认证 / 协议错误。
    Error(String),
}

/// 把已确认的主机公钥写入 `known_hosts`（必要时创建父目录）。
pub fn persist_known_host_key(
    host: &str,
    port: u16,
    key: &PublicKey,
    known_hosts: &Path,
) -> Result<(), String> {
    let _guard = hosts::EDIT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(parent) = known_hosts.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建 known_hosts 目录 {} 失败: {e}", parent.display()))?;
    }
    learn_known_hosts_path(host, port, key, known_hosts)
        .map_err(|e| format!("写入 known_hosts ({}) 失败: {e}", known_hosts.display()))
}

/// 供上层共享的客户端连接句柄类型。
pub type ClientHandle = Handle<ClientHandler>;

mod agent;
pub mod forward;
pub mod hosts;
#[cfg(test)]
mod jump_tests;
pub mod keys;
mod x11;

/// 客户端回调处理器：负责主机密钥校验。
pub struct ClientHandler {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    events: mpsc::UnboundedSender<SessionEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    confirmation_pending: Arc<AtomicBool>,
    _jump: Option<Arc<ClientHandle>>,
    routes: forward::Routes,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn server_channel_open_x11(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.routes.x11.incoming(channel, reply);
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.routes.agent.incoming(channel, reply);
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        address: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.routes.incoming(channel, address, port, reply);
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = server_public_key.public_key();
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();

        match check_known_hosts_path(&self.host, self.port, &key, &self.known_hosts) {
            Ok(true) => Ok(true),
            Ok(false) => {
                // 未知主机：交给用户决定，并等待回复。
                let (tx, rx) = oneshot::channel();
                self.confirmation_pending.store(true, Ordering::Release);
                let sent = self.events.send(SessionEvent::HostKeyUnknown {
                    host: self.host.clone(),
                    port: self.port,
                    fingerprint,
                    reply: tx,
                });
                if sent.is_err() {
                    self.confirmation_pending.store(false, Ordering::Release);
                    return Ok(false);
                }
                (self.notify)();
                let reply = rx.await;
                self.confirmation_pending.store(false, Ordering::Release);
                match reply {
                    Ok(true) => {
                        if let Err(message) =
                            persist_known_host_key(&self.host, self.port, &key, &self.known_hosts)
                        {
                            let _ = self
                                .events
                                .send(SessionEvent::HostKeyPersistError { message });
                            (self.notify)();
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            Err(_) => {
                // KeyChanged 或其他错误：直接拒绝，绝不放行。
                let _ = self.events.send(SessionEvent::HostKeyMismatch {
                    host: self.host.clone(),
                    port: self.port,
                    fingerprint,
                });
                (self.notify)();
                Ok(false)
            }
        }
    }
}

/// 运行一个完整的 SSH 会话，直到连接关闭或发生错误。
///
/// 调用方应当用 `tokio::spawn` 启动它。
pub async fn run_session(
    params: SessionParams,
    commands: mpsc::UnboundedReceiver<SessionCommand>,
    events: mpsc::UnboundedSender<SessionEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
) {
    let event = match session_inner(params, commands, &events, &notify).await {
        Ok(reason) => SessionEvent::Closed { reason },
        Err(Failure::Network(message)) => SessionEvent::NetworkError(message),
        Err(Failure::Other(message)) => SessionEvent::Error(message),
    };
    let _ = events.send(event);
    notify();
}

// 仅将明确的网络故障标为可重试。主机密钥、认证和协议错误均停止重试。
enum Failure {
    Network(String),
    Other(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl Failure {
    fn context(self, prefix: String) -> Self {
        match self {
            Self::Network(e) => Self::Network(format!("{prefix} · {e}")),
            Self::Other(e) => Self::Other(format!("{prefix} · {e}")),
        }
    }
    fn message(self) -> String {
        match self {
            Self::Network(e) | Self::Other(e) => e,
        }
    }
}

/// 仅建立 SSH 连接并完成认证供 SFTP 面板使用（不申请 PTY/shell）。
pub async fn run_sftp_session(
    params: SessionParams,
    mut commands: mpsc::UnboundedReceiver<SessionCommand>,
    events: mpsc::UnboundedSender<SessionEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
) {
    let result: Result<String, String> = async {
        let Some((handle, routes)) = establish_handle(&params, &mut commands, &events, &notify)
            .await
            .map_err(Failure::message)?
        else {
            return Ok("连接已取消".to_string());
        };
        let _ = events.send(SessionEvent::Connected {
            handle: handle.clone(),
            routes,
        });
        notify();

        while let Some(cmd) = commands.recv().await {
            if matches!(cmd, SessionCommand::Disconnect) {
                break;
            }
        }
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            handle.disconnect(Disconnect::ByApplication, "", "en"),
        )
        .await;
        Ok("连接已断开".to_string())
    }
    .await;

    match result {
        Ok(reason) => {
            let _ = events.send(SessionEvent::Closed { reason });
        }
        Err(err) => {
            let _ = events.send(SessionEvent::Error(err));
        }
    }
    notify();
}

async fn establish_handle(
    params: &SessionParams,
    commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
    events: &mpsc::UnboundedSender<SessionEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) -> Result<Option<(Arc<ClientHandle>, forward::Routes)>, Failure> {
    let Some(jump) = params.jump.as_deref() else {
        return connect_one(params, None, commands, events, notify).await;
    };
    if jump.jump.is_some() {
        return Err(Failure::Other("不支持多级跳板机".into()));
    }
    let Some((handle, _)) = connect_one(jump, None, commands, events, notify)
        .await
        .map_err(|e| e.context(format!("跳板机 {}", jump.host)))?
    else {
        return Ok(None);
    };
    connect_one(params, Some(handle), commands, events, notify)
        .await
        .map_err(|e| e.context(format!("目标主机 {}", params.host)))
}

trait Transport: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> Transport for T {}

async fn connect_one(
    params: &SessionParams,
    jump: Option<Arc<ClientHandle>>,
    commands: &mut mpsc::UnboundedReceiver<SessionCommand>,
    events: &mpsc::UnboundedSender<SessionEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) -> Result<Option<(Arc<ClientHandle>, forward::Routes)>, Failure> {
    let mut cfg = client::Config::default();
    cfg.keepalive_interval = Some(Duration::from_secs(30));
    cfg.keepalive_max = 3;
    cfg.nodelay = true;
    // 更大的通道窗口，利于大文件传输。
    cfg.window_size = 8 * 1024 * 1024;
    let config = Arc::new(cfg);

    let confirmation_pending = Arc::new(AtomicBool::new(false));
    let routes = forward::Routes::default();
    let handler = ClientHandler {
        routes: routes.clone(),
        host: params.host.clone(),
        port: params.port,
        known_hosts: params.known_hosts.clone(),
        events: events.clone(),
        notify: notify.clone(),
        confirmation_pending: confirmation_pending.clone(),
        _jump: jump.clone(),
    };

    let socket: Box<dyn Transport> = if let Some(proxy) = jump {
        let channel = tokio::time::timeout(
            CONNECT_TIMEOUT,
            proxy.channel_open_direct_tcpip(&params.host, params.port.into(), "127.0.0.1", 0),
        )
        .await
        .map_err(|_| Failure::Network("跳板机打开目标通道超时".into()))?
        .map_err(|e| Failure::Network(format!("跳板机无法打开目标通道 · {e}")))?;
        Box::new(channel.into_stream())
    } else {
        let addr = (params.host.as_str(), params.port);
        let socket = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| Failure::Network(format!("连接 {}:{} 超时", params.host, params.port)))?
            .map_err(|e| {
                Failure::Network(format!("连接 {}:{} 失败: {e}", params.host, params.port))
            })?;
        if config.nodelay {
            let _ = socket.set_nodelay(true);
        }
        Box::new(socket)
    };
    let mut connect = Box::pin(client::connect_stream(config, socket, handler));
    let mut remaining = CONNECT_TIMEOUT;
    let mut last_tick = std::time::Instant::now();
    let result = loop {
        tokio::select! {
            result = &mut connect => break result,
            command = commands.recv() => {
                match command {
                    Some(SessionCommand::Disconnect) | None => {
                        // 主机密钥确认期间也要响应关闭标签页。否则握手 future
                        // 会一直等待 oneshot 回复，且连接超时计时器已暂停。
                        return Ok(None);
                    }
                    Some(SessionCommand::Input(_)) | Some(SessionCommand::Resize { .. }) => {}
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                let now = std::time::Instant::now();
                if !confirmation_pending.load(Ordering::Acquire) {
                    remaining = remaining.saturating_sub(now.duration_since(last_tick));
                }
                last_tick = now;
                if remaining.is_zero() {
                    return Err(Failure::Network(format!("连接 {}:{} 握手超时", params.host, params.port)));
                }
            }
        }
    };
    let mut handle = result.map_err(|e| {
        let message = format!("连接 {}:{} 失败: {e}", params.host, params.port);
        match e {
            russh::Error::UnknownKey => Failure::Other(format!(
                "{}:{} 主机密钥校验未通过，连接已拒绝",
                params.host, params.port
            )),
            russh::Error::IO(_) | russh::Error::ConnectionTimeout | russh::Error::HUP => {
                Failure::Network(message)
            }
            _ => Failure::Other(message),
        }
    })?;

    authenticate(&mut handle, params).await?;
    Ok(Some((Arc::new(handle), routes)))
}

async fn forwarding_reply(
    channel: &mut russh::Channel<client::Msg>,
    name: &str,
) -> Result<(), String> {
    tokio::time::timeout(CONNECT_TIMEOUT, async {
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Success) => return Ok(()),
                Some(ChannelMsg::Failure) => return Err(format!("服务器拒绝 {name} 转发")),
                None | Some(ChannelMsg::Close | ChannelMsg::Eof) => {
                    return Err(format!("{name} 转发通道已关闭"))
                }
                _ => {}
            }
        }
    })
    .await
    .map_err(|_| format!("等待 {name} 转发确认超时"))?
}

async fn session_inner(
    params: SessionParams,
    mut commands: mpsc::UnboundedReceiver<SessionCommand>,
    events: &mpsc::UnboundedSender<SessionEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) -> Result<String, Failure> {
    let Some((handle, routes)) = establish_handle(&params, &mut commands, events, notify).await?
    else {
        return Ok("连接已取消".to_string());
    };

    // 打开会话通道并申请 PTY。
    let mut channel = handle
        .channel_open_session()
        .await
        .map_err(|e| format!("打开会话通道失败: {e}"))?;
    // 在申请 PTY 之前逐一等待转发请求的应答，避免混淆不同请求的成功事件。
    let _agent = if params.forward_agent {
        drop(agent::socket().await?);
        channel
            .agent_forward(true)
            .await
            .map_err(|e| format!("请求 Agent 转发失败 · {e}"))?;
        forwarding_reply(&mut channel, "SSH Agent").await?;
        Some(routes.agent.enable(|(channel, reply)| async move {
            if let Ok(mut socket) = agent::socket().await {
                reply.accept().await;
                let _ =
                    tokio::io::copy_bidirectional(&mut socket, &mut channel.into_stream()).await;
            }
        }))
    } else {
        None
    };
    let _x11 = if params.forward_x11 {
        Some(x11::start(&mut channel, &routes.x11).await?)
    } else {
        None
    };
    channel
        .request_pty(
            true,
            "xterm-256color",
            params.cols as u32,
            params.rows as u32,
            0,
            0,
            &[],
        )
        .await
        .map_err(|e| format!("申请 PTY 失败: {e}"))?;
    channel
        .request_shell(true)
        .await
        .map_err(|e| format!("启动 shell 失败: {e}"))?;

    let _ = events.send(SessionEvent::Connected {
        handle: handle.clone(),
        routes,
    });
    notify();

    let (mut read_half, write_half) = channel.split();
    // 与读取循环并行轮询。返回 true 只代表写入失败，主动关闭不重连。
    let input = async move {
        while let Some(cmd) = commands.recv().await {
            match cmd {
                SessionCommand::Input(data) => {
                    if write_half.data_bytes(data).await.is_err() {
                        return true;
                    }
                }
                SessionCommand::Resize { rows, cols } => {
                    if write_half
                        .window_change(cols as u32, rows as u32, 0, 0)
                        .await
                        .is_err()
                    {
                        return true;
                    }
                }
                SessionCommand::Disconnect => {
                    let _ =
                        tokio::time::timeout(Duration::from_millis(200), write_half.eof()).await;
                    let _ =
                        tokio::time::timeout(Duration::from_millis(200), write_half.close()).await;
                    break;
                }
            }
        }
        false
    };
    tokio::pin!(input);

    // 读取循环。
    let mut exit_code: Option<u32> = None;
    let mut exit_signal: Option<String> = None;
    let lost = loop {
        tokio::select! {
            failed = &mut input => break failed,
            msg = read_half.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) => {
                        let _ = events.send(SessionEvent::Data(data.to_vec()));
                        notify();
                    }
                    Some(ChannelMsg::ExtendedData { data, .. }) => {
                        let _ = events.send(SessionEvent::Data(data.to_vec()));
                        notify();
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => {
                        exit_code = Some(exit_status);
                    }
                    Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                        exit_signal = Some(format!("{signal_name:?}"));
                    }
                    // SSH EOF / CLOSE 是远端主动结束 shell；底层传输丢失时接收端直接关闭。
                    Some(ChannelMsg::Eof | ChannelMsg::Close) => break false,
                    None => break true,
                    Some(_) => {}
                }
            }
        }
    };
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        handle.disconnect(Disconnect::ByApplication, "", "en"),
    )
    .await;

    match (exit_code, exit_signal) {
        (Some(code), _) => Ok(format!("会话已结束 (退出码 {code})")),
        (None, Some(sig)) => Ok(format!("会话被信号终止 ({sig})")),
        _ if lost => Err(Failure::Network("SSH 网络连接已中断".into())),
        _ => Ok("连接已断开".into()),
    }
}

/// 依次尝试可用的认证方式。
async fn authenticate(
    handle: &mut Handle<ClientHandler>,
    params: &SessionParams,
) -> Result<(), String> {
    tokio::time::timeout(AUTH_TIMEOUT, authenticate_inner(handle, params))
        .await
        .map_err(|_| "认证超时".to_string())?
}

async fn authenticate_inner(
    handle: &mut Handle<ClientHandler>,
    params: &SessionParams,
) -> Result<(), String> {
    let user = params.username.clone();
    if params.use_agent {
        return agent::authenticate(handle, user).await;
    }
    let mut last_error = "认证失败：用户名、密码或密钥不正确".to_string();

    // 1) 公钥认证
    if let Some(key_path) = params.key_path.as_deref().filter(|p| !p.trim().is_empty()) {
        let key = load_secret_key(key_path, params.passphrase.as_deref())
            .map_err(|e| format!("读取私钥失败 ({key_path}): {e}"))?;
        let hash = handle
            .best_supported_rsa_hash()
            .await
            .map_err(|e| format!("协商 RSA 签名算法失败: {e}"))?
            .flatten();
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        match handle.authenticate_publickey(user.clone(), key).await {
            Ok(russh::client::AuthResult::Success) => return Ok(()),
            Ok(russh::client::AuthResult::Failure { .. }) => {
                last_error = format!("公钥认证被拒绝（{key_path}）");
            }
            Err(e) => return Err(format!("公钥认证出错: {e}")),
        }
    }

    // 2) 密码 / 键盘交互认证
    if let Some(password) = params.password.as_deref() {
        match handle.authenticate_password(user.clone(), password).await {
            Ok(russh::client::AuthResult::Success) => return Ok(()),
            Ok(russh::client::AuthResult::Failure { .. }) => {
                // 部分服务器（如启用 PAM 的配置）只提供 keyboard-interactive。
                if try_keyboard_interactive(handle, &user, password).await? {
                    return Ok(());
                }
                last_error = "密码认证被拒绝".to_string();
            }
            Err(e) => return Err(format!("密码认证出错: {e}")),
        }
    }

    if params.password.is_none() && params.key_path.is_none() {
        return Err("没有可用的认证凭据（密码或私钥）".into());
    }
    Err(last_error)
}

/// 尝试 keyboard-interactive：把所有提示都回答为密码。返回是否成功。
async fn try_keyboard_interactive(
    handle: &mut Handle<ClientHandler>,
    user: &str,
    password: &str,
) -> Result<bool, String> {
    use russh::client::KeyboardInteractiveAuthResponse as Resp;

    let mut response = handle
        .authenticate_keyboard_interactive_start(user.to_string(), None::<String>)
        .await
        .map_err(|e| format!("键盘交互认证出错: {e}"))?;

    for _ in 0..5 {
        match response {
            Resp::Success => return Ok(true),
            Resp::Failure { .. } => return Ok(false),
            Resp::InfoRequest { prompts, .. } => {
                let answers = prompts.iter().map(|_| password.to_string()).collect();
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .map_err(|e| format!("键盘交互认证出错: {e}"))?;
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_public_key() -> PublicKey {
        // 标准测试用 Ed25519 公钥（非生产密钥）。
        PublicKey::from_openssh(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl",
        )
        .unwrap()
    }

    #[test]
    fn persist_known_host_key_creates_parent_and_reports_errors() {
        let dir = std::env::temp_dir().join(format!("sun-shell-kh-{}", uuid::Uuid::new_v4()));
        let known_hosts = dir.join("nested").join("known_hosts");
        let key = test_public_key();

        persist_known_host_key("example.com", 22, &key, &known_hosts).unwrap();
        assert!(check_known_hosts_path("example.com", 22, &key, &known_hosts).unwrap());

        // 若 known_hosts 指向目录，写入应返回明确错误而不是静默忽略。
        let bad_path = dir.join("as_dir");
        std::fs::create_dir_all(&bad_path).unwrap();
        assert!(persist_known_host_key("example.com", 22, &key, &bad_path).is_err());

        let _ = std::fs::remove_dir_all(dir);
    }
}
