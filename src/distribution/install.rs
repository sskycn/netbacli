//! Immutable, side-by-side versions with a single atomic registry switch.
use super::Args;
use crate::manager;
use netba_manager::{Product, Registry};
use netba_release::{
    Artifact, Result,
    bundle::{Index, Inventory, VerifiedArchive, digest, regular, safe_path},
    component, host, install_release,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
struct Receipt {
    product: Product,
    tree: String,
    archive: String,
}

fn fingerprint(inventory: &Inventory, product: &Product, archive: &str) -> Result<String> {
    Ok(digest(&serde_json::to_vec(&(
        inventory.id(),
        product,
        archive,
    ))?))
}

struct Versions {
    registry: Registry,
    base: PathBuf,
    name: String,
}

impl Versions {
    fn new(name: &str) -> Result<Self> {
        netba_manager::validate(name)?;
        let registry = manager::registry()?;
        let base = registry.0.parent().unwrap().join("releases").join(name);
        if base.is_symlink() || base.parent().unwrap().is_symlink() {
            return Err("Refusing symlink in installed releases".into());
        }
        Ok(Self {
            registry,
            base,
            name: name.into(),
        })
    }

    fn current(&self, update: bool) -> Result<Option<Product>> {
        match self.registry.get(&self.name) {
            Err(e) if !update && e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
            Ok(_) if !update => Err("Already installed. Use netba update".into()),
            Ok(item) => {
                component(&item.version)?;
                if item.cwd.as_ref() != Some(&self.base.join(&item.version).join("app")) {
                    return Err(
                        "Use a product descriptor to update an unmanaged registration".into(),
                    );
                }
                Ok(Some(item))
            }
        }
    }

    fn read(&self, version: &str) -> Result<Receipt> {
        component(version)?;
        let dir = self.base.join(version);
        if !dir.symlink_metadata()?.is_dir() {
            return Err("Invalid stored release".into());
        }
        let receipt: Receipt = serde_json::from_reader(regular(&dir, "receipt.json")?)?;
        receipt.product.validate()?;
        let tree = Inventory::read(&dir.join("app"))?;
        if receipt.product.name != self.name
            || receipt.product.version != version
            || receipt.product.cwd.as_ref() != Some(&dir.join("app"))
            || receipt.tree != fingerprint(&tree, &receipt.product, &receipt.archive)?
            || !receipt.product.executable.is_file()
        {
            return Err("Installed release differs from its receipt".into());
        }
        Ok(receipt)
    }

    fn result(
        &self,
        action: &str,
        product: &Product,
        previous: Option<&Product>,
        check: bool,
    ) -> Value {
        json!({"action":action,"product":product,"previous":previous.map(|p|&p.version),"activated":!check})
    }
}

pub fn rollback(name: &str, version: &str, check: bool) -> Result<Value> {
    let versions = Versions::new(name)?;
    let previous = versions.current(true)?;
    let receipt = versions.read(version)?;
    if !check {
        versions
            .registry
            .activate(receipt.product.clone(), previous.as_ref())?;
    }
    Ok(versions.result("rollback", &receipt.product, previous.as_ref(), check))
}

pub fn validate_options(args: &Args, target: &str) -> Result<()> {
    let machine = host();
    if target != machine
        && !(machine.starts_with("linux-") && target == format!("{machine}-musl"))
        && !(matches!(machine.as_str(), "windows-amd64" | "windows-386")
            && target == format!("{machine}-gnu"))
    {
        return Err(format!("Cannot install {target} on {machine}").into());
    }
    if let Some(name) = args.get("--name") {
        netba_manager::validate(name)?;
    }
    if let Some(bin) = args.get("--bin") {
        safe_path(bin)?;
    }
    if let Some(node) = args.get("--node") {
        let path = Path::new(node);
        if args.has("--bin") || !path.is_absolute() || !path.is_file() {
            return Err("Use an absolute --node executable without --bin".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if path.metadata()?.permissions().mode() & 0o111 == 0 {
                return Err("Node runtime is not executable".into());
            }
        }
    }
    Ok(())
}

pub fn install(
    action: &str,
    args: &Args,
    index: &Index,
    item: &Artifact,
    load: impl FnOnce() -> Result<VerifiedArchive>,
) -> Result<Value> {
    let name = args
        .get("--name")
        .or(item.project.as_deref())
        .unwrap_or(&index.release.name);
    let versions = Versions::new(name)?;
    let previous = versions.current(action == "update")?;
    let version = &index.release.version;
    let dest = versions.base.join(version);
    let cwd = dest.join("app");
    let check = args.check();
    let tmp = if check {
        tempfile::tempdir()?
    } else {
        fs::create_dir_all(&versions.base)?;
        tempfile::tempdir_in(&versions.base)?
    };
    let stage = tmp.path().join("new");
    fs::create_dir(&stage)?;
    let app = stage.join("app");
    let inventory = load()?.extract(&app)?;
    let (executable, arguments) = if let Some(node) = args.get("--node") {
        let package: Value = serde_json::from_reader(regular(&app, "package.json")?)?;
        let main = package["main"]
            .as_str()
            .ok_or("Missing Node main")?
            .trim_start_matches("./");
        safe_path(main)?;
        if !app.join(main).is_file() {
            return Err("Missing Node entry".into());
        }
        (PathBuf::from(node), vec![format!("./{main}")])
    } else {
        let mut bins = inventory.executables.lines();
        let entry = match args.get("--bin") {
            Some(path) if bins.any(|n| n == path) => path,
            Some(_) => return Err("Missing executable for --bin".into()),
            None if app.join("package.json").is_file() => {
                return Err("Specify --node for a Node service or --bin for an executable".into());
            }
            None => match (bins.next(), bins.next()) {
                (Some(path), None) => path,
                _ => {
                    return Err(
                        "Select a single executable with --bin or use --node /path/to/node".into(),
                    );
                }
            },
        };
        (cwd.join(entry), vec![])
    };
    let product = Product {
        schema: 1,
        name: name.into(),
        version: version.clone(),
        executable,
        cwd: Some(cwd),
        actions: BTreeMap::from([("start".into(), arguments)]),
    };
    product.validate()?;
    let tree = fingerprint(&inventory, &product, &item.sha256)?;
    let result = versions.result(action, &product, previous.as_ref(), check);
    let existing = dest.try_exists()?;
    if existing {
        let old = versions.read(version)?;
        if old.product != product || old.archive != item.sha256 || old.tree != tree {
            return Err("Version already exists with different contents".into());
        }
    }
    if check {
        return Ok(result);
    }
    if !existing {
        let receipt = Receipt {
            product: product.clone(),
            tree,
            archive: item.sha256.clone(),
        };
        fs::write(stage.join("receipt.json"), serde_json::to_vec(&receipt)?)?;
        install_release(&stage, &dest)?;
    }
    versions.registry.activate(product, previous.as_ref())?;
    Ok(result)
}
