use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, bail};

use crate::document::Document;
use crate::scan::{Found, carve};

#[derive(Clone, Debug)]
pub struct Process {
    pub id: u32,
    pub name: String,
}

#[cfg(any(windows, target_os = "linux"))]
const MOST: usize = 1 << 30;

pub fn search(id: u32) -> Result<Vec<Found>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let count = system::regions(id, &mut |data| {
        for (at, n) in carve(data) {
            let part = &data[at..at + n];
            let fine = Document::from_bytes(Path::new("x"), part).is_ok_and(|d| d.tags.len() > 1);
            if fine && seen.insert(part.to_vec()) {
                out.push(Found { name: format!("memory_{}.swf", out.len() + 1), data: part.to_vec() });
            }
        }
    })?;
    if count == 0 {
        bail!("the system doesn't let Flense read this program's memory");
    }

    Ok(out)
}

pub fn processes() -> Vec<Process> {
    let mut list = system::processes();
    list.retain(|p| p.id != std::process::id());
    list.sort_by_key(|p| (p.name.to_lowercase(), p.id));

    list
}

#[cfg(target_os = "linux")]
mod system {
    use std::fs::{self, File};
    use std::os::unix::fs::{FileExt, MetadataExt};

    use anyhow::{Result, anyhow};

    use super::{MOST, Process};

    pub fn processes() -> Vec<Process> {
        let mine = fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or_default();
        let dirs = fs::read_dir("/proc").into_iter().flatten().flatten();

        dirs.filter(|d| d.metadata().is_ok_and(|m| m.uid() == mine)).filter_map(|d| {
            let id = d.file_name().to_str()?.parse().ok()?;
            let name = fs::read_to_string(d.path().join("comm")).ok()?;

            Some(Process { id, name: name.trim().to_string() })
        }).collect()
    }

    fn span(line: &str) -> Option<(u64, usize)> {
        let mut parts = line.split_whitespace();
        let (from, to) = parts.next()?.split_once('-')?;
        let (from, to) = (u64::from_str_radix(from, 16).ok()?, u64::from_str_radix(to, 16).ok()?);
        let open = parts.next()?.starts_with('r');
        let path = parts.nth(3).unwrap_or("");
        let dull = ["/usr/", "/lib", "/dev/dri", "/dev/nvidia", "[v"].iter().any(|p| path.starts_with(p));

        (open && !dull && to - from <= MOST as u64).then_some((from, (to - from) as usize))
    }

    fn fill(mem: &File, from: u64, buf: &mut [u8]) -> usize {
        let (mut at, mut got) = (0, 0);
        while at < buf.len() {
            match mem.read_at(&mut buf[at..], from + at as u64) {
                Ok(n) if n > 0 => {
                    at += n;
                    got += n;
                }
                _ => {
                    let next = (at + 4096).min(buf.len());
                    buf[at..next].fill(0);
                    at = next;
                }
            }
        }

        got
    }

    pub fn regions(id: u32, f: &mut dyn FnMut(&[u8])) -> Result<usize> {
        let blocked = |_| anyhow!("the system doesn't let Flense read this program's memory");
        let maps = fs::read_to_string(format!("/proc/{id}/maps")).map_err(blocked)?;
        let mem = File::open(format!("/proc/{id}/mem")).map_err(blocked)?;
        let mut count = 0;
        for (from, len) in maps.lines().filter_map(span) {
            let mut buf = vec![0; len];
            let got = fill(&mem, from, &mut buf);
            count += got;
            if got > 0 {
                f(&buf);
            }
        }

        Ok(count)
    }
}

#[cfg(windows)]
mod system {
    use anyhow::{Result, bail};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQueryEx};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};

    use super::{MOST, Process};

    pub fn processes() -> Vec<Process> {
        let mut out = Vec::new();
        unsafe {
            let shot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if shot == INVALID_HANDLE_VALUE {
                return out;
            }

            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(shot, &mut e);
            while more != 0 {
                let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                out.push(Process { id: e.th32ProcessID, name: String::from_utf16_lossy(&e.szExeFile[..len]) });
                more = Process32NextW(shot, &mut e);
            }

            CloseHandle(shot);
        }

        out
    }

    pub fn regions(id: u32, f: &mut dyn FnMut(&[u8])) -> Result<usize> {
        let mut count = 0;
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, id);
            if h.is_null() {
                bail!("the system doesn't let Flense read this program's memory");
            }

            let mut at = 0usize;
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            while VirtualQueryEx(h, at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) != 0 {
                at = info.BaseAddress as usize + info.RegionSize;
                let open = info.State == MEM_COMMIT && info.Protect & (PAGE_GUARD | PAGE_NOACCESS) == 0 && info.RegionSize <= MOST;
                if !open {
                    continue;
                }

                let mut buf = vec![0u8; info.RegionSize];
                let mut got = 0;
                ReadProcessMemory(h, info.BaseAddress, buf.as_mut_ptr().cast(), buf.len(), &mut got);
                count += got;
                if got > 0 {
                    f(&buf[..got]);
                }
            }

            CloseHandle(h);
        }

        Ok(count)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    use anyhow::{Result, bail};

    use super::Process;

    pub fn processes() -> Vec<Process> {
        Vec::new()
    }

    pub fn regions(_: u32, _: &mut dyn FnMut(&[u8])) -> Result<usize> {
        bail!("searching memory isn't available on this system")
    }
}
