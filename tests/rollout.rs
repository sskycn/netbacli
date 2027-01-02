//! Cluster planning is offline. Transport doubles exercise scheduling, including
//! partial batches, without requiring credentials or network access.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn call(root: &Path, args: &[&str], success: bool) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(root)
        .env("PATH", format!("{}:/bin:/usr/bin", root.display()))
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{args:?} {result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

#[test]
fn plans_ordered_canary_and_separate_batches_and_rejects_invalid_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(
        p.join("fleet"),
        "# ordered\n a:/app\n\nb:/app\r\nc:/app\nd:/app\ne:/app\n",
    )
    .unwrap();
    let plan = call(
        p,
        &[
            "rollback",
            "--hosts",
            "fleet",
            ID,
            "--canary",
            "41%",
            "--batch-size",
            "2",
            "--canary-wait",
            "20",
            "--batch-delay=9",
            "--check",
        ],
        true,
    );
    assert_eq!(plan["strategy"], "canary");
    assert_eq!(plan["canary"], 3);
    assert_eq!(plan["activated"], false);
    for (i, batch) in [1, 1, 2, 3, 3].iter().enumerate() {
        assert_eq!(plan["nodes"][i]["batch"], *batch);
        assert_eq!(plan["nodes"][i]["canary"], i < 3);
        assert_eq!(plan["nodes"][i]["status"], "planned");
    }
    let rolling = call(p, &["rollback", "a:/app", "b:/app", ID, "--check"], true);
    assert_eq!(rolling["batchSize"], 1);
    assert_eq!(rolling["nodes"][1]["batch"], 2);
    fs::write(p.join("empty"), "# none\n").unwrap();
    fs::write(p.join("dup"), "root@host:/app\nHOST:/app").unwrap();
    for args in [
        &["--hosts", "empty"][..],
        &["--hosts", "dup"],
        &["--hosts", "fleet", "a:/app"],
        &["a:/app", "b:/x/../y"],
        &["a:/app", "--canary=1"],
        &["--hosts", "fleet", "--canary=0"],
        &["--hosts", "fleet", "--canary=100%"],
        &["--hosts", "fleet", "--canary-wait=2"],
        &["--hosts", "fleet", "--batch-size=0"],
        &["--hosts", "fleet", "--batch-size=33"],
        &["--hosts", "fleet", "--batch-delay=-1"],
    ] {
        let bad = call(
            p,
            &[&["rollback"][..], args, &[ID, "--check"]].concat(),
            false,
        );
        assert_eq!(bad["error"]["code"], "NB5002", "{args:?}");
    }
}

#[cfg(unix)]
fn fake(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let ssh = root.join("ssh");
    fs::write(
        &ssh,
        r#"#!/bin/sh
set -eu
while [ "$#" -gt 2 ]; do shift; done
node=$1
action=${2##* }
op=${action%%:*}
echo "$op $node" >> calls
old=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
case "$op" in
  observe)
    if [ -f reject ]; then echo "unhealthy" >&2; exit 2; fi
    echo "verified:$old";;
  rollback)
    if [ "$node" = b ] || [ "$node" = c ]; then
      # Both workers must enter the same batch. Wait for the slow peer
      # to complete even after b loses its SSH response.
      touch "$node"
      i=0
      while [ ! -f b ] || [ ! -f c ]; do
        i=$((i+1))
        if [ "$i" -gt 100 ]; then exit 3; fi
        sleep 0.02
      done
      if [ "$node" = b ]; then exit 255; fi
      sleep 0.1
      touch completed
    fi
    echo "activated:$old";;
  undo)
    if [ "$node" = b ] || [ "$node" = c ]; then
      test -f completed || exit 5
    fi
    if [ "$node" = c ]; then echo "ownership changed" >&2; exit 6; fi
    echo "restored:$old";;
  *) exit 4;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(ssh, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn joins_concurrent_batch_then_recovers_in_reverse_despite_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fake(p);
    let report = call(
        p,
        &[
            "rollback",
            "a:/app",
            "b:/app",
            "c:/app",
            "d:/app",
            ID,
            "--canary=1",
            "--batch-size=2",
        ],
        false,
    );
    let nodes = &report["nodes"];
    assert_eq!(nodes[0]["rollback"], "restored");
    assert_eq!(nodes[1]["status"], "failed");
    assert_eq!(nodes[1]["rollback"], "restored");
    assert_eq!(nodes[2]["status"], "activated");
    assert_eq!(nodes[2]["rollback"], "unconfirmed");
    assert!(
        nodes[2]["rollbackError"]
            .as_str()
            .unwrap()
            .contains("ownership changed")
    );
    assert_eq!(nodes[3]["status"], "skipped");
    assert_eq!(report["error"]["code"], "NB8003");
    let log = fs::read_to_string(p.join("calls")).unwrap();
    assert!(log.starts_with("rollback a\nobserve a\n"));
    assert!(log.ends_with("undo a\n"));
    assert_eq!(log.lines().count(), 7);
}

#[cfg(unix)]
#[test]
fn failed_canary_recheck_prevents_promotion() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fake(p);
    fs::write(p.join("reject"), "").unwrap();
    let report = call(
        p,
        &["rollback", "a:/app", "b:/app", ID, "--canary=1"],
        false,
    );
    assert_eq!(report["nodes"][0]["rollback"], "restored");
    assert_eq!(report["nodes"][1]["status"], "skipped");
    assert_eq!(
        fs::read_to_string(p.join("calls")).unwrap(),
        "rollback a\nobserve a\nundo a\n"
    );
}

#[cfg(unix)]
#[test]
fn termination_during_canary_wait_undoes_only_started_nodes() {
    use std::{process::Stdio, thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fake(p);
    let child = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(p)
        .env("PATH", format!("{}:/bin:/usr/bin", p.display()))
        .args([
            "rollback",
            "a:/app",
            "b:/app",
            ID,
            "--canary=1",
            "--canary-wait=15",
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if p.join("calls").exists() {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(p.join("calls").is_file());
    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["nodes"][0]["rollback"], "restored");
    assert_eq!(
        fs::read_to_string(p.join("calls")).unwrap(),
        "rollback a\nundo a\n"
    );
}
