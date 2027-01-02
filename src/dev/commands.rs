//! Local session client. Management never loads the current project manifest,
//! so a broken edit cannot prevent inspection or shutdown.
use super::{
    host::Owner,
    logs::Cursor,
    status::Snapshot,
    store::{self, Reply, Request, now},
};
use crate::cli;
use netba_build::Result;
use serde_json::json;
use std::{
    collections::HashSet,
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub enum Dispatch {
    Done,
    Run(Vec<String>, Option<Owner>),
}
#[derive(Default)]
struct Args {
    root: Option<PathBuf>,
    session: Option<String>,
    action: Option<String>,
    service: Option<String>,
    background: bool,
    tail: Option<usize>,
    follow: bool,
    watch: bool,
    all: bool,
    launch: Vec<String>,
}

impl Args {
    fn parse(args: &[String], index: usize) -> Result<Self> {
        let mut a = Self::default();
        let mut seen = HashSet::new();
        let mut words = args
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, s)| s.clone())
            .peekable();
        a.launch.push("dev".into());
        while let Some(arg) = words.next() {
            if arg == "--" {
                a.launch.push(arg);
                a.launch.extend(words);
                break;
            }
            let (key, inline) = cli::split_option(&arg);
            let key = match key {
                "-d" => "--background",
                "-f" => "--follow",
                other => other,
            };
            if !key.starts_with('-') {
                if a.action.is_none()
                    && matches!(
                        arg.as_str(),
                        "start" | "stop" | "restart" | "list" | "status" | "logs"
                    )
                {
                    a.action = Some(arg);
                } else if a.action.is_some() && a.service.is_none() {
                    a.service = Some(arg);
                } else {
                    a.launch.push(arg);
                }
                continue;
            }
            if !matches!(
                key,
                "--background"
                    | "--session"
                    | "--tail"
                    | "--follow"
                    | "--watch"
                    | "--all"
                    | "--project"
            ) {
                let value = inline.is_none() && cli::takes_value(key);
                a.launch.push(arg);
                if value && let Some(v) = words.next() {
                    a.launch.push(v);
                }
                continue;
            }
            if !seen.insert(key.to_owned()) {
                return Err(format!("Duplicate option {key}").into());
            }
            let mut value = || cli::option_value(key, inline, &mut words, false);
            match key {
                "--project" => a.root = Some(value()?.into()),
                "--session" => a.session = Some(value()?),
                "--tail" => a.tail = Some(value()?.parse().map_err(|_| "Expected a line count")?),
                _ if inline.is_some() => return Err(format!("Unexpected value for {key}").into()),
                "--background" => a.background = true,
                "--all" => a.all = true,
                "--follow" => a.follow = true,
                "--watch" => a.watch = true,
                _ => unreachable!(),
            }
        }
        Ok(a)
    }
}

pub fn dispatch(args: &[String], json: bool) -> Result<Dispatch> {
    let index = cli::command_index(args).ok_or("Expected dev")?;
    if args.get(index + 1).is_some_and(|v| v == "__host") {
        #[cfg(unix)]
        netba_dev::detach()?;
        let [_, _, id, run, rest @ ..] = args else {
            return Err("Invalid session arguments".into());
        };
        let mut launch = vec!["dev".into()];
        launch.extend_from_slice(rest);
        let (opts, _, mode, _) = super::parse(&launch)?;
        if mode != super::Mode::Run {
            return Err("Expected development session".into());
        }
        let root = opts.root.canonicalize()?;
        let id = store::id(Some(id), &root)?;
        return Ok(Dispatch::Run(
            launch,
            Some(Owner {
                root,
                id,
                run: run.clone(),
            }),
        ));
    }
    let mut a = Args::parse(args, index)?;
    let action = a.action.as_deref().unwrap_or("");
    if (a.follow || a.tail.is_some()) && action != "logs"
        || a.watch && action != "status"
        || a.all && action != "list"
        || a.background && !action.is_empty()
    {
        return Err("Incompatible session options".into());
    }
    if action.is_empty() && !a.background {
        if a.session.is_some() {
            return Err("Use --session with --background or a management command".into());
        }
        return Ok(Dispatch::Run(args.to_vec(), None));
    }
    let launch = a.background || action == "start" && a.service.is_none();
    if !launch && a.launch.len() != 1 {
        return Err("Unexpected session arguments".into());
    }
    if action == "list" {
        if a.service.is_some() || a.session.is_some() || a.root.is_some() {
            return Err("Use dev list [--all]".into());
        }
        list(a.all, json)?;
        return Ok(Dispatch::Done);
    }
    let root = a.root.as_deref().unwrap_or(Path::new("."));
    let id = store::id(a.session.as_deref(), root)?;
    if launch {
        if let Some(path) = a.root.as_ref() {
            a.launch
                .extend(["--project".into(), path.to_string_lossy().into_owned()]);
        }
        let (_, _, mode, _) = super::parse(&a.launch)?;
        if mode != super::Mode::Run {
            return Err("Background sessions cannot use --check or --doctor".into());
        }
        start(&id, &a.launch, json)?;
        return Ok(Dispatch::Done);
    }
    let dir = store::directory(&id, false).map_err(|e| format!("Cannot open session {id}: {e}"))?;
    let mut current = Snapshot::read(&dir)?;
    if current.id != id
        || (a.session.is_none() || a.root.is_some()) && current.root != root.canonicalize()?
    {
        return Err("Session belongs to another project".into());
    }
    let name = a.service.as_deref();
    if let Some(name) = name
        && !current.services.contains_key(name)
    {
        return Err(format!("Unknown service: {name}").into());
    }
    match action {
        "status" => {
            let mut previous = String::new();
            loop {
                if let Some(name) = name {
                    current.services.retain(|key, _| key == name);
                }
                let text = serde_json::to_string(&current)?;
                if text != previous {
                    display(&current, json)?;
                    previous = text;
                }
                if !a.watch || !current.running || crate::output::failed() {
                    break;
                }
                thread::sleep(Duration::from_millis(300));
                let next = Snapshot::read(&dir)?;
                if next.run != current.run {
                    break;
                }
                current = next;
            }
        }
        "logs" => {
            let mut cursor = Cursor::default();
            let mut tail = Some(a.tail.unwrap_or(100));
            loop {
                for record in cursor.read(&dir, &current.run, name, tail.take())? {
                    if json {
                        outln!("{}", serde_json::to_string(&record)?);
                    } else {
                        outln!(
                            "{} [{}] [{}] {}",
                            record.time,
                            record.service,
                            record.stream,
                            record.message
                        );
                    }
                }
                if !a.follow || !current.running || crate::output::failed() {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
                let next = Snapshot::read(&dir)?;
                if next.run != current.run {
                    break;
                }
                current = next;
            }
        }
        "restart" if name.is_none() => return Err("Use dev restart SERVICE".into()),
        "start" | "stop" | "restart" => {
            send(&dir, &current, action, name)?;
            if json {
                outln!(
                    "{}",
                    json!({"id":id,"action":action,"service":name,"success":true})
                );
            } else {
                outln!("[{id}] {action} {} OK", name.unwrap_or("session"));
            }
        }
        _ => return Err("Unknown session action".into()),
    }
    Ok(Dispatch::Done)
}

fn display(s: &Snapshot, json: bool) -> Result<()> {
    if json {
        outln!("{}", serde_json::to_string(s)?);
        return Ok(());
    }
    outln!(
        "{}  {}  pid={}  {}  {}",
        s.id,
        if !s.running {
            "stopped"
        } else if s.ready {
            "ready"
        } else {
            "running"
        },
        s.pid,
        s.root.display(),
        s.gateway.as_deref().unwrap_or("")
    );
    if let Some(env) = &s.environment {
        outln!("  environment={env}");
    }
    for (name, item) in &s.services {
        outln!(
            "  {name:<18} {:<8} {:<10} pid={} port={} restarts={} {}",
            item.kind,
            item.state,
            item.pid.map_or("-".into(), |n| n.to_string()),
            item.port.map_or("-".into(), |p| p.to_string()),
            item.restarts,
            item.last_error.as_deref().unwrap_or("")
        );
        if let Some(remote) = &item.remote {
            outln!(
                "    ssh={} remotePid={} forward={}",
                remote["host"],
                item.remote_pid.map_or("-".into(), |p| p.to_string()),
                remote["forward"]
            );
            if let Some(sync) = &item.sync {
                outln!(
                    "    synced {} files, {} changed, {} removed, {} bytes",
                    sync["files"],
                    sync["changed"],
                    sync["removed"],
                    sync["bytes"]
                );
            }
        }
    }
    if let Some(reason) = &s.error {
        outln!("  {reason}");
    }
    Ok(())
}

fn list(all: bool, json: bool) -> Result<()> {
    let mut rows = Vec::new();
    let base = store::base()?;
    if base.try_exists()? {
        for entry in fs::read_dir(base)? {
            let entry = entry?;
            let file = entry.file_name();
            let Some(id) = file.to_str().and_then(|s| s.strip_prefix("session-")) else {
                continue;
            };
            let dir = store::directory(id, false)?;
            if dir.join("state").try_exists()? {
                let s = Snapshot::read(&dir)?;
                if all || s.running {
                    rows.push(s);
                }
            }
        }
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    if json {
        outln!("{}", serde_json::to_string(&rows)?);
    } else {
        for s in rows {
            display(&s, false)?;
        }
    }
    Ok(())
}

fn send(dir: &Path, s: &Snapshot, action: &str, name: Option<&str>) -> Result<()> {
    let _client = store::lock(dir, "client")?.ok_or("Session command in progress")?;
    if !s.running || store::lock(dir, "owner")?.is_some() {
        return Err("Session is not running".into());
    }
    let serial = format!("{}-{}", std::process::id(), now());
    store::put(
        dir,
        "request",
        &Request {
            run: s.run.clone(),
            serial: serial.clone(),
            action: action.into(),
            service: name.map(str::to_owned),
        },
    )?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if let Ok(reply) = store::get::<Reply>(dir, "reply")
            && reply.serial == serial
        {
            if let Some(error) = reply.error {
                return Err(error.into());
            }
            if name.is_some() || store::lock(dir, "owner")?.is_some() {
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(40));
    }
    Err("Session did not acknowledge the request in time".into())
}

fn start(id: &str, launch: &[String], json: bool) -> Result<()> {
    let dir = store::directory(id, true)?;
    let _starter = store::lock(&dir, "launch")?.ok_or("Session launch already in progress")?;
    if store::lock(&dir, "owner")?.is_none() {
        return Err(format!("Session {id} already running").into());
    }
    let run = format!("{}-{}", std::process::id(), now());
    let mut errors = tempfile::tempfile()?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["dev", "__host", id, &run])
        .args(&launch[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(errors.try_clone()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        cmd.creation_flags(0x00000008 | 0x00000200);
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            errors.rewind()?;
            let mut text = String::new();
            errors.take(8192).read_to_string(&mut text)?;
            return Err(format!("Session launch failed ({status}) {}", text.trim()).into());
        }
        if let Ok(s) = store::get::<Snapshot>(&dir, "state")
            && s.run == run
            && s.running
        {
            if s.started && (!s.wait || (s.initial_ready && s.ready)) {
                return display(&s, json);
            }
            if s.wait
                && let Some((name, item)) = s
                    .services
                    .iter()
                    .find(|(_, v)| matches!(v.state.as_str(), "failed" | "error"))
            {
                let reason = item.last_error.as_deref().unwrap_or("Startup failed");
                send(&dir, &s, "stop", None)?;
                child.wait()?;
                return Err(format!("{name}: {reason}").into());
            }
        }
        if start.elapsed() > Duration::from_secs(120) {
            return Err(format!("Startup still pending. Inspect dev status --session {id}").into());
        }
        thread::sleep(Duration::from_millis(40));
    }
}
