//! A stable id of this computer. It identifies the machine, so only a hash of it may be stored or
//! shown.

/// `None` when the system does not give one.
#[cfg(windows)]
pub fn id() -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    use windows::core::w;

    let mut buffer = [0u16; 128];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: `size` is the length of the buffer in bytes.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Cryptography"),
            w!("MachineGuid"),
            // A 32-bit program would otherwise look in a view that has no such value.
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let length = buffer.iter().position(|&c| c == 0)?;
    Some(String::from_utf16_lossy(&buffer[..length])).filter(|id| !id.is_empty())
}

/// `None` when the system does not give one.
#[cfg(target_os = "macos")]
pub fn id() -> Option<String> {
    let mut uuid = [0u8; 16];
    let wait = libc::timespec {
        tv_sec: 1,
        tv_nsec: 0,
    };
    // SAFETY: the buffer has the 16 bytes of a uuid_t.
    let failed = unsafe { libc::gethostuuid(uuid.as_mut_ptr(), &wait) } != 0;
    (!failed).then(|| uuid.iter().map(|b| format!("{b:02x}")).collect())
}

/// `None` when the system does not give one.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn id() -> Option<String> {
    let text = std::fs::read_to_string("/etc/machine-id").ok()?;
    Some(text.trim().to_string()).filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_same_id_each_time() {
        let first = super::id();
        assert!(first.as_ref().is_some_and(|id| !id.is_empty()));
        assert_eq!(first, super::id());
    }
}
