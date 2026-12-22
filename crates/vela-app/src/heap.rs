//! glibc allocator thresholds for the desktop app.

/// Keeps glibc from holding on to memory that the first launch frees.
///
/// Without a Mesa shader cache, the first launch compiles every pipeline on
/// several threads, each with its own arena. By default glibc raises its trim
/// threshold up to 64 MiB as large blocks are freed, so the free end of those
/// arenas stays resident: about 21 MiB in each. `malloc_trim` only gives back
/// the end of the main arena, so Rune's trim at rest cannot help. Fixed
/// thresholds let glibc shrink each arena as its end is freed.
pub fn limit_free_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt only sets allocator parameters. It runs in `main`,
    // before any other thread starts.
    unsafe {
        libc::mallopt(libc::M_TRIM_THRESHOLD, 2 * 1024 * 1024);
        // A fixed trim threshold also stops this one from growing past
        // 128 KiB. Transfer buffers stay in the heap instead of being mapped
        // and unmapped each time.
        libc::mallopt(libc::M_MMAP_THRESHOLD, 1024 * 1024);
    }
}
