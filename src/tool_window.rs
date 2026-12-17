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
        let first = ctx.input(|input| !input.raw.viewports.contains_key(&id));
        let mut builder = ViewportBuilder::default()
            .with_title(format!("{title} · Soon Link Pro"))
            .with_decorations(true)
            .with_resizable(true)
            .with_min_inner_size(min);
        let mut target = None;
        if first {
            let scale = ctx.pixels_per_point();
            let owner = ctx
                .input(|i| i.viewport().outer_rect)
                .filter(|r| r.is_finite() && r.is_positive());
            target = owner.map(|rect| {
                let center = rect.center() * scale;
                work_area_at(center).unwrap_or(rect * scale)
            });
            let mut initial = size;
            if let Some(area) = target {
                initial = size.min(area.size() / scale - vec2(32.0, 64.0));
                // Seed the monitor before the native window is shown. The final
                // position uses its actual border size and scale below.
                builder =
                    builder.with_position(center_window(area, initial.max(min) * scale) / scale);
            }
            builder = builder
                .with_inner_size(initial.max(min))
                .with_visible(false);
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
            if child.input(|i| i.viewport().close_requested()) {
                *open = false;
                child.request_repaint_of(ViewportId::ROOT);
                return;
            }
            if first {
                let scale = child.pixels_per_point();
                if let Some((area, outer)) = target.zip(child.input(|i| i.viewport().outer_rect)) {
                    let origin = center_window(area, outer.size() * scale);
                    child.send_viewport_cmd(ViewportCommand::OuterPosition(origin / scale));
                }
                // eframe applies immediate viewport commands after drawing and
                // swapping the frame; reveal after sizing and positioning it.
                child.send_viewport_cmd(ViewportCommand::Visible(true));
                child.send_viewport_cmd(ViewportCommand::Focus);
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

fn center_window(area: Rect, size: Vec2) -> Pos2 {
    area.min + ((area.size() - size) * 0.5).max(Vec2::ZERO)
}

fn work_area_at(point: Pos2) -> Option<Rect> {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    };
    let point = POINT {
        x: point.x.round() as i32,
        y: point.y.round() as i32,
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // The monitor handle is borrowed and info stays valid for the call.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
    }
    let area = info.rcWork;
    Some(Rect::from_min_max(
        pos2(area.left as f32, area.top as f32),
        pos2(area.right as f32, area.bottom as f32),
    ))
}
