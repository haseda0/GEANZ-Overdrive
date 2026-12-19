use crate::config::{FLEX_PRESSURE_HIGH_MB, FLEX_RELIEF_TRIGGER_MB};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
};
use windows::Win32::System::Power::{
    CallNtPowerInformation, GetSystemPowerStatus, ProcessorInformation, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
    REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::{
    GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlexModeStatus {
    OptimalDualChannel,
    WarningCrossing,
    SingleChannelPressure,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CpuTelemetry {
    pub logical_cpus: u32,
    pub base_mhz: u32,
    pub current_mhz: u32,
    pub mhz_limit: u32,
    pub load_pct: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryTelemetry {
    pub total_mb: u64,
    pub used_mb: u64,
    pub avail_mb: u64,
    pub commit_used_mb: u64,
    pub commit_limit_mb: u64,
    pub flex_status: FlexModeStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PowerTelemetry {
    pub on_ac: bool,
    pub battery_pct: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StorageTelemetry {
    pub c_free_gb: f64,
    pub d_free_gb: f64,
    pub o_free_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GpuDriverInfo {
    pub name: String,
    pub driver_version: String,
    pub driver_date: String,
    pub is_outdated_2023_or_older: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub cpu: CpuTelemetry,
    pub memory: MemoryTelemetry,
    pub power: PowerTelemetry,
    pub storage: StorageTelemetry,
    pub gpu: GpuDriverInfo,
    pub timer_res_ms: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

#[derive(Default)]
pub struct CpuLoadSampler {
    prev: Option<(u64, u64, u64)>,
    pdh_query: isize,
    pdh_counter: isize,
    pdh_initialized: bool,
    last_perf_pct: f64,
}

impl Drop for CpuLoadSampler {
    fn drop(&mut self) {
        if self.pdh_query != 0 {
            unsafe {
                let _ = PdhCloseQuery(self.pdh_query);
            }
            self.pdh_query = 0;
        }
    }
}

impl CpuLoadSampler {
    fn ensure_pdh(&mut self) {
        if self.pdh_initialized {
            return;
        }
        self.pdh_initialized = true;
        self.last_perf_pct = 100.0;
        let mut query = 0isize;
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 || query == 0 {
            return;
        }
        let path = to_wide_null("\\Processor Information(_Total)\\% Processor Performance");
        let mut counter = 0isize;
        if unsafe { PdhAddEnglishCounterW(query, PCWSTR(path.as_ptr()), 0, &mut counter) } != 0 {
            unsafe {
                let _ = PdhCloseQuery(query);
            }
            return;
        }
        let _ = unsafe { PdhCollectQueryData(query) };
        self.pdh_query = query;
        self.pdh_counter = counter;
    }

    pub fn sample_perf_pct(&mut self) -> f64 {
        self.ensure_pdh();
        if self.pdh_query == 0 || self.pdh_counter == 0 {
            return 100.0;
        }
        if unsafe { PdhCollectQueryData(self.pdh_query) } != 0 {
            return self.last_perf_pct;
        }
        let mut val = PDH_FMT_COUNTERVALUE::default();
        if unsafe {
            PdhGetFormattedCounterValue(self.pdh_counter, PDH_FMT_DOUBLE, None, &mut val)
        } == 0
        {
            let d = unsafe { val.Anonymous.doubleValue };
            if d.is_finite() && d > 1.0 && d < 600.0 {
                self.last_perf_pct = d;
            }
        }
        self.last_perf_pct
    }

    pub fn sample_load_pct(&mut self) -> f32 {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let ok = unsafe {
            GetSystemTimes(
                Some(&mut idle),
                Some(&mut kernel),
                Some(&mut user),
            )
            .is_ok()
        };
        if !ok {
            return 0.0;
        }
        let cur = (
            filetime_to_u64(idle),
            filetime_to_u64(kernel),
            filetime_to_u64(user),
        );
        let Some(prev) = self.prev else {
            self.prev = Some(cur);
            return 0.0;
        };
        self.prev = Some(cur);
        compute_cpu_load_delta(prev, cur)
    }
}

pub fn compute_cpu_load_delta(prev: (u64, u64, u64), cur: (u64, u64, u64)) -> f32 {
    let d_idle = cur.0.saturating_sub(prev.0);
    let d_kernel = cur.1.saturating_sub(prev.1);
    let d_user = cur.2.saturating_sub(prev.2);
    let d_total = d_kernel.saturating_add(d_user);
    if d_total == 0 {
        return 0.0;
    }
    let busy = d_total.saturating_sub(d_idle);
    ((busy as f64 / d_total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

pub fn classify_flex_mode(used_mb: u64) -> FlexModeStatus {
    if used_mb < FLEX_RELIEF_TRIGGER_MB {
        FlexModeStatus::OptimalDualChannel
    } else if used_mb < FLEX_PRESSURE_HIGH_MB {
        FlexModeStatus::WarningCrossing
    } else {
        FlexModeStatus::SingleChannelPressure
    }
}

pub fn is_driver_date_2023_or_older(date_str: &str) -> bool {
    let trimmed = date_str.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.split(['-', '/']).collect();
    if parts.len() == 3 {
        if let Ok(year) = parts[2].parse::<u32>() {
            return year <= 2023;
        }
        if let Ok(year) = parts[0].parse::<u32>() {
            if year > 1900 {
                return year <= 2023;
            }
        }
    }
    false
}

pub fn compute_turbo_mhz(base_mhz: u32, perf_pct: f64) -> u32 {
    if base_mhz == 0 || !perf_pct.is_finite() || perf_pct <= 0.0 {
        return base_mhz;
    }
    ((base_mhz as f64) * (perf_pct / 100.0)).round() as u32
}

pub fn sample_cpu_frequency(load_pct: f32, perf_pct: Option<f64>) -> CpuTelemetry {
    let mut sys_info = SYSTEM_INFO::default();
    unsafe { GetSystemInfo(&mut sys_info) };
    let count = sys_info.dwNumberOfProcessors.max(1) as usize;

    let mut buf = vec![ProcessorPowerInformation::default(); count];
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            (buf.len() * size_of::<ProcessorPowerInformation>()) as u32,
        )
    };
    if status.0 != 0 || buf.is_empty() {
        return CpuTelemetry {
            logical_cpus: count as u32,
            load_pct,
            ..Default::default()
        };
    }

    let base_mhz = buf.iter().map(|p| p.max_mhz).max().unwrap_or(0);
    let raw_mhz = buf.iter().map(|p| p.current_mhz).max().unwrap_or(base_mhz);
    let current_mhz = match perf_pct {
        Some(pct) if pct > 1.0 => compute_turbo_mhz(base_mhz, pct).max(raw_mhz),
        _ => raw_mhz,
    };
    let mhz_limit = buf
        .iter()
        .map(|p| p.mhz_limit)
        .max()
        .unwrap_or(base_mhz)
        .max(current_mhz);

    CpuTelemetry {
        logical_cpus: count as u32,
        base_mhz,
        current_mhz,
        mhz_limit,
        load_pct,
    }
}

pub fn sample_memory() -> MemoryTelemetry {
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..unsafe { zeroed() }
    };
    let (total_mb, avail_mb) = if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
        (
            mem.ullTotalPhys / (1024 * 1024),
            mem.ullAvailPhys / (1024 * 1024),
        )
    } else {
        (0, 0)
    };
    let used_mb = total_mb.saturating_sub(avail_mb);

    let mut perf = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..unsafe { zeroed() }
    };
    let (commit_used_mb, commit_limit_mb) =
        if unsafe { GetPerformanceInfo(&mut perf, perf.cb) }.is_ok() {
            let page_bytes = perf.PageSize as u64;
            (
                (perf.CommitTotal as u64 * page_bytes) / (1024 * 1024),
                (perf.CommitLimit as u64 * page_bytes) / (1024 * 1024),
            )
        } else {
            (0, 0)
        };

    MemoryTelemetry {
        total_mb,
        used_mb,
        avail_mb,
        commit_used_mb,
        commit_limit_mb,
        flex_status: classify_flex_mode(used_mb),
    }
}

pub fn sample_power() -> PowerTelemetry {
    let mut status = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut status) }.is_ok() {
        PowerTelemetry {
            on_ac: status.ACLineStatus == 1,
            battery_pct: if status.BatteryLifePercent <= 100 {
                status.BatteryLifePercent
            } else {
                100
            },
        }
    } else {
        PowerTelemetry::default()
    }
}

pub fn sample_storage() -> StorageTelemetry {
    StorageTelemetry {
        c_free_gb: disk_free_gb("C:\\"),
        d_free_gb: disk_free_gb("D:\\"),
        o_free_gb: disk_free_gb("O:\\"),
    }
}

fn disk_free_gb(root: &str) -> f64 {
    let wide = to_wide_null(root);
    let mut free_avail = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_avail),
            None,
            None,
        )
        .is_ok()
    };
    if ok {
        ((free_avail as f64 / (1024.0 * 1024.0 * 1024.0)) * 100.0).round() / 100.0
    } else {
        0.0
    }
}

pub fn probe_intel_gpu_driver() -> GpuDriverInfo {
    for idx in 0..=4 {
        let subkey = format!(
            "SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e968-e325-11ce-bfc1-08002be10318}}\\{idx:04}"
        );
        if let Some(desc) = read_reg_sz(HKEY_LOCAL_MACHINE, &subkey, "DriverDesc") {
            let low = desc.to_ascii_lowercase();
            if low.contains("intel") || low.contains("uhd") || low.contains("iris") {
                let ver = read_reg_sz(HKEY_LOCAL_MACHINE, &subkey, "DriverVersion")
                    .unwrap_or_else(|| "unknown".to_string());
                let date = read_reg_sz(HKEY_LOCAL_MACHINE, &subkey, "DriverDate")
                    .unwrap_or_else(|| "unknown".to_string());
                let outdated = is_driver_date_2023_or_older(&date);
                return GpuDriverInfo {
                    name: desc,
                    driver_version: ver,
                    driver_date: date,
                    is_outdated_2023_or_older: outdated,
                };
            }
        }
    }
    GpuDriverInfo {
        name: "Integrated / Unknown GPU".to_string(),
        driver_version: "unknown".to_string(),
        driver_date: "unknown".to_string(),
        is_outdated_2023_or_older: false,
    }
}

fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if res.is_err() {
        return None;
    }

    let mut reg_type = REG_VALUE_TYPE::default();
    let mut bytes = 0u32;
    let q1 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut bytes),
        )
    };
    if q1.is_err() || reg_type != REG_SZ || bytes < 2 {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        return None;
    }

    let mut buf = vec![0u16; (bytes as usize) / 2 + 1];
    let q2 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if q2.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

pub fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flex_mode_pressure_classifies_below_7_5_optimal_and_above_9_pressure() {
        assert_eq!(classify_flex_mode(5_200), FlexModeStatus::OptimalDualChannel);
        assert_eq!(classify_flex_mode(7_800), FlexModeStatus::WarningCrossing);
        assert_eq!(
            classify_flex_mode(9_600),
            FlexModeStatus::SingleChannelPressure
        );
    }

    #[test]
    fn intel_uhd_driver_age_flags_2023_driver_without_panicking() {
        assert!(is_driver_date_2023_or_older("3-3-2023"));
        assert!(is_driver_date_2023_or_older("03/03/2023"));
        assert!(!is_driver_date_2023_or_older("11-15-2025"));
        assert!(!is_driver_date_2023_or_older("unknown"));
    }

    #[test]
    fn cpu_load_delta_computes_accurate_percentage() {
        // kernel + user delta = 1000, idle delta = 250 -> 75% busy
        let pct = compute_cpu_load_delta((100, 500, 500), (350, 1000, 1000));
        assert!((pct - 75.0).abs() < 0.01);
        assert_eq!(compute_cpu_load_delta((100, 100, 100), (100, 100, 100)), 0.0);
    }

    #[test]
    fn live_windows_hardware_probes_return_nonzero_memory() {
        let mem = sample_memory();
        assert!(mem.total_mb > 1024);
        assert_eq!(compute_turbo_mhz(1190, 280.0), 3332);
        let cpu = sample_cpu_frequency(0.0, Some(280.0));
        assert!(cpu.logical_cpus >= 1);
    }
}
