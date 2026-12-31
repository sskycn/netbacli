//! Stage designer changes through the workspace transaction and history APIs.
#[cfg(feature = "editor-api")]
use super::generate::Draft;
use super::generate::{self, Page};
#[cfg(feature = "editor-api")]
use crate::workspace::store::STALE;
use crate::{
    StudioResult as Result,
    workspace::{
        model::Theme,
        store::{Plan, Workspace},
    },
};
use netbaui_compiler::ProjectOptions;
use std::collections::HashSet;

pub fn migrate(ws: Workspace, options: &ProjectOptions) -> Result<Plan> {
    let pages = ws.saved().cloned().collect::<Vec<_>>();
    if pages.is_empty() {
        return ws.empty_plan();
    }
    let plan = ws.batch(pages, Vec::new(), options)?;
    for change in &plan.changes {
        if !matches!(change.kind, "settings" | "create" | "update") {
            return Err(format!(
                "Cannot upgrade {} ({}) · resolve it in Studio first",
                change.file, change.kind
            ));
        }
    }
    Ok(plan)
}

impl Workspace {
    #[cfg(feature = "editor-api")]
    pub fn plan(self, draft: Draft, options: &ProjectOptions) -> Result<Plan> {
        if draft.revision != self.revision {
            return Err(STALE.into());
        }
        if let Some(document) = draft.document {
            if draft.page.is_some()
                || draft.theme.is_some()
                || !draft.linked.is_empty()
                || draft.menu
                || draft.attach
            {
                return Err("请单独审阅静态页面".into());
            }
            let mut ws = self;
            let mut plan = ws.empty_plan()?;
            let html = document.html()?;
            let slug = &document.slug;
            let name = format!("{}/{slug}.html", ws.pages);
            if ws.previous(slug).is_some()
                || ws
                    .source(&format!("{}/{slug}/index.html", ws.pages))?
                    .is_some()
                || (!ws.state.documents.contains_key(slug) && ws.source(&name)?.is_some())
            {
                return Err("该页面已存在，请更换页面标识".into());
            }
            plan.managed(&mut ws, &name, html)?;
            ws.state.documents.insert(slug.clone(), document);
            return ws.finish(plan, options);
        }
        if draft.theme.is_none() && draft.page.is_none() {
            return Err("请选择主题或页面".into());
        }
        for linked in &draft.linked {
            let page = draft.page.as_ref().ok_or("同步关联页面需要当前页面")?;
            let previous = self.previous(&linked.slug).ok_or("关联页面不存在")?;
            if page.source_url.is_none()
                || linked.source_url != page.source_url
                || previous.source_url != page.source_url
                || linked.digest != page.digest
            {
                return Err("只能同步同一文档下的已生成页面".into());
            }
        }
        let links = draft
            .page
            .iter()
            .filter(|_| draft.menu)
            .map(|p| (p.slug.clone(), p.title.clone()))
            .collect();
        let pages = draft.page.into_iter().chain(draft.linked).collect();
        self.stage(pages, links, draft.theme, draft.attach, options)
    }

    pub fn batch(
        self,
        pages: Vec<Page>,
        links: Vec<(String, String)>,
        options: &ProjectOptions,
    ) -> Result<Plan> {
        self.stage(pages, links, None, false, options)
    }

    fn stage(
        mut self,
        pages: Vec<Page>,
        links: Vec<(String, String)>,
        theme: Option<Theme>,
        attach: bool,
        options: &ProjectOptions,
    ) -> Result<Plan> {
        let mut plan = self.empty_plan()?;
        if let Some(theme) = theme {
            generate::theme(&mut self, &mut plan, &theme, attach)?;
            self.state.theme = Some(theme);
        }
        let mut slugs = HashSet::new();
        for page in &pages {
            if !slugs.insert(&page.slug) {
                return Err(format!("重复的页面标识 · {}", page.slug));
            }
            generate::page(&mut self, &mut plan, page, attach)
                .map_err(|e| format!("{} · {e}", page.slug))?;
        }
        if !links.is_empty() {
            generate::menu(&self, &mut plan, &links)?;
        }
        for page in pages {
            self.state.pages.insert(page.slug.clone(), page);
        }
        self.finish(plan, options)
    }
}
