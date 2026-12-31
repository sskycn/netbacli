//! Serialized version 1 project data. Keep field names, defaults and ordering stable.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub mode: String,
    pub density: String,
    pub font: String,
    pub radius: u8,
    pub padding: u8,
    pub sidebar: u16,
    pub size: u8,
    pub colors: BTreeMap<String, [String; 2]>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Page {
    pub slug: String,
    #[serde(default)]
    pub theme: Option<Theme>,
    pub title: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub originals: BTreeMap<String, String>,
    pub digest: String,
    pub base: String,
    pub row_key: String,
    pub rows: String,
    pub total: String,
    pub page_key: String,
    pub size_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub paging: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub next_cursor: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub has_more: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub previous_cursor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactions: Option<Interactions>,
    pub columns: Vec<Field>,
    pub operations: Vec<Operation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dictionaries: Vec<Dictionary>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Field {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<Field>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_items: Option<u32>,
    pub name: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom_label: bool,
    pub kind: String,
    pub place: String,
    pub required: bool,
    pub nullable: bool,
    pub write_only: bool,
    pub visible: bool,
    pub options: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_sizes: Option<Vec<u64>>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub min_length: Option<u32>,
    pub max_length: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dictionary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<String>,
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Operation {
    pub id: String,
    pub kind: String,
    pub method: String,
    pub path: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom_label: bool,
    pub confirm: String,
    pub after: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub success_event: Option<String>,
    pub result: String,
    pub fields: Vec<Field>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submit_label: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Interactions {
    pub sort: String,
    pub direction: String,
    pub bulk: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub bulk_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub workers: String,
    pub upload: String,
    pub field: String,
    pub name: String,
    pub result: String,
    pub detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub detail_history: String,
}

// The editor renders and parses only these text blocks. Never take tag names,
// attributes or arbitrary source from the browser.
#[cfg(feature = "editor-api")]
pub const PALETTE: &[(&str, &str, &str)] = &[
    ("heading", "h2", "nb-heading"),
    ("text", "p", ""),
    ("card", "article", "nb-card nb-card-body"),
    ("note", "p", "nb-alert nb-alert-info"),
    ("badge", "span", "nb-badge nb-badge-primary"),
    ("subheading", "h3", "nb-heading"),
    ("quote", "blockquote", ""),
    ("code", "code", ""),
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub kind: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub slug: String,
    pub title: String,
    pub grid: bool,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dictionary {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<Remote>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub value: Value,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Remote {
    // Only an explicitly selected list follows a document operation ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    pub path: String,
    pub rows: String,
    pub value_key: String,
    pub label_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameter: Option<String>,
}
