//! Acceptance: people and agents run the whole loop through the real CLI and daemon (M1),
//! the Orca bridge works against a fake Orca (M3), and Claude works through `spots mcp`.

use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_spots");
const FAKE_ORCA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-orca");
const TOKEN: &str = "it-token";

struct Daemon {
    child: Child,
    _stdout: BufReader<ChildStdout>, // kept open so the daemon can still print
    url: String,
    home: PathBuf,
    /// SPOTS_ORCA_BIN for the daemon and the CLI: the fake, or a path that doesn't exist.
    orca: String,
}

impl Daemon {
    /// A daemon with no Orca: its bridge just idles.
    fn start(name: &str) -> Self {
        Self::spawn(name, false)
    }

    /// A daemon whose bridge (and CLI) use the fake Orca, with its state in `<home>/orca.json`.
    fn with_orca(name: &str) -> Self {
        Self::spawn(name, true)
    }

    fn spawn(name: &str, orca: bool) -> Self {
        let home = std::env::temp_dir().join(format!("spots-it-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let orca = match orca {
            true => FAKE_ORCA.to_owned(),
            false => home.join("no-orca").display().to_string(),
        };
        let mut child = Command::new(BIN)
            .args(["serve", "--port", "0"])
            .env("SPOTS_HOME", &home)
            .env("SPOTS_TOKEN", TOKEN)
            .env("SPOTS_ORCA_BIN", &orca)
            .env("FAKE_ORCA_STATE", home.join("orca.json"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        let url = line.trim().rsplit(' ').next().unwrap().to_owned(); // "spots listening on http://…"
        Daemon {
            child,
            _stdout: stdout,
            url,
            home,
            orca,
        }
    }

    /// `spots <args>` as `actor`, with `stdin` piped in. Ok(stdout) or Err(stderr).
    fn run(&self, actor: &str, token: &str, args: &[&str], stdin: &str) -> Result<String, String> {
        self.run_in(&self.home, actor, token, args, stdin)
    }

    fn run_in(
        &self,
        dir: &Path,
        actor: &str,
        token: &str,
        args: &[&str],
        stdin: &str,
    ) -> Result<String, String> {
        std::fs::create_dir_all(dir).unwrap();
        let mut child = Command::new(BIN)
            .args(args)
            .current_dir(dir)
            .env("SPOTS_URL", &self.url)
            .env("SPOTS_TOKEN", token)
            .env("SPOTS_ACTOR", actor)
            .env("SPOTS_ORCA_BIN", &self.orca)
            .env("FAKE_ORCA_STATE", self.home.join("orca.json"))
            .env_remove("SPOTS_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        if out.status.success() {
            Ok(text(out.stdout))
        } else {
            Err(text(out.stderr))
        }
    }

    fn spots(&self, actor: &str, args: &[&str]) -> Result<String, String> {
        self.run(actor, TOKEN, args, "")
    }

    /// Runs the fake Orca directly, as a test playing someone using Orca.
    fn orca(&self, args: &[&str]) -> Value {
        let out = Command::new(FAKE_ORCA)
            .args(args)
            .env("FAKE_ORCA_STATE", self.home.join("orca.json"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn orca_worktree(&self) -> Value {
        let state = std::fs::read_to_string(self.home.join("orca.json")).unwrap();
        serde_json::from_str::<Value>(&state).unwrap()["worktrees"][0].clone()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn people_and_agents_work_through_the_cli() {
    let d = Daemon::start("loop");
    let me = |args: &[&str]| d.spots("me", args).unwrap();
    let claude = |args: &[&str]| d.spots("claude", args).unwrap();

    // A person sets up projects and files work.
    me(&["project", "create", "Shop", "--key", "SHO"]);
    me(&["project", "create", "Api", "--key", "api"]);
    let created = me(&[
        "issue",
        "create",
        "Fix checkout rounding",
        "-p",
        "SHO",
        "--priority",
        "high",
        "-l",
        "bug",
    ]);
    assert!(
        created.starts_with("id: SHO-1\ntitle: Fix checkout rounding\n"),
        "{created}"
    );
    me(&["issue", "create", "Add webhook retry", "-p", "SHO"]);
    me(&[
        "issue",
        "create",
        "Bump shared proto",
        "-p",
        "SHO",
        "-p",
        "API",
    ]);
    me(&["issue", "block", "SHO-2", "--by", "SHO-1"]);

    // Two agents claim work; they never get the same issue, and blocked work waits.
    let first = claude(&["next", "--claim"]);
    assert!(
        first.contains("id: SHO-1") && first.contains("status: in_progress"),
        "{first}"
    );
    assert!(first.contains("assignee: claude"), "{first}");
    let second = d.spots("codex", &["next", "--claim"]).unwrap();
    assert!(
        second.contains("id: SPOT-1"),
        "SHO-2 is blocked, so codex gets SPOT-1: {second}"
    );

    // The agent splits its work, finishes, and writes up what it did from stdin.
    claude(&[
        "issue",
        "create",
        "Round per line item",
        "--parent",
        "SHO-1",
    ]);
    assert!(claude(&["issue", "show", "SHO-1"]).contains("children[1]{"));
    claude(&["issue", "update", "SHO-3", "--status", "done"]);
    let write_up = "Rounded per line item.\n\n## Done\n- tests added";
    d.run(
        "claude",
        TOKEN,
        &[
            "issue",
            "update",
            "SHO-1",
            "--status",
            "in_review",
            "-d",
            "-",
        ],
        write_up,
    )
    .unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&me(&["issue", "show", "SHO-1", "--json"])).unwrap();
    assert_eq!(json["description"], write_up);
    assert_eq!(json["status"], "in_review");

    // SHO-2 waits for its blocker to be done, not just in review.
    assert_eq!(claude(&["next"]), "issue: null\n");
    me(&["issue", "update", "SHO-1", "--status", "done"]);
    assert!(claude(&["next", "-p", "SHO"]).contains("id: SHO-2"));

    // Lists are one compact table; done work is hidden unless asked for.
    assert_eq!(
        me(&["issue", "list", "-p", "SHO"]),
        "issues[2]{id,title,status,priority,assignee,projects,labels,parent,blocked,orca,pr}:\n  \
         SPOT-1,Bump shared proto,in_progress,none,codex,API|SHO,\"\",null,false,null,null\n  \
         SHO-2,Add webhook retry,todo,none,null,SHO,\"\",null,false,null,null\n"
    );
    let all: serde_json::Value =
        serde_json::from_str(&me(&["issue", "list", "--status", "all", "--json"])).unwrap();
    assert_eq!(all["issues"].as_array().unwrap().len(), 4);

    // Search, saved views, labels, projects.
    assert!(me(&["issue", "list", "-q", "webhook"]).contains("SHO-2"));
    me(&[
        "view",
        "save",
        "codex",
        "--assignee",
        "codex",
        "--status",
        "all",
    ]);
    assert!(me(&["issue", "list", "--view", "codex"]).contains("SPOT-1"));
    assert!(me(&["view", "list"]).contains("codex,status=all assignee=codex"));
    assert!(me(&["labels"]).contains("bug,\"#"));
    assert!(me(&["project", "list"]).contains("SHO,Shop,\"local:"));

    // Errors are one line on stderr with a failing exit code.
    assert_eq!(
        d.spots("me", &["issue", "show", "SHO-99"]).unwrap_err(),
        "error: no issue SHO-99\n"
    );
    assert!(
        d.spots("me", &["issue", "block", "SHO-1", "--by", "SHO-2"])
            .unwrap_err()
            .contains("loop")
    );
    assert!(
        d.spots("me", &["issue", "create", "x", "--status", "nope"])
            .unwrap_err()
            .contains("unknown status")
    );
    assert!(
        d.run("me", "wrong", &["project", "list"], "")
            .unwrap_err()
            .contains("token was refused")
    );

    // Deleting never frees the number.
    assert_eq!(me(&["issue", "delete", "sho-2"]), "deleted: SHO-2\n");
    assert!(me(&["issue", "create", "Again", "-p", "SHO"]).starts_with("id: SHO-4\n"));

    // With no `orca` on this machine the built-in bridge stays quiet (a `spots bridge` elsewhere
    // may speak for Orca), rather than reporting Orca as broken.
    let orca = ureq::get(format!("{}/api/orca", d.url))
        .header("authorization", format!("Bearer {TOKEN}"))
        .call()
        .unwrap()
        .into_body()
        .read_to_string()
        .unwrap();
    let orca: Value = serde_json::from_str(&orca).unwrap();
    assert_eq!(orca["connected"], false);
    assert!(
        orca["problem"]
            .as_str()
            .unwrap()
            .starts_with("no Orca bridge is connected"),
        "{orca}"
    );
}

#[test]
fn the_daemon_stops_cleanly_on_sigterm() {
    // What `docker stop`, launchd and systemd send. Both ways this broke were races at startup
    // (the signal beating its handler; an event stream opening after shutdown began), so many
    // daemons are stopped the moment each says it's up.
    let runs: Vec<_> = (0..48)
        .map(|i| {
            std::thread::spawn(move || {
                let mut d = Daemon::start(&format!("term{i}"));
                // At once: running `kill` would give the daemon milliseconds to get ready.
                let pid = i32::try_from(d.child.id()).unwrap();
                assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    if let Some(status) = d.child.try_wait().unwrap() {
                        break match status.success() {
                            true => Ok(()),
                            false => Err(format!("exited with {status}")),
                        };
                    }
                    if std::time::Instant::now() > deadline {
                        break Err("still running 5 s after SIGTERM".to_owned());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            })
        })
        .collect();
    let failures: Vec<String> = runs
        .into_iter()
        .filter_map(|r| r.join().unwrap().err())
        .collect();
    assert!(
        failures.is_empty(),
        "{} of 48: {failures:?}",
        failures.len()
    );
}

#[test]
fn the_orca_bridge_syncs_projects_starts_agents_and_mirrors_status() {
    let d = Daemon::with_orca("orca");
    let me = |args: &[&str]| d.spots("me", args).unwrap();
    let status_in_orca = || d.orca_worktree()["workspaceStatus"].clone();

    // Orca's projects come in with their colours.
    assert!(
        me(&["project", "sync"]).contains("DEM,demo,\"github:spots-test/demo\",0,\"#6cc3ae\""),
        "{}",
        me(&["project", "list"])
    );

    // Starting an issue creates a worktree with Orca's default agent and hands the issue to it.
    me(&[
        "issue",
        "create",
        "Fix checkout",
        "-p",
        "DEM",
        "-d",
        "Round per line item.",
    ]);
    let started = me(&["start", "DEM-1"]);
    assert!(started.contains("status: in_progress\n"), "{started}");
    assert!(started.contains("assignee: claude\n"), "{started}");
    assert!(
        started.contains("worktrees[1]{worktree,project,status,pr,archived}:"),
        "{started}"
    );
    let wt = d.orca_worktree();
    let key = wt["identity"]["key"].as_str().unwrap().to_owned();
    assert_eq!(wt["projectId"], "github:spots-test/demo");
    assert_eq!(wt["displayName"], "dem-1-fix-checkout");
    assert_eq!(wt["agent"], "claude");
    let prompt = wt["prompt"].as_str().unwrap();
    assert!(
        prompt.starts_with("DEM-1: Fix checkout\n\nRound per line item.\n"),
        "{prompt}"
    );
    assert!(
        prompt.contains("spots issue update DEM-1 --status in_review"),
        "{prompt}"
    );
    assert!(
        wt["comment"]
            .as_str()
            .unwrap()
            .starts_with("spots DEM-1 http://127.0.0.1:")
    );

    // A look at Orca taken before the start (by a second bridge, say) is turned away rather than
    // archiving the worktree it didn't see yet.
    let stale = ureq::post(format!("{}/api/orca/sync", d.url))
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .send(r#"{"worktrees": [], "complete": true, "generation": 0}"#)
        .unwrap()
        .into_body()
        .read_to_string()
        .unwrap();
    assert_eq!(stale, r#"{"stale":true}"#);
    assert!(me(&["issue", "show", "DEM-1"]).contains("orca: live\n"));

    // The agent inside the worktree asks which issue it is on.
    let here = PathBuf::from(wt["path"].as_str().unwrap());
    let current = d.run_in(&here, "claude", TOKEN, &["current"], "").unwrap();
    assert!(current.starts_with("id: DEM-1\n"), "{current}");
    assert!(
        d.spots("me", &["current"])
            .unwrap_err()
            .contains("No Orca workspace contains"),
        "outside a worktree, Orca's own message comes through"
    );

    // Spots → Orca: the agent sends it for review and Orca's board follows.
    d.spots(
        "claude",
        &["issue", "update", "DEM-1", "--status", "in_review"],
    )
    .unwrap();
    me(&["project", "sync"]); // one bridge round now, rather than waiting for the daemon's poll
    assert_eq!(status_in_orca(), "in-review");

    // Orca → Spots: someone completes it in Orca and links the PR.
    d.orca(&[
        "fake",
        "edit",
        &format!("identity:{key}"),
        "workspaceStatus=completed",
        "linkedPR=7",
    ]);
    me(&["project", "sync"]);
    let done: Value = serde_json::from_str(&me(&["issue", "show", "DEM-1", "--json"])).unwrap();
    assert_eq!(
        (&done["status"], &done["pr"], &done["orca"]),
        (&"done".into(), &7.into(), &"live".into())
    );

    // Archiving the worktree in Orca leaves the issue alone, and no push goes to an archived worktree.
    d.orca(&[
        "fake",
        "edit",
        &format!("identity:{key}"),
        "isArchived=true",
    ]);
    me(&["project", "sync"]);
    me(&["issue", "update", "DEM-1", "--status", "todo"]);
    me(&["project", "sync"]);
    let row = me(&["issue", "list", "--status", "all"]);
    assert!(
        row.contains("DEM-1,Fix checkout,todo,none,claude,DEM,\"\",null,false,archived,7"),
        "{row}"
    );
    assert_eq!(status_in_orca(), "completed");

    // Issues outside Orca projects can't start.
    me(&["issue", "create", "Local only"]);
    assert!(
        d.spots("me", &["start", "SPOT-1"])
            .unwrap_err()
            .contains("isn't in an Orca project")
    );
}

#[test]
fn a_missing_daemon_says_how_to_start_it() {
    let out = Command::new(BIN)
        .args(["project", "list"])
        .env("SPOTS_URL", "http://127.0.0.1:9")
        .env("SPOTS_TOKEN", TOKEN)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("start it with `spots serve`"));
}

/// `spots mcp` as Claude Code and Claude Desktop run it: JSON-RPC, one message per line, over stdio.
struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(d: &Daemon) -> Self {
        let mut child = Command::new(BIN)
            .arg("mcp")
            .env("SPOTS_URL", &d.url)
            .env("SPOTS_TOKEN", TOKEN)
            .env("SPOTS_ACTOR", "claude")
            .env("SPOTS_ORCA_BIN", &d.orca)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Mcp {
            stdin: child.stdin.take(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
            id: 0,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stdin.as_mut().unwrap(), "{line}").unwrap();
    }

    fn reply(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        self.send(&msg.to_string());
        let reply = self.reply();
        assert_eq!(reply["id"], self.id, "{reply}");
        reply
    }

    /// A tool's text, or Err(text) when the tool reports an error.
    fn call(&mut self, tool: &str, args: Value) -> Result<String, String> {
        let reply = self.request("tools/call", json!({ "name": tool, "arguments": args }));
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        match reply["result"]["isError"] == true {
            true => Err(text),
            false => Ok(text),
        }
    }
}

#[test]
fn claude_works_through_the_mcp_server() {
    let d = Daemon::start("mcp");
    let mut mcp = Mcp::start(&d);

    // The handshake: the version Claude asks for when we speak it, our newest otherwise.
    let hello = |version: &str| json!({ "protocolVersion": version, "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } });
    let init = mcp.request("initialize", hello("2025-06-18"));
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "spots");
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("next_issue")
    );
    assert_eq!(
        mcp.request("initialize", hello("2099-01-01"))["result"]["protocolVersion"],
        "2025-11-25"
    );
    mcp.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#); // no reply

    let tools = mcp.request("tools/list", json!({}))["result"]["tools"].clone();
    let tool = |name: &str| {
        tools
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .cloned()
    };
    assert_eq!(
        tool("list_issues").unwrap()["annotations"]["readOnlyHint"],
        true
    );
    assert_eq!(
        tool("update_issue").unwrap()["annotations"]["destructiveHint"],
        true
    );
    assert!(
        tool("delete_issue").is_none(),
        "deleting stays on the board and the CLI"
    );

    // The loop, as Claude runs it for someone who never opens the board.
    mcp.call("create_project", json!({ "name": "Shop", "key": "SHO" }))
        .unwrap();
    let created = mcp
        .call("create_issue", json!({ "title": "-v flag is ignored", "project": ["SHO"], "label": ["bug"], "priority": "high" }))
        .unwrap();
    assert!(
        created.contains("SHO-1") && created.contains("-v flag is ignored"),
        "{created}"
    );
    mcp.call(
        "create_issue",
        json!({ "title": "Document the flag", "project": ["SHO"] }),
    )
    .unwrap();
    mcp.call("block_issue", json!({ "id": "SHO-2", "by": "SHO-1" }))
        .unwrap();
    let claimed = mcp.call("next_issue", json!({ "claim": true })).unwrap();
    assert!(
        claimed.contains("SHO-1") && claimed.contains("in_progress") && claimed.contains("claude"),
        "{claimed}"
    );
    mcp.call("update_issue", json!({ "id": "SHO-1", "status": "in_review", "description": "Fixed: -v now prints the version." })).unwrap();
    let review = mcp
        .call("list_issues", json!({ "status": "in_review" }))
        .unwrap();
    assert!(
        review.starts_with("issues[1]") && review.contains("SHO-1"),
        "{review}"
    );

    // The same issue, seen through the CLI: made by claude, now in review.
    let shown: Value = serde_json::from_str(
        &d.spots("me", &["issue", "show", "SHO-1", "--json"])
            .unwrap(),
    )
    .unwrap();
    assert_eq!(shown["created_by"], "claude");
    assert_eq!(shown["status"], "in_review");
    assert_eq!(shown["description"], "Fixed: -v now prints the version.");

    // Mistakes come back as tool errors for Claude to read, and the server keeps going.
    assert!(mcp.call("show_issue", json!({ "id": "SHO-404" })).is_err());
    assert!(
        mcp.call(
            "show_issue",
            json!({ "id": "SHO-1", "url": "http://elsewhere" })
        )
        .unwrap_err()
        .contains("no argument `url`")
    );
    assert!(
        mcp.call("update_issue", json!({ "id": "SHO-1", "description": "-" }))
            .is_err()
    );
    assert_eq!(
        mcp.request(
            "tools/call",
            json!({ "name": "delete_issue", "arguments": { "id": "SHO-1" } })
        )["error"]["code"],
        -32602
    );
    assert_eq!(
        mcp.request("resources/list", json!({}))["error"]["code"],
        -32601
    );
    mcp.send("not json");
    assert_eq!(mcp.reply()["error"]["code"], -32700);
    assert_eq!(mcp.request("ping", json!({}))["result"], json!({}));

    // Claude closes stdin to stop the server.
    drop(mcp.stdin.take());
    assert!(mcp.child.wait().unwrap().success());
}
