//! Sun Shell 主应用：深色暗蓝灰桌面界面。
//!
//! 布局：顶部栏 / 左侧主机列表 / 中央标签页 + 终端 / 右侧 SFTP 面板 / 弹窗。

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, FontFamily, FontId, Frame, Id, Layout, Margin, Painter, Pos2,
    Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use serde_json::{json, Value};
use sun_core::config::{
    group_depth, group_leaf, group_parent, group_within, known_hosts_path, normalize_group,
    AuthMethod, Profile, ProfileStore,
};
use sun_core::control::{sftp_overwrite, DEFAULT_CONTROL_PORT};
use sun_core::mcp::{
    cli_command_snippet, client_configured_transport, codex_toml_snippet, configure_client,
    http_json_snippet, http_url, mcp_binary_command, redact_audit_value, sse_json_snippet, sse_url,
    stdio_json_snippet, unconfigure_client, McpClientKind, McpSettings, McpTransport, MCP_CLIENTS,
    MCP_TOOLS, MCP_TOOL_CATEGORIES,
};
use sun_core::sftp::{
    self, basename, join_remote, parent_remote, SftpCommand, SftpRequest, SftpResponse,
};
use sun_core::ssh::{
    self, ClientHandle, HostKeyReply, SessionCommand, SessionEvent, SessionParams,
};
use sun_core::term::Terminal;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use uuid::Uuid;

use crate::control::{self, ControlServer, ControlTelemetry};
use crate::icons;
use crate::profile_editor::{EditorAction, ProfileEditor};
use crate::sftp_panel::SftpPanel;
use crate::terminal_view::TerminalView;
use crate::theme::{self, Palette, TERM_THEMES};

mod approvals;
mod diagnostics;
mod jobs;
mod logs;
mod pairing;
mod policy;
mod privacy;
mod snippets;
mod templates;
mod timeline;
mod transfers;
mod workspace;

const TOAST_DURATION: Duration = Duration::from_secs(3);
/// 顶栏高度（含 macOS 红绿灯所在区域）。
const TOP_BAR_H: f32 = 48.0;
/// 左侧导航栏宽度。
const SIDEBAR_W: f32 = 190.0;
/// macOS 红绿灯占用的顶栏左侧空间。
#[cfg(target_os = "macos")]
const MAC_TRAFFIC_LIGHTS_W: f32 = 74.0;

#[derive(Clone, Debug, PartialEq)]
enum TabStatus {
    Connecting,
    Connected,
    Closed(String),
    Failed(String),
}

#[derive(Clone, Debug)]
struct AiCommandRecord {
    time: chrono::DateTime<chrono::Local>,
    client_label: String,
    command: String,
    enter: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Access {
    Open,
    Paused,
    Revoked,
}

struct Tab {
    access: Access,
    id: Uuid,
    profile: Profile,
    term: Terminal,
    cmd_tx: UnboundedSender<SessionCommand>,
    events_rx: UnboundedReceiver<SessionEvent>,
    status: TabStatus,
    host_key_warning: Option<String>,
    handle: Option<Arc<ClientHandle>>,
    view: TerminalView,
    mcp_controlled_by: BTreeSet<u64>,
    mcp_last_client: Option<String>,
    mcp_pulse_until: Option<Instant>,
    mcp_brave: bool,
    mcp_commands: VecDeque<AiCommandRecord>,
    mcp_history_open: bool,
}

impl Tab {
    fn is_mcp_controlled(&self) -> bool {
        !self.mcp_controlled_by.is_empty()
            || self.mcp_pulse_until.is_some_and(|t| Instant::now() < t)
    }

    fn mark_mcp(&mut self, conn_id: u64, client_label: &str) {
        if conn_id > 0 {
            self.mcp_controlled_by.insert(conn_id);
        }
        self.mcp_pulse_until = Some(Instant::now() + Duration::from_secs(4));
        if !client_label.trim().is_empty() {
            self.mcp_last_client = Some(client_label.to_string());
        }
    }
}

/// 独立的 SFTP 面板会话（在 SFTP 视图手动选择主机后建立，不随终端标签页自动启动）。
struct SftpSession {
    id: Uuid,
    profile: Profile,
    status: TabStatus,
    host_key_warning: Option<String>,
    ssh_cmd_tx: UnboundedSender<SessionCommand>,
    ssh_ev_rx: UnboundedReceiver<SessionEvent>,
    panel: SftpPanel,
    transfers: transfers::Queue,
    pending_drop: Option<(String, Vec<std::path::PathBuf>)>,
    cmd_tx: UnboundedSender<SftpRequest>,
    cmd_rx: Option<UnboundedReceiver<SftpRequest>>,
    ev_tx: Option<UnboundedSender<SftpResponse>>,
    ev_rx: UnboundedReceiver<SftpResponse>,
}

impl SftpSession {
    fn tree_modal(&mut self, ctx: &egui::Context) {
        if let Some(error) = self.panel.tree_error.take() {
            let modal = egui::Modal::new(Id::unique(("tree_failed", self.id))).show(ctx, |ui| {
                ui.set_width(480.);
                ui.heading("递归删除未完成");
                egui::ScrollArea::vertical()
                    .max_height(300.)
                    .show(ui, |ui| {
                        ui.label(&error);
                    });
                ui.button("关闭").clicked()
            });
            if !modal.inner && !modal.should_close() {
                self.panel.tree_error = Some(error);
            }
            return;
        }
        let Some(plan) = self.panel.tree.take() else {
            return;
        };
        if self.status != TabStatus::Connected || parent_remote(plan.root()) != self.panel.cwd {
            return;
        }
        let mut cancel = false;
        let mut confirm = false;
        let modal =
            egui::Modal::new(Id::unique(("delete_tree", self.id, plan.root()))).show(ctx, |ui| {
                ui.set_width(480.);
                ui.heading(format!("永久删除 {} 项？", plan.paths().len()));
                ui.label(self.profile.display_target());
                ui.strong(plan.root());
                ui.colored_label(
                    Palette::RED,
                    "包含以下全部子目录和文件，符号链接只删除链接本身。",
                );
                egui::ScrollArea::vertical()
                    .max_height(260.)
                    .show(ui, |ui| {
                        for (path, kind) in plan.paths() {
                            ui.label(format!("{kind} · {path}"));
                        }
                    });
                ui.horizontal(|ui| {
                    cancel = ui.button("取消").clicked();
                    confirm = ui
                        .add_enabled(
                            !self.panel.is_busy() && !self.transfers.active(),
                            egui::Button::new("确认永久删除"),
                        )
                        .clicked();
                });
            });
        if confirm {
            let _ = dispatch_sftp_session(self, SftpCommand::DeleteTree(plan));
        } else if !cancel && !modal.should_close() {
            self.panel.tree = Some(plan);
        }
    }

    fn matches_profile(&self, p: &Profile) -> bool {
        self.profile.id == p.id
            && self.profile.host == p.host
            && self.profile.port == p.port
            && self.profile.username == p.username
    }

    fn handle_response(&mut self, resp: SftpResponse) {
        if matches!(self.status, TabStatus::Failed(_) | TabStatus::Closed(_)) {
            return;
        }
        if resp.id == 0 && self.status == TabStatus::Connecting {
            match &resp.event {
                sftp::SftpEvent::Listed { .. } => self.status = TabStatus::Connected,
                sftp::SftpEvent::Error { message, .. } => {
                    self.status = TabStatus::Failed(message.clone());
                    let _ = self.ssh_cmd_tx.send(SessionCommand::Disconnect);
                }
                _ => {}
            }
        }
        self.transfers.receive(&resp);
        if let Some(follow) = self.panel.handle_response(resp) {
            let _ = dispatch_sftp_session(self, follow);
        }
    }
}

struct HostKeyPrompt {
    tab_id: Uuid,
    host: String,
    port: u16,
    fingerprint: String,
    reply: Option<HostKeyReply>,
    mismatch: bool,
}

/// 绑定本次控制调用和目标快照，审批后重新校验。
struct McpAuthPrompt {
    requested: Instant,
    target_key: Value,
    grant_key: Option<(u64, Uuid, String)>,
    tool: String,
    description: String,
    client_label: String,
    conn_id: u64,
    target_tab_id: Option<Uuid>,
    target_tab_name: Option<String>,
    args_pretty: String,
    call: control::ControlCall,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum McpAuthDecision {
    Allow,
    Timed,
    Inspect(usize),
    DenyAll,
    Deny,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasswordPromptTarget {
    Terminal,
    Sftp,
}

/// 连接前的密码输入请求（凭据不落盘，重启后需重新输入）。
struct PasswordPrompt {
    profile: Profile,
    target: PasswordPromptTarget,
    input: String,
    error: Option<String>,
    focus_requested: bool,
}

struct Toast {
    text: String,
    error: bool,
    at: Instant,
}

/// 本地目录项。
#[derive(Clone)]
struct LocalEntry {
    name: String,
    is_dir: bool,
    size: u64,
    modified: Option<std::time::SystemTime>,
}

/// 文件表格的排序列。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SortKey {
    Name,
    Modified,
    Size,
    Kind,
}

/// 排序状态：排序列 + 是否升序。
#[derive(Clone, Copy, Debug)]
struct SortState {
    key: SortKey,
    asc: bool,
}

impl Default for SortState {
    fn default() -> Self {
        SortState {
            key: SortKey::Name,
            asc: true,
        }
    }
}

impl SortState {
    /// 点击表头：同列切换升降序，换列则默认升序。
    fn toggle(&mut self, key: SortKey) {
        if self.key == key {
            self.asc = !self.asc;
        } else {
            self.key = key;
            self.asc = true;
        }
    }
}

/// 排序比较用的行键：(是否目录, 小写名称, 大小, 修改时间秒)。
type RowKey = (bool, String, u64, Option<u64>);

/// 比较两行：目录始终在前，其余按排序列比较；相等时按名称兜底。
fn compare_rows(a: &RowKey, b: &RowKey, sort: SortState) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let dir_ord = b.0.cmp(&a.0);
    if dir_ord != Ordering::Equal {
        return dir_ord;
    }
    let ord = match sort.key {
        SortKey::Name | SortKey::Kind => a.1.cmp(&b.1),
        SortKey::Modified => a.3.unwrap_or(u64::MAX).cmp(&b.3.unwrap_or(u64::MAX)),
        SortKey::Size => a.2.cmp(&b.2),
    };
    let ord = if sort.asc { ord } else { ord.reverse() };
    if ord == Ordering::Equal {
        a.1.cmp(&b.1)
    } else {
        ord
    }
}

/// 本地条目 → 排序键。
fn local_row_key(e: &LocalEntry) -> RowKey {
    let ts = e
        .modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    (e.is_dir, e.name.to_lowercase(), e.size, ts)
}

/// 远端条目 → 排序键。
fn remote_row_key(e: &sun_core::sftp::RemoteEntry) -> RowKey {
    (
        e.is_dir,
        e.name.to_lowercase(),
        e.size,
        e.modified.map(|t| t as u64),
    )
}

/// SFTP 页面里远端窗格的快照。
struct RemoteSnapshot {
    name: String,
    target: String,
    session_status: TabStatus,
    cwd: String,
    entries: Vec<sun_core::sftp::RemoteEntry>,
    selected: Option<usize>,
    loading: bool,
    error: Option<String>,
    status: Option<String>,
    progress: Option<(String, u64, u64)>,
}

enum TabAction {
    None,
    Reconnect,
    EditProfile,
}

enum CardAction {
    None,
    Connect,
    Edit,
    Delete,
}

enum TabClick {
    None,
    Activate,
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum McpSubTab {
    Server,
    Tools,
    Overview,
    Timeline,
    Clients,
    Policies,
    Audit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AuditStatusFilter {
    All,
    Ok,
    Err,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum McpManualFormat {
    HttpJson,
    SseJson,
    CodexToml,
    StdioJson,
}

/// 当前显示的页面。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Hosts,
    Sftp,
    Keychain,
    PortForwarding,
    Snippets,
    KnownHosts,
    Logs,
    Mcp,
    Workspace,
    Terminal,
}

/// 左侧导航项：(页面, 名称, 图标)。
type NavItem = (View, &'static str, fn(&Painter, Rect, Color32));

const NAV_ITEMS: [NavItem; 7] = [
    (View::Hosts, "主机", icons::hosts),
    (View::Keychain, "密钥", icons::key),
    (View::PortForwarding, "端口转发", icons::port_forward),
    (View::Snippets, "代码片段", icons::snippets),
    (View::KnownHosts, "已知主机", icons::shield),
    (View::Logs, "日志", icons::logs),
    (View::Mcp, "MCP", icons::mcp),
];

/// 应用主体。
pub struct SunApp {
    ctx: egui::Context,
    rt: tokio::runtime::Runtime,
    store: ProfileStore,
    tabs: Vec<Tab>,
    active: Option<usize>,
    editor: Option<ProfileEditor>,
    host_key_prompt: Option<HostKeyPrompt>,
    host_key_queue: VecDeque<HostKeyPrompt>,
    mcp_auth_prompt: Option<McpAuthPrompt>,
    listing_grants: std::collections::BTreeMap<u64, (Uuid, u64)>,
    jobs: VecDeque<jobs::CommandTask>,
    waits: Vec<jobs::Wait>,
    pairs: pairing::Pairings,
    launch: Option<timeline::Launch>,
    diagnostics: diagnostics::Diagnostics,
    privacy: privacy::Privacy,
    workspace: workspace::Workspace,
    templates: templates::Templates,
    snippets: snippets::Snippets,
    logs: logs::EventLog,
    mcp_paused: bool,
    mcp_auth_queue: VecDeque<McpAuthPrompt>,
    grants: std::collections::BTreeMap<(u64, Uuid, String), Instant>,
    password_prompt: Option<PasswordPrompt>,
    sidebar_search: String,
    toast: Option<Toast>,
    control: Option<ControlServer>,
    view: View,
    host_group_filter: Option<String>,
    terminal_theme: usize,
    terminal_font_size: f32,
    terminal_settings_open: bool,
    known_hosts_cache: Option<Vec<(String, String, String)>>,
    keychain_cache: Option<Vec<(String, u64)>>,
    sftp_local_dir: std::path::PathBuf,
    sftp_local_entries: Vec<LocalEntry>,
    sftp_local_selected: Option<usize>,
    sftp_local_loaded: bool,
    sftp_new_folder: bool,
    sftp_new_folder_name: String,
    sftp_confirm_delete: Option<String>,
    sftp_local_sort: SortState,
    sftp_remote_sort: SortState,
    sftp_session: Option<SftpSession>,
    sftp_selecting_host: bool,
    sftp_host_search: String,
    mcp_settings: McpSettings,
    mcp_sub_tab: McpSubTab,
    mcp_port_input: String,
    mcp_error: Option<String>,
    mcp_client_statuses: Option<Vec<(McpClientKind, Option<McpTransport>)>>,
    mcp_auto_transport: McpTransport,
    mcp_manual_format: McpManualFormat,
    mcp_tool_search: String,
    mcp_collapsed_groups: BTreeSet<String>,
    telemetry: Arc<ControlTelemetry>,
    mcp_audit_search: String,
    mcp_audit_status_filter: AuditStatusFilter,
    mcp_audit_conn_filter: Option<u64>,
    mcp_audit_expanded: Option<u64>,
    mcp_audit_reveal_expanded: bool,
    mcp_audit_collapsed_conns: BTreeSet<u64>,
    mcp_disconnected_collapsed: bool,
}

/// 先解析显式字段，避免同一地址下排在前面的账号抢先匹配。
fn quick_connect_profile(input: &str, profiles: &[Profile]) -> Result<(Profile, bool), String> {
    let q = input.strip_prefix("ssh ").unwrap_or(input).trim();
    let (user, addr) = match q.rsplit_once('@') {
        Some(("", _)) => return Err("请输入用户名".into()),
        Some((user, addr)) => (Some(user), addr),
        None => (None, q),
    };
    let parse_port = |raw: &str| {
        raw.parse::<u16>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| "端口必须是 1 到 65535 的整数".to_string())
    };
    let (host, port) = if let Some(ip) = addr.strip_prefix('[') {
        let (ip, suffix) = ip.split_once(']').ok_or("IPv6 地址缺少右括号")?;
        let port = if suffix.is_empty() {
            None
        } else {
            Some(parse_port(
                suffix.strip_prefix(':').ok_or("IPv6 端口格式错误")?,
            )?)
        };
        (ip, port)
    } else if addr.matches(':').count() == 1 {
        let (host, port) = addr.split_once(':').unwrap();
        (host, Some(parse_port(port)?))
    } else {
        (addr, None)
    };
    if host.trim().is_empty() {
        return Err("请输入主机地址或 user@hostname".into());
    }

    let mut matches = profiles.iter().filter(|p| {
        (p.host.eq_ignore_ascii_case(host)
            || (user.is_none() && port.is_none() && p.name.eq_ignore_ascii_case(q)))
            && user.is_none_or(|u| p.username == u)
            && port.is_none_or(|n| p.port == n)
    });
    if let Some(saved) = matches.next() {
        if matches.next().is_some() {
            return Err("匹配到多个主机配置，请指定用户名和端口或从列表选择".into());
        }
        return Ok((saved.clone(), true));
    }
    let mut profile = Profile::new(host, host, user.unwrap_or("root"));
    profile.port = port.unwrap_or(22);
    Ok((profile, false))
}

fn validate_ssh_port(value: &Value) -> Result<u16, String> {
    value
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .ok_or_else(|| "端口必须是 1 到 65535 的整数".to_string())
}

fn dispatch_sftp_session(sess: &mut SftpSession, cmd: SftpCommand) -> Result<(), String> {
    if sess.status != TabStatus::Connected {
        return Err("SFTP 尚未连接，请先选择并连接主机".into());
    }
    let is_listing = cmd.is_listing();
    let req = sess.panel.prepare_command(cmd);
    let req_id = req.id;
    let result = sess
        .cmd_tx
        .send(req)
        .map_err(|_| "SFTP 会话已关闭".to_string());
    if let Err(error) = &result {
        sess.panel.fail_command(req_id, is_listing, error.clone());
    }
    result
}

fn build_session_params(profile: &Profile) -> SessionParams {
    let (key_path, passphrase) = match &profile.auth {
        AuthMethod::PrivateKey {
            key_path,
            passphrase,
        } => (Some(key_path.clone()), passphrase.clone()),
        AuthMethod::Password => (None, None),
    };
    SessionParams {
        host: profile.host.clone(),
        port: profile.port,
        username: profile.username.clone(),
        password: profile.password.clone().filter(|p| !p.is_empty()),
        key_path,
        passphrase,
        cols: 80,
        rows: 24,
        known_hosts: std::env::var_os("SUN_SHELL_KNOWN_HOSTS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(known_hosts_path),
    }
}

fn build_profile_from_args(existing: Option<Profile>, args: &Value) -> Result<Profile, String> {
    let host = args
        .get("host")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "缺少 host 参数".to_string())?
        .to_string();
    let username = args
        .get("username")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let mut profile = existing.unwrap_or_else(|| {
        Profile::new(
            name.clone(),
            host.clone(),
            username.as_deref().unwrap_or("root"),
        )
    });
    if !name.trim().is_empty() {
        profile.name = name;
    }
    profile.host = host;
    if let Some(username) = username {
        profile.username = username;
    }
    if let Some(value) = args.get("port") {
        profile.port = validate_ssh_port(value)?;
    }
    if let Some(group) = args.get("group").and_then(|v| v.as_str()) {
        profile.group = Some(group.to_string()).filter(|g| !g.is_empty());
    }
    if let Some(color) = args.get("color").and_then(|v| v.as_str()) {
        profile.color = Some(color.to_string());
    }
    if let Some(save) = args.get("save_secret").and_then(|v| v.as_bool()) {
        profile.save_secret = save;
    }

    let auth_mode = match args.get("auth") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| "auth 必须是 \"password\" 或 \"private_key\"".to_string())?,
        ),
    };
    let key_path = match args.get("key_path") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .map(str::trim)
                .map(str::to_string)
                .ok_or_else(|| "key_path 必须是字符串".to_string())?,
        ),
    };
    let passphrase_arg = args.get("passphrase");
    let passphrase = passphrase_arg
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let password_arg = args.get("password");
    let password = password_arg
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty());

    match auth_mode {
        Some("password") => {
            if key_path.as_deref().is_some_and(|p| !p.is_empty()) {
                return Err("auth=password 时不能同时指定 key_path".into());
            }
            profile.auth = AuthMethod::Password;
            if password_arg.is_some() {
                profile.password = password;
            }
        }
        Some("private_key") => {
            let (existing_key, existing_passphrase) = match &profile.auth {
                AuthMethod::PrivateKey {
                    key_path,
                    passphrase,
                } => (Some(key_path.clone()), passphrase.clone()),
                AuthMethod::Password => (None, None),
            };
            let resolved_key = match key_path {
                Some(kp) if !kp.is_empty() => kp,
                Some(_) => return Err("私钥认证时 key_path 不能为空".into()),
                None => existing_key
                    .filter(|kp| !kp.is_empty())
                    .ok_or_else(|| "私钥认证需要提供 key_path".to_string())?,
            };
            let resolved_passphrase = if passphrase_arg.is_some() {
                passphrase
            } else {
                existing_passphrase
            };
            profile.password = None;
            profile.auth = AuthMethod::PrivateKey {
                key_path: resolved_key,
                passphrase: resolved_passphrase,
            };
        }
        Some(other) => {
            return Err(format!(
                "未知认证方式: {other}（支持 password / private_key）"
            ));
        }
        None => {
            if let Some(kp) = key_path {
                if kp.is_empty() {
                    return Err("key_path 不能为空；若要切回密码认证请传 auth=\"password\"".into());
                }
                profile.password = None;
                profile.auth = AuthMethod::PrivateKey {
                    key_path: kp,
                    passphrase,
                };
            } else {
                if password_arg.is_some() {
                    profile.password = password;
                }
                if passphrase_arg.is_some() {
                    if let AuthMethod::PrivateKey {
                        passphrase: slot, ..
                    } = &mut profile.auth
                    {
                        *slot = passphrase;
                    }
                }
            }
        }
    }

    Ok(profile)
}

impl SunApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = Self::with_store(
            cc.egui_ctx.clone(),
            ProfileStore::load(),
            McpSettings::load(),
        );
        let port = if control::env_control_forced() {
            Some(sun_core::control::control_port())
        } else {
            app.mcp_settings.enabled.then_some(app.mcp_settings.port)
        };
        if let Some(port) = port {
            match control::start_on_port(app.ctx.clone(), port, Arc::clone(&app.telemetry)) {
                Ok(srv) => app.control = Some(srv),
                Err(e) => {
                    eprintln!("[control] {e}");
                    app.mcp_error = Some(e);
                }
            }
        }

        // 测试钩子：启动时自动连接指定主机（按 id / 名称 / 主机地址匹配）。
        if let Ok(target) = std::env::var("SUN_SHELL_AUTOCONNECT") {
            let target = target.trim().to_string();
            if let Some(profile) = app
                .store
                .profiles()
                .iter()
                .find(|p| p.id == target || p.name == target || p.host == target)
                .cloned()
            {
                app.connect_profile(profile.clone());
                if std::env::var_os("SUN_SHELL_OPEN_SFTP").is_some() {
                    app.connect_sftp_profile(profile);
                    app.view = View::Sftp;
                }
            }
        }
        app
    }

    fn with_store(ctx: egui::Context, store: ProfileStore, mcp_settings: McpSettings) -> Self {
        theme::install(&ctx);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("sun-net")
            .build()
            .expect("创建 tokio 运行时失败");

        let telemetry = ControlTelemetry::new();
        let mcp_port_input = mcp_settings.port.to_string();
        SunApp {
            ctx,
            rt,
            store,
            tabs: Vec::new(),
            active: None,
            editor: None,
            host_key_prompt: None,
            host_key_queue: VecDeque::new(),
            mcp_auth_prompt: None,
            listing_grants: Default::default(),
            jobs: VecDeque::new(),
            waits: Vec::new(),
            pairs: Default::default(),
            launch: None,
            diagnostics: Default::default(),
            privacy: Default::default(),
            workspace: Default::default(),
            templates: Default::default(),
            snippets: Default::default(),
            logs: Default::default(),
            mcp_paused: false,
            mcp_auth_queue: VecDeque::new(),
            grants: Default::default(),
            password_prompt: None,
            sidebar_search: String::new(),
            toast: None,
            control: None,
            view: View::Hosts,
            host_group_filter: None,
            terminal_theme: 0,
            terminal_font_size: 14.0,
            terminal_settings_open: false,
            known_hosts_cache: None,
            keychain_cache: None,
            sftp_local_dir: dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/")),
            sftp_local_entries: Vec::new(),
            sftp_local_selected: None,
            sftp_local_loaded: false,
            sftp_new_folder: false,
            sftp_new_folder_name: String::new(),
            sftp_confirm_delete: None,
            sftp_local_sort: SortState::default(),
            sftp_remote_sort: SortState::default(),
            sftp_session: None,
            sftp_selecting_host: true,
            sftp_host_search: String::new(),
            mcp_settings,
            mcp_sub_tab: McpSubTab::Server,
            mcp_port_input,
            mcp_error: None,
            mcp_client_statuses: None,
            mcp_auto_transport: McpTransport::Http,
            mcp_manual_format: McpManualFormat::HttpJson,
            mcp_tool_search: String::new(),
            mcp_collapsed_groups: BTreeSet::new(),
            telemetry,
            mcp_audit_search: String::new(),
            mcp_audit_status_filter: AuditStatusFilter::All,
            mcp_audit_conn_filter: None,
            mcp_audit_expanded: None,
            mcp_audit_reveal_expanded: false,
            mcp_audit_collapsed_conns: BTreeSet::new(),
            mcp_disconnected_collapsed: false,
        }
    }

    fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    // ------------------------------------------------------------------
    // 连接管理
    // ------------------------------------------------------------------

    /// 打开新建 / 编辑主机抽屉，并注入已有分组列表（供分组下拉选择）。
    fn open_editor(&mut self, editor: ProfileEditor) {
        self.view = View::Hosts;
        self.editor = Some(editor.with_groups(self.store.all_groups()));
    }

    fn connect_profile(&mut self, profile: Profile) -> Uuid {
        // 发起连接后收起新建/编辑抽屉（进入终端视图时右侧不应再显示抽屉）。
        self.editor = None;
        // 发起新连接时收起之前遗留的密码输入框。
        self.password_prompt = None;
        // 密码认证但内存中没有密码（未保存或密钥不匹配无法解密）→ 弹窗询问。
        if matches!(profile.auth, AuthMethod::Password)
            && profile
                .password
                .as_deref()
                .map(|p| p.is_empty())
                .unwrap_or(true)
        {
            self.password_prompt = Some(PasswordPrompt {
                profile,
                target: PasswordPromptTarget::Terminal,
                input: String::new(),
                error: None,
                focus_requested: false,
            });
            return Uuid::nil();
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();

        let params = build_session_params(&profile);
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new({
            let ctx = self.ctx.clone();
            move || ctx.request_repaint()
        });
        self.rt
            .spawn(ssh::run_session(params, cmd_rx, ev_tx, notify));

        self.attach_tab(profile, cmd_tx, ev_rx)
    }

    fn attach_tab(
        &mut self,
        profile: Profile,
        cmd_tx: UnboundedSender<SessionCommand>,
        ev_rx: UnboundedReceiver<SessionEvent>,
    ) -> Uuid {
        let tab_id = Uuid::new_v4();
        self.tabs.push(Tab {
            access: Access::Open,
            id: tab_id,
            profile,
            term: Terminal::new(24, 80),
            cmd_tx,
            events_rx: ev_rx,
            status: TabStatus::Connecting,
            host_key_warning: None,
            handle: None,
            view: TerminalView::default(),
            mcp_controlled_by: BTreeSet::new(),
            mcp_last_client: None,
            mcp_pulse_until: None,
            mcp_brave: false,
            mcp_commands: VecDeque::new(),
            mcp_history_open: false,
        });
        self.active = Some(self.tabs.len() - 1);
        self.view = View::Terminal;
        tab_id
    }

    /// 在 SFTP 视图中手动选择主机并建立独立 SFTP 会话。
    fn connect_sftp_profile(&mut self, profile: Profile) -> Uuid {
        self.password_prompt = None;
        if matches!(profile.auth, AuthMethod::Password)
            && profile
                .password
                .as_deref()
                .map(|p| p.is_empty())
                .unwrap_or(true)
        {
            self.password_prompt = Some(PasswordPrompt {
                profile,
                target: PasswordPromptTarget::Sftp,
                input: String::new(),
                error: None,
                focus_requested: false,
            });
            return Uuid::nil();
        }

        self.disconnect_sftp();

        let (ssh_cmd_tx, ssh_cmd_rx) = mpsc::unbounded_channel();
        let (ssh_ev_tx, ssh_ev_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();

        let params = build_session_params(&profile);
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new({
            let ctx = self.ctx.clone();
            move || ctx.request_repaint()
        });
        self.rt
            .spawn(ssh::run_sftp_session(params, ssh_cmd_rx, ssh_ev_tx, notify));

        let sftp_id = Uuid::new_v4();
        self.sftp_session = Some(SftpSession {
            id: sftp_id,
            profile,
            status: TabStatus::Connecting,
            host_key_warning: None,
            ssh_cmd_tx,
            ssh_ev_rx,
            pending_drop: None,
            transfers: Default::default(),
            panel: SftpPanel::default(),
            cmd_tx,
            cmd_rx: Some(cmd_rx),
            ev_tx: Some(ev_tx),
            ev_rx,
        });
        self.sftp_selecting_host = false;
        self.sftp_new_folder = false;
        self.sftp_confirm_delete = None;
        sftp_id
    }

    fn disconnect_sftp(&mut self) {
        if let Some(old) = self.sftp_session.take() {
            self.logs.closed(&old.profile, "SFTP 断开", &old.status);
            self.cancel_host_key_prompts(old.id);
            let _ = old.ssh_cmd_tx.send(SessionCommand::Disconnect);
        }
        self.sftp_selecting_host = true;
        self.sftp_new_folder = false;
        self.sftp_confirm_delete = None;
    }

    fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(idx);
        self.logs.closed(&tab.profile, "SSH 断开", &tab.status);
        for j in self.jobs.iter_mut().filter(|j| j.tab == tab.id) {
            j.job.cancel();
        }
        self.cancel_host_key_prompts(tab.id);
        let _ = tab.cmd_tx.send(SessionCommand::Disconnect);
        // tab 被 drop 后，命令通道关闭，会话与 SFTP 任务会自行退出。
        match self.active {
            Some(a) if a == idx => {
                self.active = if self.tabs.is_empty() {
                    None
                } else {
                    Some(a.min(self.tabs.len() - 1))
                };
            }
            Some(a) if a > idx => self.active = Some(a - 1),
            _ => {}
        }
        if self.tabs.is_empty() {
            self.active = None;
            if self.view == View::Terminal {
                self.view = View::Hosts;
            }
        }
    }

    /// 关闭标签页时取消该会话尚未处理的主机密钥询问。
    fn cancel_host_key_prompts(&mut self, tab_id: Uuid) {
        if self
            .host_key_prompt
            .as_ref()
            .is_some_and(|prompt| prompt.tab_id == tab_id)
        {
            if let Some(mut prompt) = self.host_key_prompt.take() {
                if let Some(reply) = prompt.reply.take() {
                    let _ = reply.send(false);
                }
            }
        }

        let mut retained = VecDeque::with_capacity(self.host_key_queue.len());
        while let Some(mut prompt) = self.host_key_queue.pop_front() {
            if prompt.tab_id == tab_id {
                if let Some(reply) = prompt.reply.take() {
                    let _ = reply.send(false);
                }
            } else {
                retained.push_back(prompt);
            }
        }
        self.host_key_queue = retained;
    }

    /// 活动标签保留建立连接时的目标，编辑和重连时才读取新配置。
    fn save_profile(&mut self, profile: Profile) -> Result<Profile, String> {
        self.store
            .upsert_and_save(profile.clone())
            .map_err(|e| format!("保存配置失败：{e:#}"))?;
        self.toast("连接配置已保存", false);
        Ok(profile)
    }

    fn latest_profile(&self, snapshot: &Profile) -> Profile {
        self.store.get(&snapshot.id).unwrap_or(snapshot).clone()
    }

    // ------------------------------------------------------------------
    // 事件泵
    // ------------------------------------------------------------------

    fn pump_events(&mut self) {
        let ctx = self.ctx.clone();
        let rt = self.rt.handle().clone();
        let mut prompts: Vec<HostKeyPrompt> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();

        let active_conns = self.telemetry.active_conn_ids();
        let now = Instant::now();
        for tab in &mut self.tabs {
            tab.mcp_controlled_by
                .retain(|cid| active_conns.contains(cid));
            if tab.mcp_pulse_until.is_some_and(|t| now >= t) {
                tab.mcp_pulse_until = None;
            }
            let mut got_data = false;
            while let Ok(ev) = tab.events_rx.try_recv() {
                self.logs.connection(&tab.profile, &ev, false);
                match ev {
                    SessionEvent::HostKeyUnknown {
                        host,
                        port,
                        fingerprint,
                        reply,
                    } => {
                        // 测试钩子：设置 SUN_SHELL_AUTO_ACCEPT_HOSTKEY=1 时自动接受未知主机密钥。
                        if std::env::var_os("SUN_SHELL_AUTO_ACCEPT_HOSTKEY").is_some() {
                            let _ = reply.send(true);
                            continue;
                        }
                        prompts.push(HostKeyPrompt {
                            tab_id: tab.id,
                            host,
                            port,
                            fingerprint,
                            reply: Some(reply),
                            mismatch: false,
                        });
                    }
                    SessionEvent::HostKeyMismatch {
                        host,
                        port,
                        fingerprint,
                    } => {
                        prompts.push(HostKeyPrompt {
                            tab_id: tab.id,
                            host,
                            port,
                            fingerprint,
                            reply: None,
                            mismatch: true,
                        });
                    }
                    SessionEvent::HostKeyPersistError { message } => {
                        tab.host_key_warning = Some(message.clone());
                        warnings.push(message);
                    }
                    SessionEvent::Connected { handle } => {
                        tab.status = TabStatus::Connected;
                        tab.handle = Some(handle);
                    }
                    SessionEvent::Data(bytes) => {
                        tab.term.process(&bytes);
                        got_data = true;
                    }
                    SessionEvent::Closed { reason } => {
                        tab.status = TabStatus::Closed(reason);
                        tab.handle = None;
                    }
                    SessionEvent::Error(msg) => {
                        tab.status = TabStatus::Failed(msg);
                        tab.handle = None;
                    }
                }
            }
            if got_data && tab.is_mcp_controlled() {
                tab.term.scroll_to_bottom();
            }
        }

        if let Some(sess) = &mut self.sftp_session {
            while let Ok(ev) = sess.ssh_ev_rx.try_recv() {
                self.logs.connection(&sess.profile, &ev, true);
                match ev {
                    SessionEvent::HostKeyUnknown {
                        host,
                        port,
                        fingerprint,
                        reply,
                    } => {
                        if std::env::var_os("SUN_SHELL_AUTO_ACCEPT_HOSTKEY").is_some() {
                            let _ = reply.send(true);
                            continue;
                        }
                        prompts.push(HostKeyPrompt {
                            tab_id: sess.id,
                            host,
                            port,
                            fingerprint,
                            reply: Some(reply),
                            mismatch: false,
                        });
                    }
                    SessionEvent::HostKeyMismatch {
                        host,
                        port,
                        fingerprint,
                    } => {
                        prompts.push(HostKeyPrompt {
                            tab_id: sess.id,
                            host,
                            port,
                            fingerprint,
                            reply: None,
                            mismatch: true,
                        });
                    }
                    SessionEvent::HostKeyPersistError { message } => {
                        sess.host_key_warning = Some(message.clone());
                        warnings.push(message);
                    }
                    SessionEvent::Connected { handle } => {
                        // SSH 认证成功后仍需等待 SFTP 初始化及首次目录读取。
                        if let (Some(cmd_rx), Some(ev_tx)) = (sess.cmd_rx.take(), sess.ev_tx.take())
                        {
                            sess.panel.begin_init();
                            let notify: Arc<dyn Fn() + Send + Sync> = Arc::new({
                                let ctx = ctx.clone();
                                move || ctx.request_repaint()
                            });
                            rt.spawn(sftp::run_sftp(handle, cmd_rx, ev_tx, notify));
                        }
                    }
                    SessionEvent::Data(_) => {}
                    SessionEvent::Closed { reason } => {
                        if !matches!(sess.status, TabStatus::Failed(_)) {
                            sess.status = TabStatus::Closed(reason.clone());
                        }
                        sess.panel.loading = false;
                        sess.panel.operation_pending = false;
                        sess.panel.progress = None;
                        if sess.panel.error.is_none() {
                            sess.panel.error = Some(reason);
                        }
                    }
                    SessionEvent::Error(msg) => {
                        sess.status = TabStatus::Failed(msg.clone());
                        sess.panel.loading = false;
                        sess.panel.operation_pending = false;
                        sess.panel.progress = None;
                        sess.panel.error = Some(format!("连接失败：{msg}"));
                    }
                }
            }
            while let Ok(resp) = sess.ev_rx.try_recv() {
                self.logs.sftp(&sess.profile, &resp, sess.panel.operation);
                if let sftp::SftpEvent::Downloaded { local, .. } = &resp.event {
                    if local.parent() == Some(self.sftp_local_dir.as_path()) {
                        self.sftp_local_loaded = false;
                    }
                }
                sess.handle_response(resp);
            }
        }

        for p in prompts {
            self.host_key_queue.push_back(p);
        }
        for w in warnings {
            self.toast(w, true);
        }
    }

    // ------------------------------------------------------------------
    // 顶栏（应用 pill + 终端标签页）
    // ------------------------------------------------------------------

    fn top_bar(&mut self, ui: &mut Ui) {
        let mut goto_view: Option<View> = None;
        let mut activate: Option<usize> = None;
        let mut close: Option<usize> = None;
        let mut new_clicked = false;
        let mut top_action = TabAction::None;
        let mut disconnect = false;
        let mut toggle_dock = false;
        let mut toggle_window_brave = false;
        let mut privacy = false;
        let mut screenshot = false;

        // 空白区域可拖动窗口、双击切换最大化（macOS 全尺寸内容视图下的自绘顶栏）。
        let bar_rect = ui.max_rect();
        let drag_resp = ui.interact(
            bar_rect,
            ui.scope_id().with("topbar_drag"),
            Sense::click_and_drag(),
        );
        if drag_resp.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag_resp.double_clicked() {
            let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }

        let view = self.view;
        let active = self.active;
        let active_tab = active.and_then(|i| self.tabs.get(i));
        let active_profile = active_tab.map(|t| t.profile.clone());
        let active_status = active_tab.map(|t| t.status.clone());
        let active_win_brave = active_tab.is_some_and(|t| t.mcp_brave);
        let global_brave = self.mcp_settings.brave_mode;
        let tabs = &self.tabs;
        let dock_open = self.terminal_settings_open;

        ui.horizontal_centered(|ui| {
            // macOS：给原生红绿灯留出空间（位置由 set_traffic_lights_position 决定）。
            #[cfg(target_os = "macos")]
            ui.add_space(MAC_TRAFFIC_LIGHTS_W);

            // 应用级 pill：主机 / SFTP / 工作区
            if pill_button(ui, icons::hosts, "主机", view == View::Hosts).clicked() {
                goto_view = Some(View::Hosts);
            }
            if pill_button(ui, icons::folder, "SFTP", view == View::Sftp).clicked() {
                goto_view = Some(View::Sftp);
            }
            if pill_button(ui, icons::grid, "工作区", view == View::Workspace).clicked() {
                goto_view = Some(View::Workspace);
            }

            privacy = top_icon_button(ui, icons::shield, "隐私模式 · Ctrl/⌘ + Shift + P", false)
                .clicked();
            screenshot =
                top_icon_button(ui, icons::grid, "截图预览 · Ctrl/⌘ + Shift + S", false).clicked();
            // 分隔线
            ui.add_space(4.0);
            let (sep, _) = ui.allocate_exact_size(Vec2::new(1.0, 18.0), Sense::hover());
            ui.painter()
                .rect_filled(sep, 0.0, Color32::from_white_alpha(24));
            ui.add_space(4.0);

            // 终端标签页
            for (i, tab) in tabs.iter().enumerate() {
                let is_active = view == View::Terminal && active == Some(i);
                match tab_pill(ui, tab, is_active) {
                    TabClick::Activate => activate = Some(i),
                    TabClick::Close => close = Some(i),
                    TabClick::None => {}
                }
            }

            // 新建按钮
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
            let t = theme::anim(ui, "top_new_btn", resp.hovered());
            if t > 0.0 {
                ui.painter()
                    .rect_filled(rect, 6.0, Color32::from_white_alpha((t * 18.0) as u8));
            }
            icons::plus(
                ui.painter(),
                rect.shrink(8.0),
                theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, t),
            );
            if resp.on_hover_text("新建连接").clicked() {
                new_clicked = true;
            }

            // 右侧：会话操作 + 外观面板折叠按钮
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if view == View::Terminal {
                    // 最右上角：折叠 / 展开右侧外观面板
                    if top_icon_button(
                        ui,
                        icons::panel_right,
                        if dock_open {
                            "收起右侧面板"
                        } else {
                            "展开终端外观面板"
                        },
                        dock_open,
                    )
                    .clicked()
                    {
                        toggle_dock = true;
                    }

                    if let (Some(profile), Some(status)) = (&active_profile, &active_status) {
                        let can_disconnect =
                            matches!(status, TabStatus::Connecting | TabStatus::Connected);
                        ui.add_space(4.0);
                        // 断开
                        if can_disconnect {
                            if top_icon_button(ui, icons::power, "断开连接", false).clicked() {
                                disconnect = true;
                            }
                        } else {
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                            icons::power(
                                ui.painter(),
                                rect.shrink(6.0),
                                Palette::TEXT_FAINT.gamma_multiply(0.45),
                            );
                            resp.on_hover_text("连接已断开");
                        }
                        // 重新连接
                        if top_icon_button(ui, icons::refresh, "重新连接", false).clicked() {
                            top_action = TabAction::Reconnect;
                        }
                        // 编辑主机
                        if top_icon_button(ui, icons::pencil, "编辑主机", false).clicked() {
                            top_action = TabAction::EditProfile;
                        }
                        // 当前窗口 Brave 模式切换
                        if window_brave_pill(ui, active_win_brave, global_brave).clicked() {
                            toggle_window_brave = true;
                        }

                        ui.add_space(6.0);
                        let (dot, text) = match status {
                            TabStatus::Connecting => (Palette::AMBER, "连接中…"),
                            TabStatus::Connected => (Palette::GREEN, "已连接"),
                            TabStatus::Closed(_) => (Palette::TEXT_FAINT, "已结束"),
                            TabStatus::Failed(_) => (Palette::RED, "连接失败"),
                        };
                        ui.label(RichText::new(text).size(11.0).color(Palette::TEXT_FAINT));
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                        ui.painter().circle_filled(r.center(), 2.8, dot);
                        ui.label(
                            RichText::new(profile.display_target())
                                .size(11.5)
                                .color(Palette::TEXT_DIM),
                        );
                    }
                }
            });
        });

        if privacy {
            self.toggle_privacy();
        }
        if screenshot {
            self.request_shot(None);
        }
        if let Some(v) = goto_view {
            self.view = v;
        }
        if toggle_dock {
            self.terminal_settings_open = !self.terminal_settings_open;
        }
        if toggle_window_brave
            && !self.mcp_paused
            && self
                .active
                .and_then(|i| self.tabs.get(i))
                .is_some_and(|t| t.access == Access::Open)
        {
            if let Some(i) = active.filter(|i| *i < self.tabs.len()) {
                self.tabs[i].mcp_brave = !self.tabs[i].mcp_brave;
                let on = self.tabs[i].mcp_brave;
                if on {
                    let tid = self.tabs[i].id;
                    self.approve_tab_pending_mcp_auth(self.ctx.clone(), tid);
                }
                self.toast(
                    if on {
                        "已开启当前窗口 Brave 模式（该窗口 MCP 操作不再弹窗）"
                    } else {
                        "已关闭当前窗口 Brave 模式"
                    },
                    false,
                );
            }
        }
        if disconnect {
            if let Some(i) = active.filter(|i| *i < self.tabs.len()) {
                let _ = self.tabs[i].cmd_tx.send(SessionCommand::Disconnect);
            }
        }
        if let Some(i) = activate {
            self.active = Some(i);
            self.view = View::Terminal;
        }
        if let Some(i) = close {
            self.close_tab(i);
        }
        if new_clicked {
            self.open_editor(ProfileEditor::new());
        }
        match top_action {
            TabAction::Reconnect => {
                if let Some(i) = active.filter(|i| *i < self.tabs.len()) {
                    let profile = self.latest_profile(&self.tabs[i].profile);
                    self.close_tab(i);
                    self.connect_profile(profile);
                }
            }
            TabAction::EditProfile => {
                if let Some(profile) = active_profile {
                    self.open_editor(ProfileEditor::from_profile(&self.latest_profile(&profile)));
                }
            }
            TabAction::None => {}
        }
    }

    // ------------------------------------------------------------------
    // 左侧导航栏
    // ------------------------------------------------------------------

    fn nav_sidebar(&mut self, ui: &mut Ui) {
        // 与主机页头部搜索框（inner_margin top 12）齐平：面板 top 10 + 2 = 12，
        // 导航项高 36px（与搜索框同高），不做垂直收缩。
        ui.add_space(2.0);
        for (view, label, icon) in NAV_ITEMS {
            let active = self.view == view;
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::click());
            let t = theme::anim(ui, ("nav", label), resp.hovered());
            let painter = ui.painter_at(rect);
            let bg = if active {
                Palette::BG_SEARCH
            } else {
                Color32::from_white_alpha((t * 14.0) as u8)
            };
            if bg.a() > 0 {
                painter.rect_filled(rect, 8.0, bg);
            }
            let k = if active { 1.0 } else { t };
            let color = theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, k);
            let icon_rect = Rect::from_center_size(
                Pos2::new(rect.min.x + 17.0, rect.center().y),
                Vec2::splat(16.0),
            );
            icon(&painter, icon_rect, color);
            painter.text(
                Pos2::new(rect.min.x + 34.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                theme::font_medium(13.0),
                color,
            );
            if resp.on_hover_text(label).clicked() {
                self.view = view;
                match view {
                    View::KnownHosts => self.known_hosts_cache = None,
                    View::Keychain => self.keychain_cache = None,
                    View::Mcp => self.mcp_client_statuses = None,
                    _ => {}
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 中央区域分发
    // ------------------------------------------------------------------

    fn central(&mut self, ui: &mut Ui) {
        match self.view {
            View::Terminal => self.terminal_page(ui),
            View::Hosts => self.hosts_page(ui),
            View::Sftp => self.sftp_page(ui),
            View::Keychain => self.keychain_page(ui),
            View::KnownHosts => self.known_hosts_page(ui),
            View::Mcp => self.mcp_page(ui),
            View::PortForwarding => placeholder_page(
                ui,
                "端口转发",
                "本地 / 远程 / 动态端口转发与隧道管理",
                icons::port_forward,
            ),
            View::Snippets => self.snippets_page(ui),
            View::Logs => self.logs.ui(ui),
            View::Workspace if self.templates.open => self.templates_ui(ui),
            View::Workspace => self.workspace_ui(ui),
        }
    }

    // ------------------------------------------------------------------
    // 主机视图（工具栏 + 分组网格 + 主机网格）
    // ------------------------------------------------------------------

    fn hosts_page(&mut self, ui: &mut Ui) {
        if let Some(error) = self.store.load_error() {
            ui.colored_label(Palette::RED, error);
        }
        let mut new_clicked = false;
        let mut quick_connect: Option<String> = None;

        // ---------- 头部色带：搜索框 + 工具栏（与侧栏同色） ----------
        Frame::new()
            .fill(Palette::BG_SIDEBAR)
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                // 搜索 / 快速连接（36px 高、左右内边距 10、占位符 13px #8E91A5）
                let search_w = ui.available_width();
                let can_connect = !self.sidebar_search.trim().is_empty();
                let btn_w = 68.0;
                Frame::new()
                    .fill(Palette::BG_SEARCH)
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(10, 0))
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(search_w - 20.0, 36.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                // 搜索框占位符比抽屉输入框更亮（浅色底上 #8E91A5）
                                ui.visuals_mut().weak_text_color = Some(Palette::PLACEHOLDER_LIGHT);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.sidebar_search)
                                        .frame(Frame::new().inner_margin(Margin::symmetric(0, 4)))
                                        .hint_text(
                                            RichText::new("查找主机或输入 ssh user@hostname...")
                                                .font(FontId::proportional(13.0)),
                                        )
                                        .font(FontId::proportional(13.0))
                                        .text_color(Palette::TEXT)
                                        .desired_width(search_w - 20.0 - btn_w - 8.0),
                                );
                                let kind = if can_connect {
                                    ActionKind::Primary
                                } else {
                                    ActionKind::Disabled
                                };
                                let btn = action_button_radius(ui, "连接", btn_w, 24.0, kind, 6.0);
                                if btn.clicked() && can_connect {
                                    quick_connect = Some(self.sidebar_search.trim().to_string());
                                }
                            },
                        );
                    });
                ui.add_space(10.0);

                // 工具栏
                ui.horizontal(|ui| {
                    if new_host_button(ui).clicked() {
                        new_clicked = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // 黄色「＋」新建按钮
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                        let t = theme::anim(ui, "new_host_yellow", resp.hovered());
                        let fill = theme::lerp_color(
                            Palette::YELLOW,
                            Color32::from_rgb(0xFF, 0xDC, 0x4D),
                            t,
                        );
                        ui.painter().rect_filled(rect, 8.0, fill);
                        icons::plus(
                            ui.painter(),
                            rect.shrink(8.0),
                            Color32::from_rgb(0x1E, 0x1A, 0x05),
                        );
                        if resp.on_hover_text("新建主机").clicked() {
                            new_clicked = true;
                        }
                        ui.add_space(6.0);
                        // 分组数按顶层分组统计（嵌套子分组不重复计数）。
                        let groups = self
                            .store
                            .all_groups()
                            .iter()
                            .filter(|g| !g.contains('/'))
                            .count();
                        ui.label(
                            RichText::new(format!(
                                "{} 台主机 · {} 个分组",
                                self.store.profiles().len(),
                                groups
                            ))
                            .size(11.5)
                            .color(Palette::TEXT_SUB),
                        );
                    });
                });
            });

        // ---------- 数据准备 ----------
        let filter = self.sidebar_search.trim().to_lowercase();
        let mut matched: Vec<Profile> = Vec::new();
        for p in self.store.profiles() {
            if !filter.is_empty() {
                let hay = format!(
                    "{} {} {} {}",
                    p.name.to_lowercase(),
                    p.host.to_lowercase(),
                    p.username.to_lowercase(),
                    p.display_target().to_lowercase()
                );
                if !hay.contains(&filter) {
                    continue;
                }
            }
            matched.push(p.clone());
        }
        // 分组路径树：把 `生产/Web` 拆出所有祖先路径（`生产`、`生产/Web`），用于嵌套展示。
        let mut group_paths: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for p in &matched {
            let Some(raw) = p.group.as_deref() else {
                continue;
            };
            let norm = normalize_group(raw);
            if norm.is_empty() {
                continue;
            }
            let parts: Vec<&str> = norm.split('/').collect();
            let mut acc = String::new();
            for part in parts {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(part);
                group_paths.insert(acc.clone());
            }
        }
        // 某个分组（含其所有子分组）下的主机数。
        let count_in = |path: &str| -> usize {
            matched
                .iter()
                .filter(|p| {
                    p.group
                        .as_deref()
                        .map(|g| group_within(g, path))
                        .unwrap_or(false)
                })
                .count()
        };
        // 某个分组的直接子分组数。
        let sub_count = |path: &str| -> usize {
            group_paths
                .iter()
                .filter(|g| group_parent(g).as_deref() == Some(path))
                .count()
        };
        let group_filter = self.host_group_filter.clone();
        let visible: Vec<Profile> = match &group_filter {
            // 嵌套分组：筛选包含其所有子分组下的主机。
            Some(g) => matched
                .iter()
                .filter(|p| {
                    p.group
                        .as_deref()
                        .map(|hg| group_within(hg, g))
                        .unwrap_or(false)
                })
                .cloned()
                .collect(),
            None => matched.clone(),
        };
        // 当前展示的分组卡片：未筛选时为顶层分组；筛选某个分组时为它的直接子分组。
        let shown_groups: Vec<(String, usize, usize)> = match &group_filter {
            None => group_paths
                .iter()
                .filter(|g| group_depth(g) == 1)
                .map(|g| (g.clone(), count_in(g), sub_count(g)))
                .collect(),
            Some(g) => group_paths
                .iter()
                .filter(|p| group_parent(p).as_deref() == Some(g.as_str()))
                .map(|p| (p.clone(), count_in(p), sub_count(p)))
                .collect(),
        };
        let has_profiles = !self.store.profiles().is_empty();

        let mut connect: Option<Profile> = None;
        let mut edit: Option<Profile> = None;
        let mut delete: Option<String> = None;
        let mut new_group_filter: Option<Option<String>> = None;

        // ---------- 内容区 ----------
        Frame::new()
            .inner_margin(Margin::symmetric(16, 0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("hosts_grid")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.add_space(14.0);
                        if !has_profiles {
                            ui.add_space(72.0);
                            ui.vertical_centered(|ui| {
                                let (rect, _) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
                                icons::sun(
                                    ui.painter(),
                                    rect.center(),
                                    17.0,
                                    Palette::AMBER,
                                    Palette::AMBER.gamma_multiply(0.85),
                                );
                                ui.add_space(12.0);
                                ui.label(theme::semibold("还没有保存的主机", 16.0, Palette::TEXT));
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(
                                        "点击「新建主机」添加第一台服务器，或在搜索框输入 ssh user@hostname 快速连接",
                                    )
                                    .size(12.5)
                                    .color(Palette::TEXT_SUB),
                                );
                                ui.add_space(16.0);
                                if action_button(ui, "新建连接", 112.0, 34.0, ActionKind::Primary).clicked() {
                                    new_clicked = true;
                                }
                            });
                            return;
                        }

                        let gap = 12.0;
                        let avail = ui.available_width();
                        let cols = (((avail + gap) / (340.0 + gap)).floor() as usize).clamp(1, 4);
                        let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).floor().max(220.0);

                        // 分组卡片（未筛选：顶层分组；已筛选：当前分组的直接子分组，可继续下钻）
                        if !shown_groups.is_empty() {
                            ui.horizontal(|ui| {
                                let title = if group_filter.is_some() { "子分组" } else { "分组" };
                                ui.label(theme::semibold(title, 13.0, Palette::TEXT));
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(format!("{}", shown_groups.len()))
                                        .size(11.5)
                                        .color(Palette::TEXT_FAINT),
                                );
                            });
                            ui.add_space(8.0);
                            for chunk in shown_groups.chunks(cols) {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    for (path, count, subs) in chunk {
                                        let selected = group_filter.as_deref() == Some(path.as_str());
                                        let label = group_leaf(path);
                                        if group_card(
                                            ui,
                                            label,
                                            path,
                                            *count,
                                            *subs,
                                            selected,
                                            Vec2::new(card_w, 60.0),
                                        )
                                        .clicked()
                                        {
                                            new_group_filter =
                                                Some(if selected { None } else { Some(path.clone()) });
                                        }
                                    }
                                });
                                ui.add_space(gap);
                            }
                            ui.add_space(8.0);
                        }

                        // 主机卡片
                        ui.horizontal(|ui| {
                            ui.label(theme::semibold("主机", 13.0, Palette::TEXT));
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(format!("{}", visible.len()))
                                    .size(11.5)
                                    .color(Palette::TEXT_FAINT),
                            );
                            if let Some(g) = &group_filter {
                                ui.add_space(6.0);
                                let label = format!("分组: {}", g.replace('/', " › "));
                                let w = text_width_est(&label, 11.0) + 30.0;
                                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
                                let painter = ui.painter();
                                painter.rect_filled(rect, 6.0, Palette::ACCENT_SOFT);
                                painter.text(
                                    Pos2::new(rect.min.x + 8.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    label,
                                    theme::font_medium(11.0),
                                    Palette::ACCENT_HOVER,
                                );
                                icons::close(
                                    painter,
                                    Rect::from_center_size(
                                        Pos2::new(rect.max.x - 10.0, rect.center().y),
                                        Vec2::splat(9.0),
                                    ),
                                    Palette::ACCENT_HOVER,
                                );
                                if resp.on_hover_text("清除筛选").clicked() {
                                    new_group_filter = Some(None);
                                }
                            }
                        });
                        ui.add_space(8.0);

                        if visible.is_empty() {
                            ui.add_space(24.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("没有匹配的主机").size(12.5).color(Palette::TEXT_FAINT));
                            });
                            return;
                        }
                        for chunk in visible.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for profile in chunk {
                                    match host_grid_card(ui, profile, Vec2::new(card_w, 60.0)) {
                                        CardAction::Connect => connect = Some(profile.clone()),
                                        CardAction::Edit => edit = Some(profile.clone()),
                                        CardAction::Delete => delete = Some(profile.id.clone()),
                                        CardAction::None => {}
                                    }
                                }
                            });
                            ui.add_space(gap);
                        }
                        ui.add_space(10.0);
                    });
            });

        if new_clicked {
            self.open_editor(ProfileEditor::new());
        }
        if let Some(q) = quick_connect {
            self.handle_quick_connect(&q);
        }
        if let Some(g) = new_group_filter {
            self.host_group_filter = g;
        }
        if let Some(p) = connect {
            self.connect_profile(p);
        }
        if let Some(p) = edit {
            self.open_editor(ProfileEditor::from_profile(&p));
        }
        if let Some(id) = delete {
            if let Err(e) = self.store.remove_and_save(&id) {
                self.toast(format!("保存配置失败：{e}"), true);
            } else {
                self.toast("主机已删除", false);
            }
        }
    }

    /// 快速连接：匹配已保存主机则直接连接；否则解析 `[user@]host[:port]` 并打开新建面板预填。
    fn handle_quick_connect(&mut self, input: &str) {
        let q = input.trim();
        if q.is_empty() {
            return;
        }
        match quick_connect_profile(q, self.store.profiles()) {
            Ok((profile, true)) => {
                self.sidebar_search.clear();
                self.connect_profile(profile);
            }
            Ok((profile, false)) => {
                let mut editor = ProfileEditor::from_profile(&profile);
                editor.is_new = true;
                self.open_editor(editor);
                self.sidebar_search.clear();
            }
            Err(error) => self.toast(error, true),
        }
    }

    // ------------------------------------------------------------------
    // 终端视图（全宽终端 + 外观抽屉 + SFTP 面板）
    // ------------------------------------------------------------------

    fn terminal_page(&mut self, ui: &mut Ui) {
        let Some(active) = self.active.filter(|i| *i < self.tabs.len()) else {
            self.view = View::Hosts;
            return;
        };

        // 右侧：外观设置抽屉（由顶栏最右上角的面板按钮折叠/展开）
        if self.terminal_settings_open {
            egui::Panel::right("term_settings")
                .resizable(false)
                .exact_size(240.0)
                .show_separator_line(true)
                .frame(
                    Frame::new()
                        .fill(Palette::BG_PANEL)
                        .inner_margin(Margin::symmetric(12, 12)),
                )
                .show(ui, |ui| self.terminal_settings_ui(ui));
        }

        // 终端占满剩余区域（MCP 接管时展示实时指令条 + 边框特效）
        let outer_rect = ui.available_rect_before_wrap();
        let mut toggle_brave = false;
        let mut access = None;
        let mut interrupt = false;
        {
            let theme_idx = self.terminal_theme.min(TERM_THEMES.len() - 1);
            let theme = &TERM_THEMES[theme_idx];
            let font_size = &mut self.terminal_font_size;
            let tab = &mut self.tabs[active];
            let connected = tab.status == TabStatus::Connected;
            let mcp_active = tab.is_mcp_controlled();
            let show_mcp_bar = self.control.is_some()
                || self.mcp_paused
                || tab.access != Access::Open
                || mcp_active
                || tab.mcp_brave
                || !tab.mcp_commands.is_empty();

            ui.push_id(tab.id, |ui| {
                if show_mcp_bar {
                    let bar_bg = if mcp_active {
                        Color32::from_rgb(0x13, 0x1D, 0x33)
                    } else {
                        Color32::from_rgb(0x16, 0x19, 0x2B)
                    };
                    Frame::new()
                        .fill(bar_bg)
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.set_width((ui.available_width()).max(120.0));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (br, _) =
                                    ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                                let accent = if tab.mcp_brave {
                                    Palette::AMBER
                                } else if mcp_active {
                                    Palette::CYAN
                                } else {
                                    Palette::TEXT_SUB
                                };
                                icons::bot(ui.painter(), br, accent);
                                let status_text = if self.mcp_paused {
                                    "AI 全局已暂停".into()
                                } else if tab.access == Access::Revoked {
                                    "已收回 AI 权限".into()
                                } else if tab.access == Access::Paused {
                                    "AI 已暂停".into()
                                } else if mcp_active {
                                    match &tab.mcp_last_client {
                                        Some(c) => format!("MCP 控制中 · {c}"),
                                        None => "MCP 控制中".to_string(),
                                    }
                                } else if tab.mcp_brave {
                                    "当前窗口 Brave 模式".to_string()
                                } else {
                                    "AI 待命".to_string()
                                };
                                ui.label(theme::semibold(status_text, 12.0, accent));

                                if let Some(latest) = tab.mcp_commands.front() {
                                    let (sep, _) = ui
                                        .allocate_exact_size(Vec2::new(1.0, 14.0), Sense::hover());
                                    ui.painter().rect_filled(sep, 0.0, Palette::BORDER);
                                    ui.label(
                                        RichText::new(format!(
                                            "[{}] > {}",
                                            latest.time.format("%H:%M:%S"),
                                            single_line_preview(&latest.command, 56)
                                        ))
                                        .font(FontId::monospace(11.5))
                                        .color(Palette::TEXT),
                                    );
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                if !self.mcp_paused {
                                    let label = match tab.access {
                                        Access::Open => "暂停 AI",
                                        Access::Paused => "恢复 AI",
                                        Access::Revoked => "重新授权 AI",
                                    };
                                    if small_button(ui, label, true).clicked() {
                                        access = Some(if tab.access == Access::Open {
                                            Access::Paused
                                        } else {
                                            Access::Open
                                        });
                                    }
                                    if tab.access != Access::Revoked
                                        && small_button(ui, "收回权限", true).clicked()
                                    {
                                        access = Some(Access::Revoked);
                                    }
                                }
                                if small_button(ui, "中断 Ctrl+C", connected)
                                    .on_hover_text(
                                        "暂停本窗口并向交互终端发送一次 Ctrl+C，不能保证进程退出",
                                    )
                                    .clicked()
                                {
                                    interrupt = true;
                                }
                                if tab.access == Access::Open && !self.mcp_paused {
                                    let brave_lbl = if tab.mcp_brave {
                                        "窗口 Brave: 开"
                                    } else {
                                        "窗口 Brave: 关"
                                    };
                                    if small_button(ui, brave_lbl, true).clicked() {
                                        toggle_brave = true;
                                    }
                                }
                                if !tab.mcp_commands.is_empty() {
                                    let hist_lbl = if tab.mcp_history_open {
                                        format!("收起记录 ({})", tab.mcp_commands.len())
                                    } else {
                                        format!("AI 命令流 ({})", tab.mcp_commands.len())
                                    };
                                    if small_button(ui, &hist_lbl, true).clicked() {
                                        tab.mcp_history_open = !tab.mcp_history_open;
                                    }
                                }
                            });

                            if tab.mcp_history_open && !tab.mcp_commands.is_empty() {
                                ui.add_space(6.0);
                                Frame::new()
                                    .fill(Palette::BG_PANEL)
                                    .stroke(Stroke::new(1.0, Palette::BORDER))
                                    .corner_radius(6.0)
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_width((ui.available_width()).max(120.0));
                                        egui::ScrollArea::vertical()
                                            .id_salt(("tab_ai_cmds", tab.id))
                                            .max_height(130.0)
                                            .auto_shrink([false, true])
                                            .show(ui, |ui| {
                                                for rec in &tab.mcp_commands {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(
                                                                rec.time
                                                                    .format("%H:%M:%S%.3f")
                                                                    .to_string(),
                                                            )
                                                            .font(FontId::monospace(11.0))
                                                            .color(Palette::TEXT_FAINT),
                                                        );
                                                        ui.label(
                                                            RichText::new(&rec.client_label)
                                                                .size(11.0)
                                                                .color(Palette::CYAN),
                                                        );
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "> {}{}",
                                                                rec.command,
                                                                if rec.enter {
                                                                    ""
                                                                } else {
                                                                    " (无回车)"
                                                                }
                                                            ))
                                                            .font(FontId::monospace(11.5))
                                                            .color(Palette::TEXT),
                                                        );
                                                    });
                                                }
                                            });
                                    });
                            }
                        });
                }

                Frame::new().fill(theme.bg).show(ui, |ui| {
                    if tab
                        .view
                        .show(ui, &mut tab.term, &tab.cmd_tx, connected, font_size, theme)
                        && tab.access == Access::Open
                        && (mcp_active || tab.mcp_brave || tab.mcp_last_client.is_some())
                    {
                        access = Some(Access::Paused);
                    }
                });
            });

            if mcp_active {
                let time = ui.ctx().input(|i| i.time);
                let pulse = ((time * 3.2).sin() * 0.5 + 0.5) as f32;
                let base_color = if tab.mcp_brave {
                    Palette::AMBER
                } else {
                    theme::lerp_color(Palette::ACCENT, Palette::CYAN, pulse)
                };
                let painter = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Foreground,
                    Id::unique(("mcp_border_fx", tab.id)),
                ));
                let fx_rect = outer_rect.shrink(1.0);
                // 外层呼吸柔光 + 内层锐利边框 + 四角 L 形科技角标
                painter.rect_stroke(
                    fx_rect,
                    2.0,
                    Stroke::new(4.0, base_color.gamma_multiply(0.18 + pulse * 0.14)),
                    StrokeKind::Inside,
                );
                painter.rect_stroke(
                    fx_rect,
                    2.0,
                    Stroke::new(1.5, base_color.gamma_multiply(0.75 + pulse * 0.25)),
                    StrokeKind::Inside,
                );
                let arm = 14.0;
                let corner_stroke = Stroke::new(2.2, base_color);
                let (l, t, r, b) = (fx_rect.min.x, fx_rect.min.y, fx_rect.max.x, fx_rect.max.y);
                for seg in [
                    [Pos2::new(l, t + arm), Pos2::new(l, t)],
                    [Pos2::new(l, t), Pos2::new(l + arm, t)],
                    [Pos2::new(r - arm, t), Pos2::new(r, t)],
                    [Pos2::new(r, t), Pos2::new(r, t + arm)],
                    [Pos2::new(l, b - arm), Pos2::new(l, b)],
                    [Pos2::new(l, b), Pos2::new(l + arm, b)],
                    [Pos2::new(r - arm, b), Pos2::new(r, b)],
                    [Pos2::new(r, b - arm), Pos2::new(r, b)],
                ] {
                    painter.line_segment(seg, corner_stroke);
                }
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
        }
        if toggle_brave {
            let tab = &mut self.tabs[active];
            tab.mcp_brave = !tab.mcp_brave;
            let on = tab.mcp_brave;
            let tid = tab.id;
            if on {
                self.approve_tab_pending_mcp_auth(self.ctx.clone(), tid);
            }
            self.toast(
                if on {
                    "已开启当前窗口 Brave 模式"
                } else {
                    "已关闭当前窗口 Brave 模式"
                },
                false,
            );
        }
        if let Some(next) = access {
            self.set_access(active, next);
        }
        if interrupt {
            self.interrupt_tab(active);
        }
    }

    /// 终端外观抽屉：字号 + 主题列表（带缩略预览）。
    fn terminal_settings_ui(&mut self, ui: &mut Ui) {
        // 标题
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            icons::palette(ui.painter(), rect, Palette::TEXT_DIM);
            ui.add_space(2.0);
            ui.label(theme::semibold("终端外观", 13.5, Palette::TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
                let t = theme::anim(ui, "dock_close", resp.hovered());
                if t > 0.0 {
                    ui.painter().rect_filled(
                        rect,
                        6.0,
                        Color32::from_white_alpha((t * 18.0) as u8),
                    );
                }
                icons::close(
                    ui.painter(),
                    rect.shrink(6.0),
                    theme::lerp_color(Palette::TEXT_FAINT, Palette::TEXT, t),
                );
                if resp.on_hover_text("关闭").clicked() {
                    self.terminal_settings_open = false;
                }
            });
        });
        ui.add_space(12.0);

        // 字号（− 14 + 步进器）
        ui.horizontal(|ui| {
            ui.label(RichText::new("字号").size(12.5).color(Palette::TEXT_SUB));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let w = 96.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::hover());
                ui.painter()
                    .rect_filled(rect, 7.0, Color32::from_rgb(0x23, 0x27, 0x3A));
                let seg = w / 3.0;
                let minus_rect = Rect::from_min_size(rect.min, Vec2::new(seg, rect.height()));
                let plus_rect = Rect::from_min_size(
                    Pos2::new(rect.max.x - seg, rect.min.y),
                    Vec2::new(seg, rect.height()),
                );
                let minus = ui.interact(minus_rect, ui.scope_id().with("fs_minus"), Sense::click());
                let plus = ui.interact(plus_rect, ui.scope_id().with("fs_plus"), Sense::click());
                if minus.hovered() {
                    ui.painter().rect_filled(
                        minus_rect.shrink(2.0),
                        5.0,
                        Color32::from_white_alpha(14),
                    );
                }
                if plus.hovered() {
                    ui.painter().rect_filled(
                        plus_rect.shrink(2.0),
                        5.0,
                        Color32::from_white_alpha(14),
                    );
                }
                let painter = ui.painter();
                let c = minus_rect.center();
                painter.line_segment(
                    [Pos2::new(c.x - 4.5, c.y), Pos2::new(c.x + 4.5, c.y)],
                    Stroke::new(1.6, Palette::TEXT_DIM),
                );
                let c = plus_rect.center();
                painter.line_segment(
                    [Pos2::new(c.x - 4.5, c.y), Pos2::new(c.x + 4.5, c.y)],
                    Stroke::new(1.6, Palette::TEXT_DIM),
                );
                painter.line_segment(
                    [Pos2::new(c.x, c.y - 4.5), Pos2::new(c.x, c.y + 4.5)],
                    Stroke::new(1.6, Palette::TEXT_DIM),
                );
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{:.0}", self.terminal_font_size),
                    theme::font_medium(12.5),
                    Palette::TEXT,
                );
                if minus.clicked() {
                    self.terminal_font_size = (self.terminal_font_size - 1.0).max(9.0);
                }
                if plus.clicked() {
                    self.terminal_font_size = (self.terminal_font_size + 1.0).min(28.0);
                }
            });
        });
        ui.add_space(12.0);
        let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter()
            .rect_filled(sep, 0.0, Color32::from_rgb(0x25, 0x29, 0x3C));
        ui.add_space(10.0);
        ui.label(RichText::new("主题").size(12.5).color(Palette::TEXT_SUB));
        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .id_salt("theme_list")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                for (i, t) in TERM_THEMES.iter().enumerate() {
                    let selected = self.terminal_theme == i;
                    let (rect, resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 48.0), Sense::click());
                    let hover = theme::anim(ui, ("theme_row", i), resp.hovered());
                    let painter = ui.painter_at(rect);
                    if selected {
                        painter.rect_filled(rect, 8.0, Color32::from_rgb(0x23, 0x27, 0x3B));
                    } else if hover > 0.0 {
                        painter.rect_filled(
                            rect,
                            8.0,
                            Color32::from_white_alpha((hover * 10.0) as u8),
                        );
                    }
                    // 缩略预览：主题底色 + 几条模拟文本
                    let thumb = Rect::from_min_size(
                        Pos2::new(rect.min.x + 8.0, rect.center().y - 16.0),
                        Vec2::new(52.0, 32.0),
                    );
                    painter.rect_filled(thumb, 4.0, t.bg);
                    painter.rect_stroke(
                        thumb,
                        4.0,
                        Stroke::new(1.0, Color32::from_white_alpha(24)),
                        StrokeKind::Inside,
                    );
                    let line_colors = [t.ansi[2], t.ansi[4], t.ansi[3], t.fg];
                    let line_widths = [30.0_f32, 20.0, 34.0, 14.0];
                    for k in 0..4 {
                        let y = thumb.min.y + 6.0 + k as f32 * 5.4;
                        painter.rect_filled(
                            Rect::from_min_size(
                                Pos2::new(thumb.min.x + 6.0, y),
                                Vec2::new(line_widths[k], 2.6),
                            ),
                            1.3,
                            line_colors[k],
                        );
                    }
                    painter.text(
                        Pos2::new(thumb.max.x + 10.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        t.name,
                        theme::font_medium(12.5),
                        if selected {
                            Palette::GREEN
                        } else {
                            theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, hover)
                        },
                    );
                    if resp.clicked() {
                        self.terminal_theme = i;
                    }
                }
            });
    }

    // ------------------------------------------------------------------
    // SFTP 视图（双栏：本地 | 远端）
    // ------------------------------------------------------------------

    fn sftp_page(&mut self, ui: &mut Ui) {
        if let Some(sess) = &mut self.sftp_session {
            sess.transfers.ui(ui, sess.status == TabStatus::Connected);
        }
        if !self.sftp_local_loaded {
            self.refresh_local();
        }

        let connected = self
            .sftp_session
            .as_ref()
            .is_some_and(|s| s.status == TabStatus::Connected);
        let selecting_host = self.sftp_session.is_none() || self.sftp_selecting_host;

        // 远端快照（避免长时间借用 sftp_session）
        let remote = self.sftp_session.as_ref().map(|s| RemoteSnapshot {
            name: if s.profile.name.trim().is_empty() {
                s.profile.host.clone()
            } else {
                s.profile.name.clone()
            },
            target: s.profile.display_target(),
            session_status: s.status.clone(),
            cwd: s.panel.cwd.clone(),
            entries: s.panel.entries.clone(),
            selected: s.panel.selected,
            loading: s.panel.loading,
            error: s.panel.error.clone(),
            status: s.panel.status.clone(),
            progress: s
                .panel
                .progress
                .as_ref()
                .map(|p| (p.label.clone(), p.done, p.total)),
        });
        // 本地快照
        let local_dir = self.sftp_local_dir.clone();
        let local_entries = self.sftp_local_entries.clone();
        let local_selected = self.sftp_local_selected;

        let session_id = self.sftp_session.as_ref().map(|s| s.id);
        let can_edit = connected
            && self
                .sftp_session
                .as_ref()
                .is_some_and(|s| !s.panel.is_busy());
        let mut local_select: Option<usize> = None;
        let mut local_enter: Option<String> = None;
        let mut local_goto: Option<std::path::PathBuf> = None;
        let mut local_up = false;
        let mut local_refresh = false;
        let mut remote_cmds: Vec<SftpCommand> = Vec::new();
        let mut remote_select: Option<usize> = None;
        let mut remote_goto: Option<String> = None;
        let mut toggle_new_folder = false;
        let mut confirm_delete: Option<String> = None;
        let mut rename = None;
        let mut upload_local: Option<(std::path::PathBuf, String)> = None;
        let mut local_sort_click: Option<SortKey> = None;
        let mut remote_sort_click: Option<SortKey> = None;
        let mut sftp_connect_profile: Option<Profile> = None;
        let mut sftp_disconnect_clicked = false;
        let mut sftp_switch_host: Option<bool> = None;
        let mut sftp_open_new_host = false;

        let total_w = ui.available_width();
        let total_h = ui.available_height();
        let pane_w = ((total_w - 1.0) / 2.0).floor();
        let mut remote_rect = ui.available_rect_before_wrap();
        remote_rect.min.x = remote_rect.max.x - pane_w;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;

            // ---------- 本地窗格 ----------
            ui.allocate_ui_with_layout(
                Vec2::new(pane_w, total_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_size(Vec2::new(pane_w, total_h));
                    ui.set_max_width(pane_w);
                    // 头部色带：工具栏 + 面包屑 + 表头
                    Frame::new()
                        .fill(Palette::BG_SIDEBAR)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(pane_w - 28.0);
                            ui.spacing_mut().item_spacing.y = 8.0;
                            ui.allocate_ui_with_layout(
                                Vec2::new(pane_w - 28.0, 26.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                                    icons::monitor(ui.painter(), r, Palette::TEXT_SUB);
                                    ui.add_space(2.0);
                                    ui.label(theme::semibold("本地", 13.0, Palette::TEXT));
                                    let can_upload = connected
                                        && !selecting_host
                                        && local_selected
                                            .and_then(|i| local_entries.get(i))
                                            .map(|e| !e.is_dir)
                                            .unwrap_or(false);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if pane_icon_button(ui, icons::refresh, "刷新").clicked()
                                        {
                                            local_refresh = true;
                                        }
                                        if pane_icon_button(ui, icons::arrow_up, "上一级").clicked()
                                        {
                                            local_up = true;
                                        }
                                        if small_button(ui, "上传", can_upload).clicked() {
                                            if let (Some(sel), Some(r)) = (local_selected, &remote)
                                            {
                                                if let Some(e) = local_entries.get(sel) {
                                                    if !e.is_dir {
                                                        upload_local = Some((
                                                            local_dir.join(&e.name),
                                                            r.cwd.clone(),
                                                        ));
                                                    }
                                                }
                                            }
                                        }
                                    });
                                },
                            );
                            if let Some(target) =
                                breadcrumb(ui, &local_dir.to_string_lossy(), icons::folder)
                            {
                                local_goto = Some(std::path::PathBuf::from(target));
                            }
                        });

                    // 表头（内容区底色 + 列分隔线 + 排序，点击切换排序）
                    if let Some(key) = table_header(ui, "local", self.sftp_local_sort) {
                        local_sort_click = Some(key);
                    }

                    // 本地文件列表
                    let list_h = (ui.available_height() - 4.0).max(60.0);
                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 4))
                        .show(ui, |ui| {
                            ui.set_min_size(Vec2::new(pane_w - 28.0, list_h - 8.0));
                            ui.set_max_height(list_h - 8.0);
                            egui::ScrollArea::vertical()
                                .id_salt("sftp_local_list")
                                .auto_shrink([false; 2])
                                .show(ui, |ui| {
                                    // 按当前排序列排序（目录始终在前），索引仍对应原始列表
                                    let mut order: Vec<usize> = (0..local_entries.len()).collect();
                                    order.sort_by(|&a, &b| {
                                        compare_rows(
                                            &local_row_key(&local_entries[a]),
                                            &local_row_key(&local_entries[b]),
                                            self.sftp_local_sort,
                                        )
                                    });
                                    for i in order {
                                        let e = &local_entries[i];
                                        let size_text = if e.is_dir {
                                            "--".to_string()
                                        } else {
                                            crate::sftp_panel::format_size(e.size)
                                        };
                                        let time_text =
                                            e.modified.map(format_system_time).unwrap_or_default();
                                        let kind_text =
                                            if e.is_dir { "文件夹" } else { "文件" };
                                        let resp = file_table_row(
                                            ui,
                                            &e.name,
                                            e.is_dir,
                                            &size_text,
                                            &time_text,
                                            kind_text,
                                            local_selected == Some(i),
                                        );
                                        if resp.clicked() || resp.secondary_clicked() {
                                            local_select = Some(i);
                                        }
                                        // 菜单与文件路径、会话和目标目录绑定，不跟随排序后的行号。
                                        let menu = Id::unique((
                                            "local_menu",
                                            &local_dir,
                                            &e.name,
                                            e.is_dir,
                                            session_id,
                                            remote.as_ref().map(|r| &r.cwd),
                                        ));
                                        egui::Popup::context_menu(&resp).id(menu).show(|ui| {
                                            if e.is_dir {
                                                if ui.button("打开目录").clicked() {
                                                    local_enter = Some(e.name.clone());
                                                    ui.close();
                                                }
                                            } else if ui
                                                .add_enabled(
                                                    connected && !selecting_host,
                                                    egui::Button::new("上传到远端"),
                                                )
                                                .clicked()
                                            {
                                                if let Some(r) = &remote {
                                                    upload_local = Some((
                                                        local_dir.join(&e.name),
                                                        r.cwd.clone(),
                                                    ));
                                                }
                                                ui.close();
                                            }
                                        });
                                        if resp.double_clicked() {
                                            local_select = Some(i);
                                            if e.is_dir {
                                                local_enter = Some(e.name.clone());
                                            }
                                        }
                                    }
                                });
                        });
                },
            );

            // 分隔线
            let (sep, _) = ui.allocate_exact_size(Vec2::new(1.0, total_h), Sense::hover());
            ui.painter()
                .rect_filled(sep, 0.0, Color32::from_rgb(0x12, 0x14, 0x24));

            // ---------- 远端窗格 ----------
            ui.allocate_ui_with_layout(
                Vec2::new(pane_w, total_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_size(Vec2::new(pane_w, total_h));
                    ui.set_max_width(pane_w);
                    if selecting_host {
                        // 选择主机视图（右侧独立选择器，默认不自动连接 SFTP）
                        Frame::new()
                            .fill(Palette::BG_SIDEBAR)
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_width(pane_w - 28.0);
                                ui.spacing_mut().item_spacing.y = 8.0;
                                ui.allocate_ui_with_layout(
                                    Vec2::new(pane_w - 28.0, 26.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        if remote.is_some()
                                            && pane_icon_button(
                                                ui,
                                                icons::arrow_left,
                                                "返回远端目录",
                                            )
                                            .clicked()
                                        {
                                            sftp_switch_host = Some(false);
                                        }
                                        ui.label(theme::semibold("选择主机", 13.0, Palette::TEXT));
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if remote.is_some()
                                                    && small_button(ui, "断开", true).clicked()
                                                {
                                                    sftp_disconnect_clicked = true;
                                                }
                                            },
                                        );
                                    },
                                );
                                Frame::new()
                                    .fill(Palette::BG_INPUT)
                                    .corner_radius(8.0)
                                    .inner_margin(Margin::symmetric(10, 0))
                                    .show(ui, |ui| {
                                        ui.allocate_ui_with_layout(
                                            Vec2::new((pane_w - 48.0).max(80.0), 28.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                let (sr, _) = ui.allocate_exact_size(
                                                    Vec2::splat(14.0),
                                                    Sense::hover(),
                                                );
                                                icons::search(ui.painter(), sr, Palette::TEXT_SUB);
                                                ui.visuals_mut().weak_text_color =
                                                    Some(Palette::PLACEHOLDER_LIGHT);
                                                ui.add(
                                                    egui::TextEdit::singleline(
                                                        &mut self.sftp_host_search,
                                                    )
                                                    .frame(Frame::new())
                                                    .align(Align2::LEFT_CENTER)
                                                    .hint_text(
                                                        RichText::new("搜索主机")
                                                            .font(FontId::proportional(13.0)),
                                                    )
                                                    .font(FontId::proportional(13.0))
                                                    .text_color(Palette::TEXT)
                                                    .desired_width(f32::INFINITY),
                                                );
                                            },
                                        );
                                    });
                            });

                        let q = self.sftp_host_search.trim().to_lowercase();
                        let matched: Vec<Profile> = self
                            .store
                            .profiles()
                            .iter()
                            .filter(|p| {
                                q.is_empty()
                                    || p.name.to_lowercase().contains(&q)
                                    || p.host.to_lowercase().contains(&q)
                                    || p.username.to_lowercase().contains(&q)
                            })
                            .cloned()
                            .collect();

                        Frame::new()
                            .inner_margin(Margin::symmetric(14, 14))
                            .show(ui, |ui| {
                                ui.set_width(pane_w - 28.0);
                                ui.label(RichText::new("主机").size(12.5).color(Palette::TEXT_SUB));
                                ui.add_space(10.0);
                                if matched.is_empty() {
                                    ui.add_space(36.0);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new(if self.store.profiles().is_empty() {
                                                "还没有保存的主机配置"
                                            } else {
                                                "没有匹配的主机"
                                            })
                                            .size(13.0)
                                            .color(Palette::TEXT_SUB),
                                        );
                                        if self.store.profiles().is_empty() {
                                            ui.add_space(12.0);
                                            if action_button(
                                                ui,
                                                "新建主机",
                                                96.0,
                                                32.0,
                                                ActionKind::Primary,
                                            )
                                            .clicked()
                                            {
                                                sftp_open_new_host = true;
                                            }
                                        }
                                    });
                                    return;
                                }
                                egui::ScrollArea::vertical()
                                    .id_salt("sftp_host_picker")
                                    .auto_shrink([false; 2])
                                    .show(ui, |ui| {
                                        for p in matched {
                                            let is_current = remote
                                                .as_ref()
                                                .is_some_and(|r| r.target == p.display_target());
                                            if sftp_host_row(ui, &p, is_current).clicked() {
                                                sftp_connect_profile = Some(p);
                                            }
                                            ui.add_space(6.0);
                                        }
                                    });
                            });
                        return;
                    }
                    let Some(r) = &remote else { return };

                    // 头部色带：工具栏 + 面包屑 + 表头
                    Frame::new()
                        .fill(Palette::BG_SIDEBAR)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(pane_w - 28.0);
                            ui.spacing_mut().item_spacing.y = 8.0;
                            ui.allocate_ui_with_layout(
                                Vec2::new(pane_w - 28.0, 26.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    let host_btn = sftp_host_selector_pill(ui, &r.name, &r.target);
                                    if host_btn.clicked() {
                                        sftp_switch_host = Some(true);
                                    }
                                    match &r.session_status {
                                        TabStatus::Connecting => {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new("连接中…")
                                                    .size(11.0)
                                                    .color(Palette::AMBER),
                                            );
                                        }
                                        TabStatus::Failed(_) => {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new("连接失败")
                                                    .size(11.0)
                                                    .color(Palette::RED),
                                            );
                                        }
                                        TabStatus::Closed(_) => {
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new("已断开")
                                                    .size(11.0)
                                                    .color(Palette::TEXT_FAINT),
                                            );
                                        }
                                        TabStatus::Connected => {}
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if pane_icon_button(ui, icons::power, "断开 SFTP").clicked()
                                        {
                                            sftp_disconnect_clicked = true;
                                        }
                                        if pane_icon_button(ui, icons::refresh, "刷新").clicked()
                                            && connected
                                        {
                                            remote_cmds.push(SftpCommand::List {
                                                path: r.cwd.clone(),
                                            });
                                        }
                                        if pane_icon_button(ui, icons::arrow_up, "上一级").clicked()
                                            && connected
                                        {
                                            let parent = parent_remote(&r.cwd);
                                            if parent != r.cwd {
                                                remote_cmds
                                                    .push(SftpCommand::List { path: parent });
                                            }
                                        }
                                        if small_button(
                                            ui,
                                            "删除",
                                            connected && r.selected.is_some(),
                                        )
                                        .clicked()
                                        {
                                            if let Some(sel) = r.selected {
                                                if let Some(e) = r.entries.get(sel) {
                                                    confirm_delete =
                                                        Some(join_remote(&r.cwd, &e.name));
                                                }
                                            }
                                        }
                                        if pane_icon_button(ui, icons::pencil, "重命名选中条目")
                                            .clicked()
                                            && connected
                                        {
                                            rename = r.selected;
                                        }
                                        if small_button(ui, "新建文件夹", connected).clicked()
                                        {
                                            toggle_new_folder = true;
                                        }
                                    });
                                },
                            );
                            if connected {
                                if let Some(target) = breadcrumb(ui, &r.cwd, icons::folder) {
                                    remote_goto = Some(target);
                                }
                            } else {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(pane_w - 28.0, 28.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(&r.target)
                                                .size(11.5)
                                                .color(Palette::TEXT_SUB),
                                        );
                                    },
                                );
                            }

                            // 新建文件夹
                            if self.sftp_new_folder {
                                ui.horizontal(|ui| {
                                    Frame::new()
                                        .fill(Palette::BG_INPUT)
                                        .stroke(Stroke::new(1.0, Palette::BORDER))
                                        .corner_radius(8.0)
                                        .inner_margin(Margin::symmetric(10, 0))
                                        .show(ui, |ui| {
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(170.0, 28.0),
                                                Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::TextEdit::singleline(
                                                            &mut self.sftp_new_folder_name,
                                                        )
                                                        .frame(Frame::new())
                                                        .align(Align2::LEFT_CENTER)
                                                        .hint_text(
                                                            RichText::new("目录名")
                                                                .font(FontId::proportional(13.0)),
                                                        )
                                                        .font(FontId::proportional(13.0))
                                                        .text_color(Palette::TEXT)
                                                        .desired_width(f32::INFINITY),
                                                    );
                                                },
                                            );
                                        });
                                    if action_button(ui, "创建", 54.0, 28.0, ActionKind::Primary)
                                        .clicked()
                                    {
                                        let name = self.sftp_new_folder_name.trim().to_string();
                                        if !name.is_empty() {
                                            remote_cmds.push(SftpCommand::Mkdir {
                                                parent: r.cwd.clone(),
                                                name,
                                            });
                                        }
                                        self.sftp_new_folder = false;
                                        self.sftp_new_folder_name.clear();
                                    }
                                    if small_button(ui, "取消", true).clicked() {
                                        self.sftp_new_folder = false;
                                    }
                                });
                            }
                            // 删除确认
                            if let Some(path) = self.sftp_confirm_delete.clone() {
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "删除 {} ？",
                                            elide(basename(&path), 12)
                                        ))
                                        .size(12.0)
                                        .color(Palette::RED),
                                    );
                                    let entry = r
                                        .entries
                                        .iter()
                                        .find(|e| join_remote(&r.cwd, &e.name) == path);
                                    let folder = entry.is_some_and(|e| e.is_dir && !e.is_symlink);
                                    if folder
                                        && small_button(ui, "预览递归删除", can_edit).clicked()
                                    {
                                        remote_cmds
                                            .push(SftpCommand::PreviewTree { path: path.clone() });
                                        self.sftp_confirm_delete = None;
                                    }
                                    if small_button(
                                        ui,
                                        if folder {
                                            "删除空目录"
                                        } else {
                                            "确认删除"
                                        },
                                        can_edit && entry.is_some(),
                                    )
                                    .clicked()
                                    {
                                        remote_cmds.push(SftpCommand::Delete {
                                            path: path.clone(),
                                            is_dir: folder,
                                        });
                                        self.sftp_confirm_delete = None;
                                    }
                                    if small_button(ui, "取消", true).clicked() {
                                        self.sftp_confirm_delete = None;
                                    }
                                });
                            }
                        });

                    if r.session_status == TabStatus::Connecting {
                        let h = ui.available_height();
                        ui.allocate_ui_with_layout(
                            Vec2::new(pane_w, h),
                            Layout::top_down(Align::Center),
                            |ui| {
                                ui.add_space((h * 0.28).max(60.0));
                                ui.spinner();
                                ui.add_space(12.0);
                                ui.label(theme::medium(
                                    format!("正在连接 {}…", r.target),
                                    13.5,
                                    Palette::TEXT_DIM,
                                ));
                            },
                        );
                        return;
                    }
                    if !connected {
                        let h = ui.available_height();
                        ui.allocate_ui_with_layout(
                            Vec2::new(pane_w, h),
                            Layout::top_down(Align::Center),
                            |ui| {
                                ui.add_space((h * 0.28).max(60.0));
                                ui.label(theme::semibold("SFTP 未连接", 15.0, Palette::TEXT));
                                if let Some(err) = &r.error {
                                    ui.add_space(6.0);
                                    ui.label(RichText::new(err).size(12.0).color(Palette::RED));
                                }
                                ui.add_space(14.0);
                                if action_button(ui, "选择主机", 96.0, 32.0, ActionKind::Muted)
                                    .clicked()
                                {
                                    sftp_switch_host = Some(true);
                                }
                            },
                        );
                        return;
                    }

                    // 表头（点击切换排序）
                    if let Some(key) = table_header(ui, "remote", self.sftp_remote_sort) {
                        remote_sort_click = Some(key);
                    }

                    // 底部状态 / 进度
                    let has_footer =
                        r.progress.is_some() || r.error.is_some() || r.status.is_some();
                    let footer_h = if has_footer { 38.0 } else { 0.0 };
                    let list_h = (ui.available_height() - footer_h - 4.0).max(60.0);
                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 4))
                        .show(ui, |ui| {
                            ui.set_min_size(Vec2::new(pane_w - 28.0, list_h - 8.0));
                            ui.set_max_height(list_h - 8.0);
                            egui::ScrollArea::vertical()
                                .id_salt("sftp_remote_list")
                                .auto_shrink([false; 2])
                                .show(ui, |ui| {
                                    if r.loading && r.entries.is_empty() {
                                        ui.add_space(18.0);
                                        ui.vertical_centered(|ui| {
                                            ui.spinner();
                                        });
                                    } else if r.entries.is_empty() {
                                        ui.add_space(18.0);
                                        ui.vertical_centered(|ui| {
                                            ui.label(
                                                RichText::new("空目录")
                                                    .size(12.0)
                                                    .color(Palette::TEXT_FAINT),
                                            );
                                        });
                                    }
                                    // 按当前排序列排序（目录始终在前），索引仍对应原始列表
                                    let mut order: Vec<usize> = (0..r.entries.len()).collect();
                                    order.sort_by(|&a, &b| {
                                        compare_rows(
                                            &remote_row_key(&r.entries[a]),
                                            &remote_row_key(&r.entries[b]),
                                            self.sftp_remote_sort,
                                        )
                                    });
                                    for i in order {
                                        let e = &r.entries[i];
                                        let size_text = if e.is_dir {
                                            "--".to_string()
                                        } else {
                                            crate::sftp_panel::format_size(e.size)
                                        };
                                        let time_text = e
                                            .modified
                                            .map(crate::sftp_panel::format_time)
                                            .unwrap_or_default();
                                        let kind_text =
                                            if e.is_dir { "文件夹" } else { "文件" };
                                        let resp = file_table_row(
                                            ui,
                                            &e.name,
                                            e.is_dir,
                                            &size_text,
                                            &time_text,
                                            kind_text,
                                            r.selected == Some(i),
                                        );
                                        if resp.clicked() || resp.secondary_clicked() {
                                            remote_select = Some(i);
                                        }
                                        let mut open = resp.double_clicked();
                                        let menu = Id::unique((
                                            "remote_menu",
                                            session_id,
                                            &r.cwd,
                                            &e.name,
                                            e.is_dir,
                                            &local_dir,
                                        ));
                                        egui::Popup::context_menu(&resp).id(menu).show(|ui| {
                                            ui.add_enabled_ui(connected, |ui| {
                                                if ui
                                                    .button(if e.is_dir {
                                                        "打开目录"
                                                    } else {
                                                        "下载到本地"
                                                    })
                                                    .clicked()
                                                {
                                                    open = true;
                                                    ui.close();
                                                }
                                                if ui
                                                    .add_enabled(
                                                        can_edit,
                                                        egui::Button::new("重命名"),
                                                    )
                                                    .clicked()
                                                {
                                                    rename = Some(i);
                                                    ui.close();
                                                }
                                                ui.separator();
                                                if ui
                                                    .add_enabled(
                                                        can_edit,
                                                        egui::Button::new(
                                                            RichText::new("删除…")
                                                                .color(Palette::RED),
                                                        ),
                                                    )
                                                    .clicked()
                                                {
                                                    confirm_delete =
                                                        Some(join_remote(&r.cwd, &e.name));
                                                    ui.close();
                                                }
                                            });
                                        });
                                        if open {
                                            remote_select = Some(i);
                                            if e.is_dir {
                                                remote_cmds.push(SftpCommand::List {
                                                    path: join_remote(&r.cwd, &e.name),
                                                });
                                            } else {
                                                remote_cmds.push(SftpCommand::Download {
                                                    remote: join_remote(&r.cwd, &e.name),
                                                    local: local_dir.join(&e.name),
                                                    overwrite: false,
                                                });
                                            }
                                        }
                                    }
                                });
                        });

                    // 进度条 / 状态文本
                    if let Some((label, done, total)) = &r.progress {
                        let frac = if *total > 0 {
                            (*done as f32 / *total as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        Frame::new()
                            .fill(Palette::BG_PANEL)
                            .inner_margin(Margin::symmetric(14, 6))
                            .show(ui, |ui| {
                                ui.set_width(pane_w - 28.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · {} / {}",
                                            label,
                                            crate::sftp_panel::format_size(*done),
                                            crate::sftp_panel::format_size((*total).max(*done))
                                        ))
                                        .size(11.0)
                                        .color(Palette::TEXT_DIM),
                                    );
                                });
                                ui.add_space(4.0);
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 4.0),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    rect,
                                    2.0,
                                    Color32::from_rgb(0x2A, 0x2E, 0x44),
                                );
                                let w = (rect.width() * frac).max(2.0);
                                ui.painter().rect_filled(
                                    Rect::from_min_size(rect.min, Vec2::new(w, rect.height())),
                                    2.0,
                                    Palette::ACCENT,
                                );
                            });
                    } else if let Some(err) = &r.error {
                        Frame::new()
                            .fill(Color32::from_rgb(0x3A, 0x1E, 0x26))
                            .inner_margin(Margin::symmetric(14, 8))
                            .show(ui, |ui| {
                                ui.set_width(pane_w - 28.0);
                                ui.label(RichText::new(err).size(11.5).color(Palette::RED));
                            });
                    } else if let Some(status) = &r.status {
                        Frame::new()
                            .fill(Palette::BG_PANEL)
                            .inner_margin(Margin::symmetric(14, 8))
                            .show(ui, |ui| {
                                ui.set_width(pane_w - 28.0);
                                ui.label(RichText::new(status).size(11.5).color(Palette::TEXT_DIM));
                            });
                    }
                },
            );
        });

        self.file_drop(ui, remote_rect);

        // ---------- 应用动作 ----------
        if let Some(k) = local_sort_click {
            self.sftp_local_sort.toggle(k);
        }
        if let Some(k) = remote_sort_click {
            self.sftp_remote_sort.toggle(k);
        }
        if local_refresh {
            self.refresh_local();
        }
        if local_up {
            if let Some(parent) = self.sftp_local_dir.parent() {
                self.sftp_local_dir = parent.to_path_buf();
                self.refresh_local();
            }
        }
        if let Some(path) = local_goto {
            if path.is_dir() {
                self.sftp_local_dir = path;
                self.refresh_local();
            }
        }
        if let Some(name) = local_enter {
            let next = self.sftp_local_dir.join(name);
            if next.is_dir() {
                self.sftp_local_dir = next;
                self.refresh_local();
            }
        }
        if let Some(sel) = local_select {
            self.sftp_local_selected = Some(sel);
        }
        if toggle_new_folder {
            self.sftp_new_folder = !self.sftp_new_folder;
            self.sftp_new_folder_name.clear();
        }
        if let Some(p) = confirm_delete {
            self.sftp_confirm_delete = Some(p);
        }
        if let Some(selecting) = sftp_switch_host {
            self.sftp_selecting_host = selecting;
        }
        if sftp_disconnect_clicked {
            self.disconnect_sftp();
        }
        if sftp_open_new_host {
            self.view = View::Hosts;
            self.open_editor(ProfileEditor::new());
        }
        if let Some(profile) = sftp_connect_profile {
            self.connect_sftp_profile(profile);
        }
        if let Some(target) = remote_goto {
            remote_cmds.push(SftpCommand::List { path: target });
        }
        if let Some((local, remote_dir)) = upload_local {
            remote_cmds.push(SftpCommand::Upload {
                local,
                remote_dir,
                overwrite: false,
            });
        }
        if let Some(sess) = &mut self.sftp_session {
            if let Some(sel) = remote_select {
                sess.panel.selected = Some(sel);
            }
            if let Some(e) = rename.and_then(|i| sess.panel.entries.get(i)) {
                sess.panel.rename = Some((join_remote(&sess.panel.cwd, &e.name), e.name.clone()));
                self.sftp_confirm_delete = None;
            }
            if connected && !selecting_host {
                if let Some((from, mut name)) = sess.panel.rename.take() {
                    let mut cancel = false;
                    let mut submit = false;
                    let modal =
                        egui::Modal::new(Id::unique("remote_rename")).show(ui.ctx(), |ui| {
                            ui.set_width(360.);
                            ui.heading("重命名远端条目");
                            ui.label(format!("{} · {}", sess.profile.display_target(), from));
                            let field = ui.add(
                                egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY),
                            );
                            if rename.is_some() {
                                field.request_focus();
                            }
                            let valid = sess.panel.rename_command(&from, &name);
                            if let Err(e) = &valid {
                                ui.colored_label(Palette::TEXT_DIM, *e);
                            }
                            ui.horizontal(|ui| {
                                cancel = small_button(ui, "取消", true).clicked();
                                submit = small_button(ui, "重命名", valid.is_ok()).clicked()
                                    || (field.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        && valid.is_ok());
                            });
                            if submit {
                                if let Ok(cmd) = valid {
                                    remote_cmds.push(cmd);
                                }
                            }
                        });
                    if !cancel && !submit && !modal.should_close() {
                        sess.panel.rename = Some((from, name));
                    }
                }
            }
            if Some(sess.id) != session_id || !connected {
                return;
            }
            for cmd in remote_cmds {
                if matches!(
                    &cmd,
                    SftpCommand::Upload { .. } | SftpCommand::Download { .. }
                ) {
                    sess.transfers.enqueue(cmd);
                    ui.request_repaint();
                } else if cmd.is_listing() || !sess.panel.is_busy() {
                    let _ = dispatch_sftp_session(sess, cmd);
                } else {
                    sess.panel.error = Some("请等待当前操作结束后再试".into());
                }
            }
        }
    }

    /// 重新读取本地目录列表。
    fn refresh_local(&mut self) {
        let dir = self.sftp_local_dir.clone();
        self.sftp_local_entries = read_local_dir(&dir);
        self.sftp_local_selected = None;
        self.sftp_local_loaded = true;
    }

    // ------------------------------------------------------------------
    // 已知主机 / 密钥 页面
    // ------------------------------------------------------------------

    fn known_hosts_page(&mut self, ui: &mut Ui) {
        if self.known_hosts_cache.is_none() {
            self.known_hosts_cache = Some(load_known_hosts_entries());
        }
        let entries = self.known_hosts_cache.clone().unwrap_or_default();
        let path = known_hosts_file_path();
        let mut refresh = false;

        // 工具栏色带
        Frame::new()
            .fill(Palette::BG_SIDEBAR)
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if small_button(ui, "刷新", true).clicked() {
                        refresh = true;
                    }
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!("{} 条记录", entries.len()))
                            .size(12.0)
                            .color(Palette::TEXT_SUB),
                    );
                });
            });

        Frame::new()
            .inner_margin(Margin::symmetric(16, 0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("known_hosts_list")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.add_space(14.0);
                        ui.label(theme::semibold("已知主机", 13.0, Palette::TEXT));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!(
                                "来自 {} · 主机密钥校验通过后自动写入",
                                path.display()
                            ))
                            .size(11.5)
                            .color(Palette::TEXT_SUB),
                        );
                        ui.add_space(10.0);
                        if entries.is_empty() {
                            ui.add_space(60.0);
                            ui.vertical_centered(|ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                                ui.painter().rect_filled(rect, 14.0, Palette::BG_CARD);
                                icons::shield(ui.painter(), rect.shrink(17.0), Palette::TEXT_SUB);
                                ui.add_space(14.0);
                                ui.label(theme::semibold(
                                    "还没有已知主机记录",
                                    15.0,
                                    Palette::TEXT,
                                ));
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("首次连接并确认指纹后，会记录在这里")
                                        .size(12.0)
                                        .color(Palette::TEXT_SUB),
                                );
                            });
                            return;
                        }
                        let gap = 12.0;
                        let avail = ui.available_width();
                        let cols = (((avail + gap) / (340.0 + gap)).floor() as usize).clamp(1, 4);
                        let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32)
                            .floor()
                            .max(220.0);
                        for chunk in entries.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for (host, key_type, key) in chunk {
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(card_w, 60.0),
                                        Sense::click(),
                                    );
                                    let t =
                                        theme::anim(ui, ("kh_card", host.as_str()), resp.hovered());
                                    let painter = ui.painter_at(rect);
                                    painter.rect_filled(
                                        rect,
                                        8.0,
                                        theme::lerp_color(
                                            Palette::BG_CARD,
                                            Palette::BG_CARD_HOVER,
                                            t,
                                        ),
                                    );
                                    let tile = Rect::from_min_size(
                                        Pos2::new(rect.min.x + 14.0, rect.center().y - 16.0),
                                        Vec2::splat(32.0),
                                    );
                                    painter.rect_filled(
                                        tile,
                                        8.0,
                                        Color32::from_rgb(0x3B, 0x55, 0x9E),
                                    );
                                    icons::shield(&painter, tile.shrink(8.0), Color32::WHITE);
                                    let text_x = tile.max.x + 12.0;
                                    let max_chars = (((rect.max.x - text_x - 12.0) / 13.0).floor()
                                        as usize)
                                        .max(5);
                                    painter.text(
                                        Pos2::new(text_x, rect.center().y - 9.0),
                                        Align2::LEFT_CENTER,
                                        elide(host, max_chars),
                                        theme::font_semibold(13.0),
                                        Palette::TEXT,
                                    );
                                    painter.text(
                                        Pos2::new(text_x, rect.center().y + 9.0),
                                        Align2::LEFT_CENTER,
                                        elide(&format!("{key_type} · {key}"), max_chars + 6),
                                        theme::font_medium(11.5),
                                        Palette::TEXT_SUB,
                                    );
                                    let resp =
                                        resp.on_hover_text(format!("{host}\n{key_type} {key}"));
                                    let _ = resp;
                                }
                            });
                            ui.add_space(gap);
                        }
                        ui.add_space(8.0);
                    });
            });
        if refresh {
            self.known_hosts_cache = None;
        }
    }

    fn keychain_page(&mut self, ui: &mut Ui) {
        if self.keychain_cache.is_none() {
            self.keychain_cache = Some(load_ssh_keys());
        }
        let entries = self.keychain_cache.clone().unwrap_or_default();
        let ssh_dir = dirs::home_dir()
            .map(|h| h.join(".ssh").display().to_string())
            .unwrap_or_else(|| "~/.ssh".into());
        let mut refresh = false;

        Frame::new()
            .fill(Palette::BG_SIDEBAR)
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if small_button(ui, "刷新", true).clicked() {
                        refresh = true;
                    }
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!("{} 个文件", entries.len()))
                            .size(12.0)
                            .color(Palette::TEXT_SUB),
                    );
                });
            });

        Frame::new()
            .inner_margin(Margin::symmetric(16, 0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("keychain_list")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.add_space(14.0);
                        ui.label(theme::semibold("密钥", 13.0, Palette::TEXT));
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!(
                                "{ssh_dir} 下的密钥文件 · 新建主机时可直接填写路径"
                            ))
                            .size(11.5)
                            .color(Palette::TEXT_SUB),
                        );
                        ui.add_space(10.0);
                        if entries.is_empty() {
                            ui.add_space(60.0);
                            ui.vertical_centered(|ui| {
                                let (rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                                ui.painter().rect_filled(rect, 14.0, Palette::BG_CARD);
                                icons::key(ui.painter(), rect.shrink(16.0), Palette::TEXT_SUB);
                                ui.add_space(14.0);
                                ui.label(theme::semibold(
                                    "~/.ssh 下还没有密钥文件",
                                    15.0,
                                    Palette::TEXT,
                                ));
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(
                                        "可以用 ssh-keygen 生成，或在新建主机时选择私钥认证",
                                    )
                                    .size(12.0)
                                    .color(Palette::TEXT_SUB),
                                );
                            });
                            return;
                        }
                        let gap = 12.0;
                        let avail = ui.available_width();
                        let cols = (((avail + gap) / (340.0 + gap)).floor() as usize).clamp(1, 4);
                        let card_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32)
                            .floor()
                            .max(220.0);
                        for chunk in entries.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for (name, size) in chunk {
                                    let is_pub = name.ends_with(".pub");
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(card_w, 60.0),
                                        Sense::click(),
                                    );
                                    let t = theme::anim(
                                        ui,
                                        ("key_card", name.as_str()),
                                        resp.hovered(),
                                    );
                                    let painter = ui.painter_at(rect);
                                    painter.rect_filled(
                                        rect,
                                        8.0,
                                        theme::lerp_color(
                                            Palette::BG_CARD,
                                            Palette::BG_CARD_HOVER,
                                            t,
                                        ),
                                    );
                                    let tile = Rect::from_min_size(
                                        Pos2::new(rect.min.x + 14.0, rect.center().y - 16.0),
                                        Vec2::splat(32.0),
                                    );
                                    painter.rect_filled(
                                        tile,
                                        8.0,
                                        if is_pub {
                                            Color32::from_rgb(0x3B, 0x41, 0x58)
                                        } else {
                                            Palette::ACCENT
                                        },
                                    );
                                    icons::key(
                                        &painter,
                                        tile.shrink(8.0),
                                        if is_pub {
                                            Palette::TEXT_DIM
                                        } else {
                                            Color32::WHITE
                                        },
                                    );
                                    let text_x = tile.max.x + 12.0;
                                    let max_chars = (((rect.max.x - text_x - 12.0) / 13.0).floor()
                                        as usize)
                                        .max(5);
                                    painter.text(
                                        Pos2::new(text_x, rect.center().y - 9.0),
                                        Align2::LEFT_CENTER,
                                        elide(name, max_chars),
                                        theme::font_semibold(13.0),
                                        Palette::TEXT,
                                    );
                                    painter.text(
                                        Pos2::new(text_x, rect.center().y + 9.0),
                                        Align2::LEFT_CENTER,
                                        format!(
                                            "{} · {}",
                                            if is_pub { "公钥" } else { "私钥" },
                                            crate::sftp_panel::format_size(*size)
                                        ),
                                        theme::font_medium(11.5),
                                        Palette::TEXT_SUB,
                                    );
                                    let _ = resp;
                                }
                            });
                            ui.add_space(gap);
                        }
                        ui.add_space(8.0);
                    });
            });
        if refresh {
            self.keychain_cache = None;
        }
    }

    fn mcp_page(&mut self, ui: &mut Ui) {
        if self.mcp_client_statuses.is_none() {
            let statuses = MCP_CLIENTS
                .iter()
                .map(|&kind| (kind, client_configured_transport(kind)))
                .collect();
            self.mcp_client_statuses = Some(statuses);
        }

        let (active_conns, _, _) = self.telemetry.snapshot();
        let audit_tab_label = if active_conns.is_empty() {
            "连接与审计".to_string()
        } else {
            format!("连接与审计 ({})", active_conns.len())
        };

        Frame::new()
            .fill(Palette::BG_SIDEBAR)
            .inner_margin(Margin::symmetric(16, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    for (page, label) in [
                        (McpSubTab::Overview, "概览与诊断"),
                        (McpSubTab::Server, "MCP 服务器"),
                        (McpSubTab::Tools, "公开的工具"),
                        (McpSubTab::Clients, "客户端"),
                        (McpSubTab::Policies, "主机权限"),
                        (McpSubTab::Timeline, "时间线"),
                        (McpSubTab::Audit, &audit_tab_label),
                    ] {
                        if mcp_pill_tab(ui, label, self.mcp_sub_tab == page).clicked() {
                            self.mcp_sub_tab = page;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if let Some(srv) = &self.control {
                        let (color, status) = if self.mcp_paused {
                            (Palette::AMBER, "请求已暂停 · 仍在监听")
                        } else {
                            (Palette::GREEN, "监听中")
                        };
                        ui.colored_label(color, format!("{status} 127.0.0.1:{}", srv.port));
                    } else if self.mcp_error.is_some() {
                        ui.colored_label(Palette::RED, "启动失败");
                    } else {
                        ui.weak("未启用");
                    }
                    if !self.mcp_paused
                        && small_button(ui, "全局暂停 MCP  ·  Ctrl/⌘ + Shift + Esc", true).clicked()
                    {
                        self.pause_all();
                    }
                });
            });
        match self.mcp_sub_tab {
            McpSubTab::Overview => self.overview_ui(ui),
            McpSubTab::Server => self.mcp_server_tab(ui),
            McpSubTab::Tools => self.mcp_tools_tab(ui),
            McpSubTab::Policies => self.policy_ui(ui),
            McpSubTab::Timeline => self.timeline_ui(ui),
            McpSubTab::Clients => self.clients_ui(ui),
            McpSubTab::Audit => self.mcp_audit_tab(ui),
        }
    }

    fn save_mcp_settings(&mut self) {
        if let Err(e) = self.mcp_settings.save() {
            self.toast(format!("保存 MCP 设置失败: {e}"), true);
        }
    }

    fn sync_mcp_server(&mut self) {
        self.diagnostics = Default::default();
        if let Some(mut old) = self.control.take() {
            old.stop();
        }
        let target_port = if self.mcp_settings.enabled {
            Some(self.mcp_settings.port)
        } else if control::env_control_forced() {
            Some(sun_core::control::control_port())
        } else {
            None
        };
        if let Some(port) = target_port {
            match control::start_on_port(self.ctx.clone(), port, Arc::clone(&self.telemetry)) {
                Ok(srv) => {
                    self.control = Some(srv);
                    self.mcp_error = None;
                }
                Err(e) => {
                    self.mcp_error = Some(e.clone());
                    self.toast(e, true);
                }
            }
        } else {
            self.mcp_error = None;
        }
    }

    fn mcp_server_tab(&mut self, ui: &mut Ui) {
        let cmd = mcp_binary_command();
        let client_statuses = self.mcp_client_statuses.clone().unwrap_or_default();
        let active_port = self
            .control
            .as_ref()
            .map(|s| s.port)
            .unwrap_or(self.mcp_settings.port);

        let mut toggle_enabled = None;
        let mut apply_port: Option<u16> = None;
        let mut configure_target: Option<McpClientKind> = None;
        let mut remove_target: Option<McpClientKind> = None;
        let mut copy_toast: Option<(String, String)> = None;
        let mut toggle_input_perm = None;
        let mut toggle_write_perm = None;

        Frame::new()
            .inner_margin(Margin::symmetric(24, 0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("mcp_server_scroll")
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        let content_w = ui.available_width().clamp(360.0, 760.0);
                        ui.set_max_width(content_w);
                        ui.add_space(18.0);

                        // 启用 MCP 服务器
                        let mut enabled = self.mcp_settings.enabled;
                        if mcp_checkbox(ui, &mut enabled, "启用 MCP 服务器", true) {
                            toggle_enabled = Some(enabled);
                        }
                        if control::env_control_forced() && !self.mcp_settings.enabled {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "当前进程通过 SUN_SHELL_CONTROL=1 临时启用了控制端口",
                                )
                                .size(11.5)
                                .color(Palette::AMBER),
                            );
                        }
                        if let Some(err) = &self.mcp_error {
                            ui.add_space(6.0);
                            ui.label(RichText::new(err).size(12.0).color(Palette::RED));
                        }

                        ui.add_space(18.0);
                        mcp_section_header(ui, "全局 MCP 服务器配置");
                        ui.add_space(10.0);

                        // 端口设置
                        let parsed_port = self
                            .mcp_port_input
                            .trim()
                            .parse::<u16>()
                            .ok()
                            .filter(|&p| p > 0);
                        let port_dirty = parsed_port
                            .is_some_and(|p| p != self.mcp_settings.port);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(
                                RichText::new("端口:")
                                    .size(13.0)
                                    .color(Palette::TEXT_DIM),
                            );
                            Frame::new()
                                .fill(Palette::BG_INPUT)
                                .stroke(Stroke::new(
                                    1.0,
                                    if parsed_port.is_none() {
                                        Palette::RED
                                    } else {
                                        Palette::BORDER
                                    },
                                ))
                                .corner_radius(7.0)
                                .inner_margin(Margin::symmetric(10, 0))
                                .show(ui, |ui| {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(72.0, 28.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(
                                                    &mut self.mcp_port_input,
                                                )
                                                .frame(Frame::new())
                                                .align(Align2::LEFT_CENTER)
                                                .font(FontId::monospace(12.5))
                                                .text_color(Palette::TEXT)
                                                .desired_width(f32::INFINITY),
                                            );
                                        },
                                    );
                                });
                            if small_button(ui, "应用", port_dirty).clicked() {
                                if let Some(p) = parsed_port {
                                    apply_port = Some(p);
                                }
                            }
                            if self.mcp_settings.port != DEFAULT_CONTROL_PORT
                                && small_button(ui, "恢复默认", true).clicked()
                            {
                                apply_port = Some(DEFAULT_CONTROL_PORT);
                            }
                        });

                        let http_endpoint = http_url(active_port);
                        let sse_endpoint = sse_url(active_port);

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(
                                RichText::new("连接地址:")
                                    .size(12.5)
                                    .color(Palette::TEXT_SUB),
                            );
                            if small_button(ui, &http_endpoint, true)
                                .on_hover_text("HTTP 流 (Streamable HTTP) · 点击复制地址")
                                .clicked()
                            {
                                copy_toast = Some((
                                    http_endpoint.clone(),
                                    format!("已复制 HTTP 流地址: {http_endpoint}"),
                                ));
                            }
                            if small_button(ui, &sse_endpoint, true)
                                .on_hover_text("SSE · 点击复制地址")
                                .clicked()
                            {
                                copy_toast = Some((
                                    sse_endpoint.clone(),
                                    format!("已复制 SSE 地址: {sse_endpoint}"),
                                ));
                            }
                        });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(
                                RichText::new("Stdio 命令:")
                                    .size(12.5)
                                    .color(Palette::TEXT_SUB),
                            );
                            Frame::new()
                                .fill(Palette::BG_PANEL)
                                .corner_radius(6.0)
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(&cmd)
                                            .font(FontId::monospace(11.5))
                                            .color(Palette::TEXT_DIM),
                                    );
                                });
                            if small_button(ui, "复制路径", true).clicked() {
                                copy_toast =
                                    Some((cmd.clone(), "已复制 MCP 可执行文件路径".into()));
                            }
                        });

                        // 客户端自动配置
                        ui.add_space(22.0);
                        mcp_section_header(ui, "客户端自动配置");
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("接入方式:")
                                    .size(12.0)
                                    .color(Palette::TEXT_SUB),
                            );
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (tr, lbl) in [
                                (McpTransport::Http, "HTTP 流 (IP+端口)"),
                                (McpTransport::Sse, "SSE (IP+端口)"),
                                (McpTransport::Stdio, "Stdio (本地进程)"),
                            ] {
                                if mcp_pill_tab(ui, lbl, self.mcp_auto_transport == tr).clicked() {
                                    self.mcp_auto_transport = tr;
                                }
                            }
                        });
                        ui.add_space(10.0);

                        for (kind, configured_tr) in client_statuses {
                            Frame::new()
                                .fill(Palette::BG_CARD)
                                .corner_radius(8.0)
                                .inner_margin(Margin::symmetric(14, 10))
                                .show(ui, |ui| {
                                    ui.set_width((content_w - 28.0).max(200.0));
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.horizontal(|ui| {
                                                ui.label(theme::semibold(
                                                    kind.label(),
                                                    13.0,
                                                    Palette::TEXT,
                                                ));
                                                if !kind.supports_http() {
                                                    ui.label(
                                                        RichText::new("仅 Stdio")
                                                            .size(10.5)
                                                            .color(Palette::TEXT_FAINT),
                                                    );
                                                }
                                            });
                                            if let Some(p) = kind.config_path() {
                                                ui.label(
                                                    RichText::new(p.display().to_string())
                                                        .size(11.0)
                                                        .color(Palette::TEXT_FAINT),
                                                );
                                            }
                                        });
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                if let Some(tr) = configured_tr {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "✓ 已配置 ({})",
                                                            tr.label()
                                                        ))
                                                        .size(12.0)
                                                        .color(Palette::GREEN),
                                                    );
                                                    if small_button(ui, "移除", true).clicked() {
                                                        remove_target = Some(kind);
                                                    }
                                                    if small_button(ui, "更新配置", true).clicked()
                                                    {
                                                        configure_target = Some(kind);
                                                    }
                                                } else {
                                                    ui.label(
                                                        RichText::new("⊘ 未配置")
                                                            .size(12.0)
                                                            .color(Palette::TEXT_FAINT),
                                                    );
                                                    if small_button(ui, "自动配置", true).clicked()
                                                    {
                                                        configure_target = Some(kind);
                                                    }
                                                }
                                            },
                                        );
                                    });
                                });
                            ui.add_space(6.0);
                        }

                        // 手动客户端配置
                        ui.add_space(16.0);
                        mcp_section_header(ui, "手动客户端配置");
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "支持直接填 IP + 端口（HTTP 流 / SSE），也兼容 Stdio 子进程配置；点击下面按钮切换或复制：",
                            )
                            .size(12.0)
                            .color(Palette::TEXT_SUB),
                        );
                        ui.add_space(10.0);
                        let preview_snippet = match self.mcp_manual_format {
                            McpManualFormat::HttpJson => http_json_snippet(active_port),
                            McpManualFormat::SseJson => sse_json_snippet(active_port),
                            McpManualFormat::CodexToml => {
                                let tr = if self.mcp_auto_transport == McpTransport::Stdio {
                                    McpTransport::Stdio
                                } else {
                                    self.mcp_auto_transport
                                };
                                codex_toml_snippet(&cmd, active_port, tr)
                            }
                            McpManualFormat::StdioJson => stdio_json_snippet(&cmd, active_port),
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (fmt, lbl) in [
                                (McpManualFormat::HttpJson, "HTTP 流 (IP+端口)"),
                                (McpManualFormat::SseJson, "SSE (IP+端口)"),
                                (McpManualFormat::CodexToml, "Codex TOML"),
                                (McpManualFormat::StdioJson, "Stdio (本地进程)"),
                            ] {
                                if mcp_pill_tab(ui, lbl, self.mcp_manual_format == fmt).clicked() {
                                    self.mcp_manual_format = fmt;
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if small_button(ui, "复制配置", true).clicked() {
                                    copy_toast = Some((
                                        preview_snippet.clone(),
                                        "已复制配置到剪贴板".into(),
                                    ));
                                }
                                if small_button(ui, "CLI 验证命令", true).clicked() {
                                    copy_toast = Some((
                                        cli_command_snippet(&cmd, active_port),
                                        "已复制 CLI 验证命令".into(),
                                    ));
                                }
                            });
                        });
                        ui.add_space(10.0);
                        Frame::new()
                            .fill(Palette::BG_PANEL)
                            .stroke(Stroke::new(1.0, Palette::BORDER))
                            .corner_radius(8.0)
                            .inner_margin(Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                ui.set_width((content_w - 24.0).max(200.0));
                                ui.label(
                                    RichText::new(preview_snippet)
                                        .font(FontId::monospace(11.5))
                                        .color(Palette::TEXT_DIM),
                                );
                            });

                        // 命令执行
                        ui.add_space(22.0);
                        mcp_section_header(ui, "命令执行");
                        ui.add_space(10.0);

                        if self.mcp_settings.brave_mode {
                            ui.label(
                                RichText::new(
                                    "当前已开启「Brave 勇敢者模式」（位于公开的工具页），所有已启用工具均免确认直接执行。",
                                )
                                .size(11.5)
                                .color(Palette::AMBER),
                            );
                            ui.add_space(8.0);
                        }

                        let perms_editable = !self.mcp_settings.brave_mode;
                        let mut allow_input = self.mcp_settings.allow_terminal_input;
                        if mcp_checkbox(
                            ui,
                            &mut allow_input,
                            "允许通过 MCP 向终端发送命令（send_input）",
                            perms_editable,
                        ) {
                            toggle_input_perm = Some(allow_input);
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(24.0);
                            ui.label(
                                RichText::new(
                                    "谨慎使用 · 允许 AI 客户端向已连接的远程终端输入命令并执行",
                                )
                                .size(11.5)
                                .color(Palette::TEXT_FAINT),
                            );
                        });

                        ui.add_space(10.0);
                        let mut allow_write = self.mcp_settings.allow_remote_write;
                        if mcp_checkbox(
                            ui,
                            &mut allow_write,
                            "允许通过 MCP 修改远端文件与主机配置（SFTP 写入 / 增删主机）",
                            perms_editable,
                        ) {
                            toggle_write_perm = Some(allow_write);
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(24.0);
                            ui.label(
                                RichText::new(
                                    "关闭后仅允许只读查看（list_profiles / get_screen / sftp_list / sftp_download）",
                                )
                                .size(11.5)
                                .color(Palette::TEXT_FAINT),
                            );
                        });

                        ui.add_space(28.0);
                    });
            });

        let mut need_save = false;
        if let Some(enabled) = toggle_enabled {
            self.mcp_settings.enabled = enabled;
            need_save = true;
            self.sync_mcp_server();
        }
        if let Some(port) = apply_port {
            self.mcp_settings.port = port;
            self.mcp_port_input = port.to_string();
            need_save = true;
            if self.mcp_settings.enabled {
                self.sync_mcp_server();
            }
            if self.mcp_error.is_none() {
                self.toast(format!("MCP 控制端口已更新为 {port}"), false);
            }
        }
        if let Some(allow) = toggle_input_perm {
            self.mcp_settings.allow_terminal_input = allow;
            need_save = true;
        }
        if let Some(allow) = toggle_write_perm {
            self.mcp_settings.allow_remote_write = allow;
            need_save = true;
        }
        if need_save {
            self.save_mcp_settings();
        }
        if let Some(kind) = configure_target {
            let tr = if kind.supports_http() {
                self.mcp_auto_transport
            } else {
                McpTransport::Stdio
            };
            match configure_client(kind, tr, &cmd, active_port) {
                Ok(path) => {
                    self.mcp_client_statuses = None;
                    self.toast(
                        format!(
                            "已为 {} 写入 {} 配置: {}",
                            kind.label(),
                            tr.label(),
                            path.display()
                        ),
                        false,
                    );
                }
                Err(e) => self.toast(format!("自动配置 {} 失败: {e}", kind.label()), true),
            }
        }
        if let Some(kind) = remove_target {
            match unconfigure_client(kind) {
                Ok(_) => {
                    self.mcp_client_statuses = None;
                    self.toast(
                        format!("已从 {} 移除 Sun Shell MCP 配置", kind.label()),
                        false,
                    );
                }
                Err(e) => self.toast(format!("移除 {} 配置失败: {e}", kind.label()), true),
            }
        }
        if let Some((text, msg)) = copy_toast {
            ui.ctx().copy_text(text);
            self.toast(msg, false);
        }
    }

    fn mcp_tools_tab(&mut self, ui: &mut Ui) {
        let total_tools = MCP_TOOLS.len();
        let enabled_tools = MCP_TOOLS
            .iter()
            .filter(|t| self.mcp_settings.is_tool_enabled(t.name))
            .count();

        let mut enable_all = false;
        let mut disable_all = false;
        let mut toggled_tool: Option<(&'static str, bool)> = None;
        let mut toggle_group: Option<&'static str> = None;
        let mut toggle_brave: Option<bool> = None;

        Frame::new()
            .inner_margin(Margin::symmetric(24, 0))
            .show(ui, |ui| {
                let content_w = ui.available_width().clamp(360.0, 820.0);
                ui.set_max_width(content_w);
                ui.add_space(16.0);

                // Brave 勇敢者模式卡片
                let brave_on = self.mcp_settings.brave_mode;
                Frame::new()
                    .fill(Palette::BG_CARD)
                    .stroke(if brave_on {
                        Stroke::new(1.0, Palette::AMBER)
                    } else {
                        Stroke::new(1.0, Palette::BORDER)
                    })
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width((content_w - 28.0).max(200.0));
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_max_width((content_w - 190.0).max(120.0));
                                ui.spacing_mut().item_spacing.y = 3.0;
                                let mut checked = brave_on;
                                if mcp_checkbox(ui, &mut checked, "Brave 勇敢者模式", true) {
                                    toggle_brave = Some(checked);
                                }
                                ui.label(
                                    RichText::new(
                                        "开启后，所有已启用工具调用均不再拦截（无需弹窗授权）；关闭时，调用非只读工具需弹窗确认并展示具体参数。",
                                    )
                                    .size(11.5)
                                    .color(Palette::TEXT_SUB),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (badge_bg, badge_fg, badge_txt) = if brave_on {
                                    (
                                        Color32::from_rgba_unmultiplied(0xFB, 0xBF, 0x24, 34),
                                        Palette::AMBER,
                                        "已开启 · 全部放行",
                                    )
                                } else {
                                    (
                                        Color32::from_rgba_unmultiplied(0x4C, 0x7D, 0xF7, 30),
                                        Palette::ACCENT_HOVER,
                                        "安全模式 · 非只读需授权",
                                    )
                                };
                                Frame::new()
                                    .fill(badge_bg)
                                    .corner_radius(5.0)
                                    .inner_margin(Margin::symmetric(8, 3))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(badge_txt).size(11.5).color(badge_fg),
                                        );
                                    });
                            });
                        });
                    });
                ui.add_space(12.0);

                ui.label(
                    RichText::new(
                        "控制向 AI 客户端暴露的工具列表。停用不需要的工具可减小上下文开销并限制操作范围。",
                    )
                    .size(12.0)
                    .color(Palette::TEXT_SUB),
                );
                ui.add_space(10.0);

                // 搜索框
                Frame::new()
                    .fill(Palette::BG_INPUT)
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(10, 0))
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new((content_w - 20.0).max(120.0), 30.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (sr, _) =
                                    ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                icons::search(ui.painter(), sr, Palette::TEXT_SUB);
                                ui.visuals_mut().weak_text_color = Some(Palette::PLACEHOLDER_LIGHT);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.mcp_tool_search)
                                        .frame(Frame::new())
                                        .align(Align2::LEFT_CENTER)
                                        .hint_text(
                                            RichText::new("搜索工具")
                                                .font(FontId::proportional(13.0)),
                                        )
                                        .font(FontId::proportional(13.0))
                                        .text_color(Palette::TEXT)
                                        .desired_width(f32::INFINITY),
                                );
                            },
                        );
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{enabled_tools} / {total_tools} 个已启用"))
                            .size(12.0)
                            .color(Palette::TEXT_SUB),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if small_button(ui, "全部停用", enabled_tools > 0).clicked() {
                            disable_all = true;
                        }
                        if small_button(ui, "全部启用", enabled_tools < total_tools).clicked() {
                            enable_all = true;
                        }
                    });
                });
                ui.add_space(8.0);

                let q = self.mcp_tool_search.trim().to_lowercase();
                let list_h = (ui.available_height() - 6.0).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("mcp_tools_scroll")
                    .max_height(list_h)
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.set_width(content_w);
                        let mut any_match = false;
                        for &category in &MCP_TOOL_CATEGORIES {
                            let tools_in_cat: Vec<_> = MCP_TOOLS
                                .iter()
                                .filter(|t| {
                                    t.category == category
                                        && (q.is_empty()
                                            || t.name.to_lowercase().contains(&q)
                                            || t.description.to_lowercase().contains(&q)
                                            || t.category.to_lowercase().contains(&q))
                                })
                                .collect();
                            if tools_in_cat.is_empty() {
                                continue;
                            }
                            any_match = true;
                            let collapsed =
                                q.is_empty() && self.mcp_collapsed_groups.contains(category);
                            let cat_enabled = tools_in_cat
                                .iter()
                                .filter(|t| self.mcp_settings.is_tool_enabled(t.name))
                                .count();

                            let (hdr_rect, hdr_resp) = ui.allocate_exact_size(
                                Vec2::new(content_w, 28.0),
                                Sense::click(),
                            );
                            let ht = theme::anim(ui, ("mcp_cat", category), hdr_resp.hovered());
                            if ht > 0.0 {
                                ui.painter().rect_filled(
                                    hdr_rect,
                                    6.0,
                                    Color32::from_white_alpha((ht * 12.0) as u8),
                                );
                            }
                            let chev_rect = Rect::from_center_size(
                                Pos2::new(hdr_rect.min.x + 10.0, hdr_rect.center().y),
                                Vec2::splat(11.0),
                            );
                            if collapsed {
                                icons::chevron_right(ui.painter(), chev_rect, Palette::TEXT_SUB);
                            } else {
                                icons::chevron_down(ui.painter(), chev_rect, Palette::TEXT_SUB);
                            }
                            ui.painter().text(
                                Pos2::new(hdr_rect.min.x + 22.0, hdr_rect.center().y),
                                Align2::LEFT_CENTER,
                                category,
                                theme::font_semibold(12.5),
                                Palette::TEXT_DIM,
                            );
                            ui.painter().text(
                                Pos2::new(hdr_rect.max.x - 8.0, hdr_rect.center().y),
                                Align2::RIGHT_CENTER,
                                format!("{cat_enabled}/{}", tools_in_cat.len()),
                                theme::font_medium(11.5),
                                Palette::TEXT_FAINT,
                            );
                            if hdr_resp.clicked() {
                                toggle_group = Some(category);
                            }

                            if !collapsed {
                                ui.add_space(4.0);
                                for t in tools_in_cat {
                                    let mut on = self.mcp_settings.is_tool_enabled(t.name);
                                    Frame::new()
                                        .fill(Palette::BG_CARD)
                                        .corner_radius(8.0)
                                        .inner_margin(Margin::symmetric(14, 10))
                                        .show(ui, |ui| {
                                            ui.set_width((content_w - 28.0).max(200.0));
                                            ui.horizontal(|ui| {
                                                ui.vertical(|ui| {
                                                    ui.set_max_width((content_w - 130.0).max(120.0));
                                                    ui.spacing_mut().item_spacing.y = 3.0;
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 8.0;
                                                        ui.label(theme::semibold(
                                                            t.name,
                                                            13.0,
                                                            if on {
                                                                Palette::TEXT
                                                            } else {
                                                                Palette::TEXT_SUB
                                                            },
                                                        ));
                                                        let (tag_bg, tag_fg, tag_txt) = if t.read_only {
                                                            (
                                                                Color32::from_rgba_unmultiplied(
                                                                    0x4A, 0xDE, 0x80, 26,
                                                                ),
                                                                Palette::GREEN,
                                                                "只读",
                                                            )
                                                        } else if self.mcp_settings.brave_mode {
                                                            (
                                                                Color32::from_rgba_unmultiplied(
                                                                    0xFB, 0xBF, 0x24, 24,
                                                                ),
                                                                Palette::AMBER,
                                                                "直通",
                                                            )
                                                        } else {
                                                            (
                                                                Color32::from_rgba_unmultiplied(
                                                                    0xFB, 0xBF, 0x24, 28,
                                                                ),
                                                                Palette::AMBER,
                                                                "需授权",
                                                            )
                                                        };
                                                        Frame::new()
                                                            .fill(tag_bg)
                                                            .corner_radius(4.0)
                                                            .inner_margin(Margin::symmetric(6, 1))
                                                            .show(ui, |ui| {
                                                                ui.label(
                                                                    RichText::new(tag_txt)
                                                                        .size(10.5)
                                                                        .color(tag_fg),
                                                                );
                                                            });
                                                    });
                                                    ui.label(
                                                        RichText::new(t.description)
                                                            .size(11.5)
                                                            .color(Palette::TEXT_SUB),
                                                    );
                                                });
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if mcp_checkbox(ui, &mut on, "已启用", true)
                                                        {
                                                            toggled_tool = Some((t.name, on));
                                                        }
                                                    },
                                                );
                                            });
                                        });
                                    ui.add_space(6.0);
                                }
                            }
                            ui.add_space(8.0);
                        }
                        if !any_match {
                            ui.add_space(40.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("没有匹配的工具")
                                        .size(13.0)
                                        .color(Palette::TEXT_SUB),
                                );
                            });
                        }
                        ui.add_space(16.0);
                    });
            });

        if let Some(cat) = toggle_group {
            if !self.mcp_collapsed_groups.remove(cat) {
                self.mcp_collapsed_groups.insert(cat.to_string());
            }
        }
        let mut changed = false;
        if enable_all {
            self.mcp_settings.disabled_tools.clear();
            changed = true;
        }
        if disable_all {
            self.mcp_settings.disabled_tools =
                MCP_TOOLS.iter().map(|t| t.name.to_string()).collect();
            changed = true;
        }
        if let Some((name, on)) = toggled_tool {
            if on {
                self.mcp_settings.disabled_tools.remove(name);
            } else {
                self.mcp_settings.disabled_tools.insert(name.to_string());
            }
            changed = true;
        }
        if let Some(brave) = toggle_brave {
            self.mcp_settings.brave_mode = brave;
            changed = true;
            if brave {
                self.approve_all_pending_mcp_auth(self.ctx.clone());
            }
            self.toast(
                if brave {
                    "已开启 Brave 勇敢者模式（所有已启用工具不再拦截）"
                } else {
                    "已关闭 Brave 勇敢者模式（非只读工具调用将弹窗授权）"
                },
                false,
            );
        }
        if changed {
            self.save_mcp_settings();
        }
    }

    fn mcp_audit_tab(&mut self, ui: &mut Ui) {
        let (active_conns, disconnected_conns, audit_logs) = self.telemetry.snapshot();
        if !active_conns.is_empty() {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let mut disconnect_id: Option<u64> = None;
        let mut toggle_conn_filter: Option<u64> = None;
        let mut clear_all = false;
        let mut copy_toast: Option<(String, String)> = None;
        let mut expand_seq: Option<u64> = None;
        let reveal_expanded = std::mem::take(&mut self.mcp_audit_reveal_expanded);
        let mut collapse_all = false;
        let mut toggle_group_conn: Option<u64> = None;

        let q = self.mcp_audit_search.trim().to_lowercase();
        let filtered_logs: Vec<_> = audit_logs
            .iter()
            .filter(|e| match self.mcp_audit_status_filter {
                AuditStatusFilter::All => true,
                AuditStatusFilter::Ok => e.ok,
                AuditStatusFilter::Err => !e.ok,
            })
            .filter(|e| {
                self.mcp_audit_conn_filter
                    .is_none_or(|cid| e.conn_id == cid)
            })
            .filter(|e| {
                q.is_empty()
                    || e.tool.to_lowercase().contains(&q)
                    || e.client_label.to_lowercase().contains(&q)
                    || e.input.to_lowercase().contains(&q)
                    || e.output.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        Frame::new()
            .inner_margin(Margin::symmetric(24, 0))
            .show(ui, |ui| {
                let content_w = ui.available_width().clamp(360.0, 860.0);
                let list_h = (ui.available_height() - 4.0).max(120.0);
                egui::ScrollArea::vertical()
                    .id_salt("mcp_audit_scroll")
                    .max_height(list_h)
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        ui.set_width(content_w);
                        ui.add_space(16.0);

                        // ---------- 活跃的连接 ----------
                        mcp_section_header(
                            ui,
                            &format!("活跃的连接 ({})", active_conns.len()),
                        );
                        ui.add_space(10.0);
                        if active_conns.is_empty() {
                            ui.label(
                                RichText::new("当前没有活跃的 MCP 客户端连接")
                                    .size(12.0)
                                    .color(Palette::TEXT_FAINT),
                            );
                        } else {
                            for c in &active_conns {
                                let selected = self.mcp_audit_conn_filter == Some(c.id);
                                Frame::new()
                                    .fill(Palette::BG_CARD)
                                    .stroke(if selected {
                                        Stroke::new(1.0, Palette::ACCENT)
                                    } else {
                                        Stroke::NONE
                                    })
                                    .corner_radius(8.0)
                                    .inner_margin(Margin::symmetric(14, 10))
                                    .show(ui, |ui| {
                                        ui.set_width((content_w - 28.0).max(200.0));
                                        ui.horizontal(|ui| {
                                            let (dot, _) = ui.allocate_exact_size(
                                                Vec2::splat(8.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(
                                                dot.center(),
                                                4.0,
                                                Palette::GREEN,
                                            );
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                ui.horizontal(|ui| {
                                                    ui.label(theme::semibold(
                                                        format!("#{} {}", c.id, c.display_name()),
                                                        13.0,
                                                        Palette::TEXT,
                                                    ));
                                                    if let Some(pid) = c.client_pid {
                                                        ui.label(
                                                            RichText::new(format!("PID {pid}"))
                                                                .size(11.0)
                                                                .color(Palette::TEXT_FAINT),
                                                        );
                                                    }
                                                });
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{} · 连接于 {} · 已持续 {} · {} 次调用",
                                                        c.peer_addr,
                                                        c.connected_at.format("%H:%M:%S"),
                                                        format_duration_secs(c.duration_secs()),
                                                        c.request_count,
                                                    ))
                                                    .size(11.5)
                                                    .color(Palette::TEXT_SUB),
                                                );
                                            });
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 6.0;
                                                    if small_button(ui, "断开", true).clicked() {
                                                        disconnect_id = Some(c.id);
                                                    }
                                                    let flt_txt = if selected {
                                                        "取消筛选"
                                                    } else {
                                                        "筛选日志"
                                                    };
                                                    if small_button(ui, flt_txt, true).clicked() {
                                                        toggle_conn_filter = Some(c.id);
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(6.0);
                            }
                        }

                        // ---------- 已断开的连接（本次启动后） ----------
                        ui.add_space(16.0);
                        let disc_title =
                            format!("已断开的连接（本次启动后） ({})", disconnected_conns.len());
                        let (dh_rect, dh_resp) = ui.allocate_exact_size(
                            Vec2::new(content_w, 22.0),
                            Sense::click(),
                        );
                        let dt = theme::anim(ui, "mcp_disc_hdr", dh_resp.hovered());
                        if dt > 0.0 {
                            ui.painter().rect_filled(
                                dh_rect,
                                5.0,
                                Color32::from_white_alpha((dt * 10.0) as u8),
                            );
                        }
                        let chev = Rect::from_center_size(
                            Pos2::new(dh_rect.min.x + 8.0, dh_rect.center().y),
                            Vec2::splat(11.0),
                        );
                        if self.mcp_disconnected_collapsed {
                            icons::chevron_right(ui.painter(), chev, Palette::TEXT_SUB);
                        } else {
                            icons::chevron_down(ui.painter(), chev, Palette::TEXT_SUB);
                        }
                        ui.painter().text(
                            Pos2::new(dh_rect.min.x + 20.0, dh_rect.center().y),
                            Align2::LEFT_CENTER,
                            &disc_title,
                            theme::font_semibold(13.0),
                            Palette::TEXT,
                        );
                        let line_x = dh_rect.min.x + 20.0 + text_width_est(&disc_title, 13.0) + 12.0;
                        if line_x < dh_rect.max.x {
                            ui.painter().line_segment(
                                [
                                    Pos2::new(line_x, dh_rect.center().y),
                                    Pos2::new(dh_rect.max.x, dh_rect.center().y),
                                ],
                                Stroke::new(1.0, Palette::BORDER),
                            );
                        }
                        if dh_resp.clicked() {
                            self.mcp_disconnected_collapsed = !self.mcp_disconnected_collapsed;
                        }

                        if !self.mcp_disconnected_collapsed {
                            ui.add_space(8.0);
                            if disconnected_conns.is_empty() {
                                ui.label(
                                    RichText::new("本次启动后暂无已断开的连接")
                                        .size(12.0)
                                        .color(Palette::TEXT_FAINT),
                                );
                            } else {
                                for c in &disconnected_conns {
                                    let selected = self.mcp_audit_conn_filter == Some(c.id);
                                    let disc_at = c
                                        .disconnected_at
                                        .map(|t| t.format("%H:%M:%S").to_string())
                                        .unwrap_or_default();
                                    Frame::new()
                                        .fill(Palette::BG_CARD)
                                        .stroke(if selected {
                                            Stroke::new(1.0, Palette::ACCENT)
                                        } else {
                                            Stroke::NONE
                                        })
                                        .corner_radius(8.0)
                                        .inner_margin(Margin::symmetric(14, 9))
                                        .show(ui, |ui| {
                                            ui.set_width((content_w - 28.0).max(200.0));
                                            ui.horizontal(|ui| {
                                                let (dot, _) = ui.allocate_exact_size(
                                                    Vec2::splat(8.0),
                                                    Sense::hover(),
                                                );
                                                ui.painter().circle_filled(
                                                    dot.center(),
                                                    4.0,
                                                    Palette::TEXT_FAINT,
                                                );
                                                ui.vertical(|ui| {
                                                    ui.spacing_mut().item_spacing.y = 2.0;
                                                    ui.label(theme::medium(
                                                        format!("#{} {}", c.id, c.display_name()),
                                                        12.5,
                                                        Palette::TEXT_DIM,
                                                    ));
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} · {} → {} ({}) · {} 次调用",
                                                            c.peer_addr,
                                                            c.connected_at.format("%H:%M:%S"),
                                                            disc_at,
                                                            format_duration_secs(c.duration_secs()),
                                                            c.request_count,
                                                        ))
                                                        .size(11.5)
                                                        .color(Palette::TEXT_FAINT),
                                                    );
                                                });
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        let flt_txt = if selected {
                                                            "取消筛选"
                                                        } else {
                                                            "筛选日志"
                                                        };
                                                        if small_button(ui, flt_txt, true).clicked()
                                                        {
                                                            toggle_conn_filter = Some(c.id);
                                                        }
                                                    },
                                                );
                                            });
                                        });
                                    ui.add_space(5.0);
                                }
                            }
                        }

                        // ---------- 审计日志 ----------
                        ui.add_space(20.0);
                        mcp_section_header(
                            ui,
                            &format!("审计日志 ({}/{})", filtered_logs.len(), audit_logs.len()),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("记录全部 MCP 工具与控制调用的入参和出参（敏感凭据已自动脱敏）；仅可通过 mcp_audit_log 只读查询。")
                                .size(11.5)
                                .color(Palette::TEXT_SUB),
                        );
                        ui.add_space(10.0);

                        // 搜索框
                        Frame::new()
                            .fill(Palette::BG_INPUT)
                            .corner_radius(8.0)
                            .inner_margin(Margin::symmetric(10, 0))
                            .show(ui, |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new((content_w - 20.0).max(120.0), 30.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        let (sr, _) = ui.allocate_exact_size(
                                            Vec2::splat(14.0),
                                            Sense::hover(),
                                        );
                                        icons::search(ui.painter(), sr, Palette::TEXT_SUB);
                                        ui.visuals_mut().weak_text_color =
                                            Some(Palette::PLACEHOLDER_LIGHT);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.mcp_audit_search)
                                                .frame(Frame::new())
                                                .align(Align2::LEFT_CENTER)
                                                .hint_text(
                                                    RichText::new("搜索工具名、入参或出参")
                                                        .font(FontId::proportional(13.0)),
                                                )
                                                .font(FontId::proportional(13.0))
                                                .text_color(Palette::TEXT)
                                                .desired_width(f32::INFINITY),
                                        );
                                    },
                                );
                            });

                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if mcp_pill_tab(
                                ui,
                                "全部",
                                self.mcp_audit_status_filter == AuditStatusFilter::All,
                            )
                            .clicked()
                            {
                                self.mcp_audit_status_filter = AuditStatusFilter::All;
                            }
                            if mcp_pill_tab(
                                ui,
                                "成功",
                                self.mcp_audit_status_filter == AuditStatusFilter::Ok,
                            )
                            .clicked()
                            {
                                self.mcp_audit_status_filter = AuditStatusFilter::Ok;
                            }
                            if mcp_pill_tab(
                                ui,
                                "失败",
                                self.mcp_audit_status_filter == AuditStatusFilter::Err,
                            )
                            .clicked()
                            {
                                self.mcp_audit_status_filter = AuditStatusFilter::Err;
                            }
                            if let Some(cid) = self.mcp_audit_conn_filter {
                                if small_button(ui, &format!("连接 #{cid} ×"), true).clicked() {
                                    toggle_conn_filter = Some(cid);
                                }
                            }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if small_button(
                                        ui,
                                        "清空记录",
                                        !audit_logs.is_empty() || !disconnected_conns.is_empty(),
                                    )
                                    .clicked()
                                    {
                                        clear_all = true;
                                    }
                                    if small_button(ui, "全部收起", self.mcp_audit_expanded.is_some())
                                        .clicked()
                                    {
                                        collapse_all = true;
                                    }
                                });
                        });
                        ui.add_space(10.0);

                        if filtered_logs.is_empty() {
                            ui.add_space(24.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(if audit_logs.is_empty() {
                                        "暂无调用记录，AI 客户端通过 MCP 调用工具后会实时展示在这里"
                                    } else {
                                        "没有匹配的审计日志"
                                    })
                                    .size(12.5)
                                    .color(Palette::TEXT_SUB),
                                );
                            });
                        } else {
                            // 按连接分组（按最近活动连接优先排序）
                            let mut conn_groups: Vec<(u64, Vec<&crate::control::McpAuditEntry>)> =
                                Vec::new();
                            for entry in &filtered_logs {
                                if let Some((_, list)) =
                                    conn_groups.iter_mut().find(|(cid, _)| *cid == entry.conn_id)
                                {
                                    list.push(entry);
                                } else {
                                    conn_groups.push((entry.conn_id, vec![entry]));
                                }
                            }

                            for (conn_id, entries) in conn_groups {
                                let conn_meta = active_conns
                                    .iter()
                                    .chain(disconnected_conns.iter())
                                    .find(|c| c.id == conn_id);
                                let is_active = conn_meta.is_some_and(|c| c.active);
                                let group_title = conn_meta
                                    .map(|c| format!("#{conn_id} {}", c.display_name()))
                                    .unwrap_or_else(|| {
                                        format!("#{conn_id} {}", entries[0].client_label)
                                    });
                                let group_sub = conn_meta
                                    .map(|c| c.peer_addr.as_str())
                                    .unwrap_or("");
                                let collapsed = q.is_empty()
                                    && self.mcp_audit_collapsed_conns.contains(&conn_id);

                                let (_, gh_rect) = ui.allocate_space(Vec2::new(content_w, 30.0));
                                let gh_resp = ui.interact(
                                    gh_rect,
                                    ui.make_persistent_id(("audit_group", conn_id)),
                                    Sense::click(),
                                );
                                #[cfg(debug_assertions)]
                                if std::env::var("SUN_DEBUG_POINTER").is_ok() {
                                    if let Some(hp) = ui.input(|i| i.pointer.hover_pos()) {
                                        eprintln!(
                                            "PTR pos=({:.0},{:.0}) in_gh={} gh_rect={:?} gh_hovered={}",
                                            hp.x,
                                            hp.y,
                                            gh_rect.contains(hp),
                                            gh_rect,
                                            gh_resp.hovered(),
                                        );
                                    }
                                }
                                let gt = theme::anim(
                                    ui,
                                    ("mcp_audit_grp", conn_id),
                                    gh_resp.hovered(),
                                );
                                ui.painter().rect_filled(
                                    gh_rect,
                                    7.0,
                                    theme::lerp_color(
                                        Palette::BG_CARD,
                                        Palette::BG_CARD_HOVER,
                                        gt,
                                    ),
                                );
                                let chev = Rect::from_center_size(
                                    Pos2::new(gh_rect.min.x + 12.0, gh_rect.center().y),
                                    Vec2::splat(11.0),
                                );
                                if collapsed {
                                    icons::chevron_right(ui.painter(), chev, Palette::TEXT_SUB);
                                } else {
                                    icons::chevron_down(ui.painter(), chev, Palette::TEXT_SUB);
                                }
                                ui.painter().circle_filled(
                                    Pos2::new(gh_rect.min.x + 26.0, gh_rect.center().y),
                                    3.8,
                                    if is_active {
                                        Palette::GREEN
                                    } else {
                                        Palette::TEXT_FAINT
                                    },
                                );
                                ui.painter().text(
                                    Pos2::new(gh_rect.min.x + 36.0, gh_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    &group_title,
                                    theme::font_semibold(12.5),
                                    Palette::TEXT,
                                );
                                let right_txt = if group_sub.is_empty() {
                                    format!(
                                        "{} · {} 条日志",
                                        if is_active { "活跃" } else { "已断开" },
                                        entries.len()
                                    )
                                } else {
                                    format!(
                                        "{group_sub} · {} · {} 条日志",
                                        if is_active { "活跃" } else { "已断开" },
                                        entries.len()
                                    )
                                };
                                ui.painter().text(
                                    Pos2::new(gh_rect.max.x - 12.0, gh_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    right_txt,
                                    theme::font_medium(11.5),
                                    Palette::TEXT_SUB,
                                );
                                if gh_resp.clicked() {
                                    toggle_group_conn = Some(conn_id);
                                }

                                if !collapsed {
                                    ui.add_space(4.0);
                                    Frame::new()
                                        .fill(Palette::BG_PANEL)
                                        .stroke(Stroke::new(1.0, Palette::BORDER))
                                        .corner_radius(8.0)
                                        .inner_margin(Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.set_width((content_w - 22.0).max(200.0));
                                            // 展开的条目要完整呈现（手风琴），不加内层滚动区裁剪。
                                            let card_w = (content_w - 50.0).max(180.0);
                                            for entry in entries {
                                                let expanded =
                                                    self.mcp_audit_expanded == Some(entry.seq);
                                                // 新日志会改变行号。让标题和复制按钮始终跟随同一条记录。
                                                let id = ui.make_persistent_id(("audit_entry", entry.seq));
                                                let scope = egui::UiBuilder::new().scope_id(id);
                                                let card = ui.scope_builder(scope, |ui| {
                                                    render_audit_entry_card(
                                                        ui,
                                                        entry,
                                                        card_w,
                                                        expanded,
                                                        &mut expand_seq,
                                                        &mut copy_toast,
                                                    );
                                                });
                                                if expanded && reveal_expanded {
                                                    reveal_audit_entry(ui, card.response.rect);
                                                }
                                                ui.add_space(6.0);
                                            }
                                        });
                                }
                                ui.add_space(10.0);
                            }
                        }
                        ui.add_space(24.0);
                    });
            });

        if let Some(cid) = toggle_group_conn {
            if !self.mcp_audit_collapsed_conns.remove(&cid) {
                self.mcp_audit_collapsed_conns.insert(cid);
            }
        }
        if let Some(cid) = disconnect_id {
            self.telemetry.disconnect_conn(cid);
            self.toast(format!("已断开连接 #{cid}"), false);
        }
        if let Some(cid) = toggle_conn_filter {
            if self.mcp_audit_conn_filter == Some(cid) {
                self.mcp_audit_conn_filter = None;
            } else {
                self.mcp_audit_conn_filter = Some(cid);
            }
        }
        if clear_all {
            self.telemetry.clear_history();
            self.jobs.retain(|j| j.job.running());
            self.mcp_audit_expanded = None;
            self.mcp_audit_collapsed_conns.clear();
            self.mcp_audit_conn_filter = None;
        }
        // 手风琴：点开一条就只展开这一条（完整显示），再点同一条则手动收起。
        if let Some(seq) = expand_seq {
            self.mcp_audit_expanded = (self.mcp_audit_expanded != Some(seq)).then_some(seq);
            self.mcp_audit_reveal_expanded = self.mcp_audit_expanded.is_some();
            ui.request_repaint();
        }
        if collapse_all {
            self.mcp_audit_expanded = None;
        }
        if let Some((text, msg)) = copy_toast {
            ui.ctx().copy_text(text);
            self.toast(msg, false);
        }
    }

    // ------------------------------------------------------------------
    // 弹窗
    // ------------------------------------------------------------------

    fn modals(&mut self, ctx: &egui::Context) {
        if let Some(sess) = &mut self.sftp_session {
            sess.tree_modal(ctx);
            sess.advance_transfers(ctx);
        }
        self.launch_modal(ctx);
        self.expire_approvals();
        self.pairing_modal(ctx);
        // MCP 工具调用授权
        if self.mcp_auth_prompt.is_none() {
            self.mcp_auth_prompt = self.mcp_auth_queue.pop_front();
        }
        let mcp_decision = self
            .mcp_auth_prompt
            .as_ref()
            .and_then(|prompt| mcp_auth_modal(ctx, prompt, &self.mcp_auth_queue));
        if let Some(dec) = mcp_decision {
            self.resolve_mcp_auth(ctx, dec);
        }

        // 主机密钥确认
        if self.host_key_prompt.is_none() {
            self.host_key_prompt = self.host_key_queue.pop_front();
        }
        let decision = self
            .host_key_prompt
            .as_ref()
            .and_then(|prompt| host_key_modal(ctx, prompt));
        if let Some(accept) = decision {
            self.resolve_host_key(accept);
        }

        // 密码输入（凭据仅存于内存）
        if let Some(mut prompt) = self.password_prompt.take() {
            match password_modal(ctx, &mut prompt) {
                PasswordDecision::None => self.password_prompt = Some(prompt),
                PasswordDecision::Cancel => {}
                PasswordDecision::Submit(password) => {
                    let mut profile = prompt.profile.clone();
                    profile.password = Some(password);
                    if let Err(e) = self.store.upsert_and_save(profile.clone()) {
                        prompt.error = Some(format!("保存凭据失败：{e:#}"));
                        self.password_prompt = Some(prompt);
                        return;
                    }
                    match prompt.target {
                        PasswordPromptTarget::Terminal => {
                            self.connect_profile(profile);
                        }
                        PasswordPromptTarget::Sftp => {
                            self.connect_sftp_profile(profile);
                        }
                    }
                }
            }
        }
    }

    /// 回答当前待确认的主机密钥（接受 / 拒绝）。
    fn resolve_host_key(&mut self, accept: bool) {
        // 控制命令可能在 `pump_events` 将提示放入队列后、`modals` 把它提升为
        // 当前提示前到达。此时也要直接消费队首，否则调用方会收到成功响应，
        // 但 SSH 任务仍然永远等不到 oneshot 回复。
        if self.host_key_prompt.is_none() {
            self.host_key_prompt = self.host_key_queue.pop_front();
        }
        let Some(mut prompt) = self.host_key_prompt.take() else {
            return;
        };
        if let Some(reply) = prompt.reply.take() {
            let _ = reply.send(accept);
        }
        if accept {
            self.known_hosts_cache = None;
        }
        if !accept && !prompt.mismatch {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == prompt.tab_id) {
                if tab.status == TabStatus::Connecting {
                    tab.status = TabStatus::Failed("已拒绝主机密钥，连接已取消".into());
                }
            }
            if let Some(sess) = &mut self.sftp_session {
                if sess.id == prompt.tab_id && sess.status == TabStatus::Connecting {
                    sess.status = TabStatus::Failed("已拒绝主机密钥，连接已取消".into());
                    sess.panel.error = Some("已拒绝主机密钥，连接已取消".into());
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 本地控制接口（MCP / 自动化）
    // ------------------------------------------------------------------

    fn pending_host_key(&self) -> Option<&HostKeyPrompt> {
        self.host_key_prompt
            .as_ref()
            .or_else(|| self.host_key_queue.front())
    }

    fn tab_index(&self, args: &Value) -> Result<usize, String> {
        if let Some(id) = args.get("tab_id").and_then(|v| v.as_str()) {
            self.tabs
                .iter()
                .position(|t| t.id.to_string() == id)
                .ok_or_else(|| format!("找不到标签页 {id}"))
        } else {
            self.active
                .filter(|i| *i < self.tabs.len())
                .ok_or_else(|| "当前没有打开的标签页".to_string())
        }
    }

    fn state_json(&self) -> Value {
        let profiles: Vec<Value> = self
            .store
            .profiles()
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "name": p.name,
                    "host": p.host,
                    "port": p.port,
                    "username": p.username,
                    "auth": match p.auth {
                        AuthMethod::Password => "password",
                        AuthMethod::PrivateKey { .. } => "private_key",
                    },
                    "group": p.group,
                    "color": p.color,
                    "save_secret": p.save_secret,
                    "has_password": p.password.is_some(),
                })
            })
            .collect();

        let sftp_visible = self.view == View::Sftp;
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|t| {
                let (status, detail) = match &t.status {
                    TabStatus::Connecting => ("connecting", None),
                    TabStatus::Connected => ("connected", None),
                    TabStatus::Closed(r) => ("closed", Some(r.clone())),
                    TabStatus::Failed(e) => ("failed", Some(e.clone())),
                };
                json!({
                    "id": t.id.to_string(),
                    "profile_id": t.profile.id,
                    "name": tab_title(t),
                    "target": t.profile.display_target(),
                    "status": status,
                    "status_detail": detail,
                    "host_key_warning": t.host_key_warning,
                    "mcp_controlled": t.is_mcp_controlled(),
                    "mcp_brave": t.mcp_brave,
                    "mcp_access": t.access,
                    "mcp_commands_count": t.mcp_commands.len(),
                    "sftp_open": sftp_visible,
                    "rows": t.term.rows(),
                    "cols": t.term.cols(),
                })
            })
            .collect();

        let sftp_json = match &self.sftp_session {
            Some(sess) => {
                let (status, detail) = match &sess.status {
                    TabStatus::Connecting => ("connecting", None),
                    TabStatus::Connected => ("connected", None),
                    TabStatus::Closed(r) => ("closed", Some(r.clone())),
                    TabStatus::Failed(e) => ("failed", Some(e.clone())),
                };
                json!({
                    "id": sess.id.to_string(),
                    "open": sftp_visible,
                    "selecting_host": self.sftp_selecting_host,
                    "connected": sess.status == TabStatus::Connected,
                    "status_state": status,
                    "status_detail": detail,
                    "profile_id": sess.profile.id,
                    "target": sess.profile.display_target(),
                    "host_key_warning": sess.host_key_warning,
                    "seq": sess.panel.op_seq,
                    "operation_pending": sess.panel.operation_pending,
                    "list_seq": sess.panel.list_seq,
                    "cwd": sess.panel.cwd,
                    "loading": sess.panel.loading,
                    "error": sess.panel.error,
                    "op_error": sess.panel.op_error,
                    "status": sess.panel.status,
                    "entries": sess.panel.entries.iter().map(|e| json!({
                        "name": e.name,
                        "is_dir": e.is_dir,
                        "is_symlink": e.is_symlink,
                        "size": e.size,
                        "modified": e.modified,
                    })).collect::<Vec<_>>(),
                    "progress": sess.panel.progress.as_ref().map(|p| json!({
                        "label": p.label,
                        "done": p.done,
                        "total": p.total,
                    })),
                })
            }
            None => json!({
                "id": Value::Null,
                "open": sftp_visible,
                "selecting_host": self.sftp_selecting_host,
                "connected": false,
                "status_state": "disconnected",
                "seq": 0,
                "operation_pending": false,
                "list_seq": 0,
                "cwd": "/",
                "loading": false,
                "error": Value::Null,
                "op_error": Value::Null,
                "status": Value::Null,
                "entries": [],
                "progress": Value::Null,
            }),
        };

        json!({
            "active_tab": self.active.and_then(|i| self.tabs.get(i)).map(|t| t.id.to_string()),
            "profiles": profiles,
            "profiles_error": self.store.load_error(),
            "tabs": tabs,
            "sftp": sftp_json,
            "host_key_prompt": self.pending_host_key().map(|p| json!({
                "tab_id": p.tab_id.to_string(),
                "host": p.host,
                "port": p.port,
                "fingerprint": p.fingerprint,
                "mismatch": p.mismatch,
            })),
            "password_prompt": self.password_prompt.as_ref().map(|p| json!({
                "profile_id": p.profile.id,
                "name": p.profile.name,
                "target": p.profile.display_target(),
            })),
        })
    }

    fn handle_control(
        &mut self,
        cmd: &str,
        args: &Value,
        conn_id: u64,
        client_label: &str,
    ) -> Result<Value, String> {
        self.check_access(cmd, args)?;
        self.host_decision(cmd, args)?;
        if cmd != "state" {
            let bypass = self.is_tab_brave(cmd, args);
            if !bypass {
                self.mcp_settings.check_control_cmd(cmd)?;
            } else if let Some(tool_name) = McpSettings::map_control_cmd_to_tool(cmd) {
                if self.mcp_settings.disabled_tools.contains(tool_name) {
                    return Err(format!("工具 {tool_name} 已在 Sun Shell MCP 设置中停用"));
                }
            }
        }
        // 与实际发送在同一次 UI 事件中校验，避免轮询后切换主机造成误操作。
        if matches!(
            cmd,
            "sftp_list"
                | "sftp_home"
                | "sftp_upload"
                | "sftp_download"
                | "sftp_delete"
                | "sftp_mkdir"
                | "sftp_rename"
        ) {
            let sess = self.sftp_session.as_ref().ok_or("SFTP 尚未连接")?;
            if let Some(id) = args.get("sftp_id") {
                if id.as_str() != Some(sess.id.to_string().as_str()) {
                    return Err("SFTP 会话已切换或断开，已停止操作".into());
                }
            }
            if args.get("tab_id").is_some()
                && (args["tab_id"].as_str().is_none()
                    || !sess.matches_profile(&self.tabs[self.tab_index(args)?].profile))
            {
                return Err("SFTP 主机与指定标签页不匹配".into());
            }
        }
        match cmd {
            "state" => {
                let mut result = self.client_state(conn_id);
                if self.check_client(conn_id, "sftp_list").is_err() {
                    result["sftp"] = Value::Null;
                }
                Ok(result)
            }
            "exec_command" => self.start_job(args, conn_id, client_label),
            "get_command" | "cancel_command" | "wait_output" => self.job_result(cmd, args, conn_id),

            "connect" => {
                let target = args
                    .get("profile")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 profile 参数（主机 id / 名称 / 地址）".to_string())?;
                let profile = self
                    .store
                    .profiles()
                    .iter()
                    .find(|p| p.id == target || p.name == target || p.host == target)
                    .cloned()
                    .ok_or_else(|| format!("找不到主机配置: {target}"))?;
                let tab_id = self.connect_profile(profile);
                if !tab_id.is_nil() {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.mark_mcp(conn_id, client_label);
                    }
                }
                let needs_password = tab_id.is_nil() && self.password_prompt.is_some();
                Ok(json!({
                    "tab_id": if needs_password { Value::Null } else { json!(tab_id.to_string()) },
                    "needs_password": needs_password,
                }))
            }

            "supply_password" => {
                let target = args
                    .get("profile")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 profile 参数".to_string())?;
                let password = args
                    .get("password")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 password 参数".to_string())?;
                let mut profile = self
                    .store
                    .profiles()
                    .iter()
                    .find(|p| p.id == target || p.name == target || p.host == target)
                    .cloned()
                    .ok_or_else(|| format!("找不到主机配置: {target}"))?;
                profile.password = Some(password.to_string());
                let saved = profile.save_secret;
                self.store
                    .upsert_and_save(profile.clone())
                    .map_err(|e| format!("保存凭据失败: {e}"))?;
                Ok(json!({ "profile_id": profile.id, "has_password": true, "saved": saved }))
            }

            "add_profile" => {
                let existing = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .and_then(|id| self.store.get(id).cloned());
                let profile = build_profile_from_args(existing, args)?;
                let profile = self.save_profile(profile)?;
                Ok(json!({
                    "id": profile.id,
                    "name": profile.name,
                    "host": profile.host,
                    "port": profile.port,
                    "username": profile.username,
                    "auth": match profile.auth {
                        AuthMethod::Password => "password",
                        AuthMethod::PrivateKey { .. } => "private_key",
                    },
                }))
            }

            "remove_profile" => {
                let target = args
                    .get("profile")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 profile 参数（主机 id / 名称 / 地址）".to_string())?;
                let id = self
                    .store
                    .profiles()
                    .iter()
                    .find(|p| p.id == target || p.name == target || p.host == target)
                    .map(|p| p.id.clone())
                    .ok_or_else(|| format!("找不到主机配置: {target}"))?;
                self.store
                    .remove_and_save(&id)
                    .map_err(|e| format!("保存配置失败: {e}"))?;
                Ok(json!({ "removed": id }))
            }

            "set_ui" => {
                if let Some(v) = args.get("view").and_then(|v| v.as_str()) {
                    self.view = match v {
                        "hosts" => View::Hosts,
                        "sftp" => View::Sftp,
                        "keychain" => View::Keychain,
                        "port_forwarding" => View::PortForwarding,
                        "snippets" => View::Snippets,
                        "known_hosts" => {
                            self.known_hosts_cache = None;
                            View::KnownHosts
                        }
                        "logs" => View::Logs,
                        "mcp" => {
                            self.mcp_client_statuses = None;
                            View::Mcp
                        }
                        "workspace" => View::Workspace,
                        "terminal" => View::Terminal,
                        other => return Err(format!("未知视图: {other}")),
                    };
                }
                if let Some(tab) = args.get("mcp_tab").and_then(|v| v.as_str()) {
                    self.mcp_sub_tab = match tab {
                        "server" => McpSubTab::Server,
                        "tools" => McpSubTab::Tools,
                        "audit" => McpSubTab::Audit,
                        "overview" => McpSubTab::Overview,
                        "timeline" => McpSubTab::Timeline,
                        "clients" => McpSubTab::Clients,
                        "policies" => McpSubTab::Policies,
                        other => return Err(format!("未知 MCP 子选项卡: {other}")),
                    };
                }
                if let Some(open) = args.get("settings_open").and_then(|v| v.as_bool()) {
                    self.terminal_settings_open = open;
                }
                if let Some(theme) = args.get("theme") {
                    if let Some(name) = theme.as_str() {
                        match TERM_THEMES
                            .iter()
                            .position(|t| t.name.eq_ignore_ascii_case(name))
                        {
                            Some(idx) => self.terminal_theme = idx,
                            None => return Err(format!("未知主题: {name}")),
                        }
                    } else if let Some(idx) = theme.as_u64() {
                        self.terminal_theme = (idx as usize).min(TERM_THEMES.len() - 1);
                    }
                }
                if let Some(size) = args.get("font_size").and_then(|v| v.as_f64()) {
                    self.terminal_font_size = (size as f32).clamp(9.0, 28.0);
                }
                if let Some(g) = args.get("group_filter") {
                    self.host_group_filter =
                        g.as_str().map(|s| s.to_string()).filter(|s| !s.is_empty());
                }
                if let Some(e) = args.get("editor") {
                    match e.as_str() {
                        Some("new") => self.open_editor(ProfileEditor::new()),
                        Some(name) => {
                            if let Some(p) = self
                                .store
                                .profiles()
                                .iter()
                                .find(|p| p.id == name || p.name == name || p.host == name)
                                .cloned()
                            {
                                self.open_editor(ProfileEditor::from_profile(&p));
                            } else {
                                return Err(format!("找不到主机配置: {name}"));
                            }
                        }
                        None => self.editor = None,
                    }
                }
                if let Some(open) = args.get("group_open").and_then(|v| v.as_bool()) {
                    if let Some(editor) = self.editor.as_mut() {
                        editor.group_open = open;
                    }
                }
                Ok(json!({
                    "view": format!("{:?}", self.view).to_lowercase(),
                    "settings_open": self.terminal_settings_open,
                    "theme": TERM_THEMES[self.terminal_theme.min(TERM_THEMES.len() - 1)].name,
                    "font_size": self.terminal_font_size,
                    "group_filter": self.host_group_filter,
                }))
            }

            "close_tab" => {
                let idx = self.tab_index(args)?;
                self.close_tab(idx);
                Ok(json!({ "closed": true }))
            }

            "disconnect" => {
                let idx = self.tab_index(args)?;
                let _ = self.tabs[idx].cmd_tx.send(SessionCommand::Disconnect);
                Ok(json!({ "disconnected": true }))
            }

            "focus_tab" => {
                let idx = self.tab_index(args)?;
                self.tabs[idx].mark_mcp(conn_id, client_label);
                self.active = Some(idx);
                self.view = View::Terminal;
                Ok(json!({ "active_tab": self.tabs[idx].id.to_string() }))
            }

            "input" => {
                let idx = self.tab_index(args)?;
                let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let enter = args.get("enter").and_then(|v| v.as_bool()).unwrap_or(false);
                let mut bytes = text.as_bytes().to_vec();
                if enter {
                    bytes.push(b'\r');
                }
                let tab = &mut self.tabs[idx];
                if tab.status != TabStatus::Connected {
                    return Err("标签页尚未连接，无法输入".into());
                }
                tab.mark_mcp(conn_id, client_label);
                tab.mcp_commands.push_front(AiCommandRecord {
                    time: chrono::Local::now(),
                    client_label: if client_label.is_empty() {
                        "MCP 客户端".to_string()
                    } else {
                        client_label.to_string()
                    },
                    command: text.replace('\r', "\\r").replace('\n', "\\n"),
                    enter,
                });
                while tab.mcp_commands.len() > 100 {
                    tab.mcp_commands.pop_back();
                }
                tab.term.scroll_to_bottom();
                tab.cmd_tx
                    .send(SessionCommand::Input(bytes.clone()))
                    .map_err(|_| "会话已关闭，发送输入失败".to_string())?;
                self.ctx.request_repaint();
                Ok(json!({ "sent_bytes": bytes.len() }))
            }

            "screen" => {
                let idx = self.tab_index(args)?;
                self.tabs[idx].mark_mcp(conn_id, client_label);
                let tab = &self.tabs[idx];
                let screen = tab.term.screen();
                let raw = screen.contents();
                let text = raw.lines().map(|l| l.trim_end()).collect::<Vec<_>>().join(
                    "
",
                );
                let (crow, ccol) = screen.cursor_position();
                let (status, detail) = match &tab.status {
                    TabStatus::Connecting => ("connecting", None),
                    TabStatus::Connected => ("connected", None),
                    TabStatus::Closed(r) => ("closed", Some(r.clone())),
                    TabStatus::Failed(e) => ("failed", Some(e.clone())),
                };
                Ok(json!({
                    "tab_id": tab.id.to_string(),
                    "rows": tab.term.rows(),
                    "cols": tab.term.cols(),
                    "cursor": [crow, ccol],
                    "alternate_screen": screen.alternate_screen(),
                    "status": status,
                    "status_detail": detail,
                    "text": text.trim_end(),
                }))
            }

            "host_key_reply" => {
                let Some(prompt) = self.pending_host_key() else {
                    return Err("当前没有待确认的主机密钥".into());
                };
                let accept = args
                    .get("accept")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| "缺少 accept 参数（必须为布尔值）".to_string())?;
                if let Some(tab_id) = args.get("tab_id").and_then(|v| v.as_str()) {
                    if prompt.tab_id.to_string() != tab_id {
                        return Err("待确认的主机密钥不属于指定标签页".into());
                    }
                }
                if prompt.mismatch && accept {
                    return Err("主机密钥已变更，不能直接接受，请先处理 known_hosts".into());
                }
                self.resolve_host_key(accept);
                Ok(json!({ "accepted": accept }))
            }

            "sftp_connect" => {
                let profile = if let Some(target) = args.get("profile").and_then(|v| v.as_str()) {
                    self.store
                        .profiles()
                        .iter()
                        .find(|p| p.id == target || p.name == target || p.host == target)
                        .cloned()
                        .ok_or_else(|| format!("找不到主机配置: {target}"))?
                } else if args.get("tab_id").is_some() {
                    let idx = self.tab_index(args)?;
                    self.tabs[idx].profile.clone()
                } else {
                    return Err("缺少 profile 或 tab_id 参数".to_string());
                };
                self.view = View::Sftp;
                let sftp_id = self.connect_sftp_profile(profile);
                let needs_password = sftp_id.is_nil() && self.password_prompt.is_some();
                Ok(json!({
                    "sftp_id": if needs_password { Value::Null } else { json!(sftp_id.to_string()) },
                    "needs_password": needs_password,
                }))
            }

            "sftp_disconnect" => {
                self.disconnect_sftp();
                Ok(json!({ "disconnected": true }))
            }

            "sftp_toggle" => {
                let open = args.get("open").and_then(|v| v.as_bool()).unwrap_or(true);
                if open {
                    if let Some(target) = args.get("profile").and_then(|v| v.as_str()) {
                        let profile = self
                            .store
                            .profiles()
                            .iter()
                            .find(|p| p.id == target || p.name == target || p.host == target)
                            .cloned()
                            .ok_or_else(|| format!("找不到主机配置: {target}"))?;
                        self.connect_sftp_profile(profile);
                    } else if args.get("tab_id").is_some() {
                        let idx = self.tab_index(args)?;
                        let profile = self.tabs[idx].profile.clone();
                        let already_connected = self.sftp_session.as_ref().is_some_and(|s| {
                            s.matches_profile(&profile)
                                && matches!(s.status, TabStatus::Connecting | TabStatus::Connected)
                        });
                        if !already_connected {
                            self.connect_sftp_profile(profile);
                        } else {
                            self.sftp_selecting_host = false;
                        }
                    }
                    self.view = View::Sftp;
                } else if self.view == View::Sftp {
                    self.view = View::Hosts;
                }
                Ok(json!({
                    "sftp_open": self.view == View::Sftp,
                    "selecting_host": self.sftp_session.is_none() || self.sftp_selecting_host,
                }))
            }

            "sftp_list" => {
                let sess = self
                    .sftp_session
                    .as_mut()
                    .ok_or_else(|| "SFTP 尚未连接，请先选择并连接主机".to_string())?;
                if sess.panel.is_busy() {
                    return Err("已有 SFTP 操作或目录请求正在进行".into());
                }
                let path = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| sess.panel.cwd.clone());
                dispatch_sftp_session(sess, SftpCommand::List { path: path.clone() })?;
                self.listing_grants
                    .insert(conn_id, (sess.id, sess.panel.list_seq.wrapping_add(1)));
                Ok(json!({ "requested": path }))
            }

            "sftp_home" => {
                let sess = self
                    .sftp_session
                    .as_mut()
                    .ok_or_else(|| "SFTP 尚未连接，请先选择并连接主机".to_string())?;
                if sess.panel.is_busy() {
                    return Err("已有 SFTP 操作或目录请求正在进行".into());
                }
                dispatch_sftp_session(sess, SftpCommand::Home)?;
                Ok(json!({ "requested": true }))
            }

            "sftp_upload" => {
                let local = args
                    .get("local")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 local 参数".to_string())?
                    .to_string();
                let remote_dir = {
                    let sess = self
                        .sftp_session
                        .as_ref()
                        .ok_or_else(|| "SFTP 尚未连接，请先选择并连接主机".to_string())?;
                    args.get("remote_dir")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| sess.panel.cwd.clone())
                };
                self.dispatch_sftp_op(
                    "开始上传…",
                    SftpCommand::Upload {
                        local: local.into(),
                        remote_dir,
                        overwrite: sftp_overwrite(args)?,
                    },
                )?;
                Ok(json!({ "started": true }))
            }

            "sftp_download" => {
                let remote = args
                    .get("remote")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 remote 参数".to_string())?
                    .to_string();
                let local = args
                    .get("local")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 local 参数".to_string())?
                    .to_string();
                self.dispatch_sftp_op(
                    "开始下载…",
                    SftpCommand::Download {
                        remote,
                        local: local.into(),
                        overwrite: sftp_overwrite(args)?,
                    },
                )?;
                Ok(json!({ "started": true }))
            }

            "sftp_mkdir" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 name 参数".to_string())?
                    .to_string();
                let parent = {
                    let sess = self
                        .sftp_session
                        .as_ref()
                        .ok_or_else(|| "SFTP 尚未连接，请先选择并连接主机".to_string())?;
                    args.get("parent")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| sess.panel.cwd.clone())
                };
                self.dispatch_sftp_op("正在创建目录…", SftpCommand::Mkdir { parent, name })?;
                Ok(json!({ "started": true }))
            }

            "sftp_delete" => {
                let path = args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 path 参数".to_string())?
                    .to_string();
                let is_dir = args
                    .get("is_dir")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.dispatch_sftp_op("正在删除…", SftpCommand::Delete { path, is_dir })?;
                Ok(json!({ "started": true }))
            }

            "sftp_rename" => {
                let from = args
                    .get("from")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 from 参数".to_string())?
                    .to_string();
                let to = args
                    .get("to")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "缺少 to 参数".to_string())?
                    .to_string();
                self.dispatch_sftp_op("正在重命名…", SftpCommand::Rename { from, to })?;
                Ok(json!({ "started": true }))
            }

            "mcp_audit_log" => {
                let (active, disconnected, logs) = self.telemetry.snapshot();
                let limit = args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(50)
                    .clamp(1, 200) as usize;
                let tool_filter = args
                    .get("tool")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty());
                let status_filter = args.get("status").and_then(|v| v.as_str()).unwrap_or("all");
                let conn_filter = args.get("conn_id").and_then(|v| v.as_u64());
                let filtered: Vec<Value> = logs
                    .iter()
                    .filter(|e| {
                        tool_filter
                            .as_ref()
                            .is_none_or(|t| e.tool.to_lowercase().contains(t))
                    })
                    .filter(|e| match status_filter {
                        "ok" => e.ok,
                        "error" => !e.ok,
                        _ => true,
                    })
                    .filter(|e| conn_filter.is_none_or(|cid| e.conn_id == cid))
                    .take(limit)
                    .map(|e| e.to_json())
                    .collect();
                Ok(json!({
                    "read_only": true,
                    "active_connections": active.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
                    "disconnected_connections": disconnected.iter().map(|c| c.to_json()).collect::<Vec<_>>(),
                    "audit_logs": filtered,
                    "total_audit_logs": logs.len(),
                }))
            }

            other => Err(format!("未知控制命令: {other}")),
        }
    }

    /// 控制接口发起 SFTP 文件操作：保证严格串行并同步界面状态。
    fn dispatch_sftp_op(&mut self, status: &str, cmd: SftpCommand) -> Result<(), String> {
        let sess = self
            .sftp_session
            .as_mut()
            .ok_or_else(|| "SFTP 尚未连接，请先选择并连接主机".to_string())?;
        if sess.status != TabStatus::Connected {
            return Err("SFTP 尚未连接，请等待连接完成或重选主机".into());
        }
        if sess.panel.operation_pending || sess.transfers.active() {
            return Err("已有 SFTP 文件操作正在进行".into());
        }
        if sess.panel.loading {
            return Err("SFTP 目录正在加载，请稍后重试".into());
        }
        dispatch_sftp_session(sess, cmd)?;
        sess.panel.status = Some(status.to_string());
        Ok(())
    }

    fn resolve_target_tab(&self, tool_or_cmd: &str, args: &Value) -> Option<(Uuid, String, bool)> {
        if matches!(
            tool_or_cmd,
            "get_command" | "wait_output" | "cancel_command"
        ) {
            let job = self
                .jobs
                .iter()
                .find(|j| args["job_id"] == j.id.to_string())?;
            let t = self.tabs.iter().find(|t| t.id == job.tab)?;
            return Some((t.id, tab_title(t), t.mcp_brave));
        }
        let tab_scoped = matches!(
            tool_or_cmd,
            "send_input"
                | "exec_command"
                | "input"
                | "close_tab"
                | "focus_tab"
                | "disconnect"
                | "host_key_reply"
                | "get_screen"
                | "screen"
        );
        if !tab_scoped
            && !(matches!(tool_or_cmd, "sftp_connect" | "sftp_toggle" | "open_sftp")
                && args["tab_id"].is_string())
        {
            return None;
        }
        let prompt_id = (tool_or_cmd == "host_key_reply")
            .then(|| self.pending_host_key().map(|p| p.tab_id.to_string()))
            .flatten();
        let idx = if let Some(id) = args
            .get("tab_id")
            .and_then(|v| v.as_str())
            .or(prompt_id.as_deref())
        {
            self.tabs.iter().position(|t| t.id.to_string() == id)
        } else {
            self.active.filter(|&i| i < self.tabs.len())
        }?;
        let t = &self.tabs[idx];
        Some((t.id, tab_title(t), t.mcp_brave))
    }

    fn check_access(&self, cmd: &str, args: &Value) -> Result<(), String> {
        if self.privacy.enabled {
            return Err("隐私模式已暂停 MCP 请求".into());
        }
        if self.mcp_paused {
            return Err("MCP 已全局暂停".into());
        }
        if cmd == "screenshot" && self.tabs.iter().any(|t| t.access != Access::Open) {
            return Err("存在已暂停或已收回的窗口，禁止截图".into());
        }
        if let Some((id, _, _)) = self.resolve_target_tab(cmd, args) {
            if let Some(t) = self.tabs.iter().find(|t| t.id == id) {
                match t.access {
                    Access::Paused => return Err("此窗口已暂停 AI".into()),
                    Access::Revoked => return Err("此窗口的 AI 权限已收回".into()),
                    Access::Open => {}
                }
            }
        }
        Ok(())
    }

    fn deny_pending(&mut self, matches: impl Fn(&McpAuthPrompt) -> bool) {
        if let Some(p) = self.mcp_auth_prompt.take() {
            self.mcp_auth_queue.push_front(p);
        }
        for p in std::mem::take(&mut self.mcp_auth_queue) {
            if matches(&p) {
                self.complete_mcp_auth(&self.ctx.clone(), p, false);
            } else {
                self.mcp_auth_queue.push_back(p);
            }
        }
    }

    fn set_access(&mut self, idx: usize, access: Access) {
        let t = &mut self.tabs[idx];
        t.access = access;
        let id = t.id;
        if access != Access::Open {
            self.grants.retain(|(_, tid, _), _| *tid != id);
            t.mcp_controlled_by.clear();
            t.mcp_pulse_until = None;
            if access == Access::Revoked {
                t.mcp_brave = false;
                t.mcp_last_client = None;
            }
            self.deny_pending(|p| p.target_tab_id == Some(id) || p.tool == "screenshot");
        }
    }

    fn interrupt_tab(&mut self, idx: usize) {
        if self.tabs[idx].access == Access::Open {
            self.set_access(idx, Access::Paused);
        }
        let failed = self.tabs[idx]
            .cmd_tx
            .send(SessionCommand::Input(vec![3]))
            .is_err();
        self.toast(
            if failed {
                "中断发送失败"
            } else {
                "已发送 Ctrl+C，请检查终端输出"
            },
            failed,
        );
    }

    fn pause_all(&mut self) {
        self.mcp_paused = true;
        self.pairs.clear_pending();
        self.grants.clear();
        self.deny_pending(|_| true);
        self.ctx.request_repaint();
    }

    /// 普通和隐私视图都先布局标题栏，避免占用 macOS 原生窗口按钮的位置。
    fn mcp_pause_banner(&mut self, ui: &mut Ui) {
        if !self.mcp_paused {
            return;
        }
        egui::Panel::top("mcp_pause_banner")
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(theme::lerp_color(Palette::BG_PANEL, Palette::AMBER, 0.08))
                    .inner_margin(Margin::symmetric(16, 5)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    // 三段文字统一 13px，同一基线上光学对齐，避免混排大小不一。
                    ui.label(theme::semibold("MCP 已全局暂停", 13.0, Palette::AMBER));
                    ui.label(theme::medium(
                        "已发送的操作可能仍在执行",
                        13.0,
                        Palette::TEXT_DIM,
                    ));
                    if small_button_sized(ui, "恢复全局 MCP", true, 13.0).clicked() {
                        self.mcp_paused = false;
                        ui.ctx().request_repaint();
                    }
                });
            });
    }

    fn is_tab_brave(&self, tool_or_cmd: &str, args: &Value) -> bool {
        self.mcp_settings.brave_mode
            || self
                .resolve_target_tab(tool_or_cmd, args)
                .is_some_and(|(_, _, brave)| brave)
    }

    /// 处理控制端口收到的命令（每帧调用）。
    fn pump_control(&mut self, ctx: &egui::Context) {
        let Some(server) = &self.control else { return };
        let mut calls = Vec::new();
        while let Ok(call) = server.calls.try_recv() {
            calls.push(call);
        }
        for call in calls {
            self.route_client(ctx, call);
        }
    }

    fn dispatch_call(&mut self, ctx: &egui::Context, mut call: control::ControlCall) {
        let client_tool = if call.cmd == "_mcp_authorize" {
            call.args["tool"].as_str().unwrap_or_default()
        } else {
            policy::tool_name(&call.cmd, &call.args)
        };
        if let Err(e) = self.check_client(call.conn_id, client_tool) {
            let _ = call.reply.send(Err(e));
            return;
        }
        // 桥接进程的预检仅检查开关。实际权限判断在绑定目标后进行，所有传输一致。
        if call.cmd == "_mcp_authorize" {
            let tool = call.args["tool"].as_str().unwrap_or_default();
            let result = self
                .check_access(tool, &call.args["args"])
                .and_then(|_| self.mcp_settings.check_tool_allowed(tool));
            let _ = call.reply.send(result.map(|_| json!({"preflight":true})));
            return;
        }
        if call.args.is_null() {
            call.args = json!({});
        }
        if !call.args.is_object() {
            let _ = call.reply.send(Err("控制参数必须为对象".into()));
            return;
        }
        let target = self.resolve_target_tab(&call.cmd, &call.args);
        if let Some((id, _, _)) = &target {
            call.args["tab_id"] = json!(id);
        }
        if call.cmd.starts_with("sftp_") && call.args.get("sftp_id").is_none() {
            if let Some(sess) = &self.sftp_session {
                call.args["sftp_id"] = json!(sess.id);
            }
        }
        let tool = policy::tool_name(&call.cmd, &call.args).to_string();
        let decision = self
            .check_access(&call.cmd, &call.args)
            .and_then(|_| self.mcp_settings.check_tool_allowed(&tool))
            .and_then(|_| self.host_decision(&call.cmd, &call.args));
        let grant_key = target
            .as_ref()
            .filter(|_| {
                matches!(tool.as_str(), "send_input" | "exec_command")
                    && matches!(decision, Ok(None))
            })
            .map(|t| (call.conn_id, t.0, tool.clone()));
        let temporary = grant_key
            .as_ref()
            .and_then(|k| self.grants.get(k))
            .is_some_and(|until| Instant::now() < *until);
        let requires = match decision {
            Err(e) => {
                let _ = call.reply.send(Err(e));
                return;
            }
            Ok(Some(ask)) => ask,
            Ok(None) => {
                !self.is_tab_brave(&call.cmd, &call.args)
                    && self.mcp_settings.needs_authorization(&tool)
            }
        };
        if requires && !temporary {
            if self.mcp_auth_queue.len() >= 64 {
                let _ = call.reply.send(Err("审批队列已满".into()));
                return;
            }
            let target_key = self.approval_target(&call);
            let profile = self.policy_profile(&call.cmd, &call.args);
            let target_tab_name = profile
                .map(|p| format!("{} · {}", p.name, p.display_target()))
                .or_else(|| target.as_ref().map(|v| v.1.clone()));
            let description = MCP_TOOLS
                .iter()
                .find(|t| t.name == tool)
                .map(|t| t.description)
                .unwrap_or("")
                .to_string();
            let args_pretty =
                serde_json::to_string_pretty(&redact_audit_value(&call.args)).unwrap_or_default();
            self.mcp_auth_queue.push_back(McpAuthPrompt {
                requested: Instant::now(),
                target_key,
                grant_key,
                tool,
                description,
                client_label: call.client_label.clone(),
                conn_id: call.conn_id,
                target_tab_id: target.map(|v| v.0),
                target_tab_name,
                args_pretty,
                call,
            });
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
            ctx.request_repaint();
        } else {
            self.execute_control_call(
                ctx,
                call.cmd,
                call.args,
                call.conn_id,
                call.client_label,
                call.reply,
            );
        }
    }

    fn execute_control_call(
        &mut self,
        _ctx: &egui::Context,
        cmd: String,
        args: Value,
        conn_id: u64,
        client_label: String,
        reply: std::sync::mpsc::Sender<Result<Value, String>>,
    ) {
        if let Err(e) = self.check_client(conn_id, policy::tool_name(&cmd, &args)) {
            let _ = reply.send(Err(e));
            return;
        }
        if let Err(e) = self.check_access(&cmd, &args) {
            let _ = reply.send(Err(e));
            return;
        }
        if let Err(e) = self
            .mcp_settings
            .check_tool_allowed(policy::tool_name(&cmd, &args))
            .and_then(|_| self.host_decision(&cmd, &args))
        {
            let _ = reply.send(Err(e));
            return;
        }
        if cmd == "screenshot" {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if path.is_empty() {
                let _ = reply.send(Err("缺少 path 参数".into()));
                return;
            }
            if !path.to_lowercase().ends_with(".png") {
                let _ = reply.send(Err("截图路径应以 .png 结尾".into()));
                return;
            }
            self.request_shot(Some(privacy::Remote {
                path,
                conn: conn_id,
                reply,
            }));
            return;
        }
        if cmd == "wait_output" {
            let secs = args["wait_secs"].as_u64().unwrap_or(15).clamp(1, 60);
            self.waits.push(jobs::Wait {
                args,
                conn_id,
                reply,
                deadline: Instant::now() + Duration::from_secs(secs),
            });
            return;
        }
        let res = self.handle_control(cmd.as_str(), &args, conn_id, &client_label);
        let _ = reply.send(res);
    }

    fn complete_mcp_auth(&mut self, ctx: &egui::Context, prompt: McpAuthPrompt, allow: bool) {
        if allow
            && (prompt.requested.elapsed().as_secs() >= 70
                || self.approval_target(&prompt.call) != prompt.target_key)
        {
            let _ = prompt
                .call
                .reply
                .send(Err("授权超时或操作目标已变化，请重试".into()));
            return;
        }
        let call = prompt.call;
        if !allow {
            let _ = call
                .reply
                .send(Err(format!("用户拒绝执行 MCP 工具: {}", prompt.tool)));
            return;
        }
        self.execute_control_call(
            ctx,
            call.cmd,
            call.args,
            call.conn_id,
            call.client_label,
            call.reply,
        );
    }

    fn resolve_mcp_auth(&mut self, ctx: &egui::Context, decision: McpAuthDecision) {
        if self.mcp_auth_prompt.is_none() {
            self.mcp_auth_prompt = self.mcp_auth_queue.pop_front();
        }
        let Some(prompt) = self.mcp_auth_prompt.take() else {
            return;
        };
        match decision {
            McpAuthDecision::Allow => {
                self.complete_mcp_auth(ctx, prompt, true);
            }
            McpAuthDecision::Timed => {
                if let Some(key) = prompt.grant_key.clone().filter(|_| {
                    prompt.requested.elapsed().as_secs() < 70
                        && self.approval_target(&prompt.call) == prompt.target_key
                }) {
                    self.grants
                        .insert(key, Instant::now() + Duration::from_secs(300));
                }
                self.complete_mcp_auth(ctx, prompt, true);
            }
            McpAuthDecision::Inspect(i) => {
                self.mcp_auth_prompt = self.mcp_auth_queue.remove(i);
                self.mcp_auth_queue.push_front(prompt);
            }
            McpAuthDecision::DenyAll => {
                self.complete_mcp_auth(ctx, prompt, false);
                self.deny_pending(|_| true);
            }
            McpAuthDecision::Deny => {
                self.complete_mcp_auth(ctx, prompt, false);
            }
        }
    }

    fn approve_tab_pending_mcp_auth(&mut self, ctx: egui::Context, tab_id: Uuid) {
        self.recheck_pending(&ctx, Some(tab_id));
    }
    fn approve_all_pending_mcp_auth(&mut self, ctx: egui::Context) {
        self.recheck_pending(&ctx, None);
    }
    fn recheck_pending(&mut self, ctx: &egui::Context, tab_id: Option<Uuid>) {
        if let Some(p) = self.mcp_auth_prompt.take() {
            self.mcp_auth_queue.push_front(p);
        }
        for p in std::mem::take(&mut self.mcp_auth_queue) {
            if tab_id.is_none() || p.target_tab_id == tab_id {
                self.dispatch_call(ctx, p.call);
            } else {
                self.mcp_auth_queue.push_back(p);
            }
        }
    }

    fn render_toast(&mut self, ctx: &egui::Context) {
        let Some(toast) = self.toast.take() else {
            return;
        };
        if toast.at.elapsed() >= TOAST_DURATION {
            return;
        }
        let (fill, stroke, text_color) = if toast.error {
            (
                Color32::from_rgb(0x3A, 0x1E, 0x26),
                Color32::from_rgb(0x6E, 0x3A, 0x44),
                Color32::from_rgb(0xFF, 0xD7, 0xD7),
            )
        } else {
            (Palette::BG_CARD, Palette::BORDER_STRONG, Palette::TEXT)
        };
        egui::Area::new(Id::unique("toast"))
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -24.0))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(fill)
                    .stroke(Stroke::new(1.0, stroke))
                    .corner_radius(8.0)
                    .inner_margin(Margin::symmetric(16, 9))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(&toast.text)
                                .font(theme::font_medium(12.5))
                                .color(text_color),
                        );
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(150));
        self.toast = Some(toast);
    }
}

impl eframe::App for SunApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.pump_events();
        let ctx = ui.ctx().clone();
        if ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::Escape,
            )
        }) {
            self.pause_all();
        }

        // macOS：把原生红绿灯垂直居中到自绘顶栏里（内容延伸到标题栏下方）。
        #[cfg(target_os = "macos")]
        _frame.set_traffic_lights_position(&ctx, egui::Rangef::new(0.0, TOP_BAR_H), 16.0);

        let mods = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        if ctx.input_mut(|i| i.consume_key(mods, egui::Key::P)) {
            self.toggle_privacy();
        }
        if ctx.input_mut(|i| i.consume_key(mods, egui::Key::S)) {
            self.request_shot(None);
        }
        if self.privacy.enabled {
            self.private_page(ui);
            self.pump_control(&ctx);
            self.pump_waits();
            self.screenshot_ui(&ctx);
            return;
        }
        // 终端视图下顶栏与终端同色，融为一体。
        let top_fill = if self.view == View::Terminal {
            let idx = self.terminal_theme.min(TERM_THEMES.len() - 1);
            TERM_THEMES[idx].bg
        } else {
            Palette::BG_TOP
        };
        let top_resp = egui::Panel::top("topbar")
            .exact_size(TOP_BAR_H)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(top_fill)
                    .inner_margin(Margin::symmetric(10, 0)),
            )
            .show(ui, |ui| self.top_bar(ui));
        // 非终端视图：顶栏底部 1px 分隔线（终端视图下顶栏与终端融为一体）
        if self.view != View::Terminal {
            let r = top_resp.response.rect;
            ui.painter().line_segment(
                [
                    Pos2::new(r.min.x, r.max.y - 0.5),
                    Pos2::new(r.max.x, r.max.y - 0.5),
                ],
                Stroke::new(1.0, Palette::BORDER),
            );
        }

        self.mcp_pause_banner(ui);

        // 新建 / 编辑主机：右侧抽屉面板（只属于主机视图；连接进入终端视图后自动收起）
        if self.view == View::Hosts {
            if let Some(mut editor) = self.editor.take() {
                let mut action = EditorAction::None;
                egui::Panel::right("host_editor")
                    .resizable(false)
                    .exact_size(348.0)
                    .show_separator_line(true)
                    .frame(Frame::new().fill(Palette::BG_WINDOW))
                    .show(ui, |ui| {
                        action = editor.show_panel(ui);
                    });
                let connect = matches!(action, EditorAction::SaveAndConnect(_));
                match action {
                    EditorAction::None => self.editor = Some(editor),
                    EditorAction::Cancel => {}
                    EditorAction::Save(profile) | EditorAction::SaveAndConnect(profile) => {
                        match self.save_profile(profile) {
                            Ok(profile) if connect => {
                                self.connect_profile(profile);
                            }
                            Ok(_) => {}
                            Err(error) => {
                                editor.error = Some(error);
                                self.editor = Some(editor);
                            }
                        }
                    }
                }
            }
        } else {
            self.editor = None;
        }

        if self.view != View::Terminal && self.view != View::Sftp {
            egui::Panel::left("nav")
                .resizable(false)
                .exact_size(SIDEBAR_W)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(Palette::BG_SIDEBAR)
                        .inner_margin(Margin::symmetric(8, 10)),
                )
                .show(ui, |ui| self.nav_sidebar(ui));
        }

        egui::CentralPanel::no_frame()
            .frame(Frame::new().fill(Palette::BG_WINDOW))
            .show(ui, |ui| self.central(ui));

        self.pump_control(&ctx);
        self.pump_waits();
        self.modals(&ctx);
        self.render_toast(&ctx);
        self.screenshot_ui(&ctx);
    }
}

// ----------------------------------------------------------------------
// 组件
// ----------------------------------------------------------------------

/// 估算文本宽度（用于自绘 pill / 卡片时的布局）。
fn text_width_est(s: &str, size: f32) -> f32 {
    s.chars()
        .map(|c| if c.is_ascii() { size * 0.58 } else { size })
        .sum()
}

/// 顶栏 pill 按钮（图标 + 文字）。
fn pill_button(
    ui: &mut Ui,
    icon: fn(&Painter, Rect, Color32),
    label: &str,
    active: bool,
) -> Response {
    let text_w = text_width_est(label, 12.5);
    let w = 10.0 + 15.0 + 6.0 + text_w + 10.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let t = theme::anim(ui, ("pill", label), resp.hovered() || active);
    let painter = ui.painter_at(rect);
    let bg = if active {
        Color32::from_white_alpha(26)
    } else {
        Color32::from_white_alpha((t * 14.0) as u8)
    };
    if bg.a() > 0 {
        painter.rect_filled(rect, 6.0, bg);
    }
    let color = if active {
        Palette::TEXT
    } else {
        theme::lerp_color(Color32::from_rgb(0xB9, 0xBD, 0xD0), Palette::TEXT, t)
    };
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 10.0 + 7.5, rect.center().y),
        Vec2::splat(15.0),
    );
    icon(&painter, icon_rect, color);
    painter.text(
        Pos2::new(rect.min.x + 10.0 + 15.0 + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font_medium(12.5),
        color,
    );
    resp
}

/// 顶栏当前终端窗口 Brave 模式切换按钮。
fn window_brave_pill(ui: &mut Ui, win_brave: bool, global_brave: bool) -> Response {
    let label = if win_brave { "Brave 已开" } else { "Brave" };
    let text_w = text_width_est(label, 11.5);
    let w = 8.0 + 13.0 + 5.0 + text_w + 8.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
    let t = theme::anim(ui, "win_brave_btn", resp.hovered() || win_brave);
    let painter = ui.painter_at(rect);
    let bg = if win_brave {
        Color32::from_rgba_unmultiplied(0xFB, 0xBF, 0x24, 38)
    } else if t > 0.0 {
        Color32::from_white_alpha((t * 16.0) as u8)
    } else {
        Color32::from_white_alpha(8)
    };
    painter.rect_filled(rect, 6.0, bg);
    if win_brave {
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, Palette::AMBER.gamma_multiply(0.8)),
            StrokeKind::Inside,
        );
    }
    let color = if win_brave {
        Palette::AMBER
    } else {
        theme::lerp_color(Palette::TEXT_SUB, Palette::TEXT, t)
    };
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 8.0 + 6.5, rect.center().y),
        Vec2::splat(13.0),
    );
    icons::bot(&painter, icon_rect, color);
    painter.text(
        Pos2::new(rect.min.x + 8.0 + 13.0 + 5.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font_medium(11.5),
        color,
    );
    let tip = if global_brave {
        "当前全局 Brave 模式已开启；也可单独开关本窗口的 Brave 状态"
    } else if win_brave {
        "当前窗口 Brave 模式已开启（点击关闭）"
    } else {
        "开启当前窗口 Brave 模式（允许 MCP 在此窗口免弹窗执行命令）"
    };
    resp.on_hover_text(tip)
}

/// 顶栏右侧图标按钮（悬停时出现柔和圆角底）。
fn top_icon_button(
    ui: &mut Ui,
    icon: fn(&Painter, Rect, Color32),
    tooltip: &str,
    active: bool,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let t = theme::anim(ui, ("top_icon", tooltip), resp.hovered() || active);
    let bg = Color32::from_white_alpha((t * 22.0) as u8);
    if bg.a() > 0 {
        ui.painter().rect_filled(rect, 6.0, bg);
    }
    let color = theme::lerp_color(Palette::TEXT_FAINT, Palette::TEXT, t);
    icon(ui.painter(), rect.shrink(6.0), color);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// 主机视图工具栏的「新建主机」分体按钮（主按钮 + 2px 间隔的独立下拉箭头）。
fn new_host_button(ui: &mut Ui) -> Response {
    let label = "新建主机";
    let text_w = text_width_est(label, 13.5);
    let main_w = 12.0 + 13.0 + 6.0 + text_w + 12.0;
    let chev_w = 30.0;
    let gap = 2.0;
    let total_w = main_w + gap + chev_w;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(total_w, 30.0), Sense::click());
    let t = theme::anim(ui, "new_host_btn", resp.hovered());
    let painter = ui.painter_at(rect);
    let bg = theme::lerp_color(
        Color32::from_rgb(0x3C, 0x3F, 0x53),
        Color32::from_rgb(0x46, 0x4A, 0x61),
        t,
    );
    let main_rect = Rect::from_min_size(rect.min, Vec2::new(main_w, rect.height()));
    let chev_rect = Rect::from_min_size(
        Pos2::new(rect.min.x + main_w + gap, rect.min.y),
        Vec2::new(chev_w, rect.height()),
    );
    painter.rect_filled(main_rect, 6.0, bg);
    painter.rect_filled(chev_rect, 6.0, bg);

    // 主按钮：+ 新建主机
    let icon_rect = Rect::from_center_size(
        Pos2::new(main_rect.min.x + 12.0 + 6.5, rect.center().y),
        Vec2::splat(13.0),
    );
    icons::plus(&painter, icon_rect, Palette::TEXT);
    let text_x = main_rect.min.x + 12.0 + 13.0 + 6.0;
    painter.text(
        Pos2::new(text_x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font_medium(13.5),
        Palette::TEXT,
    );
    // 下拉箭头
    let chev = Rect::from_center_size(chev_rect.center(), Vec2::splat(11.0));
    icons::chevron_down(&painter, chev, Color32::from_rgb(0xB9, 0xBD, 0xCB));
    resp.on_hover_text("新建连接")
}

/// 顶栏终端标签页（× + [Bot] + 标题 + 终端图标；激活时按状态着色，MCP 控制时附带机器人图标与边框特效）。
fn tab_pill(ui: &mut Ui, tab: &Tab, active: bool) -> TabClick {
    let title = tab_title(tab);
    let shown = elide(&title, 15);
    let text_w = text_width_est(&shown, 12.5);
    let mcp = tab.is_mcp_controlled();
    let bot_w = if mcp { 17.0 } else { 0.0 };
    let w = 6.0 + 16.0 + 4.0 + bot_w + text_w + 8.0 + 13.0 + 8.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w.max(98.0), 30.0), Sense::click());
    let hovered = resp.hovered();
    let painter = ui.painter_at(rect);

    let (bg, border, fg) = match (&tab.status, active) {
        (TabStatus::Connected, true) => (
            Color32::from_rgb(0x1E, 0x36, 0x37),
            Color32::from_rgb(0x2E, 0x5A, 0x4C),
            Color32::from_rgb(0x6F, 0xD7, 0x9B),
        ),
        (TabStatus::Connecting, true) => (
            Color32::from_rgb(0x2D, 0x2B, 0x2B),
            Color32::from_rgb(0x6B, 0x57, 0x2A),
            Palette::AMBER,
        ),
        (TabStatus::Failed(_), true) => (
            Color32::from_rgb(0x32, 0x25, 0x30),
            Color32::from_rgb(0x6E, 0x3A, 0x44),
            Color32::from_rgb(0xFF, 0x9B, 0x9B),
        ),
        (TabStatus::Closed(_), true) => (
            Color32::from_rgb(0x23, 0x26, 0x3A),
            Palette::BORDER_STRONG,
            Palette::TEXT_DIM,
        ),
        (_, false) => (
            if hovered {
                Color32::from_white_alpha(14)
            } else if mcp {
                Color32::from_rgba_unmultiplied(0x22, 0xD3, 0xEE, 16)
            } else {
                Color32::TRANSPARENT
            },
            if mcp {
                if tab.mcp_brave {
                    Palette::AMBER.gamma_multiply(0.65)
                } else {
                    Palette::CYAN.gamma_multiply(0.65)
                }
            } else {
                Color32::TRANSPARENT
            },
            if hovered {
                Palette::TEXT
            } else {
                Color32::from_rgb(0xA4, 0xA9, 0xBE)
            },
        ),
    };
    if bg.a() > 0 {
        painter.rect_filled(rect, 6.0, bg);
    }
    if mcp {
        let fx_col = if tab.mcp_brave {
            Palette::AMBER
        } else {
            Palette::CYAN
        };
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(if active { 1.4 } else { 1.0 }, fx_col.gamma_multiply(0.85)),
            StrokeKind::Inside,
        );
    } else if active {
        painter.rect_stroke(rect, 6.0, Stroke::new(1.0, border), StrokeKind::Inside);
    }

    // 关闭按钮（左）
    let close_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 6.0 + 8.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let close_resp = ui.interact(
        close_rect,
        ui.scope_id().with(("tab_close", tab.id)),
        Sense::click(),
    );
    if close_resp.hovered() {
        painter.rect_filled(close_rect, 4.0, Color32::from_white_alpha(28));
    }
    icons::close(
        &painter,
        close_rect.shrink(3.5),
        if close_resp.hovered() {
            Palette::TEXT
        } else if active {
            fg
        } else {
            Palette::TEXT_FAINT
        },
    );

    let mut title_x = rect.min.x + 6.0 + 16.0 + 4.0;
    if mcp {
        let bot_rect =
            Rect::from_center_size(Pos2::new(title_x + 6.5, rect.center().y), Vec2::splat(13.0));
        let bot_col = if tab.mcp_brave {
            Palette::AMBER
        } else {
            Palette::CYAN
        };
        icons::bot(&painter, bot_rect, bot_col);
        title_x += 17.0;
    }

    // 标题
    painter.text(
        Pos2::new(title_x, rect.center().y),
        Align2::LEFT_CENTER,
        shown,
        theme::font_medium(12.5),
        fg,
    );

    // 右侧终端图标
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.max.x - 8.0 - 6.5, rect.center().y),
        Vec2::splat(13.0),
    );
    icons::monitor(
        &painter,
        icon_rect,
        fg.gamma_multiply(if active { 0.95 } else { 0.75 }),
    );

    let tip = if mcp {
        format!(
            "{}\n{}\nMCP 控制中{}",
            title,
            tab.profile.display_target(),
            if tab.mcp_brave {
                " · Brave 模式已开启"
            } else {
                ""
            }
        )
    } else {
        format!("{}\n{}", title, tab.profile.display_target())
    };
    let resp = resp.on_hover_text(tip);
    if close_resp.clicked() {
        TabClick::Close
    } else if resp.clicked() {
        TabClick::Activate
    } else {
        TabClick::None
    }
}

/// 分组卡片（主机视图网格）。
/// 分组卡片：显示分组名、主机数（含子分组）与子分组数。
fn group_card(
    ui: &mut Ui,
    name: &str,
    full_path: &str,
    count: usize,
    sub_count: usize,
    selected: bool,
    size: Vec2,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let t = theme::anim(ui, ("group_card", full_path), resp.hovered());
    let painter = ui.painter_at(rect);
    let bg = if selected {
        Color32::from_rgb(0x2C, 0x3A, 0x5A)
    } else {
        theme::lerp_color(Palette::BG_CARD, Palette::BG_CARD_HOVER, t)
    };
    painter.rect_filled(rect, 8.0, bg);
    if selected {
        painter.rect_stroke(
            rect,
            8.0,
            Stroke::new(1.0, Palette::ACCENT),
            StrokeKind::Inside,
        );
    }

    let tile = Rect::from_min_size(
        Pos2::new(rect.min.x + 14.0, rect.center().y - 16.0),
        Vec2::splat(32.0),
    );
    painter.rect_filled(tile, 8.0, Palette::ACCENT);
    icons::folder(&painter, tile.shrink(8.0), Color32::WHITE);
    let text_x = tile.max.x + 12.0;
    let max_chars = (((rect.max.x - text_x - 10.0) / 13.0).floor() as usize).max(4);
    painter.text(
        Pos2::new(text_x, rect.center().y - 9.0),
        Align2::LEFT_CENTER,
        elide(name, max_chars),
        theme::font_semibold(13.0),
        Palette::TEXT,
    );
    let subtitle = if sub_count > 0 {
        format!("{count} 台主机 · {sub_count} 个子分组")
    } else {
        format!("{count} 台主机")
    };
    painter.text(
        Pos2::new(text_x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        elide(&subtitle, max_chars + 4),
        theme::font_medium(11.5),
        Palette::TEXT_SUB,
    );
    resp.on_hover_text(full_path)
}

/// SFTP 远端顶部可点击的主机切换按钮。
fn sftp_host_selector_pill(ui: &mut Ui, name: &str, target: &str) -> Response {
    let shown = elide(name, 22);
    let w = (8.0 + 15.0 + 6.0 + text_width_est(&shown, 13.0) + 6.0 + 11.0 + 8.0).min(240.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
    let t = theme::anim(ui, ("sftp_host_pill", target), resp.hovered());
    let painter = ui.painter_at(rect);
    if t > 0.0 {
        painter.rect_filled(rect, 6.0, Color32::from_white_alpha((t * 16.0) as u8));
    }
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 8.0 + 7.5, rect.center().y),
        Vec2::splat(15.0),
    );
    icons::hosts(&painter, icon_rect, Palette::TEXT_SUB);
    painter.text(
        Pos2::new(rect.min.x + 8.0 + 15.0 + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        shown,
        theme::font_semibold(13.0),
        Palette::TEXT,
    );
    let chev_rect = Rect::from_center_size(
        Pos2::new(rect.max.x - 8.0 - 5.5, rect.center().y),
        Vec2::splat(10.0),
    );
    icons::chevron_down(&painter, chev_rect, Palette::TEXT_SUB);
    resp.on_hover_text(format!("{target}\n点击切换主机"))
}

/// SFTP「选择主机」列表中的主机行。
fn sftp_host_row(ui: &mut Ui, profile: &Profile, is_current: bool) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 56.0), Sense::click());
    let t = theme::anim(ui, ("sftp_pick_host", &profile.id), resp.hovered());
    let painter = ui.painter_at(rect);
    let bg = if t > 0.0 {
        theme::lerp_color(Palette::BG_CARD, Palette::BG_CARD_HOVER, t)
    } else if is_current {
        Palette::BG_CARD
    } else {
        Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        painter.rect_filled(rect, 8.0, bg);
    }
    if is_current {
        painter.rect_stroke(
            rect,
            8.0,
            Stroke::new(1.0, Palette::ACCENT),
            StrokeKind::Inside,
        );
    }

    let color = profile
        .color
        .as_deref()
        .and_then(theme::parse_hex)
        .unwrap_or_else(|| theme::avatar_color(&profile.host));
    let tile = Rect::from_min_size(
        Pos2::new(rect.min.x + 12.0, rect.center().y - 16.0),
        Vec2::splat(32.0),
    );
    painter.rect_filled(tile, 8.0, color);
    let initial = profile
        .name
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().next().unwrap_or(c))
        .unwrap_or('?');
    painter.text(
        tile.center(),
        Align2::CENTER_CENTER,
        initial.to_string(),
        theme::font_semibold(14.0),
        Color32::WHITE,
    );

    let text_x = tile.max.x + 12.0;
    let max_chars = (((rect.max.x - text_x - 24.0) / 13.0).floor() as usize).max(6);
    let title = if profile.name.trim().is_empty() {
        profile.host.as_str()
    } else {
        profile.name.as_str()
    };
    painter.text(
        Pos2::new(text_x, rect.center().y - 9.0),
        Align2::LEFT_CENTER,
        elide(title, max_chars),
        theme::font_semibold(13.0),
        Palette::TEXT,
    );
    painter.text(
        Pos2::new(text_x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        elide(&format!("ssh, {}", profile.username), max_chars + 4),
        theme::font_medium(11.5),
        Palette::TEXT_SUB,
    );

    resp.on_hover_text(profile.display_target())
}

/// 主机卡片（主机视图网格）。
fn host_grid_card(ui: &mut Ui, profile: &Profile, size: Vec2) -> CardAction {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let del_rect = Rect::from_center_size(
        Pos2::new(rect.max.x - 16.0 - 12.0, rect.center().y),
        Vec2::splat(24.0),
    );
    let edit_rect = Rect::from_center_size(
        Pos2::new(rect.max.x - 16.0 - 38.0, rect.center().y),
        Vec2::splat(24.0),
    );
    // 必须每帧无条件注册子按钮的交互区域，否则指针移入按钮后会离开卡片主体，
    // 导致 `resp.hovered()` 变为 false 并让按钮在下一帧消失、无法点击。
    let del_resp = ui.interact(
        del_rect,
        ui.scope_id().with(("host_del", &profile.id)),
        Sense::click(),
    );
    let edit_resp = ui.interact(
        edit_rect,
        ui.scope_id().with(("host_edit", &profile.id)),
        Sense::click(),
    );

    let hovered = resp.hovered() || del_resp.hovered() || edit_resp.hovered();
    let t = theme::anim(ui, ("host_card", &profile.id), hovered);
    let painter = ui.painter_at(rect);

    painter.rect_filled(
        rect,
        8.0,
        theme::lerp_color(Palette::BG_CARD, Palette::BG_CARD_HOVER, t),
    );

    // 图标块
    let color = profile
        .color
        .as_deref()
        .and_then(theme::parse_hex)
        .unwrap_or_else(|| theme::avatar_color(&profile.host));
    let tile = Rect::from_min_size(
        Pos2::new(rect.min.x + 14.0, rect.center().y - 16.0),
        Vec2::splat(32.0),
    );
    painter.rect_filled(tile, 8.0, color);
    let initial = profile
        .name
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().next().unwrap_or(c))
        .unwrap_or('?');
    painter.text(
        tile.center(),
        Align2::CENTER_CENTER,
        initial.to_string(),
        theme::font_semibold(14.0),
        Color32::WHITE,
    );

    // 名称与协议/用户
    let text_x = tile.max.x + 12.0;
    let max_chars = (((rect.max.x - text_x - 64.0) / 13.0).floor() as usize).max(5);
    painter.text(
        Pos2::new(text_x, rect.center().y - 9.0),
        Align2::LEFT_CENTER,
        elide(&profile.name, max_chars),
        theme::font_semibold(13.0),
        Palette::TEXT,
    );
    painter.text(
        Pos2::new(text_x, rect.center().y + 9.0),
        Align2::LEFT_CENTER,
        elide(&format!("ssh, {}", profile.username), max_chars + 4),
        theme::font_medium(11.5),
        Palette::TEXT_SUB,
    );

    // 悬停时显示编辑/删除（带淡入淡出）
    if hovered || t > 0.01 {
        if del_resp.hovered() {
            painter.rect_filled(
                del_rect,
                6.0,
                Color32::from_rgba_premultiplied(0x4E, 0x24, 0x2A, 0x50),
            );
        }
        icons::trash(
            &painter,
            del_rect.shrink(5.0),
            if del_resp.hovered() {
                Palette::RED
            } else {
                theme::lerp_color(Palette::BG_CARD, Palette::TEXT_SUB, t)
            },
        );
        if edit_resp.hovered() {
            painter.rect_filled(edit_rect, 6.0, Color32::from_white_alpha(18));
        }
        icons::pencil(
            &painter,
            edit_rect.shrink(5.0),
            if edit_resp.hovered() {
                Palette::TEXT
            } else {
                theme::lerp_color(Palette::BG_CARD, Palette::TEXT_SUB, t)
            },
        );
    }

    let del = del_resp.on_hover_text("删除主机").clicked();
    let edit = edit_resp.on_hover_text("编辑").clicked();
    if del {
        return CardAction::Delete;
    }
    if edit {
        return CardAction::Edit;
    }

    let resp = resp.on_hover_text(profile.display_target());
    if resp.clicked() {
        CardAction::Connect
    } else {
        CardAction::None
    }
}

/// 尚未实现的模块页面。
fn placeholder_page(ui: &mut Ui, title: &str, desc: &str, icon: fn(&Painter, Rect, Color32)) {
    Frame::new()
        .inner_margin(Margin::symmetric(24, 18))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.26).max(40.0));
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                ui.painter().rect_filled(rect, 14.0, Palette::BG_CARD);
                icon(ui.painter(), rect.shrink(16.0), Palette::TEXT_SUB);
                ui.add_space(14.0);
                ui.label(theme::semibold(title, 16.0, Palette::TEXT));
                ui.add_space(4.0);
                ui.label(RichText::new(desc).size(12.5).color(Palette::TEXT_SUB));
                ui.add_space(12.0);
                let label = "即将推出";
                let w = text_width_est(label, 11.0) + 24.0;
                let (r, _) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::hover());
                ui.painter()
                    .rect_filled(r, 12.0, Color32::from_white_alpha(14));
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    label,
                    theme::font_medium(11.0),
                    Palette::TEXT_SUB,
                );
            });
        });
}

/// 解析 known_hosts 路径（支持环境变量覆盖）。
fn known_hosts_file_path() -> std::path::PathBuf {
    std::env::var_os("SUN_SHELL_KNOWN_HOSTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(known_hosts_path)
}

/// 读取 known_hosts 条目：(主机, 密钥类型, 公钥)。
fn load_known_hosts_entries() -> Vec<(String, String, String)> {
    let Ok(text) = std::fs::read_to_string(known_hosts_file_path()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let host = it.next().unwrap_or("");
        let key_type = it.next().unwrap_or("");
        let key = it.next().unwrap_or("");
        if host.is_empty() || key_type.is_empty() || key.is_empty() {
            continue;
        }
        out.push((host.to_string(), key_type.to_string(), key.to_string()));
    }
    out
}

/// 列出 ~/.ssh 下的密钥文件：(文件名, 大小)。
fn load_ssh_keys() -> Vec<(String, u64)> {
    let Some(dir) = dirs::home_dir().map(|h| h.join(".ssh")) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        if matches!(
            name.as_str(),
            "known_hosts" | "known_hosts.old" | "config" | "authorized_keys" | "authorized_keys2"
        ) || name.ends_with(".old")
        {
            continue;
        }
        out.push((name, meta.len()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 窗格标题栏的小图标按钮。
fn pane_icon_button(ui: &mut Ui, icon: fn(&Painter, Rect, Color32), tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    let t = theme::anim(ui, ("pane_icon", tooltip), resp.hovered());
    if t > 0.0 {
        ui.painter()
            .rect_filled(rect, 5.0, Color32::from_white_alpha((t * 18.0) as u8));
    }
    icon(
        ui.painter(),
        rect.shrink(5.0),
        theme::lerp_color(Palette::TEXT_SUB, Palette::TEXT, t),
    );
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// 路径面包屑（文件夹图标 + 分段，点击跳转）。返回被点击的路径。
fn breadcrumb(ui: &mut Ui, path: &str, icon: fn(&Painter, Rect, Color32)) -> Option<String> {
    let mut clicked = None;
    let max_w = ui.available_width().max(40.0);
    ui.allocate_ui_with_layout(
        Vec2::new(max_w, 28.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(("crumb", ui.next_auto_id()))
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .stick_to_right(true)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let mut segments: Vec<(String, String)> = Vec::new();
                        if path.starts_with('/') {
                            segments.push(("/".to_string(), "/".to_string()));
                            let mut acc = String::new();
                            for part in path.split('/').filter(|p| !p.is_empty()) {
                                acc.push('/');
                                acc.push_str(part);
                                segments.push((part.to_string(), acc.clone()));
                            }
                        } else if !path.is_empty() {
                            segments.push((path.to_string(), path.to_string()));
                        }
                        for (i, (name, full)) in segments.iter().enumerate() {
                            if i > 0 {
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::new(10.0, 14.0), Sense::hover());
                                icons::chevron_right(ui.painter(), r, Palette::TEXT_FAINT);
                            }
                            let is_root = name == "/";
                            let shown = elide(name, 18);
                            let label_w = if is_root {
                                0.0
                            } else {
                                text_width_est(&shown, 12.5)
                            };
                            let w = 4.0 + 13.0 + if is_root { 0.0 } else { 4.0 + label_w } + 6.0;
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
                            let t = theme::anim(ui, ("crumb", full.as_str()), resp.hovered());
                            if t > 0.0 {
                                ui.painter().rect_filled(
                                    rect,
                                    5.0,
                                    Color32::from_white_alpha((t * 16.0) as u8),
                                );
                            }
                            let color = theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, t);
                            let icon_rect = Rect::from_center_size(
                                Pos2::new(rect.min.x + 4.0 + 6.5, rect.center().y),
                                Vec2::splat(13.0),
                            );
                            icon(ui.painter(), icon_rect, color);
                            if !is_root {
                                ui.painter().text(
                                    Pos2::new(rect.min.x + 4.0 + 13.0 + 4.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    shown,
                                    theme::font_medium(12.5),
                                    color,
                                );
                            }
                            if resp.clicked() {
                                clicked = Some(full.clone());
                            }
                        }
                    });
                });
        },
    );
    clicked
}

/// 列宽：修改时间 / 大小 / 类型（名称列占剩余宽度）。
const COL_TIME_W: f32 = 132.0;
const COL_SIZE_W: f32 = 76.0;
const COL_KIND_W: f32 = 84.0;

/// 表格列位置（`inner` 为去掉左右 14px 边距后的内容区矩形）。
struct TableCols {
    name_x: f32,
    time_x: f32,
    size_x: f32,
    kind_x: f32,
    sep_time: f32,
    sep_size: f32,
    sep_kind: f32,
}

fn table_cols(inner: Rect) -> TableCols {
    let sep_kind = inner.max.x - COL_KIND_W;
    let sep_size = sep_kind - COL_SIZE_W;
    let sep_time = sep_size - COL_TIME_W;
    TableCols {
        name_x: inner.min.x + 8.0,
        time_x: sep_time + 12.0,
        size_x: sep_size + 12.0,
        kind_x: sep_kind + 12.0,
        sep_time,
        sep_size,
        sep_kind,
    }
}

/// 文件表格表头（名称 / 修改时间 / 大小 / 类型）：内容区底色、列分隔线、白色文字、排序箭头。
/// 返回被点击的列（用于切换排序）。
fn table_header(ui: &mut Ui, side: &str, sort: SortState) -> Option<SortKey> {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
    let painter = ui.painter_at(rect);
    // 表头底色与内容区一致（#1D2033），靠列分隔线与底线区分
    painter.rect_filled(rect, 0.0, Palette::BG_WINDOW);
    let inner = rect.shrink2(Vec2::new(14.0, 0.0));
    let cols = table_cols(inner);
    let font = theme::font_medium(13.0);

    // 列分隔线 + 底线（#32364A）
    for x in [cols.sep_time, cols.sep_size, cols.sep_kind] {
        painter.line_segment(
            [Pos2::new(x, rect.min.y), Pos2::new(x, rect.max.y)],
            Stroke::new(1.0, Palette::BORDER),
        );
    }
    painter.line_segment(
        [
            Pos2::new(rect.min.x, rect.max.y - 0.5),
            Pos2::new(rect.max.x, rect.max.y - 0.5),
        ],
        Stroke::new(1.0, Palette::BORDER),
    );

    let mut clicked: Option<SortKey> = None;
    let items: [(SortKey, &str, f32, f32, f32); 4] = [
        (
            SortKey::Name,
            "名称",
            inner.min.x,
            cols.sep_time,
            cols.name_x,
        ),
        (
            SortKey::Modified,
            "修改时间",
            cols.sep_time,
            cols.sep_size,
            cols.time_x,
        ),
        (
            SortKey::Size,
            "大小",
            cols.sep_size,
            cols.sep_kind,
            cols.size_x,
        ),
        (
            SortKey::Kind,
            "类型",
            cols.sep_kind,
            inner.max.x,
            cols.kind_x,
        ),
    ];
    for (key, label, x0, x1, text_x) in items {
        let hit = Rect::from_min_max(Pos2::new(x0, rect.min.y), Pos2::new(x1, rect.max.y));
        // 用窗格标识（local / remote）区分，保证两个表头的控件 id 互不冲突
        let resp = ui.interact(
            hit,
            ui.make_persistent_id(("sftp_th", side, label)),
            Sense::click(),
        );
        if resp.hovered() {
            painter.rect_filled(hit, 0.0, Color32::from_white_alpha(8));
        }
        painter.text(
            Pos2::new(text_x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font.clone(),
            Palette::TEXT,
        );
        // 当前排序列显示升/降箭头
        if sort.key == key {
            let tw = text_width_est(label, 13.0);
            let c = Pos2::new(text_x + tw + 8.0, rect.center().y);
            let pts = if sort.asc {
                vec![
                    Pos2::new(c.x - 4.0, c.y + 2.5),
                    Pos2::new(c.x + 4.0, c.y + 2.5),
                    Pos2::new(c.x, c.y - 2.5),
                ]
            } else {
                vec![
                    Pos2::new(c.x - 4.0, c.y - 2.5),
                    Pos2::new(c.x + 4.0, c.y - 2.5),
                    Pos2::new(c.x, c.y + 2.5),
                ]
            };
            painter.add(egui::Shape::convex_polygon(
                pts,
                Palette::TEXT_DIM,
                Stroke::NONE,
            ));
        }
        if resp.on_hover_text(format!("按{label}排序")).clicked() {
            clicked = Some(key);
        }
    }
    clicked
}

/// 文件表格的一行（图标 + 名称 + 修改时间 + 大小 + 类型），列位置与表头一致。
fn file_table_row(
    ui: &mut Ui,
    name: &str,
    is_dir: bool,
    size_text: &str,
    time_text: &str,
    kind_text: &str,
    selected: bool,
) -> Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), Sense::click());
    let t = theme::anim(ui, ("file_row", name), resp.hovered());
    let painter = ui.painter_at(rect);
    let cols = table_cols(rect);
    if selected {
        painter.rect_filled(rect, 6.0, Palette::ACCENT_SOFT);
    } else if t > 0.0 {
        painter.rect_filled(rect, 6.0, Color32::from_white_alpha((t * 10.0) as u8));
    }
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 8.0 + 7.0, rect.center().y),
        Vec2::splat(15.0),
    );
    if is_dir {
        icons::folder(&painter, icon_rect, Palette::ACCENT);
    } else {
        icons::file(&painter, icon_rect, Palette::TEXT_SUB);
    }
    let name_w = (cols.sep_time - (rect.min.x + 30.0) - 8.0).max(40.0);
    let name_max = ((name_w / 6.8).floor() as usize).max(8);
    painter.text(
        Pos2::new(rect.min.x + 30.0, rect.center().y),
        Align2::LEFT_CENTER,
        elide(name, name_max),
        theme::font_medium(12.5),
        Palette::TEXT,
    );
    painter.text(
        Pos2::new(cols.time_x, rect.center().y),
        Align2::LEFT_CENTER,
        time_text,
        theme::font_medium(11.0),
        Palette::TEXT_SUB,
    );
    painter.text(
        Pos2::new(cols.size_x, rect.center().y),
        Align2::LEFT_CENTER,
        size_text,
        theme::font_medium(11.0),
        Palette::TEXT_SUB,
    );
    painter.text(
        Pos2::new(cols.kind_x, rect.center().y),
        Align2::LEFT_CENTER,
        kind_text,
        theme::font_medium(11.0),
        Palette::TEXT_SUB,
    );
    resp
}

/// 本地文件修改时间格式化。
fn format_system_time(t: std::time::SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format("%Y/%m/%d %H:%M").to_string()
}

/// 读取本地目录（目录在前，按名称排序）。
fn read_local_dir(dir: &std::path::Path) -> Vec<LocalEntry> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Ok(meta) = entry.metadata() else { continue };
            let is_dir = meta.is_dir();
            out.push(LocalEntry {
                name,
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                modified: meta.modified().ok(),
            });
        }
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

fn tab_title(tab: &Tab) -> String {
    if tab.profile.name.trim().is_empty() {
        tab.profile.host.clone()
    } else {
        tab.profile.name.clone()
    }
}

/// 密码弹窗的用户决定。
enum PasswordDecision {
    None,
    Cancel,
    Submit(String),
}

/// 密码输入弹窗：凭据不落盘，连接前若内存中没有密码则在此输入（仅保留在内存中）。
fn password_modal(ctx: &egui::Context, prompt: &mut PasswordPrompt) -> PasswordDecision {
    let mut decision = PasswordDecision::None;
    let modal = egui::Modal::new(Id::unique("password_modal")).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            icons::lock(ui.painter(), rect.shrink(5.0), Palette::ACCENT_HOVER);
            ui.add_space(4.0);
            ui.label(theme::semibold("输入密码", 16.5, Palette::TEXT));
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new(format!(
                "{}（{}）需要密码认证。",
                prompt.profile.name,
                prompt.profile.display_target()
            ))
            .size(13.0)
            .color(Palette::TEXT_DIM),
        );
        ui.add_space(10.0);

        // 密码输入框（与抽屉输入框同款：36px 高、10px 圆角、1px 描边、聚焦变强调蓝）
        let frame = Frame::new()
            .fill(Palette::BG_PANEL)
            .corner_radius(10.0)
            .inner_margin(Margin::symmetric(10, 0))
            .show(ui, |ui| {
                let w = ui.available_width();
                ui.allocate_ui_with_layout(
                    Vec2::new(w, 36.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let pw_id = ui.make_persistent_id("sun_password_input");
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut prompt.input)
                                .id(pw_id)
                                .frame(Frame::new().inner_margin(Margin::symmetric(0, 4)))
                                .align(Align2::LEFT_CENTER)
                                .password(true)
                                .hint_text(RichText::new("密码").font(FontId::proportional(13.0)))
                                .font(FontId::proportional(13.0))
                                .text_color(Palette::TEXT)
                                .desired_width(f32::INFINITY),
                        );
                        // 弹窗首帧是 sizing pass（不可见），聚焦请求会丢失：
                        // 跳过 sizing pass，持续请求焦点直到真正获得。
                        if !prompt.focus_requested && !ui.is_sizing_pass() {
                            if resp.has_focus() {
                                prompt.focus_requested = true;
                            } else {
                                ui.memory_mut(|m| m.request_focus(pw_id));
                            }
                        }
                        if resp.changed() {
                            prompt.error = None;
                        }
                        resp
                    },
                )
                .inner
            });
        let rect = frame.response.rect;
        let edit_resp = frame.inner;
        let border = if edit_resp.has_focus() {
            Palette::FOCUS
        } else {
            Palette::BORDER_INPUT
        };
        ui.painter()
            .rect_stroke(rect, 10.0, Stroke::new(1.0, border), StrokeKind::Inside);

        if let Some(err) = &prompt.error {
            ui.add_space(8.0);
            ui.label(RichText::new(err).size(12.0).color(Palette::RED));
        }

        ui.add_space(10.0);
        let note = if prompt.profile.save_secret {
            "密码将使用本机密钥加密后保存，不会以明文写入配置文件。"
        } else {
            "未勾选保存凭据：密码仅保留在本次运行的内存中。"
        };
        ui.label(RichText::new(note).size(11.5).color(Palette::TEXT_SUB));

        ui.add_space(14.0);
        let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(sep, 0.0, Palette::BORDER);
        ui.add_space(10.0);

        // 回车提交
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let submit =
                action_button(ui, "连接", 88.0, 34.0, ActionKind::Primary).clicked() || enter;
            if submit {
                if prompt.input.is_empty() {
                    prompt.error = Some("请输入密码".into());
                } else {
                    decision = PasswordDecision::Submit(prompt.input.clone());
                }
            }
            if action_button(ui, "取消", 72.0, 34.0, ActionKind::Muted).clicked() {
                decision = PasswordDecision::Cancel;
            }
        });
    });
    if matches!(decision, PasswordDecision::None) && modal.should_close() {
        decision = PasswordDecision::Cancel;
    }
    decision
}

/// 非只读 MCP 工具调用授权弹窗。
fn mcp_auth_modal(
    ctx: &egui::Context,
    prompt: &McpAuthPrompt,
    queue: &VecDeque<McpAuthPrompt>,
) -> Option<McpAuthDecision> {
    let mut decision: Option<McpAuthDecision> = None;
    let modal = egui::Modal::new(Id::unique("mcp_auth_modal")).show(ctx, |ui| {
        ui.set_width(500.0);
        ctx.request_repaint_after(Duration::from_secs(1));
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            icons::sun(
                ui.painter(),
                rect.center(),
                7.5,
                Palette::AMBER,
                Palette::AMBER.gamma_multiply(0.8),
            );
            ui.add_space(4.0);
            ui.label(theme::semibold("MCP 工具调用授权", 16.0, Palette::TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("#{} {}", prompt.conn_id, prompt.client_label))
                        .size(11.5)
                        .color(Palette::TEXT_SUB),
                );
            });
        });
        ui.add_space(8.0);
        ui.label(
            RichText::new(format!("待审批 {} 项 · 本项剩余 {} 秒",queue.len()+1,70u64.saturating_sub(prompt.requested.elapsed().as_secs())))
                .size(12.5)
                .color(Palette::TEXT_DIM),
        );
        ui.add_space(10.0);

        Frame::new()
            .fill(Palette::BG_CARD)
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(476.0);
                ui.horizontal(|ui| {
                    ui.label(theme::semibold(&prompt.tool, 13.5, Palette::TEXT));
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(0xFB, 0xBF, 0x24, 28))
                        .corner_radius(4.0)
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(RichText::new(if sun_core::mcp::is_tool_read_only(&prompt.tool){"只读"}else{"需确认"}).size(11.0).color(Palette::AMBER));
                        });
                    if let Some(tab_name) = &prompt.target_tab_name {
                        ui.label(
                            RichText::new(format!("窗口: {tab_name}"))
                                .size(11.5)
                                .color(Palette::CYAN),
                        );
                    }
                });
                if !prompt.description.is_empty() {
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(&prompt.description)
                            .size(11.5)
                            .color(Palette::TEXT_SUB),
                    );
                }
            });

        ui.add_space(10.0);
        ui.monospace(approvals::preview(&prompt.tool,&prompt.call.args));
        if !queue.is_empty(){
            ui.collapsing("查看其他待审批操作",|ui|{
                egui::ScrollArea::vertical().id_salt("approval_queue").max_height(88.).show(ui,|ui|{
                    for (i,p) in queue.iter().enumerate(){
                        if ui.button(format!("#{} · {} · {}",p.conn_id,p.tool,p.target_tab_name.as_deref().unwrap_or("应用"))).clicked(){decision=Some(McpAuthDecision::Inspect(i));}
                    }
                });
            });
        }
        ui.label(theme::medium("原始参数（敏感字段已隐藏）",12.0,Palette::TEXT_DIM));
        ui.add_space(4.0);
        Frame::new()
            .fill(Palette::BG_PANEL)
            .stroke(Stroke::new(1.0, Palette::BORDER_STRONG))
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(476.0);
                egui::ScrollArea::vertical()
                    .id_salt("mcp_auth_args_scroll")
                    .max_height(210.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&prompt.args_pretty)
                                    .font(FontId::new(12.0, FontFamily::Monospace))
                                    .color(Palette::TEXT),
                            )
                            .wrap(),
                        );
                    });
            });

        ui.add_space(14.0);
        let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(sep, 0.0, Palette::BORDER);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if prompt.grant_key.is_some()&&action_button(ui,"允许 5 分钟",108.,34.,ActionKind::Outline).on_hover_text("同一客户端连接、同一窗口、同一工具的后续调用免确认，命令内容可变。暂停窗口可提前收回。").clicked(){
                decision=Some(McpAuthDecision::Timed);
            }
            if !queue.is_empty() && ui.button("全部拒绝").clicked(){decision=Some(McpAuthDecision::DenyAll);}
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if action_button(ui, "允许本次", 92.0, 34.0, ActionKind::Primary).clicked() {
                    decision = Some(McpAuthDecision::Allow);
                }
                if action_button(ui, "拒绝", 72.0, 34.0, ActionKind::Muted).clicked() {
                    decision = Some(McpAuthDecision::Deny);
                }
            });
        });
    });

    if decision.is_none() && modal.should_close() {
        decision = Some(McpAuthDecision::Deny);
    }
    decision
}

/// 主机密钥确认弹窗。返回 None 表示保持打开，Some(bool) 表示用户决定。
fn host_key_modal(ctx: &egui::Context, prompt: &HostKeyPrompt) -> Option<bool> {
    let mut decision: Option<bool> = None;
    let modal = egui::Modal::new(Id::unique("host_key_modal")).show(ctx, |ui| {
        ui.set_width(460.0);
        let accent = if prompt.mismatch { Palette::RED } else { Palette::AMBER };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            icons::sun(ui.painter(), rect.center(), 8.0, accent, accent.gamma_multiply(0.8));
            ui.add_space(4.0);
            let title = if prompt.mismatch {
                "主机密钥已变更"
            } else {
                "未知主机密钥"
            };
            ui.label(theme::semibold(title, 16.5, Palette::TEXT));
        });
        ui.add_space(10.0);

        if prompt.mismatch {
            ui.label(
                RichText::new(format!(
                    "{}:{} 的主机密钥与 known_hosts 中的记录不一致。可能存在中间人攻击，连接已被拒绝。",
                    prompt.host, prompt.port
                ))
                .size(13.0)
                .color(Palette::TEXT_DIM),
            );
        } else {
            ui.label(
                RichText::new(format!(
                    "首次连接 {}:{}，请确认服务器指纹与管理员提供的一致：",
                    prompt.host, prompt.port
                ))
                .size(13.0)
                .color(Palette::TEXT_DIM),
            );
        }
        ui.add_space(10.0);

        // 指纹
        Frame::new()
            .fill(Palette::BG_PANEL)
            .stroke(Stroke::new(1.0, Palette::BORDER_STRONG))
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&prompt.fingerprint)
                            .font(FontId::new(12.5, FontFamily::Monospace))
                            .color(Palette::TEXT),
                    )
                    .wrap(),
                );
            });
        ui.add_space(10.0);

        if prompt.mismatch {
            ui.label(
                RichText::new(
                    "如果确认服务器重装或更换了密钥，请先手动删除 ~/.ssh/known_hosts 中对应条目，再重新连接。",
                )
                .size(12.0)
                .color(Palette::TEXT_SUB),
            );
        } else {
            ui.label(
                RichText::new("接受后会把该指纹写入 ~/.ssh/known_hosts，用于后续连接校验。")
                    .size(12.0)
                    .color(Palette::TEXT_SUB),
            );
        }

        ui.add_space(14.0);
        let (sep, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(sep, 0.0, Palette::BORDER);
        ui.add_space(10.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if prompt.mismatch {
                if action_button(ui, "知道了", 92.0, 34.0, ActionKind::Primary).clicked() {
                    decision = Some(false);
                }
            } else {
                if action_button(ui, "接受并保存", 104.0, 34.0, ActionKind::Primary).clicked() {
                    decision = Some(true);
                }
                if action_button(ui, "拒绝", 72.0, 34.0, ActionKind::Muted).clicked() {
                    decision = Some(false);
                }
            }
        });
    });

    if decision.is_none() && modal.should_close() {
        decision = Some(false);
    }
    decision
}

// ----------------------------------------------------------------------
// 小工具
// ----------------------------------------------------------------------

fn elide(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else if max_chars <= 1 {
        "…".to_string()
    } else {
        let mut out: String = s.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}

/// 按钮类型。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    /// 主按钮（强调蓝）。
    Primary,
    /// 次级按钮（灰蓝）。
    Muted,
    /// 禁用态（灰蓝底 + 占位符灰文字，不响应悬停）。
    Disabled,
    /// 描边按钮（透明底 + 1px 描边，悬停出现浅底）。
    Outline,
}

/// 自绘按钮：支持悬停过渡动画与自定义圆角（egui 内置 Button 的 hover 颜色不可控）。
pub fn action_button_radius(
    ui: &mut Ui,
    text: &str,
    width: f32,
    height: f32,
    kind: ActionKind,
    radius: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let enabled = ui.is_enabled() && kind != ActionKind::Disabled;
    let _ = enabled;
    let t = theme::anim(
        ui,
        ("action_btn", text, kind == ActionKind::Primary),
        resp.hovered() && enabled,
    );
    let painter = ui.painter_at(rect);
    match kind {
        ActionKind::Disabled => {
            painter.rect_filled(rect, radius, Palette::BG_BTN_MUTED);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                text,
                theme::font_medium(13.5),
                Palette::PLACEHOLDER,
            );
        }
        ActionKind::Outline => {
            if t > 0.0 {
                painter.rect_filled(rect, radius, Color32::from_white_alpha((t * 12.0) as u8));
            }
            let border = theme::lerp_color(
                Palette::BORDER_INPUT,
                Color32::from_rgb(0x5C, 0x61, 0x7C),
                t,
            );
            painter.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
            let color = theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, t);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                text,
                theme::font_medium(13.0),
                color,
            );
        }
        ActionKind::Primary | ActionKind::Muted => {
            let (base, hover) = if kind == ActionKind::Primary {
                (Palette::ACCENT, Palette::ACCENT_HOVER)
            } else {
                (Palette::BG_BTN_MUTED, Color32::from_rgb(0x3C, 0x41, 0x59))
            };
            let mut fill = theme::lerp_color(base, hover, t);
            if resp.is_pointer_button_down_on() {
                fill = theme::lerp_color(fill, Color32::BLACK, 0.12);
            }
            painter.rect_filled(rect, radius, fill);
            let color = if enabled {
                Color32::WHITE
            } else {
                Palette::TEXT_FAINT
            };
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                text,
                theme::font_medium(13.5),
                color,
            );
        }
    }
    resp
}

/// 默认 8px 圆角的按钮。
pub fn action_button(
    ui: &mut Ui,
    text: &str,
    width: f32,
    height: f32,
    kind: ActionKind,
) -> Response {
    action_button_radius(ui, text, width, height, kind, 8.0)
}

/// MCP 顶栏切换 pill。
fn mcp_pill_tab(ui: &mut Ui, label: &str, active: bool) -> Response {
    let w = text_width_est(label, 12.5) + 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let t = theme::anim(ui, ("mcp_tab", label), resp.hovered());
    let painter = ui.painter_at(rect);
    let bg = if active {
        Palette::BG_SEARCH
    } else if t > 0.0 {
        Color32::from_white_alpha((t * 14.0) as u8)
    } else {
        Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        painter.rect_filled(rect, 7.0, bg);
    }
    let color = if active {
        Palette::TEXT
    } else {
        theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, t)
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::font_medium(12.5),
        color,
    );
    resp
}

/// MCP 分区标题 + 右侧延伸细分隔线（对齐 IDEA 设置风格）。
fn mcp_section_header(ui: &mut Ui, title: &str) {
    let w = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.text(
        Pos2::new(rect.min.x, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        theme::font_semibold(13.0),
        Palette::TEXT,
    );
    let line_x = rect.min.x + text_width_est(title, 13.0) + 12.0;
    if line_x < rect.max.x {
        painter.line_segment(
            [
                Pos2::new(line_x, rect.center().y),
                Pos2::new(rect.max.x, rect.center().y),
            ],
            Stroke::new(1.0, Palette::BORDER),
        );
    }
}

/// MCP 子页统一的内容包装：左右 24 边距、限宽 760、卡片式排版（与服务器页一致）。
fn mcp_tab_content(ui: &mut Ui, salt: &str, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .inner_margin(Margin::symmetric(24, 0))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(salt)
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    let content_w = ui.available_width().clamp(360.0, 760.0);
                    ui.set_max_width(content_w);
                    ui.add_space(18.0);
                    add(ui);
                    ui.add_space(24.0);
                });
        });
}

/// 先排右侧操作，标题只占剩余宽度。egui 会在悬停时显示被省略的全文。
fn mcp_card_header(ui: &mut Ui, title: impl Into<String>, actions: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 26.0),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            actions(ui);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(theme::semibold(title, 13.0, Palette::TEXT)).truncate());
            });
        },
    );
}

/// 服务概览统计卡：标签 12px 次级色 + 数值 22px 半粗。
fn mcp_stat_card(ui: &mut Ui, label: &str, value: &str) {
    Frame::new()
        .fill(Palette::BG_CARD)
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.vertical(|ui| {
                ui.label(RichText::new(label).size(12.0).color(Palette::TEXT_SUB));
                ui.label(
                    RichText::new(value)
                        .font(theme::font_semibold(22.0))
                        .color(Palette::TEXT),
                );
            });
        });
}

/// 12.5px 次级说明文字。
fn mcp_caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(Palette::TEXT_SUB));
}

/// 代码片段行：等宽字体，输入框底色圆角。
fn mcp_code_row(ui: &mut Ui, text: &str) {
    Frame::new()
        .fill(Palette::BG_INPUT)
        .stroke(Stroke::new(1.0, Palette::BORDER))
        .corner_radius(7.0)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(text)
                    .font(FontId::monospace(12.0))
                    .color(Palette::TEXT),
            );
        });
}

/// 可选中小圆片（权限模式 / 范围选择），激活态用搜索框底色。
fn mcp_chip(ui: &mut Ui, label: &str, active: bool) -> Response {
    let w = text_width_est(label, 12.0) + 18.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::click());
    let t = theme::anim(ui, ("mcp_chip", label), resp.hovered());
    let painter = ui.painter_at(rect);
    let bg = if active {
        Palette::BG_SEARCH
    } else if t > 0.0 {
        Color32::from_white_alpha((t * 14.0) as u8)
    } else {
        Color32::TRANSPARENT
    };
    if bg.a() > 0 {
        painter.rect_filled(rect, 6.0, bg);
    }
    if active {
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(1.0, Palette::BORDER),
            StrokeKind::Inside,
        );
    }
    let color = if active {
        Palette::TEXT
    } else {
        theme::lerp_color(Palette::TEXT_SUB, Palette::TEXT, t)
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::font_medium(12.0),
        color,
    );
    resp
}

/// 自绘圆角复选框（勾选时呈主题蓝底白对勾）。
fn mcp_checkbox(ui: &mut Ui, checked: &mut bool, label: &str, enabled: bool) -> bool {
    let label_w = if label.is_empty() {
        0.0
    } else {
        8.0 + text_width_est(label, 13.0) + 4.0
    };
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(16.0 + label_w, 22.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let mut changed = false;
    if enabled && resp.clicked() {
        *checked = !*checked;
        changed = true;
    }
    let t = theme::anim(ui, resp.id, resp.hovered() && enabled);
    let painter = ui.painter_at(rect);
    let box_rect = Rect::from_min_size(
        Pos2::new(rect.min.x, rect.center().y - 8.0),
        Vec2::splat(16.0),
    );
    if *checked {
        let fill = theme::lerp_color(Palette::ACCENT, Palette::ACCENT_HOVER, t);
        painter.rect_filled(box_rect, 4.0, fill);
        let ck = Stroke::new(1.8, Color32::WHITE);
        let c = box_rect.center();
        painter.line_segment(
            [
                Pos2::new(c.x - 3.8, c.y + 0.2),
                Pos2::new(c.x - 1.0, c.y + 3.0),
            ],
            ck,
        );
        painter.line_segment(
            [
                Pos2::new(c.x - 1.0, c.y + 3.0),
                Pos2::new(c.x + 4.0, c.y - 2.6),
            ],
            ck,
        );
    } else {
        painter.rect_filled(box_rect, 4.0, Palette::BG_INPUT);
        let stroke_color = theme::lerp_color(
            Palette::BORDER_STRONG,
            Color32::from_rgb(0x63, 0x69, 0x86),
            t,
        );
        painter.rect_stroke(
            box_rect,
            4.0,
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
    }
    if !label.is_empty() {
        let text_color = if enabled {
            theme::lerp_color(
                Palette::TEXT_DIM,
                Palette::TEXT,
                if *checked { 1.0 } else { t },
            )
        } else {
            Palette::TEXT_FAINT
        };
        painter.text(
            Pos2::new(box_rect.max.x + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            theme::font_medium(13.0),
            text_color,
        );
    }
    changed
}

fn format_duration_secs(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    }
}

fn single_line_preview(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        "(空)".to_string()
    } else {
        elide(&collapsed, max_chars)
    }
}

/// 上方的长记录收起后，只校正一次滚动位置。保留标题和入参开头，避免长卡片尾部抢占视口。
fn reveal_audit_entry(ui: &Ui, mut start: Rect) {
    start.max.y = start.bottom().min(start.top() + 120.0);
    if start.top() < ui.clip_rect().top() || start.bottom() > ui.clip_rect().bottom() {
        ui.scroll_to_rect_animation(start, None, egui::style::ScrollAnimation::none());
        ui.ctx().request_discard("保持新展开的审计记录可见");
    }
}

fn render_audit_entry_card(
    ui: &mut Ui,
    entry: &crate::control::McpAuditEntry,
    card_w: f32,
    expanded: bool,
    expand_seq: &mut Option<u64>,
    copy_toast: &mut Option<(String, String)>,
) {
    Frame::new()
        .fill(Palette::BG_CARD)
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width((card_w - 24.0).max(160.0));
            // 注册整行可点击区域，再直接绘制标题。
            let row_w = ui.available_width().max(160.0);
            let (row_rect, row_resp) =
                ui.allocate_exact_size(Vec2::new(row_w, 26.0), Sense::click());
            let t = theme::anim(ui, ("audit_entry_hdr", entry.seq), row_resp.hovered());
            let painter = ui.painter_at(row_rect);
            let cy = row_rect.center().y;
            let (badge_bg, badge_fg, badge_txt) = if entry.ok {
                (
                    Color32::from_rgba_unmultiplied(0x4A, 0xDE, 0x80, 32),
                    Palette::GREEN,
                    "成功",
                )
            } else {
                (
                    Color32::from_rgba_unmultiplied(0xF8, 0x71, 0x71, 32),
                    Palette::RED,
                    "失败",
                )
            };
            let chev =
                Rect::from_center_size(Pos2::new(row_rect.min.x + 10.0, cy), Vec2::splat(11.0));
            if expanded {
                icons::chevron_down(&painter, chev, Palette::TEXT_SUB);
            } else {
                icons::chevron_right(&painter, chev, Palette::TEXT_SUB);
            }
            let badge_txt_w = text_width_est(badge_txt, 11.0) + 12.0;
            let badge_rect = Rect::from_min_size(
                Pos2::new(row_rect.min.x + 24.0, cy - 9.0),
                Vec2::new(badge_txt_w, 18.0),
            );
            painter.rect_filled(badge_rect, 4.0, badge_bg);
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                badge_txt,
                theme::font_medium(11.0),
                badge_fg,
            );
            let tool_x = badge_rect.max.x + 8.0;
            painter.text(
                Pos2::new(tool_x, cy),
                Align2::LEFT_CENTER,
                &entry.tool,
                theme::font_semibold(13.0),
                Palette::TEXT,
            );
            let dur_txt = format!("{} ms", entry.duration_ms);
            let time_txt = entry.timestamp.format("%H:%M:%S%.3f").to_string();
            let dur_w = text_width_est(&dur_txt, 11.5);
            let hover_k = theme::lerp_color(Palette::TEXT_SUB, Palette::TEXT, t);
            painter.text(
                Pos2::new(row_rect.max.x - 2.0, cy),
                Align2::RIGHT_CENTER,
                &dur_txt,
                theme::font_medium(11.5),
                Palette::TEXT_FAINT,
            );
            painter.text(
                Pos2::new(row_rect.max.x - 2.0 - dur_w - 10.0, cy),
                Align2::RIGHT_CENTER,
                &time_txt,
                theme::font_medium(11.5),
                hover_k,
            );
            #[cfg(debug_assertions)]
            if std::env::var("SUN_DEBUG_POINTER").is_ok() {
                if let Some(hp) = ui.input(|i| i.pointer.hover_pos()) {
                    eprintln!(
                        "ENTRY seq={} row=({:.0},{:.0})-({:.0},{:.0}) contains={} hovered={} clicked={}",
                        entry.seq,
                        row_rect.min.x,
                        row_rect.min.y,
                        row_rect.max.x,
                        row_rect.max.y,
                        row_rect.contains(hp),
                        row_resp.hovered(),
                        row_resp.clicked(),
                    );
                }
            }
            if row_resp.clicked() {
                *expand_seq = Some(entry.seq);
            }

            if !expanded {
                ui.add_space(4.0);
                let in_preview = single_line_preview(&entry.input, 80);
                let out_preview = single_line_preview(&entry.output, 80);
                ui.label(
                    RichText::new(format!("入参: {in_preview}"))
                        .font(FontId::monospace(11.0))
                        .color(Palette::TEXT_SUB),
                );
                ui.label(
                    RichText::new(format!("出参: {out_preview}"))
                        .font(FontId::monospace(11.0))
                        .color(if entry.ok {
                            Palette::TEXT_FAINT
                        } else {
                            Palette::RED
                        }),
                );
            } else {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(theme::medium("入参", 12.0, Palette::TEXT_DIM));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_button(ui, "复制入参", true).clicked() {
                            *copy_toast = Some((entry.input.clone(), "已复制入参到剪贴板".into()));
                        }
                    });
                });
                ui.add_space(4.0);
                audit_code_box(ui, &entry.input, (card_w - 46.0).max(120.0), true);

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(theme::medium(
                        "出参",
                        12.0,
                        if entry.ok {
                            Palette::TEXT_DIM
                        } else {
                            Palette::RED
                        },
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_button(ui, "复制出参", true).clicked() {
                            *copy_toast = Some((entry.output.clone(), "已复制出参到剪贴板".into()));
                        }
                    });
                });
                ui.add_space(4.0);
                audit_code_box(ui, &entry.output, (card_w - 46.0).max(120.0), entry.ok);
            }
        });
}

fn audit_code_box(ui: &mut Ui, content: &str, width: f32, ok: bool) {
    // 记录时已限制字段长度，展开和复制使用相同的留存内容。
    let shown = if content.is_empty() { "(空)" } else { content };
    Frame::new()
        .fill(Palette::BG_PANEL)
        .stroke(Stroke::new(1.0, Palette::BORDER))
        .corner_radius(6.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(width.max(120.0));
            ui.add(
                egui::Label::new(
                    RichText::new(shown)
                        .font(FontId::monospace(11.5))
                        .color(if ok { Palette::TEXT_DIM } else { Palette::RED }),
                )
                .wrap(),
            );
        });
}

fn small_button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    small_button_sized(ui, text, enabled, 12.0)
}

/// `size` 同时决定文字与按钮内边距，横幅等需要与 13px 正文同基线的场景用 13.0。
fn small_button_sized(ui: &mut Ui, text: &str, enabled: bool, size: f32) -> Response {
    let w = text_width_est(text, size) + 20.0;
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), sense);
    let t = theme::anim(ui, ("small_btn", text), resp.hovered() && enabled);
    let painter = ui.painter_at(rect);
    let bg = if enabled {
        theme::lerp_color(
            Color32::from_white_alpha(16),
            Color32::from_white_alpha(30),
            t,
        )
    } else {
        Color32::from_white_alpha(8)
    };
    painter.rect_filled(rect, 6.0, bg);
    let color = if enabled {
        theme::lerp_color(Palette::TEXT_DIM, Palette::TEXT, t)
    } else {
        Palette::TEXT_FAINT
    };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        theme::font_medium(size),
        color,
    );
    resp
}

/// 把 egui 截图编码为 PNG 写入磁盘。
///
/// macOS 下应用采用全尺寸内容视图，原生红绿灯由 AppKit 绘制在 egui 画布之上，
/// egui 截图取不到这部分像素；这里按相同几何位置把红绿灯合成进截图，使截图与真实窗口一致。
fn save_screenshot(image: &egui::ColorImage, path: &str, screen_w: f32) -> Result<Value, String> {
    let width = image.width() as u32;
    let height = image.height() as u32;
    let raw = image.as_raw();
    #[cfg(target_os = "macos")]
    let raw = &{
        let mut raw = raw.to_vec();
        let scale = width as f32 / screen_w.max(1.0);
        let cy = (TOP_BAR_H / 2.0) * scale;
        let r = 6.0 * scale;
        // 与 set_traffic_lights_position(left_margin = 16) 对应：关闭 / 最小化 / 缩放。
        let lights = [
            (22.0_f32, 0xFF_u8, 0x5F_u8, 0x57_u8),
            (42.0, 0xFE, 0xBC, 0x2E),
            (62.0, 0x28, 0xC8, 0x40),
        ];
        for (cx_pt, cr, cg, cb) in lights {
            let cx = cx_pt * scale;
            let x0 = (cx - r - 1.0).floor().max(0.0) as i32;
            let x1 = (cx + r + 1.0).ceil().min(width as f32) as i32;
            let y0 = (cy - r - 1.0).floor().max(0.0) as i32;
            let y1 = (cy + r + 1.0).ceil().min(height as f32) as i32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let dx = x as f32 + 0.5 - cx;
                    let dy = y as f32 + 0.5 - cy;
                    let d = (dx * dx + dy * dy).sqrt();
                    let a = (r + 0.5 - d).clamp(0.0, 1.0);
                    if a <= 0.0 {
                        continue;
                    }
                    // 轻微边缘压暗，模拟 macOS 按钮的描边质感
                    let edge = (d / r).clamp(0.0, 1.0);
                    let shade = 1.0 - 0.10 * edge.powi(4);
                    let (sr, sg, sb) = (
                        (cr as f32 * shade) as u8,
                        (cg as f32 * shade) as u8,
                        (cb as f32 * shade) as u8,
                    );
                    let idx = ((y as u32 * width + x as u32) * 4) as usize;
                    let blend =
                        |dst: u8, src: u8| (dst as f32 * (1.0 - a) + src as f32 * a).round() as u8;
                    raw[idx] = blend(raw[idx], sr);
                    raw[idx + 1] = blend(raw[idx + 1], sg);
                    raw[idx + 2] = blend(raw[idx + 2], sb);
                    raw[idx + 3] = 255;
                }
            }
        }
        raw
    };
    let _ = screen_w;
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    image::save_buffer_with_format(
        path,
        raw,
        width,
        height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| format!("保存截图失败: {e}"))?;
    Ok(json!({ "path": path, "width": width, "height": height }))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn test_app() -> SunApp {
        let path = std::env::temp_dir().join(format!("sun-shell-{}.json", Uuid::new_v4()));
        let store =
            ProfileStore::load_from_with_key(path, sun_core::secret::SecretBox::from_key([1; 32]));
        SunApp::with_store(egui::Context::default(), store, McpSettings::default())
    }

    pub(super) fn mcp_test_app(tab: McpSubTab) -> SunApp {
        let mut app = test_app();
        app.view = View::Mcp;
        app.mcp_sub_tab = tab;
        app.mcp_client_statuses = Some(Vec::new());
        app
    }

    pub(super) fn render_at(
        app: &mut SunApp,
        size: Vec2,
        events: Vec<egui::Event>,
    ) -> Vec<egui::epaint::ClippedShape> {
        use eframe::App;
        let mut output = app.ctx.clone().run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()),
        );
        output.textures_delta.clear();
        output.shapes
    }

    pub(super) fn render(
        app: &mut SunApp,
        events: Vec<egui::Event>,
    ) -> Vec<egui::epaint::ClippedShape> {
        render_at(app, Vec2::new(1280., 820.), events)
    }

    pub(super) fn test_frame(app: &mut SunApp) {
        render(app, vec![]);
    }

    pub(super) fn text_rect(shapes: &[egui::epaint::ClippedShape], label: &str) -> Option<Rect> {
        shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with(label) => {
                Some(t.visual_bounding_rect())
            }
            _ => None,
        })
    }

    pub(super) fn click_at(pos: Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn long_mcp_card_titles_leave_room_for_actions() {
        use sun_core::mcp::{ClientGrant, ClientScope};
        let mut app = mcp_test_app(McpSubTab::Policies);
        let host = Profile::new("生产主机".repeat(16), "demo.example.com", "operator");
        let host_title = format!("未分组 · {} · {}", host.name, host.display_target());
        app.store.upsert(host);
        let client = "客户端".repeat(23);
        let key = "000000000000";
        app.mcp_settings.trusted_clients.insert(
            key.into(),
            ClientGrant {
                label: client.clone(),
                scope: ClientScope::Read,
                expires: i64::MAX,
                paused: false,
            },
        );
        let conn = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        let task = "构建".repeat(40);
        app.telemetry.record_audit(
            conn,
            "list_tabs".into(),
            json!({"task_id":task}).to_string(),
            "{}".into(),
            true,
            10,
        );
        for (page, title, action) in [
            (McpSubTab::Policies, host_title, "独立策略"),
            (McpSubTab::Clients, format!("{key} · {client}"), "撤销"),
            (
                McpSubTab::Timeline,
                format!("#{conn} · demo · {task}"),
                "导出 JSON",
            ),
        ] {
            app.mcp_sub_tab = page;
            for size in [Vec2::new(980., 640.), Vec2::new(1280., 820.)] {
                let shapes = render_at(&mut app, size, vec![]);
                let heading = text_rect(&shapes, &title).expect("省略时保留标题全文供悬停查看");
                let button = text_rect(&shapes, action).unwrap();
                assert!(
                    heading.right() < button.left()
                        && button.right() <= size.x - 24.
                        && button.bottom() <= size.y,
                    "{action} {size:?}: {heading:?} {button:?}"
                );
                assert!((heading.center().y - button.center().y).abs() < 5.);
            }
        }
    }

    #[test]
    fn new_audit_entry_during_click_cannot_steal_expansion() {
        let mut app = mcp_test_app(McpSubTab::Audit);
        let conn = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        let record = |app: &SunApp, tool: &str| {
            app.telemetry
                .record_audit(conn, tool.into(), "{}".into(), "{}".into(), true, 10);
        };
        record(&app, "list_tabs");
        record(&app, "get_screen");
        let row = text_rect(&render(&mut app, vec![]), "get_screen").unwrap();
        let mut press = click_at(row.center());
        let release = press.pop().unwrap();
        render(&mut app, press);
        record(&app, "list_profiles");
        render(&mut app, vec![release]);
        assert!(
            matches!(app.mcp_audit_expanded, None | Some(2)),
            "按下时的第 2 条已移动，不能展开新记录"
        );
    }

    #[test]
    fn expanded_audit_shows_the_entire_retained_field() {
        let long = format!("{}-END-OK", "文".repeat(3000));
        for (input, output) in [(long.as_str(), "{}"), ("{}", long.as_str())] {
            let mut app = mcp_test_app(McpSubTab::Audit);
            let conn = app
                .telemetry
                .register_conn_with_label("demo".into(), "demo", None);
            app.telemetry.record_audit(
                conn,
                "get_screen".into(),
                input.into(),
                output.into(),
                true,
                10,
            );
            let collapsed = render(&mut app, vec![]);
            assert!(text_rect(&collapsed, &long).is_none());
            let row = text_rect(&collapsed, "get_screen").unwrap();
            render(&mut app, click_at(row.center()));
            let expanded = render(&mut app, vec![]);
            assert!(
                expanded
                    .iter()
                    .any(|s| matches!(&s.shape, egui::Shape::Text(t)
                if t.galley.text() == long && !t.galley.elided)),
                "展开后应能查看完整留存字段"
            );
        }
    }

    #[test]
    fn switching_from_a_long_audit_entry_keeps_the_next_details_visible() {
        let mut app = mcp_test_app(McpSubTab::Audit);
        let conn = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        let record = |tool: &str, output: String| {
            app.telemetry
                .record_audit(conn, tool.into(), "{}".into(), output, true, 10);
        };
        for _ in 0..20 {
            record("list_tabs", "{}".into());
        }
        record("get_screen", "{}".into());
        record("sftp_list", "file\n".repeat(84));
        let first = text_rect(&render(&mut app, vec![]), "sftp_list")
            .unwrap()
            .center();
        render(&mut app, click_at(first));
        let below = text_rect(&render(&mut app, vec![]), "get_screen")
            .unwrap()
            .center();
        assert!(below.y > 820.);

        // 模拟触控板滚动，将下一条标题移到视口中间。
        let wheel = |phase, y| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0., y),
            phase,
            source: egui::MouseWheelSource::Trackpad,
            modifiers: egui::Modifiers::NONE,
        };
        render(
            &mut app,
            vec![
                egui::Event::PointerMoved(first),
                wheel(egui::TouchPhase::Start, 0.),
                wheel(egui::TouchPhase::Move, 400. - below.y),
            ],
        );
        let scrolled = render(&mut app, vec![wheel(egui::TouchPhase::End, 0.)]);
        let next = text_rect(&scrolled, "get_screen").unwrap().center();
        assert!((next.y - 400.).abs() < 5., "{next:?}");
        render(&mut app, click_at(next));
        test_frame(&mut app);
        let shapes = render(&mut app, vec![]);
        for label in ["get_screen", "复制入参"] {
            let visible = shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    s.clip_rect.contains(t.visual_bounding_rect().center())
                }
                _ => false,
            });
            assert!(
                visible,
                "{label} 应在视口内，实际位置 {:?}",
                text_rect(&shapes, label)
            );
        }

        // 只在切换时定位，用户继续向下滚动后不应被拉回。
        let before = text_rect(&shapes, "get_screen").unwrap();
        render(
            &mut app,
            vec![
                wheel(egui::TouchPhase::Start, 0.),
                wheel(egui::TouchPhase::Move, -180.),
            ],
        );
        render(&mut app, vec![wheel(egui::TouchPhase::End, 0.)]);
        let after = text_rect(&render(&mut app, vec![]), "get_screen").unwrap();
        assert!(after.top() < before.top() - 150.);
    }

    /// 审计条目手风琴交互：点开一条只展开这一条、再点同一条手动收起。
    #[test]
    fn audit_entries_expand_like_accordion_and_toggle_manually() {
        /// 同名文本取 y 最大的（连接卡片在分组头上方）。
        fn text_rect_last(shapes: &[egui::epaint::ClippedShape], label: &str) -> Option<Rect> {
            shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text().starts_with(label) => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                })
                .max_by_key(|r| r.center().y as i64)
        }
        let mut app = mcp_test_app(McpSubTab::Audit);
        let conn = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        app.telemetry
            .record_audit(conn, "set_ui".into(), "{}".into(), "{}".into(), true, 10);
        app.telemetry.record_audit(
            conn,
            "screenshot".into(),
            "{}".into(),
            "{}".into(),
            true,
            20,
        );

        // 对照组：点击「成功」筛选 pill 应该生效（证明页面点击机制本身可用）。
        let ok_pill = text_rect(&render(&mut app, vec![]), "成功").expect("筛选 pill 可见");
        render(&mut app, click_at(ok_pill.center()));
        assert!(
            matches!(app.mcp_audit_status_filter, AuditStatusFilter::Ok),
            "点击筛选 pill 应切换状态过滤"
        );

        // 点击分组头：整组折叠 / 再点展开。
        // 「#1 demo」同时出现在连接卡片和分组头里，分组头是 y 更大的那个。
        let group = text_rect_last(&render(&mut app, vec![]), "#1 demo").expect("分组头可见");
        render(&mut app, click_at(group.center()));
        assert!(
            app.mcp_audit_collapsed_conns.contains(&1),
            "点击分组头应折叠该组"
        );
        let group2 = text_rect_last(&render(&mut app, vec![]), "#1 demo").expect("分组头仍可见");
        render(&mut app, click_at(group2.center()));
        assert!(
            !app.mcp_audit_collapsed_conns.contains(&1),
            "再点分组头应重新展开"
        );

        // 点击第一条（set_ui）的头部：仅它展开。
        let first = text_rect(&render(&mut app, vec![]), "set_ui").expect("第一条可见");
        render(&mut app, click_at(first.center()));
        assert_eq!(
            app.mcp_audit_expanded,
            Some(1),
            "点开第一条后只有它处于展开状态"
        );

        // 点击第二条（screenshot）的头部：第一条自动折叠（手风琴）。
        let second = text_rect(&render(&mut app, vec![]), "screenshot").expect("第二条可见");
        render(&mut app, click_at(second.center()));
        assert_eq!(
            app.mcp_audit_expanded,
            Some(2),
            "点开第二条后第一条应被折叠"
        );

        // 再点同一条：手动收起。
        let second_again =
            text_rect(&render(&mut app, vec![]), "screenshot").expect("第二条仍可见");
        render(&mut app, click_at(second_again.center()));
        assert!(app.mcp_audit_expanded.is_none(), "再次点击应手动收起条目");

        // 两帧节奏（按下帧与释放帧分离，贴近真实输入事件流）也应生效。
        let first2 = text_rect(&render(&mut app, vec![]), "set_ui").expect("第一条可见");
        let pos = first2.center();
        render(
            &mut app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        render(
            &mut app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(app.mcp_audit_expanded, Some(1), "两帧点击也应展开条目");
    }

    #[test]
    fn global_pause_keeps_titlebar_clear_and_resume_clickable() {
        let render =
            |app: &mut SunApp, width, events| render_at(app, Vec2::new(width, 640.), events);
        for (view, private, width) in [
            (View::Mcp, false, 1280.),
            (View::Terminal, false, 980.),
            (View::Hosts, true, 980.),
        ] {
            let mut app = test_app();
            app.mcp_client_statuses = Some(Vec::new());
            if view == View::Terminal {
                app.attach_tab(
                    Profile::new("demo", "demo", "demo"),
                    mpsc::unbounded_channel().0,
                    mpsc::unbounded_channel().1,
                );
            }
            app.view = view;
            app.privacy.enabled = private;
            let title = if private { "Sun Shell" } else { "工作区" };
            let before = text_rect(&render(&mut app, width, vec![]), title).unwrap();
            app.pause_all();
            let shapes = render(&mut app, width, vec![]);
            let banner = text_rect(&shapes, "MCP 已全局暂停").unwrap();
            let resume = text_rect(&shapes, "恢复全局 MCP").unwrap();
            assert!(
                banner.top() >= TOP_BAR_H && resume.top() >= TOP_BAR_H,
                "{banner:?} {resume:?}"
            );
            assert_eq!(text_rect(&shapes, title), Some(before));
            let pos = resume.center();
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(
                &mut app,
                width,
                vec![egui::Event::PointerMoved(pos), button(true), button(false)],
            );
            assert!(!app.mcp_paused);
            let restored = render(&mut app, width, vec![]);
            assert!(text_rect(&restored, "恢复全局 MCP").is_none());
            assert_eq!(text_rect(&restored, title), Some(before));
            assert_eq!(app.privacy.enabled, private);
        }
    }

    #[test]
    fn isolated_mcp_pages_render_with_demo_data() {
        let mut app = test_app();
        app.mcp_client_statuses = Some(Vec::new());
        app.view = View::Mcp;
        app.store.upsert(Profile::new("demo", "demo", "demo"));
        let id = app
            .telemetry
            .register_conn_with_label("demo".into(), "demo", None);
        app.pairs.trust_test(id);
        for page in [
            McpSubTab::Clients,
            McpSubTab::Overview,
            McpSubTab::Policies,
            McpSubTab::Timeline,
            McpSubTab::Audit,
            McpSubTab::Tools,
        ] {
            app.mcp_sub_tab = page;
            test_frame(&mut app);
            assert_eq!(app.view, View::Mcp);
        }
    }

    #[test]
    fn takeover_blocks_brave_and_only_explicit_interrupt_sends_ctrl_c() {
        let mut app = test_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.attach_tab(
            Profile::new("demo", "demo", "demo"),
            tx,
            mpsc::unbounded_channel().1,
        );
        app.tabs[0].status = TabStatus::Connected;
        app.tabs[0].mcp_brave = true;
        app.set_access(0, Access::Paused);
        for cmd in ["input", "screen", "disconnect", "close_tab", "screenshot"] {
            assert!(app.handle_control(cmd, &json!({}), 1, "demo").is_err());
        }
        assert!(rx.try_recv().is_err());
        app.set_access(0, Access::Revoked);
        assert!(!app.tabs[0].mcp_brave);
        app.interrupt_tab(0);
        assert!(matches!(rx.try_recv(),Ok(SessionCommand::Input(bytes)) if bytes==[3]));
        app.pause_all();
        app.set_access(0, Access::Open);
        assert!(app
            .handle_control("input", &json!({"text":"test"}), 1, "demo")
            .is_err());
        app.mcp_paused = false;
        assert!(app
            .handle_control("input", &json!({"text":"test"}), 1, "demo")
            .is_ok());
        test_frame(&mut app);
    }

    #[test]
    fn quick_connect_matches_explicit_account_and_port_or_reports_ambiguity() {
        let ops = Profile::new("ops", "db", "ops");
        let dev = Profile::new("dev", "db", "dev");
        let mut alt = Profile::new("other", "db", "dev");
        alt.port = 2222;
        let profiles = [ops, dev, alt];
        assert_eq!(
            quick_connect_profile("dev@DB", &profiles[..2])
                .unwrap()
                .0
                .username,
            "dev"
        );
        assert!(quick_connect_profile("db", &profiles).is_err());
        assert!(quick_connect_profile("dev@db", &profiles).is_err());
        assert_eq!(
            quick_connect_profile("dev@db:2222", &profiles)
                .unwrap()
                .0
                .name,
            "other"
        );
        assert!(!quick_connect_profile("Dev@db", &profiles).unwrap().1);
        let (new, saved) = quick_connect_profile("ssh user@[::1]:2200", &profiles).unwrap();
        assert!(!saved);
        assert_eq!(
            (new.host.as_str(), new.port, new.username.as_str()),
            ("::1", 2200, "user")
        );
        assert!(quick_connect_profile("dev@db:0", &profiles).is_err());
    }

    #[test]
    fn editing_profile_keeps_live_target_and_reconnect_gets_update() {
        let mut app = test_app();
        let mut p = Profile::new("db", "old", "dev");
        app.attach_tab(
            p.clone(),
            mpsc::unbounded_channel().0,
            mpsc::unbounded_channel().1,
        );
        app.tabs[0].status = TabStatus::Connected;
        p.host = "new".into();
        app.save_profile(p).unwrap();
        assert_eq!(app.state_json()["tabs"][0]["target"], "dev@old");
        let latest = app.latest_profile(&app.tabs[0].profile);
        assert_eq!(latest.host, "new");
        app.open_editor(ProfileEditor::from_profile(&latest));
        test_frame(&mut app);
        assert_eq!(app.view, View::Hosts);
        assert_eq!(app.editor.unwrap().working.host, "new");
        std::fs::remove_file(app.store.path()).unwrap();
    }

    #[test]
    fn failed_add_profile_is_not_published() {
        let mut app = test_app();
        std::fs::create_dir(app.store.path()).unwrap();
        let result = app.handle_control("add_profile", &json!({"host":"db"}), 0, "test");
        assert!(result.is_err());
        assert!(app.store.profiles().is_empty());
        std::fs::remove_dir(app.store.path()).unwrap();
    }

    #[test]
    fn terminal_sends_latest_size_once_on_connect() {
        let mut app = test_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.attach_tab(
            Profile::new("db", "db", "dev"),
            tx,
            mpsc::unbounded_channel().1,
        );
        test_frame(&mut app);
        assert!(rx.try_recv().is_err());
        app.tabs[0].status = TabStatus::Connected;
        test_frame(&mut app);
        let term = &app.tabs[0].term;
        assert!(
            matches!(rx.try_recv(), Ok(SessionCommand::Resize { rows, cols })
            if rows == term.rows() && cols == term.cols())
        );
        test_frame(&mut app);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn sftp_context_menu_uses_clicked_row_after_sort_and_confirms_delete() {
        let mut app = test_app();
        app.view = View::Sftp;
        app.sftp_local_loaded = true;
        app.sftp_selecting_host = false;
        let (cmd_tx, mut rx) = mpsc::unbounded_channel();
        let mut panel = SftpPanel::default();
        for (name, is_dir) in [("z-file", false), ("a-dir", true)] {
            panel.entries.push(sftp::RemoteEntry {
                name: name.into(),
                is_dir,
                is_symlink: false,
                size: 0,
                modified: None,
            });
        }
        panel.selected = Some(0);
        app.sftp_session = Some(SftpSession {
            id: Uuid::new_v4(),
            profile: Profile::new("host", "host", "user"),
            status: TabStatus::Connected,
            host_key_warning: None,
            ssh_cmd_tx: mpsc::unbounded_channel().0,
            ssh_ev_rx: mpsc::unbounded_channel().1,
            panel,
            pending_drop: None,
            transfers: Default::default(),
            cmd_tx,
            cmd_rx: None,
            ev_tx: None,
            ev_rx: mpsc::unbounded_channel().1,
        });
        test_frame(&mut app);
        let shapes = render(&mut app, vec![]);
        let mut right = click_at(text_rect(&shapes, "a-dir").unwrap().center());
        for ev in &mut right {
            if let egui::Event::PointerButton { button, .. } = ev {
                *button = egui::PointerButton::Secondary;
            }
        }
        render(&mut app, right);
        test_frame(&mut app);
        let shapes = render(&mut app, vec![]);
        assert!(text_rect(&shapes, "打开目录").is_some());
        assert!(text_rect(&shapes, "下载到本地").is_none());
        render(
            &mut app,
            click_at(text_rect(&shapes, "删除…").unwrap().center()),
        );
        assert_eq!(app.sftp_confirm_delete.as_deref(), Some("/a-dir"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn sftp_waits_for_first_list_and_checks_target_before_dispatch() {
        let mut app = test_app();
        let p = Profile::new("db", "db", "dev");
        let tid = app.attach_tab(
            p.clone(),
            mpsc::unbounded_channel().0,
            mpsc::unbounded_channel().1,
        );
        let sid = Uuid::new_v4();
        let (cmd_tx, mut rx) = mpsc::unbounded_channel();
        let mut session = SftpSession {
            id: sid,
            profile: p,
            status: TabStatus::Connecting,
            host_key_warning: None,
            ssh_cmd_tx: mpsc::unbounded_channel().0,
            ssh_ev_rx: mpsc::unbounded_channel().1,
            pending_drop: None,
            transfers: Default::default(),
            panel: SftpPanel::default(),
            cmd_tx,
            cmd_rx: None,
            ev_tx: None,
            ev_rx: mpsc::unbounded_channel().1,
        };
        session.panel.begin_init();
        session.handle_response(SftpResponse {
            id: 0,
            event: sftp::SftpEvent::Ready {
                home: "/home".into(),
            },
        });
        assert_eq!(session.status, TabStatus::Connecting);
        session.handle_response(SftpResponse {
            id: 0,
            event: sftp::SftpEvent::Listed {
                path: "/home".into(),
                entries: vec![],
            },
        });
        assert_eq!(session.status, TabStatus::Connected);
        app.sftp_session = Some(session);
        let args = json!({"tab_id":tid, "sftp_id":sid, "path":"/demo"});
        let mut stale = args.clone();
        stale["sftp_id"] = json!(Uuid::new_v4());
        assert!(app
            .handle_control("sftp_delete", &stale, 0, "test")
            .is_err());
        app.tabs[0].profile.username = "ops".into();
        assert!(app.handle_control("sftp_delete", &args, 0, "test").is_err());
        assert!(rx.try_recv().is_err());
        app.tabs[0].profile.username = "dev".into();
        app.handle_control("sftp_delete", &args, 0, "test").unwrap();
        assert!(matches!(
            rx.try_recv().unwrap().command,
            SftpCommand::Delete { .. }
        ));
    }

    #[test]
    fn elides() {
        assert_eq!(elide("hello", 10), "hello");
        assert_eq!(elide("hello world", 5), "hell…");
    }

    #[test]
    fn validates_mcp_ssh_ports() {
        assert_eq!(validate_ssh_port(&json!(1)).unwrap(), 1);
        assert_eq!(validate_ssh_port(&json!(65535)).unwrap(), 65535);
        assert!(validate_ssh_port(&json!(0)).is_err());
        assert!(validate_ssh_port(&json!(65536)).is_err());
        assert!(validate_ssh_port(&json!("22")).is_err());
    }

    #[test]
    fn add_profile_supports_switching_auth_methods() {
        let created = build_profile_from_args(
            None,
            &json!({
                "name": "box",
                "host": "10.0.0.8",
                "username": "ops",
                "key_path": "~/.ssh/id_ed25519",
                "passphrase": "kp"
            }),
        )
        .unwrap();
        assert_eq!(
            created.auth,
            AuthMethod::PrivateKey {
                key_path: "~/.ssh/id_ed25519".into(),
                passphrase: Some("kp".into())
            }
        );

        let switched_to_pw = build_profile_from_args(
            Some(created.clone()),
            &json!({
                "id": created.id,
                "host": "10.0.0.8",
                "auth": "password",
                "password": "secret"
            }),
        )
        .unwrap();
        assert_eq!(switched_to_pw.auth, AuthMethod::Password);
        assert_eq!(switched_to_pw.password.as_deref(), Some("secret"));
        assert_eq!(switched_to_pw.username, "ops");

        let switched_back_to_key = build_profile_from_args(
            Some(switched_to_pw),
            &json!({
                "host": "10.0.0.8",
                "auth": "private_key",
                "key_path": "/tmp/id_rsa"
            }),
        )
        .unwrap();
        assert_eq!(
            switched_back_to_key.auth,
            AuthMethod::PrivateKey {
                key_path: "/tmp/id_rsa".into(),
                passphrase: None
            }
        );
        assert_eq!(switched_back_to_key.password, None);

        assert!(build_profile_from_args(
            None,
            &json!({ "host": "10.0.0.8", "auth": "password", "key_path": "~/.ssh/id_ed25519" })
        )
        .is_err());
        assert!(build_profile_from_args(
            None,
            &json!({ "host": "10.0.0.8", "auth": "private_key" })
        )
        .is_err());
        assert!(
            build_profile_from_args(None, &json!({ "host": "10.0.0.8", "auth": "gssapi" }))
                .is_err()
        );
    }
}
