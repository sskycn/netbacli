use super::*;

pub(super) fn prepare(
    root: &Path,
    cfg: &Config,
    test: bool,
    profile: Profile,
) -> Result<(Metadata, Build)> {
    let module = fs::read_to_string(root.join("go.mod"))?;
    let path = module
        .lines()
        .find_map(|line| {
            let mut words = line.split_whitespace();
            (words.next() == Some("module"))
                .then(|| words.next())
                .flatten()
        })
        .ok_or("Expected module in go.mod")?
        .trim_matches('"');
    let defaults = Default::default();
    let settings = cfg.go.as_ref().unwrap_or(&defaults);
    let main = if let Some(main) = &settings.main {
        if main != "." {
            crate::files::relative(Path::new(main))?;
        }
        if main == "." || main.starts_with("./") {
            main.clone()
        } else {
            format!("./{main}")
        }
    } else if !root.join("main.go").is_file() && root.join("cmd").is_dir() {
        let mut entries = vec![];
        for entry in fs::read_dir(root.join("cmd"))? {
            let entry = entry?;
            if entry.path().join("main.go").is_file() {
                entries.push(format!(
                    "./cmd/{}",
                    entry
                        .file_name()
                        .into_string()
                        .map_err(|_| "Invalid Go entry name")?
                ));
            }
        }
        match entries.as_slice() {
            [] => ".".into(),
            [entry] => entry.clone(),
            _ => {
                return Err(
                    "Multiple Go commands. Set go.main in the project configuration".into(),
                );
            }
        }
    } else {
        ".".into()
    };
    let name = if main == "." {
        path.rsplit('/').next().map(String::from)
    } else {
        Path::new(&main)
            .file_name()
            .and_then(|s| s.to_str())
            .map(String::from)
    };
    let mut steps = vec![];
    let mut build = Step::new("go", &["build", "-o", "<stage>/binary"]);
    if !settings.tags.is_empty() {
        for tag in &settings.tags {
            crate::component(tag)?;
        }
        build
            .args
            .push(format!("-tags={}", settings.tags.join(",")));
    }
    if test {
        let mut tests = Step::new("go", &["test"]);
        if !settings.tags.is_empty() {
            tests
                .args
                .push(format!("-tags={}", settings.tags.join(",")));
        }
        tests.args.push("./...".into());
        steps.push(tests);
    }
    if profile == Profile::Debug {
        build.args.push("-gcflags=all=-N -l".into());
    }
    if settings.trimpath.unwrap_or(profile == Profile::Release) {
        build.args.push("-trimpath".into());
    }
    let flags = match &settings.ldflags {
        Some(flags) => flags.join(" "),
        None if profile == Profile::Release => "-s -w".into(),
        None => String::new(),
    };
    if !flags.is_empty() {
        build.args.push(format!("-ldflags={flags}"));
    }
    build.args.push(main);
    steps.push(build);
    for step in &mut steps {
        step.env
            .insert("GOOS".into(), crate::target::host_os().into());
        step.env
            .insert("GOARCH".into(), crate::target::host_arch().into());
        if let Some(cgo) = settings.cgo {
            step.env
                .insert("CGO_ENABLED".into(), u8::from(cgo).to_string());
        }
    }
    Ok((
        Metadata {
            name,
            version: None,
        },
        Build {
            steps,
            payload: Payload::Go,
        },
    ))
}
