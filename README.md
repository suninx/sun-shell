# Sun Shell

纯 Rust 编写的跨平台原生 SSH 客户端 —— 桌面 GUI（[egui](https://github.com/emilk/egui) / eframe，无 WebView）、多标签终端、会话管理、SFTP 文件传输，采用深色暗蓝灰界面设计。附带一个 MCP 服务器，可用 AI Agent 自动化操作应用（连接主机、读屏幕、发命令、SFTP 传输、截图）。

![主界面](docs/screenshots/main.png)

> 截图中的主机和账号均为演示数据。终端输出、文件列表和密钥告警为模拟场景。

| 主机视图（搜索 + 分组 / 主机网格） | 新建主机（右侧抽屉） | 终端视图（右侧外观面板） |
| --- | --- | --- |
| ![hosts](docs/screenshots/hosts.png) | ![editor](docs/screenshots/editor.png) | ![appearance](docs/screenshots/appearance.png) |

| SFTP 双栏（本地 \| 远端） | 已知主机 |
| --- | --- |
| ![sftp](docs/screenshots/sftp.png) | ![known-hosts](docs/screenshots/known-hosts.png) |

| 密钥 | 主机密钥变更告警 |
| --- | --- |
| ![keychain](docs/screenshots/keychain.png) | ![mismatch](docs/screenshots/hostkey-mismatch.png) |

| 分组下拉（已有分组可选，树形缩进） | 嵌套分组下钻（子分组 / 面包屑） | 凭据加密保存 |
| --- | --- | --- |
| ![group-dropdown](docs/screenshots/group-dropdown.png) | ![group-nested](docs/screenshots/group-nested.png) | ![credentials](docs/screenshots/credentials.png) |

| MCP 服务器（客户端配置） | 公开的工具（启用与授权） | 连接与审计（调用记录） |
| --- | --- | --- |
| [![MCP 服务器的监听地址与客户端配置](docs/screenshots/mcp-server.png)](docs/screenshots/mcp-server.png) | [![安全模式下的只读工具与需授权工具](docs/screenshots/mcp-tools.png)](docs/screenshots/mcp-tools.png) | [![演示客户端的连接状态、调用参数与结果](docs/screenshots/mcp-audit.png)](docs/screenshots/mcp-audit.png) |

## 界面与视觉细节

界面采用统一的深色暗蓝灰配色与精细间距：

- **配色**：顶栏 `#101221`、内容区 `#1D2033`、侧栏 / 主机页头部色带 / 卡片 `#272B3D`、抽屉与终端外观面板 `#1A1D2F`、搜索框 `#3E4257`、次级按钮 `#32364A`、分隔线 `#32364A`、输入框描边 `#464A60`、强调蓝 `#4C7DF7`、强调黄 `#FFCB00`
- **字体**：内置 Inter（Regular / Medium / SemiBold，SIL OFL 1.1，见 `crates/sun-app/assets/fonts/`），中文回退系统 PingFang / Hiragino；标题、按钮、卡片名称分别使用 Medium / SemiBold 字重
- **输入框**：36px 高、10px 圆角、与卡片同底、1px `#424558` 描边、13px 文字、左内边距 10px；占位符颜色（抽屉内 `#5B5E73`、搜索框上 `#8E91A5`）且垂直居中；悬停描边变亮、聚焦变为 `#2192F7`。端口输入框为 80×28、8px 圆角，默认值 22 以占位符灰显示
- **动效**：卡片、导航项、按钮、标签页、主题行等悬停 / 激活状态均带 120ms 过渡（颜色插值），按钮按下有轻微压暗反馈；滚动条为细浮动样式
- **顶栏**：48px 高；非终端视图底部有 1px 分隔线，终端视图下顶栏与终端同色融为一体；激活标签页按连接状态着色（绿 / 黄 / 红 / 灰），关闭按钮 × 在左、终端图标在右
- **macOS 窗口**：使用全尺寸内容视图隐藏原生标题栏，原生红绿灯浮在自绘顶栏左上角（位置由 `set_traffic_lights_position` 每帧校正）；顶栏空白处可拖动窗口、双击最大化。应用内 `screenshot` 会把原生红绿灯按相同几何合成进 PNG，使截图与真实窗口一致
- **新建主机抽屉**：348px 宽右侧抽屉（内容区同色 + 左侧 1px 分隔线）；标题栏 64px 高（卡片色 `#272B3D` + 1px 底线）；分区卡片 12px 圆角、左右 20px / 上下 16px 内边距、卡片间距 16px；「本地配置」单行卡片 52px 高；地址分区为 36px 蓝色图标块（`#014878`）+ 输入框；SSH 端口与凭据合并在同一张卡片（1px 分隔线）；底部「连接」按钮 36px 高 / 10px 圆角，主机为空时呈禁用态（`#33364A` 底 + `#5B5E73` 字），下方为两个等宽的描边按钮「仅保存 / 取消」；私钥认证时「浏览…」为输入框右侧的次级按钮。抽屉只属于主机视图，发起连接进入终端视图后自动收起
- **主机页头部**：搜索框 36px 高 / 8px 圆角 / `#3E4257` 底，内嵌 68×24 / 6px 圆角的「连接」按钮（空输入时为禁用态）；「新建主机」为两段式分体按钮（主按钮 + 2px 间隔的 30px 下拉段，`#3C3F53` 底 / 6px 圆角，文字 13.5px）
- **SFTP**：左右窗格各带头部色带（工具栏 + 面包屑），表头位于内容区顶部（44px 高、`#1D2033` 底色、列间 1px `#32364A` 分隔线、底部 1px 分隔线、白色 13px Medium 文字、当前排序列带 ▲/▼ 箭头）；文件列表平铺在内容区上，行高 30px，悬停 / 选中带柔和底色；远端未连接时显示空状态（圆角图标卡片 + 说明 + 「选择主机」按钮）

## 功能

**终端**
- 完整 VT 仿真（`vt100`）：xterm-256color、ANSI 16 / 256 / 真彩色、粗体/暗淡/斜体/下划线/反显、应用光标模式、括号粘贴、备用屏幕
- 自绘终端渲染：等宽字体（自动加载系统 Menlo / SF Mono / Consolas / DejaVu），中文全角字符按 2 个单元对齐
- 键盘：方向键 / Home / End / PageUp / PageDown / Insert / Delete / F1–F12（带修饰键编码）、Ctrl 组合键、Alt 前缀、Shift+Tab
- 鼠标：拖拽选区 + 复制（macOS `Cmd+C`，其他平台 `Ctrl+Shift+C`；无选区时 Ctrl+C 发送中断）、粘贴（`Cmd/Ctrl+V`）、滚轮回看 5000 行历史、字号缩放（`Cmd/Ctrl` + `+` / `-` / `0`）

**会话管理**
- 简洁现代桌面布局：顶部 pill 导航（主机 / SFTP / 工作区 + 终端标签页 + 新建）；左侧图标导航栏（主机 / 密钥 / 端口转发 / 代码片段 / 已知主机 / 日志）
- 主机视图：顶部与侧栏同色的头部色带（搜索 / 快速连接框内嵌「连接」按钮 + 「新建主机」分体按钮 + 统计 + 黄色「＋」按钮）；下方内容区为分组卡片网格 + 主机卡片网格（`ssh, 用户名` 副标题，悬停编辑/删除）；搜索框输入 `user@host[:port]` 可直接快速连接或预填新建
- 快速连接会严格匹配指定的用户名和端口。匹配到多个配置时，请补充用户名或端口，或从列表选择。IPv6 地址带端口时使用 `user@[::1]:2222`。
- **嵌套分组**：分组名用 `/` 表示层级（如 `生产/Web`、`生产/数据库`、`生产/Web/前端`）；主机页分组卡片只展示顶层分组并标注「N 台主机 · M 个子分组」，点击下钻显示直接子分组卡片（可继续下钻），主机列表按「含所有子分组」筛选，标签显示面包屑 `分组: 生产 › Web`；顶部统计按顶层分组计数
- **分组下拉选择**：新建/编辑抽屉里的分组字段带下拉箭头，展开后以树形缩进列出所有已有分组（保留当前值的祖先层级、高亮当前值），点击即可选中，也可直接输入新分组名或 `父/子` 嵌套路径（保存时自动归一化，如 ` 生产 / Web ` → `生产/Web`），另有「不分组」项可清空
- 新建 / 编辑主机：右侧抽屉面板（分区卡片：本地配置 / 地址 / 通用 / SSH 端口 / 凭据，底部全宽「连接」按钮），主机网格保持可见
- 多标签页会话：顶栏 pill 标签（× + 名称 + 终端图标，激活时按连接状态着色），顶栏右侧为编辑 / 重连 / 断开图标按钮；连接后隐藏左侧导航、终端全宽显示
- 从终端顶栏编辑主机会切换到主机页。保存后，已连接的标签仍显示实际连接的目标，重连时才使用新配置。
- 终端外观面板：顶栏最右上角面板按钮折叠 / 展开；含 9–28 字号调节与 6 套主题（Sun Dark / Tokyo Night / Catppuccin Mocha / Gruvbox Dark / Solarized Light / Dracula，带缩略预览），切换即时生效
- 认证：密码（失败后自动尝试 keyboard-interactive，兼容 PAM 类服务器）、私钥（Ed25519 / ECDSA / RSA，支持口令）
- 主机密钥校验：基于 `~/.ssh/known_hosts`，未知主机弹出指纹确认框，密钥变更直接拒绝并弹出红色告警
- **凭据加密存储**：勾选「保存凭据（本机加密存储）」时，密码 / 私钥口令使用 **AES-256-GCM** 加密后写入配置文件（`enc:v1:<base64(nonce‖ciphertext)>`，每次随机 nonce）；未勾选则不落盘。连接时若没有可用密码（未保存 / 密钥变更无法解密），弹出密码输入框
- **密钥管理**：32 字节随机密钥在首次运行时自动生成，保存在程序目录下的隐藏文件 `<可执行文件目录>/.runtime/.sun-key`（权限 0600）；程序目录不可写时回退到配置目录 `.sun-key`。旧版本遗留的明文凭据会在首次启动时自动迁移为密文

**SFTP**
- 独立的全屏双栏 SFTP 视图（顶栏 SFTP pill 进入）：左侧本地文件表格，右侧远端文件表格，各自带路径面包屑、上一级、刷新
- 文件表格四列：**名称 / 修改时间 / 大小 / 类型**（文件夹 / 文件）；表头为内容区底色 + 列分隔线 + 底线 + 白色 13px 文字；点击任意列头切换排序（同列升降序切换、换列默认升序），当前排序列显示 ▲/▼ 箭头，目录始终排在文件之前
- 本地：浏览目录、双击进入；选中文件后「上传」到远端当前目录
- 远端：双击目录进入、双击文件下载到本地当前目录；新建文件夹、删除（带确认）
- SFTP 使用独立的 SSH 连接。读取首个目录成功后才显示已连接。
- 上传和下载先写入目标目录中的临时文件，传输完成后再发布到目标路径。界面发现同名文件时需要确认覆盖。若服务器不支持 `posix-rename@openssh.com`，上传可新建文件，遇到已有文件会保留原件并报错。
- 禁止覆盖时，下载通过硬链接创建目标文件。若本地文件系统不支持硬链接，下载会报错。
- 传输调优：64 并发写、64 KiB 写包、8 MiB 通道窗口、120s 请求超时；实测 1.25 GiB 文件上传 ≈ 81 MB/s、下载 ≈ 104 MB/s（本机 → 同网段虚拟机，SHA-256 校验一致）

**MCP 自动化接口**
- `sun-shell-mcp` 通过本地控制端口驱动应用，提供 28 个工具，便于 AI Agent 或脚本做端到端验证（详见下文）

## 构建与运行

要求：Rust 1.85+（开发使用 1.101）、Cargo。macOS 需 Xcode Command Line Tools；Linux 需 X11 或 Wayland 开发库（eframe 的 glow 后端）。

```bash
cargo run --release -p sun-app          # 启动 Sun Shell
cargo test --workspace                  # 单元测试
cargo build --release                   # 产物：target/release/sun-shell 与 sun-shell-mcp
```

跨平台：macOS / Linux / Windows（Windows release 构建带 `windows_subsystem` 属性，不弹控制台窗口）。界面拉丁字体 Inter 已内置于二进制（约 1 MB），中文自动回退系统字体，无需额外安装。

## 工程结构

```
crates/
  sun-core/            协议与引擎（无 UI 依赖）
    config.rs          主机配置模型与持久化（profiles.json，凭据加密写入）
    secret.rs          本机凭据加密（AES-256-GCM 密钥生成/加载与加解密）
    ssh.rs             russh 会话：连接、认证、known_hosts 校验、PTY、shell、主机密钥询问
    sftp.rs            SFTP 会话：常驻任务、目录列表、上传/下载（进度）、删除、重命名
    term.rs            vt100 终端封装（尺寸、回滚、滚动）
    control.rs         本地控制协议（127.0.0.1 TCP，按行 JSON）
  sun-app/             桌面应用（eframe 0.38）
    theme.rs           深色主题配色、Inter 字体与中文回退、终端 16/256 色主题、悬停过渡工具
    assets/fonts/      内置 Inter Regular / Medium / SemiBold（SIL OFL 1.1）
    terminal_view.rs   终端绘制（按样式合并文本 run）与键盘/鼠标输入
    sftp_panel.rs      SFTP 状态模型（事件处理、目录状态、进度）
    profile_editor.rs  新建/编辑主机右侧抽屉（分区卡片、输入框、凭据切换）
    app.rs             主界面：顶栏、侧栏、主机页、终端页、SFTP 双栏页、抽屉、弹窗、事件泵、控制命令
    control.rs         控制服务监听（仅 SUN_SHELL_CONTROL=1 时启用）
    icons.rs           Painter 手绘矢量图标（导航、文件、窗口操作、太阳 logo 等）
  sun-mcp/             MCP 服务器（stdio JSON-RPC 2.0）+ 命令行调试模式
```

数据流：界面线程只做渲染与状态；每个 SSH 会话、每个 SFTP 会话各是一个 tokio 任务，通过无界 channel 收发命令/事件，任务在事件到达时调用 `egui::Context::request_repaint()` 唤醒界面。主机密钥确认通过 oneshot channel 反向询问界面。

## 配置文件

| 内容 | 路径 |
| --- | --- |
| 主机配置 | macOS `~/Library/Application Support/sun-shell/profiles.json`；Linux `~/.config/sun-shell/profiles.json`；Windows `%APPDATA%\sun-shell\profiles.json` |
| 凭据加密密钥 | 程序目录下 `<可执行文件目录>/.runtime/.sun-key`（隐藏目录 + 隐藏文件，权限 0600）；程序目录不可写时回退到配置目录 `.sun-key` |
| known_hosts | `~/.ssh/known_hosts`（可用 `SUN_SHELL_KNOWN_HOSTS` 覆盖） |

若 `profiles.json` 无法读取或格式有误，主机页和 `list_profiles` 会报告错误，程序会阻止写入该文件。请先备份并修复原文件，再重启应用。保存主机失败时，主机列表保持原样，编辑抽屉会保留未保存的内容。

> 凭据密文（`enc:v1:...`）与密钥分离存放：配置文件里只有密文，没有明文密码。密钥与程序目录绑定，
> 更换/移动程序目录或删除密钥文件后旧密文无法解密，连接时会弹窗要求重新输入密码（随后用新密钥重新加密保存）。
> 该方案能避免配置文件被直接查看或随备份/同步泄露明文；本机有权限的攻击者仍可能读取密钥文件，属于本机加密方案的边界。

环境变量：

| 变量 | 作用 |
| --- | --- |
| `SUN_SHELL_CONTROL=1` | 启动本地控制端口（MCP / 自动化需要；默认关闭） |
| `SUN_SHELL_CONTROL_PORT` | 控制端口，默认 `47823` |
| `SUN_SHELL_KNOWN_HOSTS` | 覆盖 known_hosts 路径（测试用） |
| `SUN_SHELL_BIN` | 指定 `sun-shell-mcp` 启动的 `sun-shell` 路径 |
| `SUN_SHELL_AUTOCONNECT` / `SUN_SHELL_OPEN_SFTP` / `SUN_SHELL_AUTO_ACCEPT_HOSTKEY` | 开发测试钩子：启动时自动连接 / 自动打开 SFTP / 自动接受未知主机密钥 |

## MCP 自动化

`sun-shell-mcp` 是一个标准 MCP stdio 服务器，默认通过 `127.0.0.1:47823` 上的控制端口操作正在运行的 Sun Shell 桌面应用。

在左侧导航栏打开 **MCP**，可以在 [MCP 服务器](docs/screenshots/mcp-server.png) 配置客户端，在 [公开的工具](docs/screenshots/mcp-tools.png) 选择允许调用的工具，在 [连接与审计](docs/screenshots/mcp-audit.png) 查看调用参数、结果和耗时。

**工作区 → 任务模板** 可新建、编辑、删除模板，也可以从时间线保存已经结束的独立命令。模板使用本机密钥加密保存在配置目录的 profiles.tasks 中，不保存连接目标。每次复用都要选定已连接窗口，确认完整命令、目标和超时。执行后自动打开时间线查看结果。请勿在命令或说明中写入凭据。

**顶部工作区** 支持按主机或客户端筛选终端、定位窗口、暂停 AI 和人工接管。独立任务可查看实时输出、确认取消或跳转时间线。客户端区可查看配对状态和该连接的审计记录。

**隐私模式与截图**　按 Ctrl/⌘ + Shift + P 进入独立演示视图，使用本次启动期间稳定的主机别名，隐藏账号、路径、指纹、审计和终端详情，同时暂停新的 MCP 请求。按 Ctrl/⌘ + Shift + S 可以本地截图。所有本地和 MCP 截图均先预览，拖动添加黑色遮盖，确认后才写入 PNG。取消或预览超时不会保存。

**MCP → 概览与诊断** 可查看服务、接入连接、窗口、运行任务和审批数量。点击运行诊断会向当前应用的本地 HTTP 服务发送 ping、检查 SSE 握手，并核对 stdio 路径、配置端口和工具开关。诊断不会发起 SSH 连接或更改客户端配置。

**首次接入** 时，在桌面确认客户端，选择只读、终端或全部工具。默认只对当前连接有效，最长 1 小时。要跨重连记住配对，在 **MCP → 客户端** 为每个客户端生成独立配对码，stdio 设置环境变量 SUN_SHELL_PAIRING_TOKEN，HTTP / SSE 每次请求带 Authorization Bearer 令牌。首次确认时勾选记住 7 天，桌面只保存令牌摘要。此页可修改范围、暂停或撤销。请勿共享配对码。

**MCP → 时间线** 按客户端连接和可选的 task_id 分组，reason 是客户端提供的操作说明。时间线显示实际耗时、独立命令输出和退出码，交互输入只表示已发送。可单独导出 JSON 报告，导出前请检查命令和输出中的敏感信息。仅独立命令支持重新执行，需要在桌面再次确认原标签页和命令。

**操作审批** 展示实际目标、操作预览和脱敏参数。可切换待审批项目，允许一次、拒绝或全部拒绝。终端输入与独立命令可分别对本连接的指定窗口许可 5 分钟，期间命令内容可变化，暂停窗口可提前收回。逐次确认策略不提供此选项。全局免确认只在设置中开启。

**MCP → 主机权限** 可按主机或分组设置禁止、只读、逐次确认、15 分钟授权和免确认，并单独限制读屏、输入、列目录、下载、上传和删除。主机策略优先，无独立策略时继承最近的上级分组。限时授权到期后禁止操作。只读模式允许读屏、列目录，连接需确认。全局和窗口 Brave 均不能越过主机限制。

在应用内按 **Ctrl/⌘ + Shift + Esc** 可暂停所有 MCP 请求。终端支持单独暂停、恢复和收回授权，人工输入会暂停该窗口的 AI 控制。收回时同时关闭窗口 Brave。暂停不会撤销已发出的操作，需中断前台程序时可单独点击 **中断 Ctrl+C**。

当 MCP 客户端操作终端时，顶部会显示客户端名称和最新命令。展开 **AI 命令流** 可查看该标签页的命令记录。下图使用隔离环境中的演示账号和模拟输出。

![演示客户端控制终端并展开 AI 命令流](docs/screenshots/mcp-terminal.png)

**客户端配置示例**（如 `~/.workbuddy/mcp.json`）：

```json
{
  "mcpServers": {
    "sun-shell": {
      "command": "/绝对路径/target/release/sun-shell-mcp",
      "args": []
    }
  }
}
```

**工具一览**（28 个）

| 分类 | 工具 | 说明 |
| --- | --- | --- |
| 应用 | `app_status` | 应用是否在运行、控制端口状态 |
| 应用 | `app_launch` | 以 `SUN_SHELL_CONTROL=1` 启动应用并等待端口就绪（独立进程组，不随桥接进程退出） |
| 应用 | `mcp_audit_log` | 查询本次启动以来的连接和调用记录 |
| 主机 | `supply_password` | 为已保存的主机提供密码，按配置决定是否加密保存 |
| 主机 | `list_profiles` / `add_profile` / `remove_profile` | 列出 / 新增或更新 / 删除主机配置 |
| 会话 | `connect` | 连接主机（按 id/名称/地址），等待结果；遇未知主机密钥返回 `host_key_prompt` |
| 会话 | `host_key_reply` | 接受（写入 known_hosts）或拒绝待确认的主机密钥 |
| 会话 | `list_tabs` / `close_tab` | 列出标签页及状态 / 关闭标签页 |
| 终端 | `get_screen` | 读取可见屏幕文本、光标位置、会话状态 |
| 命令任务 | `exec_command` | 在已连接标签页另开 SSH 通道，传入 `command`、可选 `tab_id` 和 `timeout_secs`（默认 60，最多 3600 秒），立即返回 `job_id` |
| 命令任务 | `get_command` / `wait_output` | 同一客户端连接用 `job_id` 查询输出、退出码和耗时。后者可等到出现 `text` 或任务结束，`wait_secs` 最长 60 秒。每条输出流保留前 128 KiB |
| 命令任务 | `cancel_command` | 按 `job_id` 请求终止并关闭通道，远端进程是否退出取决于服务器 |
| 终端 | `send_input` | 发送文本输入（默认追加回车） |
| SFTP | `open_sftp` / `close_sftp` | 打开 / 关闭 SFTP 面板 |
| SFTP | `sftp_connect` / `sftp_disconnect` | 按 `profile` 或 `tab_id` 建立独立会话并等待就绪 / 断开当前会话 |
| SFTP | `sftp_list` | 列出远端目录（等待返回） |
| SFTP | `sftp_upload` / `sftp_download` | 上传 / 下载，等待完成并返回状态。上传还会刷新目录 |
| SFTP | `sftp_mkdir` / `sftp_delete` | 新建目录 / 删除文件或空目录 |
| 界面 | `set_ui` | 切换视图（含 SFTP）、开关外观抽屉、切换终端主题、调整字号、按分组筛选、打开/关闭新建主机抽屉、展开/收起分组下拉 |
| 界面 | `screenshot` | 应用内截取窗口为 PNG（不依赖系统截屏权限；macOS 下合成原生红绿灯） |

**命令行调试**（无需 MCP 客户端）：

```bash
sun-shell-mcp tools                                # 列出所有工具
sun-shell-mcp call app_launch '{}'                 # 启动应用
sun-shell-mcp call connect '{"profile":"Web 01"}'    # 连接示例主机
sun-shell-mcp call get_screen '{}'                 # 读取终端屏幕
sun-shell-mcp call send_input '{"text":"uname -a"}' # 执行命令
sun-shell-mcp call sftp_connect '{"profile":"Web 01"}'
# 等待状态为 connected，将下方占位符替换为上一步返回的 sftp_id
sun-shell-mcp call sftp_upload '{"sftp_id":"<sftp_id>","local":"/tmp/a.bin","remote_dir":"/srv/demo","overwrite":false}'
sun-shell-mcp call screenshot '{"path":"/tmp/app.png"}'
```

**调用注意事项**

- 控制端口只绑定 `127.0.0.1`，默认关闭。可在 MCP 设置中开启，也可通过 `SUN_SHELL_CONTROL=1` 或 `app_launch` 启动。若连接返回 `host_key_prompt`，请先核对指纹，再调用 `host_key_reply`。
- 列目录、上传、下载、建目录和删除操作都可以指定 `sftp_id`。省略时绑定调用开始时的 SFTP 会话。传入 `tab_id` 时，还会校验对应终端的配置 ID、主机、端口和账号。若等待期间切换会话，工具会停止等待，已提交的操作可能仍会完成。
- 为兼容已有脚本，上传和下载省略 `overwrite` 时默认允许覆盖。传入布尔值 `false` 可阻止覆盖。上传成功但目录刷新失败时，先检查 `result` 和 `refresh_error`，避免重复上传。
- 控制连接丢失响应时，stdio 桥接只自动重试状态、读屏和审计查询。若写操作返回“执行结果未知”，请先核对实际结果。
- 审计日志最多保留 500 条，文本总量上限为 4 MiB。过长的字段会截断，审计查询只记录摘要。工具返回给调用方的结果保持完整。

## 已验证的端到端场景

在内网测试虚拟机（Rocky Linux 9）上通过 MCP 接口实际验证：

- 未知主机 → 指纹确认 → 写入 known_hosts → 连接成功
- 终端交互：发送命令并读回输出（`uname -sr`、`ls --color=always` 等彩色输出）
- SFTP：列目录、建目录、上传 200 KB → 下载比对一致
- SFTP 大文件：上传 1.25 GiB（1,342,177,280 字节）耗时 16.6s ≈ 81 MB/s；下载耗时 12.9s ≈ 104 MB/s；两端 SHA-256 完全一致
- 主机密钥不匹配：自动拒绝连接并弹出告警
- 错误密码：提示「密码认证被拒绝」
- 凭据加密存储：配置文件只含 `enc:v1:` 密文（无明文）；重启后自动解密连接；密钥不匹配/未保存时弹出密码框，输入后连接成功
- SFTP 排序：点击表头列（名称 / 修改时间 / 大小 / 类型）切换排序，升/降序箭头随之变化，目录始终在前
- 传输过程中界面保持响应，进度条正常刷新（见上传截图）

## 已知限制与 Roadmap

- 暂不支持：SSH Agent 认证/转发、ProxyJump 跳板机、端口转发与隧道、X11、分屏、本地终端、密钥生成与管理、SFTP 目录递归删除与传输队列/断点续传
- 左侧导航中「端口转发 / 代码片段 / 日志」目前是占位页（标注“即将推出”）；「密钥 / 已知主机」为只读列表（读取 `~/.ssh` 与 known_hosts）
- SFTP 双栏暂未做拖拽上传与右键菜单
- 终端渲染为按行 run 合并的直接绘制，未做字形连字与斜体合成
- 主机密钥确认弹窗在多个会话同时询问时按队列依次弹出

后续可做：Agent 认证、ProxyJump、端口转发面板、SFTP 双栏与拖拽上传、代码片段与日志页、多窗口。

## License

本项目采用 **GNU GPLv3 + 商业双许可（Dual Licensing）**：

- **开源许可（[GPL-3.0-only](LICENSE)）**：个人与企业均可免费直接使用本软件（含商业工作环境）；若对本软件进行修改或二次开发并对外分发衍生作品，必须同样按 GNU GPLv3 开源完整衍生源码并保留版权声明。
- **商业授权**：如需基于本软件进行闭源二次开发、专有软件集成或商业分发而不受 GPLv3 传染条款限制，请联系作者（`suninx`）获取商业许可。
- **第三方字体**：内置 Inter 字体遵循 SIL Open Font License 1.1（见 `crates/sun-app/assets/fonts/Inter-LICENSE.txt`）。
