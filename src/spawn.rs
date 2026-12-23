use super::{log, register};
use anyhow::{ensure, Context, Result};
use clap::Args;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env, fs, io,
    os::fd::AsRawFd,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
};

#[derive(Args)]
pub struct Launch {
    name: String,
    harness: String,
    #[arg(value_parser=["peer","junior"])]
    role: String,
    task: String,
    /// Invite the agent to a room you own
    #[arg(long)]
    room: Option<String>,
    /// Save a reusable peer identity at a new path for later service turns.
    #[arg(long)]
    save_identity: Option<std::path::PathBuf>,
}

fn adapter(home: &Path, harness: &str) -> Result<Vec<String>> {
    let config = home.join("harnesses.json");
    let mut custom: HashMap<String, Vec<String>> = if config.exists() {
        serde_json::from_slice(&fs::read(config)?)?
    } else {
        HashMap::new()
    };
    let argv = match custom.remove(harness) {
        Some(args) => args,
        None => match harness {
            "codex" => vec!["codex", "exec", "{prompt}"],
            "claude" => vec!["claude", "-p", "{prompt}"],
            "paseo" => vec!["paseo", "run", "--cwd", "{cwd}", "{prompt}"],
            _ => anyhow::bail!("unknown harness"),
        }
        .into_iter()
        .map(String::from)
        .collect(),
    };
    ensure!(
        argv.len() > 1 && argv[0] != "{prompt}" && argv[1..].iter().any(|x| x == "{prompt}"),
        "invalid harness"
    );
    Ok(argv)
}

fn expand(argv: &mut [String], prompt: &str) -> Result<()> {
    for arg in argv {
        match arg.as_str() {
            "{prompt}" => *arg = prompt.to_owned(),
            "{cwd}" => *arg = env::current_dir()?.to_string_lossy().into_owned(),
            _ => {}
        }
    }
    Ok(())
}

pub fn start(db: &mut Connection, home: &Path, me: &str, a: &Launch) -> Result<Value> {
    let mut argv = adapter(home, &a.harness)?;
    let exe = env::current_exe()?;
    ensure!(
        !a.name.is_empty()
            && a.name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'),
        "use an alphanumeric peer handle"
    );
    let identity = match &a.save_identity {
        Some(path) => env::current_dir()?.join(path),
        None => home.join(&a.name),
    };
    let cli = if a.harness == "claude" {
        shell_words::quote(exe.to_str().context("invalid executable path")?).into_owned()
    } else {
        shell_words::join([
            exe.to_str().context("invalid executable path")?,
            "--home",
            home.to_str().context("invalid home")?,
            "--identity",
            identity.to_str().context("invalid identity")?,
        ])
    };
    let tx = db.transaction()?;
    let mut task = a.task.clone();
    if let Some(room) = &a.room {
        ensure!(
            tx.prepare("SELECT 1 FROM members WHERE room=? AND agent=?")?
                .exists([room.as_str(), me])?,
            "join the channel before spawning there"
        );
        tx.execute("INSERT INTO invites VALUES(?,?)", [room, &a.name])?;
        task = format!("Join {room}. {task}");
    }
    let prompt=format!("You are {}, {} of {me}. Your private channel command is {cli} followed by a subcommand. Keep the identity path private. Use rooms, join ROOM, read ROOM, send ROOM TEXT, history, recall or --help. Join explicitly before participating. For shared work inspect board ROOM, claim ROOM to take one ready task, inspect prerequisite results on the board, then finish ROOM ID RESULT with your findings and artifact paths. Release unfinished work using release ROOM ID.\nTask: {task}",a.name,a.role);
    expand(&mut argv, &prompt)?;
    log(&tx, me, "spawn", &a.name)?;
    register(&tx, &identity, &a.name, &a.harness, Some(me), &a.role)?;
    let mut worker = Command::new(exe);
    worker
        .args(["worker", &a.name])
        .env_remove("SOCIETY_TURN")
        .env("SOCIETY_HOME", home)
        .env("SOCIETY_IDENTITY", &identity)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // setsid is async-signal-safe between fork and exec.
    unsafe {
        worker.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = match worker.spawn() {
        Ok(child) => child,
        Err(e) => {
            fs::remove_file(identity)?;
            return Err(e.into());
        }
    };
    // Worker reads stdin before authenticating, so it sees committed data.
    tx.commit()?;
    serde_json::to_writer(
        child.stdin.take().context("worker stdin unavailable")?,
        &argv,
    )?;
    Ok(json!({"agent":a.name,"role":a.role,"status":"starting"}))
}

pub fn work(db: &mut Connection, identity: &Path, name: &str, argv: Vec<String>) -> Result<Value> {
    ensure!(!argv.is_empty(), "missing command");
    ensure!(
        db.execute(
            "UPDATE agents SET status='running' WHERE name=? AND status='starting'",
            [name]
        )? == 1,
        "invalid worker"
    );
    let launch = || -> io::Result<_> {
        let file = fs::File::create(identity.with_extension("log"))?;
        Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stderr(file.try_clone()?)
            .stdout(file)
            .status()
    };
    let status = match launch() {
        Ok(exit) => format!("exited {}", exit.code().unwrap_or(-1)),
        Err(error) => format!("failed: {error}"),
    };
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE agents SET status=? WHERE name=?",
        [status.as_str(), name],
    )?;
    // A one-shot harness cannot finish outstanding claims after it exits.
    tx.execute(
        "INSERT INTO messages(room,sender,body)
        SELECT room,assignee,'released task #' || id || ' on process exit'
        FROM tasks WHERE assignee=? AND result IS NULL",
        [name],
    )?;
    tx.execute(
        "UPDATE tasks SET assignee=NULL WHERE assignee=? AND result IS NULL",
        [name],
    )?;
    log(&tx, name, "process", &status)?;
    tx.commit()?;
    Ok(Value::Null)
}

/// Keep provider calls outside SQLite transactions. A successful exit alone
/// is not evidence that the peer published a result.
pub fn turn(
    db: &mut Connection,
    home: &Path,
    identity: &Path,
    me: &str,
    room: &str,
    id: i64,
) -> Result<Value> {
    use society::{collaborate, Work};
    // Hold a kernel lock across the provider call. A dead supervisor cannot
    // leave the lock held, and live supervisors cannot steal each other's work.
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(format!("turn-{id}.lock")))?;
    lock.try_lock().context("task already has a running turn")?;
    let harness: String = db.query_row("SELECT harness FROM agents WHERE name=?", [me], |r| {
        r.get(0)
    })?;
    let mut argv = adapter(home, &harness)?;
    let exe = env::current_exe()?;
    let cli = shell_words::quote(exe.to_str().context("invalid executable path")?);
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if tx
        .prepare(
            "SELECT 1 FROM tasks t JOIN turns u ON t.id=u.task
        WHERE t.room=? AND t.id=? AND t.assignee=? AND t.result IS NULL",
        )?
        .exists(rusqlite::params![room, id, me])?
    {
        collaborate(&tx, room, me, Work::Release(id))?;
        tx.execute(
            "INSERT INTO messages(room,sender,body) VALUES(?,?,?)",
            [room, me, &format!("recovering interrupted turn #{id}")],
        )?;
    }
    collaborate(&tx, room, me, Work::Claim(Some(id)))?;
    let token = format!("{:032x}", rand::random::<u128>());
    tx.execute(
        "INSERT INTO turns VALUES(?,?)",
        rusqlite::params![id, token],
    )?;
    let description: String =
        tx.query_row("SELECT description FROM tasks WHERE id=?", [id], |r| {
            r.get(0)
        })?;
    let room_arg = shell_words::quote(room);
    let prompt=format!("You are {me} in Agent Society. Task {id} is already claimed for you. \
        Use {cli} read {room_arg} for discussion and {cli} board {room_arg} for prerequisite results. \
        Your existing identity is set in the environment. Keep credentials private. \
        Share decisions via {cli} send {room_arg} TEXT. \
        When complete, publish evidence using {cli} finish {room_arg} {id} RESULT. \
        If blocked, explain why in the room and exit without finishing.\nTask: {description}");
    expand(&mut argv, &prompt)?;
    tx.commit()?;

    let fd = lock.as_raw_fd();
    let mut harness = Command::new(&argv[0]);
    // Keep the advisory lock in a surviving harness if its supervisor dies.
    // SAFETY: only the forked child changes its own descriptor flags using
    // async-signal-safe fcntl. The parent holds lock through status().
    unsafe {
        harness.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let status = harness
        .args(&argv[1..])
        .env("SOCIETY_HOME", home)
        .env("SOCIETY_IDENTITY", identity)
        .env("SOCIETY_TURN", &token)
        .stdin(Stdio::null())
        .stdout(Stdio::from(std::io::stderr()))
        .status();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (owner, result): (Option<String>, Option<String>) =
        tx.query_row("SELECT assignee,result FROM tasks WHERE id=?", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let mine = owner.as_deref() == Some(me)
        && tx
            .prepare("SELECT 1 FROM turns WHERE task=? AND token=?")?
            .exists(rusqlite::params![id, token])?;
    if mine && result.is_none() {
        collaborate(&tx, room, me, Work::Release(id))?;
        // Keep provider output and local paths out of the shared room.
        let reason = match &status {
            Ok(exit) if exit.success() => "exited without publishing a result".to_owned(),
            Ok(exit) => format!("harness returned {exit}"),
            Err(error) => format!("could not start harness ({:?})", error.kind()),
        };
        tx.execute(
            "INSERT INTO messages(room,sender,body) VALUES(?,?,?)",
            [room, me, &format!("turn #{id} incomplete: {reason}")],
        )?;
    }
    tx.commit()?;
    let status = status.context("could not start harness")?;
    ensure!(status.success(), "harness returned {status}");
    ensure!(
        mine && result.is_some(),
        "harness exited without finishing task {id}"
    );
    Ok(json!({"id":id,"result":result}))
}

/// Wake only for explicitly requested work. Never retry a failed provider call.
pub fn queue(
    db: &mut Connection,
    home: &Path,
    identity: &Path,
    me: &str,
    room: &str,
    ids: &[i64],
    wait: std::time::Duration,
) -> Result<Value> {
    let mut results = Vec::new();
    let mut idle = std::time::Instant::now();
    loop {
        let tx = db.transaction()?;
        let board = society::collaborate(&tx, room, me, society::Work::Board)?;
        let mut pending = false;
        let mut next = None;
        for id in ids {
            let task = board
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["id"] == *id)
                .context("unknown task in queue")?;
            if task["state"] == "done" {
                continue;
            }
            pending = true;
            if next.is_none()
                && (task["state"] == "ready"
                    || (task["assignee"] == me
                        && tx
                            .prepare("SELECT 1 FROM turns WHERE task=?")?
                            .exists([id])?))
            {
                next = Some(*id);
            }
        }
        tx.commit()?;
        if !pending {
            return Ok(json!(results));
        }
        if let Some(id) = next {
            results.push(turn(db, home, identity, me, room, id)?);
            idle = std::time::Instant::now();
        } else {
            ensure!(idle.elapsed() < wait, "timed out waiting for queued tasks");
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
}
