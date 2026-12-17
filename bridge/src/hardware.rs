use super::*;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForSingleObject,
};

/// Each process owns one handle. The mixer only signals; the driver only waits
/// between callbacks. A coalesced wakeup is fine: engine_frames is the clock.
pub struct BlockSignal(OwnedHandle);
impl BlockSignal {
    pub fn open(pid: u32, create: bool) -> Option<Self> {
        let name: Vec<u16> = format!("Local\\SoonLinkProBlock_v3_{pid}\0")
            .encode_utf16()
            .collect();
        unsafe {
            let handle = if create {
                CreateEventW(std::ptr::null(), 0, 0, name.as_ptr())
            } else {
                const SYNCHRONIZE: u32 = 0x00100000;
                OpenEventW(SYNCHRONIZE, 0, name.as_ptr())
            };
            (!handle.is_null()).then(|| Self(OwnedHandle::from_raw_handle(handle)))
        }
    }
    pub fn notify(&self) {
        unsafe {
            SetEvent(self.0.as_raw_handle());
        }
    }
    pub fn wait(&self) -> bool {
        unsafe {
            WaitForSingleObject(self.0.as_raw_handle(), 5)
                == windows_sys::Win32::Foundation::WAIT_OBJECT_0
        }
    }
}

/// Wait for the worst relative phase of the two block sizes. With equal
/// periods this is exactly one block, even with a very small DAW buffer.
pub fn return_target(engine: usize, host: usize, safety: usize) -> usize {
    let engine = engine.clamp(1, HARDWARE_CAPACITY);
    let host = host.clamp(1, MAX_BUFFER);
    let (mut a, mut b) = (engine, host);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let periods = (host + engine - a).div_ceil(engine) + safety.min(1);
    periods.min(HARDWARE_CAPACITY / engine) * engine
}

/// Decide once per engine block. Never consume half a callback on late delivery.
#[derive(Default)]
pub struct ReturnGate {
    active: bool,
    elapsed: usize,
    pub underruns: u64,
    pub skipped: usize,
}
impl ReturnGate {
    pub fn begin(&mut self, available: usize, engine: usize, host: usize, safety: usize) -> bool {
        self.skipped = 0;
        if engine == 0 {
            return false;
        }
        let target = return_target(engine, host, safety);
        if self.active && available < engine {
            self.underruns += 1;
            self.active = false;
        }
        let warming = self.elapsed < target;
        self.elapsed = self.elapsed.saturating_add(engine);
        if available < engine || (!self.active && warming) {
            return false;
        }
        self.active = true;
        // Keep one jitter block after a missed deadline, but bound stale audio.
        if available > target + engine + host {
            self.skipped = (available - target) / engine * engine;
        }
        true
    }
}
#[repr(C)]
pub struct FrameRing {
    read: AtomicU32,
    write: AtomicU32,
    pub dropped: AtomicU32,
    samples: [AtomicU32; HARDWARE_CAPACITY * MAX_HARDWARE_CHANNELS],
}
impl FrameRing {
    pub fn available(&self) -> usize {
        let available = self
            .write
            .load(Ordering::Acquire)
            .wrapping_sub(self.read.load(Ordering::Relaxed)) as usize;
        if available > HARDWARE_CAPACITY {
            0
        } else {
            available
        }
    }
    pub fn skip(&self, count: usize) {
        let n = count.min(self.available());
        let tail = self.read.load(Ordering::Relaxed);
        self.read
            .store(tail.wrapping_add(n as u32), Ordering::Release);
    }
    /// Publish the DAW block only after its physical and virtual samples are ready.
    pub fn push_block(
        &self,
        frames: usize,
        channels: usize,
        mut fill: impl FnMut(usize, &mut [f32]),
    ) -> bool {
        let head = self.write.load(Ordering::Relaxed);
        let used = head.wrapping_sub(self.read.load(Ordering::Acquire)) as usize;
        if channels > MAX_HARDWARE_CHANNELS
            || frames == 0
            || frames > HARDWARE_CAPACITY.saturating_sub(used)
        {
            self.dropped.fetch_add(frames as u32, Ordering::Relaxed);
            return false;
        }
        let mut raw = [0.0; MAX_HARDWARE_CHANNELS];
        for f in 0..frames {
            raw[..channels].fill(0.0);
            fill(f, &mut raw[..channels]);
            let start =
                (head.wrapping_add(f as u32) as usize % HARDWARE_CAPACITY) * MAX_HARDWARE_CHANNELS;
            for (sample, value) in self.samples[start..start + channels].iter().zip(&raw) {
                sample.store(value.to_bits(), Ordering::Relaxed);
            }
        }
        self.write
            .store(head.wrapping_add(frames as u32), Ordering::Release);
        true
    }
    pub fn discard(&self) {
        self.read
            .store(self.write.load(Ordering::Acquire), Ordering::Release);
    }
    pub fn push(&self, samples: &[f32]) -> bool {
        if samples.len() > MAX_HARDWARE_CHANNELS {
            return false;
        }
        let w = self.write.load(Ordering::Relaxed);
        if w.wrapping_sub(self.read.load(Ordering::Acquire)) as usize >= HARDWARE_CAPACITY {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let base = (w as usize % HARDWARE_CAPACITY) * MAX_HARDWARE_CHANNELS;
        for (c, v) in samples.iter().enumerate() {
            self.samples[base + c].store(v.to_bits(), Ordering::Relaxed);
        }
        self.write.store(w.wrapping_add(1), Ordering::Release);
        true
    }
    pub fn pop_block(
        &self,
        count: usize,
        channels: usize,
        mut deliver: impl FnMut(usize, &[f32]),
    ) -> bool {
        if count == 0 || channels > MAX_HARDWARE_CHANNELS || count > self.available() {
            return false;
        }
        let tail = self.read.load(Ordering::Relaxed);
        let mut frame = [0.0; MAX_HARDWARE_CHANNELS];
        for f in 0..count {
            let base =
                (tail.wrapping_add(f as u32) as usize % HARDWARE_CAPACITY) * MAX_HARDWARE_CHANNELS;
            for (v, sample) in frame[..channels]
                .iter_mut()
                .zip(&self.samples[base..base + channels])
            {
                *v = f32::from_bits(sample.load(Ordering::Relaxed));
            }
            deliver(f, &frame[..channels]);
        }
        self.read
            .store(tail.wrapping_add(count as u32), Ordering::Release);
        true
    }
    pub fn pop(&self, samples: &mut [f32]) -> bool {
        samples.fill(0.0);
        if samples.len() > MAX_HARDWARE_CHANNELS {
            return false;
        }
        let r = self.read.load(Ordering::Relaxed);
        let available = self.write.load(Ordering::Acquire).wrapping_sub(r) as usize;
        if available == 0 || available > HARDWARE_CAPACITY {
            return false;
        }
        let base = (r as usize % HARDWARE_CAPACITY) * MAX_HARDWARE_CHANNELS;
        for (c, v) in samples.iter_mut().enumerate() {
            *v = f32::from_bits(self.samples[base + c].load(Ordering::Relaxed));
        }
        self.read.store(r.wrapping_add(1), Ordering::Release);
        true
    }
}
#[repr(C)]
pub struct HardwareShared {
    pub client_start: AtomicU64,
    pub accepted_epoch: AtomicU32,
    pub engine_block: AtomicU32,
    pub safety_blocks: AtomicU32,
    pub input_latency: AtomicU32,
    pub output_latency: AtomicU32,
    pub client_epoch: AtomicU32,
    pub generation: AtomicU64,
    pub input_channels: AtomicU32,
    pub output_channels: AtomicU32,
    pub client_buffer: AtomicU32,
    pub virtual_buses: AtomicU32,
    pub engine_frames: AtomicU64,
    pub to_daw: FrameRing,
    pub from_daw: FrameRing,
}
pub struct HardwareMapping {
    handle: HANDLE,
    ptr: *mut HardwareShared,
}
unsafe impl Send for HardwareMapping {}
unsafe impl Sync for HardwareMapping {}
impl HardwareMapping {
    pub fn open() -> Result<Self, String> {
        unsafe {
            let name: Vec<_> = "Local\\SoonLinkProHardware_v3\0".encode_utf16().collect();
            let handle = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                std::mem::size_of::<HardwareShared>() as u32,
                name.as_ptr(),
            );
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let view = MapViewOfFile(
                handle,
                FILE_MAP_ALL_ACCESS,
                0,
                0,
                std::mem::size_of::<HardwareShared>(),
            );
            if view.Value.is_null() {
                CloseHandle(handle);
                return Err("Cannot map physical audio channels".into());
            }
            Ok(Self {
                handle,
                ptr: view.Value.cast(),
            })
        }
    }
    pub fn shared(&self) -> &HardwareShared {
        unsafe { &*self.ptr }
    }
}
impl Drop for HardwareMapping {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr.cast(),
            });
            CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_event_keeps_a_wake_sent_before_wait() {
        let pid = std::process::id();
        let source = BlockSignal::open(pid, true).unwrap();
        let listener = BlockSignal::open(pid, false).unwrap();
        source.notify();
        drop(source);
        assert!(listener.wait());
        assert!(!listener.wait());
    }

    #[test]
    fn daw_returns_preserve_order_and_latency_across_block_ratios() {
        for engine in [32, 64, 128, 192, 256, 441, 480, 512, 960, 1024, 2048] {
            for host in [32, 64, 128, 256, 512, 1024, 2048] {
                for safety in [0, 1] {
                    let mut gate = ReturnGate::default();
                    let mut sent = 0;
                    let mut played = 0;
                    let target = return_target(engine, host, safety);
                    if engine == host {
                        assert_eq!(target, engine * (1 + safety));
                    }
                    for tick in 0..4096 {
                        let time = tick * engine;
                        let queued = sent - played;
                        assert!(
                            queued <= HARDWARE_CAPACITY,
                            "{engine}/{host}/{safety} overflow: {queued}"
                        );
                        let read = gate.begin(queued, engine, host, safety);
                        assert_eq!(read, time >= target, "{engine}/{host}/{safety} at {time}");
                        if read {
                            assert_eq!(time - played, target);
                            assert_eq!(gate.skipped, 0);
                            played += engine;
                        }
                        sent = (time + engine) / host * host;
                    }
                    assert_eq!(gate.underruns, 0);
                }
            }
        }
    }

    #[test]
    fn late_return_waits_for_complete_block_and_trims_stale_audio() {
        let mut gate = ReturnGate::default();
        assert!(!gate.begin(0, 128, 64, 0));
        assert!(gate.begin(128, 128, 64, 0));
        assert!(!gate.begin(64, 128, 64, 0));
        assert!(gate.begin(192, 128, 64, 0));
        assert_eq!(gate.underruns, 1);
        assert!(gate.begin(1024, 128, 64, 0));
        assert_eq!(gate.skipped, 896);
    }

    #[test]
    fn return_block_is_published_atomically_across_wrap() {
        // Same zero-initialized atomic layout as the mapping, on a private heap.
        let ring = unsafe {
            let layout = std::alloc::Layout::new::<FrameRing>();
            let ptr = std::alloc::alloc_zeroed(layout).cast::<FrameRing>();
            if ptr.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            Box::from_raw(ptr)
        };
        ring.read.store(u32::MAX - 2, Ordering::Relaxed);
        ring.write.store(u32::MAX - 2, Ordering::Relaxed);
        assert!(ring.push_block(64, 2, |f, data| {
            assert_eq!(ring.available(), 0);
            data[0] = f as f32;
        }));
        assert!(!ring.push_block(HARDWARE_CAPACITY, 2, |_, _| panic!("partial write")));
        assert!(!ring.pop_block(65, 2, |_, _| panic!("partial read")));
        assert!(ring.pop_block(62, 2, |f, row| {
            assert_eq!(ring.available(), 64);
            assert_eq!(row, &[f as f32, 0.0]);
        }));
        for f in 62..64 {
            let mut out = [1.0; 2];
            assert!(ring.pop(&mut out));
            assert_eq!(out, [f as f32, 0.0]);
        }
        assert_eq!(ring.available(), 0);
    }
}
