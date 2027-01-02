//! The SSH channel owns the application lifetime. EOF cancels even a build
//! or a readiness wait. Children get null stdin and log only to stderr.
use super::{Launch, receive, send, sync::Checkout};
use crate::{Options, Settings, WatchMode, environment::Environment};
use netba_build::Result;
use serde_json::{Value, json};
use std::{
    io::{self, BufReader},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn event(data: &Value) -> Result<()> {
    send(&mut io::stdout().lock(), data)
}

pub fn serve() -> Result<()> {
    run().inspect_err(|e| {
        let _ = event(&json!({"event":"workerError","message":e.to_string()}));
    })
}
fn run() -> Result<()> {
    let mut input = BufReader::new(io::stdin());
    let launch: Launch = receive(&mut input)?;
    let mut checkout = Checkout::open(
        &std::env::current_dir()?,
        &launch.scope,
        &mut io::stdout().lock(),
    )?;
    event(&checkout.apply(&mut input)?)?;
    let project = launch.recipe.restore(checkout.root.clone(), launch.name)?;
    let opts = Options {
        port: launch.port,
        host: Some("127.0.0.1".into()),
        bin: launch.bin,
        script: launch.script,
        no_restart: true,
        ready_timeout: Some(launch.timeout),
        ..Default::default()
    };
    let settings = Settings {
        health: launch.health,
        watch_mode: Some(launch.mode),
        restart: Some(Default::default()),
        ..Default::default()
    };
    let mut plan = opts.member(project, settings, &Environment::default())?;
    plan.vars = launch.vars;
    plan.service.required = true;
    if let Some(port) = launch.port
        && let crate::Target::App(app) = &mut plan.target
    {
        app.bind_vite(([127, 0, 0, 1], port.get()).into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let changes = Arc::new(AtomicBool::new(false));
    plan.filter = None;
    if plan.mode == WatchMode::Restart {
        plan.changes = Some(changes.clone());
    }
    let cancel = stop.clone();
    // Keep the checkout locked through application teardown after input EOF.
    let _lease = checkout.lock.try_clone()?;
    // A failed application can finish while the reader is blocked. This
    // dedicated worker process exits with the supervisor in that case.
    std::thread::Builder::new().spawn(move || {
        let mut pump = || -> Result<()> {
            use std::io::BufRead;
            while !input.fill_buf()?.is_empty() {
                let data = checkout.apply(&mut input)?;
                event(&data)?;
                changes.store(true, Ordering::Release);
            }
            Ok(())
        };
        if let Err(e) = pump() {
            let _ = event(&json!({"event":"syncError","message":e.to_string()}));
        }
        cancel.store(true, Ordering::Release);
    })?;
    plan.supervise(&stop, |data| {
        if event(&data).is_err() {
            stop.store(true, Ordering::Release);
        }
    })
}
