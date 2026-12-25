//! The file a process is running, independent of the path that launched it.
use std::io;
use std::path::PathBuf;

/// The executable file of this process.
///
/// macOS `current_exe` returns the launch path, which may be a symlink that a
/// package upgrade replaces mid-run. Ask the kernel for the running file, as
/// Linux already does through `/proc/self/exe`.
pub(super) fn current() -> io::Result<PathBuf> {
    #[cfg(target_os = "macos")]
    return of_process(unsafe { libc::getpid() });
    #[cfg(not(target_os = "macos"))]
    std::env::current_exe()
}

#[cfg(target_os = "macos")]
pub(super) fn of_process(pid: libc::pid_t) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    let mut bytes = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length = unsafe { libc::proc_pidpath(pid, bytes.as_mut_ptr().cast(), bytes.len() as u32) };
    if length <= 0 {
        return Err(io::Error::last_os_error());
    }
    bytes.truncate(length as usize);
    Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}
