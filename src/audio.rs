use std::collections::HashSet;
use windows::core::Interface;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::Audio::{
    eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

struct ComScope {
    should_uninit: bool,
}

impl ComScope {
    fn enter() -> Option<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Some(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM (e.g., STA in Win32 UI thread) -> safe to proceed without uninit
            Some(Self {
                should_uninit: false,
            })
        } else {
            None
        }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Returns PIDs of all processes currently holding an active WASAPI audio render session.
pub fn active_audio_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    let Some(_com) = ComScope::enter() else {
        return pids;
    };

    let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
        (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        return pids;
    };

    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) })
    else {
        return pids;
    };

    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    for idx in 0..count {
        let Ok(device) = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        let Ok(mgr): windows::core::Result<IAudioSessionManager2> =
            (unsafe { device.Activate(CLSCTX_ALL, None) })
        else {
            continue;
        };
        let Ok(sessions) = (unsafe { mgr.GetSessionEnumerator() }) else {
            continue;
        };
        let s_count = unsafe { sessions.GetCount() }.unwrap_or(0);
        for s_idx in 0..s_count {
            let Ok(ctrl) = (unsafe { sessions.GetSession(s_idx) }) else {
                continue;
            };
            let Ok(state) = (unsafe { ctrl.GetState() }) else {
                continue;
            };
            if state != AudioSessionStateActive {
                continue;
            }
            if let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() {
                if let Ok(pid) = unsafe { ctrl2.GetProcessId() } {
                    if pid > 4 {
                        pids.insert(pid);
                    }
                }
            }
        }
    }

    pids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasapi_probe_runs_cleanly_without_panicking() {
        let pids = active_audio_pids();
        assert!(!pids.contains(&0));
    }
}
