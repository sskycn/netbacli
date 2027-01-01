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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Product {
    pub schema: u32,
    pub name: String,
    pub version: String,
    pub executable: PathBuf,
    #[serde(default)]
    pub actions: BTreeMap<String, Vec<String>>,
}

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

fn validate(name: &str) -> io::Result<()> {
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
        validate(&item.name)?;
        if item.schema != 1
            || item.version.trim().is_empty()
            || item.version.chars().any(char::is_control)
            || !item.executable.is_absolute()
            || item.actions.keys().any(|k| !ACTIONS.contains(&k.as_str()))
        {
            return Err(invalid(
                "Expected product schema 1, version, absolute executable and supported actions",
            ));
        }
        Ok(item)
    }

    pub fn command(&self, action: &str) -> io::Result<Command> {
        let args = self
            .actions
            .get(action)
            .ok_or_else(|| invalid(format!("{} does not implement {action}", self.name)))?;
        let mut command = Command::new(&self.executable);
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
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.0.join(".lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn path(&self, name: &str) -> io::Result<PathBuf> {
        validate(name)?;
        Ok(self.0.join(format!("{name}.json")))
    }
    pub fn get(&self, name: &str) -> io::Result<Product> {
        let _guard = self.lock_reads()?;
        self.read_product(name)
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
    fn lock_reads(&self) -> io::Result<Option<fs::File>> {
        // Existing read-only registries may predate the lock file.
        match fs::File::open(self.0.join(".lock")) {
            Ok(lock) => {
                lock.lock_shared()?;
                Ok(Some(lock))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn list(&self) -> io::Result<Vec<Product>> {
        let _guard = self.lock_reads()?;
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
        let _guard = self.lock_writes()?;
        let product = Product::read(file)?;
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
