//! MCP 服务配置、工具目录与本地客户端自动配置。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::config::config_dir;
use crate::control::DEFAULT_CONTROL_PORT;

fn default_port() -> u16 {
    DEFAULT_CONTROL_PORT
}

fn default_true() -> bool {
    true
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
        std::fs::write(path, format!("{body}\n"))
            .with_context(|| format!("写入 MCP 设置失败: {}", path.display()))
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
        if matches!(name, "send_input" | "input") && !self.allow_terminal_input {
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
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = if kind.is_toml() {
        upsert_codex_toml(&existing, command, port, transport)
    } else {
        let entry = client_json_entry(kind, transport, command, port);
        upsert_json_mcp_entry(&existing, entry)
            .with_context(|| format!("解析 {} 配置 JSON 失败", kind.label()))?
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建配置目录失败: {}", parent.display()))?;
    }
    std::fs::write(&path, updated)
        .with_context(|| format!("写入客户端配置失败: {}", path.display()))?;
    Ok(path)
}

/// 从对应客户端配置中移除 `sun-shell` MCP 项。
pub fn unconfigure_client(kind: McpClientKind) -> Result<PathBuf> {
    let path = kind
        .config_path()
        .context("无法定位用户目录以更新客户端配置")?;
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    if existing.trim().is_empty() {
        return Ok(path);
    }
    let updated = if kind.is_toml() {
        remove_codex_toml(&existing)
    } else {
        remove_json_mcp(&existing)
            .with_context(|| format!("解析 {} 配置 JSON 失败", kind.label()))?
    };
    std::fs::write(&path, updated)
        .with_context(|| format!("写入客户端配置失败: {}", path.display()))?;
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

fn is_sun_shell_toml_section(header: &str) -> bool {
    let h = header.trim();
    h == "[mcp_servers.sun-shell]" || h == "[mcp_servers.\"sun-shell\"]"
}

pub fn detect_codex_toml(raw: &str) -> Option<McpTransport> {
    let mut in_section = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_section = is_sun_shell_toml_section(t);
            continue;
        }
        if in_section {
            if t.starts_with("url") {
                return Some(if t.contains("/sse") {
                    McpTransport::Sse
                } else {
                    McpTransport::Http
                });
            }
            if t.starts_with("command") {
                return Some(McpTransport::Stdio);
            }
        }
    }
    if raw.lines().any(is_sun_shell_toml_section) {
        Some(McpTransport::Http)
    } else {
        None
    }
}

pub fn has_codex_toml(raw: &str) -> bool {
    detect_codex_toml(raw).is_some()
}

pub fn upsert_codex_toml(raw: &str, command: &str, port: u16, transport: McpTransport) -> String {
    let cleaned = remove_codex_toml(raw);
    let snippet = codex_toml_snippet(command, port, transport);
    let trimmed = cleaned.trim_end();
    if trimmed.is_empty() {
        snippet
    } else {
        format!("{trimmed}\n\n{snippet}")
    }
}

pub fn remove_codex_toml(raw: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if is_sun_shell_toml_section(trimmed) {
                skipping = true;
                continue;
            }
            if skipping {
                skipping = false;
            }
        }
        if !skipping {
            kept.push(line);
        }
    }
    let joined = kept.join("\n").trim_end().to_string();
    if joined.is_empty() {
        String::new()
    } else {
        format!("{joined}\n")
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
