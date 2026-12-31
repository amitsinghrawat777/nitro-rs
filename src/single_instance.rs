//! Allows one nitro-rs window per login session.
//!
//! A second launch normally asks the running copy to show its window, then exits. The exception is
//! an elevated launch while a non-elevated copy is running: only the elevated one can control the
//! fans, so it asks the old copy to quit cleanly and takes its place.

use std::ffi::c_void;
use std::ptr;
use std::thread;
use std::time::Duration;

const NAME_PREFIX: &str = "Local\\nitro-rs-instance";
/// Long enough for the old copy to restore fans to Auto and exit.
const TAKEOVER_TIMEOUT_MS: u32 = 10_000;

/// Lets a normal (medium integrity) launch signal "show" to an elevated copy, and nothing more.
/// 0x100002 = SYNCHRONIZE | EVENT_MODIFY_STATE for interactive users.
const SHOW_EVENT_SDDL: &str = "D:(A;;0x100002;;;IU)(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NW;;;ME)";

const EVENT_MODIFY_STATE: u32 = 0x0002;
const ERROR_ACCESS_DENIED: u32 = 5;
const WAIT_OBJECT_0: u32 = 0;
const WAIT_ABANDONED: u32 = 0x80;
const INFINITE: u32 = u32::MAX;
const ASFW_ANY: u32 = u32::MAX;

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit_handle: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attributes: *const c_void, initial_owner: i32, name: *const u16) -> isize;
    fn CreateEventW(
        attributes: *const SecurityAttributes,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> isize;
    fn OpenEventW(access: u32, inherit_handle: i32, name: *const u16) -> isize;
    fn SetEvent(handle: isize) -> i32;
    fn CloseHandle(handle: isize) -> i32;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn WaitForMultipleObjects(
        count: u32,
        handles: *const isize,
        wait_all: i32,
        milliseconds: u32,
    ) -> u32;
    fn GetLastError() -> u32;
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn AllowSetForegroundWindow(process_id: u32) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn IsUserAnAdmin() -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceRequest {
    Show,
    Quit,
}

/// Held by the one running copy. The mutex belongs to the thread that called [`acquire`] and
/// Windows releases it when the process ends, including after a crash.
#[derive(Debug, Clone, Copy)]
pub struct Instance {
    #[cfg_attr(not(test), allow(dead_code))]
    mutex: isize,
    show_event: isize,
    /// Zero when elevated: nothing may ask an elevated copy to quit.
    quit_event: isize,
}

/// Returns `None` when another copy is already running and this one should exit.
/// `after_update` waits for the previous version to finish quitting.
pub fn acquire(start_hidden: bool, after_update: bool) -> Option<Instance> {
    let elevated = unsafe { IsUserAnAdmin() } != 0;
    acquire_named(NAME_PREFIX, elevated, start_hidden, after_update)
}

fn acquire_named(
    prefix: &str,
    elevated: bool,
    start_hidden: bool,
    after_update: bool,
) -> Option<Instance> {
    let mutex = unsafe { CreateMutexW(ptr::null(), 0, wide(prefix).as_ptr()) };
    if mutex == 0 {
        if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
            // An elevated copy owns it and this launch is not elevated.
            request_show(prefix, start_hidden);
            return None;
        }
        // Could not check at all: better to run than to refuse to start.
        return Some(Instance {
            mutex: 0,
            show_event: 0,
            quit_event: 0,
        });
    }

    let first_wait = if after_update { TAKEOVER_TIMEOUT_MS } else { 0 };
    let owned = wait_for_mutex(mutex, first_wait)
        || (elevated
            && signal(&quit_name(prefix))
            && wait_for_mutex(mutex, TAKEOVER_TIMEOUT_MS));
    if !owned {
        unsafe { CloseHandle(mutex) };
        request_show(prefix, start_hidden);
        return None;
    }

    Some(Instance {
        mutex,
        show_event: create_show_event(&show_name(prefix)),
        quit_event: if elevated {
            0
        } else {
            unsafe { CreateEventW(ptr::null(), 0, 0, wide(&quit_name(prefix)).as_ptr()) }
        },
    })
}

impl Instance {
    /// Calls `on_request` on a background thread whenever a later launch asks for something.
    pub fn listen(self, on_request: impl Fn(InstanceRequest) + Send + 'static) {
        let mut handles = Vec::new();
        let mut requests = Vec::new();
        for (handle, request) in [
            (self.show_event, InstanceRequest::Show),
            (self.quit_event, InstanceRequest::Quit),
        ] {
            if handle != 0 {
                handles.push(handle);
                requests.push(request);
            }
        }
        if handles.is_empty() {
            return;
        }
        thread::spawn(move || loop {
            let index = unsafe {
                WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE)
            };
            let Some(&request) = requests.get(index as usize) else {
                return; // The wait failed, so waiting again would only spin.
            };
            on_request(request);
        });
    }
}

fn wait_for_mutex(mutex: isize, timeout_ms: u32) -> bool {
    // Abandoned means the previous owner exited without releasing it, which is the normal case.
    matches!(
        unsafe { WaitForSingleObject(mutex, timeout_ms) },
        WAIT_OBJECT_0 | WAIT_ABANDONED
    )
}

fn request_show(prefix: &str, start_hidden: bool) {
    if start_hidden {
        return; // A tray launch, such as auto-start, must not pop the window up.
    }
    // Windows only lets the foreground app hand focus over, and that is this new launch.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    // The running copy may still be starting and not have created its event yet.
    for _ in 0..20 {
        if signal(&show_name(prefix)) {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn signal(name: &str) -> bool {
    let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide(name).as_ptr()) };
    if event == 0 {
        return false;
    }
    let ok = unsafe { SetEvent(event) } != 0;
    unsafe { CloseHandle(event) };
    ok
}

fn create_show_event(name: &str) -> isize {
    let mut descriptor: *mut c_void = ptr::null_mut();
    let parsed = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(SHOW_EVENT_SDDL).as_ptr(),
            1, // SDDL_REVISION_1
            &mut descriptor,
            ptr::null_mut(),
        )
    } != 0;
    let attributes = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        descriptor,
        inherit_handle: 0,
    };
    let attributes_ptr = if parsed { &attributes as *const _ } else { ptr::null() };
    let event = unsafe { CreateEventW(attributes_ptr, 0, 0, wide(name).as_ptr()) };
    if parsed {
        unsafe { LocalFree(descriptor) };
    }
    event
}

fn show_name(prefix: &str) -> String {
    format!("{prefix}-show")
}

fn quit_name(prefix: &str) -> String {
    format!("{prefix}-quit")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[link(name = "kernel32")]
    extern "system" {
        fn ReleaseMutex(handle: isize) -> i32;
    }

    fn prefix(test: &str) -> String {
        format!("{NAME_PREFIX}-test-{}-{test}", std::process::id())
    }

    /// Mutexes belong to threads, so another thread behaves like another process here.
    fn launch(prefix: &str, elevated: bool, start_hidden: bool) -> bool {
        let prefix = prefix.to_string();
        thread::spawn(move || acquire_named(&prefix, elevated, start_hidden, false).is_some())
            .join()
            .unwrap()
    }

    fn listen(instance: Instance) -> mpsc::Receiver<InstanceRequest> {
        let (tx, rx) = mpsc::channel();
        instance.listen(move |r| {
            let _ = tx.send(r);
        });
        rx
    }

    const SOON: Duration = Duration::from_secs(3);
    const BRIEFLY: Duration = Duration::from_millis(200);

    #[test]
    fn second_launch_shows_the_running_copy_and_exits() {
        let p = prefix("show");
        let rx = listen(acquire_named(&p, false, false, false).expect("first copy runs"));
        assert!(!launch(&p, false, false));
        assert_eq!(rx.recv_timeout(SOON), Ok(InstanceRequest::Show));
    }

    #[test]
    fn second_tray_launch_exits_without_opening_the_window() {
        let p = prefix("hidden");
        let rx = listen(acquire_named(&p, false, false, false).expect("first copy runs"));
        assert!(!launch(&p, false, true));
        assert!(rx.recv_timeout(BRIEFLY).is_err());
    }

    #[test]
    fn elevated_launch_replaces_a_normal_copy() {
        let p = prefix("takeover");
        let first = acquire_named(&p, false, false, false).expect("first copy runs");
        let rx = listen(first);
        let p2 = p.clone();
        let second = thread::spawn(move || acquire_named(&p2, true, false, false).is_some());
        assert_eq!(rx.recv_timeout(SOON), Ok(InstanceRequest::Quit));
        assert!(!second.is_finished(), "must wait until the old copy is gone");
        unsafe { ReleaseMutex(first.mutex) };
        assert!(second.join().unwrap());
    }

    #[test]
    fn elevated_copy_is_never_asked_to_quit() {
        let p = prefix("elevated");
        let rx = listen(acquire_named(&p, true, false, false).expect("first copy runs"));
        for second_is_elevated in [true, false] {
            assert!(!launch(&p, second_is_elevated, false));
            assert_eq!(rx.recv_timeout(SOON), Ok(InstanceRequest::Show));
        }
    }

    #[test]
    fn updated_copy_waits_for_the_old_one_without_disturbing_it() {
        let p = prefix("updated");
        let first = acquire_named(&p, false, false, false).expect("first copy runs");
        let rx = listen(first);
        let p2 = p.clone();
        let second = thread::spawn(move || acquire_named(&p2, false, false, true).is_some());
        assert!(rx.recv_timeout(BRIEFLY).is_err());
        assert!(!second.is_finished(), "must wait until the old copy is gone");
        unsafe { ReleaseMutex(first.mutex) };
        assert!(second.join().unwrap());
    }

    #[test]
    fn a_new_copy_can_start_after_the_old_one_ends() {
        let p = prefix("restart");
        // The owning thread ends without releasing, like a crashed process.
        assert!(launch(&p, false, false));
        assert!(launch(&p, false, false));
    }
}
