use std::{
    ffi::{c_void, OsStr},
    io, mem,
    os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, Cryptography::*, *},
    Storage::FileSystem::*,
    System::{JobObjects::*, Pipes::GetNamedPipeClientProcessId, Threading::*},
    UI::WindowsAndMessaging::*,
};

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

// TOKEN_USER points into the returned aligned buffer. Copy the SID string before dropping it.
fn sid_string(sid: PSID) -> io::Result<String> {
    unsafe {
        let mut raw = null_mut();
        check(ConvertSidToStringSidW(sid, &mut raw))?;
        let _owner = Local(raw.cast());
        let mut n = 0;
        while *raw.add(n) != 0 {
            n += 1;
        }
        Ok(String::from_utf16_lossy(std::slice::from_raw_parts(raw, n)))
    }
}
fn process_sid(process: HANDLE) -> io::Result<String> {
    unsafe {
        let mut raw = null_mut();
        check(OpenProcessToken(process, TOKEN_QUERY, &mut raw))?;
        let token = OwnedHandle::from_raw_handle(raw);
        let mut len = 0;
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut len);
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            len,
            &mut len,
        ))?;
        sid_string((*(buffer.as_ptr().cast::<TOKEN_USER>())).User.Sid)
    }
}
fn descriptor(inherit: bool) -> io::Result<(String, Local, SECURITY_ATTRIBUTES)> {
    let sid = process_sid(unsafe { GetCurrentProcess() })?;
    let flags = if inherit { "OICI" } else { "" };
    let spec = wide(OsStr::new(&format!("O:{sid}D:P(A;{flags};FA;;;{sid})")));
    let mut raw = null_mut();
    unsafe {
        check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            spec.as_ptr(),
            SDDL_REVISION_1,
            &mut raw,
            null_mut(),
        ))?;
    }
    Ok((
        sid,
        Local(raw),
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: raw,
            bInheritHandle: 0,
        },
    ))
}

pub fn private_dir(path: &Path) -> io::Result<()> {
    let name = wide(path.as_os_str());
    let (sid, _owner, attrs) = descriptor(true)?;
    if unsafe { CreateDirectoryW(name.as_ptr(), &attrs) } != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() != io::ErrorKind::AlreadyExists {
        return Err(error);
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(super::denied());
    }
    unsafe {
        let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
        let status = GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        );
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let _guard = Local(sd);
        if acl.is_null() || (*acl).AceCount != 1 || sid_string(owner)? != sid {
            return Err(super::denied());
        }
        let mut control = 0;
        let mut revision = 0;
        check(GetSecurityDescriptorControl(
            sd,
            &mut control,
            &mut revision,
        ))?;
        let mut ace = null_mut();
        check(GetAce(acl, 0, &mut ace))?;
        let allowed = &*ace.cast::<ACCESS_ALLOWED_ACE>();
        if control & SE_DACL_PROTECTED == 0
            || allowed.Header.AceType != 0
            || allowed.Header.AceFlags & 3 != 3
            || sid_string((&raw const allowed.SidStart).cast_mut().cast())? != sid
        {
            return Err(super::denied());
        }
    }
    Ok(())
}
pub fn pipe(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let (_, _owner, mut attrs) = descriptor(false)?;
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(
                name,
                (&mut attrs as *mut SECURITY_ATTRIBUTES).cast(),
            )
    }
}
pub fn verify_peer(pipe: &NamedPipeServer) -> io::Result<()> {
    unsafe {
        let mut pid = 0;
        check(GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut pid))?;
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle::from_raw_handle(process);
        if process_sid(process.as_raw_handle())? != process_sid(GetCurrentProcess())? {
            return Err(super::denied());
        }
    }
    Ok(())
}

pub fn spawn_in_job(
    cmd: &mut std::process::Command,
) -> io::Result<(std::process::Child, OwnedHandle)> {
    use std::os::windows::process::{ChildExt, CommandExt};
    unsafe {
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check(SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        // Assign before the first browser instruction can create a child outside the job.
        let mut child = cmd.creation_flags(CREATE_SUSPENDED).spawn()?;
        let ready = check(AssignProcessToJobObject(
            job.as_raw_handle(),
            child.as_raw_handle(),
        ))
        .and_then(|()| {
            if ResumeThread(child.main_thread_handle().as_raw_handle()) == u32::MAX {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
        if let Err(error) = ready {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok((child, job))
    }
}

pub fn close_windows(pid: u32) {
    unsafe extern "system" fn visit(hwnd: HWND, pid: LPARAM) -> i32 {
        let mut owner = 0;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner == pid as u32 && IsWindowVisible(hwnd) != 0 {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        1
    }
    unsafe {
        EnumWindows(Some(visit), pid as LPARAM);
    }
}

pub fn terminate_job(job: &OwnedHandle) {
    unsafe {
        TerminateJobObject(job.as_raw_handle(), 1);
    }
}

pub fn dpapi(input: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    unsafe {
        let blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input.len()).map_err(|_| super::denied())?,
            pbData: input.as_ptr().cast_mut(),
        };
        let mut out = mem::zeroed();
        check(if protect {
            CryptProtectData(
                &blob,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &blob,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        })?;
        let _owner = Local(out.pbData.cast());
        if out.cbData == 0 {
            return Ok(vec![]);
        }
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = bytes.to_vec();
        bytes.fill(0);
        Ok(result)
    }
}
pub fn window_ready(pid: u32) -> bool {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        let (pid, found) = &mut *(data as *mut (u32, bool));
        let mut owner = 0;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner == *pid && IsWindowVisible(hwnd) != 0 {
            *found = true;
            return 0;
        }
        1
    }
    let mut state = (pid, false);
    unsafe {
        EnumWindows(Some(visit), (&mut state as *mut (u32, bool)) as LPARAM);
    }
    state.1
}
