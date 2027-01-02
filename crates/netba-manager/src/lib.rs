//! Local, explicit product registrations. Installing a descriptor never
//! downloads, executes, replaces or deletes the referenced product.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

pub const ACTIONS: &[&str] = &["start", "stop", "restart", "status", "logs"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Product {
    pub schema: u32,
    pub name: String,
    pub version: String,
    pub executable: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub actions: BTreeMap<String, Vec<String>>,
}

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

pub fn validate(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(invalid("Expected a lowercase product identifier"));
    }
    Ok(())
}

impl Product {
    pub fn read(path: &Path) -> io::Result<Self> {
        let item: Self = serde_json::from_slice(&fs::read(path)?).map_err(invalid)?;
        item.validate()?;
        Ok(item)
    }

    pub fn validate(&self) -> io::Result<()> {
        let item = self;
        validate(&item.name)?;
        if item.schema != 1
            || item.version.trim().is_empty()
            || item.version.chars().any(char::is_control)
            || !item.executable.is_absolute()
            || item.cwd.as_ref().is_some_and(|p| !p.is_absolute())
            || item.actions.keys().any(|k| !ACTIONS.contains(&k.as_str()))
        {
            return Err(invalid(
                "Expected product schema 1, version, absolute executable and supported actions",
            ));
        }
        Ok(())
    }

    pub fn command(&self, action: &str) -> io::Result<Command> {
        let args = self
            .actions
            .get(action)
            .ok_or_else(|| invalid(format!("{} does not implement {action}", self.name)))?;
        let mut command = Command::new(&self.executable);
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        command.args(args);
        Ok(command)
    }
}

pub struct Registry(pub PathBuf);

impl Registry {
    // Keep a stable lock file. Descriptors are replaced by rename and cannot
    // themselves serialize writers across an update or uninstall.
    fn lock_writes(&self) -> io::Result<fs::File> {
        fs::create_dir_all(&self.0)?;
        Ok(netba_lock::exclusive(&self.0.join(".lock"))?.file)
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        validate(name)?;
        Ok(self.0.join(format!("{name}.json")))
    }
    pub fn get(&self, name: &str) -> io::Result<Product> {
        self.read_snapshot(|| self.read_product(name))
    }
    fn read_product(&self, name: &str) -> io::Result<Product> {
        let path = self.path(name)?;
        if !fs::symlink_metadata(&path)?.is_file() {
            return Err(invalid("Expected a regular descriptor"));
        }
        let product = Product::read(&path)?;
        if product.name != name {
            return Err(invalid("Product identifier mismatch"));
        }
        Ok(product)
    }
    // A first writer can create the lock while a legacy directory is being
    // read. Retry that read under the new lock, including a transient error.
    fn read_snapshot<T>(&self, read: impl Fn() -> io::Result<T>) -> io::Result<T> {
        let path = self.0.join(".lock");
        let guard = netba_lock::shared(&path)?;
        let result = read();
        if guard.is_none()
            && let Some(_guard) = netba_lock::shared(&path)?
        {
            return read();
        }
        result
    }
    pub fn list(&self) -> io::Result<Vec<Product>> {
        self.read_snapshot(|| self.read_list())
    }
    fn read_list(&self) -> io::Result<Vec<Product>> {
        let entries = match fs::read_dir(&self.0) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            result => result?,
        };
        let mut products = vec![];
        for entry in entries {
            let path = entry?.path();
            if path.extension().is_some_and(|v| v == "json") {
                products.push(
                    self.read_product(
                        path.file_stem()
                            .and_then(|s| s.to_str())
                            .ok_or_else(|| invalid("Invalid product filename"))?,
                    )?,
                );
            }
        }
        products.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(products)
    }
    pub fn register(&self, file: &Path, update: bool) -> io::Result<Product> {
        // A pipe can wait for its producer indefinitely. Consume that stream
        // before locking, but always read ordinary descriptors under the lock.
        let stream = if fs::metadata(file).is_ok_and(|m| !m.is_file()) {
            Some(Product::read(file)?)
        } else {
            None
        };
        let _guard = self.lock_writes()?;
        let product = match stream {
            Some(product) => product,
            None if file.metadata()?.is_file() => Product::read(file)?,
            None => {
                return Err(invalid(
                    "Descriptor changed while waiting for registry lock",
                ));
            }
        };
        self.persist(product, update)
    }

    /// Commit a prepared installation only if another writer has not changed
    /// the registration during download, extraction or verification.
    pub fn activate(&self, product: Product, previous: Option<&Product>) -> io::Result<Product> {
        product.validate()?;
        let _guard = self.lock_writes()?;
        if let Some(expected) = previous
            && &self.read_product(&product.name)? != expected
        {
            return Err(invalid("Registration changed during activation"));
        }
        self.persist(product, previous.is_some())
    }

    fn persist(&self, product: Product, update: bool) -> io::Result<Product> {
        if !product.executable.is_file() {
            return Err(invalid("Product executable is missing"));
        }
        let path = self.path(&product.name)?;
        if update {
            self.read_product(&product.name)?;
        }
        let mut stage = tempfile::NamedTempFile::new_in(&self.0)?;
        serde_json::to_writer_pretty(&mut stage, &product)?;
        stage.as_file().sync_all()?;
        if update {
            stage.persist(path)
        } else {
            stage.persist_noclobber(path)
        }
        .map_err(|e| e.error)?;
        Ok(product)
    }
    pub fn unregister(&self, name: &str) -> io::Result<Product> {
        let path = self.path(name)?;
        let _guard = self.lock_writes()?;
        let product = self.read_product(name)?;
        fs::remove_file(path)?;
        Ok(product)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_activation_cannot_replace_a_newer_registration() {
        let home = tempfile::tempdir().unwrap();
        let registry = Registry(home.path().join("products"));
        let product = |v: &str| Product {
            schema: 1,
            name: "app".into(),
            version: v.into(),
            executable: std::env::current_exe().unwrap(),
            cwd: None,
            actions: BTreeMap::new(),
        };
        let old = registry.activate(product("1"), None).unwrap();
        registry.activate(product("2"), Some(&old)).unwrap();
        assert!(registry.activate(product("3"), Some(&old)).is_err());
        assert_eq!(registry.get("app").unwrap().version, "2");
    }
}
