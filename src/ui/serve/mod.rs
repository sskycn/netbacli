//! Read-only release server. Editing and watching stay in dev.
pub(crate) mod deploy;
mod release;
mod ssr;

use netbaui_compiler::media::{index_path, mime, negotiate, request_path};
use netbaui_compiler::{BuildRequest, Project, ProjectOptions};
use release::{Asset, Site};
use std::{
    io::{self, Seek},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Method, Request, Response, ResponseBox, Server};

const STATIC_WORKERS: usize = 4;
const SSR_WORKERS: usize = 8;

pub const HELP: &str = "netba ui serve [options]
Serve an existing release created by netba ui build --manifest.

  --config FILE   Read project settings (default netbaui.config.json if present)
  --out-dir DIR   Published directory relative to the project (default dist)
  --base /path/   Mount prefix (default / for static sites, build prefix for SSR)
  --host HOST     Listen on this interface (default 127.0.0.1)
  --port PORT     Listen on this port (default 4177)
  --ssr FILE      Render routes from a private JSON file outside the published directory
  --check         Verify files and settings without listening or fetching data
  --json          Print a structured verification report with --check

With .nbhtml templates, an explicit build base and the configured origin variable set:
  netba ui serve --ssr netbaui.ssr.json --check
  netba ui serve --ssr netbaui.ssr.json --port 8080";

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).unwrap()
}

fn error(status: u16) -> ResponseBox {
    let mut response = Response::from_string(format!(
        "<!doctype html><html lang=en><title>Error {status}</title><h1>Error {status}</h1>"
    ))
    .with_status_code(status)
    .with_header(header("Content-Type", "text/html; charset=utf-8"))
    .with_header(header("Cache-Control", "no-store"));
    if status == 405 {
        response.add_header(header("Allow", "GET, HEAD"));
    }
    if status == 406 {
        response.add_header(header("Vary", "Accept-Encoding"));
    }
    response.boxed()
}

fn page_error(site: &Site, req: &Request, status: u16) -> ResponseBox {
    let path = format!("errors/{status}.html");
    if let Some(asset) = site.files.get(&path) {
        return static_response(req, &path, asset, status);
    }
    error(status)
}

fn static_response(req: &Request, name: &str, asset: &Asset, status: u16) -> ResponseBox {
    let Some(encoding) = negotiate(req, asset.br.is_some(), asset.gzip.is_some()) else {
        return error(406);
    };
    let selected = match encoding {
        "br" => asset.br.as_ref().unwrap(),
        "gzip" => asset.gzip.as_ref().unwrap(),
        _ => &asset.original,
    };
    let cached = status == 200
        && req
            .headers()
            .iter()
            .filter(|h| h.field.equiv("If-None-Match"))
            .flat_map(|h| h.value.as_str().split(','))
            .map(str::trim)
            .any(|s| s == "*" || s.strip_prefix("W/").unwrap_or(s) == selected.etag);
    // Keep small responses in memory and spill large ones to an anonymous
    // temporary file. HEAD and 304 still verify the bytes but need no body.
    let mut body = tempfile::spooled_tempfile(1024 * 1024);
    let verified = if cached || req.method() == &Method::Head {
        selected.copy_verified(&mut io::sink(), None)
    } else {
        selected
            .copy_verified(&mut body, None)
            .and_then(|_| body.rewind())
    };
    if verified.is_err() {
        return error(500);
    }
    let code = if cached { 304 } else { status };
    let mut response = Response::new(code.into(), vec![], body, Some(selected.bytes), None)
        .with_chunked_threshold(usize::MAX)
        .with_header(header("Content-Type", mime(Path::new(name))))
        .with_header(header(
            "Cache-Control",
            if status == 200 {
                "no-cache"
            } else {
                "no-store"
            },
        ))
        .with_header(header("ETag", &selected.etag));
    if asset.br.is_some() || asset.gzip.is_some() {
        response.add_header(header("Vary", "Accept-Encoding"));
    }
    if encoding != "identity" {
        response.add_header(header("Content-Encoding", encoding));
    }
    response.boxed()
}

struct Job {
    request: Request,
    index: usize,
    name: String,
}

fn dispatch(request: Request, site: &Site, jobs: &mpsc::SyncSender<Job>) {
    if !matches!(request.method(), Method::Get | Method::Head) {
        let _ = request.respond(error(405));
        return;
    }
    let raw = request.url().split('?').next().unwrap_or_default();
    let Some(decoded) = request_path(raw) else {
        let _ = request.respond(error(400));
        return;
    };
    let Some(name) = decoded.strip_prefix(&site.base) else {
        let _ = request.respond(error(404));
        return;
    };
    if let Some(index) = site.renderer.as_ref().and_then(|r| r.find(name)) {
        if negotiate(&request, false, false).is_none() {
            let _ = request.respond(error(406));
            return;
        }
        let job = Job {
            request,
            index,
            name: name.to_owned(),
        };
        if let Err(mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job)) =
            jobs.try_send(job)
        {
            let response = page_error(site, &job.request, 503);
            let _ = job.request.respond(response);
        }
        return;
    }
    let file = index_path(name);
    let response = match site.files.get(file.as_ref()) {
        Some(asset) => static_response(&request, &file, asset, 200),
        None => page_error(site, &request, 404),
    };
    let _ = request.respond(response);
}

fn render(site: &Site, job: Job) {
    let renderer = site.renderer.as_ref().unwrap();
    let now = Instant::now();
    let query = job.request.url().split_once('?').map_or("", |(_, s)| s);
    let response = match renderer.render(job.index, &job.name, query) {
        Ok(body) => Response::from_data(body)
            .with_chunked_threshold(usize::MAX)
            .with_header(header("Content-Type", "text/html; charset=utf-8"))
            .with_header(header("Cache-Control", "private, no-store"))
            .boxed(),
        Err(status) => page_error(site, &job.request, status),
    };
    eprintln!(
        "SSR {} {} {}ms",
        renderer.pattern(job.index),
        response.status_code().0,
        now.elapsed().as_millis()
    );
    let _ = job.request.respond(response);
}

// The early existence check is only a fast path. Another publisher may
// create the destination during the build, even an empty directory.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn install_release(site: &Path, target: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, site, CWD, target, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(windows)]
fn install_release(site: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        units.push(0);
        Ok(units)
    };
    let (from, to) = (wide(site)?, wide(target)?);
    // SAFETY: Both paths are NUL-terminated and live through the call.
    // Zero flags disallow both replacement and cross-volume copying.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn install_release(site: &Path, target: &Path) -> io::Result<()> {
    std::fs::rename(site, target)
}

/// Build beside the requested destination. Only expose the verified tree,
/// leaving compiler ownership data and the private routes outside it.
pub fn publish(
    mut options: ProjectOptions,
    directory: &str,
    routes: Option<PathBuf>,
    json: bool,
) -> Result<(), String> {
    options.overrides.insert("manifest".into(), true.into());
    options.overrides.insert("outDir".into(), directory.into());
    let target = Project::production(options.clone())
        .map_err(|e| e.to_string())?
        .config()
        .out_dir
        .to_owned();
    if target.try_exists().map_err(|e| e.to_string())? {
        return Err(format!("NB5001 Refusing to replace {}", target.display()));
    }
    let stage = tempfile::Builder::new()
        .prefix(".netbaui-release-")
        .tempdir_in(target.parent().unwrap())
        .map_err(|e| format!("NB5001 Cannot stage in the release parent directory: {e}"))?;
    let site = stage.path().join("site");
    options.overrides.insert(
        "outDir".into(),
        site.to_str().ok_or("Expected a UTF-8 output path")?.into(),
    );
    let report = Project::production(options.clone())
        .and_then(|project| project.build_once(BuildRequest::Full))
        .map_err(|e| e.to_string())?;
    if !json {
        super::report(&report);
    }
    let verified = Site::load(options, routes, true, None)?;
    drop(verified);
    install_release(&site, &target).map_err(|e| format!("NB5001 Cannot install release: {e}"))?;
    if json {
        outln!("{}", serde_json::to_string(&report).unwrap());
    } else {
        outln!("Verified release at {}", target.display());
    }
    Ok(())
}

pub fn run(
    options: ProjectOptions,
    routes: Option<PathBuf>,
    check: bool,
    json: bool,
) -> Result<(), String> {
    let site = Arc::new(Site::load(options, routes, check, None)?);
    if check {
        if json {
            outln!(
                "{}",
                serde_json::json!({"verified":true,"base":site.base,"files":site.files.len()})
            );
        } else {
            outln!("Verified release at {}", site.base);
        }
        return Ok(());
    }
    let server = Arc::new(
        Server::http((site.host.as_str(), site.port))
            .map_err(|e| format!("Cannot listen on {}:{}: {e}", site.host, site.port))?,
    );
    let (tx, rx) = mpsc::channel();
    let stop = tx.clone();
    ctrlc::set_handler(move || {
        let _ = stop.send(Ok(()));
    })
    .map_err(|e| e.to_string())?;
    let running = Arc::new(AtomicBool::new(true));
    let (jobs, queue) = mpsc::sync_channel::<Job>(SSR_WORKERS);
    let mut workers = Vec::new();
    if site.renderer.is_some() {
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..SSR_WORKERS {
            let queue = queue.clone();
            let site = site.clone();
            workers.push(
                thread::Builder::new()
                    .spawn(move || {
                        loop {
                            // Release the receiver before doing any blocking I/O.
                            let next = queue.lock().unwrap().recv();
                            let Ok(job) = next else { break };
                            render(&site, job);
                        }
                    })
                    .map_err(|e| e.to_string())?,
            );
        }
    }
    for _ in 0..STATIC_WORKERS {
        let (server, site, running, jobs, tx) = (
            server.clone(),
            site.clone(),
            running.clone(),
            jobs.clone(),
            tx.clone(),
        );
        workers.push(
            thread::Builder::new()
                .spawn(move || {
                    while running.load(Ordering::Acquire) {
                        match server.recv() {
                            Ok(request) => dispatch(request, &site, &jobs),
                            Err(e) => {
                                let _ = tx.send(Err(e.to_string()));
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| e.to_string())?,
        );
    }
    drop(jobs);
    outln!("http://{}{}", server.server_addr(), site.base);
    let result = rx.recv().map_err(|e| e.to_string())?;
    running.store(false, Ordering::Release);
    for _ in 0..STATIC_WORKERS {
        server.unblock();
    }
    drop(server);
    let deadline = Instant::now() + Duration::from_secs(4);
    while workers.iter().any(|w| !w.is_finished()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::install_release;
    use std::fs;

    #[test]
    fn release_commit_never_replaces_a_late_destination() {
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("site");
        let target = root.path().join("发布");
        fs::create_dir(&site).unwrap();
        fs::write(site.join("index.html"), "new").unwrap();
        fs::create_dir(&target).unwrap();
        assert!(install_release(&site, &target).is_err());
        assert!(target.read_dir().unwrap().next().is_none());
        fs::remove_dir(&target).unwrap();
        fs::write(&target, "existing").unwrap();
        assert!(install_release(&site, &target).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "existing");
        fs::remove_file(&target).unwrap();
        install_release(&site, &target).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("index.html")).unwrap(),
            "new"
        );
    }
}
