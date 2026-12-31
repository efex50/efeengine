//! Compile-time host target identification and binary header pre-checks.
//!
//! All checks in this module run purely on byte slices before any staging file is created or
//! any dynamic library is opened.

use efeengine_core::mods::ProviderError;

/// Exact Rust target triple supported by this build, or `None` when native loading is unsupported.
#[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
pub const HOST_TARGET: Option<&'static str> = Some("x86_64-unknown-linux-gnu");
#[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "musl"))]
pub const HOST_TARGET: Option<&'static str> = Some("x86_64-unknown-linux-musl");
#[cfg(all(target_arch = "aarch64", target_os = "linux", target_env = "gnu"))]
pub const HOST_TARGET: Option<&'static str> = Some("aarch64-unknown-linux-gnu");
#[cfg(all(target_arch = "aarch64", target_os = "linux", target_env = "musl"))]
pub const HOST_TARGET: Option<&'static str> = Some("aarch64-unknown-linux-musl");
#[cfg(all(target_arch = "x86_64", target_os = "macos"))]
pub const HOST_TARGET: Option<&'static str> = Some("x86_64-apple-darwin");
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
pub const HOST_TARGET: Option<&'static str> = Some("aarch64-apple-darwin");
#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
pub const HOST_TARGET: Option<&'static str> = Some("x86_64-pc-windows-msvc");
#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "gnu"))]
pub const HOST_TARGET: Option<&'static str> = Some("x86_64-pc-windows-gnu");
#[cfg(all(target_arch = "aarch64", target_os = "windows", target_env = "msvc"))]
pub const HOST_TARGET: Option<&'static str> = Some("aarch64-pc-windows-msvc");
#[cfg(not(any(
    all(target_arch = "x86_64", target_os = "linux", any(target_env = "gnu", target_env = "musl")),
    all(target_arch = "aarch64", target_os = "linux", any(target_env = "gnu", target_env = "musl")),
    all(any(target_arch = "x86_64", target_arch = "aarch64"), target_os = "macos"),
    all(target_arch = "x86_64", target_os = "windows", any(target_env = "msvc", target_env = "gnu")),
    all(target_arch = "aarch64", target_os = "windows", target_env = "msvc"),
)))]
pub const HOST_TARGET: Option<&'static str> = None;

/// Returns the supported host target triple, or a clear refusal error on Android or unknown targets.
pub fn host_target() -> Result<&'static str, ProviderError> {
    if let Some(t) = HOST_TARGET {
        return Ok(t);
    }
    if cfg!(target_os = "android") {
        return Err(ProviderError::PrepareFailed(
            "native mod loading is not supported on Android in this release (linker namespaces and SELinux exec rules differ from desktop Linux)"
                .to_string(),
        ));
    }
    Err(ProviderError::PrepareFailed(format!(
        "native mod loading is not supported on this platform ({}/{})",
        std::env::consts::ARCH,
        std::env::consts::OS
    )))
}

/// Ensures both the approved request target and manifest platform target match [`host_target`].
pub fn check_target(request_target: &str, platform_target: &str) -> Result<&'static str, ProviderError> {
    let host = host_target()?;
    if request_target != platform_target {
        return Err(ProviderError::InvalidRequest(format!(
            "target mismatch: approval specifies `{request_target}`, manifest platform entry is `{platform_target}`"
        )));
    }
    if request_target != host {
        return Err(ProviderError::InvalidRequest(format!("native mod target `{request_target}` does not match host target `{host}`")));
    }
    Ok(host)
}

/// Verifies that `bytes` starts with a dynamic library header matching this OS and CPU architecture.
///
/// Rejects wrong-OS, wrong-architecture, non-shared-object, and truncated binaries before anything
/// is staged or passed to the OS dynamic loader.
pub fn check_binary_header(bytes: &[u8]) -> Result<(), ProviderError> {
    if cfg!(target_os = "linux") {
        return check_elf_for_host(bytes);
    }
    if cfg!(target_os = "macos") {
        return check_macho_for_host(bytes);
    }
    if cfg!(target_os = "windows") {
        return check_pe_for_host(bytes);
    }
    Err(ProviderError::PrepareFailed("native binary header check is not available on this platform".to_string()))
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn expected_elf_machine() -> Option<u16> {
    if cfg!(target_arch = "x86_64") {
        Some(62) // EM_X86_64
    } else if cfg!(target_arch = "aarch64") {
        Some(183) // EM_AARCH64
    } else {
        None
    }
}

pub(crate) fn check_elf_for_machine(bytes: &[u8], expected_machine: u16) -> Result<(), ProviderError> {
    if bytes.len() < 20 {
        return Err(ProviderError::InvalidRequest("native library is too short to be an ELF64 shared object".to_string()));
    }
    if bytes.get(0..4) != Some(b"\x7fELF") {
        return Err(ProviderError::InvalidRequest("native library is not an ELF shared object for this host".to_string()));
    }
    let class = bytes[4];
    let endian = bytes[5];
    if class != 2 {
        return Err(ProviderError::InvalidRequest(format!("unsupported ELF class {class} (expected ELF64 = 2)")));
    }
    if endian != 1 {
        return Err(ProviderError::InvalidRequest(format!("unsupported ELF byte order {endian} (expected little-endian = 1)")));
    }
    let e_type = read_u16_le(bytes, 16).unwrap_or(0);
    if e_type != 3 {
        return Err(ProviderError::InvalidRequest(format!("ELF file is not a shared object (e_type={e_type}, expected ET_DYN=3)")));
    }
    let e_machine = read_u16_le(bytes, 18).unwrap_or(0);
    if e_machine != expected_machine {
        return Err(ProviderError::InvalidRequest(format!(
            "ELF architecture mismatch: binary has e_machine={e_machine}, host expects {expected_machine}"
        )));
    }
    Ok(())
}

fn check_elf_for_host(bytes: &[u8]) -> Result<(), ProviderError> {
    let Some(machine) = expected_elf_machine() else {
        return Err(ProviderError::PrepareFailed("unsupported ELF host architecture".to_string()));
    };
    check_elf_for_machine(bytes, machine)
}

fn expected_macho_cputype() -> Option<u32> {
    if cfg!(target_arch = "x86_64") {
        Some(0x0100_0007) // CPU_TYPE_X86_64
    } else if cfg!(target_arch = "aarch64") {
        Some(0x0100_000c) // CPU_TYPE_ARM64
    } else {
        None
    }
}

fn check_single_macho_for_cpu(bytes: &[u8], expected_cpu: u32) -> Result<(), ProviderError> {
    let Some(magic_le) = read_u32_le(bytes, 0) else {
        return Err(ProviderError::InvalidRequest("native library is too short to be a Mach-O dylib".to_string()));
    };
    if magic_le != 0xfeed_facf {
        return Err(ProviderError::InvalidRequest("native library is not a 64-bit Mach-O dylib for this host".to_string()));
    }
    let Some(cputype) = read_u32_le(bytes, 4) else {
        return Err(ProviderError::InvalidRequest("truncated Mach-O 64-bit header".to_string()));
    };
    let Some(filetype) = read_u32_le(bytes, 12) else {
        return Err(ProviderError::InvalidRequest("truncated Mach-O 64-bit header".to_string()));
    };
    if cputype != expected_cpu {
        return Err(ProviderError::InvalidRequest(format!(
            "Mach-O architecture mismatch: cputype=0x{cputype:08x}, host expects 0x{expected_cpu:08x}"
        )));
    }
    if filetype != 6 {
        return Err(ProviderError::InvalidRequest(format!("Mach-O file is not a dylib (filetype={filetype}, expected MH_DYLIB=6)")));
    }
    Ok(())
}

pub(crate) fn check_macho_for_cpu(bytes: &[u8], expected_cpu: u32) -> Result<(), ProviderError> {
    let Some(magic_le) = read_u32_le(bytes, 0) else {
        return Err(ProviderError::InvalidRequest("native library is too short to be a Mach-O dylib".to_string()));
    };
    if magic_le == 0xfeed_facf {
        return check_single_macho_for_cpu(bytes, expected_cpu);
    }
    let magic_be = read_u32_be(bytes, 0).unwrap_or(0);
    if magic_be == 0xcafe_babe {
        // Universal (fat) Mach-O: locate a single-arch slice matching this CPU (never recurse into fat).
        let Some(nfat) = read_u32_be(bytes, 4) else {
            return Err(ProviderError::InvalidRequest("truncated universal Mach-O header".to_string()));
        };
        if nfat == 0 || nfat > 16 {
            return Err(ProviderError::InvalidRequest(format!("invalid universal Mach-O slice count {nfat}")));
        }
        for i in 0..nfat {
            let base = 8usize.saturating_add((i as usize).saturating_mul(20));
            let Some(cpu) = read_u32_be(bytes, base) else {
                return Err(ProviderError::InvalidRequest("truncated universal Mach-O arch table".to_string()));
            };
            let Some(offset) = read_u32_be(bytes, base.saturating_add(8)) else {
                return Err(ProviderError::InvalidRequest("truncated universal Mach-O arch table".to_string()));
            };
            let Some(size) = read_u32_be(bytes, base.saturating_add(12)) else {
                return Err(ProviderError::InvalidRequest("truncated universal Mach-O arch table".to_string()));
            };
            if cpu == expected_cpu {
                let start = offset as usize;
                let end = start
                    .checked_add(size as usize)
                    .ok_or_else(|| ProviderError::InvalidRequest("universal Mach-O slice offset overflows".to_string()))?;
                let slice = bytes
                    .get(start..end)
                    .ok_or_else(|| ProviderError::InvalidRequest("universal Mach-O slice is out of bounds".to_string()))?;
                return check_single_macho_for_cpu(slice, expected_cpu);
            }
        }
        return Err(ProviderError::InvalidRequest(format!(
            "universal Mach-O contains no slice matching host cputype 0x{expected_cpu:08x}"
        )));
    }
    Err(ProviderError::InvalidRequest("native library is not a 64-bit Mach-O dylib for this host".to_string()))
}

fn check_macho_for_host(bytes: &[u8]) -> Result<(), ProviderError> {
    let Some(cpu) = expected_macho_cputype() else {
        return Err(ProviderError::PrepareFailed("unsupported Mach-O host architecture".to_string()));
    };
    check_macho_for_cpu(bytes, cpu)
}

fn expected_pe_machine() -> Option<u16> {
    if cfg!(target_arch = "x86_64") {
        Some(0x8664) // IMAGE_FILE_MACHINE_AMD64
    } else if cfg!(target_arch = "aarch64") {
        Some(0xaa64) // IMAGE_FILE_MACHINE_ARM64
    } else {
        None
    }
}

pub(crate) fn check_pe_for_machine(bytes: &[u8], expected_machine: u16) -> Result<(), ProviderError> {
    if bytes.len() < 64 || bytes.get(0..2) != Some(b"MZ") {
        return Err(ProviderError::InvalidRequest("native library is not a PE/DLL binary for this host".to_string()));
    }
    let lfanew = read_u32_le(bytes, 0x3c).unwrap_or(0) as usize;
    if bytes.get(lfanew..lfanew.saturating_add(4)) != Some(b"PE\0\0") {
        return Err(ProviderError::InvalidRequest("native library has an invalid PE signature".to_string()));
    }
    let Some(machine) = read_u16_le(bytes, lfanew.saturating_add(4)) else {
        return Err(ProviderError::InvalidRequest("truncated PE COFF header".to_string()));
    };
    if machine != expected_machine {
        return Err(ProviderError::InvalidRequest(format!(
            "PE architecture mismatch: binary has machine=0x{machine:04x}, host expects 0x{expected_machine:04x}"
        )));
    }
    let Some(characteristics) = read_u16_le(bytes, lfanew.saturating_add(22)) else {
        return Err(ProviderError::InvalidRequest("truncated PE COFF characteristics".to_string()));
    };
    if characteristics & 0x2000 == 0 {
        return Err(ProviderError::InvalidRequest("PE file is not marked as a DLL (missing IMAGE_FILE_DLL)".to_string()));
    }
    Ok(())
}

fn check_pe_for_host(bytes: &[u8]) -> Result<(), ProviderError> {
    let Some(machine) = expected_pe_machine() else {
        return Err(ProviderError::PrepareFailed("unsupported PE host architecture".to_string()));
    };
    check_pe_for_machine(bytes, machine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_wrong_elf_macho_and_pe_headers() {
        let mut elf = vec![0u8; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[16..18].copy_from_slice(&3u16.to_le_bytes());
        elf[18..20].copy_from_slice(&62u16.to_le_bytes());
        assert!(check_elf_for_machine(&elf, 62).is_ok());
        assert!(check_elf_for_machine(&elf, 183).unwrap_err().to_string().contains("mismatch"));
        elf[16..18].copy_from_slice(&2u16.to_le_bytes());
        assert!(check_elf_for_machine(&elf, 62).unwrap_err().to_string().contains("shared object"));

        let mut macho = vec![0u8; 32];
        macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        macho[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
        macho[12..16].copy_from_slice(&6u32.to_le_bytes());
        assert!(check_macho_for_cpu(&macho, 0x0100_0007).is_ok());
        assert!(check_macho_for_cpu(&macho, 0x0100_000c).is_err());

        let mut pe = vec![0u8; 128];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&64u32.to_le_bytes());
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        pe[86..88].copy_from_slice(&0x2000u16.to_le_bytes());
        assert!(check_pe_for_machine(&pe, 0x8664).is_ok());
        assert!(check_pe_for_machine(&pe, 0xaa64).is_err());
        pe[86..88].copy_from_slice(&0u16.to_le_bytes());
        assert!(check_pe_for_machine(&pe, 0x8664).unwrap_err().to_string().contains("DLL"));

        // Nested fat Mach-O inside fat Mach-O must be rejected without recursion.
        let mut nested_fat = vec![0u8; 64];
        nested_fat[0..4].copy_from_slice(&0xcafe_babeu32.to_be_bytes());
        nested_fat[4..8].copy_from_slice(&1u32.to_be_bytes());
        nested_fat[8..12].copy_from_slice(&0x0100_0007u32.to_be_bytes());
        nested_fat[16..20].copy_from_slice(&32u32.to_be_bytes());
        nested_fat[20..24].copy_from_slice(&32u32.to_be_bytes());
        nested_fat[32..36].copy_from_slice(&0xcafe_babeu32.to_be_bytes());
        assert!(check_macho_for_cpu(&nested_fat, 0x0100_0007).is_err());
    }
}
