//! In-process Netba development tools. Enable `editor-api`
//! for interactive consumers. Only the launcher owns process output and exit.
pub mod build;
pub mod designer;
pub mod report;
pub mod runtime;
pub mod tools;
pub mod workspace;

pub use designer::openapi::{Args as OpenApi, Mode as OpenApiMode, failure as openapi_failure};
pub use netbaui_compiler::{
    Project, ProjectOptions,
    dev_support::{Event, Message, Preview},
    diagnostic,
};
pub use report::{Status, ToolReport};
pub use runtime::check_ui;
pub use tools::{Command, Development, execute};
pub use workspace::store::upgrade::Options as Upgrade;
pub type StudioResult<T> = Result<T, String>;

pub fn nonce() -> StudioResult<String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub use netbaui_compiler as compiler;
/// Private-process protocol. Only the interactive host receives a session.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct EditorSession {
    pub options: ProjectOptions,
    pub projects: Option<std::path::PathBuf>,
    pub reload: bool,
}
