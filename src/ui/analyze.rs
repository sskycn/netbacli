//! NetbaUI transfer estimates and compiler optimization reports.
use netbaui_compiler::{BuildReport, BuildRequest, Project, ProjectOptions, page_outputs};
use std::{collections::HashMap, process::ExitCode};

// Count each output URL once per page. This includes reachable lazy imports
// and explicit extras. Actual browser traffic depends on the navigation.
#[derive(serde::Serialize)]
struct Transfer<'a> {
    html: &'a str,
    files: usize,
    identity: usize,
    brotli: usize,
    gzip: usize,
}

fn transfer(report: &BuildReport) -> Vec<Transfer<'_>> {
    let manifest = &report.manifest;
    let mut sizes: HashMap<_, _> = manifest
        .files
        .iter()
        .map(|file| (file.path.as_str(), [file.bytes; 3]))
        .collect();
    for (slot, variants) in [(1, &manifest.brotli), (2, &manifest.gzip)] {
        for variant in variants {
            if let Some((name, _)) = variant.path.rsplit_once('.')
                && let Some(row) = sizes.get_mut(name)
            {
                row[slot] = variant.bytes;
            }
        }
    }
    manifest
        .pages
        .iter()
        .map(|page| {
            let mut total = Transfer {
                html: &page.html,
                files: 0,
                identity: 0,
                brotli: 0,
                gzip: 0,
            };
            for name in page_outputs(page) {
                if let Some([identity, br, gz]) = sizes.get(name) {
                    total.files += 1;
                    total.identity += identity;
                    total.brotli += br;
                    total.gzip += gz;
                }
            }
            total
        })
        .collect()
}

pub fn run(options: ProjectOptions, explain: bool, json: bool) -> Result<ExitCode, String> {
    let result = Project::production(options).and_then(|project| {
        if explain {
            project
                .build_analyzed()
                .map(|(report, details)| (report, Some(details)))
        } else {
            project
                .build_once(BuildRequest::Check)
                .map(|report| (report, None))
        }
    });
    let (result, analysis) = match result {
        Ok(pair) => pair,
        Err(error) if json => {
            outln!("{}", serde_json::json!({"error":error}));
            return Ok(ExitCode::FAILURE);
        }
        Err(error) => return Err(error.to_string()),
    };
    if json {
        let mut data = serde_json::to_value(&result).map_err(|e| e.to_string())?;
        data["transfer"] = serde_json::json!(transfer(&result));
        if let Some(details) = analysis {
            data["analysis"] = details;
        }
        outln!("{data}");
        return Ok(ExitCode::SUCCESS);
    }
    super::report(&result);
    outln!("Page graph bytes including lazy assets (identity / Brotli / Gzip)");
    for row in transfer(&result) {
        outln!(
            "  {} ({} files)  {} / {} / {}",
            row.html,
            row.files,
            row.identity,
            row.brotli,
            row.gzip
        );
    }
    outln!("{}", result.manifest.analyze());
    if let Some(a) = analysis {
        outln!(
            "JS savings {} bytes, {} constants, {} private names",
            a["scriptBytesSaved"],
            a["constants"],
            a["privateNames"]
        );
        outln!(
            "Resource cache {}/{} hits, {} encoded pairs restored",
            a["cache"]["resourceHits"],
            a["cache"]["resourceRequests"],
            a["cache"]["restoredEncodings"]
        );
        for (stage, ms) in a["stagesMs"].as_object().unwrap() {
            outln!("  {stage} {:.2} ms", ms.as_f64().unwrap());
        }
        for decision in a["decisions"].as_array().unwrap() {
            outln!(
                "  {} {} — {}",
                decision["action"].as_str().unwrap(),
                decision["subject"].as_str().unwrap(),
                decision["reason"].as_str().unwrap()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}
