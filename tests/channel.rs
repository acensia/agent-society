use serde_json::{json, Value};
use std::{
    fs,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_society");
struct Lab(TempDir);
impl Lab {
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        for name in ["a", "b"] {
            lab.ok(name, &["register", name, "mock"]);
        }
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
    fn denied(&self, who: &str, args: &[&str]) {
        assert!(!self.cmd(who, args).output().unwrap().status.success());
    }
}
#[test]
fn membership_and_memory() {
    let lab = Lab::new();
    lab.ok("a", &["remember", "secret", "mine"]);
    assert_eq!(lab.ok("a", &["recall"])[0]["value"], "mine");
    assert_eq!(lab.ok("b", &["recall"]), json!([]));
    assert_eq!(lab.ok("b", &["history"]).as_array().unwrap().len(), 1);
    assert_eq!(lab.ok("b", &["rooms"]), json!([]));
    lab.denied("b", &["join", "lab"]);
    lab.ok("a", &["invite", "lab", "b"]);
    lab.denied("b", &["read", "lab"]);
    lab.denied("b", &["board", "lab"]);
    lab.ok("b", &["join", "lab"]);
    lab.denied("b", &["invite", "lab", "a"]);
    lab.ok("b", &["send", "lab", "hi"]);
    assert_eq!(lab.ok("a", &["read", "lab"])[0]["sender"], "b");
    assert_eq!(lab.ok("a", &["read", "lab", "--after", "1"]), json!([]));
    lab.ok("b", &["leave", "lab"]);
    lab.denied("b", &["send", "lab", "oops"]);
    lab.denied("b", &["read", "lab"]);
    lab.ok("a", &["create", "open"]);
    lab.ok("b", &["join", "open"]);
    assert_eq!(lab.ok("b", &["read", "open"]), json!([]));
}

#[test]
fn concurrent_claim_and_handoff() {
    let lab = Lab::new();
    lab.ok("a", &["invite", "lab", "b"]);
    lab.ok("b", &["join", "lab"]);
    for desc in ["trace", "reproduce"] {
        lab.ok("a", &["task", "lab", desc]);
    }
    lab.ok("a", &["task", "lab", "synthesize", "--requires", "1,2"]);
    lab.denied("a", &["claim", "lab", "3"]);
    let mut children = ["a", "b"].map(|who| {
        lab.cmd(who, &["claim", "lab", "1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    });
    let [a, b] = children
        .each_mut()
        .map(|child| child.wait().unwrap().success());
    assert_ne!(a, b);
    let (first, second) = if a { ("a", "b") } else { ("b", "a") };
    lab.denied(second, &["finish", "lab", "1", "oops"]);
    assert_eq!(lab.ok(second, &["claim", "lab"])["id"], 2);
    lab.ok(first, &["finish", "lab", "1", "trace.txt"]);
    assert_eq!(lab.ok(second, &["board", "lab"])[2]["state"], "blocked");
    lab.ok(second, &["leave", "lab"]);
    lab.ok(first, &["claim", "lab", "2"]);
    lab.ok(first, &["finish", "lab", "2", "repro.sh"]);
    let board = lab.ok(first, &["board", "lab"]);
    assert_eq!(board[0]["result"], "trace.txt");
    assert_eq!(board[2]["state"], "ready");
    assert_eq!(lab.ok(first, &["claim", "lab"])["id"], 3);
}

#[test]
fn spawned_agents_share_work() {
    let lab = Lab::new();
    lab.ok("a", &["remember", "secret", "mine"]);
    let script = r#"set -e
test "$("$0" recall)" = '[]'
"$0" join lab
"$0" claim lab
case "$1" in
  *"You are peer,"*) "$0" finish lab 1 "shared findings" ;;
  *) "$0" send lab ready ;;
esac
"#;
    fs::write(
        lab.0.path().join("harnesses.json"),
        json!({"mock":["sh","-c",script,BIN,"{prompt}"]}).to_string(),
    )
    .unwrap();
    for role in ["peer", "junior"] {
        lab.ok("a", &["task", "lab", role]);
        lab.ok(
            "a",
            &["spawn", role, "mock", role, "review", "--room", "lab"],
        );
        let start = Instant::now();
        loop {
            let agents = lab.ok("a", &["agents"]);
            let row = agents
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["name"] == role)
                .unwrap();
            if row["status"] == "exited 0" {
                assert_eq!(row["creator"], "a");
                assert_eq!(row["role"], role);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "{agents}");
            thread::sleep(Duration::from_millis(30));
        }
    }
    let board = lab.ok("a", &["board", "lab"]);
    assert_eq!(board[0]["result"], "shared findings");
    assert_eq!(board[1]["state"], "ready");
    assert!(lab
        .ok("a", &["read", "lab"])
        .to_string()
        .contains("released task #2"));
}

#[test]
fn foreground_turn_reuses_identity_and_releases_incomplete_work() {
    let lab = Lab::new();
    let script = r#"set -e
case "$1" in
  *"initial experiment"*) "$0" remember experiment passed; "$0" finish lab 1 evidence ;;
  *"check evidence"*) "$0" recall | grep passed; "$0" finish lab 2 verified ;;
  *) exit 0 ;;
esac"#;
    fs::write(
        lab.0.path().join("harnesses.json"),
        json!({"mock":["sh","-c",script,BIN,"{prompt}"]}).to_string(),
    )
    .unwrap();
    lab.ok("a", &["task", "lab", "initial experiment"]);
    lab.ok("a", &["task", "lab", "check evidence", "--requires", "1"]);
    lab.denied("b", &["turn", "lab", "1"]);
    lab.denied("a", &["turn", "lab", "2"]);
    lab.ok("a", &["turn", "lab", "1"]);
    lab.ok("a", &["turn", "lab", "2"]);
    lab.ok("a", &["task", "lab", "unfinished"]);
    lab.denied("a", &["turn", "lab", "3"]);
    let board = lab.ok("a", &["board", "lab"]);
    assert_eq!(board[1]["result"], "verified");
    assert_eq!(board[2]["state"], "ready");
    assert!(lab
        .ok("a", &["read", "lab"])
        .to_string()
        .contains("turn #3 incomplete: exited without publishing a result"));
}

#[test]
fn stale_turn_cannot_finish_or_clean_up_a_reclaimed_task() {
    let lab = Lab::new();
    lab.ok("a", &["task", "lab", "reclaim"]);
    // Claude Code's same-identity regression scenario.
    let script = r#"
"$0" release lab 1 || exit 1
env -u SOCIETY_TURN "$0" claim lab 1 || exit 1
if "$0" finish lab 1 result; then
    exit 1
fi
exit 0
"#;
    fs::write(
        lab.0.path().join("harnesses.json"),
        json!({"mock":["sh","-c",script,BIN,"{prompt}"]}).to_string(),
    )
    .unwrap();
    let out = lab.cmd("a", &["turn", "lab", "1"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("stale turn"));
    let board = lab.ok("a", &["board", "lab"]);
    assert_eq!(board[0]["state"], "active");
    lab.ok("a", &["finish", "lab", "1", "fresh"]);
}

#[test]
fn turn_cannot_strand_an_extra_claim() {
    let lab = Lab::new();
    for name in ["assigned", "unrelated"] {
        lab.ok("a", &["task", "lab", name]);
    }
    let script = r#"if "$0" claim lab 2; then exit 2; fi
"$0" finish lab 1 "only task one"
"#;
    fs::write(
        lab.0.path().join("harnesses.json"),
        json!({"mock":["sh","-c",script,BIN,"{prompt}"]}).to_string(),
    )
    .unwrap();
    lab.ok("a", &["turn", "lab", "1"]);
    assert_eq!(lab.ok("a", &["board", "lab"])[1]["state"], "ready");
}

#[test]
fn nonzero_exit_preserves_only_published_results() {
    let lab = Lab::new();
    for (id, script, expected) in [
        ("1", "exit 17", "ready"),
        ("2", r#""$0" finish lab 2 published; exit 17"#, "done"),
    ] {
        lab.ok("a", &["task", "lab", "exit"]);
        fs::write(
            lab.0.path().join("harnesses.json"),
            json!({"mock":["sh","-c",script,BIN,"{prompt}"]}).to_string(),
        )
        .unwrap();
        let out = lab.cmd("a", &["turn", "lab", id]).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("exit status: 17"));
        assert_eq!(
            lab.ok("a", &["board", "lab"])
                .as_array()
                .unwrap()
                .last()
                .unwrap()["state"],
            expected
        );
    }
}

#[test]
fn queue_wakes_for_dependencies_and_ignores_other_work() {
    let lab = Lab::new();
    lab.ok("a", &["task", "lab", "prepare"]);
    lab.ok("a", &["task", "lab", "review", "--requires", "1"]);
    lab.ok("a", &["task", "lab", "unrelated"]);
    lab.ok("a", &["claim", "lab", "1"]);
    fs::write(
        lab.0.path().join("harnesses.json"),
        json!({"mock":["sh","-c",r#""$0" finish lab 2 reviewed"#,BIN,"{prompt}"]}).to_string(),
    )
    .unwrap();
    lab.denied("a", &["queue", "lab", "2", "--wait", "0"]);
    let mut runner = lab
        .cmd("a", &["queue", "lab", "2", "--wait", "5"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(150));
    assert!(runner.try_wait().unwrap().is_none());
    lab.ok("a", &["finish", "lab", "1", "prepared"]);
    assert!(runner.wait().unwrap().success());
    let board = lab.ok("a", &["board", "lab"]);
    assert_eq!(board[1]["result"], "reviewed");
    assert_eq!(board[2]["state"], "ready");
    assert_eq!(lab.ok("a", &["queue", "lab", "2"]), json!([]));
}

#[test]
fn live_turn_is_exclusive_and_interrupted_claim_can_be_recovered() {
    let lab = Lab::new();
    lab.ok("a", &["task", "lab", "retry"]);
    let config = lab.0.path().join("harnesses.json");
    fs::write(
        &config,
        json!({"mock":["sh","-c","touch \"$SOCIETY_HOME/started\"; sleep 2","{prompt}"]})
            .to_string(),
    )
    .unwrap();
    let mut child = lab.cmd("a", &["turn", "lab", "1"]).spawn().unwrap();
    let start = Instant::now();
    while !lab.0.path().join("started").exists() {
        assert!(start.elapsed() < Duration::from_secs(4));
        thread::sleep(Duration::from_millis(20));
    }
    fs::write(
        &config,
        json!({"mock":["sh","-c",r#""$0" finish lab 1 recovered"#,BIN,"{prompt}"]}).to_string(),
    )
    .unwrap();
    lab.denied("a", &["turn", "lab", "1"]);
    child.kill().unwrap();
    child.wait().unwrap();
    // The direct child still holds the lock even though its runner died.
    lab.denied("a", &["turn", "lab", "1"]);
    let lock = fs::File::open(lab.0.path().join("turn-1.lock")).unwrap();
    while lock.try_lock().is_err() {
        assert!(start.elapsed() < Duration::from_secs(6));
        thread::sleep(Duration::from_millis(30));
    }
    drop(lock);
    assert_eq!(
        lab.ok("a", &["queue", "lab", "1"])[0]["result"],
        "recovered"
    );
}

#[test]
fn members_invite_each_other_but_cannot_expand_a_dm() {
    let lab = Lab::new();
    lab.ok("c", &["register", "c", "mock"]);
    lab.ok("a", &["invite", "lab", "b"]);
    lab.ok("b", &["join", "lab"]);
    lab.ok("b", &["invite", "lab", "c"]);
    lab.ok("c", &["join", "lab"]);
    let direct = lab.ok("a", &["dm", "b", "private"]);
    let room = direct["room"].as_str().unwrap();
    lab.denied("c", &["join", room]);
    lab.denied("b", &["invite", room, "c"]);
    lab.denied("c", &["read", room]);
    assert_eq!(lab.ok("b", &["read", room])[0]["body"], "private");
    assert!(!lab.ok("c", &["rooms"]).to_string().contains(room));
}

#[test]
fn nested_channels_are_isolated_and_reports_are_explicit() {
    let lab = Lab::new();
    lab.ok("a", &["invite", "lab", "b"]);
    lab.ok("b", &["join", "lab"]);
    lab.ok("b", &["create", "child", "--parent", "lab"]);
    lab.ok("b", &["create", "leaf", "--parent", "child"]);
    lab.denied("a", &["join", "child"]);
    lab.denied("a", &["create", "intruder", "--parent", "leaf"]);
    lab.denied("b", &["create", "lab", "--parent", "leaf"]);
    let id = lab.ok("b", &["send", "leaf", "decision"])["id"].to_string();
    assert_eq!(lab.ok("b", &["read", "child"]), json!([]));
    lab.denied("a", &["share", "leaf", &id]);
    lab.ok("b", &["share", "leaf", &id]);
    assert_eq!(
        lab.ok("b", &["read", "child"])[0]["body"],
        "Shared from #leaf: decision"
    );
    assert_eq!(lab.ok("a", &["read", "lab"]), json!([]));
}
