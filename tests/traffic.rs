//! Exercise the actual CLI and Runtime API transport against a private test
//! socket. The SSH double records the weights visible at every operation.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn call(dir: &Path, args: &[&str], success: bool) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_netba"))
        .current_dir(dir)
        .env("PATH", format!("{}:/bin:/usr/bin", dir.display()))
        .args(["rollback", "a:/app", "b:/app", "c:/app", ID, "--json"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"))
}

fn config(address: &str) -> Value {
    json!({"address":address,"backend":"api","servers":{"c:/app":"s3","b:/app":"s2","a:/app":"s1"}})
}

#[test]
fn validates_offline_without_opening_management_connection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("lb");
    let mut cfg = config("127.0.0.1:1");
    fs::write(&file, cfg.to_string()).unwrap();
    let valid = [
        "--check",
        "--lb=lb",
        "--canary=1",
        "--traffic-steps=1%,50,99",
    ];
    let plan = call(root, &valid, true);
    assert_eq!(plan["traffic"]["servers"], json!(["s1", "s2", "s3"]));
    assert_eq!(plan["traffic"]["steps"], json!([1, 50, 99]));
    assert!(plan["traffic"]["originalWeights"].is_null());
    for args in [
        &["--drain-timeout=1"][..],
        &["--canary=1", "--traffic-steps=5"],
        &["--lb=lb", "--batch-size=3"],
        &["--lb=lb", "--traffic-steps=5"],
        &["--lb=lb", "--drain-timeout=0"],
        &["--lb=lb", "--canary=1", "--traffic-steps=0,3"],
        &["--lb=lb", "--canary=1", "--traffic-steps=5,100"],
        &["--lb=lb", "--canary=1", "--traffic-steps=10,5"],
        &["--lb=lb", "--canary=1", "--traffic-steps=1,1"],
    ] {
        let err = call(root, &[args, &["--check"]].concat(), false);
        assert_eq!(err["error"]["code"], "NB5002");
    }
    for invalid in ["s1", "s1;quit", "s1\n", "s/2"] {
        cfg["servers"]["b:/app"] = json!(invalid);
        fs::write(&file, cfg.to_string()).unwrap();
        call(root, &valid, false);
    }
    fs::write(&file, config("192.0.2.1:8123").to_string()).unwrap();
    call(root, &valid, false);
}

#[cfg(unix)]
mod runtime {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
        os::unix::fs::PermissionsExt,
        thread,
    };

    const SSH: &str = r#"#!/bin/sh
set -eu
while [ "$#" -gt 2 ]; do shift; done
node=$1
action=${2##* }
op=${action%%:*}
echo "$op $node $(cat weights)" >> calls
old=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
case "$op" in
  observe)
    if [ -f unhealthy ]; then exit 1; fi
    if [ -f conflict ]; then touch changed; fi
    if [ -f fresh ]; then exit 1; fi
    if [ -f delayed ] && [ "$(cat weights)" = "125 150 225" ]; then touch down; fi
    echo "verified:$old";;
  rollback)
    if [ -f failed ] && [ "$node" = b ]; then exit 255; fi
    echo "activated:$old";;
  undo)
    if [ -f failed ] && [ "$node" = b ]; then exit 2; fi
    if [ -f fresh ]; then old=-; fi
    if [ -f down ]; then mv down recovered; fi
    echo "restored:$old";;
  *) exit 3;;
esac
"#;

    fn run(mode: &str, options: &[&str], success: bool) -> (Value, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = socket.local_addr().unwrap();
        fs::write(root.join("lb"), config(&addr.to_string()).to_string()).unwrap();
        fs::write(root.join("ssh"), SSH).unwrap();
        fs::set_permissions(root.join("ssh"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(root.join(mode), "").unwrap();
        thread::scope(|scope| {
            let server = scope.spawn(move || {
                let mut weights = [10, 20, 30];
                let mut refused = false;
                let mut polls = 0;
                for stream in socket.incoming() {
                    let mut stream = stream.unwrap();
                    let mut line = String::new();
                    BufReader::new(&stream).read_line(&mut line).unwrap();
                    if line.is_empty() {
                        break;
                    }
                    if line.trim() == "show stat" {
                        if root.join("changed").exists() {
                            weights[2] = 123
                        }
                        writeln!(stream, "# pxname,svname,qcur,scur,status,weight,bck,type,")
                            .unwrap();
                        writeln!(stream, "api,BACKEND,0,0,UP,60,0,1,").unwrap();
                        for (i, &w) in weights.iter().enumerate().rev() {
                            let status = if (mode == "maintenance" && i == 1)
                                || (i == 0 && w > 0 && root.join("down").exists())
                            {
                                "DOWN"
                            } else {
                                "UP"
                            };
                            let mut busy = 0;
                            if i == 0 && w == 0 {
                                polls += 1;
                                busy =
                                    u8::from(mode == "timeout" || (mode == "wait" && polls == 1));
                            }
                            writeln!(stream, "api,s{},{busy},{busy},{status},{w},0,2,", i + 1)
                                .unwrap();
                        }
                        if mode == "extra" {
                            writeln!(stream, "api,s4,0,0,UP,1,0,2,").unwrap()
                        }
                        if mode == "wait" && weights[0] == 0 && polls < 2 {
                            continue;
                        }
                    } else {
                        let parts: Vec<_> = line.split_whitespace().collect();
                        assert_eq!(&parts[..2], &["set", "weight"]);
                        let index = parts[2]
                            .strip_prefix("api/s")
                            .unwrap()
                            .parse::<usize>()
                            .unwrap()
                            - 1;
                        if mode == "partial" && index == 1 && !refused {
                            refused = true;
                            writeln!(stream, "Permission denied").unwrap();
                            continue;
                        }
                        weights[index] = parts[3].parse().unwrap();
                        if mode == "lost" && index == 1 && !refused {
                            refused = true;
                            writeln!(stream, "unexpected response").unwrap();
                            continue;
                        }
                        writeln!(stream).unwrap();
                    }
                    fs::write(
                        root.join("weights"),
                        format!("{} {} {}", weights[0], weights[1], weights[2]),
                    )
                    .unwrap();
                }
            });
            let result = std::panic::catch_unwind(|| {
                call(
                    root,
                    &[&["--lb=lb", "--drain-timeout=1"][..], options].concat(),
                    success,
                )
            });
            drop(TcpStream::connect(addr).unwrap());
            server.join().unwrap();
            (
                result.unwrap(),
                fs::read_to_string(root.join("calls")).unwrap_or_default(),
            )
        })
    }

    #[test]
    fn holds_canary_batches_drained_until_ready_then_checks_each_exact_share() {
        let (r, log) = run("wait", &["--canary=2", "--traffic-steps=5,25,50"], true);
        assert_eq!(r["traffic"]["verifiedSteps"], json!([5, 25, 50]));
        assert_eq!(r["traffic"]["finalWeights"], json!([10, 20, 30]));
        assert_eq!(
            log,
            "rollback a 0 20 30\nrollback b 0 0 30\nobserve a 3 7 190\nobserve b 3 7 190\nobserve a 25 50 225\nobserve b 25 50 225\nobserve a 83 167 250\nobserve b 83 167 250\nrollback c 10 20 0\n"
        );
    }
    #[test]
    fn failed_observation_drains_before_undo_and_restores_both_groups() {
        let (r, log) = run("unhealthy", &["--canary=1", "--traffic-steps=5,20"], false);
        assert_eq!(r["traffic"]["verifiedSteps"], json!([]));
        assert_eq!(r["traffic"]["finalWeights"], json!([10, 20, 30]));
        assert_eq!(r["traffic"]["recoveryErrors"], json!([]));
        assert_eq!(
            log,
            "rollback a 0 20 30\nobserve a 20 152 228\nundo a 0 20 30\n"
        );
    }
    #[test]
    fn aborts_before_ssh_on_timeout_and_partial_weight_change() {
        for mode in ["timeout", "partial", "lost"] {
            let (r, log) = run(mode, &["--batch-size=2"], false);
            assert!(log.is_empty());
            assert_eq!(r["traffic"]["finalWeights"], json!([10, 20, 30]));
        }
        let (r, log) = run("extra", &[], false);
        assert!(log.is_empty());
        assert!(r["error"]["message"].as_str().unwrap().contains("Unmapped"));
    }
    #[test]
    fn unconfirmed_undo_is_kept_out_while_other_nodes_recover() {
        let (r, log) = run("failed", &[], false);
        assert_eq!(r["nodes"][1]["rollback"], "unconfirmed");
        assert_eq!(r["traffic"]["finalWeights"], json!([10, 0, 30]));
        assert_eq!(
            log,
            "rollback a 0 20 30\nrollback b 10 0 30\nundo b 10 0 30\nundo a 0 0 30\n"
        );
    }
    #[test]
    fn load_balancer_health_blocks_start_and_stops_promotion_at_second_step() {
        let (r, log) = run("maintenance", &[], false);
        assert!(log.is_empty());
        assert!(r["traffic"]["originalWeights"].is_null());
        let (r, log) = run("delayed", &["--canary=1", "--traffic-steps=5,25,50"], false);
        assert_eq!(r["traffic"]["verifiedSteps"], json!([5]));
        assert_eq!(r["traffic"]["recoveryErrors"], json!([]));
        assert_eq!(r["traffic"]["finalWeights"], json!([10, 20, 30]));
        assert!(log.ends_with("observe a 125 150 225\nundo a 0 20 30\n"));
    }
    #[test]
    fn no_previous_version_stays_drained() {
        let (r, _) = run("fresh", &["--canary=1"], false);
        assert_eq!(r["nodes"][0]["previous"], "");
        assert_eq!(r["traffic"]["finalWeights"], json!([0, 20, 30]));
        assert!(
            !r["traffic"]["recoveryErrors"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn manual_weight_change_blocks_further_mutations() {
        let (r, log) = run("conflict", &["--canary=1", "--traffic-steps=5"], false);
        assert!(r["error"]["message"].as_str().unwrap().contains("conflict"));
        assert_eq!(r["traffic"]["finalWeights"], json!([20, 152, 123]));
        assert!(!log.contains("undo"));
    }
}
