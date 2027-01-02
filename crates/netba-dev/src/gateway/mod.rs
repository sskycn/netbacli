//! Local HTTP/1.1 gateway. Resolve destinations once from the validated
//! workspace. Browser requests can only select a route, never an address.
mod proxy;
use netba_build::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    net::{SocketAddr, TcpListener},
};

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Rule {
    Name(String),
    Options(Options),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Options {
    target: String,
    #[serde(default)]
    strip_prefix: bool,
    websocket: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Route {
    prefix: String,
    target: String,
    strip_prefix: bool,
    websocket: bool,
    address: Option<SocketAddr>,
    #[serde(skip)]
    available: Option<crate::lifecycle::Availability>,
}

impl Route {
    fn matches(&self, path: &str) -> bool {
        self.prefix == "/"
            || path
                .strip_prefix(&self.prefix)
                .is_some_and(|s| s.is_empty() || s.starts_with('/'))
    }

    fn forward(&self, uri: &hyper::Uri) -> String {
        let path = if self.strip_prefix && self.prefix != "/" {
            match &uri.path()[self.prefix.len()..] {
                "" => "/",
                other => other,
            }
        } else {
            uri.path()
        };
        match uri.query() {
            Some(q) => format!("{path}?{q}"),
            None => path.to_owned(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Gateway {
    pub address: SocketAddr,
    routes: Vec<Route>,
}
impl Gateway {
    pub fn new(
        address: SocketAddr,
        rules: BTreeMap<String, Rule>,
        members: &BTreeMap<String, Option<SocketAddr>>,
    ) -> Result<Self> {
        let mut routes = Vec::new();
        for (prefix, rule) in rules {
            if !prefix.starts_with('/')
                || prefix != "/" && prefix.ends_with('/')
                || prefix.contains("//")
                || prefix.split('/').any(|s| matches!(s, "." | ".."))
                || !prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-@~".contains(&b))
            {
                return Err(format!("Invalid proxy prefix {prefix:?}").into());
            }
            let Options {
                target,
                strip_prefix,
                websocket,
            } = match rule {
                Rule::Name(target) => Options {
                    target,
                    strip_prefix: false,
                    websocket: None,
                },
                Rule::Options(o) => o,
            };
            let upstream = *members
                .get(&target)
                .ok_or_else(|| format!("Unknown proxy target or missing port: {target}"))?;
            routes.push(Route {
                prefix,
                target,
                strip_prefix,
                websocket: websocket.unwrap_or(true),
                address: upstream,
                available: None,
            });
        }
        routes.sort_by_key(|r| std::cmp::Reverse(r.prefix.len()));
        Ok(Self { address, routes })
    }
    pub fn track(&mut self, states: &BTreeMap<String, crate::lifecycle::Availability>) {
        for route in &mut self.routes {
            route.available = states.get(&route.target).cloned();
        }
    }
    pub fn bind(&self) -> Result<TcpListener> {
        let listener = TcpListener::bind(self.address)
            .map_err(|e| format!("Gateway {}: {e}", self.address))?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefix_selection_preserves_query_and_path_boundaries() {
        let addr = "127.0.0.1:9000".parse().unwrap();
        let rules = serde_json::from_str(
            r#"{"/":"ui","/api":"api","/api/v2":{"target":"api","stripPrefix":true}}"#,
        )
        .unwrap();
        let g = Gateway::new(
            addr,
            rules,
            &BTreeMap::from([("api".into(), Some(addr)), ("ui".into(), None)]),
        )
        .unwrap();
        for (url, prefix, out) in [
            ("/api/v2?x=1", "/api/v2", "/?x=1"),
            ("/api/v2/p%20q?a=%2F", "/api/v2", "/p%20q?a=%2F"),
            ("/api/v20", "/api", "/api/v20"),
            ("/apix", "/", "/apix"),
        ] {
            let uri: hyper::Uri = url.parse().unwrap();
            let rule = g.routes.iter().find(|r| r.matches(uri.path())).unwrap();
            assert_eq!(rule.prefix, prefix);
            assert_eq!(rule.forward(&uri), out);
        }
    }
}
