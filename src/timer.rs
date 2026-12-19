use std::sync::{Arc, Mutex};

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryTimerResolution(
        maximum_time: *mut u32,
        minimum_time: *mut u32,
        current_time: *mut u32,
    ) -> i32;

    fn NtSetTimerResolution(
        desired_time: u32,
        set_resolution: u8,
        actual_time: *mut u32,
    ) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerSnapshot {
    pub max_res_100ns: u32,
    pub min_res_100ns: u32,
    pub current_res_100ns: u32,
}

impl TimerSnapshot {
    pub fn current_ms(&self) -> f64 {
        self.current_res_100ns as f64 / 10_000.0
    }
}

pub trait TimerBackend {
    fn query(&self) -> Option<TimerSnapshot>;
    fn set_resolution(&self, desired_100ns: u32, enable: bool) -> Option<u32>;
}

pub struct Win32TimerBackend;

impl TimerBackend for Win32TimerBackend {
    fn query(&self) -> Option<TimerSnapshot> {
        let mut max_res = 0u32;
        let mut min_res = 0u32;
        let mut cur_res = 0u32;
        let status = unsafe { NtQueryTimerResolution(&mut max_res, &mut min_res, &mut cur_res) };
        if status == 0 {
            Some(TimerSnapshot {
                max_res_100ns: max_res,
                min_res_100ns: min_res,
                current_res_100ns: cur_res,
            })
        } else {
            None
        }
    }

    fn set_resolution(&self, desired_100ns: u32, enable: bool) -> Option<u32> {
        let mut actual = 0u32;
        let status =
            unsafe { NtSetTimerResolution(desired_100ns, u8::from(enable), &mut actual) };
        if status == 0 {
            Some(actual)
        } else {
            None
        }
    }
}

pub struct PrecisionTimerGuard<B: TimerBackend = Win32TimerBackend> {
    backend: Arc<B>,
    active_desired_100ns: Mutex<Option<u32>>,
    last_actual_100ns: Mutex<Option<u32>>,
}

impl Default for PrecisionTimerGuard<Win32TimerBackend> {
    fn default() -> Self {
        Self::new(Arc::new(Win32TimerBackend))
    }
}

impl<B: TimerBackend> PrecisionTimerGuard<B> {
    pub fn new(backend: Arc<B>) -> Self {
        Self {
            backend,
            active_desired_100ns: Mutex::new(None),
            last_actual_100ns: Mutex::new(None),
        }
    }

    pub fn engage(&self, desired_100ns: u32) -> Option<u32> {
        let mut cur = self.active_desired_100ns.lock().ok()?;
        if let Some(prev) = *cur {
            if prev == desired_100ns {
                return *self.last_actual_100ns.lock().ok()?;
            }
            let _ = self.backend.set_resolution(prev, false);
        }
        let actual = self.backend.set_resolution(desired_100ns, true);
        if actual.is_some() {
            *cur = Some(desired_100ns);
            if let Ok(mut la) = self.last_actual_100ns.lock() {
                *la = actual;
            }
        }
        actual
    }

    pub fn release(&self) {
        if let Ok(mut cur) = self.active_desired_100ns.lock() {
            if let Some(prev) = cur.take() {
                let _ = self.backend.set_resolution(prev, false);
            }
        }
        if let Ok(mut la) = self.last_actual_100ns.lock() {
            *la = None;
        }
    }

    pub fn is_engaged(&self) -> bool {
        self.active_desired_100ns
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    pub fn query_snapshot(&self) -> Option<TimerSnapshot> {
        self.backend.query()
    }
}

impl<B: TimerBackend> Drop for PrecisionTimerGuard<B> {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockTimerBackend {
        calls: Mutex<Vec<(u32, bool)>>,
    }

    impl MockTimerBackend {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl TimerBackend for MockTimerBackend {
        fn query(&self) -> Option<TimerSnapshot> {
            Some(TimerSnapshot {
                max_res_100ns: 156_250,
                min_res_100ns: 5_000,
                current_res_100ns: 5_000,
            })
        }

        fn set_resolution(&self, desired_100ns: u32, enable: bool) -> Option<u32> {
            self.calls.lock().unwrap().push((desired_100ns, enable));
            Some(desired_100ns)
        }
    }

    #[test]
    fn timer_guard_drops_and_restores_resolution_cleanly() {
        let backend = Arc::new(MockTimerBackend::new());
        {
            let guard = PrecisionTimerGuard::new(Arc::clone(&backend));
            assert!(!guard.is_engaged());
            assert_eq!(guard.engage(5000), Some(5000));
            assert!(guard.is_engaged());
            // Idempotent repeat does not re-emit OS syscall
            assert_eq!(guard.engage(5000), Some(5000));
        } // Drop triggers restore
        let calls = backend.calls.lock().unwrap().clone();
        assert_eq!(calls, vec![(5000, true), (5000, false)]);
    }
}
