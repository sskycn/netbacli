//! Each compiler or application owns a process tree. A package manager is
//! usually just the parent of the service that holds the listening socket.
use std::{
    io,
    process::{Child, Command, ExitStatus, Stdio},
};

// A detached descendant can keep the write end open after the process
// group is gone. Wake idle readers on shutdown and drain queued log bytes.
#[cfg(unix)]
struct LogPipe<R> {
    input: R,
    stop: io::PipeReader,
    remaining: usize,
}

#[cfg(unix)]
impl<R: io::Read + std::os::fd::AsFd> io::Read for LogPipe<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
        use std::os::fd::AsFd;
        let mut fds = [
            PollFd::new(self.input.as_fd(), PollFlags::POLLIN),
            PollFd::new(self.stop.as_fd(), PollFlags::POLLIN),
        ];
        poll(&mut fds, PollTimeout::NONE)?;
        if fds[1].any().unwrap_or(true) {
            if !fds[0]
                .revents()
                .is_some_and(|flags| flags.contains(PollFlags::POLLIN))
                || self.remaining == 0
            {
                return Ok(0);
            }
            let len = buffer.len().min(self.remaining);
            let n = self.input.read(&mut buffer[..len])?;
            self.remaining -= n;
            return Ok(n);
        }
        self.input.read(buffer)
    }
}

pub(crate) struct Process {
    child: Child,
    #[cfg(unix)]
    stops: Vec<io::PipeWriter>,
    readers: Vec<std::thread::JoinHandle<()>>,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

impl Process {
    pub fn launch(
        cmd: &mut Command,
        name: &str,
        log: Option<&crate::LogSink>,
        cargo: bool,
    ) -> io::Result<Self> {
        let Some(sink) = log else {
            return Self::spawn(cmd);
        };
        // Cargo stdout contains machine-readable artifact paths.
        if !cargo {
            cmd.stdout(Stdio::piped());
        }
        cmd.stderr(Stdio::piped());
        let mut process = Self::spawn(cmd)?;
        if let Some(stdout) = process.child.stdout.take() {
            process.capture(stdout, name, "stdout", sink.clone())?;
        }
        if let Some(stderr) = process.child.stderr.take() {
            process.capture(stderr, name, "stderr", sink.clone())?;
        }
        Ok(process)
    }

    fn capture(
        &mut self,
        #[cfg(unix)] pipe: impl io::Read + std::os::fd::AsFd + Send + 'static,
        #[cfg(windows)] pipe: impl io::Read + Send + 'static,
        name: &str,
        stream: &'static str,
        sink: crate::LogSink,
    ) -> io::Result<()> {
        use io::{BufRead, Read};
        #[cfg(unix)]
        let pipe = {
            let (stop, writer) = io::pipe()?;
            self.stops.push(writer);
            // Bound shutdown even if a detached writer continuously produces logs.
            LogPipe {
                input: pipe,
                stop,
                remaining: 1024 * 1024,
            }
        };
        let name = name.to_owned();
        let reader = std::thread::Builder::new().spawn(move || {
            let mut reader = io::BufReader::new(pipe);
            let mut bytes = Vec::new();
            loop {
                bytes.clear();
                // Bound allocations for binary output and unterminated lines.
                match reader.by_ref().take(16384).read_until(b'\n', &mut bytes) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => sink(
                        &name,
                        stream,
                        String::from_utf8_lossy(&bytes).trim_end_matches(['\r', '\n']),
                    ),
                }
            }
        })?;
        self.readers.push(reader);
        Ok(())
    }

    pub fn channel(
        cmd: &mut Command,
        name: &str,
        log: Option<&crate::LogSink>,
    ) -> io::Result<(Self, std::process::ChildStdin, std::process::ChildStdout)> {
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        if log.is_some() {
            cmd.stderr(Stdio::piped());
        }
        let mut process = Self::group(cmd)?;
        if let (Some(log), Some(pipe)) = (log, process.child.stderr.take()) {
            process.capture(pipe, name, "stderr", log.clone())?;
        }
        let input = process.child.stdin.take().unwrap();
        let output = process.child.stdout.take().unwrap();
        Ok((process, input, output))
    }

    fn spawn(cmd: &mut Command) -> io::Result<Self> {
        Self::group(cmd.stdin(Stdio::null()))
    }

    fn group(cmd: &mut Command) -> io::Result<Self> {
        cmd.env_remove("NETBA_CACHE_TOKEN")
            .env_remove("NETBA_DEPS_DIR");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
            Ok(Self {
                child: cmd.spawn()?,
                stops: vec![],
                readers: vec![],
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
                Ok(Self {
                    child,
                    job,
                    readers: vec![],
                })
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
        #[cfg(unix)]
        self.stops.clear();
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn shutdown_drains_partial_logs_without_waiting_for_an_inherited_writer() {
    use std::{
        io::Write,
        sync::{Arc, mpsc},
        time::Duration,
    };
    let (read, mut write) = io::pipe().unwrap();
    let (lines, log) = mpsc::channel();
    let mut process = Process::spawn(&mut Command::new("true")).unwrap();
    process
        .capture(
            read,
            "test",
            "stdout",
            Arc::new(move |_, _, line| lines.send(line.to_owned()).unwrap()),
        )
        .unwrap();
    write.write_all(b"last line").unwrap();
    let (tx, rx) = mpsc::channel();
    let shutdown = std::thread::spawn(move || {
        drop(process);
        let _ = tx.send(());
    });
    let result = rx.recv_timeout(Duration::from_secs(2));
    drop(write);
    shutdown.join().unwrap();
    result.unwrap();
    assert_eq!(log.recv().unwrap(), "last line");
}
