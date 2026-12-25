//! NVIDIA's own monitoring library, which comes with the graphics driver.
//!
//! It costs about 16 MB of memory while loaded, so the bar does not keep it.
//! It is loaded only while the GPU panel is open, for the two things Windows
//! itself cannot tell: power in watts and fan speed in percent. Closing the
//! panel unloads it again. It is loaded only from the Windows system folder,
//! never from beside the program.

use std::ffi::c_void;

use windows::core::{s, w, PCSTR};
use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

#[repr(C)]
#[derive(Default)]
struct Use {
    gpu: u32,
    memory: u32,
}

/// The memory reading. It keeps the part the driver reserves for itself apart
/// from what programs use, which is how NVIDIA's own tool reports it.
#[repr(C)]
#[derive(Default)]
struct Memory {
    version: u32,
    total: u64,
    reserved: u64,
    free: u64,
    used: u64,
}

type Device = *mut c_void;
type Number = unsafe extern "C" fn(Device, *mut u32) -> u32;

pub struct Nvidia {
    library: HMODULE,
    device: Device,
    stop: unsafe extern "C" fn() -> u32,
    usage: unsafe extern "C" fn(Device, *mut Use) -> u32,
    memory: Option<unsafe extern "C" fn(Device, *mut Memory) -> u32>,
    temperature: unsafe extern "C" fn(Device, u32, *mut u32) -> u32,
    /// Power draw in thousandths of a watt. Not every card reports it.
    power: Option<Number>,
    /// Fan speed in percent. Not every card reports it.
    fan: Option<Number>,
}

/// What NVIDIA's library says about the first card.
pub struct NvidiaInfo {
    pub percent: f32,
    /// (used, in all), in bytes.
    pub memory: Option<(u64, u64)>,
    pub temperature: u32,
    pub watts: Option<f32>,
    pub fan_percent: Option<u32>,
}

unsafe fn find(library: HMODULE, name: PCSTR) -> Option<unsafe extern "system" fn() -> isize> {
    GetProcAddress(library, name)
}

impl Nvidia {
    /// None when there is no NVIDIA card, or its driver is too old.
    pub fn open() -> Option<Self> {
        unsafe {
            let library = LoadLibraryExW(w!("nvml.dll"), HANDLE::default(), LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let opened = Self::start(library);
            if opened.is_none() {
                let _ = FreeLibrary(library);
            }
            opened
        }
    }

    unsafe fn start(library: HMODULE) -> Option<Self> {
        let start: unsafe extern "C" fn() -> u32 = std::mem::transmute(find(library, s!("nvmlInit_v2"))?);
        let stop: unsafe extern "C" fn() -> u32 = std::mem::transmute(find(library, s!("nvmlShutdown"))?);
        let by_index: unsafe extern "C" fn(u32, *mut Device) -> u32 = std::mem::transmute(find(library, s!("nvmlDeviceGetHandleByIndex_v2"))?);
        let usage = std::mem::transmute(find(library, s!("nvmlDeviceGetUtilizationRates"))?);
        let temperature = std::mem::transmute(find(library, s!("nvmlDeviceGetTemperature"))?);
        let memory: Option<unsafe extern "C" fn(Device, *mut Memory) -> u32> =
            find(library, s!("nvmlDeviceGetMemoryInfo_v2")).map(|f| std::mem::transmute(f));
        let power: Option<Number> = find(library, s!("nvmlDeviceGetPowerUsage")).map(|f| std::mem::transmute(f));
        let fan: Option<Number> = find(library, s!("nvmlDeviceGetFanSpeed")).map(|f| std::mem::transmute(f));
        if start() != 0 {
            return None;
        }
        let mut device: Device = std::ptr::null_mut();
        if by_index(0, &mut device) != 0 || device.is_null() {
            stop();
            return None;
        }
        Some(Self { library, device, stop, usage, memory, temperature, power, fan })
    }

    fn number(&self, read: Option<Number>) -> Option<u32> {
        let mut value = 0u32;
        unsafe { (read?(self.device, &mut value) == 0).then_some(value) }
    }

    pub fn read(&self) -> Option<NvidiaInfo> {
        unsafe {
            let mut u = Use::default();
            if (self.usage)(self.device, &mut u) != 0 {
                return None;
            }
            // The library wants the size of the record and its version number in the first field.
            let mut m = Memory { version: std::mem::size_of::<Memory>() as u32 | (2 << 24), ..Default::default() };
            let memory = match self.memory {
                Some(read) if read(self.device, &mut m) == 0 => Some((m.used, m.total)),
                _ => None,
            };
            let mut degrees = 0u32;
            let _ = (self.temperature)(self.device, 0, &mut degrees);
            Some(NvidiaInfo {
                percent: u.gpu as f32,
                memory,
                temperature: degrees,
                watts: self.number(self.power).map(|thousandths| thousandths as f32 / 1000.0),
                fan_percent: self.number(self.fan),
            })
        }
    }
}

impl Drop for Nvidia {
    fn drop(&mut self) {
        unsafe {
            (self.stop)();
            let _ = FreeLibrary(self.library);
        }
    }
}
