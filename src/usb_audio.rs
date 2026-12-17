//! Dynamic Windows stereo playback/capture pairs, served locally through usbip-win2.
use crate::audio::Processor;
use bridge::clock_ms;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use usbip_audio::{
    uac2::{Uac2Config, Uac2Device, Uac2Streams},
    usbip_exe, MonotonicClock, Server,
};

pub fn log(message: &str) {
    use std::io::Write;
    let path = std::env::var_os("LOCALAPPDATA")
        .map(|root| {
            std::path::PathBuf::from(root)
                .join("SoonLinkPro")
                .join("soon-link-pro-virtual-devices.log")
        })
        .or_else(|| {
            std::env::current_exe().ok().and_then(|p| {
                p.parent()
                    .map(|p| p.join("soon-link-pro-virtual-devices.log"))
            })
        });
    let Some(path) = path else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = writeln!(file, "{timestamp} {message}");
    }
}

pub fn name(bus: usize) -> String {
    format!("Soon Link Pro Virtual {}", bus + 1)
}
pub const PRODUCT_NAME: &str = "Soon Link Pro";
pub fn endpoint_label(bus: usize) -> String {
    format!("Virtual {}", bus + 1)
}
pub fn endpoint_name(bus: usize) -> String {
    format!("{} ({PRODUCT_NAME})", endpoint_label(bus))
}
pub fn is_virtual(name: &str) -> bool {
    // Windows can use a generic line label before it picks up the USB string.
    // Keep it out of the physical device picker even without a bus number.
    name.ends_with(" (Soon Link Pro)")
        || name.contains("Soon Link Pro Virtual ")
        || name.contains("Soon Link Pro Playback ")
        || name.contains("Soon Link Pro Recording ")
        || name.contains("Patchbay Virtual ")
        || name.contains("Patchbay Playback ")
        || name.contains("Patchbay Recording ")
}
pub fn has_endpoint(devices: &[String], bus: usize) -> bool {
    find_endpoint(devices, bus).is_some()
}
pub fn find_endpoint(devices: &[String], bus: usize) -> Option<&str> {
    let product = name(bus);
    let matches = |s: &str, expected: &str| {
        s.match_indices(expected).any(|(at, _)| {
            !s[at + expected.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        })
    };
    let identities = [
        endpoint_name(bus),
        product.clone(),
        format!("Soon Link Pro Playback {}", bus + 1),
        format!("Soon Link Pro Recording {}", bus + 1),
        format!("Patchbay Virtual {}", bus + 1),
        format!("Patchbay Playback {}", bus + 1),
        format!("Patchbay Recording {}", bus + 1),
    ];
    devices
        .iter()
        .find(|s| identities.iter().any(|expected| matches(s, expected)))
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_the_new_display_name_and_saved_legacy_names_by_bus() {
        let devices = vec![
            "Virtual 10 (Soon Link Pro)".to_owned(),
            "Virtual 1 (Soon Link Pro)".to_owned(),
            "麦克风 (Soon Link Pro Virtual 2)".to_owned(),
            "Virtual 3 (Another device)".to_owned(),
        ];
        assert_eq!(endpoint_name(0), "Virtual 1 (Soon Link Pro)");
        assert_eq!(find_endpoint(&devices, 0), Some(devices[1].as_str()));
        assert_eq!(find_endpoint(&devices, 1), Some(devices[2].as_str()));
        assert_eq!(find_endpoint(&devices, 2), None);
        assert!(devices[..3].iter().all(|name| is_virtual(name)));
        assert!(!is_virtual(&devices[3]));
        assert!(is_virtual("线路输入 (Soon Link Pro)"));
    }
}

pub fn driver_status() -> String {
    if usbip_exe::find().is_some_and(|p| p.is_file()) {
        "已找到 USB/IP 客户端；启动引擎后连接已添加的设备".into()
    } else {
        "未找到 usbip-win2：请先安装包内 drivers 目录中的安装程序".into()
    }
}

pub use bridge::AdaptiveReader as Reader;

struct Streams {
    processor: Arc<Processor>,
    bus: usize,
    reader: Mutex<Reader>,
}
impl Uac2Streams for Streams {
    fn playback(&self, _: u64, samples: &[i32]) {
        let p = &self.processor;
        let b = self.bus;
        p.windows_capture[b].push_frames(
            samples
                .chunks_exact(2)
                .map(|s| [s[0] as f32 / 2147483648.0, s[1] as f32 / 2147483648.0]),
        );
        p.windows_capture_frames[b].fetch_add((samples.len() / 2) as u64, Ordering::Relaxed);
    }
    fn capture(&self, _: u64, samples: &mut [i32]) {
        let p = &self.processor;
        let b = self.bus;
        let now = clock_ms();
        let last = p.windows_render_heartbeat[b].swap(now, Ordering::Relaxed);
        let Ok(mut reader) = self.reader.try_lock() else {
            samples.fill(0);
            return;
        };
        if now.saturating_sub(last) > 200 {
            p.windows_render[b].discard();
            reader.reset();
        }
        p.windows_render_enabled[b].store(true, Ordering::Release);
        reader.set_block(p.hardware.shared().engine_block.load(Ordering::Acquire) as usize);
        let before = (reader.underruns, reader.resyncs);
        for frame in samples.chunks_exact_mut(2) {
            let value = reader.next(&p.windows_render[b]);
            for c in 0..2 {
                frame[c] = ((value[c].clamp(-1.0, 1.0) as f64 * 2147483647.0) as i32) & !255;
            }
        }
        p.capture_underruns
            .fetch_add(reader.underruns - before.0, Ordering::Relaxed);
        p.resyncs
            .fetch_add(reader.resyncs - before.1, Ordering::Relaxed);
        p.windows_render_frames[b].fetch_add((samples.len() / 2) as u64, Ordering::Relaxed);
    }
}

pub struct Transport {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    status: Arc<Mutex<String>>,
}
impl Transport {
    pub fn start(p: Arc<Processor>, buffer: usize, identity_rate: u32) -> Result<Self, String> {
        let exe = usbip_exe::find()
            .filter(|x| x.is_file())
            .ok_or_else(driver_status)?;
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let status = Arc::new(Mutex::new("正在创建 Windows 虚拟设备…".into()));
        let report = status.clone();
        let worker = thread::Builder::new()
            .name("patchbay-usb-audio".into())
            .spawn(move || run_transport(p, exe, buffer, identity_rate, signal, report))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            stop,
            worker: Some(worker),
            status,
        })
    }
    pub fn status(&self) -> String {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| "设备状态暂不可用".into())
    }
}
impl Drop for Transport {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn run_transport(
    p: Arc<Processor>,
    exe: std::path::PathBuf,
    buffer: usize,
    identity_rate: u32,
    signal: Arc<AtomicBool>,
    report: Arc<Mutex<String>>,
) {
    log(&format!(
        "Starting dynamic Windows device pairs: {} Hz, buffer {} frames",
        p.rate, buffer
    ));
    let mut ports = std::collections::BTreeMap::<usize, u32>::new();
    let result = serve(
        &p,
        &exe,
        buffer,
        identity_rate,
        &signal,
        &report,
        &mut ports,
    );

    p.system_driver_active.store(false, Ordering::Release);
    for enabled in &p.windows_render_enabled {
        enabled.store(false, Ordering::Release);
    }
    if let Err(error) = result {
        let error = format!("虚拟设备连接失败：{error}");
        log(&error);
        *report.lock().unwrap() = error.clone();
        if let Ok(mut errors) = p.errors.lock() {
            errors.push(error);
        }
    }
    log("Windows virtual device worker stopped");
}

fn serve(
    p: &Arc<Processor>,
    exe: &std::path::Path,
    buffer: usize,
    identity_rate: u32,
    signal: &AtomicBool,
    report: &Mutex<String>,
    ports: &mut std::collections::BTreeMap<usize, u32>,
) -> Result<(), String> {
    let server = Server::start(0, Arc::new(MonotonicClock::new())).map_err(|e| e.to_string())?;
    for bus in 0..p.virtual_buses {
        let cfg = Uac2Config {
            vendor_id: 0x1209,
            product_id: 0x0001,
            // Updated terminal descriptors; keep the VID, PID and serial of each bus.
            bcd_device: 0x0103,
            manufacturer: PRODUCT_NAME.into(),
            product: PRODUCT_NAME.into(),
            serial: format!("soon-link-pro-v1-{}-{}", bus + 1, identity_rate),
            sample_rate: p.rate,
            playback_channels: 2,
            capture_channels: 2,
            playback_name: Some(endpoint_label(bus)),
            capture_name: Some(endpoint_label(bus)),
            line_terminals: true,
            capture_connector: false,
            endpoint_volume: true,
        };
        let streams = Arc::new(Streams {
            processor: p.clone(),
            bus,
            reader: Mutex::new(Reader::new(p.rate, buffer, p.io_ms)),
        });
        server.add(
            &format!("1-{}", bus + 1),
            Arc::new(Uac2Device::new(cfg, streams)?),
        );
    }
    let mut retry = vec![(std::time::Instant::now(), 1u64); p.virtual_buses];
    while !signal.load(Ordering::Acquire) {
        for (bus, (next, delay)) in retry.iter_mut().enumerate() {
            if signal.load(Ordering::Acquire) {
                break;
            }
            let id = format!("1-{}", bus + 1);
            if ports.contains_key(&bus) {
                if server.imported(&id) {
                    continue;
                }
                // Lost sessions no longer own that port number. It may already be reused.
                ports.remove(&bus);
                *next = std::time::Instant::now() + Duration::from_secs(1);
                log(&format!("{} disconnected", name(bus)));
            }
            if std::time::Instant::now() < *next {
                continue;
            }
            *report.lock().unwrap() = format!("正在连接 Virtual {}", bus + 1);
            match usbip_exe::attach_until(exe, server.port(), &id, Some(signal)) {
                Ok(port) => {
                    ports.insert(bus, port);
                    *delay = 1;
                    log(&format!("{} attached on port {port}", name(bus)));
                }
                Err(e) => {
                    *next = std::time::Instant::now() + Duration::from_secs(*delay);
                    *delay = (*delay * 2).min(60);
                    log(&format!("{} attach failed: {e}", name(bus)));
                }
            }
        }
        p.system_driver_active
            .store(!ports.is_empty(), Ordering::Release);
        let missing = (0..p.virtual_buses)
            .filter(|b| !ports.contains_key(b))
            .map(|b| (b + 1).to_string())
            .collect::<Vec<_>>();
        let mut text = format!(
            "Windows 虚拟设备已连接 {}/{} 组",
            ports.len(),
            p.virtual_buses
        );
        if !missing.is_empty() {
            text.push_str(&format!(" · 第 {} 组等待重连", missing.join("、")));
        }
        *report.lock().unwrap() = text;
        if !signal.load(Ordering::Acquire) {
            thread::park_timeout(Duration::from_secs(1));
        }
    }
    // Detach only our own ports while the local server is still alive.
    for bus in 0..p.virtual_buses {
        log(&format!(
            "{} playback_frames={} capture_frames={} playback_dropped={} capture_dropped={}",
            name(bus),
            p.windows_capture_frames[bus].load(Ordering::Relaxed),
            p.windows_render_frames[bus].load(Ordering::Relaxed),
            p.windows_capture[bus].dropped.load(Ordering::Relaxed),
            p.windows_render[bus].dropped.load(Ordering::Relaxed)
        ));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    let mut cleanup = Vec::new();
    let owned = ports
        .iter()
        .filter(|(b, _)| server.imported(&format!("1-{}", **b + 1)))
        .map(|(_, port)| *port)
        .collect::<Vec<_>>();
    for group in owned.chunks(4) {
        thread::scope(|scope| {
            let tasks = group
                .iter()
                .map(|port| scope.spawn(|| usbip_exe::detach_until(exe, *port, deadline)))
                .collect::<Vec<_>>();
            for task in tasks {
                if let Ok(Err(e)) = task.join() {
                    cleanup.push(e);
                }
            }
        });
    }
    drop(server);
    if cleanup.is_empty() {
        Ok(())
    } else {
        Err(cleanup.join("; "))
    }
}
