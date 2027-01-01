//! 原生菜单只发送意图。由主视口在下一帧核对焦点、会话和弹窗后执行。
use super::*;
use egui::{ViewportCommand, ViewportId};

mod native;
pub(super) use native::{shortcuts, Menu};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Visit(View),
    Editing(Edit),
    Preferences,
    Shortcuts,
    NewHost,
    Local,
    Close,
    Appearance,
    SetTheme(AppTheme),
    Lock,
    Screenshot,
    Pause,
    MainWindow,
    Previous,
    Next,
    Detach,
    Reattach,
    Url(&'static str),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Focus {
    #[default]
    None,
    Main(Option<Uuid>),
    Text(Id),
    Detached(Uuid),
    Settings(Option<Id>),
}

impl Focus {
    fn terminal(self) -> Option<Uuid> {
        match self {
            Self::Main(id) => id,
            Self::Detached(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
}

impl Edit {
    fn text_event(self) -> Option<egui::Event> {
        use egui::{Event, Key, Modifiers};
        let key = match self {
            Self::Copy => return Some(Event::Copy),
            Self::Cut => return Some(Event::Cut),
            Self::Paste => return native::paste(),
            Self::SelectAll => Key::A,
            Self::Undo | Self::Redo => Key::Z,
            Self::Delete => Key::Delete,
        };
        Some(Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers {
                command: self != Self::Delete,
                mac_cmd: self != Self::Delete,
                shift: self == Self::Redo,
                ..Default::default()
            },
        })
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    focus: Focus,
    view: Option<View>,
    locked: bool,
    modal: bool,
    editing_host: bool,
    selected: bool,
    terminal_input: bool,
    multiple_tabs: bool,
    appearance: bool,
    theme: AppTheme,
}

impl State {
    fn enabled(self, command: Command) -> bool {
        use Command::*;
        let main_terminal = matches!(self.focus, Focus::Main(Some(_)));
        let can_navigate = !self.locked && !self.modal && !self.editing_host;
        match command {
            Lock | Pause | MainWindow | Url(_) => true,
            Editing(edit)
                if matches!(
                    (self.locked, self.focus),
                    (true, Focus::Text(_)) | (false, Focus::Settings(Some(_)))
                ) =>
            {
                matches!(edit, Edit::Paste | Edit::SelectAll)
            }
            Editing(edit) if !self.locked && matches!(self.focus, Focus::Text(_)) => match edit {
                Edit::Copy | Edit::Cut | Edit::Delete => self.selected,
                _ => true,
            },
            Editing(edit) if !self.locked && !self.modal && self.focus.terminal().is_some() => {
                match edit {
                    Edit::Copy => self.selected,
                    Edit::SelectAll => true,
                    Edit::Paste => self.terminal_input,
                    _ => false,
                }
            }
            Editing(_) => false,
            Screenshot => !self.modal && !self.locked,
            Preferences | Shortcuts | SetTheme(_) => !self.modal && !self.locked,
            Visit(_) | NewHost | Local => can_navigate,
            Close if matches!(self.focus, Focus::Settings(_)) => true,
            Close => {
                !self.locked
                    && !self.modal
                    && (main_terminal || matches!(self.focus, Focus::Detached(_)))
            }
            Appearance | Detach => can_navigate && main_terminal,
            Previous | Next => can_navigate && main_terminal && self.multiple_tabs,
            Reattach => can_navigate && matches!(self.focus, Focus::Detached(_)),
        }
    }

    fn checked(self, command: Command) -> bool {
        match command {
            Command::Visit(view) => !self.locked && self.view == Some(view),
            Command::Lock => self.locked,
            Command::SetTheme(theme) => self.theme == theme,
            Command::Appearance => self.appearance && !self.locked,
            _ => false,
        }
    }
}

impl SunApp {
    fn menu_state(&self) -> State {
        let mut selected = false;
        let mut terminal_input = false;
        let focus = if self.ctx.input(|i| i.focused) {
            let text = self.ctx.memory(|m| m.focused()).and_then(|id| {
                egui::text_edit::TextEditState::load(&self.ctx, id).map(|state| (id, state))
            });
            if let Some((id, state)) = text {
                selected = state.cursor.char_range().is_some_and(|r| !r.is_empty());
                Focus::Text(id)
            } else {
                let tab = self
                    .active
                    .and_then(|i| self.tabs.get(i))
                    .filter(|t| self.view == View::Terminal && !t.detached);
                Focus::Main(tab.map(|t| t.id))
            }
        } else if self.settings.is_some() && self.ctx.input_for(settings::viewport(), |i| i.focused)
        {
            Focus::Settings(self.screen_lock.settings_field())
        } else {
            self.tabs
                .iter()
                .find(|t| t.detached && self.ctx.input_for(windows::viewport(t.id), |i| i.focused))
                .map_or(Focus::None, |t| Focus::Detached(t.id))
        };
        if let Some(id) = focus.terminal() {
            if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
                selected = tab.view.has_selection();
                terminal_input =
                    tab.view.focused && tab.status == TabStatus::Connected && !tab.just_reconnected;
            }
        }
        State {
            selected,
            terminal_input,
            focus,
            view: Some(self.view),
            locked: self.screen_lock.visible(),
            modal: self.ctx.memory(|m| m.top_modal_layer().is_some())
                || self.password_prompt.is_some()
                || self.host_key_prompt.is_some()
                || self.mcp_auth_prompt.is_some(),
            editing_host: self.editor.is_some(),
            multiple_tabs: self.tabs.iter().filter(|t| !t.detached).nth(1).is_some(),
            appearance: self.terminal_settings_open,
            theme: self.app_theme,
        }
    }

    pub(super) fn update_menu(&self) {
        if let Some(menu) = &self.menu {
            menu.update(self.menu_state());
        }
    }

    pub(super) fn run_menu_commands(&mut self) {
        let Some(menu) = &mut self.menu else { return };
        // 上一帧没有绘制目标窗格时丢弃请求，不能把粘贴延迟到重连或下一次切换。
        menu.paste_to = None;
        menu.settings_edit = None;
        for (command, focus) in menu.take() {
            self.run_command(command, focus);
        }
    }

    fn edit_focused(&mut self, focus: Focus, edit: Edit) {
        if let Focus::Settings(Some(id)) = focus {
            if let Some(menu) = &mut self.menu {
                menu.settings_edit = Some((id, edit));
            }
            return;
        }
        if let Focus::Text(_) = focus {
            if let Some(event) = edit.text_event() {
                self.ctx.input_mut(|i| i.events.push(event));
            }
            return;
        }
        let Some(id) = focus.terminal() else { return };
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        match edit {
            Edit::SelectAll => tab.view.select_screen(&tab.term),
            Edit::Copy => {
                // 菜单复制没有选区时不应向 Shell 发送中断。
                if let Some(text) = tab.view.take_selection(&tab.term) {
                    self.ctx.copy_text(text);
                }
            }
            Edit::Paste => {
                if let Some(menu) = &mut self.menu {
                    menu.paste_to = Some(id);
                }
            }
            _ => {}
        }
    }

    // 设置窗口有独立的输入队列。在该窗口绘制时再次检查目标，避免密码进入主窗口。
    pub(super) fn edit_settings(&mut self, ctx: &egui::Context) {
        let Some((id, edit)) = self.menu.as_mut().and_then(|m| m.settings_edit.take()) else {
            return;
        };
        if self.settings == Some(settings::Page::Lock)
            && ctx.input(|i| i.focused)
            && ctx.memory(|m| m.has_focus(id))
        {
            if let Some(event) = edit.text_event() {
                ctx.input_mut(|i| i.events.push(event));
            }
        }
    }

    /// 独立终端和主窗口有各自的输入队列。只在绘制目标窗格时投递粘贴事件，
    /// 沿用终端的换行转换、括号粘贴和人工输入暂停 AI 的逻辑。
    pub(super) fn menu_paste(&mut self, ctx: &egui::Context, i: usize) {
        let Some(menu) = &mut self.menu else { return };
        let tab = &self.tabs[i];
        if menu.paste_to == Some(tab.id) {
            menu.paste_to = None;
            if tab.view.focused
                && ctx.input(|i| i.focused)
                && !tab.just_reconnected
                && tab.status == TabStatus::Connected
            {
                if let Some(event) = native::paste() {
                    ctx.input_mut(|i| i.events.push(event));
                }
            }
        }
    }

    fn show_main_window(&self) {
        self.ctx
            .send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Minimized(false));
        self.ctx
            .send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
    }

    fn run_command(&mut self, command: Command, focus: Focus) {
        use Command::*;
        let state = self.menu_state();
        if !state.enabled(command) {
            return;
        }
        match command {
            Visit(_) | NewHost | Local | MainWindow | Screenshot => {
                if !matches!(state.focus, Focus::Main(_) | Focus::Text(_)) {
                    self.show_main_window();
                }
                match command {
                    Visit(view) => self.visit(view),
                    NewHost => self.open_editor(ProfileEditor::new()),
                    Local => self.open_local(),
                    Screenshot => self.request_shot(None),
                    _ => {}
                }
            }
            SetTheme(theme) => self.app_theme = theme,
            Preferences => self.open_settings(None),
            Shortcuts => self.open_settings(Some(settings::Page::Shortcuts)),
            Lock => self.lock_app(),
            Pause => self.pause_all(),
            Url(url) => {
                if !native::open_url(url) {
                    self.toast("无法打开浏览器", true);
                }
            }
            // 原生菜单跟踪期间会话可能已经被关闭。绝不按旧下标操作新标签。
            _ if state.focus != focus => {}
            Editing(edit) => self.edit_focused(focus, edit),
            Close if matches!(focus, Focus::Settings(_)) => {
                self.settings = None;
                self.screen_lock.clear_form();
            }
            Appearance => self.toggle_appearance(),
            Previous | Next => {
                let Some(index) = self.active else { return };
                let n = self.tabs.len();
                if let Some(i) = (1..n)
                    .map(|step| (index + if command == Next { step } else { n - step }) % n)
                    .find(|&i| !self.tabs[i].detached)
                {
                    self.focus_session(i);
                }
            }
            Close | Detach | Reattach => {
                let (Focus::Main(Some(id)) | Focus::Detached(id)) = focus else {
                    return;
                };
                let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
                    return;
                };
                match command {
                    Detach => self.detach(i),
                    Reattach => self.reattach(i),
                    _ => {
                        self.close_tab(i);
                        if matches!(focus, Focus::Detached(_)) {
                            self.show_main_window();
                        }
                        if self.view == View::Terminal {
                            if let Some(i) = self.active {
                                self.tabs[i].view.focus_next = true;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_app;
    use super::Command::*;
    use super::*;

    #[test]
    fn navigation_does_not_connect_or_discard_a_draft() {
        let mut app = test_app();
        let focus = app.menu_state().focus;
        app.run_command(Visit(View::Sftp), focus);
        assert_eq!(app.view, View::Sftp);
        assert!(app.sftp_session.is_none());
        app.run_command(NewHost, focus);
        app.editor.as_mut().unwrap().working.name = "草稿".into();
        for command in [Visit(View::Workspace), NewHost, Local] {
            app.run_command(command, focus);
        }
        assert_eq!(app.view, View::Hosts);
        assert_eq!(app.editor.unwrap().working.name, "草稿");
        assert!(app.tabs.is_empty());
    }

    #[test]
    fn software_theme_menu_checks_only_the_current_choice_and_respects_lock() {
        let mut app = test_app();
        for theme in AppTheme::ALL {
            app.run_command(SetTheme(theme), Focus::None);
            let state = app.menu_state();
            for choice in AppTheme::ALL {
                assert_eq!(state.checked(SetTheme(choice)), choice == theme);
            }
        }
        app.lock_app();
        app.run_command(SetTheme(AppTheme::ModernDark), Focus::None);
        assert_eq!(app.app_theme, AppTheme::GlassLight);
    }

    #[test]
    fn modal_and_locked_protect_sessions_but_keep_emergency_actions() {
        for state in [
            State {
                modal: true,
                ..Default::default()
            },
            State {
                locked: true,
                ..Default::default()
            },
        ] {
            let state = State {
                focus: Focus::Main(Some(Uuid::new_v4())),
                ..state
            };
            for command in [
                Close,
                Detach,
                Local,
                Visit(View::Logs),
                SetTheme(AppTheme::GlassLight),
                Editing(Edit::SelectAll),
                Editing(Edit::Paste),
            ] {
                assert!(!state.enabled(command));
            }
            assert!(!state.enabled(Screenshot));
            assert!(state.enabled(Pause) && state.enabled(Lock));
        }
    }

    #[test]
    fn password_edit_commands_only_allow_paste_and_select_all_in_the_focused_field() {
        let id = Id::unique("password");
        for (focus, locked, editable) in [
            (Focus::Text(id), true, true),
            (Focus::Settings(Some(id)), false, true),
            (Focus::Settings(None), false, false),
            (Focus::Settings(Some(id)), true, false),
            (Focus::Main(Some(Uuid::new_v4())), true, false),
            (Focus::Detached(Uuid::new_v4()), true, false),
        ] {
            let state = State {
                focus,
                locked,
                selected: true,
                terminal_input: true,
                ..Default::default()
            };
            for edit in [Edit::Paste, Edit::SelectAll] {
                assert_eq!(state.enabled(Editing(edit)), editable);
            }
            for edit in [Edit::Undo, Edit::Redo, Edit::Cut, Edit::Copy, Edit::Delete] {
                assert!(!state.enabled(Editing(edit)));
            }
        }
    }

    #[test]
    fn edit_commands_follow_the_focused_text_field() {
        let mut app = test_app();
        let id = Id::unique("menu_text");
        let mut text = String::from("菜单 test");
        let frame = |app: &mut SunApp, text: &mut String, command: Option<(Edit, Id)>| {
            let mut output = app.ctx.clone().run_ui(egui::RawInput::default(), |ui| {
                if let Some((edit, target)) = command {
                    app.run_command(Editing(edit), Focus::Text(target));
                }
                ui.add(egui::TextEdit::singleline(text).id(id))
                    .request_focus();
            });
            output.textures_delta.clear();
            output.platform_output.commands
        };
        frame(&mut app, &mut text, None);
        assert_eq!(app.menu_state().focus, Focus::Text(id));
        frame(&mut app, &mut text, Some((Edit::SelectAll, id)));
        assert!(app.menu_state().enabled(Editing(Edit::Cut)));
        frame(&mut app, &mut text, Some((Edit::Delete, id.with("old"))));
        assert_eq!(text, "菜单 test");
        let commands = frame(&mut app, &mut text, Some((Edit::Cut, id)));
        assert!(commands
            .iter()
            .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(s) if s == "菜单 test")));
        assert!(text.is_empty());
        assert!(!app.menu_state().enabled(Editing(Edit::Copy)));
        frame(&mut app, &mut text, Some((Edit::Undo, id)));
        assert_eq!(text, "菜单 test");
        frame(&mut app, &mut text, Some((Edit::Redo, id)));
        assert!(text.is_empty());
    }

    #[test]
    fn terminal_commands_require_the_original_session_and_live_input() {
        let mut app = test_app();
        app.ctx.input_mut(|i| i.focused = true);
        for name in ["one", "two"] {
            app.attach_tab(
                Profile::new(name, name, "me"),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
        }
        let focus = app.menu_state().focus;
        assert!(!app.menu_state().enabled(Editing(Edit::Paste)));
        app.tabs[1].status = TabStatus::Connected;
        assert!(!app.menu_state().enabled(Editing(Edit::Paste)));
        app.tabs[1].view.focused = true;
        assert!(app.menu_state().enabled(Editing(Edit::Paste)));
        app.tabs[1].just_reconnected = true;
        assert!(!app.menu_state().enabled(Editing(Edit::Paste)));
        assert!(!app.menu_state().enabled(Editing(Edit::Copy)));
        app.tabs[1].term.process("一行\r\nsecond".as_bytes());
        app.run_command(Editing(Edit::SelectAll), focus);
        assert!(app.menu_state().enabled(Editing(Edit::Copy)));
        assert!(!app.menu_state().enabled(Editing(Edit::Cut)));
        app.focus_session(0);
        app.run_command(Editing(Edit::SelectAll), focus);
        assert!(!app.tabs[0].view.has_selection());
        let tab = &mut app.tabs[1];
        assert_eq!(
            tab.view.take_selection(&tab.term).as_deref(),
            Some("一行\nsecond")
        );
        assert!(!tab.view.has_selection());
    }

    #[test]
    fn disabled_clipboard_shortcuts_never_interrupt_the_shell() {
        use super::super::tests::render;
        let mut app = test_app();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (_events_tx, events_rx) = mpsc::unbounded_channel();
        app.attach_tab(Profile::new("one", "one", "me"), tx, events_rx);
        app.tabs[0].status = TabStatus::Connected;
        app.focus_session(0);
        render(&mut app, vec![]);
        assert!(app.tabs[0].view.focused);
        app.run_command(Appearance, app.menu_state().focus);
        render(&mut app, vec![egui::Event::Copy, egui::Event::Cut]);
        assert!(app.tabs[0].view.focused);
        while let Ok(cmd) = rx.try_recv() {
            assert!(!matches!(cmd, SessionCommand::Input(_)));
        }
        render(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
        );
        assert!(matches!(rx.try_recv(), Ok(SessionCommand::Input(bytes)) if bytes == [3]));
    }

    #[test]
    fn main_terminal_recovers_focus_after_detach_and_cancelling_lock_setup() {
        use super::super::tests::render;
        let mut app = test_app();
        for name in ["one", "two"] {
            app.attach_tab(
                Profile::new(name, name, "me"),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
        }
        app.focus_session(1);
        render(&mut app, vec![]);
        app.run_command(Detach, app.menu_state().focus);
        assert!(app.tabs[1].detached && app.tabs[0].view.focus_next);
        app.close_tab(1);
        render(&mut app, vec![]);
        assert!(app.tabs[0].view.focused);
        app.run_command(Lock, app.menu_state().focus);
        render(&mut app, vec![]);
        assert!(app.screen_lock.visible());
        render(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        render(&mut app, vec![]);
        assert!(!app.screen_lock.visible() && app.tabs[0].view.focused);
    }

    #[test]
    fn cycling_skips_windows_and_close_follows_the_original_session() {
        let mut app = test_app();
        for name in ["a", "b", "c"] {
            app.attach_tab(
                Profile::new(name, name, "user"),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
        }
        app.ctx.input_mut(|i| i.focused = true);
        app.tabs[1].detached = true;
        let focus = app.menu_state().focus;
        app.run_command(Next, focus);
        assert_eq!(app.active, Some(0));
        app.run_command(Close, focus);
        assert_eq!(app.tabs.len(), 3);
        app.run_command(Previous, app.menu_state().focus);
        assert_eq!(app.active, Some(2));
        app.run_command(Close, focus);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, Some(0));
        app.run_command(Visit(View::Sftp), app.menu_state().focus);
        app.run_command(Close, app.menu_state().focus);
        assert_eq!(app.tabs.len(), 2);
    }
}
