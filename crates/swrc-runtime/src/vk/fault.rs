//! What the driver knows about a lost GPU (VK_EXT_device_fault): the
//! addresses it faulted on and how, printed before the runtime stops. And
//! the stop itself: without the GPU threads the game waits for ever (a
//! frozen picture, sound still playing).

use ash::vk;
use std::sync::Mutex;

static FAULT: Mutex<Option<ash::ext::device_fault::Device>> = Mutex::new(None);

/// The device's fault query, if it has one.
pub fn init(d: Option<ash::ext::device_fault::Device>) {
    *FAULT.lock().unwrap() = d;
}

/// `call` failed with `e`: prints what the driver says about it, and stops.
pub fn lost(call: &str, e: vk::Result) -> ! {
    if e == vk::Result::ERROR_DEVICE_LOST {
        report();
        // For game stats: without it, the stop's exit code (101) read as
        // "homeport stopped" (a Rust panic).
        crate::session::crash_in(
            swrc_profiles::gamestats::CrashKind::GpuLost,
            swrc_profiles::gamestats::Place::Other,
            None,
            Some(swrc_profiles::gamestats::Part::Graphics),
        );
        stop(&format!("the graphics card stopped working and the game can't go on ({call}: GPU lost). If it happens again, update the graphics driver"));
    }
    panic!("{call}: {e:?}");
}

/// Ends the process with one message (Homeport shows its "error: " line),
/// once a save being written is finished. Not a normal exit: the driver may
/// never return from its teardown.
pub fn stop(why: &str) -> ! {
    static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STOPPING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        // Another thread is at it.
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    eprintln!("error: {why}");
    crate::saveinfo::finish(std::time::Duration::from_secs(10));
    crate::host::exit_now(101)
}

/// Held by a thread the game can't go on without: if it panics, the process
/// ends.
pub struct StopOnPanic(pub &'static str);

impl Drop for StopOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            stop(&format!("the {} thread failed and the game can't go on", self.0));
        }
    }
}

/// SWRC_GPU_LOST_AT=N (testing): the GPU queue thread finds the GPU lost at
/// frame N; N:panic, it panics there.
pub fn lose_at(frame: u64) {
    static AT: std::sync::LazyLock<Option<(u64, bool)>> = std::sync::LazyLock::new(|| {
        let v = crate::envs::var("SWRC_GPU_LOST_AT")?;
        let (n, how) = v.split_once(':').unwrap_or((v, ""));
        Some((n.parse().ok()?, how == "panic"))
    });
    match *AT {
        Some((n, panics)) if n == frame => {
            if panics {
                panic!("SWRC_GPU_LOST_AT");
            }
            lost("SWRC_GPU_LOST_AT", vk::Result::ERROR_DEVICE_LOST)
        }
        _ => {}
    }
}

fn report() {
    super::trail::report();
    let g = FAULT.lock().unwrap_or_else(|p| p.into_inner());
    let Some(d) = g.as_ref() else {
        eprintln!("[vk] GPU lost; this driver can't say why");
        return;
    };
    let get = d.fp().get_device_fault_info_ext;
    let mut n = vk::DeviceFaultCountsEXT::default();
    unsafe {
        let _ = get(d.device(), &mut n, std::ptr::null_mut());
    }
    let mut addrs = vec![vk::DeviceFaultAddressInfoEXT::default(); n.address_info_count as usize];
    let mut vendor = vec![vk::DeviceFaultVendorInfoEXT::default(); n.vendor_info_count as usize];
    // (The vendor's binary dump is not asked for.)
    n.vendor_binary_size = 0;
    let mut info = vk::DeviceFaultInfoEXT { p_address_infos: addrs.as_mut_ptr(), p_vendor_infos: vendor.as_mut_ptr(), ..Default::default() };
    let r = unsafe { get(d.device(), &mut n, &mut info) };
    let text = |c: &[std::ffi::c_char]| c.iter().take_while(|&&c| c != 0).map(|&c| c as u8 as char).collect::<String>();
    eprintln!("[vk] GPU lost ({r:?}): {}", text(&info.description));
    for a in &addrs {
        eprintln!("[vk]   address 0x{:x} (within 0x{:x}), kind {}", a.reported_address, a.address_precision, a.address_type.as_raw());
    }
    for v in &vendor {
        eprintln!("[vk]   {}: code 0x{:x}, data 0x{:x}", text(&v.description), v.vendor_fault_code, v.vendor_fault_data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs this test again as a process of its own with `how` to do there.
    fn child(test: &str, how: &str) -> (Option<i32>, String) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([&format!("vk::fault::tests::{test}"), "--exact", "--nocapture", "--test-threads=1"])
            .env("SWRC_TEST_STOP", how)
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    /// The game's threads wait for the GPU for ever: the process must end by
    /// itself, with a message and an exit code that says it failed.
    #[test]
    fn a_lost_gpu_or_a_failed_gpu_thread_ends_the_process() {
        if let Ok(how) = std::env::var("SWRC_TEST_STOP") {
            std::thread::spawn(move || {
                let _stop = StopOnPanic("graphics");
                match how.as_str() {
                    "lost" => lost("vkQueueSubmit", vk::Result::ERROR_DEVICE_LOST),
                    "panic" => panic!("something else"),
                    _ => {}
                }
            });
            std::thread::sleep(std::time::Duration::from_secs(if std::env::var("SWRC_TEST_STOP").unwrap() == "fine" { 1 } else { 60 }));
            return;
        }
        let test = "a_lost_gpu_or_a_failed_gpu_thread_ends_the_process";
        let started = std::time::Instant::now();
        for (how, says) in [("lost", "GPU lost"), ("panic", "the graphics thread failed")] {
            let (code, err) = child(test, how);
            assert_eq!(code, Some(101), "{how}: {err}");
            let said: Vec<&str> = err.lines().filter(|l| l.starts_with("error: ")).collect();
            assert!(said.len() == 1 && said[0].contains(says), "{how}: {err}");
        }
        assert!(started.elapsed().as_secs() < 50);
        assert_eq!(child(test, "fine").0, Some(0));
    }
}
