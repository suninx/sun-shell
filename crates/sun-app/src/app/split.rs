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
    pub(super) fn terminal_layout(&mut self, ui: &mut Ui, active: usize) {
        let id = self.tabs[active].id;
        let mut detach = false;
        ui.horizontal_wrapped(|ui| {
            for (stacked, label) in [(false, "左右分屏"), (true, "上下分屏")] {
                ui.menu_button(label, |ui| {
                    if self.tabs.iter().filter(|t| !t.detached).count() == 1 {
                        ui.weak("请先打开第二个终端标签");
                    }
                    for (i, tab) in self
                        .tabs
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| t.id != id && !t.detached)
                    {
                        if ui
                            .button(format!("{} · {}", i + 1, tab_title(tab)))
                            .clicked()
                        {
                            self.split = Some(Split {
                                ids: [id, tab.id],
                                stacked,
                                ratio: 0.5,
                            });
                            ui.close();
                        }
                    }
                });
            }
            detach = ui.button("移到独立窗口").clicked();
            if self.split.is_some_and(|s| s.contains(id)) && ui.button("取消分屏").clicked() {
                self.split = None;
                self.tabs[active].view.focus_next = true;
            }
        });
        if detach {
            self.detach(active);
            return;
        }
        let Some(mut split) = self.split.filter(|s| s.contains(id)) else {
            return self.terminal_pane(ui, active, true);
        };
        let [Some(first), Some(second)] = split
            .ids
            .map(|id| self.tabs.iter().position(|t| t.id == id))
        else {
            self.split = None;
            return self.terminal_pane(ui, active, true);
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
                Palette::ACCENT
            } else {
                Palette::BORDER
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
        let mut close = None;
        for (i, rect) in panes {
            let focused = self.active == Some(i);
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt(self.tabs[i].id)
                    .max_rect(rect),
                |ui| {
                    ui.shrink_clip_rect(rect);
                    ui.horizontal(|ui| {
                        if ui.small_button("×").on_hover_text("关闭此会话").clicked() {
                            close = Some(i);
                        }
                        if ui
                            .selectable_label(focused, tab_title(&self.tabs[i]))
                            .clicked()
                        {
                            self.tabs[i].view.focus_next = true;
                            self.active = Some(i);
                        }
                    });
                    self.terminal_pane(ui, i, focused);
                    if focused {
                        ui.painter().rect_stroke(
                            rect,
                            0.,
                            Stroke::new(1., Palette::ACCENT),
                            StrokeKind::Inside,
                        );
                    }
                },
            );
        }
        if let Some(i) = close {
            self.close_tab(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{render_at, test_app};
    use super::*;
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
