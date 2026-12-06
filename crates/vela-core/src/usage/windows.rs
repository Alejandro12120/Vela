//! Toolhelp snapshot plus per-process queries. Memory is the working set, the
//! physical memory the process uses, comparable to resident memory elsewhere.
//! Process times arrive in 100 ns units.

use std::{io, mem::size_of};

use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::{
            GetCurrentProcessId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_VM_READ,
        },
    },
};

use super::Raw;

struct Entry {
    pid: u32,
    parent: u32,
    name: String,
}

pub(crate) struct Probe {
    pid: u32,
    table: Vec<Entry>,
}

impl Probe {
    pub(crate) fn new() -> Self {
        Self {
            // SAFETY: GetCurrentProcessId has no preconditions.
            pid: unsafe { GetCurrentProcessId() },
            table: Vec::new(),
        }
    }
}

/// Closes the handle when dropped.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn filetime(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

impl super::Probe for Probe {
    fn refresh(&mut self) -> io::Result<()> {
        self.table.clear();
        // SAFETY: a process snapshot takes no PID.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = Owned(snapshot);
        // SAFETY: PROCESSENTRY32W is plain data; dwSize is set before use.
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: the snapshot is open and the entry carries its size.
        let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
        while more {
            let length = entry
                .szExeFile
                .iter()
                .position(|unit| *unit == 0)
                .unwrap_or(entry.szExeFile.len());
            self.table.push(Entry {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..length]),
            });
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
        }
        Ok(())
    }

    fn current_pid(&self) -> u32 {
        self.pid
    }

    fn read(&self, pid: u32) -> Option<Raw> {
        let name = self
            .table
            .iter()
            .find(|entry| entry.pid == pid)
            .map(|entry| entry.name.clone())?;
        // SAFETY: OpenProcess returns null on failure, which is checked.
        let handle =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let handle = Owned(handle);
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the handle is open and every pointer is writable.
        let times =
            unsafe { GetProcessTimes(handle.0, &mut created, &mut exited, &mut kernel, &mut user) };
        // SAFETY: PROCESS_MEMORY_COUNTERS is plain data; cb carries its size.
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        counters.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the handle is open and the counters carry their size.
        let memory = unsafe { GetProcessMemoryInfo(handle.0, &mut counters, counters.cb) };
        if times == 0 || memory == 0 {
            return None;
        }
        Some(Raw {
            name,
            cpu_ns: (filetime(kernel) + filetime(user)).saturating_mul(100),
            memory: counters.WorkingSetSize as u64,
            start: filetime(created),
        })
    }

    fn children(&self, pid: u32) -> Vec<u32> {
        self.table
            .iter()
            .filter(|entry| entry.parent == pid && entry.pid != pid)
            .map(|entry| entry.pid)
            .collect()
    }
}
