use serde_json::{json, Value};
use std::{fs, process::Command};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_society");
struct Lab(TempDir);
impl Lab {
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        lab.ok("a", &["register", "a", "mock"]);
        lab.ok("a", &["create", "lab", "--private"]);
        lab
    }
    fn cmd(&self, who: &str, args: &[&str]) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env("SOCIETY_HOME", self.0.path())
            .env("SOCIETY_IDENTITY", self.0.path().join(who))
            .env_remove("SOCIETY_TURN")
            .args(args);
        cmd
    }
    fn ok(&self, who: &str, args: &[&str]) -> Value {
        let out = self.cmd(who, args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn harness(&self, argv: Value) {
        fs::write(
            self.0.path().join("harnesses.json"),
            json!({ "mock": argv }).to_string(),
        )
        .unwrap();
    }
}

#[test]
fn unavailable_harness_fails_the_turn_and_releases_the_task_for_reclaim() {
    let lab = Lab::new();
    lab.ok("a", &["task", "lab", "bootstrap"]);
    // The executable lives in the lab's own tempdir and is never created.
    let missing = lab.0.path().join("missing-harness");
    lab.harness(json!([missing, "{prompt}"]));

    let out = lab.cmd("a", &["turn", "lab", "1"]).output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("could not start harness"), "{stderr}");

    let board = lab.ok("a", &["board", "lab"]);
    assert_eq!(board[0]["state"], "ready");
    assert_eq!(board[0]["assignee"], Value::Null);
    assert_eq!(board[0]["result"], Value::Null);
    let room = lab.ok("a", &["read", "lab"]).to_string();
    assert!(room.contains("claimed task #1"), "{room}");
    assert!(room.contains("released task #1"), "{room}");
    assert!(room.contains("could not start harness (NotFound)"));
    assert!(!room.contains("missing-harness"));

    // Same identity, same task: a working harness can take it over.
    lab.harness(json!([
        "sh",
        "-c",
        r#""$0" finish lab 1 recovered"#,
        BIN,
        "{prompt}"
    ]));
    assert_eq!(lab.ok("a", &["turn", "lab", "1"])["result"], "recovered");
    let board = lab.ok("a", &["board", "lab"]);
    assert_eq!(board[0]["state"], "done");
    assert_eq!(board[0]["assignee"], "a");
    assert_eq!(board[0]["result"], "recovered");
}
