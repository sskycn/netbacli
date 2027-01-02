use super::*;
use netbaui_compiler::benchmark;
use std::collections::BTreeMap;

fn tree(root: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<std::path::PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

pub(super) fn run(runs: usize) {
    assert!(runs > 0);
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("src");
    synthetic(&src);
    let layout = "layouts/base.html";
    let original = fs::read_to_string(src.join(layout)).unwrap();
    let edited = original.replace("Page", "Site");
    let page = "pages/0.html";
    let body = fs::read_to_string(src.join(page)).unwrap();
    let mut options = ProjectOptions {
        cwd: temp.path().into(),
        ui_root: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../kit/ui")),
        ..Default::default()
    };
    options.overrides.insert("minify".into(), true.into());
    let mut expected = None;
    let mut cases = ["fresh", "full", "layout", "resave", "page", "unchanged"];
    for round in 0..=runs {
        for case in cases {
            let dir = tempfile::tempdir_in(temp.path()).unwrap();
            let out = dir.path().join("site");
            options.overrides.insert(
                "outDir".into(),
                out.strip_prefix(temp.path())
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .into(),
            );
            fs::write(src.join(page), &body).unwrap();
            fs::write(
                src.join(layout),
                if matches!(case, "full" | "layout") {
                    &original
                } else {
                    &edited
                },
            )
            .unwrap();
            let mut app = Project::open(options.clone()).unwrap();
            if case != "fresh" {
                assert_eq!(app.build(BuildRequest::Full).unwrap().rebuilt.len(), 1000);
            }
            if matches!(case, "layout" | "full" | "resave") {
                fs::write(src.join(layout), &edited).unwrap();
            }
            let (request, count) = match case {
                "fresh" | "full" => (BuildRequest::Full, 1000),
                "layout" | "resave" => (BuildRequest::Changed(vec![layout.into()]), 1000),
                "page" => {
                    fs::write(src.join(page), body.replace("id=\"0\"", "id=\"X\"")).unwrap();
                    (BuildRequest::Changed(vec![page.into()]), 1)
                }
                _ => (BuildRequest::Changed(vec![]), 0),
            };
            let (result, sample) = benchmark::measure(|| app.build(request));
            let report = result.unwrap();
            assert_eq!(report.rebuilt.len(), count, "{case}");
            assert_eq!(sample.entries, 1000);
            let actual = (serde_json::to_vec(&report.manifest).unwrap(), tree(&out));
            if case == "page" {
                let mut clean = options.clone();
                let path = dir.path().join("clean");
                clean.overrides.insert(
                    "outDir".into(),
                    path.strip_prefix(temp.path())
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .into(),
                );
                let reference = Project::open(clean)
                    .unwrap()
                    .build(BuildRequest::Full)
                    .unwrap();
                assert!(
                    actual
                        == (
                            serde_json::to_vec(&reference.manifest).unwrap(),
                            tree(&path)
                        )
                );
            } else if let Some(reference) = &expected {
                assert!(&actual == reference, "{case} differs from clean build");
            } else {
                expected = Some(actual);
            }
            if round == 0 {
                continue;
            }
            let mut row = BTreeMap::new();
            let mut total = 0;
            for (stage, duration) in sample.stages {
                let ns = duration.as_nanos() as u64;
                *row.entry(stage).or_insert(0) += ns;
                total += ns;
            }
            row.insert("total", total);
            println!(
                "{}",
                serde_json::json!({"case":case,"round":round,"ns":row,"entries":sample.entries,"rebuilt":count,"writes":sample.writes,"bytes":sample.bytes})
            );
        }
        cases.rotate_left(1);
    }
}
