use std::fs;
use std::{io, path::Path, process::Command};

#[cfg(unix)]
pub struct BrowserGroup(std::process::Child);

#[cfg(unix)]
impl BrowserGroup {
    pub fn launch(
        supervisor: &Path,
        browser: &mut Command,
    ) -> io::Result<(std::process::Child, Self)> {
        use std::{io::Write, os::unix::process::CommandExt, process::Stdio};
        // Create the watchdog first. A daemon crash at any point during spawn
        // closes the writer; no browser can start outside an established group.
        let mut group = Self(
            Command::new(supervisor)
                .arg("--guard-browser-group")
                .process_group(0)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let id = group.0.id();
        group
            .0
            .stdin
            .as_mut()
            .ok_or_else(denied)?
            .write_all(&id.to_be_bytes())?;
        let child = browser.process_group(id as i32).spawn()?;
        Ok((child, group))
    }
    pub fn close(&mut self) {
        if self.0.stdin.take().is_some() {
            let _ = self.0.wait();
        }
    }
}

#[cfg(unix)]
impl Drop for BrowserGroup {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(unix)]
pub fn guard_browser_group() -> io::Result<()> {
    use std::io::Read;
    let mut pipe = io::stdin().lock();
    let mut bytes = [0; 4];
    pipe.read_exact(&mut bytes)?;
    let group = u32::from_be_bytes(bytes) as i32;
    // Never signal an invoking shell or a group outside this helper's own group.
    if group <= 1
        || group != std::process::id() as i32
        || group != unsafe { libc::getpgrp() }
        || group == unsafe { libc::getpgid(libc::getppid()) }
    {
        return Err(denied());
    }
    if pipe.read(&mut bytes)? == 0 {
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
    }
    Ok(())
}

#[cfg(windows)]
#[path = "windows.rs"]
pub mod win;

pub fn denied() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "untrusted local resource")
}

pub(crate) fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub(crate) fn open_regular_file(path: &Path) -> io::Result<fs::File> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

#[cfg(unix)]
pub fn private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    let m = path.symlink_metadata()?;
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o777 != 0o700 {
        return Err(denied());
    }
    Ok(())
}

#[cfg(windows)]
pub use win::private_dir;

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(denied)?)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

pub fn browser_environment(command: &mut Command) {
    command.env_clear();
    for name in [
        "HOME",
        "PATH",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "USER",
        "LOGNAME",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "COMSPEC",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
}

#[cfg(target_os = "macos")]
pub fn window_ready(pid: u32) -> bool {
    extern "C" {
        fn vanta_window_ready(pid: u32) -> bool;
    }
    unsafe { vanta_window_ready(pid) }
}
#[cfg(windows)]
pub use win::window_ready;
#[cfg(not(any(target_os = "macos", windows)))]
pub fn window_ready(_: u32) -> bool {
    false
}
