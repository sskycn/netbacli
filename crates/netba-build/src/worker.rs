//! Single-job SSH protocol. Each request describes a plan, never a shell command.
//! Synchronized sources and dependencies live only in private temporary trees.
use crate::{
    CacheMode, Files, Kind, Options, Plan, Profile, Result, Task,
    cache::{self, Upstream, wire},
    files,
    remote::ssh,
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::{self, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
};

const HEADER: usize = 1024 * 1024;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    workspace: bool,
    release: bool,
    cross_go: bool,
    member: String,
    kind: Kind,
    config: Option<PathBuf>,
    profile: Profile,
    target: String,
    namespace: Option<String>,
    version: String,
    key: String,
    sync: bool,
    install: bool,
    parents: Upstream,
}

pub(crate) fn invoke(worker: &str, mode: &str, mut input: &File, timeout: u64) -> Result<File> {
    let (host, root) = ssh::destination(worker)?;
    let bin = env::var("NETBA_WORKER_BIN").unwrap_or_else(|_| "netba".into());
    if bin != "netba" && !ssh::absolute(&bin) {
        return Err("Expected absolute NETBA_WORKER_BIN path".into());
    }
    input.rewind()?;
    let mut data = tempfile::tempfile()?;
    if !ssh::run(
        host,
        &format!("cd {root} && exec {bin} build {mode}"),
        Some(input.try_clone()?),
        &mut data,
        timeout,
    )? {
        return Err("Worker directory unavailable".into());
    }
    Ok(data)
}

// Use exactly the fingerprint walk, including explicit inputs outside the member.
// Validate every path before opening an SSH session for the transfer.
fn source_files(plan: &Plan, task: &Task) -> Result<std::collections::BTreeMap<String, PathBuf>> {
    let root = plan.root();
    let mut files = std::collections::BTreeMap::new();
    cache::visit_inputs(plan, task, |name, path| {
        files::relative(path.strip_prefix(root)?)?;
        files.insert(name.to_owned(), path.to_owned());
        Ok(())
    })?;
    let mut extra = vec![];
    if let Some(path) = &plan.config {
        extra.push(path.clone());
    } else if task.root != root {
        extra.push(crate::config::Config::default_file(root, plan.release)?.into());
    }
    if matches!(task.kind, Kind::Rust | Kind::Go) {
        let name = if task.kind == Kind::Rust {
            "Cargo.lock"
        } else {
            "go.sum"
        };
        for dir in [root, &task.root] {
            let path = dir.join(name);
            if path.try_exists()? {
                extra.push(path.strip_prefix(root)?.into());
            }
        }
    }
    for path in extra {
        let full = files::checked(root, &path)?;
        let name = path
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => s.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        files.insert(name, full);
    }
    Ok(files)
}

pub(crate) fn request(plan: &Plan, task: &Task, key: &str, upstream: &Upstream) -> Result<File> {
    let job = Job {
        workspace: plan.kind() == Kind::Workspace,
        release: plan.release,
        cross_go: task.kind == Kind::Go && task.target != crate::host(),
        member: task.name.clone(),
        kind: task.kind,
        config: plan.config.clone(),
        profile: plan.profile,
        target: task.target.clone(),
        namespace: plan.distribution.namespace.clone(),
        version: plan.version.clone(),
        key: key.into(),
        sync: plan.distribution.sync_source,
        install: plan.distribution.sync_source
            && plan.install
            && matches!(task.kind, Kind::Js | Kind::Ts),
        parents: task
            .depends_on
            .iter()
            .map(|n| (n.clone(), upstream[n].clone()))
            .collect(),
    };
    let mut input = tempfile::tempfile()?;
    {
        let mut out = BufWriter::new(&mut input);
        wire::field(&mut out, &serde_json::to_vec(&job)?, HEADER)?;
        if job.sync {
            let files = source_files(plan, task)?;
            let offset = out.stream_position()?;
            wire::write_files(
                &mut out,
                files.iter().map(|(n, p)| (n.as_str(), p.clone())),
                offset,
            )?;
        }
        for parents in job.parents.values() {
            for parent in parents {
                let offset = out.stream_position()?;
                parent.send(&mut out, offset)?;
            }
        }
        out.flush()?;
    }
    Ok(input)
}

pub fn serve_worker(ui: impl FnOnce(&Path, &Path, Profile) -> Result<()>) -> Result<()> {
    let mut input = io::stdin().lock().take(wire::MAX_BYTES + 1);
    let job: Job = serde_json::from_slice(&wire::bytes(&mut input, HEADER)?)?;
    crate::component(&job.member)?;
    let stage = tempfile::Builder::new()
        .prefix(".netba-build-")
        .tempdir_in(Path::new(".").canonicalize()?)?;
    let project = if job.sync {
        let dir = stage.path().join("source").join(&job.member);
        wire::read_files(&mut input, &dir, false)?;
        dir
    } else {
        PathBuf::from(".")
    };
    if let Some(path) = &job.config {
        files::checked(&project, path)?;
    }
    let mut opts = Options {
        project: Some(project),
        cache: Some(CacheMode::Rebuild),
        config: job.config,
        profile: Some(job.profile),
        version: Some(job.version),
        jobs: Some(1),
        install: job.sync && job.install,
        ..Default::default()
    };
    opts.distribution.namespace = job.namespace;
    if job.workspace {
        opts.only.push(job.member.clone());
        if matches!(job.kind, Kind::Rust | Kind::Go) {
            opts.project_targets
                .insert(job.member.clone(), vec![job.target.clone()]);
        }
    } else {
        opts.kind = Some(job.kind);
        opts.targets.push(job.target.clone());
    }
    let plan = crate::plan::create(
        opts,
        job.release,
        Some(crate::plan::WorkerContext {
            cross_go: job.cross_go,
        }),
    )?;
    let [task] = plan.tasks() else {
        return Err("Expected a single worker task".into());
    };
    if task.name != job.member
        || task.kind != job.kind
        || task.target != job.target
        || task.depends_on.len() != job.parents.len()
        || task
            .depends_on
            .iter()
            .any(|n| job.parents.get(n).is_none_or(Vec::is_empty))
    {
        return Err("Worker plan mismatch".into());
    }
    let deps = stage.path().join("deps");
    for (name, parents) in &job.parents {
        for parent in parents {
            parent.receive(&mut input, &deps.join(name))?;
        }
    }
    if input.read(&mut [0])? != 0 || input.limit() == 0 {
        return Err("Oversized or trailing worker input".into());
    }
    let dir = (!job.parents.is_empty()).then_some(deps.as_path());
    let locks = plan.lock()?;
    if task.build.needs_preparation() {
        task.build.prepare_project(&task.root, dir)?;
    }
    let check = || -> Result<()> {
        let inputs = cache::sources(&plan, task, &job.parents)?;
        if cache::key(&plan, task, &inputs)? != job.key {
            return Err("Worker fingerprint mismatch. Check source, target, lockfiles and build environment".into());
        }
        Ok(())
    };
    check()?;
    let work = stage.path().join("work");
    fs::create_dir(&work)?;
    let built = if task.kind == Kind::Netbaui {
        ui(&task.root, &work.join("site"), plan.profile)?;
        vec![]
    } else {
        task.build
            .run(&task.root, &work, &task.name, &task.target, dir)?
    };
    let files = Files::collect(task, plan.root(), &work, &built)?;
    let cache = cache::Cache::open(&plan)?.ok_or("Missing worker staging cache")?;
    let (entry, _) = cache.stage(&files, &job.key)?;
    check()?;
    locks.verify()?;
    entry.encode(io::stdout().lock())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_go_worker_preserves_cross_build_default_and_explicit_cgo() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("go.mod"), "module example.org/task").unwrap();
        for (config, cgo) in [("{}", "0"), (r#"{"go":{"cgo":true}}"#, "1")] {
            std::fs::write(root.path().join("netba.json"), config).unwrap();
            let opts = Options {
                project: Some(root.path().into()),
                ..Default::default()
            };
            let plan = crate::plan::create(
                opts,
                false,
                Some(crate::plan::WorkerContext { cross_go: true }),
            )
            .unwrap();
            assert_eq!(plan.tasks()[0].build.steps[0].env["CGO_ENABLED"], cgo);
        }
    }
}
