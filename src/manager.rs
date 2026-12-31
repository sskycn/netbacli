//! Product processes own the semantics of their advertised actions.
use netba_manager::{ACTIONS, Registry};
use serde_json::{Value, json};
use std::{
    env, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

pub fn registry() -> io::Result<Registry> {
    let home = env::var_os("NETBA_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .map(|p| PathBuf::from(p).join(".netba"))
        })
        .filter(|p| p.is_absolute())
        .ok_or_else(|| io::Error::other("Set NETBA_HOME to an absolute directory"))?;
    Ok(Registry(home.join("products")))
}

pub fn registered_command(name: &str) -> bool {
    matches!(name, "list" | "install" | "update" | "uninstall" | "info") || ACTIONS.contains(&name)
}

pub fn launch(mut command: Command) -> io::Result<ExitCode> {
    if env::var_os("NETBA_PRODUCT_PARENT").is_some()
        && command.get_program() == env::current_exe()?.as_os_str()
    {
        return Err(io::Error::other("Recursive product invocation"));
    }
    command.env("NETBA_PRODUCT_PARENT", "netba");
    if crate::quiet() {
        command.stdout(Stdio::null());
    }
    // Replace this process so the editor receives interrupts and termination.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec())
    }
    #[cfg(not(unix))]
    {
        let status = command.status()?;
        Ok(ExitCode::from(
            status.code().and_then(|c| c.try_into().ok()).unwrap_or(1),
        ))
    }
}

pub fn run(args: &[String]) -> io::Result<ExitCode> {
    let registry = registry()?;
    let action = &args[0];
    let json = args
        .iter()
        .skip(1)
        .take_while(|s| *s != "--")
        .any(|s| s == "--json");
    let mut words = vec![];
    let mut extra = &args[args.len()..];
    let mut seen = false;
    for (i, arg) in args.iter().enumerate().skip(1) {
        match arg.as_str() {
            "--json" if !seen => seen = true,
            "--" => {
                extra = &args[i + 1..];
                break;
            }
            v if v.starts_with('-') => return Err(io::Error::other(format!("Invalid option {v}"))),
            _ => words.push(arg.as_str()),
        }
    }
    if !extra.is_empty() && !ACTIONS.contains(&action.as_str()) {
        return Err(io::Error::other(
            "Only service actions accept forwarded arguments",
        ));
    }
    let products = match (action.as_str(), words.as_slice()) {
        ("list", []) => registry.list()?,
        ("install" | "update", [file]) => {
            vec![registry.register(Path::new(file), action == "update")?]
        }
        ("info", [name]) => vec![registry.get(name)?],
        ("uninstall", [name]) => vec![registry.unregister(name)?],
        (verb, [name]) if ACTIONS.contains(&verb) => {
            let mut command = registry.get(name)?.command(verb)?;
            command.args(extra);
            if json {
                command.arg("--json");
            }
            return launch(command);
        }
        _ => {
            return Err(io::Error::other(format!(
                "Invalid arguments for {action}. See netba help"
            )));
        }
    };
    if json {
        let result: Value = if action == "list" {
            json!({"products":products})
        } else {
            json!({"action":action,"product":products[0]})
        };
        outln!("{result}");
    } else {
        for product in products {
            outln!(
                "{} {} {}",
                product.name,
                product.version,
                product.executable.display()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
