//! 本地和远程截图都需要用户预览和确认。
use super::*;
use std::sync::mpsc::{Receiver, Sender};

#[derive(Default)]
pub(super) struct Screenshots {
    shot: Option<Shot>,
}
impl Screenshots {
    pub fn cancel(&mut self) {
        if let Some(Shot {
            remote: Some(req), ..
        }) = self.shot.take()
        {
            let _ = req.reply.send(Err("截图已取消".into()));
        }
    }
}

pub(super) struct Remote {
    pub path: String,
    pub conn: u64,
    pub reply: Sender<Result<Value, String>>,
}
struct Shot {
    remote: Option<Remote>,
    started: Instant,
    width: f32,
    rx: Option<Receiver<Arc<egui::ColorImage>>>,
    preview: Option<(Arc<egui::ColorImage>, egui::TextureHandle)>,
    masks: Vec<Rect>,
    from: Option<Pos2>,
}

fn masked(source: &egui::ColorImage, masks: &[Rect]) -> egui::ColorImage {
    let mut image = source.clone();
    let w = image.width();
    let h = image.height();
    for r in masks {
        let x0 = (r.min.x.clamp(0., 1.) * w as f32).floor() as usize;
        let x1 = (r.max.x.clamp(0., 1.) * w as f32).ceil() as usize;
        let y0 = (r.min.y.clamp(0., 1.) * h as f32).floor() as usize;
        let y1 = (r.max.y.clamp(0., 1.) * h as f32).ceil() as usize;
        for y in y0..y1 {
            for x in x0..x1 {
                image[(x, y)] = Color32::BLACK;
            }
        }
    }
    image
}
impl SunApp {
    pub(super) fn request_shot(&mut self, remote: Option<Remote>) {
        if self.screen_lock.visible() || self.screenshots.shot.is_some() {
            if let Some(r) = remote {
                let _ = r.reply.send(Err("当前无法截图".into()));
            }
            return;
        }
        self.screenshots.shot = Some(Shot {
            remote,
            started: Instant::now(),
            width: 1.,
            rx: None,
            preview: None,
            masks: Vec::new(),
            from: None,
        });
        self.ctx.request_repaint();
    }

    pub(super) fn screenshot_ui(&mut self, ctx: &egui::Context) {
        let Some(mut shot) = self.screenshots.shot.take() else {
            return;
        };
        if shot.started.elapsed().as_secs() >= 55 {
            if let Some(req) = shot.remote {
                let _ = req.reply.send(Err("预览超时，未保存截图".into()));
            }
            return;
        }
        if let Some(req) = &shot.remote {
            let valid = self
                .check_client(req.conn, "screenshot")
                .and_then(|_| self.check_access("screenshot", &Value::Null))
                .and_then(|_| self.mcp_settings.check_tool_allowed("screenshot"))
                .and_then(|_| self.host_decision("screenshot", &Value::Null));
            if let Err(e) = valid {
                let _ = req.reply.send(Err(e));
                return;
            }
        }
        ctx.request_repaint_after(Duration::from_secs(1));
        if shot.preview.is_none() {
            if let Some(rx) = &shot.rx {
                if let Ok(image) = rx.try_recv() {
                    let texture =
                        ctx.load_texture("preview", image.clone(), egui::TextureOptions::LINEAR);
                    shot.preview = Some((image, texture));
                }
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                shot.rx = Some(rx);
                shot.width = ctx.viewport_rect().width();
                let context = ctx.clone();
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                    egui::ScreenshotCallback::new(move |image| {
                        let _ = tx.send(image);
                        context.request_repaint();
                    }),
                ));
            }
        }
        let Some((source, tex)) = &shot.preview else {
            self.screenshots.shot = Some(shot);
            return;
        };
        let mut cancel = false;
        let mut save = false;
        let modal = egui::Modal::new(Id::unique("shot_preview")).show(ctx, |ui| {
            let viewport = ctx.viewport_rect().size();
            let size = tex.resolution_vec2();
            let scale = ((viewport.x - 90.) / size.x)
                .min((viewport.y - 240.) / size.y)
                .clamp(0.01, 1.);
            ui.set_width((size.x * scale).max(340.));
            ui.heading("截图预览");
            ui.label("拖动框选不想展示的内容。黑色区域将永久覆盖原像素。");
            if let Some(req) = &shot.remote {
                ui.label(format!("MCP #{} · {}", req.conn, req.path));
            }
            let response = ui.add(egui::Image::new((tex.id(), size * scale)).sense(Sense::drag()));
            let rect = response.rect;
            if response.drag_started() {
                shot.from = ui.input(|i| i.pointer.press_origin());
            }
            if let Some(start) = shot.from {
                if let Some(end) = ui.input(|i| i.pointer.latest_pos()) {
                    let r = Rect::from_two_pos(rect.clamp(start), rect.clamp(end));
                    ui.painter().rect_filled(r, 0., Color32::BLACK);
                    if response.drag_stopped() && r.is_positive() {
                        let rel = |p: Pos2| ((p - rect.min) / rect.size()).to_pos2();
                        shot.masks.push(Rect::from_min_max(rel(r.min), rel(r.max)));
                    }
                }
            }
            if response.drag_stopped() {
                shot.from = None;
            }
            for m in &shot.masks {
                let point = |p: Pos2| rect.min + p.to_vec2() * rect.size();
                ui.painter().rect_filled(
                    Rect::from_min_max(point(m.min), point(m.max)),
                    0.,
                    Color32::BLACK,
                );
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("撤销遮盖").clicked() {
                    shot.masks.pop();
                }
                if ui.button("取消").clicked() {
                    cancel = true;
                }
                if ui.button("确认保存 PNG").clicked() {
                    save = true;
                }
            });
        });
        if cancel || modal.should_close() {
            if let Some(req) = shot.remote {
                let _ = req.reply.send(Err("用户取消截图".into()));
            }
        } else if save {
            let path = if let Some(req) = &shot.remote {
                req.path.clone()
            } else {
                let Some(path) = rfd::FileDialog::new()
                    .add_filter("PNG", &["png"])
                    .set_file_name("sun-shell.png")
                    .save_file()
                else {
                    self.screenshots.shot = Some(shot);
                    return;
                };
                path.to_string_lossy().to_string()
            };
            let result = save_screenshot(&masked(source, &shot.masks), &path, shot.width);
            let msg = if result.is_ok() {
                "截图已保存"
            } else {
                "截图保存失败"
            };
            self.toast(msg, result.is_err());
            if let Some(req) = shot.remote {
                let _ = req.reply.send(result);
            }
        } else {
            self.screenshots.shot = Some(shot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn masks_cover_pixels_even_when_dragged_beyond_bounds() {
        let image = egui::ColorImage::filled([10, 10], Color32::WHITE);
        let result = masked(
            &image,
            &[Rect::from_min_max(
                egui::pos2(-0.1, 0.29),
                egui::pos2(0.53, 1.1),
            )],
        );
        assert_eq!(result[(5, 2)], Color32::BLACK);
        assert_eq!(result[(0, 9)], Color32::BLACK);
        assert_eq!(result[(6, 4)], Color32::WHITE);
        assert_eq!(image[(5, 2)], Color32::WHITE);
    }

    #[test]
    fn cancelled_remote_preview_never_writes_source_pixels() {
        let mut app = super::super::tests::test_app();
        let (tx, rx) = std::sync::mpsc::channel();
        let path = std::env::temp_dir().join(format!("{}.png", Uuid::new_v4()));
        app.request_shot(Some(Remote {
            conn: 1,
            reply: tx,
            path: path.to_string_lossy().to_string(),
        }));
        app.lock_app();
        assert!(rx.try_recv().unwrap().is_err());
        assert!(!path.exists());
    }

    #[test]
    fn private_frame_omits_raw_tab_terminal_and_toast() {
        use eframe::App;
        let mut app = super::super::tests::test_app();
        app.attach_tab(
            Profile::new("sensitive-name", "sensitive-host", "sensitive-user"),
            mpsc::unbounded_channel().0,
            mpsc::unbounded_channel().1,
        );
        app.tabs[0].term.process(b"sensitive-output");
        app.lock_app();
        app.toast("sensitive-path", false);
        let mut output = app.ctx.clone().run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 730.))),
                ..Default::default()
            },
            |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()),
        );
        output.textures_delta.clear();
        let debug = format!("{:?}", output.shapes);
        assert!(!debug.contains("sensitive-"));
        assert!(debug.contains("设置锁屏密码"));
        assert!(!debug.contains("主机 01"));
    }
}
