use crate::{audio::Processor, usb_audio};
use eframe::egui::{Context, ScrollArea};
use std::fmt::Write;
use std::sync::{atomic::Ordering, mpsc};
use windows::Win32::{
    Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
    Media::Audio::{Endpoints::IAudioEndpointVolume, *},
    System::Com::*,
};

#[derive(Default)]
pub struct Report {
    history: std::collections::VecDeque<(std::time::Instant, [u64; 4])>,
    open: bool,
    scan: Option<mpsc::Receiver<String>>,
    endpoints: String,
}

fn scan() -> windows::core::Result<String> {
    // All endpoint interfaces and property values stay on this worker and
    // are released before the apartment is torn down, even on early return.
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let mut text = String::new();
        for (flow, label) in [(eRender, "播放"), (eCapture, "录音")] {
            let list = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            for i in 0..list.GetCount()? {
                let Ok(device) = list.Item(i) else { continue };
                let Ok(name) = device
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                else {
                    continue;
                };
                let name = name.to_string();
                if !usb_audio::is_virtual(&name) {
                    continue;
                }
                let _ = writeln!(text, "{label}：{name}");
                let Ok(volume) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else {
                    text.push_str("无法读取端点音量\n");
                    continue;
                };
                let (mut min, mut max, mut step) = (0.0, 0.0, 0.0);
                if let Ok(db) = volume.GetMasterVolumeLevel() {
                    let _ = write!(text, "当前 {db:+.1} dB  ");
                    if db > 0.0 {
                        text.push_str("存在正增益  ");
                    }
                }
                if volume.GetVolumeRange(&mut min, &mut max, &mut step).is_ok() {
                    let _ = write!(text, "范围 {min:.1} 至 {max:.1} dB  ");
                }
                if let Ok(mask) = volume.QueryHardwareSupport() {
                    text.push_str(if mask & 1 != 0 {
                        "设备音量"
                    } else {
                        "软件音量"
                    });
                }
                if volume.GetMute().is_ok_and(|mute| mute.as_bool()) {
                    text.push_str(" · 已静音");
                }
                text.push('\n');
            }
        }
        if text.is_empty() {
            text.push_str("未找到名称匹配的活动虚拟设备。");
        }
        Ok(text)
    }
}

fn level(value: f32) -> String {
    if value > 0.0 {
        format!("{:.1} dBFS", 20.0 * value.log10())
    } else {
        "无信号".into()
    }
}

impl Report {
    pub fn sample(&mut self, p: Option<&Processor>) {
        let Some(p) = p else {
            self.history.clear();
            return;
        };
        let now = std::time::Instant::now();
        if self
            .history
            .back()
            .is_some_and(|(t, _)| now.duration_since(*t).as_millis() < 1000)
        {
            return;
        }
        let h = p.hardware.shared();
        let drops = p
            .windows_capture
            .iter()
            .chain(&p.windows_render)
            .map(|r| u64::from(r.dropped.load(Ordering::Relaxed)))
            .sum::<u64>()
            + u64::from(h.from_daw.dropped.load(Ordering::Relaxed))
            + u64::from(h.to_daw.dropped.load(Ordering::Relaxed))
            + u64::from(p.capture_multi.dropped.load(Ordering::Relaxed))
            + u64::from(p.loopback.dropped.load(Ordering::Relaxed));
        let counts = [
            p.usb_underruns.load(Ordering::Relaxed)
                + p.capture_underruns.load(Ordering::Relaxed)
                + p.return_underruns.load(Ordering::Relaxed),
            drops,
            p.overruns.load(Ordering::Relaxed),
            p.resyncs.load(Ordering::Relaxed),
        ];
        if self.history.is_empty() {
            self.history.push_back((now, [0; 4]));
        }
        self.history.push_back((now, counts));
        while self.history.len() > 2 && now.duration_since(self.history[1].0).as_secs() >= 60 {
            self.history.pop_front();
        }
    }
    fn recent(&self) -> String {
        let (Some((start, a)), Some((end, b))) = (self.history.front(), self.history.back()) else {
            return String::new();
        };
        let [u, d, o, r] = std::array::from_fn(|i| b[i].saturating_sub(a[i]));
        format!("最近 {} 秒 · DAW / Windows 欠载 {u} 次 · 硬件与系统队列丢帧 {d} · 处理超时 {o} 次 · 重新同步 {r} 次",end.duration_since(*start).as_secs().min(60))
    }
    pub fn open(&mut self) {
        self.open = true;
        if self.scan.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        self.endpoints = "正在读取 Windows 端点…".into();
        let _ = std::thread::Builder::new()
            .name("endpoint-report".into())
            .spawn(move || {
                let _ = tx.send(scan().unwrap_or_else(|e| format!("读取失败：{e}")));
            });
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        processor: Option<&Processor>,
        levels: &[f32],
        graph: &mut crate::Graph,
        locked: bool,
    ) -> bool {
        if !self.open {
            return false;
        }
        let mut changed = false;
        if let Some(rx) = &self.scan {
            match rx.try_recv() {
                Ok(text) => {
                    self.endpoints = text;
                    self.scan = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.endpoints = "端点读取中断，请刷新".into();
                    self.scan = None;
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        let mut open = true;
        crate::tool_window::Tool::Diagnostics.show(ctx, &mut open, |ui| {
            let mut text = format!(
                "Soon Link Pro {}\n{}",
                env!("CARGO_PKG_VERSION"),
                self.endpoints
            );
            ui.horizontal(|ui| {
                if ui.button("刷新 Windows 音量").clicked() {
                    self.open();
                }
                if ui.button("复制报告").clicked() {
                    let _ = writeln!(text, "\n{}", self.recent());
                    if let Some(p) = processor {
                        append_mix(&mut text, p, levels, graph);
                    }
                    ui.ctx().copy_text(text.clone());
                }
            });
            ScrollArea::vertical().show(ui, |ui| {
                ui.label(&self.endpoints);
                ui.separator();
                let Some(p) = processor else {
                    ui.label("引擎未就绪");
                    return;
                };
                let mut mix = String::new();
                ui.label(self.recent());
                append_mix(&mut mix, p, levels, graph);
                ui.label(mix);
                ui.separator();
                if locked {
                    ui.label("直播锁定中，排查开关已禁用");
                    ui.disable();
                }
                ui.label("排查重复监听：下列开关立即改变声音，可随场景保存。");
                for slot in 0..p.overlaps.len() {
                    let (set, index, label) = if slot < p.virtual_buses {
                        (
                            &mut graph.windows_only,
                            slot,
                            format!("Virtual {} 仅接收 Windows", slot + 1),
                        )
                    } else {
                        let ch = slot - p.virtual_buses;
                        (
                            &mut graph.matrix_only,
                            ch,
                            format!("物理输出 {} 排除 DAW 直出", ch + 1),
                        )
                    };
                    let mut skip = set.contains(&index);
                    if ui.checkbox(&mut skip, label).changed() {
                        if skip {
                            set.insert(index);
                        } else {
                            set.remove(&index);
                        }
                        changed = true;
                    }
                }
            });
        });
        self.open = open;
        changed
    }
}

fn append_mix(text: &mut String, p: &Processor, levels: &[f32], graph: &crate::Graph) {
    let h = p.hardware.shared();
    let ms = |n: usize| n as f64 * 1000.0 / p.rate as f64;
    let period = h.engine_block.load(Ordering::Acquire) as usize;
    let _ = writeln!(
        text,
        "后端输入 / 输出（{}） {:.2} / {:.2} ms",
        if p.latency_reported.load(Ordering::Acquire) {
            "驱动报告"
        } else {
            "按块长估算"
        },
        ms(h.input_latency.load(Ordering::Acquire) as usize),
        ms(h.output_latency.load(Ordering::Acquire) as usize)
    );
    let _ = writeln!(
        text,
        "\nI/O · {} Hz · {} 帧（{:.2} ms/块）· 处理峰值 {} μs",
        p.rate,
        period,
        ms(period),
        p.callback_peak_us.load(Ordering::Relaxed)
    );
    if p.buses[0].shared().client_live() {
        let _ = writeln!(
            text,
            "DAW {} 帧 · 去程排队 {:.2} ms · 回程排队 {:.2} ms",
            h.client_buffer.load(Ordering::Acquire),
            ms(h.to_daw.available()),
            ms(h.from_daw.available())
        );
        let _ = writeln!(
            text,
            "回程欠载 {} 次 · 跳过 {} 帧 · 硬件队列丢帧 入 {} / 出 {}",
            p.return_underruns.load(Ordering::Relaxed),
            p.return_skipped.load(Ordering::Relaxed),
            h.to_daw.dropped.load(Ordering::Relaxed),
            h.from_daw.dropped.load(Ordering::Relaxed)
        );
    }
    let _ = writeln!(
        text,
        "Windows 缓冲下限 {} ms · 播放欠载 {} 次 · 录音欠载 {} 次 · 排队时间不是实测往返延迟",
        p.io_ms,
        p.usb_underruns.load(Ordering::Relaxed),
        p.capture_underruns.load(Ordering::Relaxed)
    );
    for bus in 0..p.virtual_buses {
        let _ = writeln!(
            text,
            "Virtual {} 播放排队 {:.2} ms / 录音排队 {:.2} ms",
            bus + 1,
            ms(p.windows_capture[bus].available() as usize),
            ms(p.windows_render[bus].available() as usize)
        );
    }
    let _ = writeln!(
        text,
        "\n本次引擎运行期间：削波 {} 个通道样本",
        p.clips.load(Ordering::Relaxed)
    );
    text.push_str("分路为历史峰值，合成为近期电平。同一采样点同时有声不一定是重复内容。\n");
    let outputs = levels
        .len()
        .saturating_sub(p.physical_outputs + p.virtual_buses * 2);
    for (slot, count) in p.overlaps.iter().enumerate() {
        let peak = |i: usize| {
            level(f32::from_bits(
                p.mix_peaks[slot * 2 + i].load(Ordering::Relaxed),
            ))
        };
        let (name, mixed) = if slot < p.virtual_buses {
            let i = p.physical_inputs + slot * 2;
            let lr = levels.get(i..i + 2).unwrap_or_default();
            (
                format!("Virtual {} · Windows / DAW", slot + 1),
                lr.iter().copied().fold(0.0, f32::max),
            )
        } else {
            let ch = slot - p.virtual_buses;
            (
                format!("输出 {} · 矩阵 / DAW 直出", ch + 1),
                levels.get(outputs + ch).copied().unwrap_or_default(),
            )
        };
        let skip = if slot < p.virtual_buses {
            graph.windows_only.contains(&slot)
        } else {
            graph.matrix_only.contains(&(slot - p.virtual_buses))
        };
        let _ = writeln!(
            text,
            "{name}：{} / {}，合成 {}，同时有声 {} 块{}",
            peak(0),
            peak(1),
            level(mixed),
            count.load(Ordering::Relaxed),
            if skip { "（已排除 DAW）" } else { "" }
        );
    }
}
