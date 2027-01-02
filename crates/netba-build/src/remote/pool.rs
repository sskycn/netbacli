//! Operator-managed worker lists. Readers see a complete generation while
//! writers serialize on a stable sibling lock and atomically replace the JSON.
use super::ssh;
use crate::{Result, component};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, io::Write, path::Path};

fn one() -> usize {
    1
}
fn enabled() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub name: String,
    pub address: String,
    #[serde(default = "one")]
    pub slots: usize,
    #[serde(default = "one")]
    pub weight: usize,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pool {
    pub workers: Vec<Member>,
}

impl Pool {
    fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        let mut addresses = BTreeSet::new();
        for w in &self.workers {
            component(&w.name)?;
            if !names.insert(&w.name) || !addresses.insert(&w.address) {
                return Err("Duplicate pool name or address".into());
            }
            if w.address != "local" {
                ssh::destination(&w.address)?;
            }
            if !(1..=64).contains(&w.slots) || !(1..=100).contains(&w.weight) {
                return Err("Expected 1-64 slots and weight 1-100".into());
            }
        }
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > 1024 * 1024 {
            return Err("Expected regular pool file up to 1 MiB".into());
        }
        let pool: Self = serde_json::from_slice(&fs::read(path)?)?;
        pool.validate()?;
        Ok(pool)
    }

    pub fn manage(path: &Path, action: &str, args: &[String]) -> Result<Self> {
        if action == "list" && args.is_empty() {
            return Self::read(path);
        }
        let Some((name, values)) = args.split_first() else {
            return Err("Expected worker name".into());
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let lock_path = path.with_added_extension("lock");
        let lock = netba_lock::exclusive(&lock_path)?;
        let mut pool = match path.symlink_metadata() {
            Err(e) if action == "add" && e.kind() == std::io::ErrorKind::NotFound => {
                Self::default()
            }
            Err(e) => return Err(e.into()),
            Ok(_) => Self::read(path)?,
        };
        let members = &mut pool.workers;
        if action == "add" && (1..=3).contains(&values.len()) {
            members.push(Member {
                name: name.clone(),
                address: values[0].clone(),
                enabled: true,
                slots: values.get(1).map(|v| v.parse()).transpose()?.unwrap_or(1),
                weight: values.get(2).map(|v| v.parse()).transpose()?.unwrap_or(1),
            });
        } else {
            let i = members
                .iter()
                .position(|m| m.name == *name)
                .ok_or("Unknown worker name")?;
            match (action, values) {
                ("remove", []) => {
                    members.remove(i);
                }
                ("enable" | "disable", []) => members[i].enabled = action == "enable",
                ("set", [slots, weight]) => {
                    members[i].slots = slots.parse()?;
                    members[i].weight = weight.parse()?;
                }
                _ => {
                    return Err(
                        "Invalid pool operation or arguments. See netba build --help".into(),
                    );
                }
            }
        }
        pool.validate()?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut temp, &pool)?;
        temp.write_all(b"\n")?;
        if temp.as_file().metadata()?.len() > 1024 * 1024 {
            return Err("Worker pool too large".into());
        }
        temp.as_file().sync_all()?;
        netba_lock::verify(&lock.file, &lock_path)?;
        temp.persist(path)?;
        Ok(pool)
    }
}
