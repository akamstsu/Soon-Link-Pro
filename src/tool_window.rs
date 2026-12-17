use eframe::egui::*;

#[derive(Clone, Copy, Hash)]
pub enum Tool {
    Settings,
    Channels,
    Applications,
    Diagnostics,
    Help,
}

impl Tool {
    fn spec(self) -> (&'static str, Vec2, Vec2) {
        match self {
            Self::Settings => ("工作台设置", vec2(730.0, 620.0), vec2(610.0, 380.0)),
            Self::Channels => ("通道管理", vec2(720.0, 600.0), vec2(540.0, 390.0)),
            Self::Applications => ("添加应用输入", vec2(600.0, 560.0), vec2(420.0, 350.0)),
            Self::Diagnostics => ("音量与叠加诊断", vec2(680.0, 540.0), vec2(410.0, 300.0)),
            Self::Help => ("关于与帮助", vec2(750.0, 630.0), vec2(560.0, 400.0)),
        }
    }

    fn id(self) -> ViewportId {
        ViewportId::from_hash_of(("soon-link-tool", self))
    }

    pub fn focus(self, ctx: &Context) {
        let id = self.id();
        if ctx.cumulative_pass_nr_for(id) > 0 {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
        }
    }

    pub fn show(self, ctx: &Context, open: &mut bool, mut contents: impl FnMut(&mut Ui)) {
        if !*open {
            return;
        }
        let (title, size, min) = self.spec();
        let id = self.id();
        let key = Id::new(("tool-geometry-v1", self));
        let first = ctx.cumulative_pass_nr_for(id) == 0;
        let mut builder = ViewportBuilder::default()
            .with_title(format!("{title} · Soon Link Pro"))
            .with_decorations(true)
            .with_resizable(true)
            .with_min_inner_size(min);
        let mut restore = None;
        if first {
            // Never feed live dimensions back into the builder while dragging.
            let saved = ctx.data_mut(|data| data.get_persisted::<[f32; 4]>(key));
            let mut initial = size;
            if let Some([x, y, w, h]) = saved {
                if [x, y, w, h].iter().all(|v| v.is_finite()) && on_screen(x, y) {
                    restore = Some(pos2(x, y));
                    initial = vec2(w, h);
                }
            }
            if restore.is_none() {
                if let Some(screen) = ctx.input(|i| i.viewport().monitor_size) {
                    initial = initial.min(screen - vec2(40.0, 100.0));
                }
            }
            builder = builder.with_inner_size(initial.max(min));
        }
        ctx.show_viewport_immediate(id, builder, |child, class| {
            if class == ViewportClass::Embedded {
                // Headless previews and the single-frame screenshot exporter.
                if matches!(self, Self::Applications) {
                    crate::widgets::application_picker_window(child)
                        .open(open)
                        .show(child, &mut contents);
                } else {
                    crate::ui_shell::dialog(title)
                        .open(open)
                        .default_size(size)
                        .collapsible(false)
                        .vscroll(true)
                        .show(child, &mut contents);
                }
                return;
            }
            let scale = child.pixels_per_point();
            let (closing, geometry) = child.input(|i| {
                let v = i.viewport();
                let rects = if v.minimized == Some(true) || v.maximized == Some(true) {
                    None
                } else {
                    v.outer_rect.zip(v.inner_rect)
                };
                (v.close_requested(), rects)
            });
            if closing {
                *open = false;
                child.request_repaint_of(ViewportId::ROOT);
                return;
            }
            if let Some(origin) = restore.take() {
                child.send_viewport_cmd(ViewportCommand::OuterPosition(origin / scale));
            } else if let Some((outer, inner)) = geometry {
                if inner.is_positive() && outer.is_finite() && inner.is_finite() {
                    // Physical origin works across screens; content size stays in UI points.
                    let pos = outer.min * scale;
                    let rect = [pos.x, pos.y, inner.width(), inner.height()];
                    child.data_mut(|data| {
                        if data.get_persisted::<[f32; 4]>(key) != Some(rect) {
                            data.insert_persisted(key, rect);
                        }
                    });
                }
            }
            CentralPanel::default()
                .frame(Frame::new().fill(crate::PANEL).inner_margin(18.0))
                .show(child, |ui| {
                    ui.push_id(id, |ui| {
                        ui.set_width(ui.available_width());
                        contents(ui);
                    });
                });
        });
    }
}

fn on_screen(x: f32, y: f32) -> bool {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL},
    };
    let title = POINT {
        x: (x + 40.0) as i32,
        y: (y + 14.0) as i32,
    };
    // This borrowed monitor handle is used only to check that a title bar is reachable.
    unsafe { !MonitorFromPoint(title, MONITOR_DEFAULTTONULL).is_null() }
}
