//! One job per non-interactive SSH session, in an operator-provisioned checkout.
//! Requests select a plan, never a command line or an arbitrary file to read.
use crate::{
    CacheMode, Files, Kind, Options, Plan, Profile, Result, Task, cache, files, remote::ssh,
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
};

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
}

pub(crate) fn request(plan: &Plan, task: &Task, worker: &str, key: &str) -> Result<File> {
    let (host, root) = ssh::destination(worker)?;
    let bin = env::var("NETBA_WORKER_BIN").unwrap_or_else(|_| "netba".into());
    if bin != "netba" && !ssh::absolute(&bin) {
        return Err("Expected absolute NETBA_WORKER_BIN path".into());
    }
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
    };
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(&mut input, &job)?;
    input.rewind()?;
    let mut data = tempfile::tempfile()?;
    if !ssh::run(
        host,
        &format!("cd {root} && exec {bin} build --worker-stdio"),
        Some(input),
        &mut data,
        1800,
    )? {
        return Err("Worker checkout unavailable".into());
    }
    Ok(data)
}

pub fn serve_worker(ui: impl FnOnce(&Path, &Path, Profile) -> Result<()>) -> Result<()> {
    let mut bytes = Vec::new();
    io::stdin().lock().take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err("Worker request too large".into());
    }
    let job: Job = serde_json::from_slice(&bytes)?;
    if let Some(path) = &job.config {
        files::checked(Path::new("."), path)?;
    }
    let mut opts = Options {
        cache: Some(CacheMode::Rebuild),
        config: job.config,
        profile: Some(job.profile),
        version: Some(job.version),
        jobs: Some(1),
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
    let plan = crate::plan::create(opts, job.release, job.cross_go)?;
    let [task] = plan.tasks() else {
        return Err("Expected one independent worker task".into());
    };
    if task.name != job.member
        || task.kind != job.kind
        || task.target != job.target
        || !task.depends_on.is_empty()
    {
        return Err("Worker plan mismatch".into());
    }
    let locks = plan.lock()?;
    let check = || -> Result<()> {
        let inputs = cache::sources(&plan, task, &cache::Upstream::new())?;
        if cache::key(&plan, task, &inputs)? != job.key {
            return Err("Worker fingerprint mismatch. Check source, target, lockfiles and build environment".into());
        }
        Ok(())
    };
    check()?;
    let work = tempfile::Builder::new()
        .prefix(".netba-build-")
        .tempdir_in(plan.root())?;
    let built = if task.kind == Kind::Netbaui {
        ui(&task.root, &work.path().join("site"), plan.profile)?;
        vec![]
    } else {
        task.build
            .run(&task.root, work.path(), &task.name, &task.target, None)?
    };
    let files = Files::collect(task, plan.root(), work.path(), &built)?;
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
            let plan = crate::plan::create(opts, false, true).unwrap();
            assert_eq!(plan.tasks()[0].build.steps[0].env["CGO_ENABLED"], cgo);
        }
    }
}
