//! What the driver knows about a lost GPU (VK_EXT_device_fault): the
//! addresses it faulted on and how, printed before the runtime stops.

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
    }
    panic!("{call}: {e:?}");
}

fn report() {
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
