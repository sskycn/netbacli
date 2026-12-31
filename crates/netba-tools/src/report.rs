//! Stable operation status and output channels, independent of process I/O.
use crate::diagnostic;
use serde_json::{Value, json};
use std::io::{self, Write};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    #[default]
    Success = 0,
    Failure = 1,
    Pending = 2,
}

/// The host chooses either the original JSON payload or the human messages.
/// Separate channels keep diagnostics out of structured stdout.
#[derive(Default)]
pub struct ToolReport {
    pub data: Value,
    pub output: Vec<String>,
    pub diagnostics: Vec<String>,
    pub status: Status,
}

impl Status {
    pub const fn exit_code(self) -> u8 {
        self as u8
    }
}

impl ToolReport {
    /// Preserve the launcher's existing structured error and plain message.
    pub fn failure(message: String) -> Self {
        let issue = diagnostic::Issue::new(message.clone(), "error", "NB5002");
        Self {
            status: Status::Failure,
            data: json!({"error":issue}),
            diagnostics: vec![message],
            ..Default::default()
        }
    }

    /// Write a single JSON document or separate human-readable channels.
    /// The caller retains ownership of the streams and the process exit.
    pub fn write_to(
        &self,
        structured: bool,
        mut output: impl Write,
        mut diagnostics: impl Write,
    ) -> io::Result<()> {
        if structured {
            return writeln!(output, "{}", self.data);
        }
        for line in &self.output {
            writeln!(output, "{line}")?;
        }
        for line in &self.diagnostics {
            writeln!(diagnostics, "{line}")?;
        }
        Ok(())
    }
}
