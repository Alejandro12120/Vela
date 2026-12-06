//! libproc reader. Memory is `ri_phys_footprint`, the figure Activity Monitor
//! shows as Memory. CPU times arrive in Mach absolute time units, which are
//! not nanoseconds on Apple silicon.

use std::{ffi::c_void, io, mem::MaybeUninit};

use super::Raw;

/// `PROC_PPID_ONLY` from `<sys/proc_info.h>`.
const PROC_PPID_ONLY: u32 = 6;
/// Children read per call. Vela never comes close.
const MAX_CHILDREN: usize = 1024;

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> libc::c_int;
}

pub(crate) struct Probe {
    pid: u32,
    numer: u64,
    denom: u64,
}

impl Probe {
    pub(crate) fn new() -> Self {
        let mut timebase = Timebase { numer: 1, denom: 1 };
        // SAFETY: the pointer is valid for one write; getpid has no preconditions.
        let (status, pid) = unsafe { (mach_timebase_info(&mut timebase), libc::getpid()) };
        let (numer, denom) = if status == 0 && timebase.numer > 0 && timebase.denom > 0 {
            (u64::from(timebase.numer), u64::from(timebase.denom))
        } else {
            (1, 1)
        };
        Self {
            pid: pid as u32,
            numer,
            denom,
        }
    }

    fn nanoseconds(&self, ticks: u64) -> u64 {
        (u128::from(ticks) * u128::from(self.numer) / u128::from(self.denom)) as u64
    }
}

impl super::Probe for Probe {
    fn refresh(&mut self) -> io::Result<()> {
        Ok(())
    }

    fn current_pid(&self) -> u32 {
        self.pid
    }

    fn read(&self, pid: u32) -> Option<Raw> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let mut info = MaybeUninit::<libc::rusage_info_v2>::zeroed();
        let mut name = [0u8; 256];
        // SAFETY: both buffers are writable for the sizes given.
        let (rusage, length) = unsafe {
            (
                libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, info.as_mut_ptr().cast()),
                libc::proc_name(pid, name.as_mut_ptr().cast::<c_void>(), name.len() as u32),
            )
        };
        if rusage != 0 {
            return None;
        }
        // SAFETY: proc_pid_rusage filled the structure.
        let info = unsafe { info.assume_init() };
        let length = usize::try_from(length).unwrap_or(0).min(name.len());
        Some(Raw {
            name: String::from_utf8_lossy(&name[..length]).into_owned(),
            cpu_ns: self.nanoseconds(info.ri_user_time.saturating_add(info.ri_system_time)),
            memory: info.ri_phys_footprint,
            start: info.ri_proc_start_abstime,
        })
    }

    fn children(&self, pid: u32) -> Vec<u32> {
        let mut pids = vec![0 as libc::c_int; MAX_CHILDREN];
        let bytes = (pids.len() * size_of::<libc::c_int>()) as libc::c_int;
        // SAFETY: the buffer holds `bytes` bytes.
        let result =
            unsafe { libc::proc_listpids(PROC_PPID_ONLY, pid, pids.as_mut_ptr().cast(), bytes) };
        if result <= 0 {
            return Vec::new();
        }
        // The buffer starts zeroed, so unused slots read as PID 0 whichever
        // unit the call reports its length in.
        pids.into_iter()
            .filter(|pid| *pid > 0)
            .map(|pid| pid as u32)
            .collect()
    }
}
