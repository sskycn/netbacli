//! Keep stdout failures separate from command diagnostics. In particular,
//! never send a second JSON document to a failed output stream.
use std::{
    io::{self, Write},
    process::ExitCode,
    sync::OnceLock,
};

static FAILURE: OnceLock<io::Error> = OnceLock::new();

pub fn failed() -> bool {
    FAILURE.get().is_some()
}

pub fn finish(code: ExitCode) -> ExitCode {
    if let Some(error) = FAILURE.get()
        && error.kind() != io::ErrorKind::BrokenPipe
    {
        let _ = writeln!(io::stderr().lock(), "netba: stdout: {error}");
        return ExitCode::FAILURE;
    }
    code
}

// The bridge returns string errors, so capture the original IO kind at
// the writer boundary. Streaming commands stop as soon as the reader closes.
struct Output;

pub fn stdout() -> impl Write {
    io::LineWriter::new(Output)
}

fn record(error: io::Error) -> io::Error {
    let kind = error.kind();
    if kind == io::ErrorKind::Interrupted {
        return error;
    }
    let _ = FAILURE.set(error);
    kind.into()
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // Rust's standard stream treats EBADF as a successful discard.
        // A redirected read-only descriptor must instead fail the command.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let result = rustix::io::write(io::stdout(), bytes).map_err(io::Error::from);
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let result = io::stdout().write(bytes);
        match result {
            Ok(0) if !bytes.is_empty() => Err(record(io::ErrorKind::WriteZero.into())),
            other => other.map_err(record),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush().map_err(record)
    }
}
