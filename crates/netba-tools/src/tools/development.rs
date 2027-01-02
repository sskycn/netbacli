//! Share the SDK watch loop, preview and cancellation channel between
//! command-line hosts and interactive sessions. No process-global handlers.
use crate::{ProjectOptions, runtime};
use netbaui_compiler::{
    Project,
    dev_support::{self, Event, Message, Preview},
};
use std::sync::mpsc::{self, Receiver, Sender};

/// A single SDK project and its event channel. The host owns cancellation.
/// Use the default message type for command-line sessions without a Studio server.
pub struct Development<T = ()> {
    pub project: Project,
    pub preview: Option<Preview>,
    tx: Sender<Message<T>>,
    rx: Receiver<Message<T>>,
}

impl Development<()> {
    /// Watch sources without starting a preview or an editor listener.
    pub fn watch(options: &mut ProjectOptions) -> Result<Self, String> {
        Self::open(options, false, false)
    }

    /// Start the SDK preview only. Use preview_port for dynamic port selection.
    pub fn dev(options: &mut ProjectOptions, reload: bool) -> Result<Self, String> {
        Self::open(options, true, reload)
    }
}

impl<T: Send + 'static> Development<T> {
    pub fn open(options: &mut ProjectOptions, serve: bool, reload: bool) -> Result<Self, String> {
        if reload && !serve {
            return Err("NB5002 --reload is only valid with dev".into());
        }
        runtime::check_ui(options)?;
        let project = Project::open(options.clone()).map_err(|e| e.to_string())?;
        let preview = serve
            .then(|| Preview::start(&project.config(), reload))
            .transpose()?;
        let (tx, rx) = mpsc::channel();
        Ok(Self::from_parts(project, preview, tx, rx))
    }
    pub fn from_parts(
        project: Project,
        preview: Option<Preview>,
        tx: Sender<Message<T>>,
        rx: Receiver<Message<T>>,
    ) -> Self {
        Self {
            project,
            preview,
            tx,
            rx,
        }
    }
    pub fn preview_port(&self) -> Option<u16> {
        self.preview.as_ref().map(Preview::port)
    }
    /// Send Message::Stop through this handle to shut down the loop.
    pub fn sender(&self) -> Sender<Message<T>> {
        self.tx.clone()
    }
    pub fn run(
        self,
        handle: impl FnMut(Event<'_, T>, &mut Project, Option<&Preview>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.run_with_watch(true, handle)
    }

    pub fn run_with_watch(
        mut self,
        watch: bool,
        mut handle: impl FnMut(Event<'_, T>, &mut Project, Option<&Preview>) -> Result<(), String>,
    ) -> Result<(), String> {
        let preview = self.preview.as_ref();
        if !watch {
            let server = preview.ok_or("Expected a preview server")?;
            handle(Event::Ready, &mut self.project, preview)?;
            let report = self
                .project
                .build(netbaui_compiler::BuildRequest::Full)
                .map_err(|e| e.to_string())?;
            if let Some(url) = server.published(&self.project.config(), &report.manifest) {
                handle(Event::Preview(url), &mut self.project, preview)?;
            }
            handle(Event::Built(Ok(&report)), &mut self.project, preview)?;
            while let Ok(message) = self.rx.recv() {
                match message {
                    Message::Stop => break,
                    Message::Request(call) => {
                        handle(Event::Request(call), &mut self.project, preview)?
                    }
                    Message::Source(_) => (),
                }
            }
            return Ok(());
        }
        dev_support::run(self.project, preview, self.tx, self.rx, |event, project| {
            handle(event, project, preview)
        })
    }
}
