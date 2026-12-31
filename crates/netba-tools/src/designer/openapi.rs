//! Standalone batch generation. Only the final, reviewed plan may write files.

use crate::{Status, ToolReport};
use crate::{
    StudioResult as Result,
    designer::contract,
    designer::document,
    designer::generate::{self, Page},
    designer::sync,
    workspace::store::{Workspace, hash},
};
use netbaui_compiler::ProjectOptions;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Default, PartialEq, Clone, Copy)]
pub enum Mode {
    #[default]
    Preview,
    List,
    Write,
    Check,
}

#[derive(Default)]
pub struct Args {
    pub mode: Mode,
    pub menu: bool,
    pub batch: Option<PathBuf>,
    pub expect: Option<String>,
    pub inputs: Vec<String>,
}

impl Args {
    pub fn validate(&self, options: &ProjectOptions) -> Result<()> {
        if options.output.is_some() || !options.overrides.is_empty() {
            return Err("Unsupported project flags for openapi".into());
        }
        if self.expect.is_some() && self.mode != Mode::Write {
            return Err("--expect requires --write".into());
        }
        if self.batch.is_some() && !self.inputs.is_empty() {
            return Err("--batch cannot be combined with positional sources".into());
        }
        if self.inputs.is_empty() && self.menu {
            return Err("Use menu in the batch file instead of --menu".into());
        }
        Ok(())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub version: u8,
    #[serde(default)]
    pub menu: bool,
    pub sources: Vec<Source>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub input: String,
    pub base: Option<String>,
    pub pages: Option<Vec<Selection>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Selection {
    pub slug: String,
    pub operations: Vec<String>,
    pub title: Option<String>,
    pub row_key: Option<String>,
    pub rows: Option<String>,
    pub total: Option<String>,
    pub page_key: Option<String>,
    pub size_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paging: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu_title: Option<String>,
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    let meta =
        fs::symlink_metadata(path).map_err(|e| format!("Cannot read {} · {e}", path.display()))?;
    if !meta.is_file() || meta.len() > document::LIMIT as u64 {
        return Err(format!(
            "Expected a regular file up to 4 MiB · {}",
            path.display()
        ));
    }
    let mut body = vec![];
    fs::File::open(path)
        .and_then(|f| f.take(document::LIMIT as u64 + 1).read_to_end(&mut body))
        .map_err(|e| format!("Cannot read {} · {e}", path.display()))?;
    if body.len() > document::LIMIT {
        return Err("File exceeds 4 MiB".into());
    }
    Ok(body)
}

fn batch(args: &Args, options: &ProjectOptions, root: &Path) -> Result<(Batch, PathBuf)> {
    if !args.inputs.is_empty() {
        let sources = args
            .inputs
            .iter()
            .map(|input| Source {
                input: input.clone(),
                base: None,
                pages: None,
            })
            .collect();
        return Ok((
            Batch {
                version: 1,
                menu: args.menu,
                sources,
            },
            options.cwd.clone(),
        ));
    }
    let path = args
        .batch
        .as_ref()
        .map(|file| options.cwd.join(file))
        .unwrap_or_else(|| root.join("netbaui.openapi.json"));
    let body = read(&path)?;
    let batch: Batch = serde_json::from_slice(body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&body))
        .map_err(|e| format!("Invalid batch {} · {e}", path.display()))?;
    Ok((batch, path.parent().unwrap_or(root).to_owned()))
}

fn relative(root: &Path, file: &Path) -> Result<String> {
    let common = root
        .components()
        .zip(file.components())
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return Err("Document must be on the same volume as the project".into());
    }
    let mut result = if common == root.components().count() {
        PathBuf::from(".")
    } else {
        PathBuf::new()
    };
    for _ in root.components().skip(common) {
        result.push("..");
    }
    result.extend(file.components().skip(common));
    Ok(result
        .to_str()
        .ok_or("Document path must be UTF-8")?
        .replace('\\', "/"))
}

pub struct Origin {
    pub name: String,
    pub url: Option<String>,
    pub file: Option<PathBuf>,
}

impl Origin {
    pub fn resolve(input: &str, dir: &Path, root: &Path) -> Result<Self> {
        if input.trim().is_empty() {
            return Err("Empty input".into());
        }
        if input.contains("://") || input.starts_with("http:") || input.starts_with("https:") {
            document::validate_source(input)?;
            let url = url::Url::parse(input).map_err(|_| "Invalid HTTP(S) URL")?;
            let name = url[url::Position::BeforeHost..url::Position::AfterPath].to_string();
            Ok(Self {
                name,
                url: Some(url.into()),
                file: None,
            })
        } else {
            let path = dir.join(input);
            let file = fs::canonicalize(&path)
                .map_err(|e| format!("Cannot read {} · {e}", path.display()))?;
            let name = relative(root, &file)?;
            Ok(Self {
                name,
                url: None,
                file: Some(path),
            })
        }
    }
    pub fn id(&self) -> &str {
        self.url.as_deref().unwrap_or(&self.name)
    }
    pub fn matches(&self, page: &Page) -> bool {
        self.url == page.source_url && (self.url.is_some() || self.name == page.source)
    }
    pub fn load(&self) -> Result<Value> {
        match &self.file {
            Some(file) => document::import(read(file)?, false),
            None => document::import(json!({"url":self.url}).to_string().into_bytes(), true),
        }
    }
}

#[derive(Serialize)]
pub struct Diagnostic {
    pub level: &'static str,
    #[serde(flatten)]
    pub issue: crate::diagnostic::Issue,
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub version: u8,
    pub status: &'static str,
    pub plan_hash: Option<String>,
    pub requires_confirmation: bool,
    pub pages: Vec<Value>,
    pub files: Vec<Value>,
    pub diagnostics: Vec<Diagnostic>,
}

// A document or local path can contain terminal escape sequences.
fn display(input: &str) -> String {
    input.replace(char::is_control, "�")
}

impl Report {
    pub fn warn(&mut self, message: String) {
        self.diagnostics.push(Diagnostic {
            level: "warning",
            issue: crate::diagnostic::Issue::new(message, "warning", "NB8002"),
        });
    }
    fn describe(&self, out: &mut ToolReport) {
        for page in &self.pages {
            out.output.push(format!(
                "{}  {}  ({})",
                display(page["slug"].as_str().unwrap()),
                display(page["title"].as_str().unwrap()),
                display(page["source"].as_str().unwrap())
            ));
            for op in page["operations"].as_array().unwrap() {
                let route = format!(
                    "{} {}",
                    op["method"].as_str().unwrap(),
                    op["path"].as_str().unwrap()
                );
                out.output.push(format!(
                    "  {} {}  {}   {}",
                    if op["selected"] == true { "+" } else { "-" },
                    display(op["id"].as_str().unwrap()),
                    if op["id"] == route {
                        String::new()
                    } else {
                        display(&route)
                    },
                    display(op["kind"].as_str().unwrap())
                ));
                let fields = op["fields"].as_array().unwrap();
                if !fields.is_empty() {
                    out.output.push(format!("    {}", field_names(fields)));
                }
            }
            let columns = page["columns"].as_array().unwrap();
            if !columns.is_empty() {
                out.output.push(format!(
                    "  columns {}   rowKey={} rows={} total={} paging={},{}",
                    field_names(columns),
                    page["rowKey"],
                    page["rows"],
                    page["total"],
                    page["pageKey"],
                    page["sizeKey"]
                ));
                if page["paging"] != "" {
                    out.output.push(format!(
                        "  mode={} nextCursor={} previousCursor={}",
                        page["paging"], page["nextCursor"], page["previousCursor"]
                    ));
                }
            }
            for note in page["changes"].as_array().unwrap() {
                out.output
                    .push(format!("  {}", display(note.as_str().unwrap())));
            }
        }
        for file in &self.files {
            out.output.push(format!(
                "{}  {}",
                file["kind"].as_str().unwrap(),
                display(file["file"].as_str().unwrap())
            ));
        }
        for d in &self.diagnostics {
            out.diagnostics
                .push(format!("{}  {}", d.level, display(&d.issue.message)));
        }
        out.output.push(format!(
            "{} · {} pages · {} files",
            self.status,
            self.pages.iter().filter(|p| p["selected"] == true).count(),
            self.files.len()
        ));
        if let Some(digest) = &self.plan_hash {
            out.output.push(format!("planHash {digest}"));
        }
        if self.requires_confirmation {
            out.output
                .push("Review behavior changes before using --write --expect HASH".into());
        }
    }
}

fn field_names(fields: &[Value]) -> String {
    fields
        .iter()
        .map(|f| {
            format!(
                "{}.{}{}",
                f["place"].as_str().unwrap(),
                f["name"].as_str().unwrap(),
                if f["required"] == true { "*" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn page_summary(page: &Page, enabled: &HashSet<String>, changes: &[String]) -> Value {
    let fields = |fields: &[generate::Field]| {
        fields.iter().map(|f|json!({"name":f.name,"place":f.place,"kind":f.kind,"required":f.required,"visible":f.visible})).collect::<Vec<_>>()
    };
    let operations=page.operations.iter().map(|op|json!({
        "id":op.id,"method":op.method,"path":op.path,"kind":op.kind,"fields":fields(&op.fields),"selected":enabled.contains(&op.id)
    })).collect::<Vec<_>>();
    json!({"slug":page.slug,"selected":!enabled.is_empty(),"title":page.title,"base":page.base,"source":page.source_url.as_ref().unwrap_or(&page.source),
        "rowKey":page.row_key,"rows":page.rows,"total":page.total,"paging":page.paging,"hasMore":page.has_more,"nextCursor":page.next_cursor,"previousCursor":page.previous_cursor,"pageKey":page.page_key,"sizeKey":page.size_key,
        "columns":fields(&page.columns),"operations":operations,"changes":changes})
}

impl Selection {
    pub fn resolve(
        &self,
        groups: &[Page],
        index: &sync::Operations<'_>,
        used: &mut HashSet<(usize, usize)>,
    ) -> Result<(usize, HashSet<String>)> {
        let mut group = None;
        let mut ids = HashSet::with_capacity(self.operations.len());
        for selector in &self.operations {
            let (idx, k) = index.select(selector)?;
            if !used.insert((idx, k)) {
                return Err(format!("Duplicate operation {selector}"));
            }
            if group.replace(idx).is_some_and(|g| g != idx) {
                return Err(format!("Cannot combine different resources · {selector}"));
            }
            ids.insert(groups[idx].operations[k].id.clone());
        }
        Ok((group.ok_or("Empty operations list")?, ids))
    }

    pub fn apply(&self, page: &mut Page, schema: &Page, enabled: &HashSet<String>) -> Result<()> {
        if self.menu_title.as_ref().is_some_and(|s| {
            s.trim().is_empty() || s.chars().count() > 80 || s.chars().any(char::is_control)
        }) {
            return Err("Invalid menuTitle".into());
        }
        page.slug = self.slug.clone();
        if let Some(v) = &self.title {
            page.title = v.clone();
        }
        let has_list = page
            .operations
            .iter()
            .any(|op| op.kind == "list" && enabled.contains(&op.id));
        for (key, input, value) in [
            ("rowKey", &self.row_key, &mut page.row_key),
            ("rows", &self.rows, &mut page.rows),
            ("total", &self.total, &mut page.total),
            ("pageKey", &self.page_key, &mut page.page_key),
            ("sizeKey", &self.size_key, &mut page.size_key),
            ("paging", &self.paging, &mut page.paging),
            ("hasMore", &self.has_more, &mut page.has_more),
            ("nextCursor", &self.next_cursor, &mut page.next_cursor),
            (
                "previousCursor",
                &self.previous_cursor,
                &mut page.previous_cursor,
            ),
        ] {
            if let Some(v) = input {
                if !has_list {
                    return Err(format!("{key} requires a list"));
                }
                if key == "rows" && v != &schema.rows
                    || key == "total" && v != &schema.total
                    || key == "hasMore" && !v.is_empty() && v != &schema.has_more
                    || key == "nextCursor" && !v.is_empty() && v != &schema.next_cursor
                    || key == "previousCursor" && !v.is_empty() && v != &schema.previous_cursor
                {
                    return Err(format!("{key} does not match the response schema · {v}"));
                }
                *value = v.clone();
            }
        }
        Ok(())
    }
}

struct Target<'a> {
    group: usize,
    selection: Option<&'a Selection>,
    previous: Option<&'a Page>,
    ids: HashSet<String>,
}

pub fn suggested(page: &Page) -> HashSet<String> {
    if !page.operations.iter().any(|op| op.kind == "list") {
        return HashSet::new();
    }
    page.operations
        .iter()
        .filter(|op| matches!(op.kind.as_str(), "list" | "detail" | "edit" | "create"))
        .map(|op| op.id.clone())
        .collect()
}

fn targets<'a>(
    source: &'a Source,
    origin: &Origin,
    groups: &[Page],
    ws: Option<&'a Workspace>,
) -> Result<Vec<Target<'a>>> {
    let index = std::cell::LazyCell::new(|| sync::Operations::new(groups));
    let mut targets = vec![];
    if let Some(pages) = &source.pages {
        if pages.is_empty() {
            return Err("Empty pages list".into());
        }
        let mut used = HashSet::new();
        for choice in pages {
            let (group, ids) = choice
                .resolve(groups, &index, &mut used)
                .map_err(|e| format!("{} · {e}", choice.slug))?;
            let previous = ws.and_then(|w| w.previous(&choice.slug));
            if let Some(old) = previous {
                let legacy = old.source_url.is_none()
                    && origin.file.is_some()
                    && !old.source.contains('/')
                    && Path::new(&origin.name)
                        .file_name()
                        .is_some_and(|v| v == old.source.as_str())
                    && old.digest == groups[group].digest
                    && old.operations.iter().all(|a| {
                        groups[group]
                            .operations
                            .iter()
                            .any(|b| a.id == b.id && a.method == b.method && a.path == b.path)
                    });
                if !origin.matches(old) && !legacy {
                    return Err(format!(
                        "{} belongs to another source. Choose another slug",
                        choice.slug
                    ));
                }
                if index
                    .resource_for(old)
                    .map_err(|e| format!("{} · {e}", choice.slug))?
                    != group
                {
                    return Err(format!("{} belongs to another resource", choice.slug));
                }
            }
            targets.push(Target {
                group,
                selection: Some(choice),
                previous,
                ids,
            });
        }
    } else {
        let mut existing = HashMap::new();
        if let Some(ws) = ws {
            for old in ws.saved().filter(|page| origin.matches(page)) {
                let idx = index
                    .resource_for(old)
                    .map_err(|e| format!("{} · {e}", old.slug))?;
                if existing.insert(idx, old).is_some() {
                    return Err(format!(
                        "Multiple saved pages for {}. Use an explicit batch",
                        old.slug
                    ));
                }
            }
        }
        for (group, page) in groups.iter().enumerate() {
            let previous = existing.get(&group).copied();
            if previous.is_none()
                && ws.is_some_and(|w| w.previous(&page.slug).is_some())
                && page.operations.iter().any(|op| op.kind == "list")
            {
                return Err(format!(
                    "{} is already in use. Specify a unique slug with --batch",
                    page.slug
                ));
            }
            let ids = suggested(page);
            targets.push(Target {
                group,
                selection: None,
                previous,
                ids,
            });
        }
        targets.sort_by(|a, b| {
            a.previous
                .unwrap_or(&groups[a.group])
                .slug
                .cmp(&b.previous.unwrap_or(&groups[b.group]).slug)
        });
    }
    Ok(targets)
}

pub fn select_pages(
    source: &Source,
    origin: &Origin,
    groups: &[Page],
    ws: Option<&Workspace>,
    report: &mut Report,
    editing: impl Fn(&str) -> bool,
) -> Result<Vec<Page>> {
    let mut pages = vec![];
    let endpoints = std::cell::LazyCell::new(|| crate::designer::dictionary::endpoints(groups));
    for target in targets(source, origin, groups, ws)? {
        let mut page = groups[target.group].clone();
        let mut enabled = target.ids;
        let mut changes = vec![];
        if let Some(old) = target.previous {
            let review = sync::reconcile(&mut page, old)?;
            changes = review.changes;
            if target.selection.is_none() {
                if !review.missing.is_empty() || review.confirmation {
                    return Err(format!(
                        "{} · operation removed or changed. Select explicitly with --batch · {}",
                        page.slug,
                        changes.join(", ")
                    ));
                }
                enabled = review.enabled.into_iter().collect();
            } else {
                let previous: HashSet<_> = review.enabled.into_iter().collect();
                for op in &page.operations {
                    let selected = enabled.contains(&op.id);
                    if selected != previous.contains(&op.id) {
                        changes.push(format!(
                            "{} {}",
                            if selected { "Enable" } else { "Remove" },
                            op.route()
                        ));
                    }
                }
            }
            report.requires_confirmation |= review.confirmation;
        }
        if let Some(choice) = target.selection {
            choice
                .apply(&mut page, &groups[target.group], &enabled)
                .map_err(|e| format!("{} · {e}", choice.slug))?;
        }
        if let Some(base) = &source.base {
            page.base = base.clone();
        }
        // A design in progress can repair a missing related operation. Validate
        // its final bindings after merging the draft in the batch editor.
        if !page.dictionaries.is_empty() && !editing(&page.slug) {
            crate::designer::dictionary::refresh(&mut page, &endpoints, &mut changes)?;
        }
        report.pages.push(page_summary(&page, &enabled, &changes));
        if enabled.is_empty() {
            report.warn(format!(
                "{} · no list. Select operations explicitly with --batch",
                page.slug
            ));
            continue;
        }
        page.retain_selected(&enabled);
        if ws.is_some() || target.selection.is_some() {
            page.validate()
                .map_err(|e| format!("{} · {e}", page.slug))?;
            if !page.row_key.is_empty() && !page.columns.iter().any(|f| f.name == page.row_key) {
                return Err(format!("{} · unknown rowKey {}", page.slug, page.row_key));
            }
        }
        pages.push(page);
    }
    Ok(pages)
}

impl Source {
    pub fn parse(&self, origin: &Origin) -> Result<(contract::Contract, String, String)> {
        let input = origin
            .load()
            .map_err(|e| format!("{} · {e}", origin.id()))?;
        let mut paths = HashMap::new();
        for page in self.pages.iter().flatten() {
            let mapping = contract::ListPaths {
                rows: page.rows.as_deref(),
                total: page.total.as_deref(),
                paging: page.paging.as_deref(),
                position: page.page_key.as_deref(),
                size: page.size_key.as_deref(),
                more: page.has_more.as_deref(),
                next: page.next_cursor.as_deref(),
                previous: page.previous_cursor.as_deref(),
            };
            for selector in &page.operations {
                paths.insert(selector.as_str(), mapping);
            }
        }
        let mut contract = contract::parse(&input["document"], &paths)
            .map_err(|e| format!("{} · {e}", origin.id()))?;
        let digest = input["digest"].as_str().unwrap().to_string();
        let format = input["format"].as_str().unwrap().to_owned();
        drop(input);
        for page in &mut contract.groups {
            page.source = origin.name.clone();
            page.source_url = origin.url.clone();
            page.digest = digest.clone();
        }
        Ok((contract, digest, format))
    }
}

pub type Digests = Vec<(String, String)>;

impl Batch {
    pub fn links(&self, pages: &[Page]) -> Vec<(String, String)> {
        if !self.menu {
            return vec![];
        }
        let overrides: HashMap<_, _> = self
            .sources
            .iter()
            .filter_map(|s| s.pages.as_ref())
            .flatten()
            .map(|p| (&p.slug, p))
            .collect();
        pages
            .iter()
            .filter_map(|page| {
                let choice = overrides.get(&page.slug);
                if choice.and_then(|p| p.menu) == Some(false) {
                    return None;
                }
                let title = choice
                    .and_then(|p| p.menu_title.as_ref())
                    .unwrap_or(&page.title);
                Some((page.slug.clone(), title.clone()))
            })
            .collect()
    }

    // The CLI and editor read each contract once and use the same selection,
    // ownership and reconciliation rules, including the no-project list mode.
    pub fn collect(
        &self,
        root: &Path,
        dir: &Path,
        ws: Option<&Workspace>,
        report: &mut Report,
        designs: &[Page],
        mut inspect: impl FnMut(&Origin, &contract::Contract, &str) -> Result<()>,
    ) -> Result<(Vec<Page>, Digests)> {
        if self.version != 1 || self.sources.is_empty() {
            return Err("Expected version 1 and non-empty sources in openapi batch".into());
        }
        let mut seen = HashSet::new();
        let mut digests = vec![];
        let mut pages = vec![];
        let mut slugs = HashSet::new();
        let mut remaining = 4 * 1024 * 1024usize;
        for source in &self.sources {
            let origin = Origin::resolve(&source.input, dir, root)?;
            if !seen.insert(origin.id().to_string()) {
                return Err(format!("Duplicate source {}", origin.id()));
            }
            if source
                .base
                .as_ref()
                .is_some_and(|base| !generate::valid_base(base))
            {
                return Err(format!("Invalid API base for {}", origin.id()));
            }
            let (contract, digest, format) = source.parse(&origin)?;
            inspect(&origin, &contract, &format)?;
            digests.push((origin.id().to_owned(), digest));
            for msg in contract.warnings {
                report.warn(format!("{} · {msg}", origin.id()));
            }
            for page in select_pages(source, &origin, &contract.groups, ws, report, |slug| {
                designs.iter().any(|p| p.slug == slug)
            })
            .map_err(|e| format!("{} · {e}", origin.id()))?
            {
                if ws.is_some() {
                    if !slugs.insert(page.slug.clone()) {
                        return Err(format!(
                            "Duplicate slug {}. Assign distinct slugs in --batch",
                            page.slug
                        ));
                    }
                    remaining = remaining
                        .checked_sub(serde_json::to_vec(&page).unwrap().len())
                        .ok_or("Batch exceeds 4 MiB of settings")?;
                    pages.push(page);
                }
            }
        }
        if ws.is_some() && pages.is_empty() {
            return Err(
                "No pages to generate. Use --list and select operations with --batch".into(),
            );
        }
        Ok((pages, digests))
    }
}

fn execute(args: Args, options: ProjectOptions, report: &mut Report) -> Result<()> {
    let ws = if args.mode == Mode::List {
        None
    } else {
        Some(Workspace::open(&options)?)
    };
    let root = match &ws {
        Some(ws) => ws.root.clone(),
        None => {
            let file = options.cwd.join(
                options
                    .config
                    .as_deref()
                    .unwrap_or(Path::new("netbaui.config.json")),
            );
            fs::canonicalize(file.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?
        }
    };
    let (batch, dir) = batch(&args, &options, &root)?;
    let (pages, digests) =
        batch.collect(&root, &dir, ws.as_ref(), report, &[], |_, _, _| Ok(()))?;
    let Some(ws) = ws else {
        report.status = "listed";
        return Ok(());
    };
    let links = batch.links(&pages);
    let plan = ws.batch(pages, links, &options)?;
    for note in &plan.notes {
        report.warn(note.clone());
    }
    report.files = plan.files();
    if plan.conflicts() {
        return Err("Managed files have manual edits. Merge the conflicts before writing".into());
    }
    let fingerprint = serde_json::to_string(&(&plan.revision, batch, digests, &report.files))
        .map_err(|e| e.to_string())?;
    let digest = hash(&fingerprint);
    report.plan_hash = Some(digest.clone());
    if args.expect.as_ref().is_some_and(|v| *v != digest) {
        return Err("Stale plan hash. Preview again before --write".into());
    }
    if plan.changes.is_empty() {
        report.status = "clean";
        return Ok(());
    }
    if args.mode != Mode::Write {
        report.status = "pending";
        return Ok(());
    }
    if report.requires_confirmation && args.expect.is_none() {
        return Err(
            "Operation behavior changed. Review the plan and use --write --expect HASH".into(),
        );
    }
    let _lock = Workspace::open(&options)?.lock_writes()?;
    let current = Workspace::open(&options)?;
    plan.apply(&current, || crate::workspace::store::check(options))?;
    report.status = "written";
    Ok(())
}

pub fn failure(message: String) -> Result<ToolReport> {
    finish(Report::default(), Err(message))
}

pub fn run(args: Args, mut options: ProjectOptions) -> Result<ToolReport> {
    let mut report = Report::default();
    let result = args.validate(&options).and_then(|()| {
        if args.mode != Mode::List {
            crate::runtime::check_ui(&mut options)?;
        }
        let mode = args.mode;
        execute(args, options, &mut report)?;
        Ok(mode)
    });
    finish(report, result)
}

fn finish(mut report: Report, result: Result<Mode>) -> Result<ToolReport> {
    report.version = 1;
    if result.is_err() {
        report.status = "blocked";
    }
    let code = match result {
        Err(message) => {
            report.diagnostics.push(Diagnostic {
                level: "error",
                issue: crate::diagnostic::Issue::new(message, "error", "NB8002"),
            });
            Status::Failure
        }
        Ok(Mode::Check) if report.status == "pending" => Status::Pending,
        _ => Status::Success,
    };
    let mut output = ToolReport {
        status: code,
        ..Default::default()
    };
    report.describe(&mut output);
    output.data = serde_json::to_value(report).map_err(|e| e.to_string())?;
    Ok(output)
}
