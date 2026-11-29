//! The programs running on this PC, to poll online sources faster while a game is played.

/// The lower-case executable names of every running process.
#[cfg(windows)]
pub fn running() -> Vec<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut names = Vec::new();
    // SAFETY: the snapshot handle is closed below, and `entry` is sized as the API expects.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return names };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            names.push(String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase());
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    names
}

#[cfg(not(windows))]
pub fn running() -> Vec<String> {
    Vec::new()
}

/// The full program paths of running processes whose lower-case executable name is in `names`.
#[cfg(windows)]
pub fn running_paths(names: &[&str]) -> Vec<std::path::PathBuf> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    let mut paths = Vec::new();
    // SAFETY: every handle opened here is closed, and the buffers are sized as the APIs expect.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return paths };
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            if names.contains(&name.as_str()) {
                if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) {
                    let mut buffer = [0u16; 1024];
                    let mut size = buffer.len() as u32;
                    if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut size).is_ok() {
                        paths.push(std::path::PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize])));
                    }
                    let _ = CloseHandle(process);
                }
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    paths
}

#[cfg(not(windows))]
pub fn running_paths(_names: &[&str]) -> Vec<std::path::PathBuf> {
    Vec::new()
}

/// The full paths of programs this user has run before, whose lower-case file name is in
/// `names` and which are still there. Windows' Program Compatibility Assistant lists every
/// program it has seen start, as the value names of its `Store` key.
#[cfg(windows)]
pub fn run_history(names: &[&str]) -> Vec<std::path::PathBuf> {
    use winreg::enums::HKEY_CURRENT_USER;
    const STORE: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Compatibility Assistant\Store";
    let Ok(key) = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey(STORE) else { return Vec::new() };
    key.enum_values()
        .flatten()
        .map(|(name, _)| std::path::PathBuf::from(name))
        .filter(|path| path.file_name().is_some_and(|n| names.contains(&n.to_string_lossy().to_lowercase().as_str())) && path.is_file())
        .collect()
}

#[cfg(not(windows))]
pub fn run_history(_names: &[&str]) -> Vec<std::path::PathBuf> {
    Vec::new()
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn lists_this_test_process() {
        let me = std::env::current_exe().unwrap();
        let me = me.file_name().unwrap().to_string_lossy().to_lowercase();
        assert!(super::running().contains(&me));
    }

    #[test]
    fn finds_this_test_programs_path() {
        let me = std::env::current_exe().unwrap();
        let name = me.file_name().unwrap().to_string_lossy().to_lowercase();
        let found = super::running_paths(&[name.as_str()]);
        assert!(found.iter().any(|p| p.file_name() == me.file_name()));
    }
}
