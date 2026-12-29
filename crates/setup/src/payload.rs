//! The files that the setup carries, built in from the folders that `build.rs` was given.

use std::sync::OnceLock;

/// One file to install, its name relative to the install folder.
#[derive(Clone, Copy)]
pub struct File {
    pub name: &'static str,
    pub bytes: &'static [u8],
}

// The lists `X64` and `ARM64`, by name, with the bytes as they are in the setup file.
include!(concat!(env!("OUT_DIR"), "/payload.rs"));

#[derive(Clone, Copy, Debug, PartialEq)]
enum Machine {
    X64,
    Arm64,
}

/// False for the uninstaller, which is this program built without a payload.
pub fn is_there() -> bool {
    !(X64.is_empty() && ARM64.is_empty())
}

/// Why nothing can be installed on this computer from this file, ready to show.
pub fn check() -> Result<(), String> {
    if carried()?.len() == files().len() {
        Ok(())
    } else {
        Err("This setup file is damaged. Download it again.".into())
    }
}

/// The files for the architecture of this computer. Empty when `check` gives a reason. They are
/// unpacked once and then stay in memory.
pub fn files() -> Vec<File> {
    static FILES: OnceLock<Vec<File>> = OnceLock::new();
    let unpack = || {
        let carried = carried().unwrap_or_default().iter();
        let files = carried.map(|&(name, bytes)| {
            let bytes = unpacked(bytes)?;
            Some(File { name, bytes })
        });
        files.collect::<Option<_>>().unwrap_or_default()
    };
    FILES.get_or_init(unpack).clone()
}

fn carried() -> Result<&'static [(&'static str, &'static [u8])], String> {
    let list = match machine() {
        Some(Machine::X64) => X64,
        Some(Machine::Arm64) => ARM64,
        None => return Err("Hoardling needs a 64-bit Windows.".into()),
    };
    if list.is_empty() {
        return Err("This setup file has no Hoardling for this kind of processor.".into());
    }
    Ok(list)
}

#[cfg(feature = "packed")]
fn unpacked(bytes: &'static [u8]) -> Option<&'static [u8]> {
    let bytes = miniz_oxide::inflate::decompress_to_vec_zlib(bytes).ok()?;
    Some(bytes.leak())
}

#[cfg(not(feature = "packed"))]
fn unpacked(bytes: &'static [u8]) -> Option<&'static [u8]> {
    Some(bytes)
}

/// What Windows runs on. The setup itself is a 32-bit program everywhere.
#[cfg(windows)]
fn machine() -> Option<Machine> {
    use windows::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
    let (mut own, mut native) = (IMAGE_FILE_MACHINE(0), IMAGE_FILE_MACHINE(0));
    // SAFETY: both outlive the call.
    unsafe { IsWow64Process2(GetCurrentProcess(), &mut own, Some(&mut native)) }.ok()?;
    match native {
        IMAGE_FILE_MACHINE_AMD64 => Some(Machine::X64),
        IMAGE_FILE_MACHINE_ARM64 => Some(Machine::Arm64),
        _ => None,
    }
}

#[cfg(not(windows))]
fn machine() -> Option<Machine> {
    match std::env::consts::ARCH {
        "x86_64" => Some(Machine::X64),
        "aarch64" => Some(Machine::Arm64),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The processor that a Windows program is for, as its header says.
    fn built_for(program: &[u8]) -> Option<u16> {
        let number = |at: usize| {
            program
                .get(at..at + 2)?
                .try_into()
                .ok()
                .map(u16::from_le_bytes)
        };
        (program.starts_with(b"MZ")).then_some(())?;
        number(number(0x3c)? as usize + 4)
    }

    /// Checks something only in a build with a payload.
    #[test]
    fn it_carries_the_program_for_this_computer() {
        if !is_there() {
            assert!(check().is_err() && files().is_empty());
            return;
        }
        assert_eq!(check(), Ok(()));
        let files = files();
        let names: Vec<_> = files.iter().map(|file| file.name).collect();
        let all = [
            "hoardling.exe",
            "LICENSE.txt",
            "THIRD-PARTY-NOTICES.txt",
            "uninstall.exe",
        ];
        assert_eq!(names, all);
        assert!(files.iter().all(|file| !file.bytes.is_empty()));
        let wanted = match machine().unwrap() {
            Machine::X64 => 0x8664,
            Machine::Arm64 => 0xaa64,
        };
        assert_eq!(built_for(files[0].bytes), Some(wanted));
        // The same uninstaller for both.
        assert_eq!(built_for(files[3].bytes), Some(0x014c));
    }

    #[test]
    fn the_header_of_a_program_is_read() {
        let mut program = vec![0; 0x48];
        program[..2].copy_from_slice(b"MZ");
        program[0x3c] = 0x40;
        program[0x44..0x46].copy_from_slice(&0xaa64_u16.to_le_bytes());
        assert_eq!(built_for(&program), Some(0xaa64));
        assert_eq!(built_for(b"MZ"), None);
        assert_eq!(built_for(&[0; 0x48]), None);
    }
}
