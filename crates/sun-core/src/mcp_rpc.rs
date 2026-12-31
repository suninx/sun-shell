//! 共享的 MCP JSON-RPC 2.0 协议与工具分发引擎。
//!
//! 同时供 `sun-shell-mcp`（Stdio 传输）与 `sun-shell` 内置 HTTP/SSE 端点复用，避免重复实现。

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::control::sftp_overwrite;
use crate::mcp::{redact_audit_value, McpSettings, MCP_TOOLS};

/// MCP 后端控制抽象：由 Stdio 桥接或进程内控制通道分别实现。
pub trait McpBackend {
    fn port(&self) -> u16;
    fn control(&mut self, cmd: &str, args: Value) -> Result<Value, String>;
    fn launch_app(&mut self) -> Result<Value, String>;
}

/// 单次 `tools/call` 产生的审计记录。
#[derive(Clone, Debug)]
pub struct McpCallAudit {
    pub tool: String,
    pub args: Value,
    pub output: String,
    pub ok: bool,
    pub duration_ms: u64,
}

/// JSON-RPC 分发输出。
pub struct RpcOutcome {
    pub response: Option<Value>,
    pub audit: Option<McpCallAudit>,
    pub client_info: Option<(String, Option<String>)>,
}

pub fn all_tool_schemas() -> Vec<Value> {
    vec![
        tool(
            "app_status",
            "检查 Sun Shell 应用是否在运行、控制端口是否可用，并返回标签页/主机数量。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "app_launch",
            "启动 Sun Shell 桌面应用（自动开启本地控制端口）。应用已在运行时直接返回。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "list_profiles",
            "列出已保存的主机配置（不含密码）。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "add_profile",
            "新增或更新一条主机配置。传入 id 表示更新已有主机。",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "已有主机的 id（更新时传）" },
                    "name": { "type": "string", "description": "显示名称" },
                    "host": { "type": "string", "description": "主机 IP 或域名" },
                    "port": { "type": "integer", "description": "SSH 端口，默认 22" },
                    "username": { "type": "string", "description": "用户名" },
                    "auth": { "type": "string", "enum": ["password", "private_key"], "description": "认证方式；省略时传 key_path 默认切换为 private_key，切回密码认证需显式传 password" },
                    "password": { "type": "string", "description": "密码（勾选保存凭据时使用本机密钥加密写入配置文件）" },
                    "key_path": { "type": "string", "description": "私钥路径（私钥认证）" },
                    "passphrase": { "type": "string", "description": "私钥口令" },
                    "save_secret": { "type": "boolean", "description": "是否保存凭据（本机加密存储，AES-256-GCM）" },
                    "group": { "type": "string" },
                    "color": { "type": "string", "description": "标识色 #rrggbb" }
                },
                "required": ["host"]
            }),
        ),
        tool(
            "remove_profile",
            "删除一条已保存的主机配置（按 id / 名称 / 地址匹配）。",
            json!({
                "type": "object",
                "properties": { "profile": { "type": "string", "description": "主机 id、名称或地址" } },
                "required": ["profile"]
            }),
        ),
        tool(
            "supply_password",
            "把密码写入指定主机的进程内存供 connect 使用；若该主机勾选了保存凭据，则同时加密写入配置文件。",
            json!({
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "主机 id、名称或地址" },
                    "password": { "type": "string", "description": "密码" }
                },
                "required": ["profile", "password"]
            }),
        ),
        tool(
            "connect",
            "连接指定主机（按 id / 名称 / 地址匹配），等待连接结果。若遇到未知主机密钥会返回 host_key_prompt，需调用 host_key_reply 确认；若缺少密码（凭据不落盘）会返回 needs_password，可先调用 supply_password。",
            json!({
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "主机 id、名称或地址" },
                    "wait": { "type": "boolean", "description": "是否等待连接完成，默认 true" }
                },
                "required": ["profile"]
            }),
        ),
        tool(
            "list_tabs",
            "列出当前打开的会话标签页及其状态、SFTP 面板状态。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "get_screen",
            "读取终端当前可见屏幕的文本内容、光标位置和会话状态。",
            json!({
                "type": "object",
                "properties": {
                    "tab_id": { "type": "string", "description": "标签页 id，省略则取当前活动标签页" }
                }
            }),
        ),
        tool(
            "exec_command",
            "在已连接标签的独立 SSH 通道执行命令，返回任务 ID。",
            json!({
                "type":"object",
                "properties":{
                    "tab_id":{"type":"string"},
                    "command":{"type":"string","minLength":1},
                    "timeout_secs":{"type":"integer","minimum":1,"maximum":3600,"default":60}
                },
                "required":["command"]
            }),
        ),
        tool(
            "get_command",
            "查看本连接任务的状态、标准输出、标准错误、退出码和耗时。",
            json!({"type":"object","properties":{"job_id":{"type":"string"}},"required":["job_id"]}),
        ),
        tool(
            "wait_output",
            "等待输出包含指定文本，省略文本时等待任务结束。等待超时不会停止任务。",
            json!({
                "type":"object",
                "properties":{
                    "job_id":{"type":"string"},
                    "text":{"type":"string"},
                    "wait_secs":{"type":"integer","minimum":1,"maximum":60,"default":15}
                },
                "required":["job_id"]
            }),
        ),
        tool(
            "cancel_command",
            "请求终止 SSH 命令并关闭独立通道，远端进程可能继续运行。",
            json!({"type":"object","properties":{"job_id":{"type":"string"}},"required":["job_id"]}),
        ),
        tool(
            "send_input",
            "向终端发送键盘输入。默认在末尾追加回车执行。",
            json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "要输入的文本" },
                    "enter": { "type": "boolean", "description": "是否追加回车，默认 true" },
                    "tab_id": { "type": "string" }
                },
                "required": ["text"]
            }),
        ),
        tool(
            "set_ui",
            "调整界面状态（用于演示/截图/自动化）：切换页面视图、开关终端外观抽屉、切换终端主题、调整字号、按分组筛选主机。",
            json!({
                "type": "object",
                "properties": {
                    "view": { "type": "string", "enum": ["hosts", "sftp", "keychain", "port_forwarding", "snippets", "known_hosts", "logs", "mcp", "workspace", "terminal"] },
                    "mcp_tab": { "type": "string", "enum": ["server","overview","tools","clients","policies","timeline","audit"] },
                    "settings_open": { "type": "boolean", "description": "是否打开终端外观抽屉" },
                    "theme": { "type": "string", "description": "终端主题名，如 Sun Dark / Tokyo Night / Catppuccin Mocha / Gruvbox Dark / Solarized Light / Dracula" },
                    "font_size": { "type": "number", "description": "终端字号 9-28" },
                    "group_filter": { "type": "string", "description": "只显示该分组的主机，传空字符串清除" },
                    "editor": { "type": "string", "description": "打开新建主机抽屉传 new；传主机名/id 打开编辑；传 null 关闭" },
                    "group_open": { "type": "boolean", "description": "展开/收起编辑抽屉里的分组下拉列表" }
                }
            }),
        ),
        tool(
            "close_tab",
            "关闭指定标签页（断开连接）。",
            json!({
                "type": "object",
                "properties": { "tab_id": { "type": "string" } }
            }),
        ),
        tool(
            "host_key_reply",
            "回答待确认的主机密钥：accept=true 接受并写入 known_hosts，false 拒绝并取消连接。",
            json!({
                "type": "object",
                "properties": {
                    "accept": { "type": "boolean" },
                    "tab_id": { "type": "string", "description": "可选，限定要回答的标签页" }
                },
                "required": ["accept"]
            }),
        ),
        tool(
            "open_sftp",
            "打开 SFTP 面板（默认显示右侧主机选择；传入 profile 或 tab_id 时直接连接对应主机的 SFTP）。",
            json!({
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "可选，主机 id、名称或地址" },
                    "tab_id": { "type": "string", "description": "可选，已有终端标签页 id" }
                }
            }),
        ),
        tool(
            "sftp_connect",
            "在 SFTP 面板中连接指定主机的独立 SFTP 会话（按 profile 或已有 tab_id 匹配）。",
            json!({
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "主机 id、名称或地址" },
                    "tab_id": { "type": "string", "description": "可选，改为复用该终端标签页对应的主机配置" }
                }
            }),
        ),
        tool(
            "sftp_disconnect",
            "断开当前 SFTP 会话并返回主机选择视图。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "close_sftp",
            "离开 SFTP 面板返回原视图。",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "sftp_list",
            "列出远端目录内容（等待列表返回）。不传 path 时列出当前目录（首次为远端家目录）。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "tab_id": { "type": "string", "description": "要求当前 SFTP 会话与该终端的主机和账号一致" },
                    "sftp_id": { "type": "string", "description": "限定 sftp_connect 返回的会话，切换连接后拒绝操作" }
                }
            }),
        ),
        tool(
            "sftp_upload",
            "上传本地文件到远端目录（等待传输完成并返回最新目录列表）。",
            json!({
                "type": "object",
                "properties": {
                    "overwrite": { "type": "boolean", "description": "允许传输成功后替换同名文件，默认 true" },
                    "local": { "type": "string", "description": "本地文件路径" },
                    "remote_dir": { "type": "string", "description": "远端目录，省略则为当前目录" },
                    "tab_id": { "type": "string", "description": "要求当前 SFTP 会话与该终端的主机和账号一致" },
                    "sftp_id": { "type": "string", "description": "限定 sftp_connect 返回的会话，切换连接后拒绝操作" }
                },
                "required": ["local"]
            }),
        ),
        tool(
            "sftp_download",
            "下载远端文件到本地（等待传输完成）。",
            json!({
                "type": "object",
                "properties": {
                    "remote": { "type": "string", "description": "远端文件路径" },
                    "overwrite": { "type": "boolean", "description": "允许传输成功后替换同名文件，默认 true" },
                    "local": { "type": "string", "description": "本地保存路径" },
                    "tab_id": { "type": "string", "description": "要求当前 SFTP 会话与该终端的主机和账号一致" },
                    "sftp_id": { "type": "string", "description": "限定 sftp_connect 返回的会话，切换连接后拒绝操作" }
                },
                "required": ["remote", "local"]
            }),
        ),
        tool(
            "sftp_mkdir",
            "在远端创建目录。",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "parent": { "type": "string", "description": "父目录，省略则为当前目录" },
                    "tab_id": { "type": "string", "description": "要求当前 SFTP 会话与该终端的主机和账号一致" },
                    "sftp_id": { "type": "string", "description": "限定 sftp_connect 返回的会话，切换连接后拒绝操作" }
                },
                "required": ["name"]
            }),
        ),
        tool(
            "sftp_delete",
            "删除远端文件或空目录。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "is_dir": { "type": "boolean" },
                    "tab_id": { "type": "string", "description": "要求当前 SFTP 会话与该终端的主机和账号一致" },
                    "sftp_id": { "type": "string", "description": "限定 sftp_connect 返回的会话，切换连接后拒绝操作" }
                },
                "required": ["path"]
            }),
        ),
        tool(
            "screenshot",
            "截取 Sun Shell 应用窗口并保存为 PNG 图片（应用内渲染截图，不依赖系统截屏权限）。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "保存路径，省略则保存到临时目录" }
                }
            }),
        ),
        tool(
            "mcp_audit_log",
            "只读查询本次应用启动后的 MCP 连接状态（活跃连接与已断开连接）及工具调用审计日志（含入参、出参、耗时）。只读接口，不可修改或清空。",
            json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "description": "返回审计日志条数上限，默认 50，最大 200" },
                    "tool": { "type": "string", "description": "可选，按工具名称筛选" },
                    "status": { "type": "string", "enum": ["all", "ok", "error"], "description": "可选，按执行状态筛选，默认 all" },
                    "conn_id": { "type": "integer", "description": "可选，仅查看指定连接 ID 的审计日志" }
                }
            }),
        ),
    ]
}

fn tool(name: &str, description: &str, mut input_schema: Value) -> Value {
    input_schema["properties"]["task_id"] =
        json!({"type":"string","description":"同一连接内用于时间线分组的任务名","maxLength":128});
    input_schema["properties"]["reason"] =
        json!({"type":"string","description":"客户端提供的本步操作说明","maxLength":512});
    json!({ "name": name, "description": description, "inputSchema": input_schema })
}

/// 分发一条 MCP JSON-RPC 消息。
pub fn handle_rpc(msg: &Value, backend: &mut dyn McpBackend) -> RpcOutcome {
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = msg.get("id").cloned();

    match method {
        "initialize" => {
            let client_name = msg
                .pointer("/params/clientInfo/name")
                .and_then(|v| v.as_str())
                .unwrap_or("MCP 客户端")
                .to_string();
            let client_version = msg
                .pointer("/params/clientInfo/version")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let version = msg
                .pointer("/params/protocolVersion")
                .cloned()
                .unwrap_or_else(|| json!("2024-11-05"));
            let response = id.map(|id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "sun-shell", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": "Sun Shell 桌面 SSH 客户端的自动化接口。支持 list_profiles / connect / send_input / get_screen / sftp_* / screenshot / mcp_audit_log。"
                    }
                })
            });
            RpcOutcome {
                response,
                audit: None,
                client_info: Some((client_name, client_version)),
            }
        }
        "notifications/initialized" | "notifications/cancelled" => RpcOutcome {
            response: None,
            audit: None,
            client_info: None,
        },
        "ping" => RpcOutcome {
            response: id.map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            audit: None,
            client_info: None,
        },
        "tools/list" => {
            let settings = McpSettings::load();
            let active_tools: Vec<Value> = all_tool_schemas()
                .into_iter()
                .filter(|t| {
                    t.get("name")
                        .and_then(|v| v.as_str())
                        .is_some_and(|n| settings.is_tool_enabled(n))
                })
                .collect();
            RpcOutcome {
                response: id.map(|id| {
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "tools": active_tools }
                    })
                }),
                audit: None,
                client_info: None,
            }
        }
        "tools/call" => {
            let name = msg
                .pointer("/params/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let args = msg
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let (res, duration_ms) = invoke_tool(&name, &args, backend);
            let ok = res.is_ok();
            let text = match res {
                Ok(t) => t,
                Err(e) => e,
            };
            let audit = McpCallAudit {
                output: crate::mcp::audit_output(&name, &text, ok),
                tool: name,
                args,
                ok,
                duration_ms,
            };
            let response = id.map(|id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": !ok
                    }
                })
            });
            RpcOutcome {
                response,
                audit: Some(audit),
                client_info: None,
            }
        }
        "resources/list" => RpcOutcome {
            response: id
                .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": { "resources": [] } })),
            audit: None,
            client_info: None,
        },
        "prompts/list" => RpcOutcome {
            response: id
                .map(|id| json!({ "jsonrpc": "2.0", "id": id, "result": { "prompts": [] } })),
            audit: None,
            client_info: None,
        },
        _ => RpcOutcome {
            response: id.map(|id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("Method not found: {method}") }
                })
            }),
            audit: None,
            client_info: None,
        },
    }
}

/// 直接调用单个工具（含停用校验、Brave 授权检查与耗时统计）。
pub fn invoke_tool(
    name: &str,
    args: &Value,
    backend: &mut dyn McpBackend,
) -> (Result<String, String>, u64) {
    let started = Instant::now();
    let settings = McpSettings::load();
    let res = settings.check_tool_allowed(name).and_then(|_| {
        for (key, limit) in [("task_id", 128), ("reason", 512)] {
            if let Some(val) = args.get(key) {
                if val.as_str().is_none_or(|s| s.chars().count() > limit) {
                    return Err(format!("{key} 必须是最多 {limit} 字符的文本"));
                }
            }
        }
        if settings.needs_authorization(name) {
            // 在用户确认之前固定会话，等待期间切换主机不能改变操作目标。
            let mut args = args.clone();
            if matches!(name, "send_input" | "close_tab" | "exec_command")
                && args["tab_id"].as_str().is_none()
            {
                if !args.is_object() {
                    return Err("工具参数必须是对象".into());
                }
                let snapshot = state(backend)?;
                args["tab_id"] = find_tab(&snapshot, None).ok_or("没有活动标签页")?["id"].clone();
            }
            if matches!(
                name,
                "sftp_list" | "sftp_upload" | "sftp_download" | "sftp_delete" | "sftp_mkdir"
            ) {
                let target = BoundSftp::new(&args, backend)?;
                args["sftp_id"] = json!(target.id);
            }
            let desc = MCP_TOOLS
                .iter()
                .find(|t| t.name == name)
                .map(|t| t.description)
                .unwrap_or("");
            backend
                .control(
                    "_mcp_authorize",
                    json!({
                        "tool": name,
                        "description": desc,
                        "args": redact_audit_value(&args),
                    }),
                )
                .and_then(|_| run_tool(name, &args, backend))
        } else {
            run_tool(name, args, backend)
        }
    });
    let duration_ms = started.elapsed().as_millis() as u64;
    (res, duration_ms)
}

fn pretty(v: Value) -> String {
    serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string())
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("缺少参数 {key}"))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

fn state(backend: &mut dyn McpBackend) -> Result<Value, String> {
    backend.control("state", json!({}))
}

fn find_tab<'a>(state: &'a Value, tab_id: Option<&str>) -> Option<&'a Value> {
    let tabs = state.get("tabs")?.as_array()?;
    if let Some(id) = tab_id {
        return tabs.iter().find(|t| t["id"].as_str() == Some(id));
    }
    if let Some(active) = state.get("active_tab").and_then(|v| v.as_str()) {
        if let Some(t) = tabs.iter().find(|t| t["id"].as_str() == Some(active)) {
            return Some(t);
        }
    }
    tabs.first()
}

fn run_tool(name: &str, args: &Value, backend: &mut dyn McpBackend) -> Result<String, String> {
    match name {
        "app_status" => match state(backend) {
            Ok(s) => Ok(pretty(json!({
                "running": true,
                "port": backend.port(),
                "profiles": s["profiles"].as_array().map(|a| a.len()).unwrap_or(0),
                "tabs": s["tabs"].as_array().map(|a| a.len()).unwrap_or(0),
                "active_tab": s["active_tab"],
            }))),
            Err(e) if !crate::control::listener_unavailable(&e) => Err(e),
            Err(e) => Ok(pretty(json!({
                "running": false,
                "port": backend.port(),
                "error": e,
                "hint": "调用 app_launch 启动应用或在界面 MCP 设置中启用服务器",
            }))),
        },
        "app_launch" => Ok(pretty(backend.launch_app()?)),
        "list_profiles" => {
            let s = state(backend)?;
            if let Some(error) = s["profiles_error"].as_str() {
                return Err(error.to_owned());
            }
            Ok(pretty(json!({ "profiles": s["profiles"] })))
        }
        "add_profile" => Ok(pretty(backend.control("add_profile", args.clone())?)),
        "remove_profile" => {
            let profile = str_arg(args, "profile")?;
            Ok(pretty(backend.control(
                "remove_profile",
                json!({ "profile": profile }),
            )?))
        }
        "supply_password" => {
            let profile = str_arg(args, "profile")?;
            let password = str_arg(args, "password")?;
            Ok(pretty(backend.control(
                "supply_password",
                json!({ "profile": profile, "password": password }),
            )?))
        }
        "connect" => tool_connect(args, backend),
        "list_tabs" => {
            let s = state(backend)?;
            Ok(pretty(json!({
                "active_tab": s["active_tab"],
                "host_key_prompt": s["host_key_prompt"],
                "tabs": s["tabs"],
            })))
        }
        "get_screen" => {
            let mut a = json!({});
            if let Some(t) = opt_str(args, "tab_id") {
                a["tab_id"] = json!(t);
            }
            Ok(pretty(backend.control("screen", a)?))
        }
        "send_input" => {
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let enter = args.get("enter").and_then(|v| v.as_bool()).unwrap_or(true);
            let mut a = json!({ "text": text, "enter": enter });
            if let Some(t) = opt_str(args, "tab_id") {
                a["tab_id"] = json!(t);
            }
            Ok(pretty(backend.control("input", a)?))
        }
        "exec_command" | "get_command" | "cancel_command" | "wait_output" => {
            Ok(pretty(backend.control(name, args.clone())?))
        }
        "set_ui" => Ok(pretty(backend.control("set_ui", args.clone())?)),
        "close_tab" => {
            let mut a = json!({});
            if let Some(t) = opt_str(args, "tab_id") {
                a["tab_id"] = json!(t);
            }
            Ok(pretty(backend.control("close_tab", a)?))
        }
        "host_key_reply" => {
            let accept = args
                .get("accept")
                .and_then(|v| v.as_bool())
                .ok_or_else(|| "缺少 accept 参数（必须为布尔值）".to_string())?;
            let mut reply_args = json!({ "accept": accept });
            if let Some(tab_id) = opt_str(args, "tab_id") {
                reply_args["tab_id"] = json!(tab_id);
            }
            Ok(pretty(backend.control("host_key_reply", reply_args)?))
        }
        "open_sftp" => {
            let mut a = json!({ "open": true });
            if let Some(p) = opt_str(args, "profile") {
                a["profile"] = json!(p);
            }
            if let Some(t) = opt_str(args, "tab_id") {
                a["tab_id"] = json!(t);
            }
            Ok(pretty(backend.control("sftp_toggle", a)?))
        }
        "sftp_connect" => tool_sftp_connect(args, backend),
        "sftp_disconnect" => Ok(pretty(backend.control("sftp_disconnect", json!({}))?)),
        "close_sftp" => Ok(pretty(
            backend.control("sftp_toggle", json!({ "open": false }))?,
        )),
        "sftp_list" => tool_sftp_list(args, &mut BoundSftp::new(args, backend)?),
        "sftp_upload" => tool_sftp_upload(args, &mut BoundSftp::new(args, backend)?),
        "sftp_download" => tool_sftp_download(args, &mut BoundSftp::new(args, backend)?),
        "sftp_mkdir" => tool_sftp_mkdir(args, &mut BoundSftp::new(args, backend)?),
        "sftp_delete" => tool_sftp_delete(args, &mut BoundSftp::new(args, backend)?),
        "screenshot" => tool_screenshot(args, backend),
        "mcp_audit_log" => Ok(pretty(backend.control("mcp_audit_log", args.clone())?)),
        other => Err(format!("未知工具: {other}")),
    }
}

fn tool_connect(args: &Value, backend: &mut dyn McpBackend) -> Result<String, String> {
    let profile = str_arg(args, "profile")?;
    let wait = args.get("wait").and_then(|v| v.as_bool()).unwrap_or(true);
    let res = backend.control("connect", json!({ "profile": profile }))?;
    if res["needs_password"].as_bool() == Some(true) {
        return Ok(pretty(json!({
            "status": "needs_password",
            "profile": profile,
            "hint": "该主机没有可用的密码（未保存凭据，或保存的密文无法用本机密钥解密）。可先调用 supply_password 提供密码再 connect；或在应用弹窗中输入。",
        })));
    }
    let tab_id = res["tab_id"].as_str().unwrap_or("").to_string();
    if !wait {
        return Ok(pretty(json!({ "tab_id": tab_id, "status": "connecting" })));
    }

    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let s = state(backend)?;
        if let Some(prompt) = s.get("host_key_prompt").filter(|v| v.is_object()) {
            let prompt_matches_tab = prompt
                .get("tab_id")
                .and_then(|v| v.as_str())
                .map(|id| id == tab_id)
                .unwrap_or_else(|| {
                    find_tab(&s, Some(&tab_id))
                        .and_then(|t| t["status"].as_str())
                        .is_some_and(|st| st == "connecting")
                });
            if prompt_matches_tab {
                let mismatch = prompt["mismatch"].as_bool() == Some(true);
                let hint = if mismatch {
                    "主机密钥与 known_hosts 记录不一致，连接已被拒绝。请先核对指纹并在 known_hosts 中处理旧记录，可调用 host_key_reply(accept=false) 关闭提示。"
                } else {
                    "调用 host_key_reply(accept=true) 接受并保存指纹；accept=false 拒绝并取消连接。"
                };
                return Ok(pretty(json!({
                    "tab_id": tab_id,
                    "status": "host_key_prompt",
                    "prompt": prompt,
                    "hint": hint,
                })));
            }
        }
        if let Some(tab) = find_tab(&s, Some(&tab_id)) {
            let st = tab["status"].as_str().unwrap_or("");
            if matches!(st, "connected" | "failed" | "closed") {
                return Ok(pretty(json!({
                    "tab_id": tab_id,
                    "status": st,
                    "detail": tab["status_detail"],
                    "target": tab["target"],
                })));
            }
        }
        if Instant::now() > deadline {
            return Ok(pretty(json!({ "tab_id": tab_id, "status": "timeout" })));
        }
    }
}

fn tool_sftp_connect(args: &Value, backend: &mut dyn McpBackend) -> Result<String, String> {
    let res = backend.control("sftp_connect", args.clone())?;
    if res["needs_password"].as_bool() == Some(true) {
        return Ok(pretty(json!({
            "status": "needs_password",
            "hint": "该主机没有可用的密码，可先调用 supply_password 提供密码再 sftp_connect；或在应用弹窗中输入。",
        })));
    }
    let sftp_id = str_arg(&res, "sftp_id")?.to_string();
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let s = state(backend)?;
        let sftp = &s["sftp"];
        check_sftp_id(sftp, &sftp_id)?;
        if let Some(prompt) = s.get("host_key_prompt").filter(|v| v.is_object()) {
            if prompt.get("tab_id").and_then(|v| v.as_str()) == Some(sftp_id.as_str()) {
                let mismatch = prompt["mismatch"].as_bool() == Some(true);
                let hint = if mismatch {
                    "主机密钥与 known_hosts 记录不一致，连接已被拒绝。请先核对指纹并在 known_hosts 中处理旧记录，可调用 host_key_reply(accept=false) 关闭提示。"
                } else {
                    "调用 host_key_reply(accept=true) 接受并保存指纹；accept=false 拒绝并取消连接。"
                };
                return Ok(pretty(json!({
                    "sftp_id": sftp_id,
                    "status": "host_key_prompt",
                    "prompt": prompt,
                    "hint": hint,
                })));
            }
        }
        let st = sftp["status_state"].as_str().unwrap_or("");
        let listed = sftp["list_seq"].as_u64().unwrap_or(0) > 0;
        if !listed && !matches!(st, "failed" | "closed") {
            if let Some(err) = sftp["error"].as_str() {
                return Err(format!("SFTP 初始化失败: {err}"));
            }
        }
        if matches!(st, "failed" | "closed") || (st == "connected" && listed) {
            return Ok(pretty(json!({
                "sftp_id": sftp_id,
                "status": st,
                "detail": sftp["status_detail"],
                "target": sftp["target"],
                "cwd": sftp["cwd"],
            })));
        }
        if Instant::now() > deadline {
            return Ok(pretty(json!({ "sftp_id": sftp_id, "status": "timeout" })));
        }
    }
}

pub fn listing_is_complete(seq: u64, baseline_seq: u64, loading: bool, path_ok: bool) -> bool {
    seq > baseline_seq && !loading && path_ok
}

pub fn operation_is_complete(
    seq: u64,
    baseline_seq: u64,
    progress_idle: bool,
    status: &str,
    expected_status: &str,
) -> bool {
    seq > baseline_seq && progress_idle && status == expected_status
}

fn check_sftp_id(sftp: &Value, expected: &str) -> Result<(), String> {
    if sftp["id"].as_str() != Some(expected) {
        return Err("SFTP 会话已切换或断开，已停止操作".into());
    }
    Ok(())
}

/// 同一次调用的操作、轮询和目录刷新必须使用同一个 SFTP 会话。
struct BoundSftp<'a> {
    backend: &'a mut dyn McpBackend,
    id: String,
    tab_id: Option<String>,
}

impl<'a> BoundSftp<'a> {
    fn new(args: &Value, backend: &'a mut dyn McpBackend) -> Result<Self, String> {
        if !args.is_object() {
            return Err("SFTP 工具参数必须是 JSON 对象".into());
        }
        let s = state(backend)?;
        let sftp = &s["sftp"];
        let id = sftp["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("SFTP 尚未连接，请先调用 sftp_connect")?;
        if args.get("sftp_id").is_some() {
            check_sftp_id(sftp, str_arg(args, "sftp_id")?)?;
        }
        let tab_id = if args.get("tab_id").is_some() {
            let tid = str_arg(args, "tab_id")?;
            let tab = find_tab(&s, Some(tid)).ok_or_else(|| format!("找不到标签页 {tid}"))?;
            if tab["profile_id"] != sftp["profile_id"] || tab["target"] != sftp["target"] {
                return Err("SFTP 主机与指定标签页不匹配，请先调用 sftp_connect".into());
            }
            Some(tid.to_string())
        } else {
            None
        };
        Ok(Self {
            backend,
            id: id.to_owned(),
            tab_id,
        })
    }

    fn state(&mut self) -> Result<Value, String> {
        let s = state(self.backend)?;
        let sftp = &s["sftp"];
        check_sftp_id(sftp, &self.id)?;
        if matches!(sftp["status_state"].as_str(), Some("failed" | "closed")) {
            let reason = sftp["status_detail"].as_str().unwrap_or("连接已关闭");
            return Err(format!("SFTP 会话已断开，已停止等待: {reason}"));
        }
        Ok(s)
    }

    fn control(&mut self, cmd: &str, mut args: Value) -> Result<Value, String> {
        args["sftp_id"] = json!(self.id);
        if let Some(tid) = &self.tab_id {
            args["tab_id"] = json!(tid);
        }
        self.backend.control(cmd, args)
    }
}

fn wait_sftp_listing(
    target_path: Option<&str>,
    baseline_seq: u64,
    timeout: Duration,
    backend: &mut BoundSftp<'_>,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        std::thread::sleep(Duration::from_millis(120));
        let s = backend.state()?;
        let sftp = &s["sftp"];
        if let Some(err) = sftp["error"].as_str() {
            return Ok(json!({ "ok": false, "error": err, "cwd": sftp["cwd"] }));
        }
        let loading = sftp["loading"].as_bool().unwrap_or(false);
        let seq = sftp["list_seq"].as_u64().unwrap_or(0);
        let cwd = sftp["cwd"].as_str().unwrap_or("");
        let path_ok = target_path.is_none_or(|p| cwd == p);
        if listing_is_complete(seq, baseline_seq, loading, path_ok) {
            return Ok(json!({
                "ok": true,
                "cwd": cwd,
                "entries": sftp["entries"],
                "status": sftp["status"],
            }));
        }
        if Instant::now() > deadline {
            return Err(format!("等待目录列表超时（cwd={cwd}）"));
        }
    }
}

fn ensure_sftp_cwd(backend: &mut BoundSftp<'_>) -> Result<String, String> {
    let s = backend.state()?;
    let sftp = &s["sftp"];
    if sftp["connected"].as_bool() != Some(true) {
        return Err("SFTP 尚未连接，请先在 SFTP 面板选择主机或调用 sftp_connect".into());
    }
    let cwd = sftp["cwd"].as_str().unwrap_or("/").to_string();
    let list_seq = sftp["list_seq"].as_u64().unwrap_or(0);
    let loading = sftp["loading"].as_bool().unwrap_or(false);
    if list_seq == 0 || loading {
        if !loading {
            backend.control("sftp_home", json!({}))?;
        }
        let listing = wait_sftp_listing(None, list_seq, Duration::from_secs(8), backend)?;
        if listing["ok"] != json!(true) {
            return Err(format!(
                "SFTP 初始化失败: {}",
                listing["error"].as_str().unwrap_or("未知错误")
            ));
        }
        return Ok(listing["cwd"].as_str().unwrap_or("/").to_string());
    }
    Ok(cwd)
}

fn sftp_list_baseline(backend: &mut BoundSftp<'_>) -> Result<u64, String> {
    let s = backend.state()?;
    s["sftp"]["list_seq"]
        .as_u64()
        .ok_or_else(|| "无法读取 SFTP 目录序号".to_string())
}

fn request_sftp_listing(
    path: &str,
    timeout: Duration,
    backend: &mut BoundSftp<'_>,
) -> Result<Value, String> {
    let baseline = sftp_list_baseline(backend)?;
    backend.control("sftp_list", json!({ "path": path }))?;
    wait_sftp_listing(Some(path), baseline, timeout, backend)
}

fn tool_sftp_list(args: &Value, backend: &mut BoundSftp<'_>) -> Result<String, String> {
    let cwd = ensure_sftp_cwd(backend)?;
    let path = opt_str(args, "path").unwrap_or(cwd);
    let baseline = sftp_list_baseline(backend)?;
    backend.control("sftp_list", json!({ "path": path }))?;
    let res = wait_sftp_listing(
        Some(path.as_str()),
        baseline,
        Duration::from_secs(10),
        backend,
    )?;
    Ok(pretty(res))
}

fn wait_sftp_idle(timeout: Duration, backend: &mut BoundSftp<'_>) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let s = backend.state()?;
        let sftp = &s["sftp"];
        let loading = sftp["loading"].as_bool().unwrap_or(false);
        let op_pending = sftp["operation_pending"].as_bool().unwrap_or(false);
        if !loading && !op_pending {
            return Ok(sftp.clone());
        }
        if Instant::now() > deadline {
            return Err("等待 SFTP 当前请求完成超时".into());
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

fn wait_sftp_post_op_listing(
    target_dir: &str,
    list_baseline: u64,
    timeout: Duration,
    backend: &mut BoundSftp<'_>,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    let sftp = wait_sftp_idle(timeout, backend)?;
    let seq = sftp["list_seq"].as_u64().unwrap_or(0);
    let cwd = sftp["cwd"].as_str().unwrap_or("");
    if cwd == target_dir {
        if let Some(err) = sftp["error"].as_str() {
            return Err(err.to_owned());
        }
    }
    if listing_is_complete(seq, list_baseline, false, cwd == target_dir) {
        return Ok(json!({
            "ok": true,
            "cwd": cwd,
            "entries": sftp["entries"],
        }));
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("等待 SFTP 目录刷新超时".into());
    }
    request_sftp_listing(target_dir, remaining, backend)
}

/// 文件操作已经结束，刷新失败不能掩盖操作结果或返回另一个目录的内容。
fn refreshed_entries(
    outcome: &Value,
    dir: &str,
    baseline: u64,
    timeout: Duration,
    backend: &mut BoundSftp<'_>,
) -> (Value, Option<String>) {
    if outcome["ok"] != true {
        return (Value::Null, None);
    }
    match wait_sftp_post_op_listing(dir, baseline, timeout, backend) {
        Ok(mut res) => (res["entries"].take(), opt_str(&res, "error")),
        Err(e) => (Value::Null, Some(e)),
    }
}

fn sftp_baseline(backend: &mut BoundSftp<'_>) -> Result<u64, String> {
    let s = backend.state()?;
    s["sftp"]["seq"]
        .as_u64()
        .ok_or_else(|| "无法读取 SFTP 操作序号".to_string())
}

fn wait_sftp_status_change(
    baseline_seq: u64,
    expected_status: &str,
    timeout: Duration,
    backend: &mut BoundSftp<'_>,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    let mut saw_progress = false;
    loop {
        std::thread::sleep(Duration::from_millis(80));
        let s = backend.state()?;
        let sftp = &s["sftp"];
        if let Some(err) = sftp["op_error"].as_str() {
            return Ok(json!({ "ok": false, "error": err }));
        }
        let progress_idle = sftp["progress"].is_null();
        if !progress_idle {
            saw_progress = true;
        }
        let seq = sftp["seq"].as_u64().unwrap_or(0);
        let status = sftp["status"].as_str().unwrap_or("");
        if operation_is_complete(seq, baseline_seq, progress_idle, status, expected_status) {
            return Ok(json!({ "ok": true, "status": status, "saw_progress": saw_progress }));
        }
        if Instant::now() > deadline {
            return Err(format!("等待 SFTP 操作完成超时（当前状态: {status:?}）"));
        }
    }
}

fn tool_sftp_upload(args: &Value, backend: &mut BoundSftp<'_>) -> Result<String, String> {
    let local = str_arg(args, "local")?;
    let overwrite = sftp_overwrite(args)?;
    let cwd = ensure_sftp_cwd(backend)?;
    let remote_dir = opt_str(args, "remote_dir").unwrap_or(cwd);
    let baseline = sftp_baseline(backend)?;
    let list_baseline = sftp_list_baseline(backend)?;
    let local_name = std::path::Path::new(local)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| "无效的本地文件路径".to_string())?;
    backend.control(
        "sftp_upload",
        json!({ "local": local, "remote_dir": remote_dir, "overwrite": overwrite }),
    )?;
    let outcome = wait_sftp_status_change(
        baseline,
        &format!("已上传 {local_name}"),
        Duration::from_secs(600),
        backend,
    )?;
    let (listing, refresh_error) = refreshed_entries(
        &outcome,
        &remote_dir,
        list_baseline,
        Duration::from_secs(8),
        backend,
    );
    Ok(pretty(
        json!({ "result": outcome, "remote_dir": remote_dir, "entries": listing, "refresh_error": refresh_error }),
    ))
}

fn tool_sftp_download(args: &Value, backend: &mut BoundSftp<'_>) -> Result<String, String> {
    let remote = str_arg(args, "remote")?;
    let local = str_arg(args, "local")?;
    let overwrite = sftp_overwrite(args)?;
    let _ = ensure_sftp_cwd(backend)?;
    let baseline = sftp_baseline(backend)?;
    let remote_name = remote.rsplit('/').next().unwrap_or(remote);
    backend.control(
        "sftp_download",
        json!({ "remote": remote, "local": local, "overwrite": overwrite }),
    )?;
    let outcome = wait_sftp_status_change(
        baseline,
        &format!("已下载 {remote_name}"),
        Duration::from_secs(600),
        backend,
    )?;
    Ok(pretty(
        json!({ "result": outcome, "remote": remote, "local": local }),
    ))
}

fn tool_sftp_mkdir(args: &Value, backend: &mut BoundSftp<'_>) -> Result<String, String> {
    let name = str_arg(args, "name")?;
    let cwd = ensure_sftp_cwd(backend)?;
    let parent = opt_str(args, "parent").unwrap_or(cwd);
    let baseline = sftp_baseline(backend)?;
    let list_baseline = sftp_list_baseline(backend)?;
    backend.control("sftp_mkdir", json!({ "name": name, "parent": parent }))?;
    let expected_status = format!("已创建 {}", name.rsplit('/').next().unwrap_or(name));
    let outcome =
        wait_sftp_status_change(baseline, &expected_status, Duration::from_secs(15), backend)?;
    let (entries, refresh_error) = refreshed_entries(
        &outcome,
        &parent,
        list_baseline,
        Duration::from_secs(5),
        backend,
    );
    Ok(pretty(
        json!({ "result": outcome, "cwd": parent, "entries": entries, "refresh_error": refresh_error }),
    ))
}

fn tool_sftp_delete(args: &Value, backend: &mut BoundSftp<'_>) -> Result<String, String> {
    let path = str_arg(args, "path")?;
    let is_dir = args
        .get("is_dir")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cwd = ensure_sftp_cwd(backend)?;
    let baseline = sftp_baseline(backend)?;
    let list_baseline = sftp_list_baseline(backend)?;
    backend.control("sftp_delete", json!({ "path": path, "is_dir": is_dir }))?;
    let basename = path.rsplit('/').next().unwrap_or(path);
    let expected_status = format!("已删除 {basename}");
    let outcome =
        wait_sftp_status_change(baseline, &expected_status, Duration::from_secs(15), backend)?;
    // 与 SftpPanel 删除当前目录后返回上一级的行为保持一致。
    let listing_cwd = if outcome["ok"] == true && path == cwd {
        crate::sftp::parent_remote(&cwd)
    } else {
        cwd
    };
    let (entries, refresh_error) = refreshed_entries(
        &outcome,
        &listing_cwd,
        list_baseline,
        Duration::from_secs(5),
        backend,
    );
    Ok(pretty(
        json!({ "result": outcome, "cwd": listing_cwd, "entries": entries, "refresh_error": refresh_error }),
    ))
}

fn tool_screenshot(args: &Value, backend: &mut dyn McpBackend) -> Result<String, String> {
    let path = match opt_str(args, "path") {
        Some(p) => p,
        None => {
            let millis = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            std::env::temp_dir()
                .join(format!("sun-shell-{millis}.png"))
                .to_string_lossy()
                .to_string()
        }
    };
    let res = backend.control("screenshot", json!({ "path": path }))?;
    Ok(pretty(res))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_match_permissions_and_expose_task_fields() {
        let schemas = all_tool_schemas();
        assert_eq!(schemas.len(), MCP_TOOLS.len());
        for tool in MCP_TOOLS {
            let matching: Vec<_> = schemas.iter().filter(|s| s["name"] == tool.name).collect();
            assert_eq!(matching.len(), 1, "{}", tool.name);
            for key in ["task_id", "reason"] {
                assert_eq!(
                    matching[0]["inputSchema"]["properties"][key]["type"],
                    "string"
                );
            }
        }
    }

    struct MockSftp {
        state: Value,
        requests: Vec<(String, Value)>,
    }

    impl MockSftp {
        fn new() -> Self {
            Self {
                state: json!({
                    "tabs": [
                        {"id": "a", "profile_id": "1", "target": "dev@a"},
                        {"id": "b", "profile_id": "2", "target": "dev@b"}
                    ],
                    "sftp": {"id": "sess", "profile_id": "1", "target": "dev@a",
                        "status_state": "connected", "connected": true,
                        "list_seq": 1, "seq": 0, "cwd": "/home"}
                }),
                requests: Vec::new(),
            }
        }
    }

    impl McpBackend for MockSftp {
        fn port(&self) -> u16 {
            0
        }
        fn launch_app(&mut self) -> Result<Value, String> {
            unreachable!()
        }
        fn control(&mut self, cmd: &str, args: Value) -> Result<Value, String> {
            match cmd {
                "state" => Ok(self.state.clone()),
                "sftp_connect" => Ok(json!({"sftp_id":"sess"})),
                _ => {
                    self.requests.push((cmd.to_owned(), args));
                    Err("mock dispatched".to_owned())
                }
            }
        }
    }

    #[test]
    fn file_operations_reject_mismatches_and_forward_both_ids() {
        for name in [
            "sftp_upload",
            "sftp_download",
            "sftp_delete",
            "sftp_list",
            "sftp_mkdir",
        ] {
            let mut backend = MockSftp::new();
            let mut args =
                json!({"tab_id":"b","name":"demo","local":"demo","remote":"/demo","path":"/demo"});
            assert!(run_tool(name, &args, &mut backend).is_err());
            assert!(backend.requests.is_empty());
            args["tab_id"] = json!("a");
            args["sftp_id"] = json!("previous");
            assert!(run_tool(name, &args, &mut backend).is_err());
            assert!(backend.requests.is_empty());
            args.as_object_mut().unwrap().remove("sftp_id");
            assert_eq!(
                run_tool(name, &args, &mut backend).unwrap_err(),
                "mock dispatched"
            );
            let (cmd, sent) = &backend.requests[0];
            assert_eq!(cmd, name);
            assert_eq!(sent["tab_id"], "a");
            assert_eq!(sent["sftp_id"], "sess");
        }
    }

    #[test]
    fn transfers_distinguish_omitted_false_and_invalid_overwrite() {
        for name in ["sftp_upload", "sftp_download"] {
            let mut backend = MockSftp::new();
            let mut args = json!({"local":"demo","remote":"/demo","overwrite":"false"});
            assert!(run_tool(name, &args, &mut backend)
                .unwrap_err()
                .contains("overwrite"));
            assert!(backend.requests.is_empty());
            args["overwrite"] = json!(false);
            assert_eq!(
                run_tool(name, &args, &mut backend).unwrap_err(),
                "mock dispatched"
            );
            assert_eq!(backend.requests[0].1["overwrite"], false);
            args.as_object_mut().unwrap().remove("overwrite");
            assert_eq!(
                run_tool(name, &args, &mut backend).unwrap_err(),
                "mock dispatched"
            );
            assert_eq!(backend.requests[1].1["overwrite"], true);
        }
    }

    #[test]
    fn post_operation_refresh_never_returns_stale_entries() {
        let mut backend = MockSftp::new();
        let outcome = json!({"ok":true});
        backend.state["sftp"]["entries"] = json!(["stale"]);
        backend.state["sftp"]["error"] = json!("read failed");
        let mut session = BoundSftp::new(&json!({}), &mut backend).unwrap();
        let (entries, error) =
            refreshed_entries(&outcome, "/home", 1, Duration::ZERO, &mut session);
        assert!(entries.is_null());
        assert_eq!(error.as_deref(), Some("read failed"));
        session.id = "previous".into();
        let (entries, error) =
            refreshed_entries(&outcome, "/home", 1, Duration::ZERO, &mut session);
        assert!(entries.is_null());
        assert!(error.unwrap().contains("切换"));
        assert!(backend.requests.is_empty());
    }

    #[test]
    fn waiting_stops_if_session_changes_or_init_fails() {
        let mut backend = MockSftp::new();
        let args = json!({"profile":"db"});
        backend.state["sftp"]["id"] = json!("other");
        assert!(tool_sftp_connect(&args, &mut backend)
            .unwrap_err()
            .contains("切换"));
        backend.state["sftp"]["id"] = json!("sess");
        backend.state["sftp"]["list_seq"] = json!(0);
        backend.state["sftp"]["error"] = json!("initialization failed");
        assert!(tool_sftp_connect(&args, &mut backend)
            .unwrap_err()
            .contains("initialization failed"));
        let mut session = BoundSftp::new(&json!({}), &mut backend).unwrap();
        session.id = "old".into();
        assert!(session.state().is_err());
        backend.state["sftp"]["status_state"] = json!("closed");
        let mut session = BoundSftp::new(&json!({}), &mut backend).unwrap();
        assert!(session.state().unwrap_err().contains("断开"));
    }

    #[test]
    fn listing_wait_requires_a_new_result() {
        assert!(!listing_is_complete(7, 7, false, true));
        assert!(!listing_is_complete(8, 7, true, true));
        assert!(!listing_is_complete(8, 7, false, false));
        assert!(listing_is_complete(8, 7, false, true));
    }

    #[test]
    fn operation_wait_ignores_unrelated_sftp_events() {
        assert!(!operation_is_complete(
            8,
            7,
            false,
            "已上传 file",
            "已上传 file"
        ));
        assert!(!operation_is_complete(
            8,
            7,
            false,
            "正在上传…",
            "已上传 file"
        ));
        assert!(!operation_is_complete(
            8,
            7,
            false,
            "已创建 dir",
            "已上传 file"
        ));
        assert!(operation_is_complete(
            8,
            7,
            true,
            "已上传 file",
            "已上传 file"
        ));
    }
}
