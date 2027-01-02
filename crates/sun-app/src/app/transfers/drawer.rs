//! 底栏始终占用同样的高度，只有用户展开明细时才向上增加一个固定的滚动区。
use super::*;
use crate::sftp_panel::{format_size, Progress};

const BAR: f32 = 44.;
const ROW: f32 = 36.;
const SPEED_WIDTH: f32 = 104.;

impl SftpSession {
    pub(in crate::app) fn transfer_panel(&mut self, ui: &mut Ui) {
        let colors = theme::palette(ui.ctx());
        let speed = self.panel.bytes_per_second(Instant::now()).map(|rate| {
            // 网络停顿时不会有新进度事件，仍要把过期读数更新为零。
            if rate > 0 {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
            format!("{}/s", format_size(rate))
        });
        let expanded = self.transfers.expanded;
        let extra = if expanded {
            (ui.available_height() * 0.27 / ROW).round().clamp(4., 6.) * ROW
        } else {
            0.
        };
        egui::Panel::bottom("sftp_transfers")
            .resizable(false)
            .exact_size(BAR + extra)
            .show_separator_line(false)
            .frame(Frame::new().fill(colors.bg_panel))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                if expanded {
                    self.transfers.rows(
                        ui,
                        extra,
                        &self.panel,
                        self.status == TabStatus::Connected,
                        speed.as_deref(),
                    );
                }
                self.transfers.bar(ui, &self.panel, speed.as_deref());
                self.transfers.reports(ui);
            });
    }
}

fn cell(p: &Painter, rect: Rect, text: &str, color: Color32) {
    if rect.width() < 1. {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.replace(['\r', '\n'], " "),
        theme::font_medium(12.),
        color,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let galley = p.layout_job(job);
    p.galley(
        Pos2::new(rect.left(), rect.center().y - galley.size().y / 2.),
        galley,
        color,
    );
}

fn span(r: Rect, start: f32, end: f32) -> Rect {
    Rect::from_min_max(Pos2::new(start, r.top()), Pos2::new(end, r.bottom()))
}

fn draw_speed(p: &Painter, right: f32, y: f32, speed: Option<&str>) {
    let colors = theme::palette(p.ctx());
    p.text(
        Pos2::new(right, y),
        Align2::RIGHT_CENTER,
        speed.unwrap_or("—"),
        theme::font_medium(12.),
        if speed.is_some() {
            colors.cyan
        } else {
            colors.text_sub
        },
    );
}

fn divider(p: &Painter, rect: Rect) {
    let colors = theme::palette(p.ctx());
    p.hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1., colors.border),
    );
}

/// 单文件按字节计。目录按处理的条目计，当前文件的部分进度也计入其中。
struct Meter {
    fraction: Option<f32>,
    detail: String,
}

impl Meter {
    fn current(file: Option<&Progress>, folder: Option<(usize, Option<usize>)>) -> Self {
        let ratio = file
            .filter(|p| p.total > 0)
            .map(|p| (p.done as f32 / p.total as f32).clamp(0., 1.));
        if let Some((processed, total)) = folder {
            return if let Some(total) = total {
                let part = if file.is_some_and(|p| p.verifying) {
                    0.
                } else {
                    ratio.unwrap_or_default()
                };
                Self {
                    fraction: Some(((processed as f32 + part) / total.max(1) as f32).min(1.)),
                    detail: format!("{processed} / {total} 项"),
                }
            } else {
                Self {
                    fraction: None,
                    detail: format!("已扫描 {processed} 项"),
                }
            };
        }
        let detail = match file {
            Some(p) if p.total > 0 => format!("{} / {}", format_size(p.done), format_size(p.total)),
            Some(p) => format!("已传 {}", format_size(p.done)),
            None => String::new(),
        };
        Self {
            fraction: ratio,
            detail,
        }
    }

    fn draw(&self, ui: &Ui, area: Rect, compact: bool) {
        let colors = theme::palette(ui.ctx());
        let p = ui.painter_at(area);
        let right = area.right() - if compact { 0. } else { 150. };
        let width = (right - 54. - area.left()).max(1.);
        let track = Rect::from_min_size(
            Pos2::new(area.left(), area.center().y - 3.),
            Vec2::new(width, 6.),
        );
        p.rect_filled(track, 3., colors.border_strong);
        if let Some(frac) = self.fraction {
            if frac > 0. {
                p.rect_filled(
                    span(track, track.left(), track.left() + width * frac),
                    3.,
                    colors.accent,
                );
            }
            let percent = (frac * 100.).floor() as u32;
            p.text(
                Pos2::new(right, area.center().y),
                Align2::RIGHT_CENTER,
                format!("{percent}%"),
                theme::font_semibold(12.),
                colors.text,
            );
        } else {
            let t = ui.input(|i| (i.time * 3.).sin() as f32);
            let x = track.left() + (t + 1.) * width * 0.34;
            p.rect_filled(span(track, x, x + width * 0.32), 3., colors.accent);
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        if !compact {
            cell(
                &p,
                span(area, right + 18., area.right()),
                &self.detail,
                colors.text_dim,
            );
        }
    }
}

impl Job {
    fn status(&self, colors: &theme::Palette) -> (&'static str, Color32) {
        match &self.state {
            State::Waiting => ("等待中", colors.text_sub),
            State::Scanned(_) => ("待确认", colors.amber),
            State::Running(_, flag, _) if flag.load(Ordering::Relaxed) => {
                ("正在取消", colors.amber)
            }
            State::Running(_, _, true) => ("扫描中", colors.cyan),
            State::Running(..) => ("传输中", colors.cyan),
            State::Finished => ("已完成", colors.green),
            State::Cancelled => ("已取消", colors.text_sub),
            State::Failed(_) => ("失败", colors.red),
        }
    }

    fn info(&self) -> (&'static str, String, String) {
        match &self.cmd {
            SftpCommand::ScanFolder(root) => {
                let name = basename(&root.remote).to_owned();
                if root.upload {
                    ("上传", name, parent_remote(&root.remote))
                } else {
                    (
                        "下载",
                        name,
                        root.local
                            .parent()
                            .unwrap_or(&root.local)
                            .display()
                            .to_string(),
                    )
                }
            }
            SftpCommand::Upload {
                local, remote_dir, ..
            } => (
                "上传",
                local
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                remote_dir.clone(),
            ),
            SftpCommand::Download { remote, local, .. } => (
                "下载",
                basename(remote).to_owned(),
                local.parent().unwrap_or(local).display().to_string(),
            ),
            _ => unreachable!(),
        }
    }

    fn actions(&mut self, ui: &mut Ui, enabled: bool) {
        ui.spacing_mut().item_spacing.x = 6.;
        if self.active() && small_button(ui, "取消", true).clicked() {
            self.cancel();
        }
        if self.report.is_some() && small_button(ui, "详情", true).clicked() {
            self.details = true;
        }
        if enabled
            && matches!(self.state, State::Failed(_) | State::Cancelled)
            && small_button(ui, "重试", true)
                .on_hover_text("若有断点，先校验再续传")
                .clicked()
        {
            self.retry(false);
        }
        if enabled
            && matches!(self.state, State::Failed(_))
            && small_button(ui, "从头传输", true)
                .on_hover_text("放弃旧断点，重新传输")
                .clicked()
        {
            self.retry(true);
        }
    }
}

impl Queue {
    fn bar(&mut self, ui: &mut Ui, panel: &SftpPanel, speed: Option<&str>) {
        let colors = theme::palette(ui.ctx());
        let (r, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), BAR), Sense::click());
        let p = ui.painter_at(r);
        let y = r.center().y;
        let x = r.left() + 18.;
        let end = r.right() - 18.;
        if response.hovered() {
            p.rect_filled(r, 0., colors.overlay(5));
        }
        divider(&p, r);
        let running = self
            .jobs
            .iter()
            .find(|j| matches!(j.state, State::Running(..)));
        // 控制接口也能发起传输。等待中的桌面任务不要借用其他操作的进度。
        let active = if panel.progress.is_some() {
            running
        } else {
            running.or_else(|| self.jobs.iter().find(|j| j.active()))
        };
        let n = self.jobs.len();
        let remaining = self.jobs.iter().filter(|j| j.active()).count();
        let failed = self
            .jobs
            .iter()
            .filter(|j| matches!(j.state, State::Failed(_)))
            .count();
        let done = self
            .jobs
            .iter()
            .filter(|j| matches!(j.state, State::Finished))
            .count();
        let accent = if active.is_some() {
            colors.accent_hover
        } else {
            colors.text_sub
        };
        for (dx, dir) in [(4., -1.), (12., 1.)] {
            p.arrow(
                Pos2::new(x + dx, y - dir * 6.),
                Vec2::new(0., dir * 12.),
                Stroke::new(1.6, accent),
            );
        }
        p.text(
            Pos2::new(x + 26., y),
            Align2::LEFT_CENTER,
            "传输队列",
            theme::font_semibold(13.),
            colors.text,
        );
        if n > 0 {
            let badge = Rect::from_center_size(Pos2::new(x + 101., y), Vec2::new(32., 19.));
            p.rect_filled(badge, 6., colors.bg_btn_muted);
            p.text(
                badge.center(),
                Align2::CENTER_CENTER,
                if n > 999 {
                    "999+".into()
                } else {
                    n.to_string()
                },
                theme::font_semibold(11.),
                colors.text_dim,
            );
        }
        p.vline(
            x + 130.,
            y - 8. ..=y + 8.,
            Stroke::new(1., colors.border_strong),
        );
        let start = x + 148.;
        let right = end - 76.;
        let stats = span(r, right - 92., right);
        let mut response = response;
        if active.is_some() || panel.progress.is_some() {
            let (title, color) = if let Some(j) = active {
                let (action, name, _) = j.info();
                let (state, color) = j.status(&colors);
                let verb = match &j.state {
                    State::Running(_, cancel, false) if !cancel.load(Ordering::Relaxed) => {
                        if panel.progress.as_ref().is_some_and(|p| p.verifying) {
                            "校验断点".into()
                        } else {
                            format!("{action}中")
                        }
                    }
                    _ => state.to_string(),
                };
                (format!("{verb}  ·  {name}"), color)
            } else {
                (panel.progress.as_ref().unwrap().label.clone(), colors.cyan)
            };
            let meter = Meter::current(
                panel.progress.as_ref(),
                active.and_then(|j| j.folder_progress),
            );
            let meter_end = stats.left() - SPEED_WIDTH;
            let meter_x = (start + (r.width() * 0.28).min(410.)).min(meter_end - 310.);
            cell(&p, span(r, start, meter_x - 20.), &title, color);
            meter.draw(ui, span(r, meter_x, meter_end), false);
            if speed.is_some() {
                draw_speed(&p, stats.left() - 24., y, speed);
            }
            let waiting = remaining.saturating_sub(usize::from(active.is_some()));
            let count = if failed > 0 {
                format!("失败 {failed}")
            } else if waiting > 0 {
                format!("等待 {waiting}")
            } else if n == 0 {
                String::new()
            } else {
                format!("完成 {done}/{n}")
            };
            cell(
                &p,
                stats,
                &count,
                if failed > 0 {
                    colors.red
                } else {
                    colors.text_dim
                },
            );
        } else {
            // 清空桌面历史后恢复拖放提示，保留控制接口读回的操作结果和目录错误。
            let cleared =
                n == 0 && self.cleared_at == Some(panel.op_seq) && !panel.operation_pending;
            let error = panel
                .error
                .as_deref()
                .filter(|e| !cleared || Some(*e) != panel.op_error.as_deref());
            let (msg, color) = match (error, panel.status.as_deref()) {
                (Some(sftp::CANCELLED), _) => ("传输已取消", colors.text_dim),
                (Some(e), _) => (e, colors.red),
                (_, Some(s)) if !cleared => (s, colors.text_dim),
                _ if n == 0 => ("拖到另一侧上传或下载", colors.text_sub),
                _ => ("传输已结束", colors.text_dim),
            };
            cell(
                &p,
                span(r, start, right - if n > 0 { 250. } else { 14. }),
                msg,
                color,
            );
            if error.is_some() {
                response = response.on_hover_text(msg);
            }
            if n > 0 {
                let mut counts = vec![format!("已完成 {done}")];
                if failed > 0 {
                    counts.push(format!("失败 {failed}"));
                }
                if done + failed < n {
                    counts.push(format!("已取消 {}", n - done - failed));
                }
                p.text(
                    Pos2::new(right - 14., y),
                    Align2::RIGHT_CENTER,
                    counts.join("    "),
                    theme::font_medium(12.),
                    if failed > 0 {
                        colors.red
                    } else if done == n {
                        colors.green
                    } else {
                        colors.text_dim
                    },
                );
            }
        }
        let action = if self.expanded { "收起" } else { "展开" };
        let color = if response.hovered() {
            colors.text
        } else {
            colors.text_dim
        };
        p.text(
            Pos2::new(end - 22., y),
            Align2::RIGHT_CENTER,
            action,
            theme::font_medium(12.),
            color,
        );
        let dy = if self.expanded { 2. } else { -2. };
        p.add(egui::Shape::line(
            vec![
                Pos2::new(end - 12., y - dy),
                Pos2::new(end - 7., y + dy),
                Pos2::new(end - 2., y - dy),
            ],
            Stroke::new(1.6, color),
        ));
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.expanded = !self.expanded;
            self.focus_current = self.expanded;
            ui.request_repaint();
        }
    }

    fn rows(
        &mut self,
        ui: &mut Ui,
        height: f32,
        panel: &SftpPanel,
        connected: bool,
        speed: Option<&str>,
    ) {
        let colors = theme::palette(ui.ctx());
        let (head, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
        let p = ui.painter_at(head);
        p.rect_filled(head, 0., colors.bg_sidebar);
        divider(&p, head);
        let x = head.left() + 18.;
        let end = head.right() - 18.;
        let destination = x + head.width() * 0.26;
        let state = end - 280.;
        let speed_left = state - SPEED_WIDTH;
        let progress = (x + head.width() * 0.5).min(speed_left - 160.);
        p.text(
            Pos2::new(state - 24., head.center().y),
            Align2::RIGHT_CENTER,
            "实时速度",
            theme::font_medium(11.5),
            colors.text_dim,
        );
        for (label, left) in [
            ("文件", x),
            ("目标位置", destination),
            ("进度 / 结果", progress),
            ("状态", state),
        ] {
            p.text(
                Pos2::new(left, head.center().y),
                Align2::LEFT_CENTER,
                label,
                theme::font_medium(11.5),
                colors.text_dim,
            );
        }
        let buttons = |r| {
            egui::UiBuilder::new()
                .max_rect(span(r, end - 204., end))
                .layout(Layout::right_to_left(Align::Center))
        };
        let mut clear = ui.new_child(buttons(head));
        if small_button(
            &mut clear,
            "清除已结束",
            self.jobs.iter().any(|j| !j.active()),
        )
        .clicked()
        {
            self.jobs.retain(Job::active);
            self.cleared_at = Some(panel.op_seq);
        }
        let list_h = height - ROW;
        let focus_current = std::mem::take(&mut self.focus_current);
        if self.jobs.is_empty() {
            let (area, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), list_h), Sense::hover());
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "暂无传输任务",
                theme::font_medium(12.),
                colors.text_sub,
            );
            return;
        }
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("transfer_rows")
            .auto_shrink([false; 2])
            .max_height(list_h)
            .min_scrolled_height(list_h);
        if focus_current {
            // 只在手动展开时定位一次。后续进度变化不干扰用户查看历史。
            let index = self
                .jobs
                .iter()
                .position(Job::active)
                .unwrap_or(self.jobs.len());
            let offset = (index.saturating_sub(1) as f32 * ROW)
                .min((self.jobs.len() as f32 * ROW - list_h).max(0.));
            scroll = scroll.vertical_scroll_offset(offset);
        }
        scroll.show_rows(ui, ROW, self.jobs.len(), |ui, range| {
            for j in &mut self.jobs[range] {
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
                let p = ui.painter_at(r);
                if resp.hovered() {
                    p.rect_filled(r, 0., colors.overlay(6));
                }
                let (action, name, dir) = j.info();
                let y = r.center().y;
                let icon = Rect::from_center_size(Pos2::new(x + 7., y), Vec2::splat(15.));
                if matches!(j.cmd, SftpCommand::ScanFolder(_)) {
                    icons::folder(&p, icon, colors.accent);
                } else {
                    icons::file(&p, icon, colors.text_sub);
                }
                cell(
                    &p,
                    span(r, x + 24., destination - 15.),
                    &format!("{action}  ·  {name}"),
                    colors.text,
                );
                cell(
                    &p,
                    span(r, destination, progress - 14.),
                    &dir,
                    colors.text_dim,
                );
                let (label, color) = j.status(&colors);
                p.circle_filled(Pos2::new(state + 3., y), 3., color);
                cell(&p, span(r, state + 13., state + 76.), label, color);
                let result = span(r, progress, speed_left - 16.);
                let mut hover = j.label();
                let running =
                    matches!(j.state, State::Running(id, _, _) if panel.pending_op_id == Some(id));
                draw_speed(&p, state - 24., y, if running { speed } else { None });
                if running {
                    Meter::current(panel.progress.as_ref(), j.folder_progress)
                        .draw(ui, result, true);
                    if let Some(file) = &panel.progress {
                        hover.push_str(&format!("\n{} · {}", file.label, format_size(file.done)));
                    }
                } else if let Some(report) = &j.report {
                    let summary = report.summary();
                    cell(&p, result, &summary, colors.text_dim);
                    hover.push_str(&format!("\n{summary}"));
                } else if let State::Failed(err) = &j.state {
                    cell(&p, result, err, colors.red);
                    hover.push_str(&format!("\n{err}"));
                } else {
                    cell(
                        &p,
                        result,
                        if matches!(j.state, State::Finished) {
                            "100%"
                        } else {
                            "—"
                        },
                        colors.text_sub,
                    );
                }
                resp.on_hover_text(hover);
                j.actions(&mut ui.new_child(buttons(r).id_salt(j.id)), connected);
            }
        });
    }
}
