//! Each compiler or application owns a process tree. A package manager is
//! usually just the parent of the service that holds the listening socket.
use std::{
    io,
    process::{Child, Command, ExitStatus, Stdio},
};

pub(crate) struct Process {
    child: Child,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

impl Process {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        cmd.stdin(Stdio::null())
            .env_remove("NETBA_CACHE_TOKEN")
            .env_remove("NETBA_DEPS_DIR");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
            Ok(Self {
                child: cmd.spawn()?,
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
            use windows_sys::Win32::System::JobObjects::*;
            // SAFETY: the job handle has one owner. The OS copies the limits
            // during this call and both handles remain live during assignment.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = OwnedHandle::from_raw_handle(handle);
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&limits) as u32,
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                let mut child = cmd.spawn()?;
                if AssignProcessToJobObject(handle, child.as_raw_handle()) == 0 {
                    let error = io::Error::last_os_error();
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
                Ok(Self { child, job })
            }
        }
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    pub fn status(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use nix::{
                sys::signal::{Signal, killpg},
                unistd::Pid,
            };
            use std::time::{Duration, Instant};
            let group = Pid::from_raw(self.pid() as i32);
            if killpg(group, Signal::SIGTERM).is_ok() {
                let deadline = Instant::now() + Duration::from_millis(800);
                while Instant::now() < deadline {
                    let _ = self.child.try_wait();
                    if killpg(group, None).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                let _ = killpg(group, Signal::SIGKILL);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: the job handle belongs to this process wrapper.
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(
                    self.job.as_raw_handle(),
                    1,
                );
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
