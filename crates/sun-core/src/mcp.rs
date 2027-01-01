//! MCP 服务配置、工具目录与本地客户端自动配置。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::config::{config_dir, write_atomic};
use crate::control::DEFAULT_CONTROL_PORT;
use toml_edit::{DocumentMut, Item, Table};

fn default_port() -> u16 {
    DEFAULT_CONTROL_PORT
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PolicyMode {
    #[default]
    Confirm,
    Deny,
    ReadOnly,
    Until(i64),
    Allow,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HostPolicy {
    pub mode: PolicyMode,
    pub blocked: BTreeSet<String>,
}

impl HostPolicy {
    /// true 表示必须由本机用户确认。超时后拒绝，不回退到全局免确认。
    pub fn requires_confirmation(&self, tool: &str, now: i64) -> Result<bool, String> {
        let capability = match tool {
            "exec_command" => "send_input",
            "get_command" | "wait_output" => "get_screen",
            "sftp_mkdir" => "sftp_upload",
            "sftp_rename" => "sftp_delete",
            other => other,
        };
        if self.blocked.contains(capability) {
            return Err(format!("主机策略已禁用 {capability}"));
        }
        match self.mode {
            PolicyMode::Deny => Err("主机策略禁止 MCP 操作".into()),
            PolicyMode::Until(end) if now >= end => Err("主机限时授权已到期".into()),
            PolicyMode::ReadOnly
                if matches!(tool, "connect" | "open_sftp" | "sftp_connect" | "focus_tab") =>
            {
                Ok(true)
            }
            PolicyMode::ReadOnly if !is_tool_read_only(tool) => Err("主机仅允许只读操作".into()),
            PolicyMode::Confirm => Ok(true),
            _ => Ok(false),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientScope {
    #[default]
    Read,
    Terminal,
    Full,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientGrant {
    pub label: String,
    pub scope: ClientScope,
    pub expires: i64,
    pub paused: bool,
}
impl ClientGrant {
    pub fn check(&self, tool: &str, now: i64) -> Result<(), String> {
        if self.paused {
            return Err("此客户端已暂停".into());
        }
        if now >= self.expires {
            return Err("客户端授权已到期，请重新配对".into());
        }
        let allowed = match self.scope {
            ClientScope::Full => true,
            ClientScope::Read => is_tool_read_only(tool) && tool != "mcp_audit_log",
            ClientScope::Terminal => matches!(
                tool,
                "state"
                    | "connect"
                    | "list_tabs"
                    | "list_profiles"
                    | "get_screen"
                    | "send_input"
                    | "exec_command"
                    | "get_command"
                    | "cancel_command"
                    | "wait_output"
                    | "close_tab"
                    | "focus_tab"
                    | "disconnect"
                    | "host_key_reply"
            ),
        };
        if allowed {
            Ok(())
        } else {
            Err(format!("客户端未获授权使用 {tool}"))
        }
    }
}

/// 持久化在 `config_dir()/mcp.json` 中的 MCP 设置。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpSettings {
    /// 是否自动启用本地控制服务以响应 MCP 请求。
    #[serde(default)]
    pub enabled: bool,
    /// 本地控制端口（默认 47823）。
    #[serde(default = "default_port")]
    pub port: u16,
    /// Brave 勇敢者模式：开启后所有已启用工具调用均不拦截、直接执行。
    #[serde(default)]
    pub brave_mode: bool,
    /// 是否允许通过 MCP 向已连接终端发送命令（send_input）。
    #[serde(default = "default_true")]
    pub allow_terminal_input: bool,
    /// 是否允许通过 MCP 修改远端文件或主机配置。
    #[serde(default = "default_true")]
    pub allow_remote_write: bool,
    /// 被用户勾选停用的 MCP 工具名集合。
    #[serde(default)]
    pub disabled_tools: BTreeSet<String>,
    #[serde(default)]
    pub host_policies: BTreeMap<String, HostPolicy>,
    #[serde(default)]
    pub group_policies: BTreeMap<String, HostPolicy>,
    #[serde(default)]
    pub trusted_clients: BTreeMap<String, ClientGrant>,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: default_port(),
            brave_mode: false,
            allow_terminal_input: true,
            allow_remote_write: true,
            disabled_tools: BTreeSet::new(),
            host_policies: BTreeMap::new(),
            group_policies: BTreeMap::new(),
            trusted_clients: BTreeMap::new(),
        }
    }
}

pub fn mcp_settings_path() -> PathBuf {
    config_dir().join("mcp.json")
}

impl McpSettings {
    pub fn load() -> Self {
        Self::load_from(&mcp_settings_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut settings: Self = serde_json::from_str(&raw).unwrap_or_default();
        if settings.port == 0 {
            settings.port = DEFAULT_CONTROL_PORT;
        }
        settings
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&mcp_settings_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("创建目录失败: {}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(self).context("序列化 MCP 设置失败")?;
        write_atomic(path, format!("{body}\n").as_bytes())
            .with_context(|| format!("写入 MCP 设置失败: {}", path.display()))
    }

    pub fn policy(&self, p: &crate::config::Profile) -> Option<&HostPolicy> {
        if let Some(policy) = self.host_policies.get(&p.id) {
            return Some(policy);
        }
        self.group_policy(p.group.as_deref()?).map(|(_, rule)| rule)
    }

    /// 从指定分组逐级向上查找，返回生效的分组路径及其策略。
    pub fn group_policy(&self, path: &str) -> Option<(&str, &HostPolicy)> {
        let mut group = crate::config::normalize_group(path);
        loop {
            if let Some((path, rule)) = self.group_policies.get_key_value(&group) {
                return Some((path, rule));
            }
            group = crate::config::group_parent(&group)?;
        }
    }

    pub fn is_tool_enabled(&self, name: &str) -> bool {
        !self.disabled_tools.contains(name)
    }

    /// 校验某个 MCP 工具名在当前配置下是否允许执行。
    pub fn check_tool_allowed(&self, name: &str) -> std::result::Result<(), String> {
        if self.disabled_tools.contains(name) {
            return Err(format!("工具 {name} 已在 Sun Shell MCP 设置中停用"));
        }
        if self.brave_mode {
            return Ok(());
        }
        if matches!(name, "send_input" | "input" | "exec_command") && !self.allow_terminal_input {
            return Err("MCP 设置已关闭「允许向终端发送命令（send_input）」".to_string());
        }
        if matches!(
            name,
            "add_profile"
                | "remove_profile"
                | "sftp_upload"
                | "sftp_mkdir"
                | "sftp_delete"
                | "sftp_rename"
        ) && !self.allow_remote_write
        {
            return Err("MCP 设置已关闭「允许远端文件与主机配置写入」".to_string());
        }
        Ok(())
    }

    /// 把 GUI 控制命令映射到对应的 MCP 工具名。
    pub fn map_control_cmd_to_tool(cmd: &str) -> Option<&'static str> {
        match cmd {
            "sftp_home" => Some("sftp_list"),
            "screen" => Some("get_screen"),
            "input" => Some("send_input"),
            "sftp_toggle" => Some("open_sftp"),
            "sftp_rename" => Some("sftp_rename"),
            other => MCP_TOOLS.iter().find(|t| t.name == other).map(|t| t.name),
        }
    }

    /// 把 GUI 控制命令映射到权限开关。
    pub fn check_control_cmd(&self, cmd: &str) -> std::result::Result<(), String> {
        if let Some(tool_name) = Self::map_control_cmd_to_tool(cmd) {
            self.check_tool_allowed(tool_name)?;
        }
        Ok(())
    }

    /// 当前配置下，调用该工具或控制命令是否需要先弹窗授权。
    pub fn needs_authorization(&self, tool_name: &str) -> bool {
        !self.brave_mode && !is_tool_read_only(tool_name)
    }
}

/// 判断工具是否属于只读查询类（非只读工具在关闭 Brave 模式时需弹窗授权）。
pub fn is_tool_read_only(name: &str) -> bool {
    if matches!(name, "state" | "screen") {
        return true;
    }
    MCP_TOOLS
        .iter()
        .find(|t| t.name == name)
        .is_some_and(|t| t.read_only)
}

/// 暴露给 AI 客户端的 MCP 工具元信息。
#[derive(Clone, Copy, Debug)]
pub struct McpToolMeta {
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub read_only: bool,
}

pub const MCP_TOOL_CATEGORIES: [&str; 4] = ["应用与界面", "主机配置", "终端会话", "SFTP 传输"];

pub const MCP_TOOLS: &[McpToolMeta] = &[
    // 应用与界面
    McpToolMeta {
        name: "app_status",
        category: "应用与界面",
        description: "检查 Sun Shell 应用是否在运行、控制端口是否可用，并返回标签页/主机数量。",
        read_only: true,
    },
    McpToolMeta {
        name: "app_launch",
        category: "应用与界面",
        description: "启动 Sun Shell 桌面应用（自动开启本地控制端口）。应用已在运行时直接返回。",
        read_only: true,
    },
    McpToolMeta {
        name: "set_ui",
        category: "应用与界面",
        description: "调整界面状态（切换页面视图、开关外观抽屉、主题、字号、分组筛选等）。",
        read_only: false,
    },
    McpToolMeta {
        name: "screenshot",
        category: "应用与界面",
        description: "截取 Sun Shell 应用窗口并保存为 PNG 图片（应用内渲染截图，不依赖系统权限）。",
        read_only: false,
    },
    McpToolMeta {
        name: "mcp_audit_log",
        category: "应用与界面",
        description: "只读查看本次启动后的 MCP 连接（活跃/已断开）与调用审计日志（入参、出参、耗时），不可修改。",
        read_only: true,
    },
    // 主机配置
    McpToolMeta {
        name: "list_profiles",
        category: "主机配置",
        description: "列出已保存的主机配置（不含密码）。",
        read_only: true,
    },
    McpToolMeta {
        name: "add_profile",
        category: "主机配置",
        description: "新增或更新一条主机配置。传入 id 表示更新已有主机。",
        read_only: false,
    },
    McpToolMeta {
        name: "remove_profile",
        category: "主机配置",
        description: "删除一条已保存的主机配置（按 id / 名称 / 地址匹配）。",
        read_only: false,
    },
    McpToolMeta {
        name: "supply_password",
        category: "主机配置",
        description: "把密码写入指定主机的进程内存供 connect 使用（按设置决定是否加密落盘）。",
        read_only: false,
    },
    // 终端会话
    McpToolMeta {
        name: "connect",
        category: "终端会话",
        description: "连接指定主机（按 id / 名称 / 地址匹配），等待连接与主机密钥校验结果。",
        read_only: false,
    },
    McpToolMeta {
        name: "list_tabs",
        category: "终端会话",
        description: "列出当前打开的会话标签页及其状态、SFTP 面板状态。",
        read_only: true,
    },
    McpToolMeta {
        name: "get_screen",
        category: "终端会话",
        description: "读取终端当前可见屏幕的文本内容、光标位置和会话状态。",
        read_only: true,
    },
    McpToolMeta {
        name: "send_input",
        category: "终端会话",
        description: "向终端发送键盘输入。默认在末尾追加回车执行。",
        read_only: false,
    },
    McpToolMeta {
        name: "close_tab",
        category: "终端会话",
        description: "关闭指定标签页（断开连接）。",
        read_only: false,
    },
    McpToolMeta {
        name: "host_key_reply",
        category: "终端会话",
        description: "回答待确认的主机密钥：accept=true 接受并写入 known_hosts，false 拒绝。",
        read_only: false,
    },
    McpToolMeta {
        name: "exec_command",
        category: "终端会话",
        description: "在已连接标签的独立 SSH 通道执行命令，返回任务 ID。",
        read_only: false,
    },
    McpToolMeta {
        name: "get_command",
        category: "终端会话",
        description: "查看本连接任务的状态、标准输出、标准错误、退出码和耗时。",
        read_only: true,
    },
    McpToolMeta {
        name: "wait_output",
        category: "终端会话",
        description: "等待输出包含指定文本，省略文本时等待任务结束。等待超时不会停止任务。",
        read_only: true,
    },
    McpToolMeta {
        name: "cancel_command",
        category: "终端会话",
        description: "请求终止 SSH 命令并关闭独立通道，远端进程可能继续运行。",
        read_only: false,
    },
    // SFTP 传输
    McpToolMeta {
        name: "open_sftp",
        category: "SFTP 传输",
        description: "打开 SFTP 面板（默认显示主机选择器；传入 profile 或 tab_id 时直接连接）。",
        read_only: false,
    },
    McpToolMeta {
        name: "sftp_connect",
        category: "SFTP 传输",
        description: "在 SFTP 面板中连接指定主机的独立 SFTP 会话。",
        read_only: false,
    },
    McpToolMeta {
        name: "sftp_disconnect",
        category: "SFTP 传输",
        description: "断开当前 SFTP 会话并返回主机选择视图。",
        read_only: false,
    },
    McpToolMeta {
        name: "close_sftp",
        category: "SFTP 传输",
        description: "离开 SFTP 面板返回原视图。",
        read_only: false,
    },
    McpToolMeta {
        name: "sftp_list",
        category: "SFTP 传输",
        description: "列出远端目录内容（等待列表返回）。",
        read_only: true,
    },
    McpToolMeta {
        name: "sftp_upload",
        category: "SFTP 传输",
        description: "上传本地文件到远端目录（等待传输完成并返回最新目录列表）。",
        read_only: false,
    },
    McpToolMeta {
        name: "sftp_download",
        category: "SFTP 传输",
        description: "下载远端文件到本地（等待传输完成）。",
        read_only: false,
    },
    McpToolMeta {
        name: "sftp_mkdir",
        category: "SFTP 传输",
        description: "在远端创建目录。",
        read_only: false,
    },
    McpToolMeta {
        name: "sftp_delete",
        category: "SFTP 传输",
        description: "删除远端文件或空目录。",
        read_only: false,
    },
];

/// 解析 `sun-shell-mcp` 可执行文件路径（优先取当前可执行文件同目录）。
pub fn mcp_binary_command() -> String {
    let bin_name = if cfg!(windows) {
        "sun-shell-mcp.exe"
    } else {
        "sun-shell-mcp"
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(bin_name);
            if candidate.exists() {
                return candidate.display().to_string();
            }
        }
    }
    bin_name.to_string()
}

/// MCP 连接传输协议类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum McpTransport {
    /// Streamable HTTP（IP + 端口：`http://127.0.0.1:<port>/mcp`）。
    Http,
    /// Server-Sent Events（IP + 端口：`http://127.0.0.1:<port>/sse`）。
    Sse,
    /// 本地子进程标准输入输出（`sun-shell-mcp`）。
    Stdio,
}

impl McpTransport {
    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP 流",
            Self::Sse => "SSE",
            Self::Stdio => "Stdio",
        }
    }
}

pub fn http_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

pub fn sse_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/sse")
}

/// 生成 Streamable HTTP JSON `mcpServers` 配置片段（IP + 端口）。
pub fn http_json_snippet(port: u16) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "sun-shell": {
                "url": http_url(port)
            }
        }
    }))
    .unwrap_or_default()
}

/// 生成 SSE JSON `mcpServers` 配置片段（IP + 端口）。
pub fn sse_json_snippet(port: u16) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "sun-shell": {
                "url": sse_url(port)
            }
        }
    }))
    .unwrap_or_default()
}

/// 生成标准 Stdio JSON `mcpServers` 配置片段。
pub fn stdio_json_snippet(command: &str, port: u16) -> String {
    let entry = json_stdio_entry(command, port);
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "sun-shell": entry
        }
    }))
    .unwrap_or_default()
}

/// 生成 Codex `~/.codex/config.toml` 配置片段。
pub fn codex_toml_snippet(command: &str, port: u16, transport: McpTransport) -> String {
    match transport {
        McpTransport::Http => format!("[mcp_servers.sun-shell]\nurl = \"{}\"\n", http_url(port)),
        McpTransport::Sse => format!("[mcp_servers.sun-shell]\nurl = \"{}\"\n", sse_url(port)),
        McpTransport::Stdio => {
            let esc = command.replace('\\', "\\\\").replace('"', "\\\"");
            if port == DEFAULT_CONTROL_PORT {
                format!("[mcp_servers.sun-shell]\ncommand = \"{esc}\"\nargs = []\n")
            } else {
                format!(
                    "[mcp_servers.sun-shell]\ncommand = \"{esc}\"\nargs = []\nenv = {{ SUN_SHELL_CONTROL_PORT = \"{port}\" }}\n"
                )
            }
        }
    }
}

/// 生成命令行快速验证命令。
pub fn cli_command_snippet(command: &str, port: u16) -> String {
    let quoted = if command.contains(' ') {
        format!("\"{command}\"")
    } else {
        command.to_string()
    };
    if port == DEFAULT_CONTROL_PORT {
        format!("{quoted} call app_status '{{}}'")
    } else {
        format!("SUN_SHELL_CONTROL_PORT={port} {quoted} call app_status '{{}}'")
    }
}

fn json_stdio_entry(command: &str, port: u16) -> Value {
    if port == DEFAULT_CONTROL_PORT {
        json!({
            "command": command,
            "args": []
        })
    } else {
        json!({
            "command": command,
            "args": [],
            "env": {
                "SUN_SHELL_CONTROL_PORT": port.to_string()
            }
        })
    }
}

fn client_json_entry(
    kind: McpClientKind,
    transport: McpTransport,
    command: &str,
    port: u16,
) -> Value {
    match (kind, transport) {
        (_, McpTransport::Stdio) => json_stdio_entry(command, port),
        (McpClientKind::ClaudeCode, McpTransport::Http) => json!({
            "type": "http",
            "url": http_url(port),
        }),
        (McpClientKind::ClaudeCode, McpTransport::Sse) => json!({
            "type": "sse",
            "url": sse_url(port),
        }),
        (McpClientKind::Antigravity, McpTransport::Http) => json!({
            "serverUrl": http_url(port),
        }),
        (McpClientKind::Antigravity, McpTransport::Sse) => json!({
            "serverUrl": sse_url(port),
        }),
        (_, McpTransport::Http) => json!({
            "url": http_url(port),
        }),
        (_, McpTransport::Sse) => json!({
            "url": sse_url(port),
        }),
    }
}

/// 支持自动配置的本地 AI 客户端。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum McpClientKind {
    ClaudeCode,
    Codex,
    Cursor,
    Antigravity,
    ClaudeDesktop,
}

pub const MCP_CLIENTS: [McpClientKind; 5] = [
    McpClientKind::ClaudeCode,
    McpClientKind::Codex,
    McpClientKind::Cursor,
    McpClientKind::Antigravity,
    McpClientKind::ClaudeDesktop,
];

impl McpClientKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Cursor => "Cursor",
            Self::Antigravity => "Antigravity",
            Self::ClaudeDesktop => "Claude Desktop",
        }
    }

    /// 默认推荐的接入协议：支持 HTTP 的客户端默认使用 IP+端口（HTTP 流）。
    pub fn default_transport(self) -> McpTransport {
        match self {
            Self::ClaudeDesktop => McpTransport::Stdio,
            _ => McpTransport::Http,
        }
    }

    pub fn supports_http(self) -> bool {
        !matches!(self, Self::ClaudeDesktop)
    }

    pub fn config_path(self) -> Option<PathBuf> {
        let home = dirs::home_dir()?;
        Some(match self {
            Self::ClaudeCode => home.join(".claude.json"),
            Self::Codex => home.join(".codex").join("config.toml"),
            Self::Cursor => home.join(".cursor").join("mcp.json"),
            Self::Antigravity => home
                .join(".gemini")
                .join("antigravity")
                .join("mcp_config.json"),
            Self::ClaudeDesktop => {
                if cfg!(target_os = "macos") {
                    home.join("Library")
                        .join("Application Support")
                        .join("Claude")
                        .join("claude_desktop_config.json")
                } else {
                    config_dir()
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| home.join(".config"))
                        .join("Claude")
                        .join("claude_desktop_config.json")
                }
            }
        })
    }

    fn is_toml(self) -> bool {
        matches!(self, Self::Codex)
    }
}

/// 检测指定客户端配置中已注册的 `sun-shell` 协议类型。
pub fn client_configured_transport(kind: McpClientKind) -> Option<McpTransport> {
    let path = kind.config_path()?;
    let raw = std::fs::read_to_string(&path).ok()?;
    if kind.is_toml() {
        detect_codex_toml(&raw)
    } else {
        detect_json_mcp(&raw)
    }
}

/// 仅返回固定诊断信息，不回显客户端文件内容或凭据。
pub fn client_diagnostic(kind: McpClientKind, port: u16) -> String {
    let Some(path) = kind.config_path() else {
        return "无法定位配置目录".into();
    };
    let Ok(raw) = read_client_config(&path) else {
        return "无法读取配置，请检查文件权限".into();
    };
    inspect_client(&raw, kind.is_toml(), port).into()
}

fn inspect_client(raw: &str, toml: bool, port: u16) -> &'static str {
    if raw.trim().is_empty() {
        return "未配置，可在服务器页添加";
    }
    let entry = if toml {
        let Ok(doc) = raw.parse::<DocumentMut>() else {
            return "TOML 无效，请检查格式";
        };
        let Some(e) = doc.get("mcp_servers").and_then(|s| s.get("sun-shell")) else {
            return "未配置，可在服务器页添加";
        };
        json!({"url":e.get("url").and_then(Item::as_str),"command":e.get("command").and_then(Item::as_str),
        "env":{"SUN_SHELL_CONTROL_PORT":e.get("env").and_then(|x|x.get("SUN_SHELL_CONTROL_PORT")).and_then(Item::as_str)}})
    } else {
        let Ok(val) = serde_json::from_str::<Value>(raw) else {
            return "JSON 无效，请检查格式";
        };
        let Some(e) = val["mcpServers"].get("sun-shell") else {
            return "未配置，可在服务器页添加";
        };
        e.clone()
    };
    if let Some(url) = entry["url"]
        .as_str()
        .or_else(|| entry["serverUrl"].as_str())
    {
        if url == http_url(port) {
            "HTTP 地址匹配"
        } else if url == sse_url(port) {
            "SSE 地址匹配"
        } else {
            "地址或端口不一致，请重新配置"
        }
    } else if let Some(cmd) = entry["command"].as_str() {
        if entry["env"]["SUN_SHELL_CONTROL_PORT"]
            .as_str()
            .is_some_and(|s| s.parse::<u16>() != Ok(port))
        {
            return "stdio 端口不一致，请重新配置";
        }
        if !Path::new(cmd).is_absolute() {
            "stdio 使用相对命令，请检查客户端 PATH"
        } else if !Path::new(cmd).is_file() {
            "stdio 程序不存在，请构建并更新路径"
        } else {
            "stdio 路径有效"
        }
    } else {
        "缺少连接地址或启动命令"
    }
}

fn read_client_config(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(raw),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("读取客户端配置失败: {}", path.display())),
    }
}

fn save_client_config(path: &Path, body: &str) -> Result<()> {
    // 用户可能把配置文件链接到 dotfiles 目录，保留链接本身。
    let target = if path.is_symlink() {
        std::fs::canonicalize(path)?
    } else {
        path.to_owned()
    };
    write_atomic(&target, body.as_bytes())
        .with_context(|| format!("写入客户端配置失败: {}", path.display()))
}

/// 将 `sun-shell` 写入对应客户端的 MCP 配置文件（保留其他既有配置）。
pub fn configure_client(
    kind: McpClientKind,
    transport: McpTransport,
    command: &str,
    port: u16,
) -> Result<PathBuf> {
    let path = kind
        .config_path()
        .context("无法定位用户目录以写入客户端配置")?;
    let existing = read_client_config(&path)?;
    let updated = if kind.is_toml() {
        edit_codex_toml(&existing, Some((command, port, transport)))?
    } else {
        let entry = client_json_entry(kind, transport, command, port);
        upsert_json_mcp_entry(&existing, entry)
            .with_context(|| format!("解析 {} 配置 JSON 失败", kind.label()))?
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建配置目录失败: {}", parent.display()))?;
    }
    if updated != existing {
        save_client_config(&path, &updated)?;
    }
    Ok(path)
}

/// 从对应客户端配置中移除 `sun-shell` MCP 项。
pub fn unconfigure_client(kind: McpClientKind) -> Result<PathBuf> {
    let path = kind
        .config_path()
        .context("无法定位用户目录以更新客户端配置")?;
    let existing = read_client_config(&path)?;
    if existing.trim().is_empty() {
        return Ok(path);
    }
    let updated = if kind.is_toml() {
        edit_codex_toml(&existing, None)?
    } else {
        remove_json_mcp(&existing)
            .with_context(|| format!("解析 {} 配置 JSON 失败", kind.label()))?
    };
    if updated != existing {
        save_client_config(&path, &updated)?;
    }
    Ok(path)
}

pub fn detect_json_mcp(raw: &str) -> Option<McpTransport> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    let entry = val.get("mcpServers")?.get("sun-shell")?;
    let url = entry
        .get("url")
        .or_else(|| entry.get("serverUrl"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if url.contains("/sse") || entry.get("type").and_then(|v| v.as_str()) == Some("sse") {
        Some(McpTransport::Sse)
    } else if !url.is_empty() {
        Some(McpTransport::Http)
    } else {
        Some(McpTransport::Stdio)
    }
}

pub fn has_json_mcp(raw: &str) -> bool {
    detect_json_mcp(raw).is_some()
}

pub fn upsert_json_mcp_entry(raw: &str, entry: Value) -> Result<String> {
    let mut root: Map<String, Value> = if raw.trim().is_empty() {
        Map::new()
    } else {
        serde_json::from_str(raw).context("配置文件不是有效的 JSON 对象")?
    };
    let servers = root
        .entry("mcpServers")
        .or_insert_with(|| Value::Object(Map::new()));
    let servers_obj = servers
        .as_object_mut()
        .context("mcpServers 字段不是 JSON 对象")?;
    servers_obj.insert("sun-shell".to_string(), entry);
    let out = serde_json::to_string_pretty(&Value::Object(root))?;
    Ok(format!("{out}\n"))
}

pub fn upsert_json_mcp(raw: &str, command: &str, port: u16) -> Result<String> {
    upsert_json_mcp_entry(raw, json_stdio_entry(command, port))
}

pub fn remove_json_mcp(raw: &str) -> Result<String> {
    let mut root: Map<String, Value> = if raw.trim().is_empty() {
        return Ok(raw.to_string());
    } else {
        serde_json::from_str(raw).context("配置文件不是有效的 JSON 对象")?
    };
    if let Some(servers) = root.get_mut("mcpServers").and_then(|v| v.as_object_mut()) {
        servers.remove("sun-shell");
    }
    let out = serde_json::to_string_pretty(&Value::Object(root))?;
    Ok(format!("{out}\n"))
}

pub fn detect_codex_toml(raw: &str) -> Option<McpTransport> {
    let doc = raw.parse::<DocumentMut>().ok()?;
    let entry = doc.get("mcp_servers")?.get("sun-shell")?.as_table_like()?;
    match entry.get("url").and_then(Item::as_str) {
        Some(url) if url.contains("/sse") => Some(McpTransport::Sse),
        Some(_) => Some(McpTransport::Http),
        None if entry.get("command").is_some() => Some(McpTransport::Stdio),
        None => None,
    }
}

pub fn has_codex_toml(raw: &str) -> bool {
    detect_codex_toml(raw).is_some()
}

fn edit_codex_toml(raw: &str, replacement: Option<(&str, u16, McpTransport)>) -> Result<String> {
    let mut doc = raw
        .parse::<DocumentMut>()
        .context("解析 Codex 配置 TOML 失败")?;
    if !doc.contains_key("mcp_servers") {
        if replacement.is_none() {
            return Ok(raw.to_owned());
        }
        let mut table = Table::new();
        table.set_implicit(true);
        doc["mcp_servers"] = Item::Table(table);
    }
    let servers = doc["mcp_servers"]
        .as_table_like_mut()
        .context("mcp_servers 必须是 TOML 表")?;
    if let Some((command, port, transport)) = replacement {
        let snippet = codex_toml_snippet(command, port, transport).parse::<DocumentMut>()?;
        let mut entry = snippet["mcp_servers"]["sun-shell"].clone();
        if let Some(table) = entry.as_table_mut() {
            table.set_position(None);
        }
        servers.insert("sun-shell", entry);
    } else if servers.remove("sun-shell").is_none() {
        return Ok(raw.to_owned());
    }
    let updated = doc.to_string();
    updated
        .parse::<DocumentMut>()
        .context("更新后的 Codex 配置无效")?;
    Ok(updated)
}

// 保留字符串接口，无法解析时原样返回。实际写盘路径会向调用方报告错误。
pub fn upsert_codex_toml(raw: &str, command: &str, port: u16, transport: McpTransport) -> String {
    edit_codex_toml(raw, Some((command, port, transport))).unwrap_or_else(|_| raw.to_owned())
}

pub fn remove_codex_toml(raw: &str) -> String {
    edit_codex_toml(raw, None).unwrap_or_else(|_| raw.to_owned())
}

/// 截断时避开 UTF-8 字符边界。调用者仍收到原始工具结果。
pub fn audit_preview(text: &str) -> String {
    const LIMIT: usize = 16 * 1024;
    if text.len() <= LIMIT {
        return text.to_owned();
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…（已截断）", &text[..end])
}

pub fn audit_output(tool: &str, text: &str, ok: bool) -> String {
    if tool == "mcp_audit_log" && ok {
        "审计查询已完成（省略查询结果）".to_owned()
    } else {
        audit_preview(text)
    }
}

/// 审计日志输出前对敏感字段（密码 / 私钥口令）脱敏，避免明文凭据出现在日志界面。
pub fn redact_audit_value(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "password" | "passphrase" | "secret" | "token"
                ) {
                    out.insert(k.clone(), Value::String("***".to_string()));
                } else {
                    out.insert(k.clone(), redact_audit_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_audit_value).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_mcp_upsert_and_remove_preserves_other_keys() {
        let orig = r#"{
  "theme": "dark",
  "mcpServers": {
    "other": { "command": "other-mcp", "args": [] }
  }
}"#;
        let updated = upsert_json_mcp(orig, "/usr/local/bin/sun-shell-mcp", 47823).unwrap();
        assert_eq!(detect_json_mcp(&updated), Some(McpTransport::Stdio));
        let v: Value = serde_json::from_str(&updated).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["mcpServers"]["other"]["command"], "other-mcp");
        assert_eq!(
            v["mcpServers"]["sun-shell"]["command"],
            "/usr/local/bin/sun-shell-mcp"
        );

        let removed = remove_json_mcp(&updated).unwrap();
        assert!(!has_json_mcp(&removed));
        let v2: Value = serde_json::from_str(&removed).unwrap();
        assert_eq!(v2["mcpServers"]["other"]["command"], "other-mcp");
    }

    #[test]
    fn codex_toml_upsert_and_remove_preserves_sections() {
        let orig = "model = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"other\"\n";
        let updated_http = upsert_codex_toml(orig, "/opt/sun-shell-mcp", 48000, McpTransport::Http);
        assert_eq!(detect_codex_toml(&updated_http), Some(McpTransport::Http));
        assert!(updated_http.contains("url = \"http://127.0.0.1:48000/mcp\""));

        let updated = upsert_codex_toml(orig, "/opt/sun-shell-mcp", 48000, McpTransport::Stdio);
        assert_eq!(detect_codex_toml(&updated), Some(McpTransport::Stdio));
        assert!(updated.contains("[mcp_servers.other]"));
        assert!(updated.contains("SUN_SHELL_CONTROL_PORT = \"48000\""));

        let removed = remove_codex_toml(&updated);
        assert!(!has_codex_toml(&removed));
        assert!(removed.contains("[mcp_servers.other]"));
        assert!(removed.contains("model = \"gpt-5\""));
    }

    #[test]
    fn codex_edit_preserves_commented_neighbors_and_removes_only_target() {
        let input = r#"[mcp_servers."sun-shell"] # original
command = 'old'
[mcp_servers.sun-shell.env]
FOO = "bar"
[mcp_servers.other] # keep
command='other'
"#;
        let updated = edit_codex_toml(input, Some(("new", 47823, McpTransport::Http))).unwrap();
        let removed = edit_codex_toml(input, None).unwrap();
        for output in [&updated, &removed] {
            assert!(output.contains("[mcp_servers.other] # keep"));
            assert!(output.contains("command='other'"));
            assert!(!output.contains("FOO"));
        }
        assert_eq!(detect_codex_toml(&updated), Some(McpTransport::Http));
        assert!(!has_codex_toml(&removed));
        let invalid = "[mcp_servers.bad";
        assert!(edit_codex_toml(invalid, Some(("new", 47823, McpTransport::Http))).is_err());
        assert_eq!(remove_codex_toml(invalid), invalid);
    }

    #[test]
    fn settings_check_enforces_disabled_and_write_flags() {
        let mut s = McpSettings::default();
        assert!(s.check_tool_allowed("send_input").is_ok());
        assert!(s.check_tool_allowed("sftp_upload").is_ok());

        s.allow_terminal_input = false;
        assert!(s.check_tool_allowed("send_input").is_err());
        assert!(s.check_tool_allowed("get_screen").is_ok());

        s.allow_remote_write = false;
        assert!(s.check_tool_allowed("sftp_upload").is_err());
        assert!(s.check_tool_allowed("sftp_list").is_ok());

        s.disabled_tools.insert("screenshot".to_string());
        assert!(s.check_tool_allowed("screenshot").is_err());

        // 开启 Brave 勇敢者模式后，已启用的非只读工具不再受限，也无需弹窗授权
        s.brave_mode = true;
        assert!(s.check_tool_allowed("send_input").is_ok());
        assert!(s.check_tool_allowed("sftp_upload").is_ok());
        assert!(!s.needs_authorization("send_input"));
        assert!(s.check_tool_allowed("screenshot").is_err());

        // 关闭 Brave 模式时：只读工具免授权，非只读工具需要弹窗授权
        s.brave_mode = false;
        assert!(!s.needs_authorization("list_profiles"));
        assert!(!s.needs_authorization("mcp_audit_log"));
        assert!(s.needs_authorization("send_input"));
        assert!(s.needs_authorization("sftp_upload"));
    }

    #[test]
    fn redact_audit_value_masks_secrets_recursively() {
        let input = json!({
            "profile": "dev",
            "password": "secret-value",
            "nested": { "passphrase": "abc", "host": "10.0.0.1" }
        });
        let redacted = redact_audit_value(&input);
        assert_eq!(redacted["password"], "***");
        assert_eq!(redacted["nested"]["passphrase"], "***");
        assert_eq!(redacted["nested"]["host"], "10.0.0.1");
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    #[test]
    fn client_check_validates_transport_port_and_syntax() {
        assert_eq!(
            inspect_client(&http_json_snippet(7890), false, 7890),
            "HTTP 地址匹配"
        );
        assert!(inspect_client(&sse_json_snippet(1234), false, 7890).contains("不一致"));
        assert!(inspect_client("[bad", true, 7890).contains("无效"));
        assert!(inspect_client(
            &upsert_codex_toml("", "demo", 1234, McpTransport::Stdio),
            true,
            7890
        )
        .contains("不一致"));
    }
}
