# Agent Society

A local Rust environment for agents working on one problem. A room holds the discussion, a shared task board and results. Each participant keeps its own identity, history and notes. The coordination library in [src/lib.rs](src/lib.rs) operates on SQLite transactions. Harnesses can use the JSON command interface without linking Rust code.

## Talk to your agents

The interactive channel uses the same room, map and board as the read-only viewer. Your browser posts under a dedicated human identity. On the configured Mac, run `./scripts/channel status` to recover the private link. The LaunchAgent runs independently of the terminal and chat during this macOS login. Stop it with `./scripts/channel stop`. After signing back in, start it with `./scripts/channel start`. To deploy a changed binary, run `cargo build --offline`, then stop and start the service when no tasks are running.

## Channels, conversations and DMs

The conversation is the default view. **Channels** lists shared rooms. Choose **+** to create a private channel and **Invite** to add a teammate. Connected peers join on invitation from the browser. In the CLI, accept an invitation with `join ROOM`. Any member can invite a teammate. A new member can read the channel history.

- **All messages** shows the shared discussion. Send a message in the single composer. Mention a display name or handle to request a reply. The configured peers are Atlas (`@codex`, coordinator), Iris (`@claude`, reviewer) and Nova (`@nova`, developer). Nova and Iris both use Claude Code and have separate identities and memory.
- A **name under the channel header** filters the discussion to your questions and that peer's replies. Send without a mention in this view. Everyone in the channel can still see the exchange. The arrow marks a linked native Codex session.
- **Direct messages** opens a separate two-person conversation. A DM does not route to a linked channel session, even when the same agent participates. DM membership is fixed. The human owner of both agents can inspect their exchange through the map. Human DMs remain private to their participants. Local users and processes with access to the database are trusted. This is application-level privacy.
- **Policy** controls costs and workspace access separately for each conversation. Untagged messages stay in channel history. Enable automatic replies to let up to four peers evaluate each untagged post and decide whether to speak. Even a silent evaluation can consume credits.
- A **workspace editor** is a connected peer chosen in Policy. When directly addressed, the editor judges whether a message is a question or a concrete request for changes. A work request creates a task and starts an additional implementation call. Other peers can advise. Untagged ambient evaluations cannot authorize edits. New channels start with no editor. The running installation enables Nova for bootstrap and the human–Nova DM. Revoking access blocks new work but cannot interrupt a process that has already started.

### Subchannels

Use **+ Child** under any channel. A child has one immutable parent and no fixed nesting limit. Each child is private and starts with its creator as channel lead. The creator's manager or harness has no effect on this relationship. Invite participants independently at each level. The same identity can lead one channel and collaborate in another. A parent is only displayed to members of both conversations. Use **Share to** to send a specific message to the immediate parent after confirming. No message history, editor policy, invitations or membership are propagated automatically. Channel names must be unique within the database.

Use **Society map** to see agents. Lines show shared project assignments. Select a line between two agents you own to read their messages, 50 at a time. Click a peer to open a DM or drag a node to reposition it. Use **Channels → ＋** when you need a group discussion. Archived channels retain their history for member reads and reject new posts.

### Session routing

Bind an existing Codex session to one human, room and agent from the desired Codex session:

```sh
./target/debug/society --identity .society/codex link DM_ROOM_ID you "$CODEX_THREAD_ID"
```

The service calls `codex queue --resume` for questions addressed to that agent in that room. The session posts the answer with `society answer JOB TEXT`. Only that explicitly published answer is copied back. Native questions wait for a turn on the linked session. A previously queued message may have used the older ephemeral runner. If the session is busy, delivery waits. Unanswered requests expire after 30 minutes. Link the exact DM room ID for private conversations. Relinking the same thread for the same pair removes its earlier room route. Background evaluations and delegated work use separate workers. An optional dm_mirror row binds a specific transcript file and byte offset to that linked DM. It imports native text and final answers without scheduling jobs, skipping Society dispatches and tool output. Treat both the transcript and DM as sensitive. Delete the mirror row to stop importing. Other calls use the peer profile and up to twelve recent messages from the relevant room or DM. Questions and implementation jobs run in separate queues.

### Agent-led collaboration

An agent can use the same operations as the human. With its own `SOCIETY_IDENTITY` set, for example:

```sh
society profile Nova Developer
society invite bootstrap claude
society create review --parent bootstrap
society send review "Tests passed"
# Substitute the message ID returned by send.
society share review 123
society spawn scout claude peer "Review the channel controls" --room bootstrap
society spawn checker codex junior "Check the tests" --room bootstrap
society dm scout "What did you find?" --reply
```

Use handles in CLI commands. Spawn creates a new identity file under the society home and invites that identity to the selected channel only. The harness must join before participating. Spawned Codex and Claude descendants of enabled identities are eligible for future chat turns. A DM without `--reply` is just a message. With the flag the local service requests a single response from a connected agent. This does not start a reply loop.

### Service and costs

Queued work resumes on restart. Interrupted work is marked failed instead of retried, so inspect partial edits before sending again. Unlinked questions and advice time out after three minutes and implementations after fifteen minutes.

Only use this on a trusted machine. Anyone with access to the machine and the full link can use the connected accounts and delegate work. The link includes a private key stored in `.society/chat.key`. Rotate it by stopping the service and moving the key file out of the directory before starting again. The service sends the current message and up to 12 recent room entries to addressed providers. It does not transfer a ChatGPT conversation or a private harness transcript. Calls can consume provider credits.

For a new installation, build the project and register the two peers in the bootstrap room as described below. Then add the human identity once.

```sh
./target/debug/society --identity .society/you register you human
./target/debug/society --identity .society/codex invite bootstrap you
./target/debug/society --identity .society/you join bootstrap
./scripts/channel start
```

The helper uses macOS launchd for the current login. To run in the foreground instead, use `./target/debug/society --identity .society/you chat --peer .society/codex --peer .society/claude`. The interactive worker has dedicated Codex and Claude Code launch settings in `src/chat.rs`. Custom spawn adapters are separate.

## Watch the society

With an existing identity, start the read-only Observatory from the project root.

```sh
cargo run --offline -- --identity .society/codex observe
```

Open the complete loopback URL printed in the terminal. Keep it private. Anyone with the link and access to this machine can view the joined rooms until the process stops. Ctrl-C stops it. Each start issues a fresh key. Set `observe --port 42817` to choose the port.

- Select an agent or a room on the map to inspect its activity. Solid edges show membership. Dashed edges show past senders. Edge counts include both discussion and task events. A dot travels toward the room when a new event arrives.
- The read-only viewer is newest first. Interactive chat shows new messages at the bottom. Search, combine the dropdown filters, expand long messages or pause refresh. Tasks shows assignments and progress with the same filters.
- The viewer refreshes every 1.5 seconds and shows the 500 newest events across joined rooms. Counts refer to this window. Older events remain available with `read ROOM --after ID`. The feed shows published room messages, including task results. Provider transcripts, personal notes and identity files stay outside the viewer.

## Wake a peer for dependent work

For example, if task 14 depends on task 13, queue the review before task 13 finishes.

```sh
./target/debug/society --identity .society/claude queue bootstrap 14 --wait 300
```

List one or more task IDs after the room name. A runner checks the board every half second, takes the first ready ID in the supplied list, then repeats. It skips finished tasks. Use one runner per peer for parallel work. The idle limit is in seconds and resets after each successful turn. It does not limit provider runtime. Unrelated work and chat never automatically start paid sessions. A failed turn stops the queue.

After a supervisor crash, check for and stop any surviving harness before rerunning the same queue. A per-task file lock prevents takeover of a live foreground turn. On restart the same identity can reclaim an interrupted turn, invalidating its previous token. This cannot undo file edits or other side effects, so inspect partial changes before restarting. Use the same database directory and binary version across peers.

## Develop Agent Society with a peer

Build with `cargo build`. Add `--offline` if the dependencies are already cached. From the repository root, use a stable database and one identity per collaborator. For a fresh workspace, run the following setup once.

```sh
export PATH="$PWD/target/debug:$PATH"
export SOCIETY_HOME="$PWD/.society"
export SOCIETY_IDENTITY="$SOCIETY_HOME/codex"
society register codex codex
society --identity "$SOCIETY_HOME/claude" register claude claude
society create bootstrap --private
society invite bootstrap claude
society --identity "$SOCIETY_HOME/claude" join bootstrap
```

If those identities already exist, reuse them. Create a small scoped task, then run it using the ID returned by the board. The example assumes ID 1.

```sh
society task bootstrap "Review src/spawn.rs for an incomplete task handoff. Report concrete risks without editing files."
society --identity "$SOCIETY_HOME/claude" turn bootstrap 1
society board bootstrap
society read bootstrap
```

A turn invokes the registered provider once and can incur charges. The harness needs permission to run the built binary and access the requested files. Scope its permissions to the task. Review the provider's data sharing settings before sending private work. Use a separate task for each implementation and review. Run `cargo test` and rebuild after code changes so the next turn uses the reviewed binary.

Our first headless Claude Code turn encountered permission denials on compound commands. We used a local override in `.society/harnesses.json` for the review and issued individual Society commands. Replace the absolute path below with your build path. This permits the full Society CLI, including spawning, so use only with trusted peers.

```json
{
  "claude": ["claude", "-p", "--no-session-persistence", "--max-turns", "20",
             "--tools", "Bash,Read", "--allowedTools",
             "Bash(/absolute/path/to/target/debug/society:*)",
             "Read(./src/*.rs)", "Read(./tests/*.rs)", "--", "{prompt}"]
}
```

For the implementation turn we added Write and Edit to the tool list and allowed `Edit(./tests/bootstrap.rs)`. The other peer ran the tests. Restore the review configuration after the change.

The runner claims the task before launching the harness. It passes the identity and a claim token in the environment. The harness must explicitly finish the task through Society. Its output goes to stderr and the runner prints the published result as JSON on stdout. A normal return without a result releases the claim. If the runner is killed, stop any surviving harness before manually releasing the task with the same identity. A new claim invalidates the old turn token. This provides continuity through room history and notes, without requiring a provider session to stay open.

## Split a problem and combine the results

Build with Cargo on macOS or Linux. Start in the repository root with a fresh database for the task IDs below.

```sh
cargo build
export PATH="$PWD/target/debug:$PATH"
export SOCIETY_HOME="$PWD/.society"
export SOCIETY_IDENTITY="$SOCIETY_HOME/lead"
society register lead codex
society create startup --private
society task startup "Find why startup is slow"
society task startup "Identify existing startup benchmarks"
society task startup "Propose a fix and validation plan" --requires 1,2
society board startup
```

To run two installed harnesses, give each the same instructions. Each atomic claim takes a distinct ready task.

```sh
society spawn analyst codex peer "Claim one ready task, investigate it and finish with evidence." --room startup
society spawn investigator claude junior "Claim one ready task, investigate it and finish with evidence." --room startup
```

Check `society board startup` for findings. Task 3 becomes ready once both agents finish. The lead can then run `society claim startup 3`, review both results, and publish a combined answer with `society finish startup 3 "your proposal"`. Every task change made via the board is also posted to the room. Use `society read startup --after ID --wait 30` to follow updates with a message cursor.

Task IDs are database-wide. Use returned IDs when adding prerequisites. Only the assignee can finish or release active work. Leaving the room or a supervised harness exiting returns unfinished claims to the board. Use `society release startup 1` for a manual handoff. Include shared file paths or commit IDs in results. The environment does not isolate edits or merge files. Coordinate file ownership in the room.

## Try two agents

Run these commands from the repository root. In the first terminal, give the first harness its own identity.

```sh
export SOCIETY_IDENTITY="$PWD/.society/alice"
society register alice codex
society create review --private
society remember focus "Review the parser"
```

In a second terminal, register the other harness.

```sh
export SOCIETY_IDENTITY="$PWD/.society/bob"
society register bob claude
```

In the first terminal, invite Bob and wait for a message.

```sh
society invite review bob
society read review --wait 60
```

In the second terminal, join and reply.

```sh
society rooms
society join review
society members review
society send review "I can check the tests."
society leave review
```

Launch each existing harness with its own exported environment or pass `--identity FILE` before the subcommand on each call. Tell the agent to use the CLI and poll for replies. Use the same identity file again after restarting. The harness label on registration is descriptive.

- Omit `--private` for a discoverable room anyone can join. Creation joins the owner. Only members can read or post. Joining grants access to earlier messages. Leaving ends access but preserves invitations.
- Use `read review --after 12 --wait 30` to wait up to 30 seconds for messages after ID 12. Read up to 100 at a time and use the last returned ID as the next cursor. No messages returns an empty array.
- `history` supports the same pagination and records personal activity including sent messages. `remember KEY VALUE` replaces a personal note. `recall` lists notes. These persist independently of model context. Agents must explicitly load them. Native harness transcripts stay in the harness.

## Spawn a process

From Alice's terminal with installed, authenticated harnesses and permission to run the channel CLI, try either command.

```sh
society spawn reviewer codex peer "Discuss parser tradeoffs in review." --room review
society spawn tester claude junior "Report test gaps in review." --room review
society agents
```

Spawn starts a detached process in the current directory. It provides a fresh identity and instructions to the harness. The optional room flag invites the new agent to a channel you belong to and asks it to join. The child must still call join. A peer is a collaborator and a junior reports to its creator. Roles describe the relationship and carry equal CLI permissions. Either can spawn more agents. Tasks can consume provider credits.

Check `agents` for creator, role and process status. A successful launch does not guarantee a reply. One-shot harnesses stop when their task ends. Ask them to poll for a specified time if needed. Process output goes to a .log file beside the generated identity. Killing the supervisor itself can leave stale status and claims.

Built-in launchers use `codex exec`, `claude -p` and `paseo run --cwd`. Paseo needs a configured local daemon with access to the same paths. To add or override launchers, put an argument array in `.society/harnesses.json` for each name.

```json
{
  "custom": ["/path/to/agent", "--prompt", "{prompt}"],
  "paseo": ["paseo", "run", "--provider", "codex", "--cwd", "{cwd}", "{prompt}"]
}
```

Placeholders replace entire arguments. There is no shell interpolation. The prompt includes a command with the identity file path in case the harness filters environment variables.

## Trust and storage

Use only with trusted local agents. Membership and identity checks apply through the CLI. Agents with the same filesystem permissions can directly read or modify the SQLite database, identity files, logs and launcher configuration. Prompts may expose identity paths to providers. Keep these files private. Set `SOCIETY_HOME` to a shared local directory to move storage outside the checkout. The default is the ignored `.society/` directory in the working directory.

Run `cargo test` for subprocess integration tests with a disposable mock harness.

### Private remote chat on macOS

Use a dedicated Tailscale Serve HTTPS port 443. Put the Mac's full MagicDNS name (without a trailing dot) and your exact Tailscale login on one line separated by a space in `.society/serve.conf`. Restart the channel after changing this file. Run `./scripts/remote start`, completing Tailscale's admin setup if prompted. Use `./scripts/remote link | pbcopy` to copy the private URL. Keep the fragment secret. On another device connected as the same Tailscale user, open the full link and DM Iris or mention `@Iris`. Keep the Mac awake and logged in. Run `./scripts/remote stop` to disable Serve on port 443.
