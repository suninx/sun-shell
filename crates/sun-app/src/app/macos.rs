//! 原生菜单只发送意图。由主视口在下一帧核对焦点、会话和弹窗后执行。
use super::*;
use egui::{ViewportCommand, ViewportId};

mod native;
pub(super) use native::{shortcuts, Menu};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Visit(View),
    Preferences,
    Shortcuts,
    NewHost,
    Local,
    Close,
    Appearance,
    Privacy,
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
    Detached(Uuid),
    Settings,
}

#[derive(Clone, Copy, Default)]
struct State {
    focus: Focus,
    view: Option<View>,
    privacy: bool,
    modal: bool,
    editing_host: bool,
    multiple_tabs: bool,
    appearance: bool,
}

impl State {
    fn enabled(self, command: Command) -> bool {
        use Command::*;
        let main_terminal = matches!(self.focus, Focus::Main(Some(_)));
        let can_navigate = !self.privacy && !self.modal && !self.editing_host;
        match command {
            Privacy | Pause | MainWindow | Url(_) => true,
            Screenshot => !self.modal,
            Preferences | Shortcuts => !self.modal && !self.privacy,
            Visit(_) | NewHost | Local => can_navigate,
            Close if self.focus == Focus::Settings => true,
            Close => {
                !self.privacy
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
            Command::Visit(view) => !self.privacy && self.view == Some(view),
            Command::Privacy => self.privacy,
            Command::Appearance => self.appearance && !self.privacy,
            _ => false,
        }
    }
}

impl SunApp {
    fn menu_state(&self) -> State {
        let focus = if self.ctx.input(|i| i.focused) {
            let tab = self
                .active
                .and_then(|i| self.tabs.get(i))
                .filter(|t| self.view == View::Terminal && !t.detached);
            Focus::Main(tab.map(|t| t.id))
        } else if self.settings.is_some() && self.ctx.input_for(settings::viewport(), |i| i.focused)
        {
            Focus::Settings
        } else {
            self.tabs
                .iter()
                .find(|t| t.detached && self.ctx.input_for(windows::viewport(t.id), |i| i.focused))
                .map_or(Focus::None, |t| Focus::Detached(t.id))
        };
        State {
            focus,
            view: Some(self.view),
            privacy: self.privacy.enabled,
            modal: self.ctx.memory(|m| m.top_modal_layer().is_some())
                || self.password_prompt.is_some()
                || self.host_key_prompt.is_some()
                || self.mcp_auth_prompt.is_some(),
            editing_host: self.editor.is_some(),
            multiple_tabs: self.tabs.iter().filter(|t| !t.detached).nth(1).is_some(),
            appearance: self.terminal_settings_open,
        }
    }

    pub(super) fn update_menu(&self) {
        if let Some(menu) = &self.menu {
            menu.update(self.menu_state());
        }
    }

    pub(super) fn run_menu_commands(&mut self) {
        let Some(menu) = &self.menu else { return };
        for (command, focus) in menu.take() {
            self.run_command(command, focus);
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
                if !matches!(state.focus, Focus::Main(_)) {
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
            Preferences => self.open_settings(None),
            Shortcuts => self.open_settings(Some(settings::Page::Shortcuts)),
            Privacy => self.toggle_privacy(),
            Pause => self.pause_all(),
            Url(url) => {
                if !native::open_url(url) {
                    self.toast("无法打开浏览器", true);
                }
            }
            // 原生菜单跟踪期间会话可能已经被关闭。绝不按旧下标操作新标签。
            _ if state.focus != focus => {}
            Close if focus == Focus::Settings => self.settings = None,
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
                        } else if let Some(i) = self.active {
                            self.tabs[i].view.focus_next = true;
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
    fn modal_and_privacy_protect_sessions_but_keep_emergency_actions() {
        for state in [
            State {
                modal: true,
                ..Default::default()
            },
            State {
                privacy: true,
                ..Default::default()
            },
        ] {
            let state = State {
                focus: Focus::Main(Some(Uuid::new_v4())),
                ..state
            };
            for command in [Close, Detach, Local, Visit(View::Logs)] {
                assert!(!state.enabled(command));
            }
            assert!(state.enabled(Pause) && state.enabled(Privacy));
        }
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
