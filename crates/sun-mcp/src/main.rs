//! Sun Shell MCP 服务器：通过本地控制端口驱动 Sun Shell 桌面应用。
//!
//! 用法：
//! - `sun-shell-mcp`：以 MCP stdio 服务器方式运行（供 AI 客户端接入）。
//! - `sun-shell-mcp call <tool> '<json args>'`：命令行直接调用某个工具，便于调试。
//! - `sun-shell-mcp tools`：列出所有工具名。
//!
//! 环境变量：
//! - `SUN_SHELL_CONTROL_PORT`：控制端口，默认 47823。
//! - `SUN_SHELL_BIN`：`sun-shell` 可执行文件路径，默认取本程序同目录下的 `sun-shell`。
//! - `SUN_SHELL_KNOWN_HOSTS`：覆盖应用使用的 known_hosts 路径（测试用）。

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sun_core::control::{control_port, request};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("call") => {
            let name = args.get(2).cloned().unwrap_or_default();
            let params: Value = args
                .get(3)
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            match call_tool(&name, &params) {
                Ok(text) => println!("{text}"),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
        Some("tools") => {
            for t in tools() {
                println!(
                    "{} - {}",
                    t["name"].as_str().unwrap_or(""),
                    t["description"].as_str().unwrap_or("")
                );
            }
        }
        _ => serve_stdio(),
    }
}

// ----------------------------------------------------------------------
// MCP stdio 协议
// ----------------------------------------------------------------------

fn serve_stdio() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":format!("Parse error: {e}")}});
                let _ = writeln!(out, "{err}");
                let _ = out.flush();
                continue;
            }
        };
        if let Some(resp) = handle_rpc(&msg) {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
}

fn handle_rpc(msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let id = msg.get("id").cloned();

    match method {
        "initialize" => {
            let version = msg
                .pointer("/params/protocolVersion")
                .cloned()
                .unwrap_or_else(|| json!("2024-11-05"));
            Some(json!({
                "jsonrpc": "2.0",
                "id": id?,
                "result": {
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "sun-shell", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Sun Shell 桌面 SSH 客户端的自动化接口。先调用 app_launch 启动应用，再 list_profiles / connect / send_input / get_screen / sftp_* / screenshot。"
                }
            }))
        }
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(json!({ "jsonrpc": "2.0", "id": id?, "result": {} })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id?,
            "result": { "tools": tools() }
        })),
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
            let (text, is_error) = match call_tool(&name, &args) {
                Ok(text) => (text, false),
                Err(e) => (e, true),
            };
            Some(json!({
                "jsonrpc": "2.0",
                "id": id?,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error
                }
            }))
        }
        "resources/list" => {
            Some(json!({ "jsonrpc": "2.0", "id": id?, "result": { "resources": [] } }))
        }
        "prompts/list" => Some(json!({ "jsonrpc": "2.0", "id": id?, "result": { "prompts": [] } })),
        _ => id.map(|id| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            })
        }),
    }
}

// ----------------------------------------------------------------------
// 工具定义
// ----------------------------------------------------------------------

fn tools() -> Vec<Value> {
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
                    "view": { "type": "string", "enum": ["hosts", "sftp", "keychain", "port_forwarding", "snippets", "known_hosts", "logs", "workspace", "terminal"] },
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
                    "tab_id": { "type": "string" }
                }
            }),
        ),
        tool(
            "sftp_upload",
            "上传本地文件到远端目录（等待传输完成并返回最新目录列表）。",
            json!({
                "type": "object",
                "properties": {
                    "local": { "type": "string", "description": "本地文件路径" },
                    "remote_dir": { "type": "string", "description": "远端目录，省略则为当前目录" },
                    "tab_id": { "type": "string" }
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
                    "local": { "type": "string", "description": "本地保存路径" },
                    "tab_id": { "type": "string" }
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
                    "tab_id": { "type": "string" }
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
                    "tab_id": { "type": "string" }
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
    ]
}

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({ "name": name, "description": description, "inputSchema": input_schema })
}

// ----------------------------------------------------------------------
// 工具实现
// ----------------------------------------------------------------------

fn port() -> u16 {
    control_port()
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

fn state() -> Result<Value, String> {
    request(port(), "state", json!({}))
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

fn call_tool(name: &str, args: &Value) -> Result<String, String> {
    match name {
        "app_status" => tool_app_status(),
        "app_launch" => tool_app_launch(),
        "list_profiles" => {
            let s = state()?;
            Ok(pretty(json!({ "profiles": s["profiles"] })))
        }
        "add_profile" => {
            let res = request(port(), "add_profile", args.clone())?;
            Ok(pretty(res))
        }
        "remove_profile" => {
            let profile = str_arg(args, "profile")?;
            Ok(pretty(request(
                port(),
                "remove_profile",
                json!({ "profile": profile }),
            )?))
        }
        "supply_password" => {
            let profile = str_arg(args, "profile")?;
            let password = str_arg(args, "password")?;
            Ok(pretty(request(
                port(),
                "supply_password",
                json!({ "profile": profile, "password": password }),
            )?))
        }
        "connect" => tool_connect(args),
        "list_tabs" => {
            let s = state()?;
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
            Ok(pretty(request(port(), "screen", a)?))
        }
        "send_input" => {
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let enter = args.get("enter").and_then(|v| v.as_bool()).unwrap_or(true);
            let mut a = json!({ "text": text, "enter": enter });
            if let Some(t) = opt_str(args, "tab_id") {
                a["tab_id"] = json!(t);
            }
            Ok(pretty(request(port(), "input", a)?))
        }
        "set_ui" => Ok(pretty(request(port(), "set_ui", args.clone())?)),
        "close_tab" => {
            let mut a = json!({});
            if let Some(t) = opt_str(args, "tab_id") {
                a["tab_id"] = json!(t);
            }
            Ok(pretty(request(port(), "close_tab", a)?))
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
            Ok(pretty(request(port(), "host_key_reply", reply_args)?))
        }
        "open_sftp" => {
            let mut a = json!({ "open": true });
            if let Some(p) = opt_str(args, "profile") {
                a["profile"] = json!(p);
            }
            if let Some(t) = opt_str(args, "tab_id") {
                a["tab_id"] = json!(t);
            }
            Ok(pretty(request(port(), "sftp_toggle", a)?))
        }
        "sftp_connect" => tool_sftp_connect(args),
        "sftp_disconnect" => Ok(pretty(request(port(), "sftp_disconnect", json!({}))?)),
        "close_sftp" => Ok(pretty(request(
            port(),
            "sftp_toggle",
            json!({ "open": false }),
        )?)),
        "sftp_list" => tool_sftp_list(args),
        "sftp_upload" => tool_sftp_upload(args),
        "sftp_download" => tool_sftp_download(args),
        "sftp_mkdir" => tool_sftp_mkdir(args),
        "sftp_delete" => tool_sftp_delete(args),
        "screenshot" => tool_screenshot(args),
        other => Err(format!("未知工具: {other}")),
    }
}

fn tool_app_status() -> Result<String, String> {
    match state() {
        Ok(s) => Ok(pretty(json!({
            "running": true,
            "port": port(),
            "profiles": s["profiles"].as_array().map(|a| a.len()).unwrap_or(0),
            "tabs": s["tabs"].as_array().map(|a| a.len()).unwrap_or(0),
            "active_tab": s["active_tab"],
        }))),
        Err(e) => Ok(pretty(json!({
            "running": false,
            "port": port(),
            "error": e,
            "hint": "调用 app_launch 启动应用（需开启 SUN_SHELL_CONTROL=1）",
        }))),
    }
}

fn app_binary() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("SUN_SHELL_BIN") {
        let path = PathBuf::from(p);
        if path.exists() {
            return Ok(path);
        }
        return Err(format!(
            "SUN_SHELL_BIN 指向的文件不存在: {}",
            path.display()
        ));
    }
    let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "无法获取当前程序所在目录".to_string())?;
    let name = if cfg!(windows) {
        "sun-shell.exe"
    } else {
        "sun-shell"
    };
    let candidate = dir.join(name);
    if candidate.exists() {
        Ok(candidate)
    } else {
        Err(format!(
            "找不到 sun-shell 可执行文件（期望在 {}）。请先 `cargo build` 或设置 SUN_SHELL_BIN。",
            candidate.display()
        ))
    }
}

fn tool_app_launch() -> Result<String, String> {
    if let Ok(s) = state() {
        return Ok(pretty(json!({
            "launched": false,
            "running": true,
            "port": port(),
            "tabs": s["tabs"].as_array().map(|a| a.len()).unwrap_or(0),
        })));
    }
    let bin = app_binary()?;
    let log_path = std::env::temp_dir().join("sun-shell-app.log");
    let out = std::fs::File::create(&log_path).map_err(|e| format!("创建日志文件失败: {e}"))?;
    let err = out
        .try_clone()
        .map_err(|e| format!("创建日志文件失败: {e}"))?;

    let mut cmd = Command::new(&bin);
    cmd.env("SUN_SHELL_CONTROL", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    if let Ok(kh) = std::env::var("SUN_SHELL_KNOWN_HOSTS") {
        cmd.env("SUN_SHELL_KNOWN_HOSTS", kh);
    }
    // 让应用进入独立进程组，避免随 MCP 桥接进程退出而被一并结束。
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("启动 {} 失败: {e}", bin.display()))?;

    let mut last_err = String::new();
    for _ in 0..80 {
        std::thread::sleep(Duration::from_millis(200));
        match state() {
            Ok(_) => {
                return Ok(pretty(json!({
                    "launched": true,
                    "pid": child.id(),
                    "port": port(),
                    "log": log_path,
                })))
            }
            Err(e) => last_err = e,
        }
    }
    Err(format!(
        "已启动应用（pid {}）但控制端口未就绪: {last_err}",
        child.id()
    ))
}

fn tool_connect(args: &Value) -> Result<String, String> {
    let profile = str_arg(args, "profile")?;
    let wait = args.get("wait").and_then(|v| v.as_bool()).unwrap_or(true);
    let res = request(port(), "connect", json!({ "profile": profile }))?;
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
        let s = state()?;

        // 需要确认主机密钥（或存在主机密钥变更告警）？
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

fn tool_sftp_connect(args: &Value) -> Result<String, String> {
    let res = request(port(), "sftp_connect", args.clone())?;
    if res["needs_password"].as_bool() == Some(true) {
        return Ok(pretty(json!({
            "status": "needs_password",
            "hint": "该主机没有可用的密码，可先调用 supply_password 提供密码再 sftp_connect；或在应用弹窗中输入。",
        })));
    }
    let sftp_id = res["sftp_id"].as_str().unwrap_or("").to_string();
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let s = state()?;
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
        let sftp = &s["sftp"];
        let st = sftp["status_state"].as_str().unwrap_or("");
        if matches!(st, "connected" | "failed" | "closed") {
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

/// 等待 SFTP 目录刷新到目标路径（或出错）。
fn wait_sftp_listing(
    target_path: Option<&str>,
    baseline_seq: u64,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        std::thread::sleep(Duration::from_millis(120));
        let s = state()?;
        let sftp = &s["sftp"];
        if let Some(err) = sftp["error"].as_str() {
            return Ok(json!({ "ok": false, "error": err, "cwd": sftp["cwd"] }));
        }
        let loading = sftp["loading"].as_bool().unwrap_or(false);
        let seq = sftp["list_seq"].as_u64().unwrap_or(0);
        let cwd = sftp["cwd"].as_str().unwrap_or("");
        let path_ok = match target_path {
            Some(p) => cwd == p,
            None => true,
        };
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

fn listing_is_complete(seq: u64, baseline_seq: u64, loading: bool, path_ok: bool) -> bool {
    seq > baseline_seq && !loading && path_ok
}

/// 确保 SFTP 已就绪并拿到当前目录。
fn ensure_sftp_cwd() -> Result<String, String> {
    let s = state()?;
    let sftp = &s["sftp"];
    if sftp["connected"].as_bool() != Some(true) {
        return Err("SFTP 尚未连接，请先在 SFTP 面板选择主机或调用 sftp_connect".into());
    }
    let cwd = sftp["cwd"].as_str().unwrap_or("/").to_string();
    let list_seq = sftp["list_seq"].as_u64().unwrap_or(0);
    let loading = sftp["loading"].as_bool().unwrap_or(false);
    if list_seq == 0 || loading {
        if !loading {
            request(port(), "sftp_home", json!({}))?;
        }
        let listing = wait_sftp_listing(None, list_seq, Duration::from_secs(8))?;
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

fn sftp_list_baseline() -> Result<u64, String> {
    let s = state()?;
    s["sftp"]["list_seq"]
        .as_u64()
        .ok_or_else(|| "无法读取 SFTP 目录序号".to_string())
}

fn request_sftp_listing(path: &str, timeout: Duration) -> Result<Value, String> {
    let baseline = sftp_list_baseline()?;
    request(port(), "sftp_list", json!({ "path": path }))?;
    wait_sftp_listing(Some(path), baseline, timeout)
}

fn tool_sftp_list(args: &Value) -> Result<String, String> {
    let cwd = ensure_sftp_cwd()?;
    let path = opt_str(args, "path").unwrap_or(cwd);
    let baseline = sftp_list_baseline()?;
    request(port(), "sftp_list", json!({ "path": path }))?;
    let res = wait_sftp_listing(Some(path.as_str()), baseline, Duration::from_secs(10))?;
    Ok(pretty(res))
}

fn wait_sftp_idle(timeout: Duration) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let s = state()?;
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
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    let sftp = wait_sftp_idle(timeout)?;
    let seq = sftp["list_seq"].as_u64().unwrap_or(0);
    let cwd = sftp["cwd"].as_str().unwrap_or("");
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
    request_sftp_listing(target_dir, remaining)
}

fn tool_sftp_upload(args: &Value) -> Result<String, String> {
    let local = str_arg(args, "local")?;
    let cwd = ensure_sftp_cwd()?;
    let remote_dir = opt_str(args, "remote_dir").unwrap_or(cwd.clone());
    let baseline = sftp_baseline()?;
    let list_baseline = sftp_list_baseline()?;
    let local_name = std::path::Path::new(local)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .ok_or_else(|| "无效的本地文件路径".to_string())?;
    request(
        port(),
        "sftp_upload",
        json!({ "local": local, "remote_dir": remote_dir }),
    )?;
    let outcome = wait_sftp_status_change(
        baseline,
        &format!("已上传 {local_name}"),
        Duration::from_secs(600),
    )?;
    let mut listing = Value::Null;
    if outcome["ok"] == json!(true) {
        if let Ok(res) =
            wait_sftp_post_op_listing(remote_dir.as_str(), list_baseline, Duration::from_secs(8))
        {
            listing = res["entries"].clone();
        }
    }
    Ok(pretty(
        json!({ "result": outcome, "remote_dir": remote_dir, "entries": listing }),
    ))
}

fn tool_sftp_download(args: &Value) -> Result<String, String> {
    let remote = str_arg(args, "remote")?;
    let local = str_arg(args, "local")?;
    let _ = ensure_sftp_cwd()?;
    let baseline = sftp_baseline()?;
    let remote_name = remote.rsplit('/').next().unwrap_or(remote);
    request(
        port(),
        "sftp_download",
        json!({ "remote": remote, "local": local }),
    )?;
    let outcome = wait_sftp_status_change(
        baseline,
        &format!("已下载 {remote_name}"),
        Duration::from_secs(600),
    )?;
    Ok(pretty(
        json!({ "result": outcome, "remote": remote, "local": local }),
    ))
}

/// 读取 SFTP 面板当前事件序号，作为操作前的基线。
fn sftp_baseline() -> Result<u64, String> {
    let s = state()?;
    s["sftp"]["seq"]
        .as_u64()
        .ok_or_else(|| "无法读取 SFTP 操作序号".to_string())
}

/// 等待指定 SFTP 操作完成，目录列表事件不会触发完成判定。
fn wait_sftp_status_change(
    baseline_seq: u64,
    expected_status: &str,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    let mut saw_progress = false;
    loop {
        std::thread::sleep(Duration::from_millis(80));
        let s = state()?;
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

fn operation_is_complete(
    seq: u64,
    baseline_seq: u64,
    progress_idle: bool,
    status: &str,
    expected_status: &str,
) -> bool {
    seq > baseline_seq && progress_idle && status == expected_status
}

fn tool_sftp_mkdir(args: &Value) -> Result<String, String> {
    let name = str_arg(args, "name")?;
    let cwd = ensure_sftp_cwd()?;
    let parent = opt_str(args, "parent").unwrap_or(cwd.clone());
    let baseline = sftp_baseline()?;
    let list_baseline = sftp_list_baseline()?;
    request(
        port(),
        "sftp_mkdir",
        json!({ "name": name, "parent": parent }),
    )?;
    let expected_status = format!("已创建 {}", name.rsplit('/').next().unwrap_or(name));
    let outcome = wait_sftp_status_change(baseline, &expected_status, Duration::from_secs(15))?;
    if outcome["ok"] == json!(true) {
        let _ = wait_sftp_post_op_listing(&parent, list_baseline, Duration::from_secs(5));
    }
    let s = state()?;
    let entries = s["sftp"]["entries"].clone();
    Ok(pretty(
        json!({ "result": outcome, "cwd": parent, "entries": entries }),
    ))
}

fn tool_sftp_delete(args: &Value) -> Result<String, String> {
    let path = str_arg(args, "path")?;
    let is_dir = args
        .get("is_dir")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cwd = ensure_sftp_cwd()?;
    let baseline = sftp_baseline()?;
    let list_baseline = sftp_list_baseline()?;
    request(
        port(),
        "sftp_delete",
        json!({ "path": path, "is_dir": is_dir }),
    )?;
    let basename = path.rsplit('/').next().unwrap_or(path);
    let expected_status = format!("已删除 {basename}");
    let outcome = wait_sftp_status_change(baseline, &expected_status, Duration::from_secs(15))?;
    let mut listing_cwd = cwd.clone();
    if outcome["ok"] == json!(true) {
        // 删除的若是当前目录，面板会回到父目录，这里取最新 cwd 再等待列表刷新。
        if let Ok(s) = state() {
            if let Some(c) = s["sftp"]["cwd"].as_str() {
                listing_cwd = c.to_string();
            }
        }
        let _ =
            wait_sftp_post_op_listing(listing_cwd.as_str(), list_baseline, Duration::from_secs(5));
    }
    let s = state()?;
    let entries = s["sftp"]["entries"].clone();
    Ok(pretty(
        json!({ "result": outcome, "cwd": listing_cwd, "entries": entries }),
    ))
}

fn tool_screenshot(args: &Value) -> Result<String, String> {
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
    let res = request(port(), "screenshot", json!({ "path": path }))?;
    Ok(pretty(res))
}

#[cfg(test)]
mod tests {
    use super::*;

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
