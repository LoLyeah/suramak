//! M14f — Windows taskbar progress (`ITaskbarList3`), AUMID, and completion flash.
//!
//! Best-effort everywhere: COM/Shell failures (headless sessions, smoke runs,
//! restricted environments) log and degrade cleanly without affecting app flow.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::Instant;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, SetCurrentProcessExplicitAppUserModelID, TaskbarList, TBPF_ERROR,
    TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FlashWindowEx, GetForegroundWindow, FLASHWINFO, FLASHW_ALL, FLASHW_TIMERNOFG,
};
use winit::window::Window;

use crate::app::{AppState, Job};

/// Registered per-user AppUserModelID for taskbar grouping and notifications.
pub(crate) const APP_USER_MODEL_ID: &str = "LoLyeah.Suramak";

/// Desired Windows taskbar progress indicator state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgressVisual {
    None,
    Indeterminate,
    Normal { pct: u64 },
    Error,
}

/// What changed across a job-state poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobTransition {
    Steady,
    FinishedOk,
    FinishedErr,
}

/// Pure job-state → taskbar-visual transition tracker (unit-tested on Windows).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct JobTracker {
    was_running: bool,
    error_latched: bool,
}

impl JobTracker {
    pub(crate) fn update(
        &mut self,
        running_pct: Option<u64>,
        job_failed: bool,
        save_error: Option<bool>,
    ) -> (ProgressVisual, JobTransition) {
        if let Some(pct) = running_pct {
            self.was_running = true;
            self.error_latched = false;
            let visual = if pct == 0 {
                ProgressVisual::Indeterminate
            } else {
                ProgressVisual::Normal { pct: pct.min(100) }
            };
            return (visual, JobTransition::Steady);
        }

        let mut transition = JobTransition::Steady;
        if self.was_running {
            self.was_running = false;
            if job_failed || save_error == Some(true) {
                self.error_latched = true;
                transition = JobTransition::FinishedErr;
            } else {
                self.error_latched = false;
                transition = JobTransition::FinishedOk;
            }
        }

        let visual = if self.error_latched {
            ProgressVisual::Error
        } else {
            ProgressVisual::None
        };
        (visual, transition)
    }

    pub(crate) fn clear_error(&mut self) -> bool {
        let had = self.error_latched;
        self.error_latched = false;
        had
    }
}

/// Sets `LoLyeah.Suramak` as this process's explicit AppUserModelID before any
/// windows are created (best-effort).
pub(crate) fn set_app_user_model_id() {
    let wide: Vec<u16> = OsStr::new(APP_USER_MODEL_ID)
        .encode_wide()
        .chain(Some(0))
        .collect();
    if let Err(err) = unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(wide.as_ptr())) } {
        tracing::debug!(error = %err, "SetCurrentProcessExplicitAppUserModelID skipped");
    }
}

/// Drives Windows `ITaskbarList3` progress/error state and `FlashWindowEx` when
/// background jobs finish while the window is unfocused.
pub(crate) struct TaskbarNotifier {
    hwnd: Option<isize>,
    taskbar: Option<ITaskbarList3>,
    com_initialized: bool,
    last_visual: ProgressVisual,
    tracker: JobTracker,
}

impl TaskbarNotifier {
    pub(crate) fn new(window: &Window) -> Self {
        let hwnd = extract_hwnd(window);
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let com_initialized = hr == S_OK || hr == S_FALSE;
        let taskbar = if hwnd.is_some() {
            let created: windows::core::Result<ITaskbarList3> =
                unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) };
            match created {
                Ok(list) => match unsafe { list.HrInit() } {
                    Ok(()) => Some(list),
                    Err(err) => {
                        tracing::debug!(error = %err, "ITaskbarList3::HrInit failed");
                        None
                    }
                },
                Err(err) => {
                    tracing::debug!(error = %err, "ITaskbarList3 unavailable");
                    None
                }
            }
        } else {
            None
        };
        Self {
            hwnd: hwnd.map(|h| h.0 as isize),
            taskbar,
            com_initialized,
            last_visual: ProgressVisual::None,
            tracker: JobTracker::default(),
        }
    }

    fn hwnd(&self) -> Option<HWND> {
        self.hwnd.map(|raw| HWND(raw as *mut core::ffi::c_void))
    }

    /// Synchronizes taskbar progress and flashes the taskbar button if a job
    /// completes or fails while the window is unfocused (skipped in smoke runs).
    pub(crate) fn sync_job(
        &mut self,
        window: &Window,
        state: &AppState,
        now: Instant,
        smoke_active: bool,
    ) {
        let running_pct = match &state.job {
            Job::Running(running) => {
                let frac = running.progress(now).fraction;
                Some((frac * 100.0).round().clamp(0.0, 100.0) as u64)
            }
            _ => None,
        };
        let job_failed = matches!(state.job, Job::Failed { .. });
        let save_error = state
            .last_insert
            .as_ref()
            .map(|outcome| outcome.error.is_some());

        let (visual, transition) = self.tracker.update(running_pct, job_failed, save_error);
        self.apply_visual(visual);

        if !smoke_active
            && matches!(
                transition,
                JobTransition::FinishedOk | JobTransition::FinishedErr
            )
        {
            self.flash_if_unfocused(window);
        }
    }

    /// Clears a latched error indicator once the user focuses the window.
    pub(crate) fn on_focus(&mut self, focused: bool) {
        if focused && self.tracker.clear_error() && self.last_visual == ProgressVisual::Error {
            self.apply_visual(ProgressVisual::None);
        }
    }

    fn apply_visual(&mut self, visual: ProgressVisual) {
        if visual == self.last_visual {
            return;
        }
        let (Some(hwnd), Some(taskbar)) = (self.hwnd(), &self.taskbar) else {
            self.last_visual = visual;
            return;
        };
        unsafe {
            match visual {
                ProgressVisual::None => {
                    let _ = taskbar.SetProgressState(hwnd, TBPF_NOPROGRESS);
                }
                ProgressVisual::Indeterminate => {
                    let _ = taskbar.SetProgressState(hwnd, TBPF_INDETERMINATE);
                }
                ProgressVisual::Normal { pct } => {
                    if !matches!(self.last_visual, ProgressVisual::Normal { .. }) {
                        let _ = taskbar.SetProgressState(hwnd, TBPF_NORMAL);
                    }
                    let _ = taskbar.SetProgressValue(hwnd, pct, 100);
                }
                ProgressVisual::Error => {
                    let _ = taskbar.SetProgressState(hwnd, TBPF_ERROR);
                    let _ = taskbar.SetProgressValue(hwnd, 100, 100);
                }
            }
        }
        self.last_visual = visual;
    }

    fn flash_if_unfocused(&self, window: &Window) {
        let Some(hwnd) = self.hwnd() else {
            return;
        };
        let fg = unsafe { GetForegroundWindow() };
        if fg == hwnd || window.has_focus() {
            return;
        }
        let info = FLASHWINFO {
            cbSize: core::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
            uCount: 3,
            dwTimeout: 0,
        };
        unsafe {
            let _ = FlashWindowEx(&info);
        }
    }
}

impl Drop for TaskbarNotifier {
    fn drop(&mut self) {
        // Release COM interfaces before uninitializing the apartment.
        self.taskbar.take();
        if self.com_initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn extract_hwnd(window: &Window) -> Option<HWND> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return None;
    };
    Some(HWND(win32.hwnd.get() as *mut core::ffi::c_void))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_transitions_progress_completion_and_error_latch() {
        let mut tracker = JobTracker::default();
        assert_eq!(
            tracker.update(None, false, None),
            (ProgressVisual::None, JobTransition::Steady)
        );
        assert_eq!(
            tracker.update(Some(0), false, None),
            (ProgressVisual::Indeterminate, JobTransition::Steady)
        );
        assert_eq!(
            tracker.update(Some(42), false, None),
            (ProgressVisual::Normal { pct: 42 }, JobTransition::Steady)
        );
        assert_eq!(
            tracker.update(None, false, Some(false)),
            (ProgressVisual::None, JobTransition::FinishedOk)
        );

        // Failed job latches Error until focused or a new job starts.
        assert_eq!(
            tracker.update(Some(10), false, None),
            (ProgressVisual::Normal { pct: 10 }, JobTransition::Steady)
        );
        assert_eq!(
            tracker.update(None, true, None),
            (ProgressVisual::Error, JobTransition::FinishedErr)
        );
        assert_eq!(
            tracker.update(None, true, None),
            (ProgressVisual::Error, JobTransition::Steady)
        );
        assert!(tracker.clear_error());
        assert_eq!(
            tracker.update(None, true, None),
            (ProgressVisual::None, JobTransition::Steady)
        );
    }
}
