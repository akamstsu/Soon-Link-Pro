use crate::asio::{self, Asio};
use bridge::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use std::{
    ffi::c_void,
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
};
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    #[serde(default)]
    pub visible: bool,
    #[serde(default)]
    pub device_name: String,
    pub key: String,
    pub name: String,
    pub fader: f32,
    pub mute: bool,
}
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Route {
    pub on: bool,
    pub fader: f32,
    pub mute: bool,
}
impl Default for Route {
    fn default() -> Self {
        Self {
            on: false,
            fader: 1.0,
            mute: false,
        }
    }
}
fn legacy_bus_count() -> usize {
    4
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    #[serde(default)]
    pub windows_only: std::collections::BTreeSet<usize>,
    #[serde(default)]
    pub matrix_only: std::collections::BTreeSet<usize>,
    #[serde(default)]
    pub card_names: std::collections::BTreeMap<String, String>,
    #[serde(default = "legacy_bus_count")]
    pub bus_count: usize,
    pub inputs: Vec<Node>,
    pub outputs: Vec<Node>,
    pub routes: Vec<Vec<Route>>,
    #[serde(default)]
    pub applications: Vec<crate::process_capture::Target>,
}
fn node(key: String, name: String) -> Node {
    Node {
        visible: key.starts_with("hardware:"),
        device_name: name.clone(),
        key,
        name,
        fader: 1.0,
        mute: false,
    }
}
pub fn virtual_key(bus: usize, ch: usize) -> String {
    format!("virtual:{bus}:{ch}")
}
pub fn hardware_key(ch: usize) -> String {
    format!("hardware:{ch}")
}
fn app_key(exe: &str, ch: usize) -> String {
    format!("app:{}:{ch}", exe.to_lowercase())
}
impl Graph {
    // Opening a device replaces generated channel labels. Those are not scene edits.
    pub fn same_scene(&self, saved: &Self) -> bool {
        let same_nodes = |current: &[Node], previous: &[Node]| {
            current.len() == previous.len()
                && current.iter().zip(previous).all(|(a, b)| {
                    a == b
                        || (a.key == b.key
                            && a.key.starts_with("hardware:")
                            && a.name == a.device_name
                            && b.name == b.device_name
                            && a.fader == b.fader
                            && a.mute == b.mute
                            && a.visible == b.visible)
                })
        };
        self.card_names == saved.card_names
            && self.bus_count == saved.bus_count
            && self.windows_only == saved.windows_only
            && self.matrix_only == saved.matrix_only
            && self.applications == saved.applications
            && same_nodes(&self.inputs, &saved.inputs)
            && same_nodes(&self.outputs, &saved.outputs)
            && self.routes == saved.routes
    }

    pub fn new(ni: usize, no: usize) -> Self {
        let mut g = Self {
            windows_only: Default::default(),
            matrix_only: Default::default(),
            card_names: Default::default(),
            bus_count: 1,
            inputs: Vec::new(),
            outputs: Vec::new(),
            routes: Vec::new(),
            applications: Vec::new(),
        };
        g.reconfigure(ni, no);
        g
    }
    pub fn valid(&self) -> bool {
        let valid_key = |n: &Node, input: bool| {
            let parts = n.key.split(':').collect::<Vec<_>>();
            match parts.first().copied().unwrap_or("") {
                "hardware" | "dawhardware" => {
                    parts.len() == 2
                        && parts[1]
                            .parse::<usize>()
                            .is_ok_and(|c| c < MAX_HARDWARE_CHANNELS)
                }
                "system" => {
                    input && parts.len() == 2 && parts[1].parse::<usize>().is_ok_and(|c| c < 2)
                }
                "virtual" | "dawvirtual" => {
                    parts.len() == 3
                        && parts[1].parse::<usize>().is_ok_and(|b| b < self.bus_count)
                        && parts[2].parse::<usize>().is_ok_and(|c| c < 2)
                }
                "app" => {
                    input
                        && self
                            .applications
                            .iter()
                            .any(|a| (0..2).any(|c| app_key(&a.exe, c) == n.key))
                }
                _ => false,
            }
        };
        self.bus_count
            .checked_mul(2)
            .is_some_and(|n| n <= (i32::MAX as usize).saturating_sub(MAX_HARDWARE_CHANNELS))
            && self.routes.len() == self.inputs.len()
            && self.routes.iter().all(|r| r.len() == self.outputs.len())
            && self.applications.len() <= crate::process_capture::MAX_APPLICATIONS
            && self
                .inputs
                .iter()
                .all(|n| n.fader.is_finite() && valid_key(n, true))
            && self
                .outputs
                .iter()
                .all(|n| n.fader.is_finite() && valid_key(n, false))
            && self.routes.iter().flatten().all(|r| r.fader.is_finite())
            && self
                .inputs
                .iter()
                .map(|n| &n.key)
                .collect::<std::collections::HashSet<_>>()
                .len()
                == self.inputs.len()
            && self
                .outputs
                .iter()
                .map(|n| &n.key)
                .collect::<std::collections::HashSet<_>>()
                .len()
                == self.outputs.len()
    }

    pub fn card_group(key: &str) -> String {
        if let Some(ch) = key
            .strip_prefix("hardware:")
            .and_then(|s| s.parse::<usize>().ok())
        {
            format!("hardware:{}", ch / 2)
        } else {
            key.rsplit_once(':')
                .map(|(root, _)| root)
                .unwrap_or(key)
                .into()
        }
    }
    fn alias_key(input: bool, group: &str) -> String {
        format!("{input}:{group}")
    }
    pub fn card_name(&self, input: bool, group: &str) -> Option<&str> {
        self.card_names
            .get(&Self::alias_key(input, group))
            .map(String::as_str)
    }
    pub fn set_card_name(&mut self, input: bool, group: &str, name: &str) {
        let name: String = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect();
        let key = Self::alias_key(input, group);
        if name.is_empty() {
            self.card_names.remove(&key);
        } else {
            self.card_names.insert(key, name);
        }
    }
    pub fn virtual_name(&self, input: bool, bus: usize) -> String {
        self.group_display_name(
            input,
            &format!("virtual:{bus}"),
            &crate::usb_audio::name(bus),
        )
    }
    pub fn group_display_name(&self, input: bool, group: &str, original: &str) -> String {
        match self
            .card_name(input, group)
            .filter(|note| !note.trim().is_empty())
        {
            Some(note) => format!("{original} ({note})"),
            None => original.to_owned(),
        }
    }
    pub fn channel_name(&self, input: bool, index: usize) -> String {
        let node = if input {
            &self.inputs[index]
        } else {
            &self.outputs[index]
        };
        let group = Self::card_group(&node.key);
        let original = if node.device_name.is_empty() {
            &node.name
        } else {
            &node.device_name
        };
        self.group_display_name(input, &group, original)
    }
    fn migrate_card_names(&mut self) {
        for value in self.card_names.values_mut() {
            *value = value
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect();
        }
        self.card_names.retain(|_, value| !value.is_empty());
        // Older profiles used one alias for both directions. Seed each side once,
        // preserving directional aliases already saved by a newer version.
        let shared: Vec<_> = self
            .card_names
            .keys()
            .filter(|key| key.starts_with("virtual:"))
            .cloned()
            .collect();
        for key in shared {
            if let Some(name) = self.card_names.remove(&key) {
                for input in [true, false] {
                    self.card_names
                        .entry(Self::alias_key(input, &key))
                        .or_insert_with(|| name.clone());
                }
            }
        }
        for (input, nodes) in [(true, &self.inputs), (false, &self.outputs)] {
            for node in nodes {
                if node.device_name.is_empty() || node.name == node.device_name {
                    continue;
                }
                let group = Self::card_group(&node.key);
                let key = Self::alias_key(input, &group);
                let mut base = node.name.as_str();
                for suffix in [" · L", " · R", " · MONO"] {
                    if let Some(value) = base.strip_suffix(suffix) {
                        base = value;
                        break;
                    }
                }
                let base: String = base
                    .trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(40)
                    .collect();
                if !base.is_empty() {
                    self.card_names.entry(key).or_insert(base);
                }
            }
        }
        // Node metadata continues to hold actual upstream names, independently of aliases.
        for node in self.inputs.iter_mut().chain(&mut self.outputs) {
            if !node.device_name.is_empty() {
                node.name = node.device_name.clone();
            }
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.inputs
                .iter()
                .filter(|n| n.key.starts_with("hardware:"))
                .count(),
            self.outputs
                .iter()
                .filter(|n| n.key.starts_with("hardware:"))
                .count(),
        )
    }
    pub fn reconfigure(&mut self, ni: usize, no: usize) {
        let mut inputs = (0..ni)
            .map(|ch| node(hardware_key(ch), format!("输入通道 {}", ch + 1)))
            .collect::<Vec<_>>();
        let mut outputs = (0..no)
            .map(|ch| node(hardware_key(ch), format!("输出通道 {}", ch + 1)))
            .collect::<Vec<_>>();
        for bus in 0..self.bus_count {
            for ch in 0..2 {
                let name = format!(
                    "{} · {}",
                    crate::usb_audio::name(bus),
                    if ch == 0 { "L" } else { "R" }
                );
                let mut input = node(virtual_key(bus, ch), name.clone());
                input.visible = true;
                let mut output = node(virtual_key(bus, ch), name);
                output.visible = true;
                inputs.push(input);
                outputs.push(output);
            }
        }
        inputs.extend((0..2).map(|ch| {
            node(
                format!("system:{ch}"),
                format!("系统声音 {}", if ch == 0 { "L" } else { "R" }),
            )
        }));
        for app in &self.applications {
            for ch in 0..2 {
                let mut n = node(
                    app_key(&app.exe, ch),
                    format!("{} · {}", app.label(), if ch == 0 { "L" } else { "R" }),
                );
                n.visible = true;
                inputs.push(n);
            }
        }
        let canonical = |key: &str| -> Option<String> {
            if key.starts_with("dawhardware:") {
                None
            } else {
                Some(key.replacen("dawvirtual:", "virtual:", 1))
            }
        };
        for (new, old) in [(&mut inputs, &self.inputs), (&mut outputs, &self.outputs)] {
            for n in new {
                if let Some(previous) = old.iter().find(|o| o.key == n.key) {
                    let generated = previous.device_name.is_empty()
                        && (previous.name.starts_with("硬件输入 ")
                            || previous.name.starts_with("硬件输出 ")
                            || previous.name.starts_with("虚拟播放 ")
                            || previous.name.starts_with("虚拟录音 "));
                    let mut restored = previous.clone();
                    if generated {
                        restored.name = n.name.clone();
                        restored.device_name = n.device_name.clone();
                    }
                    *n = restored;
                }
            }
        }
        let index_i = inputs
            .iter()
            .enumerate()
            .map(|(i, n)| (n.key.clone(), i))
            .collect::<std::collections::HashMap<_, _>>();
        let index_o = outputs
            .iter()
            .enumerate()
            .map(|(i, n)| (n.key.clone(), i))
            .collect::<std::collections::HashMap<_, _>>();
        let mut routes = vec![vec![Route::default(); outputs.len()]; inputs.len()];
        for (i, old_i) in self.inputs.iter().enumerate() {
            for (o, old_o) in self.outputs.iter().enumerate() {
                let (Some(ik), Some(ok)) = (canonical(&old_i.key), canonical(&old_o.key)) else {
                    continue;
                };
                // Old Windows<->DAW self bridges are now the same bus, not feedback cables.
                if ik == ok && old_i.key != old_o.key && ik.starts_with("virtual:") {
                    continue;
                }
                if let (Some(&ii), Some(&oo), Some(route)) = (
                    index_i.get(&ik),
                    index_o.get(&ok),
                    self.routes.get(i).and_then(|row| row.get(o)),
                ) {
                    if !routes[ii][oo].on || route.on {
                        routes[ii][oo] = *route;
                    }
                }
            }
        }
        self.inputs = inputs;
        self.outputs = outputs;
        self.routes = routes;
    }
    pub fn remove_bus(&mut self, bus: usize) -> Result<(), String> {
        if bus >= self.bus_count {
            return Err("这组虚拟总线已不存在".into());
        }
        if self.bus_count <= 1 {
            return Err("至少保留一组虚拟输入／输出以兼容 DAW；不需要显示时可隐藏通道组。".into());
        }
        let prefix = format!("virtual:{bus}:");
        let keep_inputs: Vec<_> = self
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.key.starts_with(&prefix))
            .map(|(i, _)| i)
            .collect();
        let keep_outputs: Vec<_> = self
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.key.starts_with(&prefix))
            .map(|(i, _)| i)
            .collect();
        // Build the reduced matrix from original indices before renumbering identifiers.
        let routes = keep_inputs
            .iter()
            .map(|&i| keep_outputs.iter().map(|&o| self.routes[i][o]).collect())
            .collect();
        let mut inputs: Vec<_> = keep_inputs
            .iter()
            .map(|&i| self.inputs[i].clone())
            .collect();
        let mut outputs: Vec<_> = keep_outputs
            .iter()
            .map(|&o| self.outputs[o].clone())
            .collect();
        for node in inputs.iter_mut().chain(&mut outputs) {
            if let Some(rest) = node.key.strip_prefix("virtual:") {
                if let Some((index, channel)) = rest.split_once(':') {
                    if let (Ok(index), Ok(channel)) =
                        (index.parse::<usize>(), channel.parse::<usize>())
                    {
                        if index > bus {
                            let name = format!(
                                "{} · {}",
                                crate::usb_audio::name(index - 1),
                                if channel == 0 { "L" } else { "R" }
                            );
                            if node.name == node.device_name {
                                node.name = name.clone();
                            }
                            node.device_name = name;
                            node.key = virtual_key(index - 1, channel);
                        }
                    }
                }
            }
        }
        self.bus_count -= 1;
        self.windows_only = self
            .windows_only
            .iter()
            .copied()
            .filter(|&i| i != bus)
            .map(|i| if i > bus { i - 1 } else { i })
            .collect();
        self.card_names = std::mem::take(&mut self.card_names)
            .into_iter()
            .filter_map(|(key, name)| {
                if let Some((prefix, index)) = ["true:virtual:", "false:virtual:", "virtual:"]
                    .into_iter()
                    .find_map(|prefix| {
                        key.strip_prefix(prefix)
                            .and_then(|s| s.parse::<usize>().ok())
                            .map(|index| (prefix, index))
                    })
                {
                    if index == bus {
                        None
                    } else {
                        Some((
                            format!("{prefix}{}", if index > bus { index - 1 } else { index }),
                            name,
                        ))
                    }
                } else {
                    Some((key, name))
                }
            })
            .collect();
        self.inputs = inputs;
        self.outputs = outputs;
        self.routes = routes;
        Ok(())
    }
    pub fn remove_application(&mut self, exe: &str) {
        self.card_names
            .remove(&format!("true:app:{}", exe.to_lowercase()));
        let prefix = format!("app:{}:", exe.to_lowercase());
        let keep: Vec<_> = self
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.key.starts_with(&prefix))
            .map(|(i, _)| i)
            .collect();
        self.inputs = keep.iter().map(|&i| self.inputs[i].clone()).collect();
        self.routes = keep.iter().map(|&i| self.routes[i].clone()).collect();
        self.applications
            .retain(|app| !app.exe.eq_ignore_ascii_case(exe));
    }
    pub fn add_bus(&mut self) -> Result<(), String> {
        let next = self
            .bus_count
            .checked_add(1)
            .ok_or("通道数量已超过系统可表示范围")?;
        if next
            .checked_mul(2)
            .is_none_or(|n| n > (i32::MAX as usize).saturating_sub(MAX_HARDWARE_CHANNELS))
        {
            return Err("通道数量超过 ASIO 接口可表示范围".into());
        }
        // No fixed product limit: reserve the dynamic matrix before changing the graph.
        let (ni, no) = self.counts();
        let rows = ni + next * 2 + 2 + self.applications.len() * 2;
        let cols = no + next * 2;
        let mut reservation = Vec::<Route>::new();
        reservation
            .try_reserve(rows.checked_mul(cols).ok_or("内存需求超过系统范围")?)
            .map_err(|_| "当前内存不足，无法再添加虚拟总线")?;
        drop(reservation);
        self.bus_count = next;
        self.reconfigure(ni, no);
        Ok(())
    }
    pub fn set_device_names(&mut self, input: bool, names: &[String]) {
        let nodes = if input {
            &mut self.inputs
        } else {
            &mut self.outputs
        };
        for n in nodes {
            if let Some(ch) = n
                .key
                .strip_prefix("hardware:")
                .and_then(|s| s.parse::<usize>().ok())
            {
                if let Some(name) = names.get(ch) {
                    if n.name == n.device_name
                        || n.name.starts_with("硬件输入 ")
                        || n.name.starts_with("硬件输出 ")
                    {
                        n.name = name.clone();
                    }
                    n.device_name = name.clone();
                }
            }
        }
    }
    pub fn add_application(
        &mut self,
        target: crate::process_capture::Target,
    ) -> Result<(), String> {
        if self.applications.len() >= crate::process_capture::MAX_APPLICATIONS {
            return Err("最多采集32个应用".into());
        }
        if self
            .applications
            .iter()
            .any(|t| t.exe.eq_ignore_ascii_case(&target.exe))
        {
            return Err("应用已添加".into());
        }
        self.applications.push(target);
        let (ni, no) = self.counts();
        self.reconfigure(ni, no);
        Ok(())
    }
    pub fn from_value(value: serde_json::Value) -> Option<Self> {
        if let Ok(mut g) = serde_json::from_value::<Self>(value.clone()) {
            // Older profiles and scenes could have no virtual channels. Add one
            // empty bus without replacing existing routing, gains or aliases.
            g.bus_count = g.bus_count.max(1);
            // Do not expand a corrupted bus count into an unbounded square matrix.
            if g.bus_count > g.inputs.len().min(g.outputs.len()).max(LEGACY_BUSES) || !g.valid() {
                return None;
            }
            let (ni, no) = g.counts();
            g.reconfigure(ni, no);
            g.migrate_card_names();
            return g.valid().then_some(g);
        }
        #[derive(Deserialize)]
        struct OldNode {
            name: String,
            fader: f32,
            mute: bool,
            #[serde(default)]
            application: Option<crate::process_capture::Target>,
        }
        #[derive(Deserialize)]
        struct Old {
            inputs: Vec<OldNode>,
            outputs: Vec<OldNode>,
            routes: Vec<Vec<Route>>,
        }
        let old = serde_json::from_value::<Old>(value).ok()?;
        if old.inputs.len() < 6
            || old.outputs.len() != 5
            || old.routes.len() != old.inputs.len()
            || old.routes.iter().any(|r| r.len() != 5)
            || old.inputs.iter().skip(6).any(|n| n.application.is_none())
        {
            return None;
        }
        let mut g = Graph::new(2, 2);
        g.bus_count = 4;
        g.reconfigure(2, 2);
        g.applications = old
            .inputs
            .iter()
            .skip(6)
            .filter_map(|n| n.application.clone())
            .collect();
        g.reconfigure(2, 2);
        let ikey = |i: usize, c: usize| {
            if i == 0 {
                hardware_key(c)
            } else if i == 1 {
                format!("system:{c}")
            } else if i < 6 {
                virtual_key(i - 2, c)
            } else {
                app_key(&old.inputs[i].application.as_ref().unwrap().exe, c)
            }
        };
        let okey = |o: usize, c: usize| {
            if o == 0 {
                hardware_key(c)
            } else {
                virtual_key(o - 1, c)
            }
        };
        for (i, n) in old.inputs.iter().enumerate() {
            for c in 0..2 {
                let k = ikey(i, c);
                if let Some(new) = g.inputs.iter_mut().find(|n| n.key == k) {
                    new.fader = n.fader;
                    new.mute = n.mute;
                    let defaults = [
                        "声卡输入",
                        "系统声音",
                        "虚拟 ASIO 1",
                        "虚拟 ASIO 2",
                        "虚拟 ASIO 3",
                        "虚拟 ASIO 4",
                    ];
                    let modern = [
                        "声卡输入",
                        "系统声音",
                        "虚拟播放 1",
                        "虚拟播放 2",
                        "虚拟播放 3",
                        "虚拟播放 4",
                    ];
                    if i >= 6 || (n.name != defaults[i] && n.name != modern[i]) {
                        new.name = format!("{} · {}", n.name, if c == 0 { "L" } else { "R" });
                    }
                }
            }
        }
        for (o, n) in old.outputs.iter().enumerate() {
            for c in 0..2 {
                let k = okey(o, c);
                if let Some(new) = g.outputs.iter_mut().find(|n| n.key == k) {
                    new.fader = n.fader;
                    new.mute = n.mute;
                    let defaults = [
                        "耳机 / 监听",
                        "ASIO 1 · 录音",
                        "ASIO 2 · 通话",
                        "ASIO 3 · 处理",
                        "ASIO 4 · 直播",
                    ];
                    let modern = [
                        "耳机 / 监听",
                        "虚拟录音 1",
                        "虚拟录音 2",
                        "虚拟录音 3",
                        "虚拟录音 4",
                    ];
                    if n.name != defaults[o] && n.name != modern[o] {
                        new.name = format!("{} · {}", n.name, if c == 0 { "L" } else { "R" });
                    }
                }
            }
        }
        for i in 0..old.inputs.len() {
            for o in 0..5 {
                for c in 0..2 {
                    let ii = g.inputs.iter().position(|n| n.key == ikey(i, c))?;
                    let oo = g.outputs.iter().position(|n| n.key == okey(o, c))?;
                    g.routes[ii][oo] = old.routes[i][o];
                }
            }
        }
        g.migrate_card_names();
        g.valid().then_some(g)
    }
}
impl Default for Graph {
    fn default() -> Self {
        Self::new(0, 0)
    }
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub backend: usize,
    pub asio_name: String,
    pub input: String,
    pub output: String,
    pub rate: u32,
    pub buffer: usize,
    pub io_ms: usize,
    pub input_pair: i32,
    pub output_pair: i32,
    pub loopback: bool,
    pub virtual_devices: bool,
    // Retain the identifier previously generated from the user's sample rate.
    pub usb_identity_rate: u32,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            backend: 0,
            asio_name: String::new(),
            input: String::new(),
            output: String::new(),
            rate: DEFAULT_RATE,
            buffer: DEFAULT_BUFFER,
            io_ms: 2,
            input_pair: 0,
            output_pair: 0,
            loopback: false,
            virtual_devices: true,
            usb_identity_rate: 0,
        }
    }
}
#[derive(Clone)]
enum Source {
    Hardware(usize),
    System(usize),
    Virtual(usize, usize),
}
pub struct AppInput {
    pub target: crate::process_capture::Target,
    pub state: crate::process_capture::SharedCaptureState,
    pub queue: Box<Ring>,
    pub rate: u32,
}
fn app_inputs(g: &Graph, previous: &[Arc<AppInput>], rate: u32) -> Vec<Arc<AppInput>> {
    g.applications
        .iter()
        .map(|target| {
            previous
                .iter()
                .find(|a| a.target == *target)
                .cloned()
                .unwrap_or_else(|| {
                    Arc::new(AppInput {
                        target: target.clone(),
                        state: Arc::new(Mutex::new(
                            crate::process_capture::CaptureState::Connecting,
                        )),
                        queue: zero_box(),
                        rate,
                    })
                })
        })
        .collect()
}
#[derive(Default)]
struct Ramp {
    start: Vec<f32>,
    inputs: Vec<f32>,
    outputs: Vec<f32>,
    frames: usize,
}
impl Ramp {
    fn value(&self, old: &[f32], idx: usize, now: f32, f: usize) -> f32 {
        if f >= self.frames || now == 0.0 {
            return now;
        }
        let from = old[idx];
        from + (now - from) * ((f + 1) as f32 / self.frames as f32)
    }
}
pub struct Plan {
    ramp: Ramp,
    apps: Vec<Arc<AppInput>>,
    windows_only: Vec<bool>,
    matrix_only: Vec<bool>,
    connections: Vec<(usize, usize, f32)>,
    input_gain: Vec<f32>,
    output_gain: Vec<f32>,
}
pub struct Processor {
    input_period: AtomicU32,
    pub failed: AtomicBool,
    pub overruns: AtomicU64,
    pub capture_underruns: AtomicU64,
    pub resyncs: AtomicU64,
    signal: Option<BlockSignal>,
    pub latency_reported: AtomicBool,
    pub io_ms: usize,
    pub return_underruns: AtomicU64,
    pub return_skipped: AtomicU64,
    pub usb_underruns: AtomicU64,
    pub callback_peak_us: AtomicU64,
    pub buses: Vec<Mapping>,
    pub virtual_buses: usize,
    pub hardware: HardwareMapping,
    pub physical_inputs: usize,
    pub physical_outputs: usize,
    pub capture_multi: Box<FrameRing>,
    pub loopback: Box<Ring>,

    pub windows_capture: Vec<Box<Ring>>,
    pub windows_render: Vec<Box<Ring>>,
    pub windows_render_enabled: Vec<AtomicBool>,
    pub windows_render_heartbeat: Vec<AtomicU64>,
    pub windows_capture_frames: Vec<AtomicU64>,
    pub windows_render_frames: Vec<AtomicU64>,
    pub system_driver_active: AtomicBool,
    buffer: usize,
    active: AtomicBool,
    sources: Vec<Source>,
    output_ports: Vec<(u8, usize, usize)>,
    peaks: Vec<AtomicU32>,
    plan: Mutex<Arc<Plan>>,
    // The UI retains replaced plans so the realtime callback never frees their vectors.
    retired_plans: Mutex<Vec<Arc<Plan>>>,
    pub frames: AtomicU64,
    pub clips: AtomicU64,
    pub mix_peaks: Vec<AtomicU32>,
    pub overlaps: Vec<AtomicU64>,
    pub errors: Mutex<Vec<String>>,
    pub rate: u32,
    pid: u32,
}
fn zero_box<T>() -> Box<T> {
    unsafe {
        let layout = std::alloc::Layout::new::<T>();
        let p = std::alloc::alloc_zeroed(layout);
        if p.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Box::from_raw(p.cast())
    }
}
impl Processor {
    fn new(c: &Config, g: &Graph, ni: usize, no: usize) -> Result<Arc<Self>, String> {
        if ni > MAX_HARDWARE_CHANNELS || no > MAX_HARDWARE_CHANNELS {
            return Err("本版最多转发每方向128个硬件通道，不会截断声卡通道".into());
        }
        let buses = (0..g.bus_count.max(1))
            .map(Mapping::open)
            .collect::<Result<Vec<_>, _>>()?;
        if buses.iter().any(|b| b.shared().engine_live()) {
            return Err("另一实例正在使用音频引擎，请先停止旧版".into());
        }
        let hardware = HardwareMapping::open()?;
        let h = hardware.shared();
        h.generation.store(0, Ordering::Release);
        h.input_channels.store(ni as u32, Ordering::Release);
        h.output_channels.store(no as u32, Ordering::Release);
        h.virtual_buses.store(g.bus_count as u32, Ordering::Release);
        h.engine_frames.store(0, Ordering::Release);
        h.to_daw.dropped.store(0, Ordering::Relaxed);
        h.from_daw.dropped.store(0, Ordering::Relaxed);
        h.client_buffer.store(c.buffer as u32, Ordering::Release);
        h.engine_block.store(c.buffer as u32, Ordering::Release);
        h.safety_blocks
            .store(u32::from(c.io_ms >= 8), Ordering::Release);
        h.input_latency.store(c.buffer as u32, Ordering::Release);
        h.output_latency.store(c.buffer as u32, Ordering::Release);
        h.from_daw.discard();
        let pid = std::process::id();
        for b in &buses {
            let s = b.shared();
            s.engine_owner.store(pid, Ordering::Release);
            s.rate.store(c.rate, Ordering::Release);
            s.to_engine.discard();
        }
        let mut sources = Vec::new();
        for n in &g.inputs {
            let source = if let Some(c) = n.key.strip_prefix("hardware:") {
                Source::Hardware(c.parse::<usize>().map_err(|_| "输入通道无效")?)
            } else if let Some(c) = n.key.strip_prefix("system:") {
                Source::System(c.parse::<usize>().map_err(|_| "系统通道无效")?)
            } else if n.key.starts_with("virtual:") {
                let p = n.key.split(':').collect::<Vec<_>>();
                Source::Virtual(
                    p[1].parse().map_err(|_| "总线无效")?,
                    p[2].parse().map_err(|_| "通道无效")?,
                )
            } else {
                // Reconfigure always appends the dynamic application pairs last.
                break;
            };
            sources.push(source);
        }
        let output_ports = g
            .outputs
            .iter()
            .map(|n| {
                if let Some(c) = n.key.strip_prefix("hardware:") {
                    (0, c.parse::<usize>().unwrap(), 0)
                } else {
                    let p = n.key.split(':').collect::<Vec<_>>();
                    (
                        if p[0] == "virtual" { 1 } else { 2 },
                        p[1].parse::<usize>().unwrap(),
                        p[2].parse::<usize>().unwrap(),
                    )
                }
            })
            .collect();
        let initial = Plan::silent(g.bus_count, no, sources.len(), g.outputs.len());
        let capacity = sources.len() + 2 * MAX_APPLICATIONS;
        let p = Arc::new(Self {
            signal: BlockSignal::open(pid, true),
            input_period: AtomicU32::new(0),
            failed: AtomicBool::new(false),
            overruns: AtomicU64::new(0),
            capture_underruns: AtomicU64::new(0),
            resyncs: AtomicU64::new(0),
            latency_reported: AtomicBool::new(false),
            io_ms: c.io_ms.clamp(2, 8),
            return_underruns: AtomicU64::new(0),
            return_skipped: AtomicU64::new(0),
            usb_underruns: AtomicU64::new(0),
            callback_peak_us: AtomicU64::new(0),
            buses,
            virtual_buses: g.bus_count,
            hardware,
            physical_inputs: ni,
            physical_outputs: no,
            capture_multi: zero_box(),
            loopback: zero_box(),

            windows_capture: (0..g.bus_count).map(|_| zero_box()).collect(),
            windows_render: (0..g.bus_count).map(|_| zero_box()).collect(),
            windows_render_enabled: (0..g.bus_count).map(|_| AtomicBool::new(false)).collect(),
            windows_render_heartbeat: (0..g.bus_count).map(|_| AtomicU64::new(0)).collect(),
            windows_capture_frames: (0..g.bus_count).map(|_| AtomicU64::new(0)).collect(),
            windows_render_frames: (0..g.bus_count).map(|_| AtomicU64::new(0)).collect(),
            system_driver_active: AtomicBool::new(false),
            buffer: c.buffer,
            active: AtomicBool::new(true),
            sources,
            output_ports,
            peaks: (0..capacity + g.outputs.len())
                .map(|_| AtomicU32::new(0))
                .collect(),
            plan: Mutex::new(Arc::new(initial)),
            retired_plans: Mutex::new(Vec::new()),
            frames: AtomicU64::new(0),
            clips: AtomicU64::new(0),
            mix_peaks: (0..(g.bus_count + no) * 2)
                .map(|_| AtomicU32::new(0))
                .collect(),
            overlaps: (0..g.bus_count + no).map(|_| AtomicU64::new(0)).collect(),
            errors: Mutex::new(Vec::new()),
            rate: c.rate,
            pid,
        });
        Ok(p)
    }
    pub fn app_state(&self, slot: usize) -> Option<crate::process_capture::CaptureState> {
        let plan = self.plan();
        let state = plan.apps.get(slot)?.state.try_lock().ok()?.clone();
        Some(state)
    }
    pub fn sync(
        &self,
        g: &Graph,
        panic: bool,
        active: Option<&std::collections::BTreeSet<(usize, usize)>>,
    ) {
        let current = self.plan();
        let mut next = Plan::build(g, panic, active);
        if !panic
            && current.input_gain.len() == next.input_gain.len()
            && current.output_gain.len() == next.output_gain.len()
        {
            next.ramp = Ramp {
                frames: self.rate as usize / 500,
                inputs: current.input_gain.clone(),
                outputs: current.output_gain.clone(),
                start: next
                    .connections
                    .iter()
                    .map(|&(i, o, _)| {
                        current
                            .connections
                            .binary_search_by_key(&(i, o), |&(a, b, _)| (a, b))
                            .map_or(0.0, |idx| current.connections[idx].2)
                    })
                    .collect(),
            };
        }
        next.apps = app_inputs(g, &current.apps, self.rate);
        self.publish(Arc::new(next));
    }
}
impl Plan {
    // Only the UI may arm a matching revision, after reconciling pending edits.
    fn silent(buses: usize, physical: usize, inputs: usize, outputs: usize) -> Self {
        Self {
            ramp: Ramp::default(),
            apps: Vec::new(),
            windows_only: vec![true; buses],
            matrix_only: vec![true; physical],
            connections: Vec::new(),
            input_gain: vec![0.0; inputs],
            output_gain: vec![0.0; outputs],
        }
    }

    #[cfg(test)]
    fn from_graph(g: &Graph, panic: bool) -> Self {
        Self::build(g, panic, None)
    }
    fn build(
        g: &Graph,
        panic: bool,
        active: Option<&std::collections::BTreeSet<(usize, usize)>>,
    ) -> Self {
        let node_gain = |n: &Node| if n.mute { 0.0 } else { gain(n.fader) };
        let mut connections = Vec::new();
        let mut include = |i: usize, o: usize| {
            let r = g.routes[i][o];
            if r.on && !r.mute && !panic {
                let v = node_gain(&g.inputs[i]) * gain(r.fader) * node_gain(&g.outputs[o]);
                if v != 0.0 {
                    connections.push((i, o, v));
                }
            }
        };
        if let Some(keys) = active {
            for &(i, o) in keys {
                include(i, o);
            }
        } else {
            for (i, row) in g.routes.iter().enumerate() {
                for o in 0..row.len() {
                    include(i, o);
                }
            }
        }
        Self {
            ramp: Ramp::default(),
            apps: Vec::new(),
            windows_only: (0..g.bus_count)
                .map(|b| g.windows_only.contains(&b))
                .collect(),
            matrix_only: (0..g.counts().1)
                .map(|ch| g.matrix_only.contains(&ch))
                .collect(),
            connections,
            input_gain: g
                .inputs
                .iter()
                .map(|n| if panic { 0.0 } else { node_gain(n) })
                .collect(),
            output_gain: g
                .outputs
                .iter()
                .map(|n| if panic { 0.0 } else { node_gain(n) })
                .collect(),
        }
    }
}
impl Processor {
    pub fn silence(&self) {
        self.publish(Arc::new(Plan::silent(
            self.virtual_buses,
            self.physical_outputs,
            self.sources.len(),
            self.output_ports.len(),
        )));
    }
    fn publish(&self, new_plan: Arc<Plan>) {
        let old = std::mem::replace(&mut *self.plan.lock().unwrap(), new_plan);
        let mut retired = self.retired_plans.lock().unwrap();
        retired.retain(|plan| Arc::strong_count(plan) > 1);
        retired.push(old);
    }

    pub fn plan(&self) -> Arc<Plan> {
        self.plan.lock().unwrap().clone()
    }
    fn update_plan(&self, plan: &mut Arc<Plan>, scratch: &mut FrameScratch) {
        if let Ok(p) = self.plan.try_lock() {
            if !Arc::ptr_eq(plan, &p) {
                *plan = p.clone();
                scratch.ramp_frame = 0;
            }
        }
    }
    fn begin(&self, scratch: &mut FrameScratch, frames: usize) {
        scratch.block = frames;
        scratch.started = std::time::Instant::now();
        let h = self.hardware.shared();
        if h.engine_block.load(Ordering::Relaxed) != frames as u32 {
            if !self.latency_reported.load(Ordering::Acquire) {
                h.input_latency.store(frames as u32, Ordering::Release);
                h.output_latency.store(frames as u32, Ordering::Release);
            }
            h.engine_block.store(frames as u32, Ordering::Release);
        }
        scratch.peaks.fill(0.0);
        scratch.mix_peaks.fill(0.0);
        scratch.overlaps.fill(false);
        scratch.processed_frames = 0;
        scratch.clips = 0;
        let backlog = self.loopback.available() as usize;
        let target = frames.max(self.rate as usize / 50);
        if backlog > target + self.rate as usize / 100 {
            self.loopback.skip(backlog - target);
            self.resyncs.fetch_add(1, Ordering::Relaxed);
        }
        let read = self
            .loopback
            .pop_frames(frames, |f, v| scratch.system[f] = v);
        scratch.system[read..frames].fill([0.0; 2]);
        let now = clock_ms();
        for b in &self.buses {
            if self.active.load(Ordering::Acquire) {
                b.shared().heartbeat.store(now, Ordering::Release);
            }
        }
        for b in 0..self.virtual_buses {
            scratch.windows_readers[b].set_block(frames);
            scratch.windows_active[b] =
                self.windows_capture[b].available() != 0 || scratch.windows_readers[b].active();
            if now.saturating_sub(self.windows_render_heartbeat[b].load(Ordering::Relaxed)) > 200 {
                self.windows_render_enabled[b].store(false, Ordering::Release);
            }
            scratch.windows_render_enabled[b] =
                self.windows_render_enabled[b].load(Ordering::Relaxed);
        }
        let epoch = h.client_epoch.load(Ordering::Acquire);
        let live =
            self.buses[0].shared().client_live() && (scratch.client || scratch.epoch != epoch);
        if live && scratch.epoch != epoch {
            h.from_daw.discard();
            for bus in &self.buses {
                bus.shared().to_engine.discard();
            }
            scratch.gate = ReturnGate::default();
            scratch.epoch = epoch;
            h.client_start
                .store(self.frames.load(Ordering::Relaxed), Ordering::Relaxed);
            h.accepted_epoch.store(epoch, Ordering::Release);
        }
        scratch.client = live;
        let before = scratch.gate.underruns;
        scratch.read_daw = live
            && scratch.gate.begin(
                h.from_daw.available(),
                frames,
                h.client_buffer.load(Ordering::Acquire) as usize,
                h.safety_blocks.load(Ordering::Relaxed) as usize,
            );
        if before != scratch.gate.underruns {
            self.return_underruns.fetch_add(1, Ordering::Relaxed);
        }
        if scratch.read_daw && scratch.gate.skipped != 0 {
            let skip = scratch.gate.skipped;
            h.from_daw.skip(skip);
            for bus in &self.buses {
                bus.shared().to_engine.skip(skip);
            }
            self.return_skipped
                .fetch_add(skip as u64, Ordering::Relaxed);
        }
        if scratch.read_daw {
            let n = self.physical_outputs;
            for (bus, m) in self.buses.iter().enumerate() {
                m.shared()
                    .to_engine
                    .pop_frames(frames, |f, v| scratch.virtual_return[bus * frames + f] = v);
            }
            h.from_daw.pop_block(frames, n, |f, row| {
                scratch.daw_out[f * n..(f + 1) * n].copy_from_slice(row)
            });
        }
    }
    fn frame(&self, physical: &[f32], output: &mut [f32], plan: &Plan, scratch: &mut FrameScratch) {
        let f = scratch.processed_frames as usize;
        let system = scratch.system[f];
        for (slot, app) in plan.apps.iter().enumerate() {
            let i = self.sources.len() + slot * 2;
            if scratch.processed_frames == 0 {
                let queued = app.queue.available() as usize;
                let target = (self.rate as usize / 50).max(scratch.block);
                if queued > target + self.rate as usize / 100 {
                    app.queue.skip(queued - target);
                    self.resyncs.fetch_add(1, Ordering::Relaxed);
                }
                let block =
                    &mut scratch.app_audio[slot * scratch.block..(slot + 1) * scratch.block];
                let read = app.queue.pop_frames(block.len(), |idx, v| block[idx] = v);
                block[read..].fill([0.0; 2]);
            }
            for (ch, v) in scratch.app_audio[slot * scratch.block + f]
                .into_iter()
                .enumerate()
            {
                let v = if v.is_finite() { v } else { 0.0 };
                scratch.sources[i + ch] = v;
                scratch.peaks[i + ch] = scratch.peaks[i + ch].max(v.abs());
            }
        }
        let client = scratch.client;
        for bus in 0..self.virtual_buses {
            // Reader state belongs exclusively to this output callback.
            let windows = if scratch.windows_active[bus] {
                scratch.windows_readers[bus].next(&self.windows_capture[bus])
            } else {
                [0.0; 2]
            };
            let asio = if scratch.read_daw {
                scratch.virtual_return[bus * scratch.block + f]
            } else {
                [0.0; 2]
            };
            scratch.observe(bus, windows[0], asio[0]);
            scratch.observe(bus, windows[1], asio[1]);
            scratch.virtuals[bus] = if plan.windows_only[bus] {
                windows
            } else {
                [windows[0] + asio[0], windows[1] + asio[1]]
            };
        }
        for (i, source) in self.sources.iter().enumerate() {
            let value = match *source {
                Source::Hardware(ch) => physical.get(ch).copied().unwrap_or(0.0),
                Source::System(ch) => system[ch],
                Source::Virtual(bus, ch) => scratch.virtuals[bus][ch],
            };
            let value = if value.is_finite() { value } else { 0.0 };
            scratch.sources[i] = value;
            scratch.peaks[i] = scratch.peaks[i].max(value.abs());
            if let Source::Hardware(ch) = source {
                if client {
                    scratch.daw_in[f * self.physical_inputs + *ch] = value
                        * plan.ramp.value(
                            &plan.ramp.inputs,
                            i,
                            plan.input_gain[i],
                            scratch.ramp_frame,
                        );
                }
            }
        }
        scratch.mixed.fill(0.0);
        for (idx, &(i, o, gain)) in plan.connections.iter().enumerate() {
            let gain = plan
                .ramp
                .value(&plan.ramp.start, idx, gain, scratch.ramp_frame);
            scratch.mixed[o] += scratch.sources[i] * gain;
        }

        output.fill(0.0);
        for (o, &(kind, a, b)) in self.output_ports.iter().enumerate() {
            let value = scratch.mixed[o]
                + if kind == 0 {
                    let daw = if scratch.read_daw {
                        scratch.daw_out[f * self.physical_outputs + a]
                            * plan.ramp.value(
                                &plan.ramp.outputs,
                                o,
                                plan.output_gain[o],
                                scratch.ramp_frame,
                            )
                    } else {
                        0.0
                    };
                    scratch.observe(self.virtual_buses + a, scratch.mixed[o], daw);
                    if plan.matrix_only[a] {
                        0.0
                    } else {
                        daw
                    }
                } else {
                    0.0
                };
            let value = if value.is_finite() { value } else { 0.0 };
            if value.abs() > 1.0 {
                scratch.clips += 1;
            }
            if kind == 0 {
                output[a] = value.clamp(-1.0, 1.0);
            } else {
                scratch.sends[a * scratch.block + f][b] = value.clamp(-1.0, 1.0);
            }
            let peak_index = self.sources.len() + 2 * MAX_APPLICATIONS + o;
            scratch.peaks[peak_index] = scratch.peaks[peak_index].max(value.abs());
        }
        scratch.ramp_frame = scratch.ramp_frame.saturating_add(1);
        scratch.processed_frames += 1;
    }

    fn finish(&self, scratch: &FrameScratch) {
        let count = scratch.block;
        let h = self.hardware.shared();
        if scratch.client && h.client_epoch.load(Ordering::Acquire) == scratch.epoch {
            let n = self.physical_inputs;
            // Admit the complete physical and virtual block or none of it.
            if self
                .buses
                .iter()
                .all(|m| m.shared().to_client.available() as usize + count <= HARDWARE_CAPACITY)
            {
                h.to_daw.push_block(count, n, |f, row| {
                    if f == 0 {
                        for (bus, m) in self.buses.iter().enumerate() {
                            m.shared().to_client.push_frames_limited(
                                scratch.sends[bus * count..(bus + 1) * count]
                                    .iter()
                                    .copied(),
                                HARDWARE_CAPACITY,
                            );
                        }
                    }
                    row.copy_from_slice(&scratch.daw_in[f * n..(f + 1) * n]);
                });
            } else {
                h.to_daw.dropped.fetch_add(count as u32, Ordering::Relaxed);
            }
        }
        // Wake the host as soon as its samples are ready, before updating meters.
        let frames = self
            .frames
            .fetch_add(scratch.processed_frames, Ordering::Relaxed)
            + scratch.processed_frames;
        self.hardware
            .shared()
            .engine_frames
            .store(frames, Ordering::Release);
        if scratch.client {
            if let Some(signal) = &self.signal {
                signal.notify();
            }
        }
        for (bus, enabled) in scratch.windows_render_enabled.iter().enumerate() {
            if *enabled {
                self.windows_render[bus].push_frames(
                    scratch.sends[bus * count..(bus + 1) * count]
                        .iter()
                        .copied(),
                );
            }
        }
        for (meter, peak) in self.mix_peaks.iter().zip(&scratch.mix_peaks) {
            if *peak > 0.0 {
                meter.fetch_max(peak.to_bits(), Ordering::Relaxed);
            }
        }
        for (count, overlap) in self.overlaps.iter().zip(&scratch.overlaps) {
            if *overlap {
                count.fetch_add(1, Ordering::Relaxed);
            }
        }
        // Publish once per audio block instead of an atomic read/modify/write
        // for every sample and every meter. UI polling still receives each block's peak.
        for (index, &peak) in scratch.peaks.iter().enumerate() {
            if peak > 0.0 {
                self.peak(index, peak);
            }
        }
        if scratch.clips > 0 {
            self.clips.fetch_add(scratch.clips, Ordering::Relaxed);
        }
        if scratch.started.elapsed().as_nanos() * self.rate as u128
            > scratch.processed_frames as u128 * 1_000_000_000
        {
            self.overruns.fetch_add(1, Ordering::Relaxed);
        }
        self.callback_peak_us.fetch_max(
            scratch.started.elapsed().as_micros() as u64,
            Ordering::Relaxed,
        );
        self.usb_underruns.store(
            scratch
                .windows_readers
                .iter()
                .map(|r| r.underruns as u64)
                .sum(),
            Ordering::Relaxed,
        );
    }
    fn peak(&self, i: usize, v: f32) {
        let _ = self.peaks[i].fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
            Some(f32::from_bits(old).max(v).to_bits())
        });
    }
    pub fn take_peaks(&self) -> Vec<f32> {
        let used = self.plan().apps.len() * 2 + self.sources.len();
        self.peaks[..used]
            .iter()
            .chain(&self.peaks[self.sources.len() + 2 * MAX_APPLICATIONS..])
            .map(|p| f32::from_bits(p.swap(0, Ordering::Relaxed)))
            .collect()
    }
    fn fault(&self, _: cpal::StreamError) {
        self.failed.store(true, Ordering::Release);
    }
}
impl Processor {
    fn deactivate(&self) {
        if !self.active.swap(false, Ordering::AcqRel) {
            return;
        }
        self.hardware
            .shared()
            .generation
            .store(0, Ordering::Release);
        for b in &self.buses {
            if b.shared().engine_owner.load(Ordering::Acquire) == self.pid {
                b.shared().heartbeat.store(0, Ordering::Release);
                b.shared().engine_owner.store(0, Ordering::Release);
            }
        }
    }
}
impl Drop for Processor {
    fn drop(&mut self) {
        self.deactivate();
    }
}

// All physical input channels share one fractional cursor, even when the
// capture and render devices run on different clocks.
struct InputClock {
    previous: [f32; MAX_HARDWARE_CHANNELS],
    current: [f32; MAX_HARDWARE_CHANNELS],
    phase: f64,
    step: f64,
    ready: bool,
}
impl Default for InputClock {
    fn default() -> Self {
        Self {
            previous: [0.0; MAX_HARDWARE_CHANNELS],
            current: [0.0; MAX_HARDWARE_CHANNELS],
            phase: 0.0,
            step: 1.0,
            ready: false,
        }
    }
}
impl InputClock {
    fn begin(
        &mut self,
        ring: &FrameRing,
        n: usize,
        input: usize,
        output: usize,
        rate: u32,
    ) -> bool {
        let target = (input.max(output).max(1) + (rate as usize / 1000).min(128)).min(MAX_BUFFER);
        let queued = ring.available();
        let mut reset = false;
        if queued > target + (rate as usize / 50).max(target) {
            ring.skip(queued - target);
            self.ready = false;
            reset = true;
        }
        if !self.ready && queued >= target && ring.pop(&mut self.current[..n]) {
            self.ready = true;
            self.phase = 0.0;
            self.step = 1.0;
            self.previous = self.current;
        }
        if self.ready {
            let deviation = ring.available() as f64 + 1.0 - target as f64;
            let desired = 1.0 + (deviation / rate as f64 * 0.25).clamp(-0.005, 0.005);
            self.step += (desired - self.step) * (output as f64 / rate as f64 * 5.0).min(1.0);
        }
        reset
    }
    fn next(&mut self, ring: &FrameRing, out: &mut [f32]) {
        if !self.ready {
            out.fill(0.0);
            return;
        }
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            let n = out.len();
            self.previous[..n].copy_from_slice(&self.current[..n]);
            if !ring.pop(&mut self.current[..n]) {
                self.ready = false;
                out.fill(0.0);
                return;
            }
        }
        for (i, v) in out.iter_mut().enumerate() {
            *v = self.previous[i] + (self.current[i] - self.previous[i]) * self.phase as f32;
        }
        self.phase += self.step;
    }
}
struct FrameScratch {
    system: Vec<[f32; 2]>,
    mix_peaks: Vec<f32>,
    overlaps: Vec<bool>,
    windows_readers: Vec<AdaptiveReader>,
    started: std::time::Instant,
    gate: ReturnGate,
    client: bool,
    epoch: u32,
    read_daw: bool,
    windows_render_enabled: Vec<bool>,
    peaks: Vec<f32>,
    processed_frames: u64,
    clips: u64,
    sources: Vec<f32>,
    mixed: Vec<f32>,
    virtuals: Vec<[f32; 2]>,
    sends: Vec<[f32; 2]>,
    ramp_frame: usize,
    block: usize,
    daw_in: Vec<f32>,
    daw_out: Vec<f32>,
    virtual_return: Vec<[f32; 2]>,
    app_audio: Vec<[f32; 2]>,
    windows_active: Vec<bool>,
}
impl FrameScratch {
    fn observe(&mut self, slot: usize, a: f32, b: f32) {
        let (a, b) = (a.abs(), b.abs());
        self.mix_peaks[slot * 2] = self.mix_peaks[slot * 2].max(a);
        self.mix_peaks[slot * 2 + 1] = self.mix_peaks[slot * 2 + 1].max(b);
        self.overlaps[slot] |= a > 0.0001 && b > 0.0001;
    }

    fn new(p: &Processor) -> Self {
        Self {
            system: vec![[0.0; 2]; MAX_BUFFER],
            mix_peaks: vec![0.0; p.mix_peaks.len()],
            overlaps: vec![false; p.overlaps.len()],
            windows_readers: (0..p.virtual_buses)
                .map(|_| AdaptiveReader::new(p.rate, p.buffer, p.io_ms))
                .collect(),
            started: std::time::Instant::now(),
            gate: ReturnGate::default(),
            client: false,
            epoch: p.hardware.shared().client_epoch.load(Ordering::Acquire),
            read_daw: false,
            windows_render_enabled: vec![false; p.virtual_buses],
            peaks: vec![0.0; p.peaks.len()],
            processed_frames: 0,
            clips: 0,
            sources: vec![0.0; p.sources.len() + 2 * MAX_APPLICATIONS],
            mixed: vec![0.0; p.output_ports.len()],
            virtuals: vec![[0.0; 2]; p.virtual_buses],
            sends: vec![[0.0; 2]; p.virtual_buses * MAX_BUFFER],
            ramp_frame: 0,
            block: 0,
            daw_in: vec![0.0; p.physical_inputs * MAX_BUFFER],
            daw_out: vec![0.0; p.physical_outputs * MAX_BUFFER],
            virtual_return: vec![[0.0; 2]; p.virtual_buses * MAX_BUFFER],
            app_audio: vec![[0.0; 2]; MAX_APPLICATIONS * MAX_BUFFER],
            windows_active: vec![false; p.virtual_buses],
        }
    }
}
struct NativeState {
    scratch: FrameScratch,
    processor: Arc<Processor>,
    buffers: Vec<BufferInfo>,
    types: Vec<i32>,
    frames: usize,
    plan: Arc<Plan>,
}
unsafe impl Send for NativeState {}
static NATIVE: Mutex<Option<NativeState>> = Mutex::new(None);
// One physical ASIO backend at a time. Notifications may race the buffer callback.
static ASIO_EVENTS: AtomicU32 = AtomicU32::new(0);
static ASIO_RATE: AtomicU32 = AtomicU32::new(0);

pub fn take_asio_events() -> u32 {
    ASIO_EVENTS.swap(0, Ordering::AcqRel)
}
unsafe extern "C" fn switch(index: i32, _: i32) {
    if !(0..2).contains(&index) {
        return;
    }
    if let Ok(mut state) = NATIVE.try_lock() {
        if let Some(s) = state.as_mut() {
            s.processor.update_plan(&mut s.plan, &mut s.scratch);
            s.processor.begin(&mut s.scratch, s.frames);
            let mut input = [0.0; MAX_HARDWARE_CHANNELS];
            let mut out = [0.0; MAX_HARDWARE_CHANNELS];
            for f in 0..s.frames {
                for (b, t) in s.buffers.iter().zip(&s.types) {
                    if b.input != 0 {
                        input[b.channel as usize] =
                            asio::read_sample(b.buffers[index as usize], *t, f);
                    }
                }
                s.processor.frame(
                    &input[..s.processor.physical_inputs],
                    &mut out[..s.processor.physical_outputs],
                    &s.plan,
                    &mut s.scratch,
                );
                for (b, t) in s.buffers.iter().zip(&s.types) {
                    if b.input == 0 {
                        asio::write_sample(
                            b.buffers[index as usize],
                            *t,
                            f,
                            out[b.channel as usize],
                        );
                    }
                }
            }
            s.processor.finish(&s.scratch);
        }
    }
}
pub fn asio_reason(flags: u32) -> String {
    [
        (1, "采样率变化"),
        (2, "驱动请求重置"),
        (4, "缓冲变化"),
        (8, "驱动请求重新同步"),
    ]
    .into_iter()
    .filter_map(|(bit, reason)| (flags & bit != 0).then_some(reason))
    .collect::<Vec<_>>()
    .join("、")
}
unsafe extern "C" fn changed(rate: f64) {
    if (rate - ASIO_RATE.load(Ordering::Acquire) as f64).abs() > 1.0 {
        ASIO_EVENTS.fetch_or(1, Ordering::Release);
    }
}
unsafe extern "C" fn message(selector: i32, value: i32, _: *mut c_void, _: *mut f64) -> i32 {
    match selector {
        1 => matches!(value, 1 | 2 | 3 | 4 | 5) as i32,
        2 => 2,
        3..=5 => {
            ASIO_EVENTS.fetch_or(1 << (selector - 2), Ordering::Release);
            1
        }
        _ => 0,
    }
}
pub struct Engine {
    native: Option<Asio>,
    streams: Vec<cpal::Stream>,
    app_captures: Vec<(Arc<AppInput>, crate::process_capture::ProcessCapture)>,
    pub system_transport: Option<crate::usb_audio::Transport>,
    pub processor: Arc<Processor>,
    pub description: String,
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.processor.deactivate();
        crate::usb_audio::log(&format!(
            "Stopping mixer: hardware {} in / {} out, raw input drops={}, raw output drops={}",
            self.processor.physical_inputs,
            self.processor.physical_outputs,
            self.processor
                .hardware
                .shared()
                .to_daw
                .dropped
                .load(Ordering::Relaxed),
            self.processor
                .hardware
                .shared()
                .from_daw
                .dropped
                .load(Ordering::Relaxed)
        ));
        self.processor
            .hardware
            .shared()
            .generation
            .store(0, Ordering::Release);
        for (_, capture) in &self.app_captures {
            capture.request_stop();
        }
        self.streams.clear();
        if let Some(mut d) = self.native.take() {
            d.dispose();
            if let Ok(mut n) = NATIVE.lock() {
                *n = None;
            }
            drop(d);
        }
        // A callback already in flight at deactivate() may have refreshed this lease.
        for b in &self.processor.buses {
            if b.shared().engine_owner.load(Ordering::Acquire) == 0 {
                b.shared().heartbeat.store(0, Ordering::Release);
            }
        }
        self.app_captures.clear();
        self.system_transport = None;
    }
}
pub fn wasapi_devices() -> (Vec<String>, Vec<String>) {
    let h = cpal::default_host();
    (
        h.input_devices()
            .map(|v| v.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default(),
        h.output_devices()
            .map(|v| v.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default(),
    )
}
fn device(input: bool, name: &str) -> Result<cpal::Device, String> {
    let h = cpal::default_host();
    let d = if name.is_empty() {
        if input {
            h.default_input_device()
        } else {
            h.default_output_device()
        }
        .ok_or("没有可用的 Windows 音频设备")?
    } else {
        let mut ds = if input {
            h.input_devices()
        } else {
            h.output_devices()
        }
        .map_err(|e| e.to_string())?;
        ds.find(|d| d.name().ok().as_deref() == Some(name))
            .ok_or_else(|| format!("设备已断开：{name}"))?
    };
    if crate::usb_audio::is_virtual(&d.name().unwrap_or_default()) {
        return Err("请选择实体声卡，不能把本软件的虚拟设备作为硬件后端".into());
    }
    Ok(d)
}
fn config(d: &cpal::Device, input: bool, rate: u32) -> Result<cpal::SupportedStreamConfig, String> {
    let values: Vec<_> = if input {
        d.supported_input_configs()
            .map_err(|e| e.to_string())?
            .collect()
    } else {
        d.supported_output_configs()
            .map_err(|e| e.to_string())?
            .collect()
    };
    let preferred = if input {
        d.default_input_config()
    } else {
        d.default_output_config()
    }
    .ok()
    .map(|c| c.channels());
    values
        .into_iter()
        .filter(|c| {
            c.channels() > 0
                && c.channels() as usize <= MAX_HARDWARE_CHANNELS
                && c.min_sample_rate().0 <= rate
                && c.max_sample_rate().0 >= rate
                && matches!(
                    c.sample_format(),
                    cpal::SampleFormat::F32 | cpal::SampleFormat::I16 | cpal::SampleFormat::U16
                )
        })
        .max_by_key(|c| {
            (
                Some(c.channels()) == preferred,
                c.sample_format() == cpal::SampleFormat::F32,
                c.channels(),
            )
        })
        .map(|c| c.with_sample_rate(cpal::SampleRate(rate)))
        .ok_or_else(|| format!("设备不支持 {rate} Hz 或所需格式"))
}
fn input_stream(
    d: &cpal::Device,
    c: &cpal::SupportedStreamConfig,
    p: Arc<Processor>,
    loopback: bool,
) -> Result<cpal::Stream, String> {
    let channels = c.channels() as usize;
    let cfg = c.clone().config();
    let ep = p.clone();
    let err = move |e| ep.fault(e);
    macro_rules! build {
        ($t:ty) => {
            d.build_input_stream(
                &cfg,
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    use cpal::Sample;
                    for block in data.chunks(channels * MAX_BUFFER) {
                        if loopback {
                            p.loopback
                                .push_frames(block.chunks_exact(channels).map(|f| {
                                    [
                                        f[0].to_sample::<f32>(),
                                        f[usize::from(channels > 1)].to_sample::<f32>(),
                                    ]
                                }));
                        } else {
                            p.input_period
                                .store((block.len() / channels) as u32, Ordering::Relaxed);
                            p.capture_multi.push_block(
                                block.len() / channels,
                                channels,
                                |f, row| {
                                    for (dst, src) in row.iter_mut().zip(&block[f * channels..]) {
                                        *dst = src.to_sample::<f32>();
                                    }
                                },
                            );
                        }
                    }
                },
                err,
                None,
            )
        };
    }
    match c.sample_format() {
        cpal::SampleFormat::F32 => build!(f32),
        cpal::SampleFormat::I16 => build!(i16),
        cpal::SampleFormat::U16 => build!(u16),
        _ => return Err("不支持的输入格式".into()),
    }
    .map_err(|e| e.to_string())
}
impl Engine {
    // Only the control thread creates/joins capture workers. The plan owns
    // each queue by identity, so a removed app can never feed its successor.
    pub fn reconcile_apps(&mut self) {
        let plan = self.processor.plan();
        self.app_captures
            .retain(|(old, _)| plan.apps.iter().any(|a| Arc::ptr_eq(old, a)));
        for (slot, a) in plan.apps.iter().enumerate() {
            if !self.app_captures.iter().any(|(old, _)| Arc::ptr_eq(old, a)) {
                self.app_captures.push((
                    a.clone(),
                    crate::process_capture::ProcessCapture::start(&a.target, a.clone(), slot),
                ));
            }
        }
    }
    pub fn start(c: &Config, g: &mut Graph, self_caps: &Capabilities) -> Result<Self, String> {
        if g.bus_count == 0 {
            g.bus_count = 1;
            let (ni, no) = g.counts();
            g.reconfigure(ni, no);
        }
        if !g.valid() {
            return Err("场景路由不完整".into());
        }
        if Mapping::open(0)?.shared().engine_live() {
            return Err("请先停止另一个 Soon Link Pro 音频引擎".into());
        }
        let mut engine = if c.backend == 1 {
            let d = asio::devices()
                .into_iter()
                .find(|d| {
                    d.name == c.asio_name
                        && d.clsid != UNIFIED_GUID
                        && !d.name.starts_with("Patchbay ASIO")
                })
                .ok_or("请选择实体 ASIO 声卡")?;
            let mut a = Asio::open(&d)?;
            let (ni, no) = a.channels()?;
            if ni < 0
                || no < 1
                || ni as usize > MAX_HARDWARE_CHANNELS
                || no as usize > MAX_HARDWARE_CHANNELS
            {
                return Err("声卡通道数量无效或超过每方向128通道".into());
            }
            a.set_rate(c.rate as f64)?;
            if (a.sample_rate()? - c.rate as f64).abs() > 1.0 {
                return Err("声卡采样率未切换成功".into());
            }
            let (min, max, pref, gran) = a.sizes()?;
            *self_caps.lock().unwrap() = Some((d.name.clone(), (min, max, pref, gran)));
            if !valid_buffer(c.buffer, (min, max, pref, gran)) {
                return Err(format!(
                    "声卡缓冲要求 {min}–{max}，建议 {pref} 帧，步进 {gran}"
                ));
            }
            g.reconfigure(ni as usize, no as usize);
            g.set_device_names(true, &asio_channel_names(&a, true, ni as usize, &d.name)?);
            g.set_device_names(false, &asio_channel_names(&a, false, no as usize, &d.name)?);
            let p = Processor::new(c, g, ni as usize, no as usize)?;
            let mut buffers = (0..ni)
                .map(|channel| BufferInfo {
                    input: 1,
                    channel,
                    buffers: [ptr::null_mut(); 2],
                })
                .chain((0..no).map(|channel| BufferInfo {
                    input: 0,
                    channel,
                    buffers: [ptr::null_mut(); 2],
                }))
                .collect::<Vec<_>>();
            let types = buffers
                .iter()
                .map(|b| {
                    a.channel_info(b.input != 0, b.channel)
                        .map(|c| c.sample_type)
                })
                .collect::<Result<Vec<_>, _>>()?;
            if let Some(t) = types.iter().find(|t| !asio::supported(**t)) {
                return Err(format!("不支持声卡样本格式 {t}"));
            }
            ASIO_RATE.store(c.rate, Ordering::Release);
            ASIO_EVENTS.store(0, Ordering::Release);
            a.create(
                &mut buffers,
                c.buffer,
                Callbacks {
                    switch: Some(switch),
                    rate_changed: Some(changed),
                    message: Some(message),
                    time_switch: None,
                },
            )?;
            if let Some((input, output)) = a.latencies() {
                let h = p.hardware.shared();
                h.input_latency.store(input, Ordering::Release);
                h.output_latency.store(output, Ordering::Release);
                p.latency_reported.store(true, Ordering::Release);
            }
            *NATIVE.lock().map_err(|e| e.to_string())? = Some(NativeState {
                scratch: FrameScratch::new(&p),
                plan: p.plan(),
                processor: p.clone(),
                buffers,
                types,
                frames: c.buffer,
            });
            p.hardware
                .shared()
                .generation
                .store(clock_ms().max(1), Ordering::Release);
            if let Err(e) = a.start() {
                a.dispose();
                *NATIVE.lock().unwrap() = None;
                return Err(e);
            }
            Self {
                native: Some(a),
                streams: Vec::new(),
                app_captures: Vec::new(),
                system_transport: None,
                processor: p,
                description: format!(
                    "{} · 全部硬件通道 {} 入 / {} 出 · {} 帧",
                    d.name, ni, no, c.buffer
                ),
            }
        } else {
            let output = device(false, &c.output)?;
            let oc = config(&output, false, c.rate)?;
            let no = oc.channels() as usize;
            let input = if c.input == "（不使用输入）" {
                None
            } else {
                let d = device(true, &c.input)?;
                let cfg = config(&d, true, c.rate)?;
                Some((d, cfg))
            };
            let ni = input
                .as_ref()
                .map(|(_, c)| c.channels() as usize)
                .unwrap_or(0);
            g.reconfigure(ni, no);
            if let Some((d, _)) = &input {
                g.set_device_names(
                    true,
                    &endpoint_channel_names(&d.name().unwrap_or_else(|_| "输入设备".into()), ni),
                );
            }
            g.set_device_names(
                false,
                &endpoint_channel_names(&output.name().unwrap_or_else(|_| "输出设备".into()), no),
            );
            let p = Processor::new(c, g, ni, no)?;
            let mut streams = Vec::new();
            if let Some((d, ic)) = input {
                streams.push(input_stream(&d, &ic, p.clone(), false)?);
            }
            if c.loopback {
                streams.push(input_stream(&output, &oc, p.clone(), true)?);
            }
            let cfg = oc.clone().config();
            let pp = p.clone();
            let ep = p.clone();
            let err = move |e| ep.fault(e);
            let mut plan = p.plan();
            let mut scratch = FrameScratch::new(&p);
            let mut input_clock = InputClock::default();
            macro_rules! build {
                ($t:ty) => {
                    output.build_output_stream(
                        &cfg,
                        move |data: &mut [$t], _: &cpal::OutputCallbackInfo| {
                            use cpal::Sample;
                            pp.update_plan(&mut plan, &mut scratch);
                            for block in data.chunks_mut(no * bridge::MAX_BUFFER) {
                                pp.begin(&mut scratch, block.len() / no);
                                let mut input = [0.0; MAX_HARDWARE_CHANNELS];
                                let mut out = [0.0; MAX_HARDWARE_CHANNELS];
                                if ni > 0
                                    && input_clock.begin(
                                        &pp.capture_multi,
                                        ni,
                                        pp.input_period.load(Ordering::Relaxed) as usize,
                                        scratch.block,
                                        pp.rate,
                                    )
                                {
                                    pp.resyncs.fetch_add(1, Ordering::Relaxed);
                                }
                                for f in block.chunks_exact_mut(no) {
                                    if ni > 0 {
                                        input_clock.next(&pp.capture_multi, &mut input[..ni]);
                                    }
                                    pp.frame(&input[..ni], &mut out[..no], &plan, &mut scratch);
                                    for (c, v) in f.iter_mut().enumerate() {
                                        *v = out[c].to_sample::<$t>();
                                    }
                                }
                                pp.finish(&scratch);
                            }
                        },
                        err,
                        None,
                    )
                };
            }
            let stream = match oc.sample_format() {
                cpal::SampleFormat::F32 => build!(f32),
                cpal::SampleFormat::I16 => build!(i16),
                cpal::SampleFormat::U16 => build!(u16),
                _ => return Err("不支持的输出格式".into()),
            }
            .map_err(|e| e.to_string())?;
            streams.push(stream);
            p.hardware
                .shared()
                .generation
                .store(clock_ms().max(1), Ordering::Release);
            for s in &streams {
                s.play().map_err(|e| e.to_string())?;
            }
            Self {
                native: None,
                streams,
                app_captures: Vec::new(),
                system_transport: None,
                processor: p,
                description: format!(
                    "{} · WASAPI {}入/{}出 · 系统缓冲",
                    output.name().unwrap_or_default(),
                    ni,
                    no
                ),
            }
        };
        if c.virtual_devices && g.bus_count > 0 {
            match crate::usb_audio::Transport::start(
                engine.processor.clone(),
                c.buffer,
                c.usb_identity_rate,
            ) {
                Ok(transport) => engine.system_transport = Some(transport),
                Err(error) => {
                    crate::usb_audio::log(&error);
                    if let Ok(mut errors) = engine.processor.errors.lock() {
                        errors.push(error);
                    }
                }
            }
        }
        Ok(engine)
    }
}

fn endpoint_channel_names(name: &str, count: usize) -> Vec<String> {
    (0..count)
        .map(|ch| {
            if count == 1 {
                name.to_string()
            } else {
                format!(
                    "{} · {}",
                    name,
                    if count == 2 {
                        if ch == 0 {
                            "L".into()
                        } else {
                            "R".into()
                        }
                    } else {
                        format!("CH {}", ch + 1)
                    }
                )
            }
        })
        .collect()
}
fn asio_channel_names(
    a: &Asio,
    input: bool,
    count: usize,
    device: &str,
) -> Result<Vec<String>, String> {
    (0..count)
        .map(|ch| {
            let c = a.channel_info(input, ch as i32)?;
            let end = c.name.iter().position(|&c| c == 0).unwrap_or(c.name.len());
            let name = decode_asio_name(&c.name[..end]).trim().to_string();
            Ok(if name.is_empty() {
                format!(
                    "{} · {} {}",
                    device,
                    if input { "IN" } else { "OUT" },
                    ch + 1
                )
            } else {
                format!("{} · {}", device, name)
            })
        })
        .collect()
}
pub type Limits = (i32, i32, i32, i32);
pub type Capabilities = Arc<Mutex<Option<(String, Limits)>>>;
pub fn valid_buffer(frames: usize, (min, max, pref, gran): Limits) -> bool {
    if !(1..=MAX_BUFFER).contains(&frames) || min < 1 || max < min {
        return false;
    }
    let n = frames as i32;
    (min..=max).contains(&n)
        && match gran {
            -1 => frames.is_power_of_two(),
            0 => n == pref,
            1..=i32::MAX => (n - min) % gran == 0,
            _ => false,
        }
}
pub fn refresh_hardware(c: &Config, g: &mut Graph, self_caps: &Capabilities) -> Result<(), String> {
    if c.backend == 1 {
        if c.asio_name.is_empty() {
            g.reconfigure(0, 0);
            return Ok(());
        }
        let d = asio::devices()
            .into_iter()
            .find(|d| {
                d.name == c.asio_name
                    && d.clsid != UNIFIED_GUID
                    && !d.name.starts_with("Patchbay ASIO")
            })
            .ok_or("所选 ASIO 声卡未连接")?;
        let a = Asio::open(&d)?;
        if let Ok(bounds) = a.sizes() {
            *self_caps.lock().unwrap() = Some((d.name.clone(), bounds));
        }
        let (ni, no) = a.channels()?;
        if ni < 0
            || no < 1
            || ni as usize > MAX_HARDWARE_CHANNELS
            || no as usize > MAX_HARDWARE_CHANNELS
        {
            return Err("声卡返回的通道布局无效".into());
        }
        g.reconfigure(ni as usize, no as usize);
        g.set_device_names(true, &asio_channel_names(&a, true, ni as usize, &d.name)?);
        g.set_device_names(false, &asio_channel_names(&a, false, no as usize, &d.name)?);
    } else {
        let output = device(false, &c.output)?;
        let no = config(&output, false, c.rate)?.channels() as usize;
        let input = if c.input == "（不使用输入）" {
            None
        } else {
            let d = device(true, &c.input)?;
            let ni = config(&d, true, c.rate)?.channels() as usize;
            Some((d, ni))
        };
        let ni = input.as_ref().map(|(_, n)| *n).unwrap_or(0);
        g.reconfigure(ni, no);
        if let Some((d, n)) = input {
            g.set_device_names(
                true,
                &endpoint_channel_names(&d.name().unwrap_or_default(), n),
            );
        }
        g.set_device_names(
            false,
            &endpoint_channel_names(&output.name().unwrap_or_default(), no),
        );
    }
    Ok(())
}

fn decode_asio_name(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(
            codepage: u32,
            flags: u32,
            bytes: *const u8,
            count: i32,
            out: *mut u16,
            length: i32,
        ) -> i32;
    }
    unsafe {
        let count = MultiByteToWideChar(
            0,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        );
        if count > 0 {
            let mut wide = vec![0u16; count as usize];
            MultiByteToWideChar(
                0,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                wide.as_mut_ptr(),
                count,
            );
            String::from_utf16_lossy(&wide)
        } else {
            String::from_utf8_lossy(bytes).to_string()
        }
    }
}

#[cfg(test)]
mod note_tests {
    use super::*;

    #[test]
    fn device_bounds_reject_truncation_and_invalid_steps() {
        assert!(!valid_buffer(usize::MAX, (32, 2048, 128, -1)));
        assert!(!valid_buffer(128 + (1usize << 32), (32, 2048, 128, -1)));
        assert!(!valid_buffer(32, (64, 512, 128, -1)));
        assert!(valid_buffer(192, (64, 512, 128, 64)));
        assert!(!valid_buffer(192, (64, 512, 128, 0)));
    }
    #[test]
    fn hot_switch_never_reuses_the_removed_apps_audio() {
        let mut graph = Graph::new(2, 2);
        for name in ["a.exe", "b.exe"] {
            graph
                .add_application(crate::process_capture::Target {
                    pid: 1,
                    exe: name.into(),
                    display_name: String::new(),
                    speaking: false,
                    audio_active: false,
                })
                .unwrap();
        }
        let before = app_inputs(&graph, &[], 48000);
        before[0].queue.push([1.0; 2]);
        before[1].queue.push([0.25; 2]);
        graph.remove_application("a.exe");
        let after = app_inputs(&graph, &before, 48000);
        assert_eq!(after.len(), 1);
        assert!(Arc::ptr_eq(&after[0], &before[1]));
        assert_eq!(after[0].queue.pop(), Some([0.25; 2]));
    }
    #[test]
    fn input_clock_tracks_both_directions_without_splitting_channels() {
        for delta in [-1, 1] {
            let q: Box<FrameRing> = zero_box();
            let mut clock = InputClock::default();
            for tick in 0..2400 {
                let n = if tick % 50 == 0 { 128 + delta } else { 128 };
                assert!(q.push_block(n as usize, 2, |_, v| v.copy_from_slice(&[0.5, -0.5])));
                assert!(!clock.begin(&q, 2, 128, 128, 48000));
                for _ in 0..128 {
                    let mut out = [0.0; 2];
                    clock.next(&q, &mut out);
                    if tick > 0 {
                        assert_eq!(out, [0.5, -0.5]);
                    }
                }
            }
            assert!(q.available() < 256);
        }
    }

    #[test]
    fn master_mute_blocks_routes_and_both_hardware_directions() {
        let mut graph = Graph::new(2, 2);
        graph.routes[0][0].on = true;
        let muted = Plan::from_graph(&graph, true);
        let initial = Plan::silent(1, 2, graph.inputs.len(), graph.outputs.len());
        assert_eq!(initial.input_gain, muted.input_gain);
        assert_eq!(initial.output_gain, muted.output_gain);
        assert!(initial.connections.is_empty());
        assert_eq!(initial.matrix_only, vec![true, true]);
        assert!(muted.connections.is_empty());
        assert!(muted.input_gain.iter().all(|&g| g == 0.0));
        assert!(muted.output_gain.iter().all(|&g| g == 0.0));
        let live = Plan::from_graph(&graph, false);
        assert_eq!(live.connections, vec![(0, 0, 1.0)]);
    }

    #[test]
    fn device_labels_are_not_scene_edits_but_routes_are() {
        let saved = Graph::new(2, 2);
        let mut current = saved.clone();
        current.set_device_names(true, &["Mic".into(), "Line".into()]);
        assert!(current.same_scene(&saved));
        current.routes[0][1].on = true;
        assert!(!current.same_scene(&saved));
    }

    #[test]
    fn exclusions_follow_remaining_bus_and_survive_scene_reload() {
        let mut graph = Graph::new(2, 2);
        graph.add_bus().unwrap();
        graph.add_bus().unwrap();
        graph.windows_only.insert(2);
        graph.matrix_only.insert(1);
        graph.remove_bus(0).unwrap();
        let saved = serde_json::to_value(graph).unwrap();
        let restored = Graph::from_value(saved).unwrap();
        let plan = Plan::from_graph(&restored, false);
        assert_eq!(plan.windows_only, vec![false, true]);
        assert_eq!(plan.matrix_only, vec![false, true]);
    }

    #[test]
    fn group_notes_keep_original_names_and_directions_after_reload() {
        let mut graph = Graph::new(2, 2);
        let original_inputs: Vec<_> = graph.inputs.iter().map(|n| n.device_name.clone()).collect();
        graph.set_card_name(true, "virtual:0", "人声返送");
        graph.set_card_name(false, "virtual:0", "直播发送");
        let value = serde_json::to_value(&graph).unwrap();
        assert!(value.get("card_names").is_some());
        let restored = Graph::from_value(value).unwrap();
        assert_eq!(
            restored.virtual_name(true, 0),
            format!("{} (人声返送)", crate::usb_audio::name(0))
        );
        assert_eq!(
            restored.virtual_name(false, 0),
            format!("{} (直播发送)", crate::usb_audio::name(0))
        );
        for (index, node) in restored.inputs.iter().enumerate() {
            assert_eq!(node.device_name, original_inputs[index]);
            if node.key.starts_with("virtual:0:") {
                assert_eq!(
                    restored.channel_name(true, index),
                    format!("{} (人声返送)", node.device_name)
                );
            }
        }
    }

    #[test]
    fn removing_note_preserves_routes_gains_and_system_metadata() {
        let mut graph = Graph::new(2, 2);
        graph.inputs[0].fader = 0.37;
        graph.routes[0][0].on = true;
        graph.routes[0][0].fader = 0.61;
        let before = serde_json::to_value(&graph).unwrap();
        graph.set_card_name(true, "hardware:0", "  话筒\n  ");
        assert_eq!(graph.card_name(true, "hardware:0"), Some("话筒"));
        graph.set_card_name(true, "hardware:0", "  ");
        assert_eq!(serde_json::to_value(graph).unwrap(), before);
    }
}
