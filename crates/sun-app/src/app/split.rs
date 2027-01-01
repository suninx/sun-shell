use super::*;

#[derive(Clone, Copy)]
pub(super) struct Split {
    ids: [Uuid; 2],
    stacked: bool,
    ratio: f32,
}

impl Split {
    pub(super) fn contains(self, id: Uuid) -> bool {
        self.ids.contains(&id)
    }
    fn rects(&self, area: Rect) -> [Rect; 3] {
        let axis = usize::from(self.stacked);
        let mid = area.min[axis] + area.size()[axis] * self.ratio;
        let mut rects = [area; 3];
        rects[0].max[axis] = mid - 3.;
        rects[1].min[axis] = mid + 3.;
        rects[2].min[axis] = mid - 3.;
        rects[2].max[axis] = mid + 3.;
        rects
    }
}

impl SunApp {
    /// 顶栏从右至左布局。弹出菜单绑定到发起分屏的会话，切换标签后不会选错目标。
    pub(super) fn layout_tools(&mut self, ui: &mut Ui, active: usize) {
        let colors = theme::palette(ui.ctx());
        let id = self.tabs[active].id;
        let current = self.split.filter(|s| s.contains(id));
        let mut detach = false;
        let mut next = None;
        ui.push_id(id, |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(86., 30.),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.painter()
                        .rect_filled(ui.max_rect(), 7., colors.overlay(10));
                    ui.spacing_mut().item_spacing.x = 1.;
                    ui.add_space(3.);
                    detach =
                        terminal_bar::tool(ui, icons::pop_out, "", "移到独立窗口", None).clicked();
                    for (stacked, label) in [(true, "上下分屏"), (false, "左右分屏")] {
                        let selected = current.is_some_and(|s| s.stacked == stacked);
                        let icon = if stacked {
                            icons::split_rows
                        } else {
                            icons::split_columns
                        };
                        let response = terminal_bar::tool(
                            ui,
                            icon,
                            "",
                            label,
                            selected.then_some(colors.accent_hover),
                        );
                        let peers = self
                            .tabs
                            .iter()
                            .enumerate()
                            .filter(|(_, t)| t.id != id && !t.detached);
                        let partner = peers
                            .clone()
                            .find(|(_, t)| selected && current.is_some_and(|s| s.contains(t.id)))
                            .map(|(i, _)| i);
                        if let Some(i) = terminal_bar::tab_menu(&response, label, peers, partner) {
                            let other = self.tabs[i].id;
                            // 切换方向时保留用户原有的窗格顺序与比例。
                            let mut split =
                                current.filter(|s| s.contains(other)).unwrap_or(Split {
                                    ids: [id, other],
                                    stacked,
                                    ratio: 0.5,
                                });
                            split.stacked = stacked;
                            next = Some(split);
                        }
                    }
                    ui.add_space(2.);
                },
            )
        });
        if detach {
            self.detach(active);
        } else if current.is_some() && small_button(ui, "取消分屏", true).clicked() {
            self.split = None;
            self.tabs[active].view.focus_next = true;
        } else if next.is_some() {
            self.split = next;
            self.tabs[active].view.focus_next = true;
        }
    }

    pub(super) fn terminal_layout(&mut self, ui: &mut Ui, active: usize) {
        let colors = theme::palette(ui.ctx());
        let id = self.tabs[active].id;
        let Some(mut split) = self.split.filter(|s| s.contains(id)) else {
            let action = self.terminal_pane(ui, active, true);
            self.apply_pane_action(active, action);
            return;
        };
        let [Some(first), Some(second)] = split
            .ids
            .map(|id| self.tabs.iter().position(|t| t.id == id))
        else {
            self.split = None;
            let action = self.terminal_pane(ui, active, true);
            self.apply_pane_action(active, action);
            return;
        };
        let area = ui.available_rect_before_wrap();
        let axis = usize::from(split.stacked);
        let length = area.size()[axis];
        if length < 32. {
            return;
        }
        let divider = ui
            .interact(
                split.rects(area)[2],
                ui.scope_id().with("divider"),
                Sense::drag(),
            )
            .on_hover_cursor(if split.stacked {
                egui::CursorIcon::ResizeVertical
            } else {
                egui::CursorIcon::ResizeHorizontal
            });
        if divider.dragged() {
            if let Some(p) = divider.interact_pointer_pos() {
                split.ratio = ((p[axis] - area.min[axis]) / length).clamp(0.2, 0.8);
            }
            self.split = Some(split);
        }
        let [left, right, bar] = split.rects(area);
        ui.painter().rect_filled(
            bar,
            0.,
            if divider.hovered() || divider.dragged() {
                colors.accent
            } else {
                colors.border
            },
        );
        let panes = [(first, left), (second, right)];
        if let Some(pos) =
            ui.input(|i| i.pointer.press_origin().filter(|_| i.pointer.any_pressed()))
        {
            if let Some((idx, _)) = panes
                .iter()
                .find(|(_, rect)| rect.contains(pos) && ui.rect_contains_pointer(*rect))
            {
                self.active = Some(*idx);
            }
        }
        let mut pending = None;
        for (i, rect) in panes {
            let focused = self.active == Some(i);
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt(self.tabs[i].id)
                    .max_rect(rect),
                |ui| {
                    ui.shrink_clip_rect(rect);
                    let action = self.terminal_pane(ui, i, focused);
                    if action != terminal_bar::PaneAction::None {
                        pending = Some((i, action));
                    }
                    if focused {
                        ui.painter().rect_stroke(
                            rect,
                            0.,
                            Stroke::new(1., colors.accent),
                            StrokeKind::Inside,
                        );
                    }
                },
            );
        }
        if let Some((i, action)) = pending {
            self.apply_pane_action(i, action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{click_at, render, render_at, test_app, text_rect};
    use super::*;

    fn layout_center(shapes: &[egui::epaint::ClippedShape]) -> Pos2 {
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(r)
                    if r.rect.size() == Vec2::new(86., 30.) && r.rect.bottom() <= TOP_BAR_H =>
                {
                    Some(r.rect.center())
                }
                _ => None,
            })
            .expect("顶栏布局工具组")
    }

    #[test]
    fn layout_buttons_switch_orientation_and_keep_per_pane_actions() {
        let mut app = test_app();
        for name in ["one", "two"] {
            app.attach_tab(
                Profile::new(name, name, "u"),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
            let tab = app.tabs.last_mut().unwrap();
            tab.status = TabStatus::Connected;
            tab.mark_mcp(1, "Demo");
        }
        let ids = [app.tabs[1].id, app.tabs[0].id];
        for (stacked, offset) in [(false, -27.), (true, 0.)] {
            let button = layout_center(&render(&mut app, vec![])) + Vec2::new(offset, 0.);
            render(&mut app, click_at(button));
            let menu = render(&mut app, vec![]);
            let target = text_rect(&menu, "1  ·  one").unwrap().center();
            render(&mut app, click_at(target));
            let split = app.split.as_mut().unwrap();
            assert_eq!(split.ids, ids);
            assert_eq!(split.stacked, stacked);
            if !stacked {
                split.ratio = 0.4;
            }
            assert_eq!(split.ratio, 0.4);
        }
        let shapes = render(&mut app, vec![]);
        let pause = text_rect(&shapes, "暂停").unwrap().center();
        render(&mut app, click_at(pause));
        assert!(app.tabs[1].access == Access::Paused);
        assert!(app.tabs[0].access == Access::Open);
        let shapes = render(&mut app, vec![]);
        let cancel = text_rect(&shapes, "取消分屏").unwrap().center();
        render(&mut app, click_at(cancel));
        assert!(app.split.is_none());
        let detach = layout_center(&render(&mut app, vec![])) + Vec2::new(27., 0.);
        render(&mut app, click_at(detach));
        assert!(app.tabs[1].detached && app.active == Some(0));
    }

    #[test]
    fn narrow_window_keeps_active_tab_visible_before_layout_buttons() {
        let mut app = test_app();
        for n in 0..10 {
            app.attach_tab(
                Profile::new(format!("tab{n}"), "host", "user"),
                mpsc::unbounded_channel().0,
                mpsc::unbounded_channel().1,
            );
        }
        let shapes = render_at(&mut app, Vec2::new(980., 640.), vec![]);
        let current = text_rect(&shapes, "tab9").unwrap();
        assert!(current.right() < layout_center(&shapes).x - 43.);
        assert!(text_rect(&shapes, "tab0").is_none());
    }

    #[test]
    fn split_preserves_identity_focus_and_permissions() {
        let mut app = test_app();
        let mut inputs = Vec::new();
        for name in ["one", "two"] {
            let (tx, rx) = mpsc::unbounded_channel();
            app.attach_tab(
                Profile::new(name, name, "u"),
                tx,
                mpsc::unbounded_channel().1,
            );
            inputs.push(rx);
        }
        for tab in &mut app.tabs {
            tab.status = TabStatus::Connected;
        }
        app.tabs[0].access = Access::Revoked;
        app.tabs[1].view.focus_next = true;
        let ids = [app.tabs[0].id, app.tabs[1].id];
        app.split = Some(Split {
            ids,
            stacked: false,
            ratio: 0.4,
        });
        let size = Vec2::new(1100., 750.);
        render_at(&mut app, size, vec![]);
        render_at(&mut app, size, vec![egui::Event::Text("x".into())]);
        assert!(app.tabs[0].term.cols() < app.tabs[1].term.cols());
        let mut sent = Vec::new();
        for (i, rx) in inputs.iter_mut().enumerate() {
            while let Ok(cmd) = rx.try_recv() {
                if let SessionCommand::Input(bytes) = cmd {
                    sent.push((i, bytes));
                }
            }
        }
        assert_eq!(sent, [(1, b"x".to_vec())]);
        app.split.as_mut().unwrap().stacked = true;
        render_at(&mut app, size, vec![]);
        assert!(app.tabs[0].term.rows() < app.tabs[1].term.rows());
        app.close_tab(1);
        assert!(app.split.is_none() && app.active == Some(0));
        assert!(app.tabs[0].access == Access::Revoked);
    }
}
