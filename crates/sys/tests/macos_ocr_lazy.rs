#![cfg(target_os = "macos")]

use hoardling_sys::macos::ocr::recognise;
use std::ffi::CStr;
use std::io::Write;

const TWO_LINES: &[u8] = include_bytes!("fixtures/two_lines.png");

unsafe extern "C" {
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_name(index: u32) -> *const std::ffi::c_char;
    fn mach_task_self() -> u32;
    fn task_info(task: u32, flavor: u32, info: *mut u64, count: *mut u32) -> i32;
}

const TASK_VM_INFO: u32 = 22;

fn vision_is_loaded() -> bool {
    // SAFETY: the dyld image calls return valid C strings for indexes below the count.
    unsafe {
        (0.._dyld_image_count()).any(|index| {
            let name = _dyld_get_image_name(index);
            !name.is_null()
                && CStr::from_ptr(name)
                    .to_string_lossy()
                    .contains("/Vision.framework/")
        })
    }
}

// Returns (resident bytes, physical footprint bytes).
fn memory() -> Option<(u64, u64)> {
    let mut info = [0u64; 64];
    let mut count = (info.len() * 2) as u32;
    // SAFETY: the buffer is larger than any task_vm_info revision and count says so.
    let status = unsafe {
        task_info(
            mach_task_self(),
            TASK_VM_INFO,
            info.as_mut_ptr(),
            &mut count,
        )
    };
    // task_vm_info: resident_size is at byte 16, phys_footprint at byte 144.
    (status == 0 && count as usize * 4 >= 152).then(|| (info[2], info[18]))
}

fn report(label: &str) {
    let line = match memory() {
        Some((resident, footprint)) => format!(
            "ocr memory {label}: resident {:.1} MB, footprint {:.1} MB\n",
            resident as f64 / 1e6,
            footprint as f64 / 1e6
        ),
        None => format!("ocr memory {label}: unavailable\n"),
    };
    // Written to the raw handle so the test harness does not swallow it.
    let _ = std::io::stderr().write_all(line.as_bytes());
}

// One test only: any other test in this process could load Vision first.
#[test]
fn vision_loads_on_first_use() {
    assert!(!vision_is_loaded(), "Vision was loaded before any call");
    report("before first call");

    let text = recognise(TWO_LINES).expect("recognise should work");
    assert!(!text.is_empty());

    assert!(vision_is_loaded(), "Vision should be loaded after a call");
    report("after first call");
    assert!(recognise(TWO_LINES).is_ok());
    report("after second call");
}
