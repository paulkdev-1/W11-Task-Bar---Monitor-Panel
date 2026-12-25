//! The graphics card, read through Windows' own graphics interface: the same
//! source Task Manager uses. It works for any brand of card, needs no extra
//! library and no administrator rights, and only reads.

use std::time::Instant;

use windows::Wdk::Graphics::Direct3D::{
    D3DKMTCloseAdapter, D3DKMTEnumAdapters2, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, D3DKMTQueryStatistics,
    D3DKMT_ADAPTERINFO, D3DKMT_ADAPTERREGISTRYINFO, D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_ENUMADAPTERS2,
    D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, D3DKMT_QUERYSTATISTICS, D3DKMT_QUERYSTATISTICS_ADAPTER,
    D3DKMT_QUERYSTATISTICS_NODE, D3DKMT_QUERYSTATISTICS_SEGMENT, D3DKMT_QUERYSTATISTICS_TYPE, KMTQAITYPE_ADAPTERPERFDATA,
    KMTQAITYPE_ADAPTERREGISTRYINFO, KMTQUERYADAPTERINFOTYPE,
};
use windows::Win32::Foundation::LUID;

/// What the bar and the GPU panel show about the card, besides how busy it is.
pub struct GpuInfo {
    pub name: String,
    /// Video memory on the card itself, in bytes.
    pub memory_used: u64,
    pub memory_total: u64,
    /// Degrees Celsius. Not every driver reports it.
    pub temperature: Option<u32>,
    /// Fan speed in turns a minute. Not every driver reports it; 0 can mean the fans are stopped.
    pub fan_rpm: Option<u32>,
}

pub struct Gpu {
    adapter: LUID,
    /// Kept open for the temperature reading; 0 when it could not be opened.
    handle: u32,
    /// The card's engines (drawing, computing, video and so on).
    nodes: u32,
    /// The memory areas that are on the card itself, not borrowed from the PC's memory.
    own_memory: Vec<u32>,
    memory_total: u64,
    name: String,
    /// Working time of each engine at the last reading, in ten-millionths of a second.
    before: Vec<i64>,
    when: Instant,
}

/// Asks Windows one statistics question about an adapter.
fn ask(adapter: LUID, kind: D3DKMT_QUERYSTATISTICS_TYPE, fill: impl FnOnce(&mut D3DKMT_QUERYSTATISTICS)) -> Option<D3DKMT_QUERYSTATISTICS> {
    let mut question = D3DKMT_QUERYSTATISTICS { Type: kind, AdapterLuid: adapter, ..Default::default() };
    fill(&mut question);
    // Windows writes its answer into the same record.
    unsafe { D3DKMTQueryStatistics(&mut question as *mut _ as *const _).is_ok().then_some(question) }
}

/// Asks the driver for one record of information through an open adapter.
fn info<T: Default>(handle: u32, kind: KMTQUERYADAPTERINFOTYPE, prepare: impl FnOnce(&mut T)) -> Option<T> {
    let mut record = T::default();
    prepare(&mut record);
    let mut question = D3DKMT_QUERYADAPTERINFO {
        hAdapter: handle,
        Type: kind,
        pPrivateDriverData: &mut record as *mut T as *mut _,
        PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
    };
    unsafe { D3DKMTQueryAdapterInfo(&mut question).is_ok().then_some(record) }
}

/// An adapter's engine count, its own memory areas, and how much memory those hold.
fn describe(adapter: LUID) -> Option<(u32, Vec<u32>, u64)> {
    let about = ask(adapter, D3DKMT_QUERYSTATISTICS_ADAPTER, |_| {})?;
    let (areas, nodes) = unsafe { (about.QueryResult.AdapterInformation.NbSegments, about.QueryResult.AdapterInformation.NodeCount) };
    let mut own = Vec::new();
    let mut total = 0u64;
    for area in 0..areas.min(64) {
        if let Some(a) = ask(adapter, D3DKMT_QUERYSTATISTICS_SEGMENT, |q| q.Anonymous.QuerySegment.SegmentId = area) {
            let a = unsafe { a.QueryResult.SegmentInformation };
            // "Aperture" areas are borrowed from the PC's main memory; the others are on the card.
            if a.Aperture == 0 {
                own.push(area);
                total += a.CommitLimit;
            }
        }
    }
    Some((nodes.min(256), own, total))
}

impl Gpu {
    /// Finds the main graphics card: the adapter with the most memory of its own.
    pub fn open() -> Option<Self> {
        unsafe {
            let mut list = [D3DKMT_ADAPTERINFO::default(); 16];
            let mut all = D3DKMT_ENUMADAPTERS2 { NumAdapters: list.len() as u32, pAdapters: list.as_mut_ptr() };
            if D3DKMTEnumAdapters2(&mut all).is_err() {
                return None;
            }
            let mut best: Option<(LUID, u32, Vec<u32>, u64)> = None;
            for found in &list[..(all.NumAdapters as usize).min(list.len())] {
                if let Some((nodes, own, total)) = describe(found.AdapterLuid) {
                    if total > best.as_ref().map(|b| b.3).unwrap_or(0) {
                        best = Some((found.AdapterLuid, nodes, own, total));
                    }
                }
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: found.hAdapter });
            }
            let (adapter, nodes, own_memory, memory_total) = best?;
            let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: adapter, hAdapter: 0 };
            let handle = if D3DKMTOpenAdapterFromLuid(&mut open).is_ok() { open.hAdapter } else { 0 };
            let name = info::<D3DKMT_ADAPTERREGISTRYINFO>(handle, KMTQAITYPE_ADAPTERREGISTRYINFO, |_| {})
                .map(|r| {
                    let end = r.AdapterString.iter().position(|&c| c == 0).unwrap_or(r.AdapterString.len());
                    String::from_utf16_lossy(&r.AdapterString[..end])
                })
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "graphics card".to_string());
            let mut gpu = Self { adapter, handle, nodes, own_memory, memory_total, name, before: Vec::new(), when: Instant::now() };
            gpu.before = gpu.working_times();
            Some(gpu)
        }
    }

    fn working_times(&self) -> Vec<i64> {
        (0..self.nodes)
            .map(|node| {
                ask(self.adapter, D3DKMT_QUERYSTATISTICS_NODE, |q| q.Anonymous.QueryNode.NodeId = node)
                    .map(|a| unsafe { a.QueryResult.NodeInformation.GlobalInformation.RunningTime })
                    .unwrap_or(0)
            })
            .collect()
    }

    /// How busy the card was since the last call (0 to 100), and its memory and temperature now.
    /// "Busy" is the share of the time its busiest engine was working, as Task Manager shows it.
    pub fn read(&mut self) -> Option<(f32, GpuInfo)> {
        let now = Instant::now();
        let span = now.duration_since(self.when).as_secs_f64() * 10_000_000.0;
        let times = self.working_times();
        let busiest = times
            .iter()
            .zip(&self.before)
            .map(|(after, before)| (after - before).max(0) as f64 / span.max(1.0))
            .fold(0.0_f64, f64::max);
        self.before = times;
        self.when = now;

        let memory_used = self
            .own_memory
            .iter()
            .filter_map(|&area| ask(self.adapter, D3DKMT_QUERYSTATISTICS_SEGMENT, |q| q.Anonymous.QuerySegment.SegmentId = area))
            .map(|a| unsafe { a.QueryResult.SegmentInformation.BytesResident })
            .sum();
        // Temperature comes in tenths of a degree; 0 means the driver does not report it.
        let health = if self.handle != 0 { info::<D3DKMT_ADAPTER_PERFDATA>(self.handle, KMTQAITYPE_ADAPTERPERFDATA, |r| r.PhysicalAdapterIndex = 0) } else { None };
        let info = GpuInfo {
            name: self.name.clone(),
            memory_used,
            memory_total: self.memory_total,
            temperature: health.filter(|h| h.Temperature > 0).map(|h| (h.Temperature + 5) / 10),
            fan_rpm: health.map(|h| h.FanRPM),
        };
        Some(((busiest * 100.0).clamp(0.0, 100.0) as f32, info))
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.handle });
            }
        }
    }
}
