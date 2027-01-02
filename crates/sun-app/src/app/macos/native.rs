//! AppKit 在主线程上持有菜单，NSMenuItem 的 target 是弱引用。
use super::{AppTheme, Command, Edit, Focus, State, View};
use eframe::egui;
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSEventModifierFlags as Flags, NSImage, NSMenu, NSMenuItem,
    NSMenuItemValidation, NSWindow,
};
use objc2_foundation::{MainThreadMarker, NSData, NSObject, NSObjectProtocol, NSString};
use std::cell::{Cell, RefCell};

/// 只在用户选择粘贴且焦点核对通过后读取纯文本，校验菜单时不访问剪贴板。
pub(super) fn paste() -> Option<egui::Event> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    // SAFETY: 该字符串常量在所有支持的 macOS 版本均可用。
    let text =
        NSPasteboard::generalPasteboard().stringForType(unsafe { NSPasteboardTypeString })?;
    let text = text.to_string().replace("\r\n", "\n");
    (!text.is_empty()).then_some(egui::Event::Paste(text))
}

pub(super) fn open_url(url: &str) -> bool {
    objc2_foundation::NSURL::URLWithString(&NSString::from_str(url))
        .is_some_and(|url| objc2_app_kit::NSWorkspace::sharedWorkspace().openURL(&url))
}

enum Item {
    Run(&'static str, &'static str, Command),
    System(&'static str, &'static str, Sel),
    Services,
    Themes,
    Line,
}

// 自定义 action 不会自动带上系统编辑菜单的图标。旧版系统或缺少符号时保留文字。
fn symbol(command: Command) -> Option<Retained<NSImage>> {
    use Command::*;
    let name = match command {
        Editing(Edit::Undo) => "arrow.uturn.backward",
        Editing(Edit::Redo) => "arrow.uturn.forward",
        Editing(Edit::Cut) => "scissors",
        Editing(Edit::Copy) => "doc.on.doc",
        Editing(Edit::Paste) => "doc.on.clipboard",
        Editing(Edit::Delete) => "trash",
        NewHost => "plus.rectangle",
        Local => "terminal",
        Preferences => "gearshape",
        Lock => "lock",
        Shortcuts => "keyboard",
        Detach => "arrow.up.right.square",
        Reattach => "arrow.down.left.square",
        _ => return None,
    };
    if objc2::available!(macos = 11.0) {
        NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
    } else {
        None
    }
}

fn menus() -> Vec<(&'static str, Vec<Item>)> {
    use Command::*;
    use Item::*;
    vec![
        (
            "Sun Shell",
            vec![
                System("关于 Sun Shell", "", sel!(orderFrontStandardAboutPanel:)),
                Run(
                    "查看发布版本…",
                    "",
                    Url("https://github.com/suninx/sun-shell/releases"),
                ),
                Line,
                Run("主机", "1", Visit(View::Hosts)),
                Run("SFTP", "2", Visit(View::Sftp)),
                Line,
                Run("设置…", ",", Preferences),
                Line,
                Services,
                Line,
                System("隐藏 Sun Shell", "h", sel!(hide:)),
                System("隐藏其他应用", "Option+h", sel!(hideOtherApplications:)),
                System("显示全部", "", sel!(unhideAllApplications:)),
                Line,
                System("退出 Sun Shell", "q", sel!(terminate:)),
            ],
        ),
        (
            "文件",
            vec![
                Run("新建主机…", "n", NewHost),
                Run("新建本地终端", "l", Local),
                Line,
                Run("关闭当前标签", "w", Close),
            ],
        ),
        (
            "编辑",
            vec![
                Run("撤销", "z", Editing(Edit::Undo)),
                Run("重做", "Shift+z", Editing(Edit::Redo)),
                Line,
                Run("剪切", "x", Editing(Edit::Cut)),
                Run("复制", "c", Editing(Edit::Copy)),
                Run("粘贴", "v", Editing(Edit::Paste)),
                Run("删除", "", Editing(Edit::Delete)),
                Line,
                Run("全选", "a", Editing(Edit::SelectAll)),
            ],
        ),
        (
            "显示",
            vec![
                Run("密钥", "", Visit(View::Keychain)),
                Run("端口转发", "", Visit(View::PortForwarding)),
                Run("代码片段", "", Visit(View::Snippets)),
                Run("已知主机", "", Visit(View::KnownHosts)),
                Run("日志", "", Visit(View::Logs)),
                Run("MCP", "", Visit(View::Mcp)),
                Line,
                Themes,
                Run("终端外观面板", ".", Appearance),
                Run("锁定 Sun Shell", "Shift+p", Lock),
                Run("截图预览…", "Shift+s", Screenshot),
                Run("全局暂停 MCP", "Shift+Esc", Pause),
                Line,
                System("进入全屏幕", "Ctrl+f", sel!(toggleFullScreen:)),
            ],
        ),
        (
            "窗口",
            vec![
                System("最小化", "m", sel!(performMiniaturize:)),
                System("缩放", "", sel!(performZoom:)),
                Line,
                Run("显示主窗口", "", MainWindow),
                Run("上一个标签", "Shift+[", Previous),
                Run("下一个标签", "Shift+]", Next),
                Line,
                Run("移到独立窗口", "", Detach),
                Run("移回主窗口", "", Reattach),
                Line,
                System("前置全部窗口", "", sel!(arrangeInFront:)),
            ],
        ),
        (
            "帮助",
            vec![
                Run("键盘快捷键", "", Shortcuts),
                Line,
                Run(
                    "Sun Shell 使用文档",
                    "",
                    Url("https://github.com/suninx/sun-shell#readme"),
                ),
                Run(
                    "反馈问题…",
                    "",
                    Url("https://github.com/suninx/sun-shell/issues"),
                ),
            ],
        ),
    ]
}

/// 设置页直接使用菜单定义，避免修改快捷键时遗漏说明。
pub(in crate::app) fn shortcuts() -> Vec<super::super::settings::ShortcutGroup> {
    menus()
        .into_iter()
        .filter_map(|(group, items)| {
            let rows: Vec<_> = items
                .into_iter()
                .filter_map(|entry| {
                    let (title, shortcut) = match entry {
                        Item::Run(name, key, _) | Item::System(name, key, _) if !key.is_empty() => {
                            (name, key)
                        }
                        _ => return None,
                    };
                    let (prefix, key) = shortcut.split_at(shortcut.rfind('+').map_or(0, |i| i + 1));
                    let key = if key == "Esc" {
                        key.to_owned()
                    } else {
                        key.to_uppercase()
                    };
                    Some((title.trim_end_matches('…'), format!("{prefix}Cmd+{key}")))
                })
                .collect();
            (!rows.is_empty()).then_some((group, rows))
        })
        .collect()
}

struct Handler {
    ctx: egui::Context,
    commands: Vec<Command>,
    state: Cell<State>,
    pending: RefCell<Vec<(Command, Focus)>>,
}

impl Handler {
    fn command(&self, item: &NSMenuItem) -> Option<Command> {
        self.commands.get(item.tag() as usize).copied()
    }
}

define_class!(
    // SAFETY: NSObject 无额外继承要求。目标和所有回调都只在 AppKit 主线程使用。
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Handler]
    struct SunShellMenuTarget;

    unsafe impl NSObjectProtocol for SunShellMenuTarget {}

    unsafe impl NSMenuItemValidation for SunShellMenuTarget {
        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool {
            let handler = self.ivars();
            handler.command(item).is_some_and(|command| {
                let state = handler.state.get();
                item.setState(state.checked(command) as isize);
                if command == Command::Close {
                    let title = if matches!(state.focus, Focus::Detached(_) | Focus::Settings(_)) {
                        "关闭当前窗口"
                    } else {
                        "关闭当前标签"
                    };
                    item.setTitle(&NSString::from_str(title));
                }
                if command == Command::Editing(Edit::SelectAll) {
                    let title = if state.focus.terminal().is_some() { "全选当前屏幕" } else { "全选" };
                    item.setTitle(&NSString::from_str(title));
                }
                state.enabled(command)
            })
        }
    }

    impl SunShellMenuTarget {
        #[unsafe(method(sunShellAction:))]
        fn perform(&self, item: &NSMenuItem) {
            let handler = self.ivars();
            if let Some(command) = handler.command(item) {
                let state = handler.state.get();
                if state.enabled(command) {
                    handler.pending.borrow_mut().push((command, state.focus));
                    handler.ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            }
        }
    }
);

pub(in crate::app) struct Menu {
    target: Retained<SunShellMenuTarget>,
    pub(super) paste_to: Option<super::Uuid>,
    pub(super) settings_edit: Option<(egui::Id, Edit)>,
}

impl Menu {
    pub(in crate::app) fn install(ctx: &egui::Context) -> Self {
        let mtm = MainThreadMarker::new().expect("AppKit 菜单须在主线程创建");
        // Sun Shell 自行管理会话标签，系统合并窗口会额外产生一套无关的标签操作。
        NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
        let app = NSApplication::sharedApplication(mtm);
        install_brand_icon(&app);
        let bar = NSMenu::new(mtm);
        let mut items = Vec::new();
        let mut commands = Vec::new();
        for (name, entries) in menus() {
            let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(name));
            let top = NSMenuItem::new(mtm);
            top.setTitle(&NSString::from_str(name));
            top.setSubmenu(Some(&menu));
            bar.addItem(&top);
            for entry in entries {
                let (title, key, action) = match entry {
                    Item::Line => {
                        menu.addItem(&NSMenuItem::separatorItem(mtm));
                        continue;
                    }
                    Item::Themes => {
                        let themes = NSMenu::new(mtm);
                        let item = NSMenuItem::new(mtm);
                        item.setTitle(&NSString::from_str("软件主题"));
                        item.setSubmenu(Some(&themes));
                        menu.addItem(&item);
                        for theme in AppTheme::ALL {
                            // SAFETY: 与其他 Run 项共用同一个单参数 action 和菜单目标。
                            let choice = unsafe {
                                themes.addItemWithTitle_action_keyEquivalent(
                                    &NSString::from_str(theme.name()),
                                    Some(sel!(sunShellAction:)),
                                    &NSString::from_str(""),
                                )
                            };
                            choice.setTag(commands.len() as isize);
                            commands.push(Command::SetTheme(theme));
                            items.push(choice);
                        }
                        continue;
                    }
                    Item::Services => {
                        let services = NSMenu::new(mtm);
                        let item = NSMenuItem::new(mtm);
                        item.setTitle(&NSString::from_str("服务"));
                        item.setSubmenu(Some(&services));
                        menu.addItem(&item);
                        app.setServicesMenu(Some(&services));
                        continue;
                    }
                    Item::System(name, key, selector) => (name, key, selector),
                    Item::Run(name, key, _) => (name, key, sel!(sunShellAction:)),
                };
                let (flags, key) = equivalent(key);
                // SAFETY: 系统菜单使用 AppKit 标准单参数 action，其余绑定下方菜单目标。
                let item = unsafe {
                    menu.addItemWithTitle_action_keyEquivalent(
                        &NSString::from_str(title),
                        Some(action),
                        &NSString::from_str(key),
                    )
                };
                item.setKeyEquivalentModifierMask(flags);
                if let Item::Run(_, _, command) = entry {
                    if let Some(image) = symbol(command) {
                        item.setImage(Some(&image));
                    }
                    item.setTag(commands.len() as isize);
                    commands.push(command);
                    items.push(item);
                }
            }
            match name {
                "窗口" => app.setWindowsMenu(Some(&menu)),
                "帮助" => app.setHelpMenu(Some(&menu)),
                _ => {}
            }
        }
        let target = SunShellMenuTarget::alloc(mtm).set_ivars(Handler {
            ctx: ctx.clone(),
            commands,
            state: Cell::default(),
            pending: RefCell::default(),
        });
        // SAFETY: 调用 NSObject.init。Menu 随 SunApp 存活，保持弱引用的 action 目标有效。
        let target: Retained<SunShellMenuTarget> = unsafe { msg_send![super(target), init] };
        for item in items {
            // SAFETY: 上面只收集了 action 为 sunShellAction: 的菜单项。
            unsafe { item.setTarget(Some(&target)) };
        }
        app.setMainMenu(Some(&bar));
        Self {
            target,
            paste_to: None,
            settings_edit: None,
        }
    }

    pub(super) fn update(&self, state: State) {
        self.target.ivars().state.set(state);
    }

    pub(super) fn take(&self) -> Vec<(Command, Focus)> {
        self.target.ivars().pending.take()
    }
}

/// 让 Dock、菜单栏和 macOS 原生“关于”窗口使用与界面一致的太阳标识。
fn install_brand_icon(app: &NSApplication) {
    use objc2::AnyThread as _;

    const BRAND_ICON_PNG: &[u8] = include_bytes!("../../../assets/sun-shell-icon.png");
    let data = unsafe {
        NSData::dataWithBytes_length(BRAND_ICON_PNG.as_ptr().cast(), BRAND_ICON_PNG.len())
    };
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        image.setTemplate(false);
        // SAFETY: 传入的是刚创建且仍由当前作用域持有的 NSImage，AppKit 会保留它。
        unsafe { app.setApplicationIconImage(Some(&image)) };
        return;
    }
    if objc2::available!(macos = 11.0) {
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("sun.max.fill"),
            Some(&NSString::from_str("Sun Shell")),
        ) {
            image.setTemplate(false);
            // SAFETY: 传入的是刚创建且仍由当前作用域持有的 NSImage，AppKit 会保留它。
            unsafe { app.setApplicationIconImage(Some(&image)) };
        }
    }
}

fn equivalent(shortcut: &str) -> (Flags, &str) {
    let (extra, key) = match shortcut.split_once('+') {
        Some(("Shift", key)) => (Flags::Shift, key),
        Some(("Ctrl", key)) => (Flags::Control, key),
        Some(("Option", key)) => (Flags::Option, key),
        _ => (Flags::empty(), shortcut),
    };
    (
        Flags::Command | extra,
        if key == "Esc" { "\x1b" } else { key },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_keys_are_unique_and_include_command() {
        let mut keys = std::collections::HashSet::new();
        for (_, items) in menus() {
            for item in items {
                if let Item::Run(_, shortcut, _) | Item::System(_, shortcut, _) = item {
                    if shortcut.is_empty() {
                        continue;
                    }
                    let (flags, key) = equivalent(shortcut);
                    assert!(flags.contains(Flags::Command));
                    assert_eq!(key.chars().count(), 1);
                    assert!(keys.insert((flags.bits(), key)), "{shortcut}");
                }
            }
        }
    }
}
